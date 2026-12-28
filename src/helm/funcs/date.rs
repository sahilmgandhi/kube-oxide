use serde_json::Value;

/// Go path.Clean.
pub(crate) fn clean_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().map(|p| *p != "..").unwrap_or(false) {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".into()
    } else {
        joined
    }
}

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

pub(crate) struct DateParts {
    pub y: i64,
    pub mo: i64,
    pub d: i64,
    pub hh: i64,
    pub mi: i64,
    pub ss: i64,
    pub nanos: u32,
    pub offset_min: i64,
    /// Full UTC offset in seconds (historical zones are not
    /// minute-aligned, e.g. pre-1883 LMT -04:56:02).
    pub offset_sec: i64,
    /// Zone abbreviation (EDT, IST, ...) when known, for the
    /// Go `MST` layout token.
    pub abbrev: String,
}

/// Parse the date strings this engine carries: RFC3339 (from
/// `now`/`toDate`), `YYYY-MM-DD[THH:MM:SS[.frac][offset]]`, and
/// Go's `time.Time` String form. The UTC offset is kept, not
/// dropped: `date "Z07:00"` and `dateInZone ... "UTC"` need it.
pub(crate) fn parse_date_value(date: &str) -> DateParts {
    let mut text = date.trim().to_string();
    let mut offset_sec = 0i64;
    let mut abbrev = String::new();
    // Trailing zone abbreviation: our own dateInZone output
    // ("...-04:00 EDT") and Go's Time.String form
    // ("2026-01-02 15:04:05 -0500 EST").
    if text.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
        && let Some((head, tail)) = text.rsplit_once(' ')
        && head.contains(':')
        && !tail.is_empty()
        && tail.len() <= 8
        && tail
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c.is_ascii_digit() || matches!(c, '+' | '-'))
        && (tail.chars().any(|c| c.is_ascii_alphabetic())
            // Numeric abbreviations ("+03", Istanbul) only when
            // an explicit offset already precedes them, so a
            // trailing offset alone is not mistaken for one.
            || (head.contains('T')
                && (head.contains('+') || head.matches('-').count() > 2)))
    {
        abbrev = tail.to_string();
        text = head.to_string();
    }
    if (text.ends_with('Z') || text.ends_with('z')) && text.contains('T') {
        text.pop();
        if abbrev.is_empty() {
            abbrev = "UTC".into();
        }
    } else if text.len() > 10 {
        // Trailing +hh:mm[:ss] / -hh:mm[:ss] / +hhmm offset.
        let bytes = text.as_bytes();
        for i in (11..bytes.len()).rev() {
            if bytes[i] == b'+' || bytes[i] == b'-' {
                let tail = &text[i + 1..];
                let digits: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
                let shape_ok = (tail.len() == 5 && tail.as_bytes()[2] == b':')
                    || (tail.len() == 8
                        && tail.as_bytes()[2] == b':'
                        && tail.as_bytes()[5] == b':')
                    || tail.len() == 4
                    || tail.len() == 6
                    || tail.len() == 2;
                if shape_ok && matches!(digits.len(), 2 | 4 | 6) {
                    let hh: i64 = digits[..2].parse().unwrap_or(0);
                    let mm: i64 = if digits.len() >= 4 {
                        digits[2..4].parse().unwrap_or(0)
                    } else {
                        0
                    };
                    let ss: i64 = if digits.len() == 6 {
                        digits[4..].parse().unwrap_or(0)
                    } else {
                        0
                    };
                    offset_sec = (hh * 3600 + mm * 60 + ss) * if bytes[i] == b'-' { -1 } else { 1 };
                    text.truncate(i);
                }
                break;
            }
        }
    }
    let (date_part, time_part) = if let Some((a, b)) = text.split_once('T') {
        (a.to_string(), b.to_string())
    } else if let Some((a, b)) = text.split_once(' ') {
        (
            a.to_string(),
            b.split_whitespace().next().unwrap_or("").to_string(),
        )
    } else {
        (text.clone(), String::new())
    };
    let field = |part: &str, i: usize, fallback: i64| -> i64 {
        part.split(['-', '/', ':'])
            .filter(|f| !f.is_empty())
            .nth(i)
            .and_then(|f| f.parse().ok())
            .unwrap_or(fallback)
    };
    let (y, mo, d) = (
        field(&date_part, 0, 2026),
        field(&date_part, 1, 1),
        field(&date_part, 2, 1),
    );
    let (hh, mi) = (field(&time_part, 0, 0), field(&time_part, 1, 0));
    let sec_part = time_part.split(':').nth(2).unwrap_or("0");
    let (ss, nanos) = match sec_part.split_once('.') {
        Some((sec, frac)) => {
            let mut digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
            while digits.len() < 9 {
                digits.push('0');
            }
            (sec.parse().unwrap_or(0), digits[..9].parse().unwrap_or(0))
        }
        None => (sec_part.parse().unwrap_or(0), 0),
    };
    DateParts {
        y,
        mo,
        d,
        hh,
        mi,
        ss,
        nanos,
        offset_min: offset_sec / 60,
        offset_sec,
        abbrev,
    }
}

