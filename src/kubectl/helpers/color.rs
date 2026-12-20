/// Process-wide --color decision, set once at dispatch. Replaces the
/// old KUBECTL_OXIDE_COLOR env var: set_var inside the multi-threaded
/// Tokio runtime is UB (#66).
pub(crate) static COLOR_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_color_enabled(enabled: bool) {
    COLOR_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Plugin/chart/repo name shape shared by helm and krew
/// dispatch: 1-64 chars of `[A-Za-z0-9_-]`.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub(crate) const ANSI_RESET: &str = "\x1b[0m";
pub(crate) const ANSI_KEY: &str = "\x1b[1;36m";
pub(crate) const ANSI_STRING: &str = "\x1b[32m";
pub(crate) const ANSI_NUMBER: &str = "\x1b[33m";
pub(crate) const ANSI_LITERAL: &str = "\x1b[35m";

/// `--color=always` YAML: keys highlighted, text otherwise
/// byte-identical (stripping ANSI yields the input). Disabled
/// returns the input unchanged, so never/auto-piped stays plain.
pub(crate) fn colorize_yaml(text: &str, enabled: bool) -> String {
    if !enabled {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        if body.trim() == "---" {
            out.push_str(&format!("\x1b[2m{body}{ANSI_RESET}{newline}"));
            continue;
        }
        let indent_len = body.len() - body.trim_start().len();
        let (indent, rest) = body.split_at(indent_len);
        let (marker, rest) = match rest.strip_prefix("- ") {
            Some(rest) => ("- ", rest),
            None => ("", rest),
        };
        match rest.split_once(':') {
            Some((key, value))
                if !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_.-/".contains(c))
                    && (value.is_empty() || value.starts_with(' ')) =>
            {
                out.push_str(&format!(
                    "{indent}{marker}{ANSI_KEY}{key}{ANSI_RESET}:{value}{newline}"
                ));
            }
            _ => out.push_str(line),
        }
    }
    out
}

/// `--color=always` JSON: keys, strings, numbers and literals
/// highlighted with a string-aware scanner.
pub(crate) fn colorize_json(text: &str, enabled: bool) -> String {
    if !enabled {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 64);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let start = i;
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => i += 2,
                    '"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            let token: String = chars[start..i.min(chars.len())].iter().collect();
            // A string followed by `:` is a key.
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let color = if j < chars.len() && chars[j] == ':' {
                ANSI_KEY
            } else {
                ANSI_STRING
            };
            out.push_str(&format!("{color}{token}{ANSI_RESET}"));
        } else if c == '-' || c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || ".eE+-".contains(chars[i])) {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            out.push_str(&format!("{ANSI_NUMBER}{token}{ANSI_RESET}"));
        } else if c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            if matches!(token.as_str(), "true" | "false" | "null") {
                out.push_str(&format!("{ANSI_LITERAL}{token}{ANSI_RESET}"));
            } else {
                out.push_str(&token);
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// `--color=always` describe: the leading `Key:` of each line
/// highlighted; other lines unchanged.
pub(crate) fn colorize_describe_line(line: &str, enabled: bool) -> String {
    if !enabled {
        return line.to_string();
    }
    let indent_len = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(indent_len);
    if let Some((key, value)) = rest.split_once(':')
        && !key.is_empty()
        && key.len() <= 40
        && key
            .chars()
            .all(|c| c.is_ascii_alphabetic() || " /()-".contains(c))
        && key.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && (value.is_empty() || value.starts_with(' '))
    {
        return format!("{indent}{ANSI_KEY}{key}{ANSI_RESET}:{value}");
    }
    line.to_string()
}

pub(crate) fn color_enabled() -> bool {
    // no-color.org: empty NO_COLOR does not disable; explicit
    // --color=always (COLOR_ENABLED) wins over NO_COLOR (#75)
    COLOR_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}
