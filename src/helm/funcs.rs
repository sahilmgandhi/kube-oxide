// SPDX-License-Identifier: Apache-2.0
//! Sprig helper functions (split from helm.rs, #87).

use super::*;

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
        .saturating_add(parts.hh * 3600 + parts.mi * 60 + parts.ss)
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
        None => (1i128, text.strip_prefix('+').unwrap_or(text)),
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
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if sec > 0 || frac_ns > 0 || out.is_empty() || out == "-" {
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
    let (hh, mi, ss) = (parts.hh, parts.mi, parts.ss);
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
    let hour12 = match hh.rem_euclid(12) {
        0 => 12,
        h => h,
    };
    let offset = parts.offset_min;
    let sign = if parts.offset_sec < 0 { "-" } else { "+" };
    let (oh, om) = (offset.abs() / 60, offset.abs() % 60);
    let osec = parts.offset_sec.abs() % 60;
    let yearday = days - days_from_civil(y, 1, 1) + 1;
    // Longest tokens first: "January" before "Jan", "15"/"01"
    // before the single-digit "1"/"5" forms, "Z07:00" before "-07".
    let tokens: Vec<(&str, String)> = vec![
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
    ];
    let mut out = String::new();
    let mut rest = layout;
    while !rest.is_empty() {
        // Fractional seconds: ".000" keeps trailing zeros,
        // ".999" drops them (and the dot when zero).
        if rest.starts_with(".000") || rest.starts_with(".999") {
            let kind = rest.as_bytes()[1];
            let count = rest[1..].chars().take_while(|c| *c as u8 == kind).count();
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

/// One TZif local-time type: UTC offset, DST flag, abbreviation.
#[derive(Clone)]
struct TzType {
    offset_sec: i64,
    is_dst: bool,
    abbrev: String,
}

/// Parsed TZif (zoneinfo) file: transition table plus the POSIX
/// TZ footer string that governs times after the last transition
/// (files typically stop explicit transitions around 2037).
struct TzFile {
    transitions: Vec<(i64, usize)>,
    types: Vec<TzType>,
    footer: Option<String>,
}

/// One parsed TZif block: transitions, types, bytes consumed.
type TzBlock = (Vec<(i64, usize)>, Vec<TzType>, usize);

fn tz_be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Parse a TZif v1-v4 file. Bounds-checked throughout: zoneinfo
/// is system data, but a corrupt/planted file must not panic.
fn parse_tzif(data: &[u8]) -> Option<TzFile> {
    fn header(data: &[u8], at: usize) -> Option<(u8, [usize; 6])> {
        if data.get(at..at + 4)? != b"TZif" {
            return None;
        }
        let version = *data.get(at + 4)?;
        let mut counts = [0usize; 6];
        for (i, count) in counts.iter_mut().enumerate() {
            *count = tz_be_u32(data, at + 20 + i * 4)? as usize;
        }
        // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt
        if counts[3] > 100_000 || counts[4] == 0 || counts[4] > 256 || counts[5] > 10_000 {
            return None;
        }
        Some((version, counts))
    }
    fn block_len(counts: &[usize; 6], wide: bool) -> usize {
        let (isut, isstd, leap, time, types, chars) = (
            counts[0], counts[1], counts[2], counts[3], counts[4], counts[5],
        );
        time * if wide { 9 } else { 5 }
            + types * 6
            + chars
            + leap * if wide { 12 } else { 8 }
            + isstd
            + isut
    }
    fn parse_block(data: &[u8], mut at: usize, counts: &[usize; 6], wide: bool) -> Option<TzBlock> {
        let (leap, time, types, chars) = (counts[2], counts[3], counts[4], counts[5]);
        let mut transitions = Vec::with_capacity(time);
        let mut times = Vec::with_capacity(time);
        for _ in 0..time {
            let t = if wide {
                i64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?)
            } else {
                tz_be_u32(data, at)? as i32 as i64
            };
            at += if wide { 8 } else { 4 };
            times.push(t);
        }
        for t in times {
            let idx = *data.get(at)? as usize;
            at += 1;
            if idx >= types {
                return None;
            }
            transitions.push((t, idx));
        }
        let mut raw_types = Vec::with_capacity(types);
        for _ in 0..types {
            let offset = tz_be_u32(data, at)? as i32 as i64;
            let is_dst = *data.get(at + 4)? != 0;
            let abbr_at = *data.get(at + 5)? as usize;
            at += 6;
            raw_types.push((offset, is_dst, abbr_at));
        }
        let abbrevs = data.get(at..at + chars)?;
        at += chars;
        let types = raw_types
            .into_iter()
            .map(|(offset_sec, is_dst, abbr_at)| {
                let start = abbr_at.min(abbrevs.len());
                let end = abbrevs[start..]
                    .iter()
                    .position(|b| *b == 0)
                    .map(|n| start + n)
                    .unwrap_or(abbrevs.len());
                TzType {
                    offset_sec,
                    is_dst,
                    abbrev: String::from_utf8_lossy(&abbrevs[start..end]).to_string(),
                }
            })
            .collect();
        at += leap * if wide { 12 } else { 8 } + counts[1] + counts[0];
        Some((transitions, types, at))
    }
    let (version, counts) = header(data, 0)?;
    if version == 0 {
        let (transitions, types, _) = parse_block(data, 44, &counts, false)?;
        return Some(TzFile {
            transitions,
            types,
            footer: None,
        });
    }
    // v2+: a v1 block, then a second header and a 64-bit block,
    // then "\n<POSIX TZ>\n".
    let second = 44 + block_len(&counts, false);
    let (_, counts2) = header(data, second)?;
    let (transitions, types, end) = parse_block(data, second + 44, &counts2, true)?;
    let footer = data.get(end..).and_then(|rest| {
        let text = std::str::from_utf8(rest).ok()?;
        let inner = text.strip_prefix('\n')?.split('\n').next()?;
        (!inner.is_empty()).then(|| inner.to_string())
    });
    Some(TzFile {
        transitions,
        types,
        footer,
    })
}

/// POSIX TZ offset field: `[+-]hh[:mm[:ss]]`, the value added to
/// local time to get UTC, so the UTC offset is its negation.
fn posix_offset(text: &str) -> Option<(i64, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let sign = match bytes.first() {
        Some(b'-') => {
            i = 1;
            -1i64
        }
        Some(b'+') => {
            i = 1;
            1
        }
        _ => 1,
    };
    let mut fields = [0i64; 3];
    for (n, field) in fields.iter_mut().enumerate() {
        if n > 0 {
            if bytes.get(i) != Some(&b':') {
                break;
            }
            i += 1;
        }
        let start = i;
        while bytes.get(i).is_some_and(|b| b.is_ascii_digit()) && i - start < 3 {
            i += 1;
        }
        if i == start {
            return None;
        }
        *field = text[start..i].parse().ok()?;
    }
    if fields[0] > 167 || fields[1] > 59 || fields[2] > 59 {
        return None;
    }
    Some((-sign * (fields[0] * 3600 + fields[1] * 60 + fields[2]), i))
}

/// POSIX TZ zone name: alphabetic run or `<...>`.
fn posix_name(text: &str) -> Option<(String, usize)> {
    if let Some(rest) = text.strip_prefix('<') {
        let end = rest.find('>')?;
        if end == 0 {
            return None;
        }
        return Some((rest[..end].to_string(), end + 2));
    }
    let n = text.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    (n >= 3).then(|| (text[..n].to_string(), n))
}

/// Day-of-year for a POSIX DST rule in `year`: `Mm.w.d`
/// (d: 0=Sunday), `Jn` (1-365, Feb 29 never counted), or `n`
/// (0-365, Feb 29 counted). Returns days since the epoch.
fn posix_rule_day(rule: &str, year: i64) -> Option<i64> {
    if let Some(rest) = rule.strip_prefix('M') {
        let mut parts = rest.split('.');
        let month: i64 = parts.next()?.parse().ok()?;
        let week: i64 = parts.next()?.parse().ok()?;
        let weekday: i64 = parts.next()?.parse().ok()?;
        if !(1..=12).contains(&month) || !(1..=5).contains(&week) || !(0..=6).contains(&weekday) {
            return None;
        }
        let first = days_from_civil(year, month, 1);
        // Weekday of epoch day 0 (Thursday) is 4 with Sunday=0.
        let first_wd = (first + 4).rem_euclid(7);
        let mut day = first + (weekday - first_wd).rem_euclid(7) + (week - 1) * 7;
        // Week 5 means the last such weekday of the month.
        let next_month = if month == 12 {
            days_from_civil(year + 1, 1, 1)
        } else {
            days_from_civil(year, month + 1, 1)
        };
        if day >= next_month {
            day -= 7;
        }
        Some(day)
    } else if let Some(rest) = rule.strip_prefix('J') {
        let n: i64 = rest.parse().ok()?;
        if !(1..=365).contains(&n) {
            return None;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        Some(days_from_civil(year, 1, 1) + n - 1 + i64::from(leap && n >= 60))
    } else {
        let n: i64 = rule.parse().ok()?;
        if !(0..=365).contains(&n) {
            return None;
        }
        Some(days_from_civil(year, 1, 1) + n)
    }
}

/// Evaluate a POSIX TZ string (TZif footer or $TZ) at `unix`:
/// `EST5EDT,M3.2.0,M11.1.0`, `IST-5:30`, `GMT0BST,M3.5.0/1,M10.5.0`.
fn posix_tz_info(spec: &str, unix: i64) -> Option<TzType> {
    let (std_name, n) = posix_name(spec)?;
    let rest = &spec[n..];
    let (std_offset, n) = posix_offset(rest)?;
    let rest = &rest[n..];
    let std_type = TzType {
        offset_sec: std_offset,
        is_dst: false,
        abbrev: std_name,
    };
    if rest.is_empty() {
        return Some(std_type);
    }
    let (dst_name, n) = posix_name(rest)?;
    let rest = &rest[n..];
    let (dst_offset, rest) = if rest.starts_with(',') {
        (std_offset + 3600, rest)
    } else {
        let (offset, n) = posix_offset(rest)?;
        (offset, &rest[n..])
    };
    let dst_type = TzType {
        offset_sec: dst_offset,
        is_dst: true,
        abbrev: dst_name,
    };
    let Some(rules) = rest.strip_prefix(',') else {
        // DST name with no rules: POSIX leaves the dates
        // implementation-defined; stay on standard time.
        return Some(std_type);
    };
    let (start_rule, end_rule) = rules.split_once(',')?;
    fn parse_rule(rule: &str) -> Option<(&str, i64)> {
        match rule.split_once('/') {
            Some((day, time)) => {
                // Transition wall time may be negative or >24h;
                // posix_offset negates, so negate back.
                let (negated, used) = posix_offset(time)?;
                (used == time.len()).then_some((day, -negated))
            }
            None => Some((rule, 2 * 3600)),
        }
    }
    let (start_day, start_time) = parse_rule(start_rule)?;
    let (end_day, end_time) = parse_rule(end_rule)?;
    let (year, _, _) =
        crate::util::civil_from_days(unix.saturating_add(std_offset).div_euclid(86400));
    // Transitions for the surrounding years, tagged with the
    // type that takes effect; the latest one at or before `unix`
    // wins (handles southern-hemisphere start > end too).
    let mut events: Vec<(i64, bool)> = Vec::new();
    for y in (year - 1)..=(year + 1) {
        let start = posix_rule_day(start_day, y)? * 86400 + start_time - std_offset;
        let end = posix_rule_day(end_day, y)? * 86400 + end_time - dst_offset;
        events.push((start, true));
        events.push((end, false));
    }
    events.sort();
    match events.iter().rev().find(|(at, _)| *at <= unix) {
        Some((_, true)) => Some(dst_type),
        _ => Some(std_type),
    }
}

impl TzFile {
    fn info_at(&self, unix: i64) -> TzType {
        if self.transitions.is_empty() {
            if let Some(footer) = &self.footer
                && let Some(info) = posix_tz_info(footer, unix)
            {
                return info;
            }
            return self.types[0].clone();
        }
        if unix < self.transitions[0].0 {
            // Before the first transition Go uses the first
            // standard-time type (the LMT entry in practice).
            return self
                .types
                .iter()
                .find(|t| !t.is_dst)
                .unwrap_or(&self.types[0])
                .clone();
        }
        if unix > self.transitions.last().unwrap().0
            && let Some(footer) = &self.footer
            && let Some(info) = posix_tz_info(footer, unix)
        {
            return info;
        }
        let idx = self.transitions.partition_point(|(at, _)| *at <= unix);
        self.types[self.transitions[idx - 1].1].clone()
    }
}

/// Zoneinfo search path, mirroring Go's `time.LoadLocation`
/// sources plus the macOS location.
fn zoneinfo_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("ZONEINFO") {
        dirs.push(std::path::PathBuf::from(dir));
    }
    for dir in [
        "/usr/share/zoneinfo",
        "/var/db/timezone/zoneinfo",
        "/usr/share/lib/zoneinfo",
        "/usr/lib/locale/TZ",
        "/etc/zoneinfo",
    ] {
        dirs.push(std::path::PathBuf::from(dir));
    }
    dirs
}

fn read_tzif_file(path: &std::path::Path) -> Option<TzFile> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    if file
        .metadata()
        .map(|m| m.len() > 4 * 1024 * 1024)
        .unwrap_or(true)
    {
        return None;
    }
    let mut data = Vec::new();
    file.take(4 * 1024 * 1024 + 1).read_to_end(&mut data).ok()?;
    parse_tzif(&data)
}

/// Load a named IANA zone from the system zoneinfo database,
/// cached per thread (a chart may call dateInZone in a range).
/// The name is validated before it touches the filesystem: no
/// absolute paths, no `..` segments, no surprises.
fn load_zone(name: &str) -> Option<std::rc::Rc<TzFile>> {
    if name.is_empty()
        || name.len() > 128
        || name.starts_with('/')
        || name
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+' | '.'))
    {
        return None;
    }
    thread_local! {
        static ZONE_CACHE: std::cell::RefCell<
            std::collections::HashMap<String, Option<std::rc::Rc<TzFile>>>,
        > = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    ZONE_CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(name) {
            return hit.clone();
        }
        let loaded = zoneinfo_dirs()
            .iter()
            .find_map(|dir| read_tzif_file(&dir.join(name)))
            .map(std::rc::Rc::new);
        let mut cache = cache.borrow_mut();
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(name.to_string(), loaded.clone());
        loaded
    })
}

