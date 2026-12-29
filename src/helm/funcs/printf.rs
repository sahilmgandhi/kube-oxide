use super::*;

/// Go fmt.Sprintf subset charts use: flags (-, +, space, #, 0),
/// width, precision, explicit argument indexes, and the
/// s/d/i/f/e/E/g/G/q/v/t/x/X/o/c/% verbs.
/// Max printf precision honored; beyond it we error rather
/// than silently clamp (width is exact up to
/// MAX_TEMPLATE_STRING, then errors too).
pub(crate) const PRINTF_MAX_PRECISION: usize = 10_000;

pub(crate) fn printf(format: &str, args: &[Value]) -> Result<String> {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut idx = 0usize;
    let mut i = 0usize;
    // Highest argument index consumed (for %!(EXTRA ...) ).
    let mut max_used: Option<usize> = None;
    let mut reordered = false;
    while i < chars.len() {
        if !printf_step(
            &chars,
            args,
            &mut i,
            &mut idx,
            &mut out,
            &mut max_used,
            &mut reordered,
        )? {
            break;
        }
    }
    // Go appends unused arguments: %!(EXTRA type=value, ...).
    let first_extra = max_used.map(|m| m.saturating_add(1)).unwrap_or(0);
    if !reordered && first_extra < args.len() && out.len() <= MAX_TEMPLATE_STRING {
        let extras: Vec<String> = args[first_extra..]
            .iter()
            .map(|arg| match arg {
                Value::Null => "<nil>".to_string(),
                other => format!("{}={}", go_type_name(other), go_value_string(other)),
            })
            .collect();
        out.push_str(&format!("%!(EXTRA {})", extras.join(", ")));
    }
    if out.len() > MAX_TEMPLATE_STRING {
        bail!("error: template string too large");
    }
    Ok(out)
}

fn printf_step(
    chars: &[char],
    args: &[Value],
    i: &mut usize,
    idx: &mut usize,
    out: &mut String,
    max_used: &mut Option<usize>,
    reordered: &mut bool,
) -> Result<bool> {
    if out.len() > MAX_TEMPLATE_STRING {
        bail!("error: template string too large");
    }
    if chars[*i] != '%' {
        out.push(chars[*i]);
        *i += 1;
        return Ok(true);
    }
    *i += 1;
    if *i >= chars.len() {
        out.push_str("%!(NOVERB)");
        return Ok(false);
    }
    // Explicit argument index: %[2]s (1-based in Go).
    let mut explicit = None;
    if chars[*i] == '[' {
        let mut j = *i + 1;
        let mut n = String::new();
        while j < chars.len() && chars[j].is_ascii_digit() {
            n.push(chars[j]);
            j += 1;
        }
        if j < chars.len() && chars[j] == ']' && !n.is_empty() {
            explicit = n.parse::<usize>().ok();
            *reordered = true;
            *i = j + 1;
        }
    }
    let mut flags = String::new();
    while *i < chars.len() && "-+ #0".contains(chars[*i]) {
        flags.push(chars[*i]);
        *i += 1;
    }
    let (width, precision) = printf_width_precision(chars, args, i, idx, &mut flags, max_used)?;
    if *i >= chars.len() {
        out.push_str("%!(NOVERB)");
        return Ok(false);
    }
    let verb = chars[*i];
    *i += 1;
    if verb == '%' {
        // %% takes no argument, but width/flags still apply.
        out.push_str(&pad_formatted("%".into(), &flags, width, verb, precision));
        return Ok(true);
    }
    let arg_index = match explicit {
        Some(n) => {
            if n == 0 || n > args.len() {
                out.push_str(&format!("%!{verb}(BADINDEX)"));
                *idx = n;
                return Ok(true);
            }
            *idx = n; // next implicit arg follows the indexed one
            n - 1
        }
        None => {
            let current = *idx;
            *idx = idx.saturating_add(1);
            current
        }
    };
    *max_used = Some(max_used.map_or(arg_index, |m: usize| m.max(arg_index)));
    let Some(arg) = args.get(arg_index) else {
        out.push_str(&format!("%!{verb}(MISSING)"));
        return Ok(true);
    };
    let rendered = format_verb(verb, arg, &flags, precision);
    out.push_str(&pad_formatted(rendered, &flags, width, verb, precision));
    Ok(true)
}

