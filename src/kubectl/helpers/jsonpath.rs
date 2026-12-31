use super::*;

/// jsonpath: {.metadata.name}, {.items[*].metadata.name},
/// {.status.conditions[?(@.type=="Ready")].status},
/// {.metadata.annotations['note']}, escaped dots
/// {.metadata.annotations.kubectl\.kubernetes\.io/last-applied-configuration},
/// {range .items[*]}{.metadata.name}{"\n"}{end}
pub fn jsonpath(expr: &str, value: &Value) -> Vec<String> {
    // Filter/range nesting recurses; cap it so a malformed
    // expression cannot overflow the stack.
    if expr.matches("[?(").count() > 32 || expr.matches("{range").count() > 32 {
        return Vec::new();
    }
    let expr = expr.trim();
    // {range <path>}...{end}
    if let Some(rest) = expr.strip_prefix("{range ")
        && let Some((path, body)) = rest.split_once('}')
    {
        let body = body.trim_suffix("{end}");
        let mut out = Vec::new();
        for item in eval_path(
            path.trim()
                .strip_prefix('.')
                .filter(|_| !path.trim().starts_with(".."))
                .unwrap_or(path.trim()),
            value,
        ) {
            out.extend(jsonpath(body, item));
        }
        return out;
    }
    // Multiple {..} blocks with literal text between them.
    if expr.matches('{').count() > 1 || (expr.starts_with('{') && !expr.ends_with('}')) {
        let mut out = String::new();
        let mut rest = expr;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                break;
            };
            let inner = &rest[start + 1..start + end];
            if let Some(lit) = inner.strip_circumfix('"', '"') {
                out.push_str(&lit.replace("\\n", "\n").replace("\\t", "\t"));
            } else {
                out.push_str(&jsonpath(&format!("{{{inner}}}"), value).join(" "));
            }
            rest = &rest[start + end + 1..];
        }
        out.push_str(rest);
        return vec![out];
    }
    let path = expr.trim_start_matches('{').trim_end_matches('}');
    if let Some(lit) = path.strip_circumfix('"', '"') {
        return vec![lit.replace("\\n", "\n").replace("\\t", "\t")];
    }
    eval_path(
        path.trim()
            .strip_prefix('.')
            .filter(|_| !path.trim().starts_with(".."))
            .unwrap_or(path.trim()),
        value,
    )
    .iter()
    .map(|v| render_jsonpath_value(v))
    .collect()
}

/// Integral floats print as integers (1000000, not 1e+06 /
/// 1000000.0): objects built by kubectl carry int fields as
/// float64 upstream (kubectl#1928).
pub(crate) fn render_jsonpath_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 => {
                format!("{}", f as i64)
            }
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// Values (not stringified) for `-o jsonpath-as-json`: a single
/// object's `{.data}` is `[<data object>]`, a list's
/// `{.items[*].metadata.name}` is `["a","b"]` — never `[]` for a
/// single object nor double-encoded strings (#120).
pub fn jsonpath_values(expr: &str, value: &Value) -> Vec<Value> {
    let expr = expr.trim();
    if let Some(rest) = expr.strip_prefix("{range ")
        && let Some((path, body)) = rest.split_once('}')
    {
        let body = body.trim_suffix("{end}");
        let mut out = Vec::new();
        for item in eval_path(
            path.trim()
                .strip_prefix('.')
                .filter(|_| !path.trim().starts_with(".."))
                .unwrap_or(path.trim()),
            value,
        ) {
            out.extend(jsonpath_values(body, item));
        }
        return out;
    }
    let path = expr.trim_start_matches('{').trim_end_matches('}');
    if let Some(lit) = path.strip_circumfix('"', '"') {
        return vec![Value::String(lit.replace("\\n", "\n").replace("\\t", "\t"))];
    }
    eval_path(
        path.trim()
            .strip_prefix('.')
            .filter(|_| !path.trim().starts_with(".."))
            .unwrap_or(path.trim()),
        value,
    )
    .into_iter()
    .cloned()
    .collect()
}

