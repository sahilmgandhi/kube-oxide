use super::*;

/// One `.helmignore` pattern: `*`/`?`/`[...]` within a path
/// segment (`**` is rejected at load, like upstream Helm), a
/// trailing `/` for directories only, a leading `/`
/// (or any interior `/`) anchoring to the chart root, and `!`
/// negation. A pattern without `/` matches the basename at any
/// depth; matching a directory excludes its contents unless a
/// later negation re-includes them.
#[derive(Debug, Clone)]
pub(crate) struct HelmIgnorePattern {
    pub(crate) negated: bool,
    pub(crate) dir_only: bool,
    pub(crate) anchored: bool,
    pub(crate) segments: Vec<String>,
}

/// Patterns upstream Helm always applies on top of `.helmignore`.
pub(crate) const HELMIGNORE_DEFAULTS: &[&str] = &[
    ".helmignore",
    ".git/",
    ".gitignore",
    "*.swp",
    "*.bak",
    "*.tmp",
    "*~",
    ".project",
    ".idea/",
    "*.tmproj",
    ".vscode/",
    ".DS_Store",
    "templates/.?*",
];

pub(crate) fn parse_helmignore(text: &str) -> Vec<HelmIgnorePattern> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut line = line.trim_end_matches(['\r', ' ', '\t']);
        if line.is_empty() || line.len() > 1024 || line.starts_with('#') {
            continue;
        }
        let mut negated = false;
        if let Some(rest) = line
            .strip_prefix("\\#")
            .or_else(|| line.strip_prefix("\\!"))
        {
            // Escaped leading # / ! is a literal filename char.
            let owned = format!("{}{rest}", &line[1..2]);
            out.push(helmignore_pattern(owned, false));
            continue;
        }
        if let Some(rest) = line.strip_prefix('!') {
            negated = true;
            line = rest;
        }
        if !line.is_empty() {
            out.push(helmignore_pattern(line.to_string(), negated));
        }
    }
    out
}

pub(crate) fn helmignore_pattern(mut pattern: String, negated: bool) -> HelmIgnorePattern {
    let dir_only = pattern.ends_with('/');
    while pattern.ends_with('/') {
        pattern.pop();
    }
    let anchored = pattern.contains('/');
    let pattern = pattern.trim_start_matches('/');
    HelmIgnorePattern {
        negated,
        dir_only,
        anchored,
        segments: pattern.split('/').map(str::to_string).collect(),
    }
}

