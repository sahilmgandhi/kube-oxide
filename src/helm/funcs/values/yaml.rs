use super::*;

/// Helm `toYaml` (sigs.k8s.io/yaml over gopkg.in/yaml.v2):
/// strings containing double quotes are single-quoted, so
/// `tpl (toYaml .)` round-trips `{{ include "x" . }}` instead of
/// producing `""x""` (#113). Sequences under a mapping key are
/// indentless, like yaml.v2. No trailing newline (Helm trims it).
pub(crate) fn to_yaml_helm(value: &Value) -> String {
    to_yaml_helm_pretty(value, false)
}

/// Helm `toYamlPretty` (#151): like toYaml, but block sequence
/// items are indented under their key (`  - x`, yaml.v3 style).
pub(crate) fn to_yaml_pretty(value: &Value) -> String {
    to_yaml_helm_pretty(value, true)
}

fn to_yaml_helm_pretty(value: &Value, pretty: bool) -> String {
    let mut out = String::new();
    yaml_emit(value, 0, pretty, &mut out);
    out.trim_end_matches('\n').to_string()
}

fn yaml_scalar(value: &Value) -> String {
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
        Value::Object(_) if sentinel_bytes(value).is_some() => yaml_string(&value_to_string(value)),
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
            "y" | "n"
                | "---"
                | "..."
                | "null"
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
            return serde_json::to_string(s).unwrap_or_default();
        }
        if s.contains('"') || s.contains("{{") {
            return format!("'{}'", s.replace('\'', "''"));
        }
        return serde_json::to_string(s)
            .unwrap_or_else(|_| serde_json::to_string(s).unwrap_or_default());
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
    if let Some(oct) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        return !oct.is_empty() && oct.chars().all(|c| ('0'..='7').contains(&c));
    }
    if let Some(bin) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        return !bin.is_empty() && bin.chars().all(|c| c == '0' || c == '1');
    }
    // Legacy octal 0755 (yaml.v2 reads as 493).
    if body.len() > 1 && body.starts_with('0') && body.chars().all(|c| c.is_ascii_digit()) {
        return true;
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
        || s.lines()
            .find(|l| !l.is_empty())
            .is_some_and(|l| l.starts_with(' '))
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
fn yaml_emit(value: &Value, indent: usize, pretty: bool, out: &mut String) {
    if sentinel_bytes(value).is_some() {
        out.push_str(&" ".repeat(indent));
        out.push_str(&yaml_scalar(value));
        out.push('\n');
        return;
    }
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, item) in map {
                out.push_str(&" ".repeat(indent));
                out.push_str(&yaml_string(key));
                out.push(':');
                yaml_emit_value(item, indent, pretty, out);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for item in items {
                match item {
                    Value::Object(map) if !map.is_empty() => {
                        // "- key: value", later keys at indent+2.
                        let mut inner = String::new();
                        yaml_emit(item, indent + 2, pretty, &mut inner);
                        out.push_str(&" ".repeat(indent));
                        out.push_str("- ");
                        out.push_str(inner[indent + 2..].trim_start_matches(' '));
                        // trim_start above only removed the
                        // first line's indent (no newline yet).
                    }
                    Value::Array(inner_items) if !inner_items.is_empty() => {
                        let mut inner = String::new();
                        yaml_emit(item, indent + 2, pretty, &mut inner);
                        out.push_str(&" ".repeat(indent));
                        out.push_str("- ");
                        out.push_str(&inner[indent + 2..]);
                    }
                    Value::String(text) if text.contains('\n') => {
                        out.push_str(&" ".repeat(indent));
                        out.push('-');
                        yaml_emit_value(item, indent, pretty, out);
                    }
                    other => {
                        out.push_str(&" ".repeat(indent));
                        out.push_str("- ");
                        out.push_str(&yaml_scalar(other));
                        out.push('\n');
                    }
                }
            }
        }
        Value::String(s) if s.contains('\n') => {
            out.push_str(&" ".repeat(indent));
            match block_scalar(s, indent + 2) {
                Some(block) => out.push_str(&block),
                None => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
            }
            out.push('\n');
        }
        other => {
            out.push_str(&" ".repeat(indent));
            out.push_str(&yaml_scalar(other));
            out.push('\n');
        }
    }
}
/// Value after `key:` at column `indent` (or after `-`).
fn yaml_emit_value(item: &Value, indent: usize, pretty: bool, out: &mut String) {
    if sentinel_bytes(item).is_some() {
        out.push(' ');
        out.push_str(&yaml_scalar(item));
        out.push('\n');
        return;
    }
    match item {
        Value::Object(map) if !map.is_empty() => {
            out.push('\n');
            yaml_emit(item, indent + 2, pretty, out);
        }
        Value::Array(items) if !items.is_empty() => {
            // yaml.v2 sequences are indentless under a key;
            // toYamlPretty indents them (#151).
            out.push('\n');
            yaml_emit(item, if pretty { indent + 2 } else { indent }, pretty, out);
        }
        Value::String(s) if s.contains('\n') => match block_scalar(s, indent + 2) {
            Some(block) => {
                out.push(' ');
                out.push_str(&block);
                out.push('\n');
            }
            None => {
                out.push(' ');
                out.push_str(&serde_json::to_string(s).unwrap_or_default());
                out.push('\n');
            }
        },
        other => {
            out.push(' ');
            out.push_str(&yaml_scalar(other));
            out.push('\n');
        }
    }
}