/// Days since 1970-01-01 for a civil date (Hinnant's algorithm),
/// saturating so an absurd year cannot overflow-panic.
pub(crate) fn days_from_civil(y: i64, mo: i64, d: i64) -> i64 {
    let y = y.clamp(-1_000_000, 1_000_000);
    let mo = mo.clamp(1, 12);
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d.clamp(1, 31) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub(crate) fn date_unix(parts: &DateParts) -> i64 {
    days_from_civil(parts.y, parts.mo, parts.d)
        .saturating_mul(86400)
        .saturating_add(
            parts
                .hh
                .saturating_mul(3600)
                .saturating_add(parts.mi.saturating_mul(60))
                .saturating_add(parts.ss),
        )
        .saturating_sub(parts.offset_sec)
}

pub(crate) fn rfc3339_from_unix(unix: i64, nanos: u32, offset_min: i64) -> String {
    rfc3339_from_unix_sec(unix, nanos, offset_min * 60, "")
}

/// RFC3339 at a fixed UTC offset in seconds, with an optional
/// trailing zone abbreviation ("...-04:00 EDT") that
/// `parse_date_value` reads back for the `MST` layout token.
pub(crate) fn rfc3339_from_unix_sec(
    unix: i64,
    nanos: u32,
    offset_sec: i64,
    abbrev: &str,
) -> String {
    let local = unix.saturating_add(offset_sec);
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let (y, mo, d) = crate::util::civil_from_days(days);
    let frac = if nanos == 0 {
        String::new()
    } else {
        format!(".{:09}", nanos).trim_end_matches('0').to_string()
    };
    let zone = if offset_sec == 0 && abbrev.is_empty() {
        "Z".to_string()
    } else if offset_sec % 60 == 0 {
        format!(
            "{}{:02}:{:02}",
            if offset_sec < 0 { "-" } else { "+" },
            offset_sec.abs() / 3600,
            (offset_sec.abs() % 3600) / 60
        )
    } else {
        format!(
            "{}{:02}:{:02}:{:02}",
            if offset_sec < 0 { "-" } else { "+" },
            offset_sec.abs() / 3600,
            (offset_sec.abs() % 3600) / 60,
            offset_sec.abs() % 60
        )
    };
    let abbrev = if abbrev.is_empty() {
        String::new()
    } else {
        format!(" {abbrev}")
    };
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}{frac}{zone}{abbrev}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Go `time.ParseDuration`: "1h30m", "-2.5s", "300ms", "0".
pub(crate) fn parse_go_duration_ns(text: &str) -> Option<i128> {
    let text = text.trim();
    if text == "0" {
        return Some(0);
    }
    let (sign, mut rest) = match text.strip_prefix('-') {
        Some(r) => (-1i128, r),
        None => (1i128, text.trim_prefix('+')),
    };
    if rest.is_empty() {
        return None;
    }
    let mut total: i128 = 0;
    while !rest.is_empty() {
        let num_len = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if num_len == 0 {
            return None;
        }
        let value: f64 = rest[..num_len].parse().ok()?;
        rest = &rest[num_len..];
        let (unit_ns, unit_len): (i128, usize) = if let Some(r) = rest.strip_prefix("ns") {
            let _ = r;
            (1, 2)
        } else if rest.starts_with("us") || rest.starts_with("µs") || rest.starts_with("μs") {
            (1_000, 2)
        } else if rest.starts_with("ms") {
            (1_000_000, 2)
        } else if rest.starts_with('s') {
            (1_000_000_000, 1)
        } else if rest.starts_with('m') {
            (60_000_000_000, 1)
        } else if rest.starts_with('h') {
            (3_600_000_000_000, 1)
        } else {
            return None;
        };
        // µ/μ are two bytes; the unit length above counts chars
        // for the ASCII units, so advance by the matched prefix.
        let advance = if rest.starts_with("µs") || rest.starts_with("μs") {
            "µs".len()
        } else {
            unit_len
        };
        total = total.saturating_add((value * unit_ns as f64) as i128);
        rest = &rest[advance..];
    }
    Some(sign * total)
}

/// Go `time.Duration` String form.
pub(crate) fn format_go_duration_ns(ns: i128) -> String {
    if ns == 0 {
        return "0s".into();
    }
    let sign = if ns < 0 { "-" } else { "" };
    let ns = ns.unsigned_abs();
    if ns < 1_000_000_000 {
        let (value, unit) = if ns >= 1_000_000 {
            (ns as f64 / 1e6, "ms")
        } else if ns >= 1_000 {
            (ns as f64 / 1e3, "µs")
        } else {
            (ns as f64, "ns")
        };
        let text = format!("{value:.6}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        return format!("{sign}{text}{unit}");
    }
    let secs = ns / 1_000_000_000;
    let frac_ns = ns % 1_000_000_000;
    let (h, m, sec) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let mut out = sign.to_string();
    if h > 0 {
        out.push_str(&format!("{h}h{m}m"));
    } else if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if sec > 0 || frac_ns > 0 || h > 0 || m > 0 {
        if frac_ns > 0 {
            let frac = format!("{:09}", frac_ns);
            out.push_str(&format!("{sec}.{}s", frac.trim_end_matches('0')));
        } else {
            out.push_str(&format!("{sec}s"));
        }
    }
    out
}

pub(crate) fn format_go_date(layout: &str, date: &str) -> String {
    let parts = parse_date_value(date);
    let (y, mo, d) = (parts.y, parts.mo, parts.d);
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
    let days = days_from_civil(y, mo, d);
    let weekday = DAYS[((days % 7 + 7 + 4) % 7) as usize];
    let month = MONTHS[(mo.clamp(1, 12) - 1) as usize];
    // Longest tokens first: "January" before "Jan", "15"/"01"
    // before the single-digit "1"/"5" forms, "Z07:00" before "-07".
    let mut tokens = go_date_tokens_a(month, weekday, &parts);
    tokens.extend(go_date_tokens_b(month, weekday, &parts));
    let mut out = String::new();
    let mut rest = layout;
    while !rest.is_empty() {
        // Fractional seconds: ".000" keeps trailing zeros,
        // ".999" drops them (and the dot when zero).
        if rest.starts_with(".000") || rest.starts_with(".999") {
            let kind = rest.as_bytes()[1];
            // Count bytes, not chars cast to u8: 'İ' as u8 == b'0'
            // made `.000İ` slice inside the char and panic (#111).
            let count = rest[1..].bytes().take_while(|b| *b == kind).count();
            let digits = format!("{:09}", parts.nanos);
            let frac: String = digits.chars().cycle().take(count).collect();
            if kind == b'0' {
                out.push('.');
                out.push_str(&frac);
            } else {
                let frac = frac.trim_end_matches('0');
                if !frac.is_empty() {
                    out.push('.');
                    out.push_str(frac);
                }
            }
            rest = &rest[1 + count..];
            continue;
        }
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

fn go_date_tokens_a(month: &str, weekday: &str, parts: &DateParts) -> Vec<(&'static str, String)> {
    let sign = if parts.offset_sec < 0 { "-" } else { "+" };
    let (oh, om) = (parts.offset_min.abs() / 60, parts.offset_min.abs() % 60);
    let osec = parts.offset_sec.abs() % 60;
    vec![
        ("January", month.into()),
        ("Monday", weekday.into()),
        (
            "Z07:00:00",
            if parts.offset_sec == 0 {
                "Z".into()
            } else {
                format!("{sign}{oh:02}:{om:02}:{osec:02}")
            },
        ),
        (
            "Z070000",
            if parts.offset_sec == 0 {
                "Z".into()
            } else {
                format!("{sign}{oh:02}{om:02}{osec:02}")
            },
        ),
        ("-07:00:00", format!("{sign}{oh:02}:{om:02}:{osec:02}")),
        ("-070000", format!("{sign}{oh:02}{om:02}{osec:02}")),
        (
            "Z07:00",
            if parts.offset_sec == 0 {
                "Z".into()
            } else {
                format!("{sign}{oh:02}:{om:02}")
            },
        ),
        (
            "Z0700",
            if parts.offset_sec == 0 {
                "Z".into()
            } else {
                format!("{sign}{oh:02}{om:02}")
            },
        ),
        (
            "Z07",
            if parts.offset_sec == 0 {
                "Z".into()
            } else {
                format!("{sign}{oh:02}")
            },
        ),
        ("-07:00", format!("{sign}{oh:02}:{om:02}")),
    ]
}

fn go_date_tokens_b(month: &str, weekday: &str, parts: &DateParts) -> Vec<(&'static str, String)> {
    let (y, mo, d) = (parts.y, parts.mo, parts.d);
    let (hh, mi, ss) = (parts.hh, parts.mi, parts.ss);
    let hour12 = match hh.rem_euclid(12) {
        0 => 12,
        h => h,
    };
    let sign = if parts.offset_sec < 0 { "-" } else { "+" };
    let (oh, om) = (parts.offset_min.abs() / 60, parts.offset_min.abs() % 60);
    let yearday = days_from_civil(y, mo, d) - days_from_civil(y, 1, 1) + 1;
    vec![
        ("-0700", format!("{sign}{oh:02}{om:02}")),
        ("-07", format!("{sign}{oh:02}")),
        ("2006", format!("{y:04}")),
        ("Jan", month[..3].into()),
        ("Mon", weekday[..3].into()),
        (
            "MST",
            if !parts.abbrev.is_empty() {
                parts.abbrev.clone()
            } else if parts.offset_sec == 0 {
                "UTC".into()
            } else {
                format!("{sign}{oh:02}{om:02}")
            },
        ),
        ("__2", format!("{d:3}")),
        ("_2", format!("{d:2}")),
        ("002", format!("{yearday:03}")),
        ("06", format!("{:02}", y.rem_euclid(100))),
        ("01", format!("{mo:02}")),
        ("02", format!("{d:02}")),
        ("15", format!("{hh:02}")),
        ("03", format!("{hour12:02}")),
        ("04", format!("{mi:02}")),
        ("05", format!("{ss:02}")),
        (
            "PM",
            if hh.rem_euclid(24) < 12 {
                "AM".into()
            } else {
                "PM".into()
            },
        ),
        (
            "pm",
            if hh.rem_euclid(24) < 12 {
                "am".into()
            } else {
                "pm".into()
            },
        ),
        ("1", mo.to_string()),
        ("2", d.to_string()),
        ("3", hour12.to_string()),
        ("4", mi.to_string()),
        ("5", ss.to_string()),
    ]
}

/// Helm duration-helper input (#151): a Go duration string, a
/// numeric string, or a number, the latter two in seconds.
pub(crate) fn duration_value_ns(value: &Value) -> Option<i128> {
    match value {
        Value::Number(n) => n.as_f64().map(|secs| (secs * 1e9) as i128),
        Value::String(text) => {
            let text = text.trim();
            parse_go_duration_ns(text)
                .or_else(|| text.parse::<f64>().ok().map(|secs| (secs * 1e9) as i128))
        }
        _ => None,
    }
}
