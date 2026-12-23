use super::*;

/// Mutable fields a Go layout token can set while parsing.
struct LayoutState<'a> {
    rest: &'a str,
    y: i64,
    mo: i64,
    d: i64,
    hh: i64,
    mi: i64,
    ss: i64,
    offset: i64,
    /// A zone token (offset or MST) was present; without one Go's
    /// ParseInLocation reads the value as local time (#116).
    zone_seen: bool,
    pm: Option<bool>,
    yearday: Option<i64>,
}

/// Parse `value` with a Go reference-time layout (sprig `toDate`),
/// returning an RFC3339 string the rest of the engine carries.
pub(crate) fn parse_layout_date(layout: &str, value: &str) -> Option<String> {
    let mut st = LayoutState {
        rest: value.trim(),
        y: 0,
        mo: 1,
        d: 1,
        hh: 0,
        mi: 0,
        ss: 0,
        offset: 0,
        zone_seen: false,
        pm: None,
        yearday: None,
    };
    let mut nanos = 0u32;
    let mut layout = layout;
    while !layout.is_empty() {
        if layout.starts_with(".000") || layout.starts_with(".999") {
            let kind = layout.as_bytes()[1];
            let count = layout[1..].bytes().take_while(|b| *b == kind).count();
            if let Some(frac) = st.rest.strip_prefix('.') {
                let n = frac.chars().take_while(|c| c.is_ascii_digit()).count();
                let mut digits: String = frac.chars().take(n.min(9)).collect();
                while digits.len() < 9 {
                    digits.push('0');
                }
                nanos = digits.parse().unwrap_or(0);
                st.rest = &frac[n..];
            }
            layout = &layout[1 + count..];
            continue;
        }
        let token = [
            "January", "Monday", "Z07:00", "Z0700", "Z07", "-07:00", "-0700", "-07", "2006", "Jan",
            "Mon", "MST", "__2", "_2", "002", "06", "01", "02", "15", "03", "04", "05", "PM", "pm",
            "1", "2", "3", "4", "5",
        ]
        .into_iter()
        .find(|t| layout.starts_with(t));
        let Some(token) = token else {
            let c = layout.chars().next().unwrap();
            if c == ' ' {
                st.rest = st.rest.trim_start_matches(' ');
            } else {
                st.rest = st.rest.strip_prefix(c)?;
            }
            layout = &layout[c.len_utf8()..];
            continue;
        };
        layout = &layout[token.len()..];
        parse_layout_token(token, &mut st)?;
    }
    if let Some(yd) = st.yearday {
        let (yy, mm, dd) = crate::util::civil_from_days(days_from_civil(st.y, 1, 1) + yd - 1);
        st.y = yy;
        st.mo = mm as i64;
        st.d = dd as i64;
    }
    if let Some(is_pm) = st.pm {
        if is_pm && st.hh < 12 {
            st.hh += 12;
        } else if !is_pm && st.hh == 12 {
            st.hh = 0;
        }
    }
    let parts = DateParts {
        y: st.y,
        mo: st.mo,
        d: st.d,
        hh: st.hh,
        mi: st.mi,
        ss: st.ss,
        nanos,
        offset_min: st.offset,
        offset_sec: st.offset * 60,
        abbrev: String::new(),
    };
    if st.zone_seen {
        return Some(rfc3339_from_unix(date_unix(&parts), nanos, st.offset));
    }
    // No zone in the layout: Go `time.ParseInLocation(layout,
    // value, time.Local)` (Sprig toDate), not UTC (#116). Resolve
    // the local offset at the naive instant, iterating once so a
    // DST transition between the guess and the answer settles.
    let naive_unix = date_unix(&parts);
    let mut info = local_tz_info(naive_unix);
    for _ in 0..2 {
        let unix = naive_unix - info.offset_sec;
        let settled = local_tz_info(unix);
        if settled.offset_sec == info.offset_sec {
            return Some(rfc3339_from_unix_sec(
                unix,
                nanos,
                info.offset_sec,
                &info.abbrev,
            ));
        }
        info = settled;
    }
    Some(rfc3339_from_unix_sec(
        naive_unix - info.offset_sec,
        nanos,
        info.offset_sec,
        &info.abbrev,
    ))
}

