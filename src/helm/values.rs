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
