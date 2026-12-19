// SPDX-License-Identifier: Apache-2.0
//! Sprig helper functions (split from helm.rs, #87).

use super::*;

pub(crate) fn words_of(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur).to_lowercase());
            }
            continue;
        }
        let boundary = c.is_uppercase()
            && !cur.is_empty()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_ascii_digit()
                || (chars[i - 1].is_uppercase()
                    && chars.get(i + 1).map(|n| n.is_lowercase()).unwrap_or(false)));
        if boundary {
            words.push(std::mem::take(&mut cur).to_lowercase());
        }
        cur.push(*c);
    }
    if !cur.is_empty() {
        words.push(cur.to_lowercase());
    }
    words
}

pub(crate) fn format_duration(secs: i64) -> String {
    if secs == 0 {
        return "0s".into();
    }
    let sign = if secs < 0 { "-" } else { "" };
    let secs = secs.unsigned_abs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let mut out = sign.to_string();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if s > 0 || out.is_empty() || out == "-" {
        out.push_str(&format!("{s}s"));
    }
    out
}

pub(crate) fn format_go_date(layout: &str, date: &str) -> String {
    // date is RFC3339 (now) or YYYY-MM-DD[THH:MM:SS]
    let digits: Vec<i64> = date
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    let get = |i: usize, fallback: i64| digits.get(i).copied().unwrap_or(fallback);
    let (y, mo, d) = (get(0, 2026), get(1, 1), get(2, 1));
    let (hh, mi, ss) = (get(3, 0), get(4, 0), get(5, 0));
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    // days since epoch -> weekday (1970-01-01 was Thursday).
    // Saturating: a chart can pass an absurd year (e.g. a huge
    // integer stringified by `date`), which must not overflow-panic.
    let days = {
        let (yy, mm) = if mo <= 2 {
            (y.saturating_sub(1), mo.saturating_add(12))
        } else {
            (y, mo)
        };
        365i64
            .saturating_mul(yy)
            .saturating_add(yy / 4)
            .saturating_sub(yy / 100)
            .saturating_add(yy / 400)
            .saturating_add(
                (153i64
                    .saturating_mul(mm.saturating_sub(3))
                    .saturating_add(2))
                    / 5,
            )
            .saturating_add(d)
            .saturating_sub(719469)
    };
    let weekday = DAYS[((days % 7 + 7 + 4) % 7) as usize];
    let month = MONTHS[(mo.clamp(1, 12) - 1) as usize];
    let hour12 = match hh % 12 {
        0 => 12,
        h => h,
    };
    let tokens: [(&str, String); 16] = [
        ("January", month.into()),
        ("Monday", weekday.into()),
        ("2006", format!("{y:04}")),
        ("Jan", month[..3].into()),
        ("Mon", weekday[..3].into()),
        ("MST", "UTC".into()),
        ("06", format!("{:02}", y % 100)),
        ("01", format!("{mo:02}")),
        ("02", format!("{d:02}")),
        ("15", format!("{hh:02}")),
        ("03", format!("{hour12:02}")),
        ("04", format!("{mi:02}")),
        ("05", format!("{ss:02}")),
        ("PM", if hh < 12 { "AM".into() } else { "PM".into() }),
        ("pm", if hh < 12 { "am".into() } else { "pm".into() }),
        ("_2", format!("{d:2}")),
    ];
    let mut out = String::new();
    let mut rest = layout;
    while !rest.is_empty() {
        if let Some((token, value)) = tokens.iter().find(|(token, _)| rest.starts_with(token)) {
            out.push_str(value);
            rest = &rest[token.len()..];
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

pub(crate) fn is_bare_literal(atom: &str) -> bool {
    matches!(atom, "true" | "false" | "nil" | "dict" | "list" | "tuple")
        || atom.parse::<i64>().is_ok()
        || atom.parse::<f64>().is_ok()
        || (atom.len() >= 2
            && ((atom.starts_with('"') && atom.ends_with('"'))
                || (atom.starts_with('`') && atom.ends_with('`'))))
}

pub(crate) fn unescape_go_string(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('a') => out.push('\u{7}'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('v') => out.push('\u{b}'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub(crate) fn glob_match_path(pattern: &str, path: &str) -> bool {
    // * matches within a segment, ** across segments, ? one char.
    fn inner(pat: &[u8], text: &[u8]) -> bool {
        if pat.is_empty() {
            return text.is_empty();
        }
        if pat.starts_with(b"**") {
            let rest = if pat.len() > 2 && pat[2] == b'/' {
                &pat[3..]
            } else {
                &pat[2..]
            };
            return (0..=text.len()).any(|i| inner(rest, &text[i..]));
        }
        if pat[0] == b'*' {
            return (0..=text.len())
                .take_while(|&i| i == 0 || text[i - 1] != b'/')
                .any(|i| inner(&pat[1..], &text[i..]));
        }
        if text.is_empty() {
            return false;
        }
        if pat[0] == b'?' || pat[0] == text[0] {
            return inner(&pat[1..], &text[1..]);
        }
        false
    }
    inner(pattern.as_bytes(), path.as_bytes())
}

pub(crate) fn split_pipeline(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut depth = 0i32;
    let mut start = 0;
    let mut prev_backslash = false;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string => in_raw = !in_raw,
            '"' if !in_raw && !prev_backslash => in_string = !in_string,
            '(' if !in_string && !in_raw => depth += 1,
            ')' if !in_string && !in_raw => depth -= 1,
            '|' if !in_string && !in_raw && depth == 0 => {
                out.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        prev_backslash = c == '\\' && !prev_backslash;
    }
    out.push(&expr[start..]);
    out
}

/// Split a template call into whitespace-separated atoms at paren
/// depth 0. Zero-copy slices of `expr` (was Vec<String> per eval).
pub(crate) fn split_args(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut depth = 0i32;
    let mut prev_backslash = false;
    let mut start: Option<usize> = None;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string => in_raw = !in_raw,
            '"' if !in_raw && !prev_backslash => in_string = !in_string,
            '(' if !in_string && !in_raw => depth += 1,
            ')' if !in_string && !in_raw => depth -= 1,
            ' ' | '\t' | '\n' | '\r' if !in_string && !in_raw && depth == 0 => {
                if let Some(s) = start.take() {
                    out.push(&expr[s..i]);
                }
                prev_backslash = false;
                continue;
            }
            _ => {}
        }
        if start.is_none() {
            start = Some(i);
        }
        prev_backslash = c == '\\' && !prev_backslash;
    }
    if let Some(s) = start {
        out.push(&expr[s..]);
    }
    out
}

pub(crate) fn lookup(path: &str, ctx: &Value, root: &Value) -> Value {
    // Fast paths traverse by reference and clone only the leaf.
    // (Previously every .Values access deep-cloned the whole root.)
    if let Some(rest) = path.strip_prefix("$.") {
        if let Some(value) = read_root_fields(rest) {
            return value;
        }
    } else if path == "$" {
        if let Some(value) = read_root_fields("") {
            return value;
        }
        return root.clone();
    } else if path == "." || path.starts_with('.') {
        // Dot may have been mutated through an alias since the ctx
        // snapshot was taken; read current storage when we know it.
        match ctx_path().as_deref() {
            Some("$") => {
                if let Some(value) = read_root_fields(path.trim_start_matches('.')) {
                    return value;
                }
            }
            Some(abs) => {
                let full = if path == "." {
                    abs.to_string()
                } else {
                    format!("{abs}{path}")
                };
                if let Some(value) = read_path(&full) {
                    return value;
                }
            }
            None => {}
        }
        if path == "." {
            return ctx.clone();
        }
        let mut cur = ctx;
        for part in path
            .trim_start_matches('.')
            .split('.')
            .filter(|p| !p.is_empty())
        {
            match cur.get(part) {
                Some(value) => cur = value,
                None => return Value::Null,
            }
        }
        return cur.clone();
    }
    if path.starts_with('$') {
        let (var, rest) = match path.split_once('.') {
            Some((var, rest)) => (var, rest),
            None => (path, ""),
        };
        return VARS.with(|v| {
            let vars = v.borrow();
            let Some(mut cur) = vars.get(var) else {
                return Value::Null;
            };
            for part in rest.split('.').filter(|p| !p.is_empty()) {
                match cur.get(part) {
                    Some(value) => cur = value,
                    None => return Value::Null,
                }
            }
            cur.clone()
        });
    }
    Value::Null
}

/// Sprig/cast-style int64 conversion: floats truncate, numeric
/// strings parse, bools are 1/0, anything else is 0.
pub(crate) fn to_i64_cast(value: &Value) -> i64 {
    match value {
        Value::Number(n) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map(|f| f as i64).unwrap_or(0)),
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .unwrap_or_else(|_| s.trim().parse::<f64>().map(|f| f as i64).unwrap_or(0)),
        Value::Bool(b) => i64::from(*b),
        _ => 0,
    }
}

pub(crate) fn to_f64_cast(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        Value::Bool(b) => f64::from(u8::from(*b)),
        _ => 0.0,
    }
}

/// Go template equality: numeric types compare by value across
/// int/float (`eq 1 1.0` is true); other types structurally.
pub(crate) fn values_equal(a: &Value, b: &Value) -> bool {
    if a.is_number() && b.is_number() {
        if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
            return x == y;
        }
        if let (Some(x), Some(y)) = (a.as_u64(), b.as_u64()) {
            return x == y;
        }
        return a.as_f64() == b.as_f64();
    }
    a == b
}

/// Ordering for gt/lt/ge/le: numbers (cross-type) and strings.
pub(crate) fn compare_values(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    if a.is_number() && b.is_number() {
        if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
            return Some(x.cmp(&y));
        }
        return a.as_f64()?.partial_cmp(&b.as_f64()?);
    }
    match (a.as_str(), b.as_str()) {
        (Some(x), Some(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn re2_to_rust(pat: &str) -> String {
    // RE2 allows unescaped '-' after class escapes like [\w-\.]; Rust rejects.
    pat.replace(r"\w-", r"\w\-")
        .replace(r"\d-", r"\d\-")
        .replace(r"\s-", r"\s\-")
}
pub fn value_to_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// Go fmt.Sprintf subset charts use: flags (-, +, space, #, 0),
/// width, precision, explicit argument indexes, and the
/// s/d/i/f/e/E/g/G/q/v/t/x/X/o/c/% verbs.
/// Max printf field width/precision honored (allocation guard).
const PRINTF_MAX: usize = 100_000;

pub(crate) fn printf(format: &str, args: &[Value]) -> String {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut idx = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            out.push('%');
            break;
        }
        // Explicit argument index: %[2]s
        let mut explicit = None;
        if chars[i] == '[' {
            let mut j = i + 1;
            let mut n = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                n.push(chars[j]);
                j += 1;
            }
            if j < chars.len() && chars[j] == ']' && !n.is_empty() {
                explicit = n.parse::<usize>().ok().map(|v| v.saturating_sub(1));
                i = j + 1;
            }
        }
        let mut flags = String::new();
        while i < chars.len() && "-+ #0".contains(chars[i]) {
            flags.push(chars[i]);
            i += 1;
        }
        let mut width = String::new();
        while i < chars.len() && chars[i].is_ascii_digit() {
            width.push(chars[i]);
            i += 1;
        }
        let mut precision = None;
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            let mut digits = String::new();
            while i < chars.len() && chars[i].is_ascii_digit() {
                digits.push(chars[i]);
                i += 1;
            }
            // Cap width/precision: an uncapped %99999999s allocates
            // ~100 MB (and huge float precision panics in core fmt).
            // Float precision also panics in core fmt well below
            // PRINTF_MAX, so cap it tighter.
            precision = Some(digits.parse::<usize>().unwrap_or(0).min(10_000));
        }
        if i >= chars.len() {
            out.push('%');
            break;
        }
        let verb = chars[i];
        i += 1;
        if verb == '%' {
            out.push('%');
            continue;
        }
        let arg = explicit
            .and_then(|n| args.get(n))
            .or_else(|| args.get(idx))
            .cloned()
            .unwrap_or(Value::Null);
        match explicit {
            Some(n) => idx = n.saturating_add(1),
            None => idx = idx.saturating_add(1),
        }
        let width: usize = width.parse().unwrap_or(0).min(PRINTF_MAX);
        let rendered = format_verb(verb, &arg, &flags, precision);
        out.push_str(&pad_formatted(rendered, &flags, width, verb));
    }
    out
}