fn parse_layout_token(token: &str, st: &mut LayoutState<'_>) -> Option<()> {
    let LayoutState {
        rest,
        y,
        mo,
        d,
        hh,
        mi,
        ss,
        offset,
        zone_seen,
        pm,
        yearday,
    } = st;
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
    let take_digits = |rest: &mut &str, max: usize| -> Option<i64> {
        let n = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .take(max)
            .count();
        if n == 0 {
            return None;
        }
        let value: i64 = rest[..n].parse().ok()?;
        *rest = &rest[n..];
        Some(value)
    };
    match token {
        "2006" => *y = take_digits(rest, 4)?,
        "06" => {
            let yy = take_digits(rest, 2)?;
            *y = if yy >= 69 { 1900 + yy } else { 2000 + yy };
        }
        "January" | "Jan" => {
            // ASCII case-insensitive prefix on byte boundaries:
            // to_lowercase() can change byte length (İ, Kelvin K)
            // and slicing by the ASCII name length then panics.
            let (i, name) = MONTHS.iter().enumerate().find(|(_, name)| {
                rest.get(..name.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(name))
                    || rest
                        .get(..3)
                        .is_some_and(|p| p.eq_ignore_ascii_case(&name[..3]))
            })?;
            *mo = i as i64 + 1;
            let len = if rest
                .get(..name.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(name))
            {
                name.len()
            } else {
                3
            };
            *rest = &(*rest)[len..];
        }
        "Monday" | "Mon" => {
            // Byte length of the alphabetic run, not its char
            // count: `toDate "Mon 2006" "é 2026"` panicked (#111).
            let n: usize = rest
                .chars()
                .take_while(|c| c.is_alphabetic())
                .map(char::len_utf8)
                .sum();
            *rest = &(*rest)[n..];
        }
        "01" | "1" => *mo = take_digits(rest, 2)?,
        "02" | "2" => *d = take_digits(rest, 2)?,
        "_2" | "__2" => {
            *rest = rest.trim_start_matches(' ');
            *d = take_digits(rest, 2)?;
        }
        "002" => *yearday = Some(take_digits(rest, 3)?),
        "15" => *hh = take_digits(rest, 2)?,
        "03" | "3" => *hh = take_digits(rest, 2)?,
        "04" | "4" => *mi = take_digits(rest, 2)?,
        "05" | "5" => *ss = take_digits(rest, 2)?,
        "PM" | "pm" => {
            let word: String = rest.chars().take(2).collect();
            *pm = Some(word.eq_ignore_ascii_case("pm"));
            *rest = &(*rest)[word.len().min(rest.len())..];
        }
        "MST" => {
            let n: usize = rest
                .chars()
                .take_while(|c| c.is_alphabetic() || *c == '+' || *c == '-')
                .map(char::len_utf8)
                .sum();
            *rest = &(*rest)[n..];
            *offset = 0;
            *zone_seen = true;
        }
        _ => {
            // Zone offset tokens.
            if token.starts_with('Z') && (rest.starts_with('Z') || rest.starts_with('z')) {
                *rest = &(*rest)[1..];
                *offset = 0;
                *zone_seen = true;
            } else {
                *zone_seen = true;
                let sign = match rest.chars().next() {
                    Some('-') => -1i64,
                    Some('+') => 1,
                    _ => return None,
                };
                *rest = &(*rest)[1..];
                let oh = take_digits(rest, 2)?;
                let om = if token.contains(':') {
                    *rest = rest.strip_prefix(':').unwrap_or(rest);
                    take_digits(rest, 2)?
                } else if token.len() > 3 {
                    take_digits(rest, 2)?
                } else {
                    0
                };
                *offset = sign * (oh * 60 + om);
            }
        }
    }
    Some(())
}