fn eval_path<'a>(path: &str, value: &'a Value) -> Vec<&'a Value> {
    // Split on unescaped dots outside brackets/quotes.
    // `..` is recursive descent, kept as its own segment.
    let mut segments: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = path.chars().peekable();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match c {
            '\\' if depth == 0 && quote.is_none() => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '\'' | '"' if depth > 0 => {
                if quote == Some(c) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(c);
                }
                cur.push(c);
            }
            '[' if quote.is_none() => {
                depth += 1;
                cur.push(c);
            }
            ']' if quote.is_none() => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            '.' if depth == 0 && quote.is_none() && chars.peek() == Some(&'.') => {
                chars.next();
                if !cur.is_empty() {
                    segments.push(std::mem::take(&mut cur));
                }
                segments.push("..".to_string());
            }
            '.' if depth == 0 && quote.is_none() => {
                segments.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    segments.push(cur);
    eval_path_segments(&segments, value)
}

fn eval_path_segments<'a>(segments: &[String], value: &'a Value) -> Vec<&'a Value> {
    let bracket_close = |rest: &str| -> Option<usize> {
        let mut quote: Option<u8> = None;
        let mut depth = 0usize;
        for (i, b) in rest.bytes().enumerate() {
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'\'' || b == b'"' => quote = Some(b),
                None if b == b'[' => depth += 1,
                None if b == b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                None => {}
            }
        }
        None
    };
    let mut current: Vec<&Value> = vec![value];
    for segment in segments.iter().filter(|s| !s.is_empty()) {
        if segment == ".." {
            // Recursive descent: every node in the subtree,
            // so the next segment matches at any depth.
            fn walk<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
                out.push(value);
                match value {
                    Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
                    Value::Object(map) => map.values().for_each(|v| walk(v, out)),
                    _ => {}
                }
            }
            let mut next = Vec::new();
            for item in &current {
                walk(item, &mut next);
            }
            current = next;
            continue;
        }
        let mut next = Vec::new();
        // A segment may be `field`, `field[...]`, `[...]` or `*`,
        // with repeated brackets: items[0]['key'].
        let (field, mut rest) = match segment.find('[') {
            Some(i) => (&segment[..i], &segment[i..]),
            None => (segment.as_str(), ""),
        };
        if !field.is_empty() {
            for item in &current {
                if field == "*" {
                    match item {
                        Value::Array(arr) => next.extend(arr.iter()),
                        Value::Object(map) => next.extend(map.values()),
                        _ => {}
                    }
                } else if let Some(v) = item.get(field) {
                    next.push(v);
                }
            }
            current = next;
            next = Vec::new();
        }
        while rest.starts_with('[') {
            let Some(close) = bracket_close(rest) else {
                break;
            };
            let bracket = rest[1..close].trim();
            rest = &rest[close + 1..];
            for item in &current {
                apply_bracket(bracket, item, &mut next);
            }
            current = next;
            next = Vec::new();
        }
    }
    current
}

fn apply_bracket<'a>(bracket: &str, item: &'a Value, next: &mut Vec<&'a Value>) {
    if bracket == "*" {
        match item {
            Value::Array(arr) => next.extend(arr.iter()),
            Value::Object(map) => next.extend(map.values()),
            _ => {}
        }
        return;
    }
    if apply_bracket_filter(bracket, item, next) {
        return;
    }
    // Union: [0,2] / ['a','b'] (commas outside quotes).
    let mut parts: Vec<&str> = Vec::new();
    {
        let mut quote: Option<u8> = None;
        let mut start = 0;
        for (i, b) in bracket.bytes().enumerate() {
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'\'' || b == b'"' => quote = Some(b),
                None if b == b',' => {
                    parts.push(&bracket[start..i]);
                    start = i + 1;
                }
                None => {}
            }
        }
        parts.push(&bracket[start..]);
    }
    if parts.len() > 1 {
        for part in parts {
            apply_bracket(part.trim(), item, next);
        }
        return;
    }
    // Slice: [start:end] / [start:] / [:end] / [::step],
    // negative bounds count from the end.
    if bracket.contains(':') {
        if let Some(arr) = item.as_array() {
            let fields: Vec<&str> = bracket.split(':').collect();
            let bound = |text: Option<&&str>, default: i64| -> i64 {
                text.map(|t| t.trim())
                    .filter(|t| !t.is_empty())
                    .and_then(|t| t.parse::<i64>().ok())
                    .map(|n| if n < 0 { arr.len() as i64 + n } else { n })
                    .unwrap_or(default)
            };
            let step = fields
                .get(2)
                .map(|t| t.trim())
                .filter(|t| !t.is_empty())
                .and_then(|t| t.parse::<i64>().ok())
                .unwrap_or(1);
            if step == 0 {
                return;
            }
            let (start, end) = if step > 0 {
                (
                    bound(fields.first(), 0).clamp(0, arr.len() as i64),
                    bound(fields.get(1), arr.len() as i64).clamp(0, arr.len() as i64),
                )
            } else {
                (
                    bound(fields.first(), arr.len() as i64 - 1).clamp(-1, arr.len() as i64 - 1),
                    bound(fields.get(1), -1).clamp(-1, arr.len() as i64 - 1),
                )
            };
            let mut i = start;
            while (step > 0 && i < end) || (step < 0 && i > end) {
                if i >= 0 && (i as usize) < arr.len() {
                    next.push(&arr[i as usize]);
                }
                i += step;
            }
        }
        return;
    }
    if let Ok(idx) = bracket.parse::<i64>() {
        if let Some(arr) = item.as_array() {
            let idx = if idx < 0 { arr.len() as i64 + idx } else { idx };
            if idx >= 0 && (idx as usize) < arr.len() {
                next.push(&arr[idx as usize]);
            }
        }
        return;
    }
    let key = bracket
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            bracket
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(bracket);
    if let Some(v) = item.get(key) {
        next.push(v);
    }
}

