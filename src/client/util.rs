#[cfg(test)]
use super::*;

/// CPU quantity as kubectl prints it in describe/allocated
/// resources: whole cores bare, anything else millicores
/// (1001m, never the lossy unitless 1.0).
pub(crate) fn format_cpu(millis: f64) -> String {
    let rounded = millis.round() as i64;
    if rounded >= 1000 && rounded % 1000 == 0 {
        format!("{}", rounded / 1000)
    } else {
        format!("{rounded}m")
    }
}

/// CPU as `kubectl top` prints it: always millicores, so
/// aggregation keeps full precision (1001m, not 1000m/1.0).
pub(crate) fn format_cpu_millis(millis: f64) -> String {
    format!("{}m", millis.round() as i64)
}

pub(crate) fn format_memory(bytes: f64) -> String {
    const MI: f64 = 1024.0 * 1024.0;
    const GI: f64 = MI * 1024.0;
    if bytes >= GI {
        format!("{:.1}Gi", bytes / GI)
    } else if bytes >= MI {
        format!("{}Mi", (bytes / MI).round() as i64)
    } else if bytes >= 1024.0 {
        format!("{}Ki", (bytes / 1024.0).round() as i64)
    } else {
        format!("{}B", bytes as i64)
    }
}

pub(crate) fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Go-style duration ("30s", "2m", "1m30s", "1h", "500ms") or bare
/// seconds. Negative and malformed values are rejected.
pub(crate) fn parse_duration_secs(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(secs) = text.parse::<f64>() {
        return valid_duration_secs(secs).then_some(secs);
    }
    let mut rest = text;
    let mut total = 0.0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let value: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit_secs = if let Some(r) = rest.strip_prefix("ms") {
            rest = r;
            0.001
        } else if let Some(r) = rest.strip_prefix("us").or_else(|| rest.strip_prefix("µs")) {
            rest = r;
            0.000_001
        } else if let Some(r) = rest.strip_prefix("ns") {
            rest = r;
            0.000_000_001
        } else {
            let (secs, r) = match rest.chars().next()? {
                's' => (1.0, &rest[1..]),
                'm' => (60.0, &rest[1..]),
                'h' => (3600.0, &rest[1..]),
                _ => return None,
            };
            rest = r;
            secs
        };
        total += value * unit_secs;
        if !valid_duration_secs(total) {
            return None;
        }
    }
    valid_duration_secs(total).then_some(total)
}

/// A duration must be finite, non-negative, and representable as a
/// `std::time::Duration` (#71: `inf`/`1e20` used to panic in
/// `Duration::from_secs_f64`).
/// Upper bound for any user-supplied duration (#79): finite values
/// like 1e19 fit in a `Duration` but overflow `Instant::now() + d`.
pub(crate) const MAX_DURATION_SECS: f64 = 1_000_000_000.0; // ~31 years

pub(crate) fn valid_duration_secs(secs: f64) -> bool {
    secs.is_finite()
        && (0.0..=MAX_DURATION_SECS).contains(&secs)
        && std::time::Duration::try_from_secs_f64(secs).is_ok()
}

#[cfg(test)]
mod quantity_tests {
    use super::*;

    #[test]
    fn user_agent_header_set_once() {
        let mut config = Config::new("http://127.0.0.1:6443".parse().unwrap());
        config.headers.push((
            http::header::USER_AGENT,
            http::HeaderValue::from_static("old-agent"),
        ));
        set_user_agent_header(&mut config);
        let agents: Vec<&str> = config
            .headers
            .iter()
            .filter(|(name, _)| *name == http::header::USER_AGENT)
            .filter_map(|(_, value)| value.to_str().ok())
            .collect();
        assert_eq!(agents, [user_agent().as_str()]);
        assert!(agents[0].starts_with("kube-oxide/"));
    }

    #[test]
    fn cpu_and_memory_quantities() {
        assert_eq!(crate::util::parse_cpu_millis("250m"), 250.0);
        assert_eq!(crate::util::parse_cpu_millis("2"), 2000.0);
        assert_eq!(crate::util::parse_cpu_millis("1500000n"), 1.5);
        assert_eq!(format_cpu(250.0), "250m");
        assert_eq!(format_cpu(1500.0), "1500m");
        assert_eq!(format_cpu(1001.0), "1001m");
        assert_eq!(format_cpu(2000.0), "2");
        // top aggregation: 1001m stays 1001m end to end.
        assert_eq!(format_cpu_millis(1001.0), "1001m");
        assert_eq!(format_cpu_millis(1000.0), "1000m");
        assert_eq!(
            format_cpu_millis(
                crate::util::parse_cpu_millis("600m") + crate::util::parse_cpu_millis("401m")
            ),
            "1001m"
        );
        assert_eq!(
            crate::util::parse_memory_bytes("128Mi"),
            128.0 * 1024.0 * 1024.0
        );
        assert_eq!(format_memory(128.0 * 1024.0 * 1024.0), "128Mi");
        assert_eq!(format_memory(2.0 * 1024.0_f64.powi(3)), "2.0Gi");
    }
}