/// Go template number literal: decimal, 0x/0o/0b, legacy octal,
/// underscores between digits, floats with exponent.
pub(crate) fn parse_go_number(atom: &str) -> Option<Value> {
    let (sign, body) = match atom.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, atom.strip_prefix('+').unwrap_or(atom)),
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    let cleaned: String = body.chars().filter(|c| *c != '_').collect();
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = cleaned.strip_prefix(prefix) {
            return i64::from_str_radix(digits, radix)
                .ok()
                .map(|n| json!(sign.saturating_mul(n)));
        }
    }
    if cleaned.len() > 1 && cleaned.starts_with('0') && cleaned.chars().all(|c| c.is_ascii_digit())
    {
        // Legacy octal: 017 == 15; 08 is not a valid literal.
        return i64::from_str_radix(&cleaned, 8)
            .ok()
            .map(|n| json!(sign.saturating_mul(n)));
    }
    if let Ok(n) = cleaned.parse::<i64>() {
        return Some(json!(sign.saturating_mul(n)));
    }
    // Floats need a digit and only float characters (so a bare
    // word like "inf"/"nan" stays an unknown function).
    if cleaned
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '.')
        && cleaned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && let Ok(f) = cleaned.parse::<f64>()
        && f.is_finite()
    {
        return Some(json!(sign as f64 * f));
    }
    None
}