fn printf_width_precision(
    chars: &[char],
    args: &[Value],
    i: &mut usize,
    idx: &mut usize,
    flags: &mut String,
    max_used: &mut Option<usize>,
) -> Result<(usize, Option<usize>)> {
    // Width: digits or '*' (consumes an int argument; a
    // negative star width means left-justify).
    let width: usize;
    if *i < chars.len() && chars[*i] == '*' {
        *i += 1;
        let w = args.get(*idx).map(to_i64_cast).unwrap_or(0);
        *max_used = Some(max_used.map_or(*idx, |m: usize| m.max(*idx)));
        *idx = idx.saturating_add(1);
        if w < 0 {
            if !flags.contains('-') {
                flags.push('-');
            }
            width = w.unsigned_abs() as usize;
        } else {
            width = w as usize;
        }
    } else {
        let mut digits = String::new();
        while *i < chars.len() && chars[*i].is_ascii_digit() {
            digits.push(chars[*i]);
            *i += 1;
        }
        width = if digits.is_empty() {
            0
        } else {
            digits.parse().unwrap_or(usize::MAX)
        };
    }
    if width > MAX_TEMPLATE_STRING {
        bail!("error: printf width {width} exceeds template budget");
    }
    let mut precision = None;
    if *i < chars.len() && chars[*i] == '.' {
        *i += 1;
        if *i < chars.len() && chars[*i] == '*' {
            *i += 1;
            let prec = args.get(*idx).map(to_i64_cast).unwrap_or(0);
            *max_used = Some(max_used.map_or(*idx, |m: usize| m.max(*idx)));
            *idx = idx.saturating_add(1);
            // Negative star precision is treated as omitted.
            if prec > PRINTF_MAX_PRECISION as i64 {
                bail!("error: printf precision {prec} exceeds template budget");
            }
            precision = if prec < 0 { None } else { Some(prec as usize) };
        } else {
            let mut digits = String::new();
            while *i < chars.len() && chars[*i].is_ascii_digit() {
                digits.push(chars[*i]);
                *i += 1;
            }
            // Huge float precision panics in core fmt; error
            // instead of silently clamping it.
            let prec = if digits.is_empty() {
                0
            } else {
                digits.parse().unwrap_or(usize::MAX)
            };
            if prec > PRINTF_MAX_PRECISION {
                bail!("error: printf precision {prec} exceeds template budget");
            }
            precision = Some(prec);
        }
    }
    Ok((width, precision))
}

pub(crate) fn sign_prefix(negative: bool, flags: &str) -> &'static str {
    if negative {
        "-"
    } else if flags.contains('+') {
        "+"
    } else if flags.contains(' ') {
        " "
    } else {
        ""
    }
}

/// Go fmt bad-verb output for a type/verb mismatch:
/// `%!d(string=5)`. Verbs do not coerce in Go (`%d "5"`,
/// `%s 5`, `%f "1.5"`, `%t "true"` all render this form in
/// Helm); coercing here silently produced output Helm never
/// would, hiding chart type bugs.
pub(crate) fn bad_verb(verb: char, arg: &Value) -> String {
    match arg {
        Value::Null => format!("%!{verb}(<nil>)"),
        other => format!(
            "%!{verb}({}={})",
            go_type_name(other),
            go_value_string(other)
        ),
    }
}

pub(crate) fn format_verb(
    verb: char,
    arg: &Value,
    flags: &str,
    precision: Option<usize>,
) -> String {
    if let Some(r) = format_verb_a(verb, arg, flags, precision) {
        return r;
    }
    if let Some(r) = format_verb_b(verb, arg, flags, precision) {
        return r;
    }
    if let Some(r) = format_verb_c(verb, arg, flags, precision) {
        return r;
    }
    if let Some(r) = format_verb_d(verb, arg, flags, precision) {
        return r;
    }
    // %T is the Go type name; every other unsupported verb
    // (including %p on a scalar) is Go's bad-verb form, never a
    // panic (#111: `printf "%T" 42`, `printf "%z" 42`).
    match verb {
        'T' => go_type_name(arg).to_string(),
        _ => bad_verb(verb, arg),
    }
}

