use super::*;

/// Label selector match: k=v, k!=v, k, !k, k in (a,b), comma = AND.
/// Malformed selectors match nothing: kubectl rejects them, and a
/// delete/prune filter must never widen on a typo (e.g. an
/// unbalanced `app in (web` previously matched `app=web`).
pub fn selector_matches(selector: &str, labels: &Value) -> bool {
    let get = |k: &str| labels.get(k).and_then(|v| v.as_str());
    // Split on commas not inside parentheses; unbalanced parens
    // are malformed.
    let mut parts = Vec::new();
    let mut depth: i64 = 0;
    let mut cur = String::new();
    for c in selector.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(cur.clone());
                cur.clear();
                continue;
            }
            _ => {}
        }
        if depth < 0 {
            return false;
        }
        cur.push(c);
    }
    if depth != 0 {
        return false;
    }
    if !cur.trim().is_empty() || selector.trim_end().ends_with(',') {
        parts.push(cur);
    }
    // k8s label key: [dns-prefix/]name, name <= 63 chars, alnum
    // at both ends, [-_.] inside. Label value: <= 63, same shape
    // (empty value is allowed).
    let valid_name = |n: &str| {
        !n.is_empty()
            && n.len() <= 63
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && n.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
    };
    let valid_key = |k: &str| match k.split_once('/') {
        Some((prefix, name)) => {
            !prefix.is_empty()
                && prefix.len() <= 253
                && !prefix.contains('/')
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-.".contains(c))
                && prefix
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && prefix
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && valid_name(name)
        }
        None => valid_name(k),
    };
    let valid_value = |v: &str| v.is_empty() || valid_name(v);
    if parts.is_empty() {
        return selector.trim().is_empty();
    }
    parts.iter().all(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        for (op, negated) in [("notin", true), ("in", false)] {
            // `k in (a,b)`, `k in(a,b)`, `k notin (a)`.
            let marker = format!(" {op}");
            if let Some((k, rest)) = part.split_once(&marker) {
                let rest = rest.trim();
                if !rest.starts_with('(') {
                    continue;
                }
                let Some(inner) = rest.strip_circumfix('(', ')') else {
                    return false;
                };
                if !valid_key(k.trim()) {
                    return false;
                }
                let vals: Vec<&str> = inner.split(',').map(|s| s.trim()).collect();
                if vals.is_empty() || !vals.iter().all(|v| valid_value(v) && !v.is_empty()) {
                    return false;
                }
                return match get(k.trim()) {
                    Some(v) => vals.contains(&v) != negated,
                    None => negated,
                };
            }
        }
        if let Some((k, v)) = part.split_once("!=") {
            return valid_key(k.trim()) && valid_value(v.trim()) && get(k.trim()) != Some(v.trim());
        }
        if let Some((k, v)) = part.split_once("==").or_else(|| part.split_once('=')) {
            return valid_key(k.trim()) && valid_value(v.trim()) && get(k.trim()) == Some(v.trim());
        }
        if let Some(k) = part.strip_prefix('!') {
            return valid_key(k.trim()) && get(k.trim()).is_none();
        }
        valid_key(part) && get(part).is_some()
    })
}

pub(crate) fn field_matches(selector: &str, obj: &Value) -> bool {
    selector.split(',').all(|part| {
        let part = part.trim();
        let (k, v, neg) = if let Some((k, v)) = part.split_once("!=") {
            (k, v, true)
        } else if let Some((k, v)) = part.split_once("==") {
            (k, v, false)
        } else if let Some((k, v)) = part.split_once('=') {
            (k, v, false)
        } else {
            return false;
        };
        let v = v.trim();
        // Generic dotted-path lookup (#146): any resource/field,
        // not just Pod keys. Missing field matches only empty
        // equality (spec.nodeName= = unscheduled); `!=` with a
        // value on a missing field matches nothing (delete safety).
        let pointer = format!(
            "/{}",
            k.trim()
                .split('.')
                .map(|seg| seg.replace('~', "~0").replace('/', "~1"))
                .collect::<Vec<_>>()
                .join("/")
        );
        // Unknown top-level field matches nothing (typo safety);
        // known roots absent on this object still follow != rules.
        let root = k.trim().split('.').next().unwrap_or("");
        if obj.get(root).is_none()
            && !matches!(
                root,
                "metadata"
                    | "spec"
                    | "status"
                    | "type"
                    | "kind"
                    | "apiVersion"
                    | "data"
                    | "stringData"
            )
        {
            return false;
        }
        let actual = obj.pointer(&pointer);
        let actual_str = match actual {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Bool(b)) => Some(b.to_string()),
            Some(Value::Number(n)) => Some(n.to_string()),
            Some(Value::Null) | None => None,
            Some(other) => Some(other.to_string()),
        };
        match actual_str {
            Some(a) => (a == v) != neg,
            // Missing field: equals only empty; !=<value> and
            // != (non-empty) both match, like apiserver.
            None => {
                if neg {
                    !v.is_empty()
                } else {
                    v.is_empty()
                }
            }
        }
    })
}

pub(crate) fn filter_objects(opts: &GlobalOpts, objects: Vec<Value>) -> Vec<Value> {
    objects
        .into_iter()
        .filter(|obj| {
            if let Some(sel) = &opts.selector {
                let labels = labels_value(&crate::types::KubeObject::parse(obj).metadata);
                if !selector_matches(sel, &labels) {
                    return false;
                }
            }
            // Server-side fieldSelector filtering already applied in
            // get_target; local fallback only when not passed server-side (#146).
            if let Some(fs) = &opts.field_selector
                && !field_matches(fs, obj)
            {
                return false;
            }
            true
        })
        .collect()
}

