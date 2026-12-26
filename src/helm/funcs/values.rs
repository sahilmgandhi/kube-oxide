use super::*;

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

/// Go template `eq`/`ne`: only basic kinds compare (numbers
/// cross int/float, strings, bools). `eq 1 "1"` is an execution
/// error in Helm ("incompatible types for comparison"), not
/// false; maps/slices are not comparable either (use Sprig
/// `deepEqual`). One deliberate leniency: comparing against nil
/// (`eq .Values.foo nil`, a common chart idiom) yields false for
/// a set value instead of erroring on the nil operand's kind.
pub(crate) fn eq_checked(a: &Value, b: &Value) -> Result<bool> {
    if sentinel_bytes(a).is_some() || sentinel_bytes(b).is_some() {
        return Ok(value_bytes(a) == value_bytes(b));
    }
    match (a, b) {
        (Value::Null, Value::Null) => Ok(true),
        (Value::Null, _) | (_, Value::Null) => Ok(false),
        _ if a.is_number() && b.is_number() => Ok(values_equal(a, b)),
        (Value::String(_), Value::String(_)) | (Value::Bool(_), Value::Bool(_)) => Ok(a == b),
        (Value::Array(_), _)
        | (Value::Object(_), _)
        | (_, Value::Array(_))
        | (_, Value::Object(_)) => {
            bail!(
                "error: invalid type for comparison: {} vs {}",
                go_type_name(a),
                go_type_name(b)
            )
        }
        _ => bail!(
            "error: incompatible types for comparison: {} vs {}",
            go_type_name(a),
            go_type_name(b)
        ),
    }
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
    if let Some(bytes) = sentinel_bytes(value) {
        return !bytes.is_empty();
    }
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
    // Translate RE2 syntax Rust's regex rejects:
    // - \Q...\E literal quoting
    // - '-' next to a class escape inside [...] ([\w-\.], [a-\d])
    let mut out = String::with_capacity(pat.len());
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == 'Q' {
            i += 2;
            while i < chars.len() && !(chars[i] == '\\' && chars.get(i + 1) == Some(&'E')) {
                if "\\.+*?()|[]{}^$#&-~".contains(chars[i]) {
                    out.push('\\');
                }
                out.push(chars[i]);
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        if chars[i] == '\\' && i + 1 < chars.len() {
            out.push(chars[i]);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        match chars[i] {
            '[' => in_class = true,
            ']' => in_class = false,
            '-' if in_class => {
                let prev_is_class_escape =
                    i >= 2 && chars[i - 2] == '\\' && "wWdDsS".contains(chars[i - 1]);
                let next_is_class_escape = chars.get(i + 1) == Some(&'\\')
                    && chars.get(i + 2).is_some_and(|c| "wWdDsS".contains(*c));
                if prev_is_class_escape || next_is_class_escape {
                    out.push('\\');
                }
            }
            _ => {}
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}
/// Go strings are byte strings; `b64dec` of binary data cannot
/// live in a JSON string without corrupting it (len grew via
/// U+FFFD, #116). Non-UTF-8 results ride in a sentinel object
/// that the string-facing helpers below unwrap.
pub(crate) const BYTES_SENTINEL: &str = "__kube_oxide_bytes_b64__";

pub(crate) fn bytes_value(bytes: Vec<u8>) -> Value {
    match String::from_utf8(bytes) {
        Ok(text) => Value::String(text),
        Err(e) => json!({ BYTES_SENTINEL: b64_encode(e.as_bytes()) }),
    }
}

pub(crate) fn sentinel_bytes(value: &Value) -> Option<Vec<u8>> {
    let map = value.as_object()?;
    if map.len() != 1 {
        return None;
    }
    map.get(BYTES_SENTINEL)
        .and_then(Value::as_str)
        .map(b64_decode)
}

pub(crate) fn value_bytes(value: &Value) -> Vec<u8> {
    if let Some(bytes) = sentinel_bytes(value) {
        return bytes;
    }
    value_to_string(value).into_bytes()
}

/// Masterminds semver value shape (from the `semver` function).
pub(crate) fn semver_parts_of(value: &Value) -> Option<(u64, u64, u64, String, String)> {
    let map = value.as_object()?;
    if map.len() != 6 {
        return None;
    }
    if !map.get("Original").is_some_and(Value::is_string) {
        return None;
    }
    Some((
        map.get("Major")?.as_u64()?,
        map.get("Minor")?.as_u64()?,
        map.get("Patch")?.as_u64()?,
        map.get("Prerelease")?.as_str()?.to_string(),
        map.get("Metadata")?.as_str()?.to_string(),
    ))
}

pub(crate) fn semver_value(major: u64, minor: u64, patch: u64, pre: &str, meta: &str) -> Value {
    let mut original = format!("{major}.{minor}.{patch}");
    if !pre.is_empty() {
        original.push('-');
        original.push_str(pre);
    }
    if !meta.is_empty() {
        original.push('+');
        original.push_str(meta);
    }
    json!({
        "Major": major, "Minor": minor, "Patch": patch,
        "Prerelease": pre, "Metadata": meta, "Original": original,
    })
}

pub(crate) fn semver_string(value: &Value) -> Option<String> {
    let (major, minor, patch, pre, _) = semver_parts_of(value)?;
    Some(if pre.is_empty() {
        format!("{major}.{minor}.{patch}")
    } else {
        format!("{major}.{minor}.{patch}-{pre}")
    })
}

pub fn value_to_string(value: &Value) -> String {
    if let Some(bytes) = sentinel_bytes(value) {
        return String::from_utf8_lossy(&bytes).to_string();
    }
    if let Some(text) = semver_string(value) {
        return text;
    }
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match n.as_f64() {
            // Integral floats print without ".0" (Go %v / cast).
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 => {
                format!("{}", f as i64)
            }
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// Go `%v` formatting: map[k:v] with sorted keys, [a b] slices,
/// <nil>, and %g floats.
pub(crate) fn go_value_string(value: &Value) -> String {
    if let Some(bytes) = sentinel_bytes(value) {
        return String::from_utf8_lossy(&bytes).to_string();
    }
    if let Some(text) = semver_string(value) {
        return text;
    }
    match value {
        Value::Null => "<nil>".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => go_g_format(f, None, false),
            _ => n.to_string(),
        },
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(go_value_string)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        Value::Object(map) => format!(
            "map[{}]",
            map.iter()
                .map(|(k, v)| format!("{k}:{}", go_value_string(v)))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    }
}

pub(crate) fn go_type_name(value: &Value) -> &'static str {
    if sentinel_bytes(value).is_some() {
        return "string";
    }
    match value {
        Value::Null => "<nil>",
        Value::Bool(_) => "bool",
        Value::String(_) => "string",
        Value::Array(_) => "[]interface {}",
        Value::Object(_) => "map[string]interface {}",
        Value::Number(n) if n.is_f64() => "float64",
        // Template literals and YAML values are Go `int`;
        // Value cannot tell them from Sprig int64 results, and
        // `typeOf 42`/`%T` must read "int" (#111/#116).
        Value::Number(_) => "int",
    }
}

/// Go fmt.Sprint/Sprintln spacing: Sprint adds spaces between
/// operands when neither adjacent operand is a string.
pub(crate) fn go_sprint(args: &[Value], println: bool) -> String {
    let mut out = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 && (println || (!args[i - 1].is_string() && !arg.is_string())) {
            out.push(' ');
        }
        out.push_str(&go_value_string(arg));
    }
    if println {
        out.push('\n');
    }
    out
}

/// Go %g: significant-digit precision, exponent form when the
/// decimal exponent is < -4 or >= precision (default precision
/// behaves like 6 for the exponent threshold, keeping the
/// shortest digits).
pub(crate) fn go_g_format(value: f64, precision: Option<usize>, upper: bool) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    // Shortest scientific form gives the significant digits.
    let sci = format!("{:e}", abs); // e.g. 1.2345e6, 5e-5
    let (mantissa, exp_text) = sci.split_once('e').unwrap();
    let exp: i32 = exp_text.parse().unwrap_or(0);
    let shortest_digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let shortest_digits = shortest_digits.trim_end_matches('0');
    let (digits, threshold) = match precision {
        Some(p) => {
            let p = p.max(1);
            // Round to p significant digits via scientific format.
            let rounded = format!("{:.*e}", p - 1, abs);
            let (m, e) = rounded.split_once('e').unwrap();
            let exp: i32 = e.parse().unwrap_or(0);
            let digits: String = m.chars().filter(|c| c.is_ascii_digit()).collect();
            return go_g_assemble(sign, &digits, exp, p as i32, upper, true);
        }
        None => (shortest_digits.to_string(), 6),
    };
    go_g_assemble(sign, &digits, exp, threshold, upper, false)
}

pub(crate) fn go_g_assemble(
    sign: &str,
    digits: &str,
    exp: i32,
    threshold: i32,
    upper: bool,
    explicit_precision: bool,
) -> String {
    let digits = if explicit_precision {
        digits.trim_end_matches('0')
    } else {
        digits
    };
    let digits = if digits.is_empty() { "0" } else { digits };
    if exp < -4 || exp >= threshold {
        let mantissa = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.to_string()
        };
        format!(
            "{sign}{mantissa}{}{}{:02}",
            if upper { "E" } else { "e" },
            if exp < 0 { "-" } else { "+" },
            exp.abs()
        )
    } else if exp >= 0 {
        let int_len = (exp + 1) as usize;
        if digits.len() <= int_len {
            format!("{sign}{digits}{}", "0".repeat(int_len - digits.len()))
        } else {
            format!("{sign}{}.{}", &digits[..int_len], &digits[int_len..])
        }
    } else {
        format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize))
    }
}