fn format_verb(verb: char, arg: &Value, flags: &str, precision: Option<usize>) -> String {
    match verb {
        's' | 'v' => {
            let text = value_to_string(arg);
            match precision {
                Some(p) => text.chars().take(p).collect(),
                None => text,
            }
        }
        'q' => {
            let text = value_to_string(arg);
            let escaped = text
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
                .replace('\t', "\\t")
                .replace('\r', "\\r");
            format!("\"{escaped}\"")
        }
        'd' | 'i' => {
            let n = to_i64_cast(arg);
            let sign = if n < 0 {
                "-"
            } else if flags.contains('+') {
                "+"
            } else if flags.contains(' ') {
                " "
            } else {
                ""
            };
            let digits = n.unsigned_abs().to_string();
            let digits = match precision {
                Some(p) if digits.len() < p => format!("{}{digits}", "0".repeat(p - digits.len())),
                _ => digits,
            };
            format!("{sign}{digits}")
        }
        'x' | 'X' | 'o' => {
            let n = to_i64_cast(arg);
            let (prefix, digits) = if verb == 'o' {
                (
                    if flags.contains('#') { "0o" } else { "" },
                    format!("{:o}", n.unsigned_abs()),
                )
            } else if verb == 'x' {
                (
                    if flags.contains('#') { "0x" } else { "" },
                    format!("{:x}", n.unsigned_abs()),
                )
            } else {
                (
                    if flags.contains('#') { "0X" } else { "" },
                    format!("{:X}", n.unsigned_abs()),
                )
            };
            let sign = if n < 0 { "-" } else { "" };
            format!("{sign}{prefix}{digits}")
        }
        'f' | 'F' => format!("{:.*}", precision.unwrap_or(6), to_f64_cast(arg)),
        'e' => format!("{:.*e}", precision.unwrap_or(6), to_f64_cast(arg)),
        'E' => format!("{:.*E}", precision.unwrap_or(6), to_f64_cast(arg)),
        'g' | 'G' => {
            let value = to_f64_cast(arg);
            let text = match precision {
                Some(p) => format!("{:.*}", p, value),
                None => value.to_string(),
            };
            let text = if text.contains('.') {
                text.trim_end_matches('0').trim_end_matches('.').to_string()
            } else {
                text
            };
            if verb == 'G' {
                text.to_uppercase()
            } else {
                text
            }
        }
        't' => truthy(arg).to_string(),
        'c' => char::from_u32(to_i64_cast(arg) as u32)
            .map(|c| c.to_string())
            .unwrap_or_default(),
        _ => value_to_string(arg),
    }
}

