// Helm-compatible chart rendering and release management.
// Releases stored as Secrets labeled owner=helm, like Helm v3,
// payload base64(gzip(base64(json))) compatible with `helm list`
// readers (including this crate's TUI helm view).

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) mod crypto;
mod eval;
mod eval_extra;
mod funcs;
pub(crate) mod oci;
mod parse;
mod render;
mod vars;

/// Arguments shared by the four `eval_call_fns*` Sprig groups.
pub(crate) struct CallArgs<'a> {
    pub head: &'a str,
    pub parts: &'a [&'a str],
    pub args: &'a [Value],
    pub eff_args: &'a [Value],
    pub last: &'a Value,
    pub piped: &'a Option<Value>,
    pub ctx: &'a Value,
    pub root: &'a Value,
}
pub(crate) use crypto::decode_release_payload;
pub(crate) use crypto::*;
#[allow(unused_imports)]
pub(crate) use eval::*;
#[allow(unused_imports)]
pub(crate) use eval_extra::*;
pub(crate) use funcs::*;
#[allow(unused_imports)]
pub(crate) use oci::*;
pub(crate) use oci::{OciOpts, load_oci_chart};
pub(crate) use parse::*;
pub(crate) use render::*;
pub(crate) use vars::*;

#[derive(Debug, Clone, Default)]
pub struct Chart {
    pub name: String,
    pub version: String,
    pub app_version: String,
    pub description: String,
    pub chart_yaml: String,
    pub readme: String,
    pub values_schema: Option<Value>,
    pub values: Value,
    pub templates: Vec<(String, String)>, // path, content
    pub crds: Vec<String>,
    files: Vec<(String, String)>,
    pub dir: PathBuf,
    /// Unpacked-archive temp dir, removed when the last Chart clone
    /// drops (#65: predictable /tmp chart dirs leaked forever).
    pub temp_dir: Option<std::sync::Arc<crate::fsutil::TempDir>>,
    /// `.helmignore` rules loaded with the chart.
    pub ignore: HelmIgnore,
}

impl Chart {
    /// Typed Chart.yaml metadata (#85). `chart_yaml` stays the
    /// verbatim text for `helm show chart` / packaging; this is
    /// the parsed view. Malformed YAML reads as empty metadata.
    pub fn meta(&self) -> crate::types::ChartMeta {
        crate::types::ChartMeta::from_yaml(&self.chart_yaml).unwrap_or_default()
    }
}

/// Load a chart from verified in-memory .tgz bytes (#76: unpack
/// directly from the buffer whose digest was checked, never
/// re-opening a path that could have been swapped).
pub fn load_chart_bytes(bytes: &[u8]) -> Result<Chart> {
    {
        let tmp_guard = crate::fsutil::private_temp_dir("helm-chart")?;
        let tmp = tmp_guard.path().to_path_buf();
        let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        // Cap the decompressed stream itself: PAX/GNU-longname
        // headers are read into memory by the tar parser, so the
        // per-entry accounting below is not the only bound needed.
        let mut tar = tar::Archive::new(std::io::Read::take(
            gz,
            512 * 1024 * 1024 + 16 * 1024 * 1024,
        ));
        tar.set_mask(0o022);
        // Cap decompressed size / entry count: a crafted chart
        // must not gzip-bomb the temp dir (krew uses the same cap).
        let mut extracted: u64 = 0;
        let mut entries: usize = 0;
        for entry in tar.entries()? {
            let mut entry = entry?;
            entries += 1;
            if entries > 100_000 {
                bail!("error: chart archive has too many entries");
            }
            let entry_path = entry.path()?.to_path_buf();
            if entry_path.is_absolute() || entry_path.components().any(|c| c.as_os_str() == "..") {
                bail!("error: unsafe path in chart archive");
            }
            let kind = entry.header().entry_type();
            // git archive tarballs start with a PAX global header
            // (and per-file PAX headers); they carry metadata only
            // and must be skipped, not rejected (#93).
            if matches!(
                kind,
                tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
            ) {
                continue;
            }
            if !kind.is_file() && !kind.is_dir() {
                bail!("error: non-regular entry in chart archive");
            }
            // Effective size, not raw header field: a PAX `size=`
            // override replaces it (same bypass fixed in krew).
            extracted = extracted.saturating_add(entry.size());
            if extracted > 512 * 1024 * 1024 {
                bail!("error: chart archive too large");
            }
            if !entry.unpack_in(&tmp)? {
                bail!("error: unsafe path in chart archive");
            }
        }
        // chart root is the single top-level dir
        let mut roots: Vec<PathBuf> = std::fs::read_dir(&tmp)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        roots.sort();
        if let Some(root) = roots.first() {
            let mut chart = load_chart(root)?;
            chart.temp_dir = Some(std::sync::Arc::new(tmp_guard));
            return Ok(chart);
        }
        bail!("error: no chart found in archive");
    }
}

/// Per-file and whole-chart caps for chart contents. A chart
/// directory is untrusted input (cloned, extracted, shared): one
/// huge or special file must not exhaust memory or block forever
/// (FIFO) when the chart is merely loaded or linted.
const MAX_CHART_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CHART_TOTAL_BYTES: usize = 128 * 1024 * 1024;
const MAX_CHART_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Read a regular file with a size cap. With `follow_symlink`
/// false the open itself refuses symlinks (O_NOFOLLOW where
/// available), so a symlinked Chart.yaml/values.yaml/README/
/// template inside an untrusted chart cannot pull in files from
/// outside the chart; non-regular files (FIFO/device/socket)
/// are refused instead of blocking on read.
fn read_regular_file(path: &Path, max_bytes: u64, follow_symlink: bool) -> Option<Vec<u8>> {
    use std::io::Read;
    if !follow_symlink
        && std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    if !follow_symlink {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(not(target_os = "macos"))]
        const O_NOFOLLOW: i32 = 0o400000;
        options.custom_flags(O_NOFOLLOW);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    Some(bytes)
}