/// Go cases.Title / sprig untitle: change the first letter of
/// each word (after a non-letter), preserving separators and the
/// rest of each word ("hello-world" -> "Hello-World").
pub(crate) fn title_case(text: &str, upper: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_is_letter = false;
    for c in text.chars() {
        if c.is_alphabetic() && !prev_is_letter {
            if upper {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
        } else {
            out.push(c);
        }
        prev_is_letter = c.is_alphanumeric();
    }
    out
}

/// Go strings.Split/SplitN: an empty separator splits after each
/// UTF-8 character with no empty ends; n == 0 yields no parts.
pub(crate) fn split_go(sep: &str, text: &str, n: i64) -> Vec<Value> {
    if n == 0 {
        return Vec::new();
    }
    let parts: Vec<String> = if sep.is_empty() {
        let chars: Vec<char> = text.chars().collect();
        if n > 0 && (n as usize) < chars.len() {
            let mut parts: Vec<String> = chars[..n as usize - 1]
                .iter()
                .map(|c| c.to_string())
                .collect();
            parts.push(chars[n as usize - 1..].iter().collect());
            parts
        } else {
            chars.iter().map(|c| c.to_string()).collect()
        }
    } else if n > 0 {
        text.splitn(n as usize, sep).map(str::to_string).collect()
    } else {
        text.split(sep).map(str::to_string).collect()
    };
    parts.into_iter().map(Value::String).collect()
}

/// Minimal TOML encoding for sprig `toToml` (dicts of scalars,
/// arrays, and nested tables).
pub(crate) fn to_toml(value: &Value) -> String {
    fn scalar(value: &Value) -> String {
        match value {
            Value::String(s) => format!("{:?}", s),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Array(items) => format!(
                "[{}]",
                items.iter().map(scalar).collect::<Vec<_>>().join(", ")
            ),
            Value::Object(map) => format!(
                "{{{}}}",
                map.iter()
                    .map(|(k, v)| format!("{k} = {}", scalar(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Null => "\"\"".into(),
        }
    }
    fn table(map: &serde_json::Map<String, Value>, prefix: &str, out: &mut String) {
        for (key, value) in map {
            if !value.is_object() {
                out.push_str(&format!("{key} = {}\n", scalar(value)));
            }
        }
        for (key, value) in map {
            if let Value::Object(inner) = value {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                out.push_str(&format!("[{path}]\n"));
                table(inner, &path, out);
            }
        }
    }
    match value {
        Value::Object(map) => {
            let mut out = String::new();
            table(map, "", &mut out);
            // Sprig toToml ends with a newline (#116).
            if out.is_empty() {
                out.push('\n');
            }
            out
        }
        other => scalar(other),
    }
}

/// Helm `toYaml` (sigs.k8s.io/yaml over gopkg.in/yaml.v2):
/// strings containing double quotes are single-quoted, so
/// `tpl (toYaml .)` round-trips `{{ include "x" . }}` instead of
/// producing `""x""` (#113). Sequences under a mapping key are
/// indentless, like yaml.v2. No trailing newline (Helm trims it).
pub(crate) fn to_yaml_helm(value: &Value) -> String {
    fn scalar(value: &Value) -> String {
        match value {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => match n.as_f64() {
                Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 => {
                    format!("{}", f as i64)
                }
                _ => n.to_string(),
            },
            Value::String(s) => yaml_string(s),
            Value::Object(_) if sentinel_bytes(value).is_some() => {
                yaml_string(&value_to_string(value))
            }
            Value::Array(items) if items.is_empty() => "[]".into(),
            Value::Object(map) if map.is_empty() => "{}".into(),
            other => yaml_string(&value_to_string(other)),
        }
    }
    fn yaml_string(s: &str) -> String {
        if s.is_empty() {
            return "\"\"".into();
        }
        let needs_quote = s != s.trim()
            || s.chars().any(|c| c.is_control())
            || s.contains(": ")
            || s.contains(" #")
            || s.ends_with(':')
            || s.starts_with([
                '!', '&', '*', '|', '>', '%', '@', '`', '#', ',', '[', ']', '{', '}', '\'', '"',
            ])
            || (s.starts_with('-') && (s.len() == 1 || s[1..].starts_with(' ')))
            || ((s.starts_with('?') || s.starts_with(':'))
                && (s.len() == 1 || s[1..].starts_with(' ')))
            || matches!(
                s.to_ascii_lowercase().as_str(),
                "null"
                    | "~"
                    | "true"
                    | "false"
                    | "yes"
                    | "no"
                    | "on"
                    | "off"
                    | ".inf"
                    | "-.inf"
                    | "+.inf"
                    | ".nan"
            )
            || numeric_like(s)
            || date_like(s);
        if needs_quote {
            // Single-quoted style: only `'` needs escaping (by
            // doubling); double quotes stay literal for tpl.
            if s.chars().any(|c| c.is_control() && c != '\n') {
                return format!("{:?}", s);
            }
            if s.contains('"') || s.contains("{{") {
                return format!("'{}'", s.replace('\'', "''"));
            }
            return serde_json::to_string(s).unwrap_or_else(|_| format!("{:?}", s));
        }
        s.to_string()
    }
    fn numeric_like(s: &str) -> bool {
        let body = s.trim_prefix(['-', '+']);
        if body.is_empty() || !body.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return false;
        }
        if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
            return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit());
        }
        // Integers, floats, exponents, underscores, sexagesimal-ish
        // colon numbers: quote anything a YAML parser might read
        // back as a number. Versions like 1.16.0 stay plain.
        body.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '_' | '+' | '-' | ':'))
            && s.parse::<f64>().is_ok()
    }
    fn date_like(s: &str) -> bool {
        // 2026-01-02 (yaml.v2 timestamp) must stay a string.
        let b = s.as_bytes();
        b.len() >= 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b[..4].iter().all(|c| c.is_ascii_digit())
            && b[5..7].iter().all(|c| c.is_ascii_digit())
            && b[8..10].iter().all(|c| c.is_ascii_digit())
    }
    fn block_scalar(s: &str, indent: usize) -> Option<String> {
        if !s.contains('\n')
            || s.chars().any(|c| c.is_control() && c != '\n')
            || s.lines().any(|l| l != l.trim_end())
        {
            return None;
        }
        let header = if s.ends_with("\n\n") {
            "|+"
        } else if s.ends_with('\n') {
            "|"
        } else {
            "|-"
        };
        let pad = " ".repeat(indent);
        let mut out = header.to_string();
        for line in s.trim_end_matches('\n').split('\n') {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(&pad);
                out.push_str(line);
            }
        }
        if header == "|+" {
            // Extra trailing newlines become blank lines.
            for _ in 0..s.len() - s.trim_end_matches('\n').len() - 1 {
                out.push('\n');
            }
        }
        Some(out)
    }
    fn emit(value: &Value, indent: usize, out: &mut String) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                for (key, item) in map {
                    out.push_str(&" ".repeat(indent));
                    out.push_str(&yaml_string(key));
                    out.push(':');
                    emit_value(item, indent, out);
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for item in items {
                    match item {
                        Value::Object(map) if !map.is_empty() => {
                            // "- key: value", later keys at indent+2.
                            let mut inner = String::new();
                            emit(item, indent + 2, &mut inner);
                            out.push_str(&" ".repeat(indent));
                            out.push_str("- ");
                            out.push_str(inner[indent + 2..].trim_start_matches(' '));
                            // trim_start above only removed the
                            // first line's indent (no newline yet).
                        }
                        Value::Array(inner_items) if !inner_items.is_empty() => {
                            let mut inner = String::new();
                            emit(item, indent + 2, &mut inner);
                            out.push_str(&" ".repeat(indent));
                            out.push_str("- ");
                            out.push_str(&inner[indent + 2..]);
                        }
                        Value::String(text) if text.contains('\n') => {
                            out.push_str(&" ".repeat(indent));
                            out.push('-');
                            emit_value(item, indent, out);
                        }
                        other => {
                            out.push_str(&" ".repeat(indent));
                            out.push_str("- ");
                            out.push_str(&scalar(other));
                            out.push('\n');
                        }
                    }
                }
            }
            Value::String(s) if s.contains('\n') => {
                out.push_str(&" ".repeat(indent));
                match block_scalar(s, indent + 2) {
                    Some(block) => out.push_str(&block),
                    None => out.push_str(&format!("{:?}", s)),
                }
                out.push('\n');
            }
            other => {
                out.push_str(&" ".repeat(indent));
                out.push_str(&scalar(other));
                out.push('\n');
            }
        }
    }
    /// Value after `key:` at column `indent` (or after `-`).
    fn emit_value(item: &Value, indent: usize, out: &mut String) {
        match item {
            Value::Object(map) if !map.is_empty() => {
                out.push('\n');
                emit(item, indent + 2, out);
            }
            Value::Array(items) if !items.is_empty() => {
                // yaml.v2 sequences are indentless under a key.
                out.push('\n');
                emit(item, indent, out);
            }
            Value::String(s) if s.contains('\n') => match block_scalar(s, indent + 2) {
                Some(block) => {
                    out.push(' ');
                    out.push_str(&block);
                    out.push('\n');
                }
                None => {
                    out.push(' ');
                    out.push_str(&format!("{:?}", s));
                    out.push('\n');
                }
            },
            other => {
                out.push(' ');
                out.push_str(&scalar(other));
                out.push('\n');
            }
        }
    }
    let mut out = String::new();
    emit(value, 0, &mut out);
    out.trim_end_matches('\n').to_string()
}