/// Glob match within one path segment: `*`, `?`, `[...]` (ranges,
/// `!`/`^` negation). Iterative with backtracking on `*`.
pub(crate) fn glob_segment(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // (pattern index, text index) of the last `*` to retry from.
    let mut star: Option<(usize, usize)> = None;
    let (mut pi, mut ti) = (0usize, 0usize);
    while ti < t.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, ti));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    ti += 1;
                    continue;
                }
                '[' => {
                    if let Some((matched, next)) = glob_class(&p, pi, t[ti]) {
                        if matched {
                            pi = next;
                            ti += 1;
                            continue;
                        }
                    } else if t[ti] == '[' {
                        pi += 1;
                        ti += 1;
                        continue;
                    }
                }
                c if c == t[ti] => {
                    pi += 1;
                    ti += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((star_pi, star_ti)) if star_ti < t.len() => {
                star = Some((star_pi, star_ti + 1));
                pi = star_pi + 1;
                ti = star_ti + 1;
            }
            _ => return false,
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// `[...]` class starting at `p[start] == '['`: returns whether
/// `c` matches and the index just past `]`, or `None` if the
/// class is unterminated (then `[` is a literal).
pub(crate) fn glob_class(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negated = i < p.len() && matches!(p[i], '!' | '^');
    if negated {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    while i < p.len() && (p[i] != ']' || first) {
        first = false;
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            if p[i] <= c && c <= p[i + 2] {
                matched = true;
            }
            i += 3;
        } else {
            if p[i] == c {
                matched = true;
            }
            i += 1;
        }
    }
    (i < p.len()).then_some((matched != negated, i + 1))
}

/// Match pattern segments against path segments; `**` spans zero
/// or more whole segments. Dynamic programming, not recursion:
/// a pattern like `**/**/**/x` against a deep path is exponential
/// for the naive matcher.
pub(crate) fn glob_path(pattern: &[String], path: &[&str]) -> bool {
    // dp[j] = pattern segments processed so far match path[..j].
    let mut dp = vec![false; path.len() + 1];
    dp[0] = true;
    for segment in pattern {
        let mut next = vec![false; path.len() + 1];
        if segment == "**" {
            // Zero or more segments. A trailing `/**` also
            // matches the prefix directory itself, so
            // `secrets/**` does not leave an empty dir: that is
            // the zero-segment case here.
            let mut any = false;
            for j in 0..=path.len() {
                any = any || dp[j];
                next[j] = any;
            }
        } else {
            for j in 0..path.len() {
                next[j + 1] = dp[j] && glob_segment(segment, path[j]);
            }
        }
        dp = next;
    }
    dp[path.len()]
}

impl HelmIgnorePattern {
    /// Does this pattern match `rel` (chart-relative, `/`-joined)
    /// or any ancestor directory of it?
    pub(crate) fn matches(&self, rel: &str, is_dir: bool) -> bool {
        let segments: Vec<&str> = rel.split('/').collect();
        // Candidate prefixes: every ancestor dir, plus the path
        // itself (dir-only patterns skip a non-dir final path).
        for end in 1..=segments.len() {
            let is_final = end == segments.len();
            if is_final && self.dir_only && !is_dir {
                continue;
            }
            let candidate = &segments[..end];
            let hit = if self.anchored {
                glob_path(&self.segments, candidate)
            } else {
                // No `/` in the pattern: basename at any depth.
                self.segments.len() == 1
                    && glob_segment(&self.segments[0], candidate[candidate.len() - 1])
            };
            if hit {
                return true;
            }
        }
        false
    }
}

pub(crate) fn helmignore_ignored(patterns: &[HelmIgnorePattern], rel: &str, is_dir: bool) -> bool {
    // Last matching pattern wins (negations re-include).
    let mut ignored = false;
    for pattern in patterns {
        if pattern.matches(rel, is_dir) {
            ignored = !pattern.negated;
        }
    }
    ignored
}

/// A chart's `.helmignore` rules plus defaults, applied when
/// loading a chart (templates/crds/.Files/subcharts) and when
/// packaging it, so excluded files (secrets, local values) can
/// neither render nor ship. Negation is gitignore-style
/// last-match-wins, a deliberate deviation from upstream Helm's
/// first-match whitelist semantics, which make the common
/// `*.key` + `!keep.key` form silently keep nothing.
#[derive(Debug, Clone, Default)]
pub struct HelmIgnore {
    pub(crate) patterns: Vec<HelmIgnorePattern>,
}

impl HelmIgnore {
    /// Load rules for a chart directory. A `.helmignore` that
    /// exists but cannot be read (oversized, symlinked,
    /// non-UTF8) is an error: silently ignoring it would load
    /// exactly the files the author excluded.
    pub(crate) fn load(dir: &Path) -> Result<Self> {
        let mut patterns: Vec<HelmIgnorePattern> = HELMIGNORE_DEFAULTS
            .iter()
            .flat_map(|p| parse_helmignore(p))
            .collect();
        let ignore_file = dir.join(".helmignore");
        match std::fs::symlink_metadata(&ignore_file) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    bail!(
                        "error: loading chart {}: .helmignore is not a regular file",
                        dir.display()
                    );
                }
                let text = read_regular_file(&ignore_file, 1024 * 1024, false)
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "error: loading chart {}: .helmignore is unreadable or too large",
                            dir.display()
                        )
                    })?;
                // Upstream rejects `**` (#149): a chart using it
                // fails in real Helm, so fail here too instead
                // of packaging differently.
                if text
                    .lines()
                    .any(|line| !line.trim_start().starts_with('#') && line.contains("**"))
                {
                    bail!(
                        "error: loading chart {}: .helmignore pattern contains ** (unsupported by Helm)",
                        dir.display()
                    );
                }
                let parsed = parse_helmignore(&text);
                if parsed.len() > 4096 {
                    bail!(
                        "error: loading chart {}: .helmignore has too many patterns",
                        dir.display()
                    );
                }
                patterns.extend(parsed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self { patterns })
    }

    pub(crate) fn is_ignored(&self, rel: &str, is_dir: bool) -> bool {
        helmignore_ignored(&self.patterns, rel, is_dir)
    }

    pub(crate) fn has_negation(&self) -> bool {
        self.patterns.iter().any(|p| p.negated)
    }
}

pub(crate) fn read_chart_text(path: &Path) -> Option<String> {
    String::from_utf8(read_regular_file(path, MAX_CHART_FILE_BYTES, false)?).ok()
}
