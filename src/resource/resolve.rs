use super::*;

/// What a `:` command resolved to.
#[derive(Clone, Debug)]
pub enum Resolved {
    Resource(ResourceDef),
    Special(SpecialView),
    /// A GVR typed in full (`apps/v1/deployments`) or discovered (CRDs).
    /// Scope is unknown until discovery runs; assume namespaced and let the
    /// list call fall back to cluster scope on failure.
    Dynamic(Gvr),
}

/// Resolve a command word against built-in aliases, user aliases
/// (`aliases.yaml`), special views, and full GVR syntax.
pub(crate) fn resolve(cmd: &str, user_aliases: &[(String, String)]) -> Option<Resolved> {
    resolve_inner(cmd, user_aliases, &mut Vec::new())
}

pub(crate) fn resolve_inner(
    cmd: &str,
    user_aliases: &[(String, String)],
    seen: &mut Vec<String>,
) -> Option<Resolved> {
    let cmd = cmd.trim().to_lowercase();
    if cmd.is_empty() {
        return None;
    }
    // User aliases win over built-ins, like k9s. A cyclic alias
    // file (a -> b -> a, or a -> a) must not recurse until the
    // stack overflows.
    for (alias, target) in user_aliases {
        if alias.to_lowercase() == cmd {
            if seen.contains(&cmd) {
                return None;
            }
            seen.push(cmd.clone());
            return resolve_inner(target, user_aliases, seen);
        }
    }
    if let Some(special) = SpecialView::from_command(&cmd) {
        return Some(Resolved::Special(special));
    }
    for def in registry() {
        if def.gvr.resource == cmd
            || def.kind.to_lowercase() == cmd
            || def.aliases.contains(&cmd.as_str())
        {
            return Some(Resolved::Resource(def));
        }
    }
    // Full GVR: group/version/resource or version/resource (core).
    let parts: Vec<&str> = cmd.split('/').collect();
    match parts.as_slice() {
        [version, resource] if version.starts_with('v') => {
            let gvr = Gvr::new("", version, resource);
            if let Some(def) = registry().into_iter().find(|d| d.gvr == gvr) {
                return Some(Resolved::Resource(def));
            }
            return Some(Resolved::Dynamic(gvr));
        }
        [group, version, resource] => {
            let gvr = Gvr::new(group, version, resource);
            if let Some(def) = registry().into_iter().find(|d| d.gvr == gvr) {
                return Some(Resolved::Resource(def));
            }
            return Some(Resolved::Dynamic(gvr));
        }
        _ => {}
    }
    // resource.group form, e.g. deployments.apps
    if let Some((resource, group)) = cmd.split_once('.') {
        for def in registry() {
            if def.gvr.resource == resource && def.gvr.group == group {
                return Some(Resolved::Resource(def));
            }
        }
        return Some(Resolved::Dynamic(Gvr::new(group, "v1", resource)));
    }
    None
}

/// All command words, for `:` completion.
pub(crate) fn command_words(user_aliases: &[(String, String)]) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for def in registry() {
        words.push(def.gvr.resource.clone());
        for a in def.aliases {
            words.push((*a).to_string());
        }
    }
    for name in [
        "aliases",
        "benchmarks",
        "contexts",
        "cpu",
        "dirs",
        "help",
        "helm",
        "helm-history",
        "memory",
        "portforwards",
        "pulses",
        "quit",
        "rbac",
        "references",
        "scans",
        "screendumps",
        "users",
        "groups",
        "workloads",
        "containers",
        "xrays",
        "sanitizers",
        "fastforwards",
        "charts",
        "bench",
        "usr",
        "grp",
        "hz",
        "q!",
        "qa",
    ] {
        words.push(name.to_string());
    }
    for (alias, _) in user_aliases {
        words.push(alias.clone());
    }
    words.sort();
    words.dedup();
    words
}

// ---------- object field helpers ----------