/// List with selectors pushed to the apiserver (label selector
/// always; field selector only for universally supported
/// metadata.name/namespace terms), then re-checked locally so
/// a server ignoring selectors cannot widen a mutation set.
pub(crate) async fn list_filtered(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
) -> Result<Vec<Value>> {
    let field = opts.field_selector.as_deref().filter(|fs| {
        fs.split(',').all(|term| {
            let term = term.trim();
            term.starts_with("metadata.name=")
                || term.starts_with("metadata.name!=")
                || term.starts_with("metadata.namespace=")
                || term.starts_with("metadata.namespace!=")
        })
    });
    let (items, _) = client
        .list_with_rv_selectors(&def.gvr, ns, opts.selector.as_deref(), field)
        .await?;
    Ok(filter_objects(opts, items))
}

pub(crate) fn sort_objects(opts: &GlobalOpts, objects: &mut [Value]) {
    if let Some(sort_by) = &opts.sort_by {
        // `.metadata.creationTimestamp`, with `\.` for literal
        // dots in a key; pointer segments escape ~ and /.
        let mut segments: Vec<String> = Vec::new();
        let mut cur = String::new();
        let normalized = sort_by
            .trim()
            .strip_circumfix('{', '}')
            .unwrap_or(sort_by.trim());
        let mut chars = normalized.trim().trim_start_matches('.').chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                    }
                }
                '.' => segments.push(std::mem::take(&mut cur)),
                '[' => {
                    if !cur.is_empty() {
                        segments.push(std::mem::take(&mut cur));
                    }
                    let mut inner = String::new();
                    for c in chars.by_ref() {
                        if c == ']' {
                            break;
                        }
                        inner.push(c);
                    }
                    segments.push(
                        inner
                            .trim()
                            .trim_matches(|c| c == '\'' || c == '"')
                            .to_string(),
                    );
                }
                _ => cur.push(c),
            }
        }
        segments.push(cur);
        let path = segments
            .iter()
            .filter(|seg| !seg.is_empty())
            .map(|seg| format!("/{}", seg.replace('~', "~0").replace('/', "~1")))
            .collect::<String>();
        objects.sort_by(|a, b| {
            let av = a.pointer(&path).cloned().unwrap_or(Value::Null);
            let bv = b.pointer(&path).cloned().unwrap_or(Value::Null);
            match (&av, &bv) {
                (Value::Null, Value::Null) => std::cmp::Ordering::Equal,
                (Value::Null, _) => std::cmp::Ordering::Less,
                (_, Value::Null) => std::cmp::Ordering::Greater,
                // Numbers sort numerically (2 before 10), as
                // kubectl --sort-by does for numeric fields.
                (Value::Number(x), Value::Number(y)) => x
                    .as_f64()
                    .partial_cmp(&y.as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal),
                (Value::String(x), Value::String(y)) => x.cmp(y),
                (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
                _ => av.to_string().cmp(&bv.to_string()),
            }
        });
    } else {
        objects
            .sort_by(|a, b| (obj_namespace(a), obj_name(a)).cmp(&(obj_namespace(b), obj_name(b))));
    }
}

pub(crate) fn print_table(headers: &[String], rows: &[Vec<String>], no_headers: bool) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let render = |cells: &[String], is_header: bool| {
        let color = color_enabled();
        let cells: Vec<String> = cells
            .iter()
            .map(|c| {
                let clean = crate::ui::clean_text(c);
                if !color {
                    return clean;
                }
                if is_header {
                    return format!("\x1b[1;36m{clean}\x1b[0m");
                }
                match clean.as_str() {
                    "Running" | "Ready" | "Active" | "Bound" | "Available" | "deployed" => {
                        format!("\x1b[32m{clean}\x1b[0m")
                    }
                    "Pending" | "Terminating" | "ContainerCreating" | "WARN" => {
                        format!("\x1b[33m{clean}\x1b[0m")
                    }
                    "INFO" => format!("\x1b[36m{clean}\x1b[0m"),
                    s if s.contains("CrashLoop")
                        || s.contains("Error")
                        || s.contains("Failed")
                        || s.contains("NotReady") =>
                    {
                        format!("\x1b[31m{clean}\x1b[0m")
                    }
                    _ => clean,
                }
            })
            .collect();
        let visible: Vec<usize> = cells
            .iter()
            .map(|c| {
                // Width without ANSI color escapes.
                let mut n = 0;
                let mut chars = c.chars();
                while let Some(ch) = chars.next() {
                    if ch == '\x1b' {
                        for c2 in chars.by_ref() {
                            if c2 == 'm' {
                                break;
                            }
                        }
                    } else {
                        n += 1;
                    }
                }
                n
            })
            .collect();
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                line.push_str(cell);
            } else {
                line.push_str(cell);
                line.push_str(&" ".repeat(widths[i].saturating_sub(visible[i]) + 3));
            }
        }
        println!("{}", line.trim_end());
    };
    if !no_headers {
        render(headers, true);
    }
    for row in rows {
        render(row, false);
    }
}

pub(crate) fn labels_string(obj: &Value) -> String {
    let meta = crate::types::KubeObject::parse(obj).metadata;
    match meta.labels.as_ref() {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_deref().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(","),
        _ => "<none>".into(),
    }
}