pub(crate) fn is_bare_literal(atom: &str) -> bool {
    matches!(atom, "true" | "false" | "nil" | "dict" | "list" | "tuple")
        || parse_go_number(atom).is_some()
        || (atom.len() >= 2
            && ((atom.starts_with('"') && atom.ends_with('"'))
                || (atom.starts_with('`') && atom.ends_with('`'))
                || (atom.starts_with('\'') && atom.ends_with('\''))))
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
            Some('U') => {
                let hex: String = chars.by_ref().take(8).collect();
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                    out.push(byte as char);
                }
            }
            Some(first @ '0'..='7') => {
                // Octal byte escape: exactly three digits in Go.
                let rest: String = chars.by_ref().take(2).collect();
                let digits = format!("{first}{rest}");
                match u8::from_str_radix(&digits, 8) {
                    Ok(byte) if digits.len() == 3 => out.push(byte as char),
                    _ => {
                        out.push('\\');
                        out.push_str(&digits);
                    }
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
    // Dynamic programming, not backtracking recursion: a pattern
    // like "**/**/**/nomatch" against a long file name is
    // exponential for the naive matcher (template-supplied
    // pattern, chart-supplied paths).
    if pattern.len() > 8192 || path.len() > 8192 {
        return false;
    }
    #[derive(Clone, Copy)]
    enum Token {
        Literal(u8),
        AnyByte,
        Star,
        StarStar,
        // "**/" also matches the empty string (zero directories).
        StarStarSlash,
    }
    let pat = pattern.as_bytes();
    let text = path.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < pat.len() {
        if pat[i..].starts_with(b"**/") {
            tokens.push(Token::StarStarSlash);
            i += 3;
        } else if pat[i..].starts_with(b"**") {
            tokens.push(Token::StarStar);
            i += 2;
        } else if pat[i] == b'*' {
            tokens.push(Token::Star);
            i += 1;
        } else if pat[i] == b'?' {
            tokens.push(Token::AnyByte);
            i += 1;
        } else {
            tokens.push(Token::Literal(pat[i]));
            i += 1;
        }
    }
    // dp[j] = tokens processed so far match text[..j].
    let mut dp = vec![false; text.len() + 1];
    dp[0] = true;
    for token in tokens {
        let mut next = vec![false; text.len() + 1];
        match token {
            Token::Literal(byte) => {
                for j in 0..text.len() {
                    next[j + 1] = dp[j] && text[j] == byte;
                }
            }
            Token::AnyByte => {
                next[1..=text.len()].copy_from_slice(&dp[..text.len()]);
            }
            Token::Star => {
                for j in 0..=text.len() {
                    next[j] = dp[j] || (j > 0 && text[j - 1] != b'/' && next[j - 1]);
                }
            }
            Token::StarStar => {
                for j in 0..=text.len() {
                    next[j] = dp[j] || (j > 0 && next[j - 1]);
                }
            }
            Token::StarStarSlash => {
                // Empty, or any run ending in '/': some dp[k] with
                // k < j and text[j - 1] == '/'.
                let mut any_dp_before = false;
                for j in 0..=text.len() {
                    next[j] = dp[j] || (j > 0 && text[j - 1] == b'/' && any_dp_before);
                    any_dp_before = any_dp_before || dp[j];
                }
            }
        }
        dp = next;
    }
    dp[text.len()]
}

pub(crate) fn split_pipeline(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut in_char = false;
    let mut depth = 0i32;
    let mut start = 0;
    let mut prev_backslash = false;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string && !in_char => in_raw = !in_raw,
            '"' if !in_raw && !in_char && !prev_backslash => in_string = !in_string,
            '\'' if !in_string && !in_raw && !prev_backslash => in_char = !in_char,
            '(' if !in_string && !in_raw && !in_char => depth += 1,
            ')' if !in_string && !in_raw && !in_char => depth -= 1,
            '|' if !in_string && !in_raw && !in_char && depth == 0 => {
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
    let mut in_char = false;
    let mut depth = 0i32;
    let mut prev_backslash = false;
    let mut start: Option<usize> = None;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string && !in_char => in_raw = !in_raw,
            '"' if !in_raw && !in_char && !prev_backslash => in_string = !in_string,
            '\'' if !in_string && !in_raw && !prev_backslash => in_char = !in_char,
            '(' if !in_string && !in_raw && !in_char => depth += 1,
            ')' if !in_string && !in_raw && !in_char => depth -= 1,
            ' ' | '\t' | '\n' | '\r' if !in_string && !in_raw && !in_char && depth == 0 => {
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

pub(crate) fn lookup(path: &str, ctx: &Value, root: &Value) -> Result<Value> {
    // Fast paths traverse by reference and clone only the leaf.
    // (Previously every .Values access deep-cloned the whole root.)
    // Checked traversal: final missing key is nil (missingkey=zero),
    // deep missing / field-on-scalar errors like Helm.
    if let Some(rest) = path.strip_prefix("$.") {
        if let Some(value) = read_root_fields_checked(rest, path) {
            return value;
        }
        let fields: Vec<&str> = rest.split('.').filter(|p| !p.is_empty()).collect();
        return traverse_fields(root, &fields, path);
    }
    if path == "$" {
        if let Some(value) = read_root_fields("") {
            return Ok(value);
        }
        return Ok(root.clone());
    }
    if path == "." || path.starts_with('.') {
        // Dot may have been mutated through an alias since the ctx
        // snapshot was taken; read current storage when we know it.
        match ctx_path().as_deref() {
            Some("$") => {
                if let Some(value) = read_root_fields_checked(path.trim_start_matches('.'), path) {
                    return value;
                }
            }
            Some(abs) => {
                let full = if path == "." {
                    abs.to_string()
                } else {
                    format!("{abs}{path}")
                };
                if let Some(value) = read_path_checked(&full) {
                    return value;
                }
            }
            None => {}
        }
        if path == "." {
            return Ok(ctx.clone());
        }
        let fields: Vec<&str> = path
            .trim_start_matches('.')
            .split('.')
            .filter(|p| !p.is_empty())
            .collect();
        return traverse_fields(ctx, &fields, path);
    }
    if path.starts_with('$') {
        // Undefined variables are rejected by check_defined_var at
        // the call sites; no backing storage here reads as nil.
        if let Some(value) = read_path_checked(path) {
            return value;
        }
        return Ok(Value::Null);
    }
    Ok(Value::Null)
}