fn pad_formatted(rendered: String, flags: &str, width: usize, verb: char) -> String {
    let len = rendered.chars().count();
    if len >= width {
        return rendered;
    }
    let pad = width - len;
    if flags.contains('-') {
        format!("{rendered}{}", " ".repeat(pad))
    } else if flags.contains('0') && "difFeEgGxXo".contains(verb) {
        // Zero-pad after any sign/prefix.
        let split = rendered
            .find(|c: char| c.is_ascii_alphanumeric())
            .unwrap_or(rendered.len());
        format!(
            "{}{}{}",
            &rendered[..split],
            "0".repeat(pad),
            &rendered[split..]
        )
    } else {
        format!("{}{rendered}", " ".repeat(pad))
    }
}

pub fn b64_encode(data: &[u8]) -> String {
    crate::util::base64_encode(data)
}

pub fn b64_decode(text: &str) -> Vec<u8> {
    crate::util::base64_decode_lenient(text)
}

pub(crate) fn b32_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = match chunk.len() {
            1 => 2,
            2 => 4,
            3 => 5,
            4 => 7,
            _ => 8,
        };
        for i in 0..8 {
            if i < chars {
                out.push(TABLE[((n >> (35 - 5 * i)) & 31) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub(crate) fn b32_decode(text: &str) -> Vec<u8> {
    let mut bits = 0u64;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            b'=' => break,
            _ => continue,
        };
        bits = (bits << 5) | value as u64;
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_truthy_and_printf() {
        assert_eq!(
            split_args("printf \"%s %s\" .x"),
            ["printf", "\"%s %s\"", ".x"]
        );
        assert_eq!(split_pipeline(".x | upper | quote").len(), 3);
        assert_eq!(split_pipeline("printf \"a|b\"").len(), 1);
        assert!(truthy(&json!("x")));
        assert!(!truthy(&json!("")));
        assert!(!truthy(&json!(0)));
        assert_eq!(printf("%s-%d", &[json!("web"), json!(3)]), "web-3");
        assert_eq!(b64_decode(&b64_encode(b"hello")), b"hello");
        // Fuzz regressions: huge width/precision and explicit index
        // must not panic or allocate unboundedly.
        assert!(printf("%99999999s", &[json!("a")]).len() <= PRINTF_MAX);
        assert!(printf("%.99999999f", &[json!(1.5)]).len() <= PRINTF_MAX + 2);
        assert!(printf("%.99999999d", &[json!(1)]).len() <= PRINTF_MAX);
        let _ = printf("%[18446744073709551615]s %s", &[json!("a"), json!("b")]);
        // Absurd years must not overflow-panic in date formatting.
        let _ = format_go_date("2006-01-02 Mon", "9223372036854775807-01-01");
        let _ = format_go_date("2006", "999999999999999999");
    }
}
