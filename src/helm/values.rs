use super::*;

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
    // Scan segments honoring `\.` (literal dot in a key, #114:
    // `--set 'a\.b=1'` is {"a.b": 1}, not nested a -> b) and
    // `a[0][1]` index segments.
    {
        let chars: Vec<char> = path.chars().collect();
        let mut i = 0;
        let mut key = String::new();
        let flush_key = |key: &mut String, segs: &mut Vec<Seg>| {
            if !key.is_empty() {
                segs.push(Seg::Key(std::mem::take(key)));
            }
        };
        while i < chars.len() {
            match chars[i] {
                '\\' if i + 1 < chars.len() => {
                    key.push(chars[i + 1]);
                    i += 2;
                }
                '.' => {
                    flush_key(&mut key, &mut segs);
                    i += 1;
                }
                '[' => {
                    // Index segment only for [digits]; a literal
                    // bracket in a key name stays in the key.
                    let mut j = i + 1;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > i + 1 && j < chars.len() && chars[j] == ']' {
                        flush_key(&mut key, &mut segs);
                        if let Ok(idx) = chars[i + 1..j].iter().collect::<String>().parse::<usize>()
                        {
                            segs.push(Seg::Idx(idx));
                        }
                        i = j + 1;
                        // `a[0].b`: the dot after an index is a
                        // separator, not an empty key.
                        if i < chars.len() && chars[i] == '.' {
                            i += 1;
                        }
                    } else {
                        key.push('[');
                        i += 1;
                    }
                }
                c => {
                    key.push(c);
                    i += 1;
                }
            }
        }
        flush_key(&mut key, &mut segs);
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

/// Parsed templates by name/path: (defines, parsed files), the
/// namespace shared between a chart and its subcharts.
pub(crate) type SharedTemplates = (
    BTreeMap<String, Rc<Vec<Node>>>,
    BTreeMap<String, Rc<Vec<Node>>>,
);

pub struct Renderer {
    /// Named templates; RefCell so a `define`/`block` encountered
    /// while rendering (e.g. inside tpl) registers like Go's.
    pub(crate) defines: std::cell::RefCell<BTreeMap<String, Rc<Vec<Node>>>>,
    /// Pre-parsed template files (#30): include-by-path used to
    /// re-tokenize/re-parse on every call (ingress-nginx hot path).
    /// Rc so rendering a file / including it never clones the AST;
    /// the chart-name-prefixed and bare keys share one parse.
    pub(crate) parsed_files: BTreeMap<String, Rc<Vec<Node>>>,
    /// AST cache for tpl/render of repeated template strings.
    pub(crate) ast_cache: std::cell::RefCell<std::collections::HashMap<String, Rc<Vec<Node>>>>,
    /// Root context after template mutations ($.Values...), shared
    /// across template files of one chart like Helm's values map.
    /// Rc: handing the root to each template file is a refcount
    /// bump, not a deep clone of the whole values tree.
    pub(crate) root_override: std::cell::RefCell<Option<Rc<Value>>>,
    /// kubectl `-o go-template` prints `<no value>` for a missing
    /// key (Go's default missingkey mode); Helm strips it to "".
    pub(crate) missing_no_value: bool,
}

/// Is `subchart_name` disabled by a `condition:` (or `tags:`) entry
/// in the parent chart's dependencies, given parent values (#72)?
/// `condition` is a comma-separated list of value paths; the first
/// path that resolves to a boolean decides, paths that do not exist
/// are skipped (`condition: nonexistent.flag,sub.enabled`).
/// The values key (and `.Chart.Name`) a subchart renders under:
/// its dependency `alias` when one is declared, else its name
/// (#114). `helm dependency update` unpacks an aliased chart
/// under `charts/<alias>`, but a hand-vendored `charts/<name>`
/// with a single aliased dependency still keys by the alias.
/// Directory/archive base name of a subchart entry:
/// `charts/<alias>`, `charts/<name>`, or packaged
/// `charts/<name>-<version>.tgz`.
pub fn subchart_base(subdir: &Path) -> String {
    let base = subdir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    base.strip_suffix(".tgz")
        .or_else(|| base.strip_suffix(".tar.gz"))
        .unwrap_or(&base)
        .to_string()
}

/// Instances one `charts/` entry renders as: (values key,
/// dependency declaration index). Two aliases of one chart
/// backed by a single packaged `charts/redis-1.0.0.tgz` (what
/// `helm dependency update` creates) instantiate once per alias
/// declaration (#150); an entry already unpacked under an
/// alias dir (`charts/primary`) is only that alias, and a
/// plain entry whose aliases all have their own dirs renders
/// nothing extra.
pub fn subchart_instances(
    chart: &Chart,
    subchart: &Chart,
    subdir: &Path,
    sibling_bases: &[String],
) -> Vec<(String, Option<usize>)> {
    let base = subchart_base(subdir);
    let deps = chart.meta().dependencies;
    if let Some((i, dep)) = deps
        .iter()
        .enumerate()
        .find(|(_, d)| d.alias.as_deref() == Some(base.as_str()))
    {
        return vec![(dep.alias.clone().unwrap_or(base), Some(i))];
    }
    let matching: Vec<(usize, &crate::types::ChartDependency)> = deps
        .iter()
        .enumerate()
        .filter(|(_, d)| d.name.as_deref() == Some(subchart.name.as_str()))
        .collect();
    if matching.is_empty() {
        return vec![(subchart.name.clone(), None)];
    }
    matching
        .into_iter()
        .filter(|(_, dep)| match &dep.alias {
            // Alias with its own charts/<alias> entry is
            // instantiated by that entry, not this one.
            Some(alias) => !sibling_bases.iter().any(|b| b == alias),
            None => true,
        })
        .map(|(i, dep)| {
            (
                dep.alias.clone().unwrap_or_else(|| subchart.name.clone()),
                Some(i),
            )
        })
        .collect()
}

pub fn dependency_disabled(chart: &Chart, subchart_name: &str, values: &Value) -> bool {
    // Values themselves are arbitrary user data, so condition/tag
    // lookups into `values` stay dynamic; the dependency list is
    // typed ChartMeta. An alias match wins over a name match so
    // one alias of a chart can be disabled without the other.
    let deps = chart.meta().dependencies;
    let alias_match = deps
        .iter()
        .any(|dep| dep.alias.as_deref() == Some(subchart_name));
    for dep in deps {
        if alias_match {
            if dep.alias.as_deref() != Some(subchart_name) {
                continue;
            }
        } else if dep.name.as_deref() != Some(subchart_name) {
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
