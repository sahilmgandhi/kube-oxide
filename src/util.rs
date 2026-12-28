// SPDX-License-Identifier: Apache-2.0
//! Shared helpers: one base64, one quantity parser, one
//! civil-date/RFC3339 formatter, one sha256 hex, one kubeconfig
//! path resolution, a bounded regex cache, and a typed exit-code
//! error so library code never calls `std::process::exit`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Typed process exit: return this as an error; the boundary
/// (kubectl::run / tui::run / main) converts it to an exit code.
#[derive(Debug)]
pub struct ExitError(pub i32);
impl std::fmt::Display for ExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit {}", self.0)
    }
}
impl std::error::Error for ExitError {}

pub fn exit_code_of(e: &anyhow::Error) -> Option<i32> {
    e.downcast_ref::<ExitError>().map(|x| x.0)
}

const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(B64[(b[0] >> 2) as usize] as char);
        out.push(B64[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Strict-ish decode: invalid chars -> None, whitespace/padding skipped.
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    // Padding only at the end (max 2), and the data length mod 4
    // is never 1: a lone trailing char ("a", "aGVsb") is invalid
    // base64, not an extra decoded byte.
    let trimmed: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    let padding = trimmed.bytes().rev().take_while(|b| *b == b'=').count();
    if padding > 2 || trimmed[..trimmed.len() - padding].contains('=') {
        return None;
    }
    const LUT: [i16; 256] = {
        let mut t = [-1i16; 256];
        let mut i = 0;
        while i < 64 {
            t[B64[i] as usize] = i as i16;
            i += 1;
        }
        t
    };
    let mut vals = Vec::with_capacity(trimmed.len() * 3 / 4);
    for c in trimmed[..trimmed.len() - padding].bytes() {
        let v = LUT[c as usize];
        if v < 0 {
            return None;
        }
        vals.push(v as u32);
    }
    if vals.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        let mut acc: u32 = 0;
        for (i, v) in chunk.iter().enumerate() {
            acc |= v << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

/// Lenient decode (helm b64dec): stops at padding, skips junk.
pub fn base64_decode_lenient(text: &str) -> Vec<u8> {
    let cleaned: String = text
        .chars()
        .take_while(|&c| c != '=')
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/')
        .collect();
    base64_decode(&cleaned).unwrap_or_default()
}

/// One k8s quantity parser: 250m, 0.5, 10Gi, 128Mi, 50%, 1500n.
pub fn parse_quantity(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s.trim_suffix('%');
    if s.contains('%') {
        return None;
    }
    for (suffix, mult) in [
        ("Ki", 1024.0),
        ("Mi", 1_048_576.0),
        ("Gi", 1_073_741_824.0),
        ("Ti", 1_099_511_627_776.0),
        ("Pi", 1_125_899_906_842_624.0),
        ("Ei", 1_152_921_504_606_846_976.0),
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("P", 1e15),
        ("E", 1e18),
        ("m", 0.001),
        ("u", 1e-6),
        ("n", 1e-9),
    ] {
        if let Some(num) = s.strip_suffix(suffix)
            && !num.contains(['e', 'E'])
            && let Ok(v) = num.parse::<f64>()
            && v.is_finite()
        {
            let out = v * mult;
            return out.is_finite().then_some(out);
        }
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

pub fn parse_cpu_millis(q: &str) -> f64 {
    parse_quantity(q).map(|v| v * 1000.0).unwrap_or(0.0)
}

pub fn parse_memory_bytes(q: &str) -> f64 {
    parse_quantity(q).unwrap_or(0.0)
}

/// Civil date from days since epoch (Howard Hinnant's algorithm).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Format unix seconds as RFC3339 UTC, no date crate.
pub fn rfc3339_utc(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

pub fn now_rfc3339() -> String {
    rfc3339_utc(crate::resource::now_unix())
}

/// SHA-256 digest. FIPS builds route through aws-lc-rs (the
/// validated module) instead of pure-Rust `sha2` (#100); every
/// digest check (Helm/OCI/Krew/kustomize/template sha256sum)
/// goes through here so the routing cannot be bypassed.
pub fn sha256_digest(data: &[u8]) -> [u8; 32] {
    #[cfg(feature = "fips")]
    {
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data)
            .as_ref()
            .try_into()
            .expect("SHA-256 output is 32 bytes")
    }
    #[cfg(all(feature = "ring", not(feature = "fips")))]
    {
        use sha2::Digest;
        sha2::Sha256::digest(data).into()
    }
    #[cfg(not(any(feature = "ring", feature = "fips")))]
    {
        let _ = data;
        unreachable!("no TLS crypto provider feature enabled")
    }
}

/// SHA-512 digest, same FIPS routing as [`sha256_digest`].
pub fn sha512_digest(data: &[u8]) -> [u8; 64] {
    #[cfg(feature = "fips")]
    {
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA512, data)
            .as_ref()
            .try_into()
            .expect("SHA-512 output is 64 bytes")
    }
    #[cfg(all(feature = "ring", not(feature = "fips")))]
    {
        use sha2::Digest;
        sha2::Sha512::digest(data).into()
    }
    #[cfg(not(any(feature = "ring", feature = "fips")))]
    {
        let _ = data;
        unreachable!("no TLS crypto provider feature enabled")
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex_lower(&sha256_digest(data))
}

pub fn sha512_hex(data: &[u8]) -> String {
    hex_lower(&sha512_digest(data))
}

/// FIPS gate (#100): algorithms with no FIPS-approved form
/// (md5, sha1, bcrypt, scrypt/derivePassword, encryptAES) fail
/// closed in a `fips` build instead of silently running
/// non-validated crypto. No-op in default builds.
pub fn fips_gate(what: &str) -> anyhow::Result<()> {
    #[cfg(feature = "fips")]
    {
        anyhow::bail!(
            "error: {what} is not available in this FIPS build \
             (no FIPS-approved algorithm); use a non-FIPS build for this chart"
        )
    }
    #[cfg(not(feature = "fips"))]
    {
        let _ = what;
        Ok(())
    }
}

/// Plain HTTP under FIPS (#100): rejected unless the operator
/// explicitly opts in with KUBE_OXIDE_FIPS_ALLOW_HTTP=1 (local
/// registries/repos in a regulated environment are then an
/// audited exception, not a default).
pub fn fips_http_allowed() -> bool {
    #[cfg(feature = "fips")]
    {
        std::env::var("KUBE_OXIDE_FIPS_ALLOW_HTTP").is_ok_and(|v| v == "1")
    }
    #[cfg(not(feature = "fips"))]
    {
        true
    }
}

/// Kubeconfig file list: explicit flag, else $KUBECONFIG, else
/// ~/.kube/config. Colon-separated lists split, empties dropped.
pub fn kubeconfig_paths(explicit: Option<&str>) -> Vec<String> {
    let raw = match explicit {
        Some(path) => Some(path.to_string()),
        None => std::env::var("KUBECONFIG").ok().filter(|e| !e.is_empty()),
    };
    match raw {
        Some(list) => list
            // Windows KUBECONFIG lists are ';'-separated (drive
            // letters contain ':').
            .split(if cfg!(windows) { ';' } else { ':' })
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        None => {
            // No absolute HOME: don't guess `/.kube/config` or a
            // cwd-relative path an untrusted checkout could plant.
            let home = std::env::var("HOME").unwrap_or_default();
            if std::path::Path::new(&home).is_absolute() {
                vec![format!("{home}/.kube/config")]
            } else {
                Vec::new()
            }
        }
    }
}

/// `$HOME` as an absolute path, or `None`. A relative/empty
/// HOME would resolve config, credential, and plugin dirs
/// inside the cwd, where an untrusted checkout can plant them
/// (krew index, helm registry config, gnupg keyring).
pub fn home_dir() -> Option<std::path::PathBuf> {
    absolute_home(std::env::var_os("HOME"))
}

fn absolute_home(home: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(home?);
    home.is_absolute().then_some(home)
}

/// Bounded compiled-regex cache (#89): dynamic patterns (helm
/// regex*, filters, stern) compile once, not per call/row.
pub fn cached_regex(pattern: &str) -> Result<regex::Regex, regex::Error> {
    // Patterns come from filters/flags/chart values; a huge one
    // must not force a huge compile or cache key. 16 KiB is far
    // above any real filter.
    if pattern.len() > 16 * 1024 {
        return Err(regex::Error::CompiledTooBig(16 * 1024));
    }
    static CACHE: OnceLock<Mutex<HashMap<String, regex::Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(re) = guard.get(pattern)
    {
        return Ok(re.clone());
    }
    let re = regex::Regex::new(pattern)?;
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(pattern.to_string(), re.clone());
    }
    Ok(re)
}

/// Pinned = digest reference, or a non-`latest` tag on the final
/// path segment (a registry port, `localhost:5000/app`, is not a
/// tag). One implementation for popeye/sanitize/agent.
pub fn image_is_pinned(image: &str) -> bool {
    if image.contains('@') {
        return true;
    }
    let last_segment = image.rsplit('/').next().unwrap_or(image);
    match last_segment.rsplit_once(':') {
        Some((_, tag)) => !tag.is_empty() && tag != "latest",
        None => false,
    }
}

/// Split `scheme://rest`, rejecting a missing/invalid scheme.
fn split_scheme(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    (!scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some((scheme, rest))
}

/// URL safe for error messages / display: scheme + host[:port]
/// only. Userinfo, path, query, and fragment can all carry
/// credentials or signed tokens (repo URLs, chart download URLs,
/// kubeconfig `server:`/`proxy-url:`), so none of them are echoed.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = split_scheme(url) else {
        return "<url>".to_string();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip userinfo (everything up to the last '@').
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty()
        || host.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2060}' | '\u{feff}')
        })
    {
        return format!("{scheme}://<host>");
    }
    format!("{scheme}://{host}")
}

/// Strip userinfo/query/fragment from a URL but keep
/// scheme://host[:port]/path (kubeconfig `server:` display).
pub fn strip_url_userinfo(url: &str) -> String {
    // Anything that is not a well-formed scheme:// URL is not
    // echoed back: scheme-relative `//user:pass@host`, backslash
    // authority spoofs, and control/whitespace all fail closed.
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return "<url>".to_string();
    }
    let Some((scheme, rest)) = split_scheme(url) else {
        return "<url>".to_string();
    };
    // Query/fragment start at the first ?/#, even with no path:
    // `https://host?token=...` must not keep the token.
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty() {
        return format!("{scheme}://<host>");
    }
    format!("{scheme}://{host}{path}")
}

