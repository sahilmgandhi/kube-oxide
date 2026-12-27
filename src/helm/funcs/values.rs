use super::*;

mod toml;
pub(crate) use toml::parse_toml;
mod yaml;
pub(crate) use yaml::{to_yaml_helm, to_yaml_pretty};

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
    if sentinel_bytes(a).is_some() || sentinel_bytes(b).is_some() {
        return value_bytes(a) == value_bytes(b);
    }
    if a.is_number() && b.is_number() {
        if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
            return x == y;
        }
        if let (Some(x), Some(y)) = (a.as_u64(), b.as_u64()) {
            return x == y;
        }
        return a.as_f64() == b.as_f64();
    }
    // Cross-numeric equality applies at any depth (#151):
    // deepEqual (list 1) (list 1.0), has/uniq over YAML floats.
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| values_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| values_equal(v, w)))
        }
        _ => a == b,
    }
}

/// Numbers decoded from YAML/JSON into Go `interface{}` are
/// float64 (sigs.k8s.io/yaml goes through JSON; encoding/json
/// likewise), so `.Values.port` is float64 even when integral
/// (#151). Normalize every YAML/JSON-loaded tree; template
/// literals and Sprig int results stay integers.
pub(crate) fn normalize_numbers_to_f64(value: Value) -> Value {
    match value {
        Value::Number(n) if !n.is_f64() => match n.as_f64() {
            Some(f) => json!(f),
            None => Value::Number(n),
        },
        Value::Array(items) => {
            Value::Array(items.into_iter().map(normalize_numbers_to_f64).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, normalize_numbers_to_f64(v)))
                .collect(),
        ),
        other => other,
    }
}

/// JSON encoding for toJson/toPrettyJson/toRawJson (#151):
/// unwrap the bytes sentinel at any depth (Go marshals the
/// string, replacing invalid UTF-8), and HTML-escape <>&
/// like encoding/json unless `raw`.
pub(crate) fn helm_json_string(value: &Value, pretty: bool, raw: bool) -> String {
    fn unwrap(value: &Value) -> Value {
        if sentinel_bytes(value).is_some() {
            return Value::String(value_to_string(value));
        }
        match value {
            Value::Array(items) => Value::Array(items.iter().map(unwrap).collect()),
            Value::Object(map) => {
                Value::Object(map.iter().map(|(k, v)| (k.clone(), unwrap(v))).collect())
            }
            // Go encoding/json prints float64(1) as 1, not 1.0.
            Value::Number(n) if n.is_f64() => match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 => {
                    json!(f as i64)
                }
                _ => value.clone(),
            },
            other => other.clone(),
        }
    }
    let value = unwrap(value);
    let text = if pretty {
        serde_json::to_string_pretty(&value).unwrap_or_default()
    } else {
        value.to_string()
    };
    if raw {
        text
    } else {
        // encoding/json escapes <, >, & inside strings; they
        // cannot appear outside strings in JSON output.
        text.replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    }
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
