use super::*;

/// Filter match: plain substring over name/namespace/labels, plus k9s-style
/// `key=value` label match and `-l key=value`.
/// Validate a filter expression; invalid `re:` regexes are an error
/// instead of silently matching nothing (#23).
pub(crate) fn validate_filter(filter: &str) -> Result<(), String> {
    let f = filter.trim().trim_start_matches('!').trim();
    if let Some(pattern) = f.strip_prefix("re:") {
        crate::util::cached_regex(pattern).map_err(|e| format!("invalid regex filter: {e}"))?;
    }
    Ok(())
}

pub(crate) fn matches_filter(obj: &Value, filter: &str) -> bool {
    matches_filter_with_cells(obj, filter, &[])
}

/// Like `matches_filter`, plus the rendered row cells so
/// `/Running` / `/CrashLoop|Error` match STATUS etc. (#156).
pub(crate) fn matches_filter_with_cells(obj: &Value, filter: &str, cells: &[String]) -> bool {
    let f = filter.trim();
    if f.is_empty() {
        return true;
    }
    // Inverse: "!web" (k9s inverse filter). Count leading `!`
    // iteratively: a filter of thousands of `!` must not recurse
    // until the stack overflows.
    let bangs = f.chars().take_while(|c| *c == '!').count();
    if bangs > 0 {
        let matched = matches_filter_with_cells(obj, &f[bangs..], cells);
        return if bangs % 2 == 1 { !matched } else { matched };
    }
    let label_selector = f.starts_with("-l ") || f.starts_with("-l=");
    let f = f
        .strip_prefix("-l ")
        .or_else(|| f.strip_prefix("-l="))
        .unwrap_or(f)
        .trim();
    // Label-selector forms: k=v, k!=v, k==v, k in (a,b),
    // k notin (a), and comma-AND of those. A plain substring
    // filter has no selector operators.
    let selector_form = label_selector
        || f.contains("!=")
        || f.contains("==")
        || f.contains(" in (")
        || f.contains(" in(")
        || f.contains(" notin (")
        || f.contains(" notin(")
        || (f.contains('=') && !f.contains(':') && !f.contains(' '));
    if selector_form {
        // Direct labels map (non-string -> Null, as labels_value).
        let labels = obj
            .get("metadata")
            .and_then(|m| m.get("labels"))
            .and_then(Value::as_object)
            .map(|map| {
                Value::Object(
                    map.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.as_str()
                                    .map(|v| Value::String(v.to_string()))
                                    .unwrap_or(Value::Null),
                            )
                        })
                        .collect(),
                )
            })
            .unwrap_or_else(|| Value::Object(Default::default()));
        return crate::kubectl::selector_matches(f, &labels);
    }
    // Borrowed haystacks: cloning every cell + label per row
    // per keystroke was the filter cost at 10k rows.
    let mut haystacks: Vec<&str> = vec![obj_name(obj), obj_namespace(obj)];
    haystacks.extend(cells.iter().map(String::as_str));
    if cells.is_empty()
        && let Some(phase) = obj.pointer("/status/phase").and_then(Value::as_str)
    {
        haystacks.push(phase);
    }
    if let Some(labels) = obj
        .get("metadata")
        .and_then(|m| m.get("labels"))
        .and_then(Value::as_object)
    {
        for (k, v) in labels {
            haystacks.push(k);
            haystacks.push(v.as_str().unwrap_or(""));
        }
    }
    // Name-only filter: "name:web" (k9s #4199).
    if let Some(pattern) = f.strip_prefix("name:") {
        return obj_name(obj)
            .to_lowercase()
            .contains(&pattern.trim().to_lowercase());
    }
    // Regex: "re:^web-.*$"
    if let Some(pattern) = f.strip_prefix("re:") {
        return crate::util::cached_regex(pattern)
            .map(|re| haystacks.iter().any(|h| re.is_match(h)))
            .unwrap_or(false);
    }
    // Fuzzy subsequence: "fz:wb1" or upstream "-f wb1" (#156).
    let fuzzy = f
        .strip_prefix("fz:")
        .or_else(|| f.strip_prefix("-f ").map(str::trim))
        .or_else(|| f.strip_prefix("-f=").map(str::trim));
    if let Some(pattern) = fuzzy {
        let pattern = pattern.to_lowercase();
        return haystacks.iter().any(|h| {
            let mut chars = pattern.chars();
            let mut next = chars.next();
            for c in h.to_lowercase().chars() {
                if Some(c) == next {
                    next = chars.next();
                    if next.is_none() {
                        return true;
                    }
                }
            }
            next.is_none()
        });
    }
    // Plain `/pattern` is a case-insensitive regex upstream
    // (#156); an invalid regex falls back to literal substring
    // so `/a[b` still finds the pod named `a[b`.
    match crate::util::cached_regex(&format!("(?i)(?:{f})")) {
        Ok(re) => haystacks.iter().any(|h| re.is_match(h)),
        Err(_) => {
            let needle = f.to_lowercase();
            haystacks.iter().any(|h| h.to_lowercase().contains(&needle))
        }
    }
}

/// Percent-encode one URL path segment (names/namespaces/GVR parts
/// must never inject extra segments or query strings).
pub(crate) fn encode_segment(segment: &str) -> String {
    if segment == "." || segment == ".." {
        return segment.replace('.', "%2E");
    }
    let mut out = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