/// kube-rs errors Debug-print the Status struct; kubectl prints
/// `Error from server (NotFound): <message>`.
pub fn format_api_error(text: &str) -> String {
    if !text.contains("ApiError") && !text.contains("Status {") {
        return text.to_string();
    }
    let extract = |key: &str| -> Option<String> {
        let start = text.find(&format!("{key}: \""))? + key.len() + 3;
        let rest = &text[start..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => {
                    if let Some(n) = chars.next() {
                        // Debug-escaped string: \n is a newline, not 'n' (#121).
                        out.push(match n {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            '0' => '\0',
                            other => other,
                        });
                    }
                }
                _ => out.push(c),
            }
        }
        None
    };
    match (extract("reason"), extract("message")) {
        (Some(reason), Some(message)) => {
            format!("Error from server ({reason}): {message}")
        }
        (_, Some(message)) => format!("Error from server: {message}"),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn util_base64_quantity_regex() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode_lenient("aGVsbG8= junk"), b"hello");
        assert!(base64_decode("!!!").is_none());
        assert_eq!(parse_quantity("250m"), Some(0.25));
        assert_eq!(parse_cpu_millis("250m"), 250.0);
        assert_eq!(parse_memory_bytes("1Gi"), 1073741824.0);
        assert!(cached_regex("^a+$").unwrap().is_match("aaa"));
        assert!(cached_regex("^a+$").unwrap().is_match("aa"));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            kubeconfig_paths(Some("/tmp/a::/tmp/b")),
            ["/tmp/a", "/tmp/b"]
        );
        assert_eq!(
            absolute_home(Some("/home/u".into())),
            Some("/home/u".into())
        );
        assert_eq!(absolute_home(Some("relative".into())), None);
        assert_eq!(absolute_home(Some("".into())), None);
        assert_eq!(absolute_home(None), None);
    }

    #[test]
    fn format_api_error_decodes_escapes() {
        let text = r#"ApiError(Status { reason: "Conflict", message: "using v1:\n- .data.k1\nconflicts\t\"x\"" })"#;
        assert_eq!(
            format_api_error(text),
            "Error from server (Conflict): using v1:\n- .data.k1\nconflicts\t\"x\""
        );
    }

    #[test]
    fn redact_url_strips_credentials_and_query() {
        assert_eq!(
            redact_url("https://user:p%40ss@charts.example.com:8443/repo/index.yaml?token=abc#x"),
            "https://charts.example.com:8443"
        );
        assert_eq!(redact_url("https://[::1]:6443/path"), "https://[::1]:6443");
        assert_eq!(redact_url("not a url"), "<url>");
        assert_eq!(redact_url("https:///path"), "https://<host>");
        assert_eq!(
            strip_url_userinfo("https://user:pass@host:6443/k8s?token=x"),
            "https://host:6443/k8s"
        );
        assert_eq!(strip_url_userinfo("https://host:6443"), "https://host:6443");
        // Query with no path, scheme-relative, and backslash spoofs.
        assert_eq!(
            strip_url_userinfo("https://user:pass@host:6443?token=x"),
            "https://host:6443"
        );
        assert_eq!(strip_url_userinfo("//user:pass@host/path"), "<url>");
        assert_eq!(strip_url_userinfo("https://evil\\@host/"), "<url>");
        assert_eq!(redact_url("https://ho\u{202e}st/"), "https://<host>");
        assert_eq!(parse_quantity("inf"), None);
        assert_eq!(parse_quantity("1e999Gi"), None);
        // k8s quantities: no capital K, no exponent+suffix.
        assert_eq!(parse_quantity("1K"), None);
        assert_eq!(parse_quantity("1k"), Some(1000.0));
        assert_eq!(parse_quantity("1e3"), Some(1000.0));
        assert_eq!(parse_quantity("1e3m"), None);
        assert_eq!(parse_quantity("50%%"), None);
        assert_eq!(parse_quantity("50%"), Some(50.0));
        // Invalid base64 lengths/padding are not partial decodes.
        assert_eq!(base64_decode("a"), None);
        assert_eq!(base64_decode("aGVsb"), None);
        assert_eq!(base64_decode("a=b="), None);
        assert_eq!(base64_decode("aGVsbG8"), Some(b"hello".to_vec()));
        // A huge pattern must not be compiled/cached unbounded.
        assert!(cached_regex(&"a".repeat(100_000)).is_err());
    }
}