/// `Local` zone info: $TZ (named or POSIX), else /etc/localtime,
/// else UTC.
fn local_tz_info(unix: i64) -> TzType {
    let utc = TzType {
        offset_sec: 0,
        is_dst: false,
        abbrev: "UTC".into(),
    };
    if let Ok(tz) = std::env::var("TZ") {
        let tz = tz.trim().strip_prefix(':').unwrap_or(tz.trim());
        if !tz.is_empty() {
            if let Some(zone) = load_zone(tz) {
                return zone.info_at(unix);
            }
            if let Some(info) = posix_tz_info(tz, unix) {
                return info;
            }
            // Go falls back to UTC for an unloadable $TZ.
            return utc;
        }
    }
    match read_tzif_file(std::path::Path::new("/etc/localtime")) {
        Some(zone) => zone.info_at(unix),
        None => utc,
    }
}

/// Convert a date string to a zone for dateInZone/htmlDateInZone.
/// Named IANA zones convert through the system zoneinfo database
/// (DST included); an unknown/unloadable zone falls back to UTC,
/// matching sprig's `dateInZone`.
pub(crate) fn convert_date_zone(date: &str, zone: &str) -> String {
    let parts = parse_date_value(date);
    let unix = date_unix(&parts);
    let info = match zone.trim() {
        "UTC" | "" => TzType {
            offset_sec: 0,
            is_dst: false,
            abbrev: "UTC".into(),
        },
        "Local" => local_tz_info(unix),
        name => match load_zone(name) {
            Some(zone) => zone.info_at(unix),
            None if name == "GMT" => TzType {
                offset_sec: 0,
                is_dst: false,
                abbrev: "GMT".into(),
            },
            None => TzType {
                offset_sec: 0,
                is_dst: false,
                abbrev: "UTC".into(),
            },
        },
    };
    rfc3339_from_unix_sec(unix, parts.nanos, info.offset_sec, &info.abbrev)
}

