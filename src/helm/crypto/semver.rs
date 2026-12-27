use super::*;

/// Strict SemVer 2.0.0 validity (optional leading `v`, as
/// Masterminds accepts): numeric core without leading zeroes,
/// dot-separated prerelease/build identifiers.
pub(crate) fn valid_semver(text: &str) -> bool {
    let text = text.trim();
    let text = text.trim_prefix('v');
    let (core_pre, build) = match text.split_once('+') {
        Some((head, build)) => (head, Some(build)),
        None => (text, None),
    };
    if let Some(build) = build
        && (build.is_empty()
            || build.split('.').any(|id| {
                id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            }))
    {
        return false;
    }
    let (core, pre) = match core_pre.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (core_pre, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts.iter().any(|part| {
            part.is_empty()
                || !part.chars().all(|c| c.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
        })
    {
        return false;
    }
    if let Some(pre) = pre
        && (pre.is_empty()
            || pre.split('.').any(|id| {
                id.is_empty()
                    || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    || (id.len() > 1
                        && id.starts_with('0')
                        && id.chars().all(|c| c.is_ascii_digit()))
            }))
    {
        return false;
    }
    true
}

pub(crate) fn parse_semver(text: &str) -> (u64, u64, u64) {
    let (major, minor, patch, _, _) = parse_semver_parts(text);
    (major, minor, patch)
}

/// Split a version into core + prerelease + metadata. Build
/// metadata must not poison the patch number ("1.2.3+build" used
/// to parse patch as 0 because "3+build" is not a number).
pub(crate) fn parse_semver_parts(text: &str) -> (u64, u64, u64, String, String) {
    let text = text.trim().trim_start_matches('v');
    let (text, metadata) = match text.split_once('+') {
        Some((core, meta)) => (core, meta.to_string()),
        None => (text, String::new()),
    };
    let (core, prerelease) = match text.split_once('-') {
        Some((core, pre)) => (core, pre.to_string()),
        None => (text, String::new()),
    };
    let mut parts = core.split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (next(), next(), next(), prerelease, metadata)
}

/// Semver precedence including prerelease: 1.2.3-alpha < 1.2.3,
/// and prerelease identifiers compare numerically when numeric,
/// a shorter identifier list is lower when it is a prefix.
pub(crate) fn semver_cmp(
    a: (u64, u64, u64),
    a_pre: &str,
    b: (u64, u64, u64),
    b_pre: &str,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match a.cmp(&b) {
        Ordering::Equal => {}
        other => return other,
    }
    match (a_pre.is_empty(), b_pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let a_ids: Vec<&str> = a_pre.split('.').collect();
            let b_ids: Vec<&str> = b_pre.split('.').collect();
            for (x, y) in a_ids.iter().zip(&b_ids) {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                    // Numeric identifiers rank below alphanumeric.
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            a_ids.len().cmp(&b_ids.len())
        }
    }
}

/// Masterminds/semver constraint check (Helm's semverCompare):
/// comma/space AND, `||` OR, `!=`, wildcards (`1.2.x`, `1.x`,
/// `*`), partial versions (`1.2` := `>=1.2.0 <1.3.0`), tilde and
/// caret (including the 0.x caret rules), hyphen ranges, and
/// prerelease precedence.
pub(crate) fn semver_satisfies(constraint: &str, version: &str) -> bool {
    let (major, minor, patch, prerelease, _) = parse_semver_parts(version);
    let actual = (major, minor, patch);
    constraint
        .split("||")
        .any(|alternative| semver_alternative(alternative.trim(), actual, &prerelease))
}

/// Masterminds/semver prerelease rule (#151): a prerelease
/// version only matches when some comparator in the AND-group
/// carries a prerelease for the same major.minor.patch, or a
/// `-0` prerelease (the allow-all-prereleases idiom).
fn prerelease_allowed(constraint: &str, actual: (u64, u64, u64)) -> bool {
    let targets: Vec<&str> = if let Some((low, high)) = constraint.split_once(" - ") {
        vec![low.trim(), high.trim()]
    } else {
        constraint
            .split([',', ' '])
            .map(str::trim)
            .filter(|t| {
                !t.is_empty() && !matches!(*t, ">=" | "<=" | "!=" | ">" | "<" | "=" | "^" | "~")
            })
            .collect()
    };
    targets.iter().any(|target| {
        let target = [">=", "<=", "!=", ">", "<", "=", "^", "~"]
            .into_iter()
            .find_map(|op| target.strip_prefix(op))
            .unwrap_or(target)
            .trim();
        let (maj, min, pat, pre, _) = parse_semver_parts(target);
        !pre.is_empty() && (pre == "0" || (maj, min, pat) == actual)
    })
}

pub(crate) fn semver_alternative(
    constraint: &str,
    actual: (u64, u64, u64),
    actual_pre: &str,
) -> bool {
    if !actual_pre.is_empty() && !prerelease_allowed(constraint, actual) {
        return false;
    }
    if constraint.is_empty() || constraint == "*" {
        return true;
    }
    // Hyphen range: "1.2.3 - 2.3.4" (spaces around the hyphen).
    // A partial high end is inclusive of its whole range:
    // "1.2 - 2.3" means >=1.2.0 <2.4.0.
    if let Some((low, high)) = constraint.split_once(" - ") {
        let (lmaj, lmin, lpat, lpre, _) = parse_semver_parts(low.trim());
        let low_ok =
            semver_cmp(actual, actual_pre, (lmaj, lmin, lpat), &lpre) != std::cmp::Ordering::Less;
        let high = high.trim();
        let specified = high
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .take_while(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
            .count();
        let (hmaj, hmin, hpat, hpre, _) = parse_semver_parts(high);
        let high_ok = if specified >= 3 {
            semver_cmp(actual, actual_pre, (hmaj, hmin, hpat), &hpre) != std::cmp::Ordering::Greater
        } else {
            let ceiling = match specified {
                0 | 1 => (hmaj.saturating_add(1), 0, 0),
                _ => (hmaj, hmin.saturating_add(1), 0),
            };
            actual < ceiling
        };
        return low_ok && high_ok;
    }
    // Split AND terms on commas, then whitespace that precedes an
    // operator or a version (">=1.2 <1.5"). An operator separated
    // from its version by a space (">= 1.2") is one term.
    let mut terms: Vec<String> = Vec::new();
    for part in constraint.split(',') {
        let mut current = String::new();
        for token in part.split_whitespace() {
            let current_is_operator = matches!(
                current.trim(),
                ">=" | "<=" | "!=" | ">" | "<" | "=" | "^" | "~"
            );
            let starts_term = token.starts_with(['>', '<', '=', '!', '^', '~'])
                || token
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || c == 'v' || c == '*' || c == 'x');
            if starts_term && !current.is_empty() && !current_is_operator {
                terms.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(token);
        }
        if !current.is_empty() {
            terms.push(current);
        }
    }
    terms
        .iter()
        .all(|term| semver_term(term.trim(), actual, actual_pre))
}

pub(crate) fn semver_term(term: &str, actual: (u64, u64, u64), actual_pre: &str) -> bool {
    use std::cmp::Ordering;
    let (op, target) = [">=", "<=", "!=", ">", "<", "=", "^", "~"]
        .into_iter()
        .find_map(|op| term.strip_prefix(op).map(|rest| (op, rest.trim())))
        .unwrap_or(("", term));
    // Wildcard / partial target: count specified numeric parts.
    let cleaned = target.trim().trim_start_matches('v');
    let core = cleaned.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    let specified = parts
        .iter()
        .take_while(|part| part.chars().all(|c| c.is_ascii_digit()) && !part.is_empty())
        .count();
    let (wmaj, wmin, wpat, wpre, _) = parse_semver_parts(target);
    let want = (wmaj, wmin, wpat);
    // Range implied by a partial/wildcard target: [floor, ceiling).
    let ceiling = match specified {
        // "*" / "x" only; a non-numeric target is not a wildcard
        // (#151: "bogus" used to match everything).
        0 => return matches!(cleaned, "*" | "x" | "X"),
        1 => (want.0.saturating_add(1), 0, 0),
        2 => (want.0, want.1.saturating_add(1), 0),
        _ => (want.0, want.1, want.2.saturating_add(1)),
    };
    let cmp = semver_cmp(actual, actual_pre, want, &wpre);
    match op {
        ">=" => cmp != Ordering::Less,
        "<=" => {
            if specified >= 3 {
                cmp != Ordering::Greater
            } else {
                actual < ceiling
            }
        }
        ">" => {
            if specified >= 3 {
                cmp == Ordering::Greater
            } else {
                actual >= ceiling
            }
        }
        "<" => cmp == Ordering::Less,
        "!=" => {
            if specified >= 3 {
                cmp != Ordering::Equal
            } else {
                !(actual >= want && actual < ceiling)
            }
        }
        "^" => {
            // Caret: leftmost non-zero component is fixed.
            let upper = if want.0 > 0 || specified == 1 {
                (want.0.saturating_add(1), 0, 0)
            } else if want.1 > 0 || specified == 2 {
                (0, want.1.saturating_add(1), 0)
            } else {
                (0, 0, want.2.saturating_add(1))
            };
            cmp != Ordering::Less && actual < upper
        }
        "~" => {
            let upper = if specified <= 1 {
                (want.0.saturating_add(1), 0, 0)
            } else {
                (want.0, want.1.saturating_add(1), 0)
            };
            cmp != Ordering::Less && actual < upper
        }
        // Bare / "=": exact (with prerelease) for full versions,
        // range for partials.
        _ => {
            if specified >= 3 {
                cmp == Ordering::Equal
            } else {
                actual >= want && actual < ceiling
            }
        }
    }
}

/// Constraint check with `--devel`: prereleases are eligible
/// even when the constraint carries no prerelease comparator
/// (version selection, #149/#151).
pub(crate) fn semver_satisfies_devel(constraint: &str, version: &str, devel: bool) -> bool {
    if semver_satisfies(constraint, version) {
        return true;
    }
    if !devel {
        return false;
    }
    let (major, minor, patch, prerelease, _) = parse_semver_parts(version);
    !prerelease.is_empty() && semver_satisfies(constraint, &format!("{major}.{minor}.{patch}"))
}

/// `semverCompare` semantics (#151): invalid constraint or
/// version is a template error, not a silent `true`.
pub(crate) fn semver_satisfies_checked(constraint: &str, version: &str) -> Result<bool> {
    fn valid_target(target: &str, allow_wildcard: bool) -> bool {
        let target = target.trim().trim_prefix('v');
        if target.is_empty() {
            return false;
        }
        let (core_pre, build) = match target.split_once('+') {
            Some((head, build)) => (head, Some(build)),
            None => (target, None),
        };
        if let Some(build) = build
            && (build.is_empty()
                || build.split('.').any(|id| {
                    id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                }))
        {
            return false;
        }
        let (core, pre) = match core_pre.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (core_pre, None),
        };
        if let Some(pre) = pre
            && (pre.is_empty()
                || pre.split('.').any(|id| {
                    id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                }))
        {
            return false;
        }
        let parts: Vec<&str> = core.split('.').collect();
        if parts.is_empty() || parts.len() > 3 {
            return false;
        }
        let mut seen_wildcard = false;
        for part in parts {
            if matches!(part, "*" | "x" | "X") {
                if !allow_wildcard {
                    return false;
                }
                seen_wildcard = true;
            } else if seen_wildcard || part.is_empty() || !part.chars().all(|c| c.is_ascii_digit())
            {
                return false;
            }
        }
        true
    }
    if !valid_target(version, false) {
        bail!("error: semverCompare: invalid semantic version {version:?}");
    }
    let constraint = constraint.trim();
    if constraint.is_empty() {
        bail!("error: semverCompare: invalid semantic version constraint {constraint:?}");
    }
    for alternative in constraint.split("||") {
        let alternative = alternative.trim();
        if alternative.is_empty() {
            bail!("error: semverCompare: invalid semantic version constraint {constraint:?}");
        }
        if let Some((low, high)) = alternative.split_once(" - ") {
            if !valid_target(low, true) || !valid_target(high, true) {
                bail!("error: semverCompare: invalid semantic version constraint {constraint:?}");
            }
            continue;
        }
        // Terms are comma/space separated; an operator may be
        // separated from its version by a space.
        let mut expect_target = false;
        for token in alternative
            .split([',', ' ', '\t'])
            .filter(|t| !t.is_empty())
        {
            if matches!(token, ">=" | "<=" | "!=" | ">" | "<" | "=" | "^" | "~") {
                if expect_target {
                    bail!(
                        "error: semverCompare: invalid semantic version constraint {constraint:?}"
                    );
                }
                expect_target = true;
                continue;
            }
            let target = [">=", "<=", "!=", ">", "<", "=", "^", "~"]
                .into_iter()
                .find_map(|op| token.strip_prefix(op))
                .unwrap_or(token);
            if !valid_target(target, true) {
                bail!("error: semverCompare: invalid semantic version constraint {constraint:?}");
            }
            expect_target = false;
        }
        if expect_target {
            bail!("error: semverCompare: invalid semantic version constraint {constraint:?}");
        }
    }
    Ok(semver_satisfies(constraint, version))
}
