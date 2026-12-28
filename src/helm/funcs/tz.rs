use super::*;

/// One TZif local-time type: UTC offset, DST flag, abbreviation.
#[derive(Clone)]
pub(crate) struct TzType {
    pub(crate) offset_sec: i64,
    pub(crate) is_dst: bool,
    pub(crate) abbrev: String,
}

/// Parsed TZif (zoneinfo) file: transition table plus the POSIX
/// TZ footer string that governs times after the last transition
/// (files typically stop explicit transitions around 2037).
pub(crate) struct TzFile {
    pub(crate) transitions: Vec<(i64, usize)>,
    pub(crate) types: Vec<TzType>,
    pub(crate) footer: Option<String>,
}

/// One parsed TZif block: transitions, types, bytes consumed.
pub(crate) type TzBlock = (Vec<(i64, usize)>, Vec<TzType>, usize);

pub(crate) fn tz_be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Parse a TZif v1-v4 file. Bounds-checked throughout: zoneinfo
/// is system data, but a corrupt/planted file must not panic.
pub(crate) fn parse_tzif(data: &[u8]) -> Option<TzFile> {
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
pub(crate) fn posix_offset(text: &str) -> Option<(i64, usize)> {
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
pub(crate) fn posix_name(text: &str) -> Option<(String, usize)> {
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
pub(crate) fn posix_rule_day(rule: &str, year: i64) -> Option<i64> {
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
pub(crate) fn posix_tz_info(spec: &str, unix: i64) -> Option<TzType> {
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
    pub(crate) fn info_at(&self, unix: i64) -> TzType {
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
pub(crate) fn zoneinfo_dirs() -> Vec<std::path::PathBuf> {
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

pub(crate) fn read_tzif_file(path: &std::path::Path) -> Option<TzFile> {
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
pub(crate) fn load_zone(name: &str) -> Option<std::rc::Rc<TzFile>> {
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
pub(crate) fn local_tz_info(unix: i64) -> TzType {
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
    // A naive date string (no offset/abbreviation) is local time
    // in Go, not UTC (#116); instants from now/toDate carry a zone.
    let unix = if date_has_zone(date) {
        date_unix(&parts)
    } else {
        let naive = date_unix(&parts);
        let mut info = local_tz_info(naive);
        for _ in 0..2 {
            let settled = local_tz_info(naive - info.offset_sec);
            if settled.offset_sec == info.offset_sec {
                break;
            }
            info = settled;
        }
        naive - info.offset_sec
    };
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
        Value::Number(n) => rfc3339_from_unix(
            n.as_i64()
                .unwrap_or_else(|| n.as_f64().map(|f| f as i64).unwrap_or(0)),
            0,
            0,
        ),
        other => value_to_string(other),
    }
}

/// Does a date string carry zone information (Z, a numeric
/// offset, or a trailing abbreviation after an offset)?
pub(crate) fn date_has_zone(date: &str) -> bool {
    let text = date.trim();
    if (text.ends_with('Z') || text.ends_with('z')) && text.contains('T') {
        return true;
    }
    // Trailing abbreviation: "...-04:00 EDT" / "... -0500 EST".
    if let Some((head, tail)) = text.rsplit_once(' ')
        && head.contains(':')
        && !tail.is_empty()
        && tail.len() <= 8
        && tail.chars().all(|c| c.is_ascii_alphabetic())
        && head.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return true;
    }
    // Numeric offset after the time: +hh:mm, -hhmm, +hh.
    let bytes = text.as_bytes();
    if text.len() > 10 {
        for i in (11..bytes.len()).rev() {
            if bytes[i] == b'+' || bytes[i] == b'-' {
                let tail = &text[i + 1..];
                let digits: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
                return matches!(digits.len(), 2 | 4 | 6)
                    && tail.chars().all(|c| c.is_ascii_digit() || c == ':');
            }
        }
    }
    false
}