/// Sprig date arguments may be a time string or integer Unix
/// seconds; normalize the latter to the RFC3339 form the engine
/// carries.
pub(crate) fn date_arg_string(value: &Value) -> String {
    match value {
        Value::Number(n) if !n.is_f64() => rfc3339_from_unix(n.as_i64().unwrap_or(0), 0, 0),
        other => value_to_string(other),
    }
}

/// Parse `value` with a Go reference-time layout (sprig `toDate`),
/// returning an RFC3339 string the rest of the engine carries.
pub(crate) fn parse_layout_date(layout: &str, value: &str) -> Option<String> {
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
    let (mut y, mut mo, mut d) = (0i64, 1i64, 1i64);
    let (mut hh, mut mi, mut ss, mut nanos, mut offset) = (0i64, 0i64, 0i64, 0u32, 0i64);
    let mut pm: Option<bool> = None;
    let mut yearday: Option<i64> = None;
    let mut rest = value.trim();
    let mut layout = layout;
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
    while !layout.is_empty() {
        if layout.starts_with(".000") || layout.starts_with(".999") {
            let kind = layout.as_bytes()[1];
            let count = layout[1..].chars().take_while(|c| *c as u8 == kind).count();
            if let Some(frac) = rest.strip_prefix('.') {
                let n = frac.chars().take_while(|c| c.is_ascii_digit()).count();
                let mut digits: String = frac.chars().take(n.min(9)).collect();
                while digits.len() < 9 {
                    digits.push('0');
                }
                nanos = digits.parse().unwrap_or(0);
                rest = &frac[n..];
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
                rest = rest.trim_start_matches(' ');
            } else {
                let stripped = rest.strip_prefix(c)?;
                rest = stripped;
            }
            layout = &layout[c.len_utf8()..];
            continue;
        };
        layout = &layout[token.len()..];
        match token {
            "2006" => y = take_digits(&mut rest, 4)?,
            "06" => {
                let yy = take_digits(&mut rest, 2)?;
                y = if yy >= 69 { 1900 + yy } else { 2000 + yy };
            }
            "January" | "Jan" => {
                let lower = rest.to_lowercase();
                let (i, name) = MONTHS.iter().enumerate().find(|(_, name)| {
                    lower.starts_with(&name.to_lowercase())
                        || lower.starts_with(&name[..3].to_lowercase())
                })?;
                mo = i as i64 + 1;
                let len = if lower.starts_with(&name.to_lowercase()) {
                    name.len()
                } else {
                    3
                };
                rest = &rest[len..];
            }
            "Monday" | "Mon" => {
                let n = rest.chars().take_while(|c| c.is_alphabetic()).count();
                rest = &rest[n..];
            }
            "01" | "1" => mo = take_digits(&mut rest, 2)?,
            "02" | "2" => d = take_digits(&mut rest, 2)?,
            "_2" | "__2" => {
                rest = rest.trim_start_matches(' ');
                d = take_digits(&mut rest, 2)?;
            }
            "002" => yearday = Some(take_digits(&mut rest, 3)?),
            "15" => hh = take_digits(&mut rest, 2)?,
            "03" | "3" => hh = take_digits(&mut rest, 2)?,
            "04" | "4" => mi = take_digits(&mut rest, 2)?,
            "05" | "5" => ss = take_digits(&mut rest, 2)?,
            "PM" | "pm" => {
                let word: String = rest.chars().take(2).collect::<String>().to_lowercase();
                pm = Some(word == "pm");
                rest = &rest[word.len().min(rest.len())..];
            }
            "MST" => {
                let n = rest
                    .chars()
                    .take_while(|c| c.is_alphabetic() || *c == '+' || *c == '-')
                    .count();
                rest = &rest[n..];
                offset = 0;
            }
            _ => {
                // Zone offset tokens.
                if token.starts_with('Z') && (rest.starts_with('Z') || rest.starts_with('z')) {
                    rest = &rest[1..];
                    offset = 0;
                } else {
                    let sign = match rest.chars().next() {
                        Some('-') => -1i64,
                        Some('+') => 1,
                        _ => return None,
                    };
                    rest = &rest[1..];
                    let oh = take_digits(&mut rest, 2)?;
                    let om = if token.contains(':') {
                        rest = rest.strip_prefix(':').unwrap_or(rest);
                        take_digits(&mut rest, 2)?
                    } else if token.len() > 3 {
                        take_digits(&mut rest, 2)?
                    } else {
                        0
                    };
                    offset = sign * (oh * 60 + om);
                }
            }
        }
    }
    if let Some(yd) = yearday {
        let (yy, mm, dd) = crate::util::civil_from_days(days_from_civil(y, 1, 1) + yd - 1);
        y = yy;
        mo = mm as i64;
        d = dd as i64;
    }
    if let Some(is_pm) = pm {
        if is_pm && hh < 12 {
            hh += 12;
        } else if !is_pm && hh == 12 {
            hh = 0;
        }
    }
    let parts = DateParts {
        y,
        mo,
        d,
        hh,
        mi,
        ss,
        nanos,
        offset_min: offset,
        offset_sec: offset * 60,
        abbrev: String::new(),
    };
    Some(rfc3339_from_unix(date_unix(&parts), nanos, offset))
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
pub fn value_to_string(value: &Value) -> String {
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
    match value {
        Value::Null => "<nil>",
        Value::Bool(_) => "bool",
        Value::String(_) => "string",
        Value::Array(_) => "[]interface {}",
        Value::Object(_) => "map[string]interface {}",
        Value::Number(n) if n.is_f64() => "float64",
        Value::Number(_) => "int64",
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

fn go_g_assemble(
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
            out.trim_end().to_string()
        }
        other => scalar(other),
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
    // Highest argument index consumed (for %!(EXTRA ...) ).
    let mut max_used: Option<usize> = None;
    let mut reordered = false;
    while i < chars.len() {
        // Per-verb width is capped, but a format string with many
        // wide verbs (values-supplied) still amplifies without a
        // total cap.
        if out.len() > MAX_TEMPLATE_STRING {
            break;
        }
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            out.push_str("%!(NOVERB)");
            break;
        }
        // Explicit argument index: %[2]s (1-based in Go).
        let mut explicit = None;
        if chars[i] == '[' {
            let mut j = i + 1;
            let mut n = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                n.push(chars[j]);
                j += 1;
            }
            if j < chars.len() && chars[j] == ']' && !n.is_empty() {
                explicit = n.parse::<usize>().ok();
                reordered = true;
                i = j + 1;
            }
        }
        let mut flags = String::new();
        while i < chars.len() && "-+ #0".contains(chars[i]) {
            flags.push(chars[i]);
            i += 1;
        }
        // Width: digits or '*' (consumes an int argument; a
        // negative star width means left-justify).
        let mut width: usize;
        if i < chars.len() && chars[i] == '*' {
            i += 1;
            let w = args.get(idx).map(to_i64_cast).unwrap_or(0);
            max_used = Some(max_used.map_or(idx, |m: usize| m.max(idx)));
            idx = idx.saturating_add(1);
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
            while i < chars.len() && chars[i].is_ascii_digit() {
                digits.push(chars[i]);
                i += 1;
            }
            width = digits.parse().unwrap_or(0);
        }
        width = width.min(PRINTF_MAX);
        let mut precision = None;
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            if i < chars.len() && chars[i] == '*' {
                i += 1;
                let prec = args.get(idx).map(to_i64_cast).unwrap_or(0);
                max_used = Some(max_used.map_or(idx, |m: usize| m.max(idx)));
                idx = idx.saturating_add(1);
                // Negative star precision is treated as omitted.
                precision = if prec < 0 {
                    None
                } else {
                    Some((prec as usize).min(10_000))
                };
            } else {
                let mut digits = String::new();
                while i < chars.len() && chars[i].is_ascii_digit() {
                    digits.push(chars[i]);
                    i += 1;
                }
                // Cap precision: huge float precision panics in
                // core fmt well below PRINTF_MAX.
                precision = Some(digits.parse::<usize>().unwrap_or(0).min(10_000));
            }
        }
        if i >= chars.len() {
            out.push_str("%!(NOVERB)");
            break;
        }
        let verb = chars[i];
        i += 1;
        if verb == '%' {
            // %% takes no argument, but width/flags still apply.
            out.push_str(&pad_formatted("%".into(), &flags, width, verb, precision));
            continue;
        }
        let arg_index = match explicit {
            Some(n) => {
                if n == 0 || n > args.len() {
                    out.push_str(&format!("%!{verb}(BADINDEX)"));
                    idx = n;
                    continue;
                }
                idx = n; // next implicit arg follows the indexed one
                n - 1
            }
            None => {
                let current = idx;
                idx = idx.saturating_add(1);
                current
            }
        };
        max_used = Some(max_used.map_or(arg_index, |m: usize| m.max(arg_index)));
        let Some(arg) = args.get(arg_index) else {
            out.push_str(&format!("%!{verb}(MISSING)"));
            continue;
        };
        let rendered = format_verb(verb, arg, &flags, precision);
        out.push_str(&pad_formatted(rendered, &flags, width, verb, precision));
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
    out
}

