use super::*;

/// Options for pulling a chart from an OCI registry.
#[derive(Debug, Clone, Default)]
pub struct OciOpts {
    /// Chart version/tag (`--version`); overrides a `:tag` in the ref.
    pub version: Option<String>,
    /// Use plain HTTP instead of HTTPS (`--plain-http`); localhost
    /// registries default to HTTP like upstream Helm.
    pub plain_http: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    /// `--devel`: prerelease tags eligible for --version ranges.
    pub devel: bool,
    /// `--ca-file/--cert-file/--key-file/--insecure-skip-tls-verify`.
    pub tls: crate::http_client::TlsOptions,
}

/// Registry authority normalization (#149): Docker Hub aliases
/// map to the real registry host, like upstream Helm/ORAS.
pub(crate) fn oci_registry_host(host: &str) -> String {
    match oci_normalize_host(host).as_deref() {
        Some("docker.io" | "index.docker.io" | "registry.docker.io") => {
            "registry-1.docker.io".to_string()
        }
        _ => host.to_string(),
    }
}

pub(crate) struct OciRef {
    pub(crate) host: String,
    pub(crate) repository: String,
    pub(crate) reference: Option<String>, // tag or sha256:digest
}

/// A tag (`v1.2.3`, max 128 chars) or `sha256:<64 hex>` digest.
/// Both are interpolated into credentialed request paths, so
/// traversal/query shapes are refused outright.
pub(crate) fn oci_validate_reference(reference: &str) -> Result<()> {
    if let Some(hex) = reference.strip_prefix("sha256:") {
        if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(());
        }
        bail!("Error: invalid OCI digest reference: {reference}");
    }
    let valid = !reference.is_empty()
        && reference.len() <= 128
        && reference
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && reference
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !valid {
        bail!("Error: invalid OCI tag reference: {reference}");
    }
    Ok(())
}

pub(crate) fn oci_validate_repository(repository: &str) -> Result<()> {
    // Each component: lowercase alnum start/end, `._-` inside.
    // Empty/`.`/`..` components would steer the credentialed
    // /v2/<repo>/... request to another path on the registry.
    let valid = !repository.is_empty()
        && repository.split('/').all(|component| {
            !component.is_empty()
                && component
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
                && component
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && component
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        });
    if !valid {
        bail!("Error: invalid OCI repository: {repository}");
    }
    Ok(())
}

pub(crate) fn oci_validate_host_port(host: &str) -> Result<()> {
    let Some(normalized) = oci_normalize_host(host) else {
        bail!("Error: invalid OCI registry host: {host}");
    };
    let port = if let Some(rest) = host.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            bail!("Error: invalid OCI registry host: {host}");
        };
        if inside.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("Error: invalid OCI registry host: {host}");
        }
        after.strip_prefix(':')
    } else {
        host.split_once(':').map(|(_, port)| port)
    };
    if let Some(port) = port
        && port.parse::<u16>().map(|p| p == 0).unwrap_or(true)
    {
        bail!("Error: invalid OCI registry port: {host}");
    }
    if normalized
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || ".-_:".contains(c)))
    {
        bail!("Error: invalid OCI registry host: {host}");
    }
    // Hostname labels: no empty labels (`a..b`) or leading/
    // trailing hyphens, which resolvers/TLS treat inconsistently.
    if normalized.parse::<std::net::IpAddr>().is_err()
        && normalized
            .split('.')
            .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        bail!("Error: invalid OCI registry host: {host}");
    }
    Ok(())
}

pub(crate) fn parse_oci_ref(chart_ref: &str) -> Result<OciRef> {
    let rest = chart_ref
        .strip_prefix("oci://")
        .ok_or_else(|| anyhow::anyhow!("Error: not an OCI reference: {chart_ref}"))?;
    let (host, path) = rest
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("Error: invalid OCI reference: {chart_ref}"))?;
    if host.is_empty() || path.is_empty() {
        bail!("Error: invalid OCI reference: {chart_ref}");
    }
    oci_validate_host_port(host)?;
    // Digest form: repo@sha256:<hex>
    let (repository, reference) = if let Some((repo, digest)) = path.split_once('@') {
        (repo.to_string(), Some(digest.to_string()))
    } else {
        // Tag form: repo:tag — the colon must be after the last
        // slash so a registry port is not mistaken for a tag.
        match path.rfind(':') {
            Some(idx) if idx > path.rfind('/').unwrap_or(0) => {
                (path[..idx].to_string(), Some(path[idx + 1..].to_string()))
            }
            _ => (path.to_string(), None),
        }
    };
    oci_validate_repository(&repository)?;
    if let Some(reference) = &reference {
        oci_validate_reference(reference)?;
    }
    Ok(OciRef {
        host: host.to_string(),
        repository,
        reference,
    })
}

pub(crate) type HttpResponse = crate::http_client::Response;