fn format_verb_a(verb: char, arg: &Value, flags: &str, precision: Option<usize>) -> Option<String> {
    if !matches!(verb, 'v' | 's' | 'q') {
        return None;
    }
    let result: String = match verb {
        'v' => {
            let text = if flags.contains('#') {
                go_sharp_v(arg)
            } else {
                go_value_string(arg)
            };
            match precision {
                Some(p) if arg.is_string() => text.chars().take(p).collect(),
                _ => text,
            }
        }
        's' => {
            let Some(text) = arg.as_str() else {
                return Some(bad_verb(verb, arg));
            };
            let text = text.to_string();
            match precision {
                Some(p) => text.chars().take(p).collect(),
                None => text,
            }
        }
        'q' => match arg {
            // %q on an integer is a single-quoted character.
            Value::Number(n) if !n.is_f64() => {
                let c = char::from_u32(to_i64_cast(arg) as u32).unwrap_or('\u{fffd}');
                format!("'{}'", escape_go_char(c, '\''))
            }
            Value::String(text) => {
                let text = match precision {
                    Some(p) => text.chars().take(p).collect::<String>(),
                    None => text.clone(),
                };
                format!(
                    "\"{}\"",
                    text.chars()
                        .map(|c| escape_go_char(c, '"'))
                        .collect::<String>()
                )
            }
            other => bad_verb(verb, other),
        },
        _ => unreachable!(),
    };
    Some(result)
}

fn format_verb_b(verb: char, arg: &Value, flags: &str, precision: Option<usize>) -> Option<String> {
    if !matches!(verb, 'd' | 'i' | 'b' | 'o' | 'O' | 'x' | 'X') {
        return None;
    }
    let result: String = match verb {
        'd' | 'i' | 'b' | 'o' | 'O' | 'x' | 'X' => {
            // %x/%X on a string hex-encodes its bytes.
            if matches!(verb, 'x' | 'X') && arg.is_string() {
                let text = value_to_string(arg);
                let bytes = match precision {
                    Some(p) => &text.as_bytes()[..p.min(text.len())],
                    None => text.as_bytes(),
                };
                let hex: String = bytes
                    .iter()
                    .map(|b| {
                        if flags.contains(' ') {
                            format!("{b:02x} ")
                        } else if verb == 'X' {
                            format!("{b:02X}")
                        } else {
                            format!("{b:02x}")
                        }
                    })
                    .collect();
                return Some(hex.trim_end().to_string());
            }
            let Some(n) = arg
                .as_i64()
                .or_else(|| arg.as_u64().and_then(|n| i64::try_from(n).ok()))
            else {
                return Some(bad_verb(verb, arg));
            };
            let digits = match verb {
                'b' => format!("{:b}", n.unsigned_abs()),
                'o' | 'O' => format!("{:o}", n.unsigned_abs()),
                'x' => format!("{:x}", n.unsigned_abs()),
                'X' => format!("{:X}", n.unsigned_abs()),
                _ => n.unsigned_abs().to_string(),
            };
            // Precision is a minimum digit count; %.0d of 0 is "".
            let digits = match precision {
                Some(0) if n == 0 => String::new(),
                Some(p) if digits.len() < p => {
                    format!("{}{digits}", "0".repeat(p - digits.len()))
                }
                _ => digits,
            };
            let prefix = if flags.contains('#') && n != 0 {
                match verb {
                    'b' => "0b",
                    // %#o adds a leading 0, %#O adds 0o.
                    'o' => "0",
                    'O' => "0o",
                    'x' => "0x",
                    'X' => "0X",
                    _ => "",
                }
            } else {
                ""
            };
            format!("{}{prefix}{digits}", sign_prefix(n < 0, flags))
        }
        _ => unreachable!(),
    };
    Some(result)
}