/// Minimal TOML parser for Sprig `fromToml` (#116): tables,
/// array tables, dotted/quoted keys, strings (basic/literal,
/// multiline), integers, floats, booleans, arrays, inline
/// tables, and datetimes (kept as strings).
pub(crate) fn parse_toml(text: &str) -> std::result::Result<Value, String> {
    struct Parser {
        chars: Vec<char>,
        pos: usize,
    }
    impl Parser {
        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }
        fn bump(&mut self) -> Option<char> {
            let c = self.peek();
            if c.is_some() {
                self.pos += 1;
            }
            c
        }
        fn skip_ws_comments(&mut self, newlines: bool) {
            loop {
                match self.peek() {
                    Some(c) if c == ' ' || c == '\t' || c == '\r' => {
                        self.pos += 1;
                    }
                    Some('\n') if newlines => {
                        self.pos += 1;
                    }
                    Some('#') => {
                        while let Some(c) = self.peek() {
                            if c == '\n' {
                                break;
                            }
                            self.pos += 1;
                        }
                    }
                    _ => break,
                }
            }
        }
        fn expect(&mut self, want: char) -> std::result::Result<(), String> {
            self.skip_ws_comments(false);
            if self.bump() == Some(want) {
                Ok(())
            } else {
                Err(format!("expected {want:?} in TOML"))
            }
        }
        fn key(&mut self) -> std::result::Result<Vec<String>, String> {
            let mut parts = Vec::new();
            loop {
                self.skip_ws_comments(false);
                let part = match self.peek() {
                    Some('"') | Some('\'') => match self.string()? {
                        Value::String(s) => s,
                        _ => unreachable!(),
                    },
                    _ => {
                        let start = self.pos;
                        while self
                            .peek()
                            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                        {
                            self.pos += 1;
                        }
                        if self.pos == start {
                            return Err("expected a key in TOML".into());
                        }
                        self.chars[start..self.pos].iter().collect()
                    }
                };
                parts.push(part);
                self.skip_ws_comments(false);
                if self.peek() == Some('.') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            Ok(parts)
        }
        fn string(&mut self) -> std::result::Result<Value, String> {
            let quote = self.bump().ok_or("unterminated TOML string")?;
            let multiline = self.chars[self.pos..].starts_with(&[quote, quote]);
            if multiline {
                self.pos += 2;
                if self.peek() == Some('\n') {
                    self.pos += 1;
                }
            }
            let mut out = String::new();
            loop {
                let Some(c) = self.bump() else {
                    return Err("unterminated TOML string".into());
                };
                if c == quote {
                    if multiline {
                        if self.chars[self.pos..].starts_with(&[quote, quote]) {
                            self.pos += 2;
                            break;
                        }
                        out.push(c);
                    } else {
                        break;
                    }
                } else if c == '\\' && quote == '"' {
                    match self.bump() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('r') => out.push('\r'),
                        Some('\\') => out.push('\\'),
                        Some('"') => out.push('"'),
                        Some('u') => {
                            let hex: String = (0..4).filter_map(|_| self.bump()).collect();
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|_| "bad TOML unicode escape".to_string())?;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        Some('\n') if multiline => {
                            // Line-ending backslash trims whitespace.
                            self.skip_ws_comments(true);
                        }
                        Some(other) => {
                            out.push('\\');
                            out.push(other);
                        }
                        None => return Err("unterminated TOML string".into()),
                    }
                } else if c == '\n' && !multiline {
                    return Err("unterminated TOML string".into());
                } else {
                    out.push(c);
                }
            }
            Ok(Value::String(out))
        }
        fn value(&mut self) -> std::result::Result<Value, String> {
            self.skip_ws_comments(false);
            match self.peek() {
                Some('"') | Some('\'') => self.string(),
                Some('[') => {
                    self.pos += 1;
                    let mut items = Vec::new();
                    loop {
                        self.skip_ws_comments(true);
                        if self.peek() == Some(']') {
                            self.pos += 1;
                            break;
                        }
                        items.push(self.value()?);
                        self.skip_ws_comments(true);
                        if self.peek() == Some(',') {
                            self.pos += 1;
                        } else if self.peek() == Some(']') {
                            self.pos += 1;
                            break;
                        } else {
                            return Err("expected ',' or ']' in TOML array".into());
                        }
                    }
                    Ok(Value::Array(items))
                }
                Some('{') => {
                    self.pos += 1;
                    let mut map = serde_json::Map::new();
                    loop {
                        self.skip_ws_comments(true);
                        if self.peek() == Some('}') {
                            self.pos += 1;
                            break;
                        }
                        let keys = self.key()?;
                        self.expect('=')?;
                        let val = self.value()?;
                        insert_path(&mut map, &keys, val);
                        self.skip_ws_comments(true);
                        if self.peek() == Some(',') {
                            self.pos += 1;
                        } else if self.peek() == Some('}') {
                            self.pos += 1;
                            break;
                        } else {
                            return Err("expected ',' or '}' in TOML inline table".into());
                        }
                    }
                    Ok(Value::Object(map))
                }
                Some(_) => {
                    let start = self.pos;
                    while self
                        .peek()
                        .is_some_and(|c| !matches!(c, ',' | ']' | '}' | '#' | '\n'))
                    {
                        self.pos += 1;
                    }
                    let token: String = self.chars[start..self.pos]
                        .iter()
                        .collect::<String>()
                        .trim()
                        .to_string();
                    parse_toml_scalar(&token)
                }
                None => Err("expected a value in TOML".into()),
            }
        }
    }
    fn insert_path(map: &mut serde_json::Map<String, Value>, keys: &[String], val: Value) {
        if keys.len() == 1 {
            map.insert(keys[0].clone(), val);
            return;
        }
        let entry = map
            .entry(keys[0].clone())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(serde_json::Map::new());
        }
        insert_path(entry.as_object_mut().unwrap(), &keys[1..], val);
    }
    fn parse_toml_scalar(token: &str) -> std::result::Result<Value, String> {
        match token {
            "true" => return Ok(Value::Bool(true)),
            "false" => return Ok(Value::Bool(false)),
            "inf" | "+inf" => return Ok(json!(f64::INFINITY)),
            "-inf" => return Ok(json!(f64::NEG_INFINITY)),
            "nan" | "+nan" | "-nan" => return Ok(Value::Null),
            _ => {}
        }
        let cleaned = token.replace('_', "");
        for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
            if let Some(digits) = cleaned.strip_prefix(prefix) {
                return i64::from_str_radix(digits, radix)
                    .map(|n| json!(n))
                    .map_err(|_| format!("invalid TOML integer {token:?}"));
            }
        }
        if let Ok(n) = cleaned.parse::<i64>() {
            return Ok(json!(n));
        }
        if cleaned
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '+' || c == '-')
            && cleaned
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
            && let Ok(f) = cleaned.parse::<f64>()
        {
            return Ok(json!(f));
        }
        // Datetimes and anything else stay strings, as Go's
        // map[string]interface{} decode would type them time.Time;
        // charts compare/print them textually.
        if token.is_empty() {
            return Err("expected a value in TOML".into());
        }
        Ok(Value::String(token.to_string()))
    }

    let mut parser = Parser {
        chars: text.chars().collect(),
        pos: 0,
    };
    let mut root = serde_json::Map::new();
    let mut table_path: Vec<String> = Vec::new();
    loop {
        parser.skip_ws_comments(true);
        let Some(c) = parser.peek() else { break };
        if c == '[' {
            let array_table = parser.chars[parser.pos..].starts_with(&['[', '[']);
            parser.pos += if array_table { 2 } else { 1 };
            table_path = parser.key()?;
            if array_table {
                parser.expect(']')?;
                parser.expect(']')?;
                // Append a fresh object at the array-table path.
                fn append_table(map: &mut serde_json::Map<String, Value>, keys: &[String]) {
                    if keys.len() == 1 {
                        let entry = map
                            .entry(keys[0].clone())
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if !entry.is_array() {
                            *entry = Value::Array(Vec::new());
                        }
                        entry
                            .as_array_mut()
                            .unwrap()
                            .push(Value::Object(serde_json::Map::new()));
                        return;
                    }
                    let entry = map
                        .entry(keys[0].clone())
                        .or_insert_with(|| Value::Object(serde_json::Map::new()));
                    if !entry.is_object() {
                        *entry = Value::Object(serde_json::Map::new());
                    }
                    append_table(entry.as_object_mut().unwrap(), &keys[1..]);
                }
                append_table(&mut root, &table_path);
            } else {
                parser.expect(']')?;
            }
        } else {
            let keys = parser.key()?;
            parser.expect('=')?;
            let val = parser.value()?;
            let mut full = table_path.clone();
            full.extend(keys);
            // Insert, descending into the last array-table element
            // when the table path crosses one.
            fn insert_full(map: &mut serde_json::Map<String, Value>, keys: &[String], val: Value) {
                if keys.len() == 1 {
                    map.insert(keys[0].clone(), val);
                    return;
                }
                let entry = map
                    .entry(keys[0].clone())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                match entry {
                    Value::Object(inner) => insert_full(inner, &keys[1..], val),
                    Value::Array(items) => {
                        if let Some(Value::Object(inner)) = items.last_mut() {
                            insert_full(inner, &keys[1..], val);
                        }
                    }
                    other => {
                        *other = Value::Object(serde_json::Map::new());
                        if let Value::Object(inner) = other {
                            insert_full(inner, &keys[1..], val);
                        }
                    }
                }
            }
            insert_full(&mut root, &full, val);
        }
        // Rest of the line must be blank or a comment.
        parser.skip_ws_comments(false);
        match parser.peek() {
            None | Some('\n') => {}
            Some('#') => parser.skip_ws_comments(true),
            Some(other) => return Err(format!("unexpected {other:?} in TOML")),
        }
    }
    Ok(Value::Object(root))
}