fn apply_bracket_filter<'a>(bracket: &str, item: &'a Value, next: &mut Vec<&'a Value>) -> bool {
    if let Some(filter) = bracket.strip_circumfix("?(", ')') {
        let filter = filter.trim().trim_start_matches('@');
        // Operator outside quotes: ==, !=, <=, >=, <, >, =~.
        let mut found: Option<(usize, &'static str)> = None;
        // Scan by char, not byte: slicing at a byte offset inside
        // a multibyte char (e.g. a filter on `@.é`) panicked (#111).
        let mut quote: Option<char> = None;
        for (i, c) in filter.char_indices() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == '\'' || c == '"' => quote = Some(c),
                None => {
                    for op in ["==", "!=", "<=", ">=", "=~", "<", ">"] {
                        if filter[i..].starts_with(op) {
                            found = Some((i, op));
                            break;
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
            }
        }
        let (fpath, op, want) = match found {
            Some((i, op)) => (
                &filter[..i],
                op,
                Some(filter[i + op.len()..].trim().to_string()),
            ),
            None => (filter, "", None),
        };
        let want = want.map(|w| {
            w.trim()
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    w.trim()
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })
                .unwrap_or(w.trim())
                .to_string()
        });
        let entries: Vec<&Value> = match item {
            Value::Array(arr) => arr.iter().collect(),
            Value::Object(map) => map.values().collect(),
            _ => Vec::new(),
        };
        for entry in entries {
            let fpath = fpath.trim();
            let fpath = fpath.trim_prefix('.');
            let got = if fpath.is_empty() {
                vec![entry]
            } else {
                eval_path(fpath, entry)
            };
            let compare = |g: &Value, w: &str| -> Option<std::cmp::Ordering> {
                if let (Some(x), Ok(y)) = (g.as_f64(), w.parse::<f64>()) {
                    return x.partial_cmp(&y);
                }
                let text = g
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| g.to_string());
                Some(text.as_str().cmp(w))
            };
            let matched = match (op, &want) {
                ("", _) => !got.is_empty(),
                ("=~", Some(w)) => crate::util::cached_regex(w)
                    .map(|re| {
                        got.iter()
                            .any(|g| re.is_match(g.as_str().unwrap_or(&g.to_string())))
                    })
                    .unwrap_or(false),
                (_, Some(w)) => {
                    use std::cmp::Ordering;
                    // A missing field matches nothing, not even !=.
                    !got.is_empty()
                        && got.iter().any(|g| match (op, compare(g, w)) {
                            ("==", Some(Ordering::Equal)) => true,
                            ("!=", Some(o)) => o != Ordering::Equal,
                            ("<", Some(Ordering::Less)) => true,
                            ("<=", Some(o)) => o != Ordering::Greater,
                            (">", Some(Ordering::Greater)) => true,
                            (">=", Some(o)) => o != Ordering::Less,
                            _ => false,
                        })
                }
                _ => false,
            };
            if matched {
                next.push(entry);
            }
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filter_with_non_ascii_field_does_not_panic() {
        // #111: byte-offset slicing panicked on `@.é`.
        let value = json!({"items": [{"é": 1, "name": "a"}, {"é": 2, "name": "b"}]});
        assert_eq!(
            jsonpath("{.items[?(@.é==1)].name}", &value),
            vec!["a".to_string()]
        );
    }
}