fn sign_prefix(negative: bool, flags: &str) -> &'static str {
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
fn bad_verb(verb: char, arg: &Value) -> String {
    match arg {
        Value::Null => format!("%!{verb}(<nil>)"),
        other => format!(
            "%!{verb}({}={})",
            go_type_name(other),
            go_value_string(other)
        ),
    }
}

fn format_verb(verb: char, arg: &Value, flags: &str, precision: Option<usize>) -> String {
    match verb {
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
                return bad_verb(verb, arg);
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
                return hex.trim_end().to_string();
            }
            let Some(n) = arg
                .as_i64()
                .or_else(|| arg.as_u64().and_then(|n| i64::try_from(n).ok()))
            else {
                return bad_verb(verb, arg);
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
        'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
            let Some(value) = (match arg {
                Value::Number(n) if n.is_f64() => n.as_f64(),
                _ => None,
            }) else {
                return bad_verb(verb, arg);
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
        'U' => {
            let Some(n) = arg.as_i64() else {
                return bad_verb(verb, arg);
            };
            if flags.contains('#') {
                let c = char::from_u32(n as u32).unwrap_or('\u{fffd}');
                format!("U+{n:04X} '{}'", escape_go_char(c, '\''))
            } else {
                format!("U+{n:04X}")
            }
        }
        _ => bad_verb(verb, arg),
    }
}

fn escape_go_char(c: char, quote: char) -> String {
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
fn go_sharp_v(arg: &Value) -> String {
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

fn pad_formatted(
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

/// Random bytes for rand*/uuidv4. Charts use these for generated
/// passwords, so failing to read the OS RNG must error rather
/// than silently return predictable zero bytes.
pub(crate) fn random_bytes(n: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
    Ok(bytes)
}

pub fn b64_encode(data: &[u8]) -> String {
    crate::util::base64_encode(data)
}

pub fn b64_decode(text: &str) -> Vec<u8> {
    crate::util::base64_decode_lenient(text)
}

/// Sprig `b64dec`: Go StdEncoding.DecodeString, "" on error.
/// Unlike the lenient internal decoder (release payloads, PEM
/// bodies), junk characters, missing padding, and a length that
/// is not a multiple of 4 are errors, not silently skipped.
pub(crate) fn strict_b64_decode(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
    if !cleaned.len().is_multiple_of(4) {
        return None;
    }
    let padding = cleaned.bytes().rev().take_while(|b| *b == b'=').count();
    if padding > 2
        || !cleaned[..cleaned.len() - padding]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return None;
    }
    crate::util::base64_decode(&cleaned)
}

/// Sprig `strslice` / cast.ToStringSlice: a list becomes its
/// stringified items, a scalar becomes a one-item list, nil
/// becomes empty. `join "-" "solo"` is "solo", not "".
/// Go encoding/json kind name for unmarshal error messages.
pub(crate) fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::String(_) => "string",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::Null => "null",
    }
}

pub(crate) fn str_slice(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().map(value_to_string).collect(),
        Value::Null => Vec::new(),
        other => vec![value_to_string(other)],
    }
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
        // Many wide verbs in one format string are total-capped.
        assert!(
            printf(&"%100000s".repeat(300), &[json!("a")]).len()
                <= MAX_TEMPLATE_STRING + PRINTF_MAX
        );
        // Glob matching is not exponential in ** segments.
        assert!(!glob_match_path(
            "**/**/**/**/**/**/**/**/nomatch",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.txt"
        ));
        assert!(glob_match_path("**/*.yaml", "templates/cm.yaml"));
        assert!(glob_match_path("**/*.yaml", "cm.yaml"));
        assert!(glob_match_path("templates/*.yaml", "templates/cm.yaml"));
        assert!(!glob_match_path(
            "templates/*.yaml",
            "templates/sub/cm.yaml"
        ));
        assert!(glob_match_path("a/**/b", "a/b"));
        assert!(glob_match_path("a/**/b", "a/x/y/b"));
        assert!(printf("%.99999999f", &[json!(1.5)]).len() <= PRINTF_MAX + 2);
        assert!(printf("%.99999999d", &[json!(1)]).len() <= PRINTF_MAX);
        let _ = printf("%[18446744073709551615]s %s", &[json!("a"), json!("b")]);
        // Absurd years must not overflow-panic in date formatting.
        let _ = format_go_date("2006-01-02 Mon", "9223372036854775807-01-01");
        let _ = format_go_date("2006", "999999999999999999");
    }

    #[test]
    fn named_zone_conversion_with_dst() {
        if load_zone("America/New_York").is_none() {
            return; // no system zoneinfo on this machine
        }
        let fmt = |date: &str, zone: &str| {
            format_go_date(
                "2006-01-02 15:04 MST -07:00",
                &convert_date_zone(date, zone),
            )
        };
        // Winter/summer offsets and abbreviations.
        assert_eq!(
            fmt("2026-01-15T12:00:00Z", "America/New_York"),
            "2026-01-15 07:00 EST -05:00"
        );
        assert_eq!(
            fmt("2026-07-15T12:00:00Z", "America/New_York"),
            "2026-07-15 08:00 EDT -04:00"
        );
        assert_eq!(
            fmt("2026-01-15T12:00:00Z", "Asia/Kolkata"),
            "2026-01-15 17:30 IST +05:30"
        );
        assert_eq!(
            fmt("2026-01-15T12:00:00Z", "Europe/London"),
            "2026-01-15 12:00 GMT +00:00"
        );
        assert_eq!(
            fmt("2026-07-15T12:00:00Z", "Europe/London"),
            "2026-07-15 13:00 BST +01:00"
        );
        // Spring forward / fall back transition instants.
        assert_eq!(
            fmt("2026-03-08T06:30:00Z", "America/New_York"),
            "2026-03-08 01:30 EST -05:00"
        );
        assert_eq!(
            fmt("2026-03-08T07:30:00Z", "America/New_York"),
            "2026-03-08 03:30 EDT -04:00"
        );
        assert_eq!(
            fmt("2026-11-01T05:30:00Z", "America/New_York"),
            "2026-11-01 01:30 EDT -04:00"
        );
        assert_eq!(
            fmt("2026-11-01T06:30:00Z", "America/New_York"),
            "2026-11-01 01:30 EST -05:00"
        );
        // Beyond the explicit transition table (~2037) the POSIX
        // footer rules take over, southern hemisphere included.
        assert_eq!(
            fmt("2045-07-15T12:00:00Z", "America/New_York"),
            "2045-07-15 08:00 EDT -04:00"
        );
        assert_eq!(
            fmt("2045-01-15T12:00:00Z", "Australia/Sydney"),
            "2045-01-15 23:00 AEDT +11:00"
        );
        assert_eq!(
            fmt("2045-07-15T12:00:00Z", "Australia/Sydney"),
            "2045-07-15 22:00 AEST +10:00"
        );
        // Date-line crossing for htmlDateInZone-style use.
        assert_eq!(
            format_go_date(
                "2006-01-02",
                &convert_date_zone("2026-01-01T02:00:00Z", "America/New_York")
            ),
            "2025-12-31"
        );
        assert_eq!(
            format_go_date(
                "2006-01-02",
                &convert_date_zone("2026-01-01T20:00:00Z", "Asia/Kolkata")
            ),
            "2026-01-02"
        );
        // Unknown / traversal zone names fall back to UTC
        // (sprig behavior), never to a filesystem escape.
        assert_eq!(
            fmt("2026-07-15T12:00:00Z", "No/Such_Zone"),
            "2026-07-15 12:00 UTC +00:00"
        );
        assert_eq!(
            fmt("2026-07-15T12:00:00Z", "../../etc/passwd"),
            "2026-07-15 12:00 UTC +00:00"
        );
        // Numeric abbreviation zones round-trip through MST.
        assert_eq!(
            fmt("2026-07-15T12:00:00Z", "Europe/Istanbul"),
            "2026-07-15 15:00 +03 +03:00"
        );
        // Non-UTC input offsets convert by instant, not wall time.
        assert_eq!(
            fmt("2026-07-15T12:00:00+05:30", "America/New_York"),
            "2026-07-15 02:30 EDT -04:00"
        );
    }
}