/// One `.helmignore` pattern (gitignore-shaped, like upstream
/// Helm): `*`/`?`/`[...]` within a path segment, `**` across
/// segments, a trailing `/` for directories only, a leading `/`
/// (or any interior `/`) anchoring to the chart root, and `!`
/// negation. A pattern without `/` matches the basename at any
/// depth; matching a directory excludes its contents unless a
/// later negation re-includes them.
#[derive(Debug, Clone)]
pub(crate) struct HelmIgnorePattern {
    pub(crate) negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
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

fn helmignore_pattern(mut pattern: String, negated: bool) -> HelmIgnorePattern {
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
fn glob_segment(pattern: &str, text: &str) -> bool {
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
fn glob_class(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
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
fn glob_path(pattern: &[String], path: &[&str]) -> bool {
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
    fn matches(&self, rel: &str, is_dir: bool) -> bool {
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
    patterns: Vec<HelmIgnorePattern>,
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

fn read_chart_text(path: &Path) -> Option<String> {
    String::from_utf8(read_regular_file(path, MAX_CHART_FILE_BYTES, false)?).ok()
}

pub fn load_chart(path: &Path) -> Result<Chart> {
    if path.extension().map(|e| e == "tgz").unwrap_or(false)
        || path.to_string_lossy().ends_with(".tar.gz")
    {
        // The archive path itself is user-chosen (symlink ok),
        // but its size is not: cap before reading it whole.
        let bytes = read_regular_file(path, MAX_CHART_ARCHIVE_BYTES, true).ok_or_else(|| {
            anyhow::anyhow!(
                "error: loading chart {}: unreadable or too large",
                path.display()
            )
        })?;
        return load_chart_bytes(&bytes);
    }
    let chart_yaml = path.join("Chart.yaml");
    let text = read_chart_text(&chart_yaml).ok_or_else(|| {
        anyhow::anyhow!(
            "error: loading chart {}: Chart.yaml missing, unreadable, a symlink, or too large",
            path.display()
        )
    })?;
    // Parser errors embed source snippets; never echo them (the
    // file may sit next to secrets, and errors end up in logs).
    let meta = crate::types::ChartMeta::from_yaml(&text).map_err(|_| {
        anyhow::anyhow!(
            "error: loading chart {}: invalid Chart.yaml",
            path.display()
        )
    })?;
    // The chart name becomes a path component (output-dir,
    // subchart prefixes) and a `# Source:` comment line in stored
    // release manifests: separators/control characters in it are
    // traversal / manifest injection, not a chart name.
    let name = meta.name();
    if name == "."
        || name == ".."
        || name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
        || meta.version().chars().any(|c| c.is_control())
    {
        bail!(
            "error: loading chart {}: invalid chart name or version",
            path.display()
        );
    }
    let ignore = HelmIgnore::load(path)?;
    let values_path = path.join("values.yaml");
    let values = if !ignore.is_ignored("values.yaml", false)
        && std::fs::symlink_metadata(&values_path).is_ok()
    {
        let text = read_chart_text(&values_path).ok_or_else(|| {
            anyhow::anyhow!(
                "error: loading chart {}: values.yaml unreadable, a symlink, or too large",
                path.display()
            )
        })?;
        let parsed: Value = crate::yaml::from_str(&text).map_err(|_| {
            anyhow::anyhow!(
                "error: loading chart {}: invalid values.yaml",
                path.display()
            )
        })?;
        match parsed {
            Value::Null => json!({}),
            Value::Object(_) => parsed,
            _ => bail!(
                "error: loading chart {}: values.yaml must be a map",
                path.display()
            ),
        }
    } else {
        json!({})
    };
    let mut total_bytes = 0usize;
    let mut templates = Vec::new();
    collect_files(
        &path.join("templates"),
        path,
        &ignore,
        &mut templates,
        &mut total_bytes,
    );
    templates.sort();
    let mut crds = Vec::new();
    let mut crd_files = Vec::new();
    collect_files(
        &path.join("crds"),
        path,
        &ignore,
        &mut crd_files,
        &mut total_bytes,
    );
    for (_, content) in crd_files {
        crds.push(content);
    }
    if total_bytes > MAX_CHART_TOTAL_BYTES {
        // Templates/CRDs over the cap must fail loudly, not
        // silently render a chart with resources missing.
        bail!(
            "error: loading chart {}: templates/crds too large",
            path.display()
        );
    }
    let mut files = Vec::new();
    collect_chart_files(path, &ignore, &mut files, &mut total_bytes);
    let readme = if ignore.is_ignored("README.md", false) {
        String::new()
    } else {
        read_chart_text(&path.join("README.md")).unwrap_or_default()
    };
    let values_schema = if ignore.is_ignored("values.schema.json", false) {
        None
    } else {
        read_chart_text(&path.join("values.schema.json"))
            .and_then(|s| serde_json::from_str(&s).ok())
    };
    Ok(Chart {
        chart_yaml: text,
        readme,
        values_schema,
        name: meta.name().to_string(),
        version: meta.version().to_string(),
        app_version: meta.app_version().to_string(),
        description: meta.description().to_string(),
        values,
        templates,
        crds,
        files,
        dir: path.to_path_buf(),
        temp_dir: None,
        ignore,
    })
}

/// Subchart entries under `charts/`: unpacked directories and
/// packaged `.tgz`/`.tar.gz` archives (what `helm dependency
/// update` / `helm package` produce). Symlinks are not followed.
pub(crate) fn subchart_paths(charts_dir: &Path, ignore: &HelmIgnore) -> Vec<PathBuf> {
    // A symlinked charts/ would pull subcharts from outside the
    // chart, exactly like a symlinked subchart entry.
    if std::fs::symlink_metadata(charts_dir)
        .map(|m| m.file_type().is_symlink() || !m.is_dir())
        .unwrap_or(true)
    {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(charts_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| !e.file_type().map(|t| t.is_symlink()).unwrap_or(true))
        .map(|e| e.path())
        .filter(|p| {
            let is_chart = (p.is_dir() && p.join("Chart.yaml").exists())
                || ((p.extension().map(|e| e == "tgz").unwrap_or(false)
                    || p.to_string_lossy().ends_with(".tar.gz"))
                    && p.is_file());
            // A subchart the parent's .helmignore excludes does
            // not load (and must not render or ship).
            let rel = format!(
                "charts/{}",
                p.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            );
            is_chart && !ignore.is_ignored(&rel, p.is_dir())
        })
        .collect();
    paths.sort();
    paths
}

/// .Files contents: everything except templates/ and charts/
/// (those are loaded separately; re-reading them doubled chart IO).
fn collect_chart_files(
    root: &Path,
    ignore: &HelmIgnore,
    out: &mut Vec<(String, String)>,
    total: &mut usize,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "templates" || name == "charts" || name == ".git" {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            // Descend into an ignored directory only when a
            // negation could re-include something below it.
            if !ignore.is_ignored(&name.to_string_lossy(), true) || ignore.has_negation() {
                collect_files_depth(&path, root, ignore, out, 1, total);
            }
        } else if file_type.is_file()
            && !ignore.is_ignored(&name.to_string_lossy(), false)
            && let Some(content) = read_chart_text(&path)
            && push_capped(out, total, name.to_string_lossy().to_string(), content)
        {
            // counted in push_capped
        }
    }
}

/// Append one collected file if the whole-chart byte budget
/// allows it. Returns false when the budget is exhausted.
fn push_capped(
    out: &mut Vec<(String, String)>,
    total: &mut usize,
    rel: String,
    content: String,
) -> bool {
    if out.len() >= 10_000 || total.saturating_add(content.len()) > MAX_CHART_TOTAL_BYTES {
        *total = MAX_CHART_TOTAL_BYTES + 1;
        return false;
    }
    *total += content.len();
    out.push((rel, content));
    true
}

fn collect_files(
    dir: &Path,
    root: &Path,
    ignore: &HelmIgnore,
    out: &mut Vec<(String, String)>,
    total: &mut usize,
) {
    // templates/ or crds/ as a symlink would read (and render /
    // apply) files from outside the chart.
    if std::fs::symlink_metadata(dir)
        .map(|m| m.file_type().is_symlink() || !m.is_dir())
        .unwrap_or(true)
    {
        return;
    }
    let rel = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy();
    if ignore.is_ignored(&rel, true) && !ignore.has_negation() {
        return;
    }
    collect_files_depth(dir, root, ignore, out, 0, total);
}

fn collect_files_depth(
    dir: &Path,
    root: &Path,
    ignore: &HelmIgnore,
    out: &mut Vec<(String, String)>,
    depth: usize,
    total: &mut usize,
) {
    if depth > 16 || out.len() >= 10_000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        // never follow symlinks out of the chart, and never read
        // special files (a FIFO template would block the load)
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
        let rel = if cfg!(windows) {
            rel.replace('\\', "/")
        } else {
            rel.to_string()
        };
        if file_type.is_dir() {
            if !ignore.is_ignored(&rel, true) || ignore.has_negation() {
                collect_files_depth(&path, root, ignore, out, depth + 1, total);
            }
        } else if file_type.is_file() {
            if ignore.is_ignored(&rel, false) {
                continue;
            }
            if entry
                .metadata()
                .map(|m| m.len() > MAX_CHART_FILE_BYTES)
                .unwrap_or(false)
            {
                *total = MAX_CHART_TOTAL_BYTES + 1;
                continue;
            }
            let Some(content) = read_chart_text(&path) else {
                continue;
            };
            push_capped(out, total, rel, content);
        }
    }
}

// Async wrappers (#89): chart loading/rendering is blocking fs
// (and, for OCI, a curl subprocess), so async callers run it on
// the blocking pool instead of stalling the executor. The sync
// functions stay for sync callers/tests.
pub(crate) async fn load_chart_async(path: PathBuf) -> Result<Chart> {
    tokio::task::spawn_blocking(move || load_chart(&path))
        .await
        .map_err(|e| anyhow::anyhow!("chart load task: {e}"))?
}

pub(crate) async fn load_chart_bytes_async(bytes: Vec<u8>) -> Result<Chart> {
    tokio::task::spawn_blocking(move || load_chart_bytes(&bytes))
        .await
        .map_err(|e| anyhow::anyhow!("chart load task: {e}"))?
}

/// Render a chart on the blocking pool, with a live `lookup`
/// callback for install/upgrade (offline renders pass `None`
/// and `lookup` returns an empty dict, like Helm).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn render_chart_opts_async_lookup(
    chart: Chart,
    release_name: String,
    namespace: String,
    values: Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
    lookup: Option<LookupFn>,
) -> Result<Vec<(String, String)>> {
    tokio::task::spawn_blocking(move || {
        let _guard = install_lookup(lookup);
        render_chart_opts(
            &chart,
            &release_name,
            &namespace,
            &values,
            revision,
            is_upgrade,
            include_tests,
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!("chart render task: {e}"))?
}

pub fn merge_values(base: &Value, overlay: &Value) -> Value {
    match (base, overlay) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = a.clone();
            for (key, value) in b {
                if value.is_null() {
                    out.remove(key);
                    continue;
                }
                let merged = match out.get(key) {
                    Some(existing) => merge_values(existing, value),
                    None => value.clone(),
                };
                out.insert(key.clone(), merged);
            }
            Value::Object(out)
        }
        (_, overlay) => overlay.clone(),
    }
}

pub fn set_value_parsed(values: &mut Value, path: &str, parsed: Value) {
    // Path segments: `a.b[0].c`, `a[0][1]`; null deletes the key.
    #[derive(Clone)]
    enum Seg {
        Key(String),
        Idx(usize),
    }
    let mut segs = Vec::new();
    for part in path.split('.') {
        let mut rest = part;
        if let Some(open) = rest.find('[') {
            if open > 0 {
                segs.push(Seg::Key(rest[..open].to_string()));
            }
            rest = &rest[open..];
            while rest.starts_with('[') {
                let Some(close) = rest.find(']') else { break };
                if let Ok(i) = rest[1..close].parse::<usize>() {
                    segs.push(Seg::Idx(i));
                }
                rest = &rest[close + 1..];
            }
            if !rest.is_empty() {
                segs.push(Seg::Key(rest.to_string()));
            }
        } else if !part.is_empty() {
            segs.push(Seg::Key(part.to_string()));
        }
    }
    // `--set a[50000000]=x` would expand an array to the index,
    // and a path with 100k dots builds a Value nested deep
    // enough to overflow clone/drop recursion. Refuse both
    // (the caller has no error channel; the set is dropped).
    if segs.is_empty()
        || segs.len() > 256
        || segs
            .iter()
            .any(|seg| matches!(seg, Seg::Idx(i) if *i > 100_000))
    {
        return;
    }
    fn ensure(cur: &mut Value, seg: &Seg) {
        match seg {
            Seg::Key(_) if !cur.is_object() => *cur = json!({}),
            Seg::Idx(_) if !cur.is_array() => *cur = json!([]),
            _ => {}
        }
    }
    let mut cur = values;
    for (i, seg) in segs.iter().enumerate() {
        let last = i + 1 == segs.len();
        ensure(cur, seg);
        match seg {
            Seg::Key(key) => {
                let obj = cur.as_object_mut().unwrap();
                if last {
                    obj.insert(key.clone(), parsed.clone());
                    return;
                }
                cur = obj.entry(key.clone()).or_insert(json!({}));
            }
            Seg::Idx(idx) => {
                let arr = cur.as_array_mut().unwrap();
                while arr.len() <= *idx {
                    arr.push(Value::Null);
                }
                if last {
                    arr[*idx] = parsed.clone();
                    return;
                }
                cur = &mut arr[*idx];
            }
        }
    }
}

pub struct Renderer {
    /// Named templates; RefCell so a `define`/`block` encountered
    /// while rendering (e.g. inside tpl) registers like Go's.
    defines: std::cell::RefCell<BTreeMap<String, Rc<Vec<Node>>>>,
    /// Pre-parsed template files (#30): include-by-path used to
    /// re-tokenize/re-parse on every call (ingress-nginx hot path).
    /// Rc so rendering a file / including it never clones the AST;
    /// the chart-name-prefixed and bare keys share one parse.
    parsed_files: BTreeMap<String, Rc<Vec<Node>>>,
    /// AST cache for tpl/render of repeated template strings.
    ast_cache: std::cell::RefCell<std::collections::HashMap<String, Rc<Vec<Node>>>>,
    /// Root context after template mutations ($.Values...), shared
    /// across template files of one chart like Helm's values map.
    /// Rc: handing the root to each template file is a refcount
    /// bump, not a deep clone of the whole values tree.
    root_override: std::cell::RefCell<Option<Rc<Value>>>,
    /// kubectl `-o go-template` prints `<no value>` for a missing
    /// key (Go's default missingkey mode); Helm strips it to "".
    pub(crate) missing_no_value: bool,
}

/// Is `subchart_name` disabled by a `condition:` (or `tags:`) entry
/// in the parent chart's dependencies, given parent values (#72)?
/// `condition` is a comma-separated list of value paths; the first
/// path that resolves to a boolean decides, paths that do not exist
/// are skipped (`condition: nonexistent.flag,sub.enabled`).
pub fn dependency_disabled(chart: &Chart, subchart_name: &str, values: &Value) -> bool {
    // Values themselves are arbitrary user data, so condition/tag
    // lookups into `values` stay dynamic; the dependency list is
    // typed ChartMeta.
    for dep in chart.meta().dependencies {
        if dep.name.as_deref() != Some(subchart_name) && dep.alias.as_deref() != Some(subchart_name)
        {
            continue;
        }
        if let Some(condition) = &dep.condition {
            for path in condition.split(',') {
                let mut cur = values;
                let mut found = true;
                for part in path.trim().split('.') {
                    match cur.get(part) {
                        Some(next) => cur = next,
                        None => {
                            found = false;
                            break;
                        }
                    }
                }
                if found && let Some(enabled) = cur.as_bool() {
                    return !enabled;
                }
            }
        }
        if !dep.tags.is_empty() {
            // Helm tags: a dependency runs when any of its tags is
            // true, and is disabled when every named tag is false.
            let states: Vec<bool> = dep
                .tags
                .iter()
                .filter_map(|tag| {
                    values
                        .get("tags")
                        .and_then(|tags| tags.get(tag.as_str()))
                        .and_then(|v| v.as_bool())
                })
                .collect();
            if !states.is_empty() && states.iter().all(|enabled| !enabled) {
                return true;
            }
        }
    }
    false
}

/// helm-oxide CLI entry point. Dispatch/flag parsing still
/// live under `crate::kubectl` (shared `GlobalOpts`); see
/// `crate::cli_shared` for the remaining coupling (#85).
pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run(crate::cli_shared::prefixed_args("helm", args)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(template: &str) -> Result<String> {
        render_with_defines(template, &[])
    }

    fn render_with_defines(template: &str, defines: &[(&str, &str)]) -> Result<String> {
        let mut map = BTreeMap::new();
        for (name, body) in defines {
            let tokens = tokenize(body);
            let mut pos = 0;
            map.insert(name.to_string(), Rc::new(parse_nodes(&tokens, &mut pos).0));
        }
        let renderer = Renderer {
            defines: std::cell::RefCell::new(map),
            parsed_files: BTreeMap::new(),
            ast_cache: Default::default(),
            root_override: Default::default(),
            missing_no_value: false,
        };
        renderer.render(
            template,
            &json!({"Values": {
                "d": {"a": 1},
                "emptyMap": {},
                "items": [{"name": "a"}, {"name": "b"}],
                "self": "{{ tpl .Values.self . }}",
            }}),
        )
    }

    #[test]
    fn adversarial_range_lookup_and_zero_arg_fns() {
        // Fuzz: zero-arg / piped forms of variadic dict fns
        // panicked on args[1..].
        for template in [
            "{{ pluck }}",
            "{{ \"x\" | pluck }}",
            "{{ without }}",
            "{{ \"x\" | without }}",
            "{{ omit }}",
            "{{ \"x\" | omit }}",
            "{{ pick }}",
            "{{ \"x\" | pick }}",
        ] {
            assert!(render(template).is_ok(), "{template}");
        }
        // Piped dict is pluck's last dict.
        assert_eq!(
            render(r#"{{ dict "a" 7 | pluck "a" | first }}"#).unwrap(),
            "7"
        );
        // Range over a string: byte index + rune code point.
        assert_eq!(
            render(r#"{{ range $i, $c := "aé" }}{{ $i }}:{{ $c }};{{ end }}"#).unwrap(),
            "0:97;1:233;"
        );
        // Range over non-iterables errors; nil takes else.
        assert!(render("{{ range 1.5 }}x{{ end }}").is_err());
        assert!(render("{{ range true }}x{{ end }}").is_err());
        assert_eq!(
            render("{{ range nil }}x{{ else }}empty{{ end }}").unwrap(),
            "empty"
        );
        // Nested ranges trip the budget instead of running
        // effectively forever (100^5 with an empty-ish body).
        let nested = format!(
            "{}x{}",
            "{{ range $i := until 100 }}".repeat(5),
            "{{ end }}".repeat(5)
        );
        assert!(render(&nested).is_err());
        // lookup: offline {} but arity/type errors are clear;
        // an installed callback is actually consulted.
        assert!(render(r#"{{ lookup "v1" "ConfigMap" }}"#).is_err());
        assert!(render(r#"{{ lookup "v1" "ConfigMap" "ns" 3 }}"#).is_err());
        {
            let _guard = install_lookup(Some(std::sync::Arc::new(|api, kind, ns, name| {
                Ok(json!({"apiVersion": api, "kind": kind,
                              "metadata": {"namespace": ns, "name": name}}))
            })));
            assert_eq!(
                render(r#"{{ (lookup "v1" "Secret" "prod" "tls").metadata.name }}"#).unwrap(),
                "tls"
            );
        }
        assert_eq!(
            render(r#"{{ lookup "v1" "Secret" "prod" "tls" | toJson }}"#).unwrap(),
            "{}"
        );
        // getHostByName resolves instead of echoing; junk is "".
        assert_eq!(
            render(r#"{{ getHostByName "127.0.0.1" }}"#).unwrap(),
            "127.0.0.1"
        );
        let localhost = render(r#"{{ getHostByName "localhost" }}"#).unwrap();
        assert!(
            localhost == "127.0.0.1" || localhost == "::1",
            "localhost resolved to {localhost:?}"
        );
        assert_eq!(render(r#"{{ getHostByName "bad host:80" }}"#).unwrap(), "");
        // No NXDOMAIN assertion: some resolvers wildcard-resolve
        // even .invalid names, so "" is not guaranteed there.
    }

    #[test]
    fn dict_aliasing_var_include_and_range() {
        // $e := $d shares storage
        assert_eq!(
            render(r#"{{- $d := dict }}{{- $e := $d }}{{- $_ := set $e "b" 2 }}{{$d.b}}"#).unwrap(),
            "2"
        );
        // nested alias both directions, transitive chain
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := $d }}{{- $f := $e.sub }}{{- $_ := set $f "b" 1 }}{{$d.sub.b}}"#
            )
            .unwrap(),
            "1"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := get $d "sub" }}{{- $_ := set $d.sub "b" 2 }}{{$e.b}}"#
            )
            .unwrap(),
            "2"
        );
        // containment: dict holding $d
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $o := dict "inner" $d }}{{- $_ := set $o.inner "b" 3 }}{{$d.b}}"#
            )
            .unwrap(),
            "3"
        );
        // include argument mutated via dot (incl. nested include)
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "mutate" $d }}{{$d.k}}"#,
                &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "outer" $d }}{{$d.k}}"#,
                &[
                    ("outer", r#"{{- include "mutate" . }}"#),
                    ("mutate", r#"{{- $_ := set . "k" "v" }}"#),
                ],
            )
            .unwrap(),
            "v"
        );
        // include of .Values subdict and dict literal containing $d
        assert_eq!(
            render_with_defines(
                r#"{{- include "mutate" .Values.d }}{{ .Values.d.k }}"#,
                &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "mutateInner" (dict "inner" $d) }}{{$d.k}}"#,
                &[("mutateInner", r#"{{- $_ := set .inner "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        // define-local shadowing does not leak into the caller
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict "k" "outer" }}{{- include "shadow" $d }}{{$d.k}}"#,
                &[(
                    "shadow",
                    r#"{{- $d := dict }}{{- $_ := set $d "k" "inner" }}"#,
                )],
            )
            .unwrap(),
            "outer"
        );
        // range item and range dot share storage with the list
        assert_eq!(
            render(
                r#"{{- $list := list (dict) (dict) }}{{- range $i, $item := $list }}{{- $_ := set $item "seen" true }}{{- end }}{{(index $list 1).seen}}"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            render(
                r#"{{- $list := list (dict) }}{{- range $list }}{{- $_ := set . "seen" true }}{{- end }}{{(index $list 0).seen}}"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            render(
                r#"{{- range $i, $item := .Values.items }}{{- $_ := set $item "seen" true }}{{- end }}{{(index .Values.items 0).seen}}"#
            )
            .unwrap(),
            "true"
        );
        // with dot / with variable
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 }}{{- with $d }}{{- $_ := set . "b" 2 }}{{ end }}{{$d.b}}"#
            )
            .unwrap(),
            "2"
        );
        // merge/unset through an alias
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 }}{{- $e := $d }}{{- $_ := mergeOverwrite $e (dict "b" 2) }}{{$d.b}}"#
            )
            .unwrap(),
            "2"
        );
        // deepCopy and reassignment break aliasing; replacing a
        // parent key detaches the old child alias
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $e := deepCopy $d }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $e := $d }}{{- $e = dict }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := $d.sub }}{{- $_ := set $d "sub" (dict "x" 1) }}{{- $_ := set $e "b" 2 }}{{$d.sub.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        // .Values mutation visible later in the same template
        assert_eq!(
            render(r#"{{- $_ := set .Values.d "z" 9 }}{{ .Values.d.z }}"#).unwrap(),
            "9"
        );
    }

    #[test]
    fn set_mutates_nested_and_parenthesized_destinations() {
        assert_eq!(
            render(r#"{{- $d := dict "sub" (dict) -}}{{- $_ := set $d.sub "b" 2 -}}{{$d.sub.b}}"#)
                .unwrap(),
            "2"
        );
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $_ := set ($d) "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }

    #[test]
    fn piped_value_and_source_forms_mutate() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $_ := 2 | set $d "b" -}}{{$d.b}}"#).unwrap(),
            "2"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 -}}{{- $s := dict "b" 2 -}}{{- $_ := $s | mergeOverwrite $d -}}{{$d.a}}-{{$d.b}}"#
            )
            .unwrap(),
            "1-2"
        );
        assert_eq!(
            render(r#"{{- $d := dict "b" 2 -}}{{- $_ := "b" | unset $d -}}{{$d.b}}"#).unwrap(),
            ""
        );
    }

    #[test]
    fn malformed_set_unset_merge_error_instead_of_silent_null() {
        assert!(render(r#"{{- $d := dict -}}{{- $_ := set $d -}}"#).is_err());
        assert!(render(r#"{{- $s := "x" -}}{{- $_ := set $s "b" 2 -}}"#).is_err());
        assert!(render(r#"{{- $d := dict -}}{{- $_ := unset $d -}}"#).is_err());
        assert!(render(r#"{{- $_ := mergeOverwrite "x" (dict) -}}"#).is_err());
    }

    #[test]
    fn issue19_template_regressions() {
        assert_eq!(
            render(r#"{{- list "x" "y" "x" | mustUniq | join "," }}"#).unwrap(),
            "x,y"
        );
        assert!(render(r#"{{- list "x" | nosuchfn }}"#).is_err());
        assert_eq!(
            render(r#"{{ .Values.emptyMap | default dict | kindOf }}"#).unwrap(),
            "map"
        );
        assert_eq!(render(r#"{{ coalesce nil "" "ok" }}"#).unwrap(), "ok");
        assert_eq!(
            render(r#"{{ if nil }}yes{{ else }}no{{ end }}"#).unwrap(),
            "no"
        );
        assert_eq!(
            render(r#"{{ lookup "v1" "ConfigMap" "default" "x" | toJson }}"#).unwrap(),
            "{}"
        );
        assert_eq!(render(r#"{{ "a\nb" | quote }}"#).unwrap(), r#""a\nb""#);
        assert_eq!(
            render(r#"{{ fromJson "{\"k\":[1,2]}" | toJson }}"#).unwrap(),
            r#"{"k":[1,2]}"#
        );
        assert_eq!(
            render(r#"{{ regexReplaceAll "[0-9]+" "a1b22c" "X" }}"#).unwrap(),
            "aXbXc"
        );
        assert_eq!(
            render(r#"{{ regexSplit "[,;]" "a,b;c" -1 | join "|" }}"#).unwrap(),
            "a|b|c"
        );
        assert_eq!(render(r#"{{ snakecase "fooBar" }}"#).unwrap(), "foo_bar");
        assert_eq!(render(r#"{{ camelcase "foo_bar" }}"#).unwrap(), "FooBar");
        assert_eq!(render(r#"{{ duration "90" }}"#).unwrap(), "1m30s");
        assert_eq!(render(r#"{{ (splitn "-" 2 "a-b-c")._1 }}"#).unwrap(), "b-c");
        assert_eq!(
            render(r#"{{ range $i := 3 }}{{ $i }}{{ end }}"#).unwrap(),
            "012"
        );
        assert_eq!(
            render(r#"{{ range $i := 5 }}{{ if eq $i 2 }}{{ break }}{{ end }}{{ $i }}{{ end }}"#)
                .unwrap(),
            "01"
        );
    }

    #[test]
    fn oci_url_validation() {
        assert!(oci_validate_url("https://registry.example.com/v2/", false).is_ok());
        assert!(oci_validate_url("http://registry.example.com/v2/", false).is_err());
        assert!(oci_validate_url("file:///etc/passwd", false).is_err());
        assert!(oci_validate_url("https://169.254.169.254/latest/", false).is_err());
        assert!(oci_validate_url("http://localhost:5000/v2/", true).is_ok());
        // #70 SSRF bypass shapes.
        for bad in [
            "https://[::1]/v2/",
            "https://[::1]:5000/v2/",
            "https://LOCALHOST/v2/",
            "https://Metadata.Google.Internal/v2/",
            "https://x@169.254.169.254/v2/",
            "https://127.0.0.1#x",
            "https://localhost./v2/",
            "https://0.0.0.0/v2/",
            "https://127.0.0.2/v2/",
            "https://169.254.170.2/v2/",
            "https://[fd00:ec2::254]/v2/",
            "https://[::ffff:127.0.0.1]/v2/",
            "https://[fe80::1]/v2/",
            "https://%31%32%37.0.0.1/v2/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        }
        assert!(oci_validate_url("https://auth.docker.io/token", false).is_ok());
        // #80 non-dotted-decimal IPv4 (inet_aton) bypasses.
        for bad in [
            "https://2130706433/v2/",
            "https://0x7f000001/v2/",
            "https://0177.0.0.1/v2/",
            "https://127.1/v2/",
            "https://0/v2/",
            "https://0xa9fea9fe/latest/",
            "https://2852039166/latest/",
            "https://169.254.43518/latest/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
            assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
        }
        // #80 plain_http still blocks IMDS/link-local/metadata, but
        // allows a local registry.
        for bad in [
            "http://169.254.169.254/latest/",
            "http://169.254.170.2/",
            "http://[fd00:ec2::254]/",
            "http://[fe80::1]/",
            "http://metadata.google.internal/",
        ] {
            assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
        }
        assert!(oci_validate_url("http://127.0.0.1:5000/v2/", true).is_ok());
        assert!(oci_validate_url("https://8.8.8.8/v2/", false).is_ok());
        // Private/ULA/CGNAT literals are internal too: previously
        // only loopback/link-local were listed here, and the HTTP
        // layer then skipped DNS vetting for literal internal
        // hosts, so a realm/redirect could reach the LAN.
        for bad in [
            "https://192.168.1.1/v2/",
            "https://10.0.0.5/v2/",
            "https://172.16.0.9/v2/",
            "https://100.64.0.1/v2/",
            "https://[fd00::1]/v2/",
            "https://[::ffff:192.168.1.1]/v2/",
            "https://0X7f000001/v2/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        }
        // #70 realm trust.
        assert!(oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io/token"
        ));
        assert!(oci_realm_trusted("ghcr.io", "https://ghcr.io/token"));
        assert!(!oci_realm_trusted(
            "ghcr.io",
            "https://evil.example.com/token"
        ));
        assert!(!oci_realm_trusted(
            "registry.foo.co.uk",
            "https://auth.evil.co.uk/token"
        ));
        assert!(!oci_realm_trusted(
            "10.0.0.1:5000",
            "https://10.0.0.2/token"
        ));
        // #80 multi-tenant suffixes: sibling tenant is not trusted,
        // exact host is.
        for (registry, realm) in [
            ("myreg.azurecr.io", "https://evil.azurecr.io/token"),
            (
                "1234.dkr.ecr.us-east-1.amazonaws.com",
                "https://evil.amazonaws.com/token",
            ),
            ("us-docker.pkg.dev", "https://evil.pkg.dev/token"),
            ("gcr.io", "https://evil.gcr.io/token"),
            ("iad.ocir.io", "https://evil.ocir.io/token"),
        ] {
            assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
        }
        assert!(oci_realm_trusted(
            "myreg.azurecr.io",
            "https://myreg.azurecr.io/token"
        ));
        // Same domain, different port: a different service must
        // not receive registry credentials.
        assert!(!oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io:8443/token"
        ));
        assert!(oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io:443/token"
        ));
        assert!(!oci_realm_trusted(
            "registry.example.com:5000",
            "https://auth.example.com/token"
        ));
        assert!(oci_realm_trusted(
            "registry.example.com:5000",
            "https://auth.example.com:5000/token"
        ));
        assert!(!oci_realm_trusted(
            "localhost:5000",
            "http://localhost:2375/token"
        ));
        // #80 challenge fields match only at parameter boundaries.
        assert_eq!(
            oci_challenge_field(
                "Bearer xrealm=\"https://evil.example.com\", realm=\"https://auth.example.com\"",
                "realm"
            )
            .as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(
            oci_challenge_field("Bearer realm = \"https://a.example.com\"", "realm").as_deref(),
            Some("https://a.example.com")
        );
    }

    #[test]
    fn oci_ref_parsing() {
        let r = parse_oci_ref("oci://registry-1.docker.io/bitnamicharts/redis:20.0.0").unwrap();
        assert_eq!(r.host, "registry-1.docker.io");
        assert_eq!(r.repository, "bitnamicharts/redis");
        assert_eq!(r.reference.as_deref(), Some("20.0.0"));
        let r = parse_oci_ref("oci://localhost:5000/charts/web").unwrap();
        assert_eq!(r.host, "localhost:5000");
        assert_eq!(r.repository, "charts/web");
        assert_eq!(r.reference, None);
        let digest = format!("sha256:{}", "a".repeat(64));
        let r = parse_oci_ref(&format!("oci://ghcr.io/foo/bar@{digest}")).unwrap();
        assert_eq!(r.reference.as_deref(), Some(digest.as_str()));
        assert!(parse_oci_ref("oci://ghcr.io/Foo/Bar").is_err());
        assert!(parse_oci_ref("oci://ghcr.io").is_err());
        // Repository/tag/digest are interpolated into request
        // paths with credentials attached: traversal and query
        // injection shapes must not parse.
        for bad in [
            "oci://ghcr.io/../../admin",
            "oci://ghcr.io/foo/../bar",
            "oci://ghcr.io/foo//bar",
            "oci://ghcr.io/foo/bar:../../tags",
            "oci://ghcr.io/foo/bar:v1?x=1",
            "oci://ghcr.io/foo/bar@sha256:../../blobs",
            "oci://ghcr.io/foo/bar@sha256:abc123",
            "oci://user@ghcr.io/foo/bar",
            "oci://ghcr.io:badport/foo/bar",
        ] {
            assert!(parse_oci_ref(bad).is_err(), "{bad}");
        }
        // Query escaping is over UTF-8 bytes, not codepoints.
        assert_eq!(url_query_escape("a é/"), "a%20%C3%A9%2F");
        // Challenge params: case-insensitive names, and a quoted
        // value containing `realm="..."` must not spoof the field.
        assert_eq!(
            oci_challenge_field("Bearer Realm=\"https://auth.example.com\"", "realm").as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(
            oci_challenge_field(
                "Bearer error=\"x realm=\\\"https://evil.example.com\\\"\", realm=\"https://auth.example.com\"",
                "realm"
            )
            .as_deref(),
            Some("https://auth.example.com")
        );
    }

    #[test]
    fn issue48_comments_parens_and_keyword_dot() {
        // Comment containing a whole action must be stripped whole,
        // including its trim markers.
        assert_eq!(
            render("a  \n{{- /* note {{- if }} still comment */ -}}  \nb").unwrap(),
            "ab"
        );
        assert_eq!(render("a\n{{/* note {{- if }} */}}\nb").unwrap(), "a\n\nb");
        assert_eq!(render("a{{/* {{ .Values.d }} */}}b").unwrap(), "ab");
        assert_eq!(render("a {{- /* x */}}b").unwrap(), "ab");
        // Parenthesized pipeline head: stages after `)` must run.
        let out = render(r#"{{ (randAlphaNum 8)|b64enc|quote }}"#).unwrap();
        assert_eq!(out.len(), 14, "{out}"); // quoted 12-char b64 of 8 bytes
        assert!(out.starts_with('"') && out.ends_with('"'), "{out}");
        assert_eq!(
            render(r#"{{ (tpl .Values.missing .) | default "fallback" }}"#).unwrap(),
            "fallback"
        );
        assert_eq!(render(r#"{{ ("hi") | upper }}"#).unwrap(), "HI");
        // Parenthesized include piped to nindent (bitnami affinities:
        // matchLabels rendered null before this).
        assert_eq!(
            render_with_defines(
                r#"matchLabels: {{- (include "labels" (dict "context" .)) | nindent 2 }}"#,
                &[("labels", "app: web")],
            )
            .unwrap(),
            "matchLabels:\n  app: web"
        );
        // Keyword directly followed by a field: no space required.
        assert_eq!(
            render(r#"{{- with.Values.d }}{{ .a }}{{- end }}"#).unwrap(),
            "1"
        );
        assert_eq!(
            render(r#"{{- if.Values.d }}yes{{- else }}no{{- end }}"#).unwrap(),
            "yes"
        );
        assert_eq!(
            render(r#"{{- range.Values.items }}{{ .name }}{{- end }}"#).unwrap(),
            "ab"
        );
        assert_eq!(render(r#"{{ (dict "a" "x").a | upper }}"#).unwrap(), "X");
        assert_eq!(
            render(r#"{{- if.Values.missing }}a{{- else if.Values.d }}b{{- else }}c{{- end }}"#)
                .unwrap(),
            "b"
        );
        assert_eq!(
            render(r#"{{- block "greeting" . }}hello{{- end }}"#).unwrap(),
            "hello"
        );
    }

    #[test]
    fn issue72_range_print_condition_and_doc_separator() {
        // Single-variable range binds the value, not index/key.
        assert_eq!(
            render(r#"{{- range $v := .Values.items }}{{ $v.name }}{{ end }}"#).unwrap(),
            "ab"
        );
        assert_eq!(
            render(r#"{{- range $v := list "x" "y" }}{{ $v }}{{ end }}"#).unwrap(),
            "xy"
        );
        assert_eq!(
            render(r#"{{- range $v := dict "k1" "v1" "k2" "v2" }}{{ $v }}{{ end }}"#).unwrap(),
            "v1v2"
        );
        // Two-variable range still binds key then value.
        assert_eq!(
            render(r#"{{- range $i, $v := list "x" "y" }}{{ $i }}={{ $v }};{{ end }}"#).unwrap(),
            "0=x;1=y;"
        );
        // Piped print/println/cat/printf take the pipe as last arg.
        assert_eq!(
            render(r#"{{ "hello" | print | quote }}"#).unwrap(),
            "\"hello\""
        );
        assert_eq!(render(r#"{{ print "a" "b" }}"#).unwrap(), "ab");
        assert_eq!(render(r#"{{ "b" | print "a" }}"#).unwrap(), "ab");
        assert_eq!(render(r#"{{ "b" | cat "a" }}"#).unwrap(), "a b");
        assert_eq!(render(r#"{{ "x" | printf "%s-%s" "y" }}"#).unwrap(), "y-x");
        // ---# glued separator is split.
        assert_eq!(
            fix_doc_separators("---# Source: x\nkind: ConfigMap\n"),
            "---\n# Source: x\nkind: ConfigMap\n"
        );
        assert_eq!(fix_doc_separators("kind: Pod\n"), "kind: Pod\n");

        // Disabled subchart: comma condition with a nonexistent first
        // path, _helpers.tpl collision, deployment.yaml collision.
        let root = std::env::temp_dir().join(format!("kube-oxide-issue72-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, content: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "Chart.yaml",
            "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: sub\n    version: 1.0.0\n    condition: nonexistent.flag,sub.enabled\n",
        );
        write("values.yaml", "sub:\n  enabled: false\n");
        write(
            "templates/_helpers.tpl",
            "{{- define \"who\" -}}parent{{- end -}}",
        );
        write(
            "templates/deployment.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {{ include \"who\" . }}\n---\n{{- /* note */ -}}\n# Source: x\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm\n",
        );
        write(
            "charts/sub/Chart.yaml",
            "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
        );
        write("charts/sub/values.yaml", "enabled: true\n");
        write(
            "charts/sub/templates/_helpers.tpl",
            "{{- define \"who\" -}}sub{{- end -}}",
        );
        write(
            "charts/sub/templates/deployment.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: sub-deployment\n",
        );
        write(
            "charts/sub/templates/service.yaml",
            "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-service\n",
        );
        let chart = load_chart(&root).unwrap();
        assert!(dependency_disabled(
            &chart,
            "sub",
            &json!({"sub": {"enabled": false}})
        ));
        assert!(!dependency_disabled(
            &chart,
            "sub",
            &json!({"sub": {"enabled": true}})
        ));
        let rendered = render_chart(
            &chart,
            "rel",
            "ns",
            &json!({"sub": {"enabled": false}}),
            1,
            false,
        )
        .unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: parent"), "{all}");
        assert!(!all.contains("sub-deployment"), "{all}");
        assert!(!all.contains("sub-service"), "{all}");
        assert!(all.contains("---\n# Source: x"), "{all}");
        assert!(!all.contains("---#"), "{all}");
        // Enabled: subchart renders, parent file still wins bare path.
        let rendered = render_chart(
            &chart,
            "rel",
            "ns",
            &json!({"sub": {"enabled": true}}),
            1,
            false,
        )
        .unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: parent"), "{all}");
        assert!(all.contains("sub-deployment"), "{all}");
        assert!(all.contains("sub-service"), "{all}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn issue48_cert_generation() {
        let out = render(
            r#"{{- $ca := genCA "my-ca" 365 -}}
{{- $leaf := genSignedCert "web" (list "127.0.0.1") (list "web.local") 365 $ca -}}
{{- $self := genSelfSignedCert "solo" (list) (list "solo.local") 30 -}}
ca-cert:{{ $ca.Cert | trunc 27 }}
ca-key:{{ $ca.Key | trunc 31 }}
leaf-cert:{{ $leaf.Cert | trunc 27 }}
leaf-key:{{ $leaf.Key | trunc 31 }}
self-cert:{{ $self.Cert | trunc 27 }}
ecdsa:{{ genPrivateKey "ecdsa" | trunc 31 }}
ed25519:{{ genPrivateKey "ed25519" | trunc 31 }}"#,
        )
        .unwrap();
        assert!(out.contains("ca-cert:-----BEGIN CERTIFICATE-----"), "{out}");
        assert!(out.contains("ca-key:-----BEGIN PRIVATE KEY-----"), "{out}");
        assert!(
            out.contains("leaf-cert:-----BEGIN CERTIFICATE-----"),
            "{out}"
        );
        assert!(
            out.contains("leaf-key:-----BEGIN PRIVATE KEY-----"),
            "{out}"
        );
        assert!(
            out.contains("self-cert:-----BEGIN CERTIFICATE-----"),
            "{out}"
        );
        assert!(out.contains("ecdsa:-----BEGIN PRIVATE KEY-----"), "{out}");
        assert!(out.contains("ed25519:-----BEGIN PRIVATE KEY-----"), "{out}");
        // Ring cannot generate RSA/DSA keys: clear error, not a
        // silently wrong key type. (FIPS/aws-lc builds do RSA.)
        #[cfg(not(feature = "fips"))]
        assert!(render(r#"{{ genPrivateKey "rsa" }}"#).is_err());
        assert!(render(r#"{{ genPrivateKey "dsa" }}"#).is_err());
        assert!(render(r#"{{ genCA "ca" 0 }}"#).is_err());
        // buildCustomCert round-trips base64 PEM like sprig.
        assert_eq!(
            render(r#"{{- $c := buildCustomCert "Y2VydA==" "a2V5" -}}{{ $c.Cert }}/{{ $c.Key }}"#)
                .unwrap(),
            "cert/key"
        );
    }

    #[test]
    fn chart_metadata_annotations_for_bitnami_fips() {
        // common.fips.enabled: eq "true" .Chart.Annotations.fips.
        // Missing Annotations dropped OPENSSL_FIPS from bitnami
        // deployments.
        let chart = Chart {
            name: "scratchapp".into(),
            version: "1.2.3".into(),
            app_version: "4.5.6".into(),
            chart_yaml: "apiVersion: v2\nname: scratchapp\nversion: 1.2.3\n\
                         annotations:\n  fips: \"true\"\n  category: Database\n"
                .into(),
            templates: vec![(
                "templates/cm.yaml".into(),
                "{{ .Chart.Annotations.fips }} {{ .Chart.Annotations.category }} \
                 {{ .Chart.ApiVersion }} {{ .Chart.Name }}"
                    .into(),
            )],
            dir: PathBuf::from("/tmp/nonexistent-chart-issue48"),
            ..Default::default()
        };
        let rendered = render_chart(&chart, "rel", "ns", &json!({}), 1, false).unwrap();
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].1, "true Database v2 scratchapp");
    }

    #[test]
    fn variable_reassignment() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $d = set $d "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }

    #[test]
    fn adversarial_template_semantics() {
        // Go comparisons: numeric types compare across int/float,
        // eq takes any number of candidates, strings order.
        assert_eq!(render(r#"{{ eq 1 1.0 }}"#).unwrap(), "true");
        assert_eq!(render(r#"{{ ne 1 1.0 }}"#).unwrap(), "false");
        assert_eq!(render(r#"{{ eq "a" "b" "a" }}"#).unwrap(), "true");
        assert_eq!(
            render(r#"{{ gt "b" "a" }} {{ lt "a" "b" }}"#).unwrap(),
            "true true"
        );
        assert_eq!(
            render(r#"{{ ge 2.0 2 }} {{ le 2 2.0 }}"#).unwrap(),
            "true true"
        );
        // Sprig arithmetic casts operands (floats truncate, numeric
        // strings parse) and must not panic on overflow / div-zero.
        assert_eq!(render(r#"{{ add 1.5 2 }} {{ add "1" 2 }}"#).unwrap(), "3 3");
        assert!(render(r#"{{ add 9223372036854775807 1 }}"#).is_err());
        assert!(render(r#"{{ mul 9223372036854775807 2 }}"#).is_err());
        assert!(render(r#"{{ div 5 0 }}"#).is_err());
        assert!(render(r#"{{ mod 5 0 }}"#).is_err());
        // printf format specifiers charts actually use.
        assert_eq!(
            render(r#"{{ printf "%05d|%-8s|%.2f|%q|%t|%x|%%" 42 "hi" 3.14159 "a\"b" true 255 }}"#)
                .unwrap(),
            "00042|hi      |3.14|\"a\\\"b\"|true|ff|%"
        );
        assert_eq!(render(r#"{{ printf "%s-%d" "web" 3 }}"#).unwrap(), "web-3");
        // Block-scoped declarations do not leak; reassignment of an
        // outer variable inside a block still persists.
        assert_eq!(
            render(r#"{{- $x := 1 }}{{- if true }}{{- $x := 2 }}{{ end }}{{ $x }}"#).unwrap(),
            "1"
        );
        assert_eq!(
            render(r#"{{- $x := 1 }}{{- if true }}{{- $x = 2 }}{{ end }}{{ $x }}"#).unwrap(),
            "2"
        );
        // Range variables go out of scope at {{ end }}.
        assert!(render(r#"{{- range $v := list "a" }}{{ end }}{{ $v }}"#).is_err());
        assert!(render(r#"{{ $undefined }}"#).is_err());
        // Malformed templates error instead of rendering partial.
        assert!(render(r#"{{ if true }}unclosed"#).is_err());
        assert!(render(r#"{{ end }}"#).is_err());
        assert!(render(r#"{{ else }}"#).is_err());
        assert_eq!(
            render(
                r#"{{- $x := "outer" }}{{- range list 1 }}{{- $x := "inner" }}{{ end }}{{ $x }}"#
            )
            .unwrap(),
            "outer"
        );
        // break/continue inside an included template or tpl is
        // not inside the caller's range: Go rejects it when that
        // template is parsed, rather than truncating the caller.
        assert!(
            render_with_defines(
                r#"{{- range list 1 2 }}{{ include "b" . }}{{ . }}{{ end }}"#,
                &[("b", "{{ break }}")],
            )
            .is_err()
        );
        assert!(render(r#"{{ tpl "{{ break }}" . }}after"#).is_err());
        // Recursive tpl and deeply nested blocks error, not abort
        // the process with a stack overflow.
        assert!(render(r#"{{ tpl .Values.self . }}"#).is_err());
        let nested = format!(
            "{}x{}",
            "{{ if true }}".repeat(2000),
            "{{ end }}".repeat(2000)
        );
        assert!(render(&nested).is_err());
        // Masterminds semver constraints used for kubeVersion.
        assert!(semver_satisfies("1.2.x", "1.2.9"));
        assert!(semver_satisfies(">=1.2,<1.5 || >=2.0", "2.1.0"));
        assert!(!semver_satisfies("^0.2.3", "0.3.0"));
        assert!(semver_satisfies("^0.2.3", "0.2.9"));
        assert!(semver_satisfies("!=1.2.3", "1.2.4"));
        assert!(semver_satisfies("1.2", "1.2.9"));
        assert!(!semver_satisfies("1.2", "1.3.0"));
    }

    #[test]
    fn go_template_strictness_regressions() {
        // Deep missing key: final missing is nil (missingkey=zero),
        // traversing through it errors like Helm.
        assert_eq!(render(r#"{{ .Values.missing }}"#).unwrap(), "");
        assert_eq!(
            render(r#"{{ .Values.missing | default "fallback" }}"#).unwrap(),
            "fallback"
        );
        assert_eq!(
            render(r#"{{- if .Values.missing }}a{{- else }}b{{- end }}"#).unwrap(),
            "b"
        );
        let err = render(r#"{{ .Values.missing.deep }}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("nil pointer evaluating"), "{err}");
        assert!(render(r#"{{ .Values.d.missing.deep }}"#).is_err());
        assert!(render(r#"{{ $.Values.missing.deep }}"#).is_err());
        assert!(render(r#"{{- $d := dict }}{{- $d.missing.deep }}"#).is_err());
        assert!(render(r#"{{ (dict).missing.deep }}"#).is_err());
        // Parenthesized nil ChainNode short-circuits (#94,
        // cert-manager): (.Values.d.missing).deep is nil.
        assert_eq!(
            render(r#"{{ if (.Values.d.missing).deep }}yes{{ else }}no{{ end }}"#).unwrap(),
            "no"
        );
        assert_eq!(
            render(r#"{{ if (.Values.d.missing).deep.deeper }}yes{{ else }}no{{ end }}"#).unwrap(),
            "no"
        );
        assert_eq!(render(r#"{{ (dict).missing }}"#).unwrap(), "");
        // and/or short-circuit (Go text/template): cert-manager
        // v1.22 guards a nil $tlsConfig behind `or (not ...)`.
        assert_eq!(
            render(
                r#"{{- $c := dict }}{{- $t := default $c.tlsConfig "" }}{{ if or (not $c.tlsConfig) (and (not $t.dynamic) (not $t.filesystem)) }}dyn{{ else }}fs{{ end }}"#
            )
            .unwrap(),
            "dyn"
        );
        assert_eq!(
            render(r#"{{ and false .Values.missing.deep }} {{ or true .Values.missing.deep }}"#)
                .unwrap(),
            "false true"
        );
        // Non-short-circuited arms still error on nil chains.
        assert!(render(r#"{{ and true .Values.missing.deep }}"#).is_err());
        assert!(render(r#"{{ or false .Values.missing.deep }}"#).is_err());
        // Field on a scalar errors; existing deep paths still work.
        assert!(render(r#"{{ .Values.d.a.deep }}"#).is_err());
        assert_eq!(render(r#"{{ .Values.d.a }}"#).unwrap(), "1");
        // eq/ne: incompatible kinds error, nil comparison stays usable.
        assert!(render(r#"{{ eq 1 "1" }}"#).is_err());
        assert!(render(r#"{{ ne 1 "1" }}"#).is_err());
        assert!(render(r#"{{ eq true "true" }}"#).is_err());
        assert!(render(r#"{{ eq (dict) (dict) }}"#).is_err());
        assert_eq!(
            render(r#"{{ eq 1 1.0 }} {{ eq "a" "a" }}"#).unwrap(),
            "true true"
        );
        assert_eq!(
            render(r#"{{ eq .Values.missing nil }} {{ eq .Values.d nil }}"#).unwrap(),
            "true false"
        );
        // len: only string/slice/map.
        assert!(render(r#"{{ len 5 }}"#).is_err());
        assert!(render(r#"{{ len .Values.missing }}"#).is_err());
        assert!(render(r#"{{ len true }}"#).is_err());
        assert_eq!(
            render(r#"{{ len "abc" }} {{ len .Values.items }} {{ len .Values.d }}"#).unwrap(),
            "3 2 1"
        );
        // slice: bounds are errors, not clamped; strings slice too.
        assert!(
            render(r#"{{ list 1 2 3 | slice 1 99 | toJson }}"#)
                .unwrap_err()
                .to_string()
                .contains("slice bounds out of range")
        );
        assert!(render(r#"{{ slice (list 1 2 3) -1 }}"#).is_err());
        assert!(render(r#"{{ slice (list 1 2 3) 2 1 }}"#).is_err());
        assert!(render(r#"{{ slice (list 1 2 3) "1" }}"#).is_err());
        assert!(render(r#"{{ slice 5 1 }}"#).is_err());
        assert_eq!(
            render(r#"{{ slice (list 1 2 3) 1 }} {{ slice "hello" 1 3 }}"#).unwrap(),
            "[2 3] el"
        );
        // printf verbs do not coerce mismatched types.
        assert_eq!(render(r#"{{ printf "%d" "5" }}"#).unwrap(), "%!d(string=5)");
        assert_eq!(render(r#"{{ printf "%s" 5 }}"#).unwrap(), "%!s(int64=5)");
        assert_eq!(
            render(r#"{{ printf "%f" "1.5" }}"#).unwrap(),
            "%!f(string=1.5)"
        );
        assert_eq!(
            render(r#"{{ printf "%t" "true" }}"#).unwrap(),
            "%!t(string=true)"
        );
        assert_eq!(
            render(r#"{{ printf "%d" 1.5 }}"#).unwrap(),
            "%!d(float64=1.5)"
        );
        assert!(render(r#"{{ printf 5 }}"#).is_err());
        // Correctly typed printf is unchanged.
        assert_eq!(
            render(r#"{{ printf "%s-%d-%.1f-%t" "web" 3 1.5 true }}"#).unwrap(),
            "web-3-1.5-true"
        );
        // typeOf: values/arithmetic integers are int64 (see the
        // documented int-literal deviation in eval_extra).
        assert_eq!(render(r#"{{ typeOf .Values.d.a }}"#).unwrap(), "int64");
        assert_eq!(render(r#"{{ typeOf 1.5 }}"#).unwrap(), "float64");
        assert_eq!(render(r#"{{ typeIs "int" 1 }}"#).unwrap(), "true");
        // break/continue outside a range and assignment to an
        // undeclared variable are Go parse errors, not no-ops.
        assert!(render(r#"{{ break }}"#).is_err());
        assert!(render(r#"{{ continue }}"#).is_err());
        assert!(render(r#"{{ if true }}{{ break }}{{ end }}"#).is_err());
        assert_eq!(
            render(r#"{{ range .Values.items }}{{ break }}{{ .name }}{{ end }}done"#).unwrap(),
            "done"
        );
        assert!(render(r#"{{ $x = 2 }}"#).is_err());
        assert_eq!(render(r#"{{ $x := 1 }}{{ $x = 2 }}{{ $x }}"#).unwrap(), "2");
        // Builtin arity: extra/missing arguments error, not
        // silently ignored; no a[0] indexing syntax.
        for bad in [
            r#"{{ len "a" "b" }}"#,
            r#"{{ not 1 2 }}"#,
            r#"{{ and }}"#,
            r#"{{ or }}"#,
            r#"{{ gt 1 }}"#,
            r#"{{ gt 1 2 3 }}"#,
            r#"{{ index }}"#,
            r#"{{ .Values.items[0] }}"#,
        ] {
            assert!(render(bad).is_err(), "{bad}");
        }
        assert_eq!(render(r#"{{ and 1 2 }} {{ or 0 3 }}"#).unwrap(), "2 3");
    }

    #[test]
    fn packaged_tgz_subchart_renders() {
        // `helm dependency update` leaves charts/<sub>-<ver>.tgz;
        // it must render (and contribute defines) like a directory.
        let root = std::env::temp_dir().join(format!("kube-oxide-tgzsub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, content: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "Chart.yaml",
            "apiVersion: v2\nname: parent\nversion: 1.0.0\n",
        );
        write("values.yaml", "sub:\n  msg: packaged\n");
        write(
            "templates/cm.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ include \"sub.who\" . }}\n",
        );
        let mut tar_bytes = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            for (path, content) in [
                (
                    "sub/Chart.yaml",
                    "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
                ),
                ("sub/values.yaml", "msg: default\n"),
                (
                    "sub/templates/_helpers.tpl",
                    "{{- define \"sub.who\" -}}sub-helper{{- end -}}",
                ),
                (
                    "sub/templates/svc.yaml",
                    "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-svc-{{ .Values.msg }}\n",
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o644);
                tar.append_data(&mut header, path, content.as_bytes())
                    .unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        let tgz = root.join("charts/sub-1.0.0.tgz");
        std::fs::create_dir_all(tgz.parent().unwrap()).unwrap();
        std::fs::write(&tgz, &tar_bytes).unwrap();
        let chart = load_chart(&root).unwrap();
        let rendered = render_chart(&chart, "rel", "ns", &chart.values.clone(), 1, false).unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: sub-helper"), "{all}");
        assert!(all.contains("name: sub-svc-packaged"), "{all}");
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn render_bombs_are_bounded() {
        // Per-operation caps compose: pipelined repeat multiplies.
        assert!(
            render(r#"{{ "x" | repeat 100 | repeat 100 | repeat 100 | repeat 100 }}"#).is_err()
        );
        // Nested ranges with an empty body visit no output nodes.
        assert!(
            render(r#"{{ range until 3000 }}{{ range until 3000 }}{{ end }}{{ end }}"#).is_err()
        );
        // Branching includes double work per level (depth is fine).
        let mut defines: Vec<(String, String)> = vec![("a0".into(), "x".into())];
        for i in 1..=12 {
            defines.push((
                format!("a{i}"),
                format!(
                    r#"{{{{ include "a{}" . }}}}{{{{ include "a{}" . }}}}"#,
                    i - 1,
                    i - 1
                ),
            ));
        }
        let refs: Vec<(&str, &str)> = defines
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_str()))
            .collect();
        assert!(render_with_defines(r#"{{ include "a12" . }}"#, &refs).is_err());
        // Self-referential dict growth is depth-capped.
        assert!(
            render(
                r#"{{- $d := dict }}{{- range until 300 }}{{- $_ := set $d "self" $d }}{{- end }}done"#
            )
            .is_err()
        );
        // Else-if chains are nesting-capped, not stack overflow.
        let chain = format!(
            "{{{{ if false }}}}a{}b{{{{ end }}}}",
            "{{ else if false }}".repeat(2000)
        );
        assert!(render(&chain).is_err());
        // Ordinary templates still render.
        assert_eq!(render(r#"{{ "ab" | repeat 3 }}"#).unwrap(), "ababab");
        assert_eq!(
            render(r#"{{ range until 3 }}{{ . }}{{ end }}"#).unwrap(),
            "012"
        );
    }

    #[test]
    fn set_value_parsed_caps_index_and_depth() {
        let mut values = json!({});
        set_value_parsed(&mut values, "a[100001]", json!("x"));
        assert_eq!(values, json!({}));
        set_value_parsed(&mut values, "a[2]", json!("x"));
        assert_eq!(values["a"][2], "x");
        let deep = format!("{}x", "a.".repeat(300));
        let mut values = json!({});
        set_value_parsed(&mut values, &deep, json!(1));
        assert_eq!(values, json!({}));
    }

    #[cfg(unix)]
    #[test]
    fn load_chart_refuses_symlink_escapes_and_bad_names() {
        let root = std::env::temp_dir().join(format!(
            "kube-oxide-sec-{}-{}",
            std::process::id(),
            crate::fsutil::random_suffix()
        ));
        let chart = root.join("chart");
        let outside = root.join("outside");
        std::fs::create_dir_all(chart.join("templates")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "SECRET-OUTSIDE\n").unwrap();
        std::fs::write(
            chart.join("Chart.yaml"),
            "apiVersion: v2\nname: probe\nversion: 1.0.0\n",
        )
        .unwrap();
        std::fs::write(
            chart.join("templates/cm.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\n",
        )
        .unwrap();
        // Symlinked README / values.yaml must not pull outside files in.
        std::os::unix::fs::symlink(outside.join("secret.txt"), chart.join("README.md")).unwrap();
        let loaded = load_chart(&chart).unwrap();
        assert!(!loaded.readme.contains("SECRET"), "{:?}", loaded.readme);
        std::os::unix::fs::symlink(outside.join("secret.txt"), chart.join("values.yaml")).unwrap();
        assert!(load_chart(&chart).is_err());
        std::fs::remove_file(chart.join("values.yaml")).unwrap();
        // Symlinked templates/ dir must not render outside files.
        std::fs::remove_dir_all(chart.join("templates")).unwrap();
        std::fs::write(
            outside.join("evil.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: evil\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, chart.join("templates")).unwrap();
        let loaded = load_chart(&chart).unwrap();
        assert!(loaded.templates.is_empty(), "{:?}", loaded.templates);
        // Oversized template file fails the load, not read whole
        // and not silently dropped.
        std::fs::remove_file(chart.join("templates")).unwrap();
        std::fs::create_dir_all(chart.join("templates")).unwrap();
        let big = std::fs::File::create(chart.join("templates/big.yaml")).unwrap();
        big.set_len(33 * 1024 * 1024).unwrap();
        drop(big);
        assert!(load_chart(&chart).is_err());
        std::fs::remove_file(chart.join("templates/big.yaml")).unwrap();
        // Chart name with a newline (manifest injection) is refused.
        std::fs::write(
            chart.join("Chart.yaml"),
            "apiVersion: v2\nname: \"a\\n---\\nkind: Secret\"\nversion: 1.0.0\n",
        )
        .unwrap();
        assert!(load_chart(&chart).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_chart_honors_helmignore() {
        let root = crate::fsutil::private_temp_dir("kube-oxide-ignore").unwrap();
        let chart = root.path().join("chart");
        let write = |rel: &str, content: &str| {
            let path = chart.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "Chart.yaml",
            "apiVersion: v2\nname: probe\nversion: 1.0.0\n",
        );
        write("values.yaml", "msg: from-values\n");
        write(
            ".helmignore",
            "# secrets stay local\n*.key\nsecrets/\n!secrets/keep.txt\ntemplates/ignored.yaml\nvalues.yaml\ncharts/hidden\n",
        );
        write(
            "templates/cm.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\ndata:\n  key: {{ .Files.Get \"tls.key\" | quote }}\n  keep: {{ .Files.Get \"secrets/keep.txt\" | quote }}\n",
        );
        write(
            "templates/ignored.yaml",
            "apiVersion: v1\nkind: Secret\nmetadata:\n  name: ignored\n",
        );
        write("templates/.hidden.yaml", "kind: Secret\n");
        write("tls.key", "SECRETKEY\n");
        write("secrets/token.txt", "SECRETTOKEN\n");
        write("secrets/keep.txt", "keep\n");
        write(
            "charts/hidden/Chart.yaml",
            "apiVersion: v2\nname: hidden\nversion: 1.0.0\n",
        );
        write(
            "charts/hidden/templates/svc.yaml",
            "apiVersion: v1\nkind: Service\nmetadata:\n  name: hidden\n",
        );
        let loaded = load_chart(&chart).unwrap();
        // Ignored template and templates/ dotfile are not loaded;
        // ignored values.yaml contributes nothing.
        assert_eq!(loaded.templates.len(), 1, "{:?}", loaded.templates);
        assert_eq!(loaded.values, json!({}));
        // .Files excludes ignored files but keeps the negation.
        let rendered =
            render_chart(&loaded, "rel", "ns", &loaded.values.clone(), 1, false).unwrap();
        assert_eq!(rendered.len(), 1, "{rendered:?}");
        assert!(!rendered[0].1.contains("SECRET"), "{rendered:?}");
        assert!(rendered[0].1.contains("keep"), "{rendered:?}");
        // Ignored subchart does not render.
        assert!(
            !rendered.iter().any(|(_, c)| c.contains("hidden")),
            "{rendered:?}"
        );
    }

    #[test]
    fn adversarial_go_sprig_semantics() {
        // printf: %#o/%#08x prefixes, %.0d, %x on strings, %q on
        // ints, %e/%g exponent forms, star width, %v composites,
        // and Go's MISSING/EXTRA/BADINDEX markers.
        assert_eq!(
            render(r#"{{ printf "%#08x|%#o|%.0d|%x|%q|%e|%.3g|%*d" 255 8 0 "ab" 65 1234567.0 12345.0 5 42 }}"#)
                .unwrap(),
            "0x0000ff|010||6162|'A'|1.234567e+06|1.23e+04|   42"
        );
        assert_eq!(
            render(r#"{{ printf "%v|%v|%v" (dict "b" 2 "a" 1) (list 1 "x") 1000000.0 }}"#).unwrap(),
            "map[a:1 b:2]|[1 x]|1e+06"
        );
        assert_eq!(render(r#"{{ printf "%s" }}"#).unwrap(), "%!s(MISSING)");
        assert_eq!(
            render(r#"{{ printf "hi" 1 }}"#).unwrap(),
            "hi%!(EXTRA int64=1)"
        );
        assert_eq!(
            render(r#"{{ printf "%[0]s" "a" }}"#).unwrap(),
            "%!s(BADINDEX)"
        );
        assert_eq!(
            render(r#"{{ printf "%U|%b" 65 5 }}"#).unwrap(),
            "U+0041|101"
        );
        // Date layouts: single-digit fields, fractional seconds,
        // zone offsets; toDate parses a layout, dateModify and
        // dateInZone actually move/convert the instant.
        assert_eq!(
            render(r#"{{ date "2006-1-2 3:4:5 PM" "2026-03-04T15:06:07Z" }}"#).unwrap(),
            "2026-3-4 3:6:7 PM"
        );
        assert_eq!(
            render(r#"{{ date "2006-01-02T15:04:05.000Z07:00" "2026-03-04T15:06:07.123+05:30" }}"#)
                .unwrap(),
            "2026-03-04T15:06:07.123+05:30"
        );
        assert_eq!(
            render(r#"{{ toDate "02 Jan 2006" "04 Mar 2026" | date "2006-01-02" }}"#).unwrap(),
            "2026-03-04"
        );
        assert_eq!(
            render(
                r#"{{ dateModify "24h" (toDate "2006-01-02" "2026-01-02") | date "2006-01-02" }}"#
            )
            .unwrap(),
            "2026-01-03"
        );
        assert_eq!(
            render(r#"{{ dateInZone "2006-01-02 15:04" "2026-01-02T03:04:05+05:30" "UTC" }}"#)
                .unwrap(),
            "2026-01-01 21:34"
        );
        assert_eq!(render(r#"{{ durationSec "2h45m" }}"#).unwrap(), "9900");
        assert_eq!(render(r#"{{ duration 90 }}"#).unwrap(), "1m30s");
        assert_eq!(
            render(r#"{{ unixEpoch (toDate "2006-01-02" "1970-01-02") }}"#).unwrap(),
            "86400"
        );
        // Regex: RE2 class escapes and \Q..\E in every function,
        // must* errors, regexSplit n=0.
        assert_eq!(
            render(r#"{{ regexReplaceAll "[\w-\.]+" "a-b.c!" "X" }}"#).unwrap(),
            "X!"
        );
        assert_eq!(
            render(r#"{{ regexMatch "\\Qa+b\\E" "a+b" }}"#).unwrap(),
            "true"
        );
        assert_eq!(
            render(r#"{{ regexSplit "," "a,b" 0 | len }}"#).unwrap(),
            "0"
        );
        assert!(render(r#"{{ mustRegexMatch "[" "x" }}"#).is_err());
        assert!(render(r#"{{ mustRegexReplaceAll "[" "x" "y" }}"#).is_err());
        // Semver: prerelease precedence, metadata, spaced
        // operators, partial hyphen ranges, semver fields.
        assert_eq!(
            render(r#"{{ semverCompare ">=1.2.3" "1.2.3-alpha" }}"#).unwrap(),
            "false"
        );
        assert_eq!(
            render(r#"{{ semverCompare ">= 1.2" "1.5.0" }}"#).unwrap(),
            "true"
        );
        assert_eq!(
            render(r#"{{ semverCompare "1.2 - 2.3" "2.3.9" }}"#).unwrap(),
            "true"
        );
        assert_eq!(
            render(r#"{{ (semver "1.2.3-alpha+build").Patch }}/{{ (semver "1.2.3-alpha+build").Prerelease }}/{{ (semver "1.2.3-alpha+build").Metadata }}"#)
                .unwrap(),
            "3/alpha/build"
        );
        // Piped dict/list forms and multi-dict keys.
        assert_eq!(
            render(r#"{{ dict "a" 1 "b" 2 | dig "a" "def" }}"#).unwrap(),
            "1"
        );
        assert_eq!(
            render(r#"{{ dict "a" 1 "b" 2 | omit "a" | toJson }}"#).unwrap(),
            r#"{"b":2}"#
        );
        assert_eq!(
            render(r#"{{ dict "a" 1 "b" 2 | pick "a" | toJson }}"#).unwrap(),
            r#"{"a":1}"#
        );
        assert_eq!(
            render(r#"{{ list 1 2 3 | without 1 | toJson }}"#).unwrap(),
            "[2,3]"
        );
        assert_eq!(
            render(r#"{{ keys (dict "a" 1) (dict "b" 2) | sortAlpha | join "," }}"#).unwrap(),
            "a,b"
        );
        assert_eq!(
            render(r#"{{ list 1 2 3 | slice 1 | toJson }}"#).unwrap(),
            "[2,3]"
        );
        // index/split/quote/cat/print/title Go semantics.
        assert!(render(r#"{{ index (list "a" "b") -1 }}"#).is_err());
        assert!(render(r#"{{ index (list "a") 5 }}"#).is_err());
        assert_eq!(
            render(r#"{{ splitList "" "abc" | join "|" }}"#).unwrap(),
            "a|b|c"
        );
        assert_eq!(render(r#"{{ quote "a" "b" }}"#).unwrap(), r#""a" "b""#);
        assert_eq!(render(r#"{{ cat "a" "" " b " }}"#).unwrap(), "a b");
        assert_eq!(render(r#"{{ print 1 2 }}"#).unwrap(), "1 2");
        assert_eq!(
            render(r#"{{ title "hello-world  foo" }}"#).unwrap(),
            "Hello-World  Foo"
        );
        assert!(render(r#"{{ dict "a" }}"#).is_err());
        // Trim markers need whitespace: {{-3}} is -3.
        assert_eq!(render("{{-3}}").unwrap(), "-3");
        assert_eq!(render("a  {{- 3}}").unwrap(), "a3");
        // Literals: hex/octal/binary/underscores, char literals,
        // \x and octal string escapes.
        assert_eq!(
            render(r#"{{ 0x10 }} {{ 0o17 }} {{ 0b101 }} {{ 1_000 }} {{ 'a' }}"#).unwrap(),
            "16 15 5 1000 97"
        );
        assert_eq!(render(r#"{{ "\x41\101" }}"#).unwrap(), "AA");
        // Numeric kind/type and float printing.
        assert_eq!(
            render(r#"{{ floor 1.9 }} {{ float64 3 }} {{ kindOf 1 }} {{ kindIs "float64" 1 }}"#)
                .unwrap(),
            "1 3 int64 false"
        );
        assert_eq!(
            render(r#"{{ addf 1.5 2 }} {{ max 1 5 3 }} {{ min 1 5 3 }}"#).unwrap(),
            "3.5 5 1"
        );
        assert_eq!(render(r#"{{ until -3 | toJson }}"#).unwrap(), "[0,-1,-2]");
        assert_eq!(render(r#"{{ seq -3 }}"#).unwrap(), "1 0 -1 -2 -3");
        assert_eq!(
            render(r#"{{ base "/" }} {{ dir "/" }} {{ base "" }}"#).unwrap(),
            "/ / ."
        );
        assert_eq!(render(r#"{{ urlquery "a b&c" }}"#).unwrap(), "a+b%26c");
        assert_eq!(
            render(r#"{{ abbrevboth 3 9 "123456789012" }}"#).unwrap(),
            "123...012"
        );
        // Defines register at parse time (branch not taken, or
        // after the include in a tpl), and block pipelines keep
        // all their arguments.
        assert_eq!(
            render(r#"{{ if false }}{{ define "late" }}L{{ end }}{{ end }}{{ include "late" . }}"#)
                .unwrap(),
            "L"
        );
        assert_eq!(
            render(r#"{{ tpl "{{ include \"x\" . }}{{ define \"x\" }}X{{ end }}" . }}"#).unwrap(),
            "X"
        );
        assert_eq!(
            render(r#"{{ block "blk" dict "a" 1 }}{{ .a }}{{ end }}"#).unwrap(),
            "1"
        );
        assert!(render(r#"{{- $d := dict }}{{ $d.x = 1 }}"#).is_err());
        assert_eq!(
            render(
                r#"{{ hasPrefix "ab" "abc" }} {{ hasSuffix "bc" "abc" }} {{ trimall "$" "$$a$$" }}"#
            )
            .unwrap(),
            "true true a"
        );
    }
}