fn format_verb_c(verb: char, arg: &Value, flags: &str, precision: Option<usize>) -> Option<String> {
    if !matches!(verb, 'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 't' | 'c') {
        return None;
    }
    let result: String = match verb {
        'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
            let Some(value) = (match arg {
                Value::Number(n) if n.is_f64() => n.as_f64(),
                _ => None,
            }) else {
                return Some(bad_verb(verb, arg));
            };
            let body = if value.is_nan() {
                "NaN".to_string()
            } else if value.is_infinite() {
                if value > 0.0 {
                    "+Inf".into()
                } else {
                    "-Inf".into()
                }
            } else {
                match verb {
                    'f' | 'F' => {
                        let text = format!("{:.*}", precision.unwrap_or(6), value.abs());
                        format!("{}{text}", sign_prefix(value < 0.0, flags))
                    }
                    'e' | 'E' => {
                        let text = format!("{:.*e}", precision.unwrap_or(6), value.abs());
                        let (mantissa, exp) = text.split_once('e').unwrap();
                        let exp: i32 = exp.parse().unwrap_or(0);
                        format!(
                            "{}{mantissa}{}{}{:02}",
                            sign_prefix(value < 0.0, flags),
                            if verb == 'E' { "E" } else { "e" },
                            if exp < 0 { "-" } else { "+" },
                            exp.abs()
                        )
                    }
                    _ => {
                        let text = go_g_format(value.abs(), precision, verb == 'G');
                        format!("{}{text}", sign_prefix(value < 0.0, flags))
                    }
                }
            };
            // %#g keeps trailing zeros / a decimal point; the
            // common cases are covered by precision formatting.
            body
        }
        't' => match arg.as_bool() {
            Some(value) => value.to_string(),
            None => bad_verb(verb, arg),
        },
        'c' => match arg.as_i64() {
            Some(n) => char::from_u32(n as u32).unwrap_or('\u{fffd}').to_string(),
            None => bad_verb(verb, arg),
        },
        _ => unreachable!(),
    };
    Some(result)
}

fn format_verb_d(
    verb: char,
    arg: &Value,
    flags: &str,
    _precision: Option<usize>,
) -> Option<String> {
    if !matches!(verb, 'U') {
        return None;
    }
    let result: String = match verb {
        'U' => {
            let Some(n) = arg.as_i64() else {
                return Some(bad_verb(verb, arg));
            };
            if flags.contains('#') {
                let c = char::from_u32(n as u32).unwrap_or('\u{fffd}');
                format!("U+{n:04X} '{}'", escape_go_char(c, '\''))
            } else {
                format!("U+{n:04X}")
            }
        }
        _ => unreachable!(),
    };
    Some(result)
}

pub(crate) fn escape_go_char(c: char, quote: char) -> String {
    match c {
        '\\' => "\\\\".into(),
        '\n' => "\\n".into(),
        '\t' => "\\t".into(),
        '\r' => "\\r".into(),
        '\u{7}' => "\\a".into(),
        '\u{8}' => "\\b".into(),
        '\u{c}' => "\\f".into(),
        '\u{b}' => "\\v".into(),
        c if c == quote => format!("\\{c}"),
        c if c.is_control() => format!("\\x{:02x}", c as u32),
        c => c.to_string(),
    }
}

/// %#v: Go-syntax representation.
pub(crate) fn go_sharp_v(arg: &Value) -> String {
    match arg {
        Value::String(s) => format!(
            "\"{}\"",
            s.chars()
                .map(|c| escape_go_char(c, '"'))
                .collect::<String>()
        ),
        Value::Array(items) => format!(
            "[]interface {{}}{{{}}}",
            items.iter().map(go_sharp_v).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "map[string]interface {{}}{{{}}}",
            map.iter()
                .map(|(k, v)| format!(
                    "\"{}\":{}",
                    k.chars()
                        .map(|c| escape_go_char(c, '"'))
                        .collect::<String>(),
                    go_sharp_v(v)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => go_value_string(other),
    }
}

pub(crate) fn pad_formatted(
    rendered: String,
    flags: &str,
    width: usize,
    verb: char,
    precision: Option<usize>,
) -> String {
    let len = rendered.chars().count();
    if len >= width {
        return rendered;
    }
    let pad = width - len;
    // Zero padding is ignored for integers with a precision and
    // for Inf/NaN, exactly as in Go.
    let zero_pad = flags.contains('0')
        && !flags.contains('-')
        && "difFeEgGxXoOb".contains(verb)
        && !(precision.is_some() && "dibxXoO".contains(verb))
        && !rendered.contains("Inf")
        && !rendered.contains("NaN");
    if flags.contains('-') {
        format!("{rendered}{}", " ".repeat(pad))
    } else if zero_pad {
        // Zeros go after the sign and any 0x/0o/0b prefix:
        // %#08x of 255 is 0x0000ff, not 00000xff.
        let bytes = rendered.as_bytes();
        let mut split = 0;
        if split < bytes.len() && matches!(bytes[split], b'-' | b'+' | b' ') {
            split += 1;
        }
        if rendered[split..].starts_with("0x")
            || rendered[split..].starts_with("0X")
            || rendered[split..].starts_with("0o")
            || rendered[split..].starts_with("0b")
        {
            split += 2;
        }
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