/// Normalized host from a URL authority or bare `host[:port]`:
/// lowercased, brackets/port/trailing dot stripped. `None` for
/// userinfo (`@`), percent-encoding, or malformed authorities —
/// all classic SSRF-filter bypass shapes (#70).
pub(crate) fn oci_normalize_host(authority: &str) -> Option<String> {
    if authority.is_empty() || authority.contains(['@', '%', '\\', ' ', '\t', '\r', '\n', '\0']) {
        return None;
    }
    let host = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: [::1] or [::1]:5000
        let (inside, after) = rest.split_once(']')?;
        if !after.is_empty() && !after.starts_with(':') {
            return None;
        }
        inside
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

pub(crate) fn oci_url_host(url: &str) -> Option<String> {
    let authority = url.split("://").nth(1)?;
    let authority = authority.split(['/', '?', '#']).next().unwrap_or("");
    oci_normalize_host(authority)
}

/// Parse a host as an IP the way inet_aton would, including
/// non-dotted-decimal IPv4 forms: single integer (`2130706433`),
/// hex (`0x7f000001`), octal (`0177.0.0.1`), shorthand (`127.1`,
/// `0`) (#80). `None` for ordinary hostnames.
pub(crate) fn oci_host_ip(host: &str) -> Option<std::net::IpAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        // Mapped/compatible/translated/NAT64 forms classify as
        // the embedded IPv4 (`[::127.0.0.1]` reaches loopback).
        return Some(crate::http_client::normalize_ip(ip));
    }
    // inet_aton forms: 1-4 dot-separated numeric parts, each decimal,
    // octal (leading 0), or hex (0x). All parts must be numeric, so
    // `123.example.com` is a hostname, not an address.
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let mut values = Vec::new();
    for part in &parts {
        let value = if part.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")) {
            let hex = &part[2..];
            u64::from_str_radix(hex, 16).ok()?
        } else if part.len() > 1 && part.starts_with('0') {
            if !part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            u64::from_str_radix(part, 8).ok()?
        } else {
            if !part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()?
        };
        values.push(value);
    }
    let n = values.len();
    // Leading parts are single octets; the last part fills the rest.
    if values[..n - 1].iter().any(|v| *v > 0xff) {
        return None;
    }
    let last_bits = 8 * (5 - n) as u32;
    if values[n - 1] >= (1u64 << last_bits) {
        return None;
    }
    let mut addr: u32 = values[n - 1] as u32;
    for (i, v) in values[..n - 1].iter().enumerate() {
        addr |= (*v as u32) << (24 - 8 * i);
    }
    Some(std::net::IpAddr::V4(std::net::Ipv4Addr::from(addr)))
}

/// True for inet_aton IPv4 forms that are not strict dotted-decimal
/// (`2130706433`, `0x7f000001`, `0177.0.0.1`, `127.1`, `0`): curl
/// connects to the address while naive parsers see a hostname (#80).
pub(crate) fn oci_host_is_nonstandard_numeric(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_err()
        && matches!(oci_host_ip(host), Some(std::net::IpAddr::V4(_)))
}

/// Link-local / cloud-metadata hosts: blocked even under
/// `plain_http`, so a server-supplied realm/redirect cannot reach
/// IMDS from a local-registry session (#80).
pub(crate) fn oci_host_is_metadata(host: &str) -> bool {
    // Shared classifier with the HTTP layer (names incl.
    // metadata.goog, link-local, fd00:ec2::254, Alibaba
    // 100.100.100.200); oci_host_ip additionally decodes
    // inet_aton forms the shared host parser rejects (#109).
    crate::http_client::host_is_metadata(host)
        || oci_host_ip(host).is_some_and(crate::http_client::ip_is_metadata)
}

/// Loopback / link-local / cloud-metadata hosts that must never be
/// reached via a server-supplied OCI URL (realm, redirect) (#70).
pub(crate) fn oci_host_is_internal(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || oci_host_is_metadata(host) {
        return true;
    }
    // Shared classifier with the HTTP layer (loopback/private/
    // link-local/CGNAT/ULA/reserved/embedded-IPv4 forms).
    oci_host_ip(host).is_some_and(crate::http_client::ip_is_internal)
}

pub(crate) fn oci_validate_url(url: &str, plain_http: bool) -> Result<()> {
    if url.contains(['\r', '\n', '\0', ' ', '\t', '\\']) {
        bail!("Error: refusing malformed OCI URL");
    }
    let lower = url.to_ascii_lowercase();
    let ok = if plain_http {
        lower.starts_with("https://") || lower.starts_with("http://")
    } else {
        lower.starts_with("https://")
    };
    if !ok {
        bail!(
            "Error: refusing non-HTTPS OCI URL: {}",
            crate::util::redact_url(url)
        );
    }
    let Some(host) = oci_url_host(url) else {
        bail!(
            "Error: refusing OCI URL with malformed/userinfo host: {}",
            crate::util::redact_url(url)
        );
    };
    // #80: reject inet_aton shorthand/hex/octal IPv4 outright.
    if oci_host_is_nonstandard_numeric(&host) {
        bail!("Error: refusing OCI URL with nonstandard numeric host: {host}");
    }
    // #80: IMDS/link-local blocked even under plain_http.
    if oci_host_is_metadata(&host) {
        bail!("Error: refusing OCI URL to metadata host: {host}");
    }
    // Block obvious SSRF targets unless plain_http (local registry).
    if !plain_http && oci_host_is_internal(&host) {
        bail!("Error: refusing OCI URL to internal host: {host}");
    }
    Ok(())
}

/// May registry Basic credentials be sent to this token realm?
/// Only the registry host itself or a sibling under the same
/// registrable domain (registry-1.docker.io -> auth.docker.io).
/// Anything else gets an anonymous token request (#70).
/// Explicit or scheme-default port of a URL / host[:port].
pub(crate) fn oci_authority_port(authority: &str, default: u16) -> Option<u16> {
    let port = if let Some(rest) = authority.strip_prefix('[') {
        let (_, after) = rest.split_once(']')?;
        after.strip_prefix(':')
    } else {
        authority.split_once(':').map(|(_, port)| port)
    };
    match port {
        Some(port) => port.parse().ok().filter(|p| *p != 0),
        None => Some(default),
    }
}