/// Direct metadata lookup: `KubeObject::parse` deserializes
/// labels/annotations/ownerReferences maps and walks spec/
/// status/data just to read one string — on every row, sort
/// comparison and watch event (audit 1.2).
pub(crate) fn obj_meta_str<'a>(obj: &'a Value, field: &str) -> &'a str {
    obj.get("metadata")
        .and_then(|m| m.get(field))
        .and_then(Value::as_str)
        .unwrap_or("")
}

pub(crate) fn obj_name(obj: &Value) -> &str {
    obj_meta_str(obj, "name")
}

pub(crate) fn obj_namespace(obj: &Value) -> &str {
    obj_meta_str(obj, "namespace")
}

/// Event field accessors handling both core `v1/Event`
/// (`message`/`involvedObject`/`count`/`lastTimestamp`) and
/// `events.k8s.io/v1` (`note`/`regarding`/`deprecatedCount` or
/// `series.count`/`deprecatedLastTimestamp`/`eventTime`) — #21.
pub(crate) fn event_message(e: &Value) -> Option<&str> {
    crate::types::Event::parse(e).and_then(|ev| ev.message())
}
pub(crate) fn event_object(e: &Value) -> (Option<&str>, Option<&str>) {
    crate::types::Event::parse(e).map_or((None, None), |ev| ev.object())
}
pub(crate) fn event_count(e: &Value) -> Option<u64> {
    // Single-occurrence events.k8s.io/v1 events set neither
    // deprecatedCount nor series; they happened once (#52).
    Some(crate::types::Event::parse(e).map_or(1, |ev| ev.count()))
}
pub(crate) fn event_last_seen(e: &Value) -> Option<&str> {
    crate::types::Event::parse(e).and_then(|ev| ev.last_seen())
}

pub(crate) fn obj_age(obj: &Value, now_unix: i64) -> String {
    match obj
        .get("metadata")
        .and_then(|m| m.get("creationTimestamp"))
        .and_then(Value::as_str)
    {
        Some(ts) => match parse_rfc3339_unix(ts) {
            Some(created) => format_age(now_unix - created),
            None => "n/a".into(),
        },
        None => "n/a".into(),
    }
}

/// Parse `2026-12-14T03:18:20Z` (fractional seconds and numeric
/// UTC offsets tolerated) to unix time. Out-of-range fields from a
/// malformed object return `None` instead of overflowing.
pub(crate) fn parse_rfc3339_unix(ts: &str) -> Option<i64> {
    let (date, time) = ts.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(0..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days_in_month).contains(&day) {
        return None;
    }
    // Split the zone designator: `Z`, `+HH:MM`, or `-HH:MM`.
    let (time, offset_secs): (&str, i64) = if let Some(t) = time.strip_suffix('Z') {
        (t, 0)
    } else {
        let idx = time.rfind(['+', '-'])?;
        let (t, zone) = time.split_at(idx);
        let sign: i64 = if zone.starts_with('-') { -1 } else { 1 };
        let (zh, zm) = zone[1..].split_once(':')?;
        let zh: i64 = zh.parse().ok()?;
        let zm: i64 = zm.parse().ok()?;
        if !(0..=23).contains(&zh) || !(0..=59).contains(&zm) {
            return None;
        }
        (t, sign * (zh * 3600 + zm * 60))
    };
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec_part = t.next()?;
    if t.next().is_some() {
        return None;
    }
    let sec: i64 = sec_part.split('.').next()?.parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days.checked_mul(86_400)?
        .checked_add(hour * 3600 + min * 60 + sec - offset_secs)
}

/// k9s-style compact age: `5s`, `3m`, `2h`, `4d`, `2y`.
pub(crate) fn format_age(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 120 {
        format!("{secs}s")
    } else if secs < 600 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 172_800 {
        // kubectl HumanDuration: 3h20m, 25h
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins > 0 && hours < 24 {
            format!("{hours}h{mins}m")
        } else {
            format!("{hours}h")
        }
    } else if secs < 31_536_000 {
        format!("{}d", secs / 86_400)
    } else {
        format!("{}y", secs / 31_536_000)
    }
}

pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------- columns ----------
