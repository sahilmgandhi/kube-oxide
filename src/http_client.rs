// SPDX-License-Identifier: Apache-2.0
//! Shared in-process HTTP(S) GET client (#83), replacing the
//! `curl` shell-outs for Helm repo/chart downloads, OCI registry
//! pulls, and Krew plugin downloads.
//!
//! hyper (HTTP/1.1) over tokio-rustls, so TLS uses the same
//! crypto provider as the Kubernetes client (`ring`, or the
//! AWS-LC FIPS module in `fips` builds) and the system root
//! store. Proxy environment (`HTTP_PROXY`/`HTTPS_PROXY`/
//! `ALL_PROXY`, `NO_PROXY`) is honored like curl: CONNECT
//! tunnels for HTTPS, absolute-form for plain HTTP.
//!
//! Callers keep their own stricter validation (OCI SSRF rules in
//! `helm::oci`); this layer additionally refuses userinfo URLs,
//! nonstandard numeric hosts, cloud-metadata hosts, HTTPS ->
//! HTTP redirect downgrades (unless the caller allowed plain
//! HTTP from the start), and public -> internal redirects, and
//! caps response size while streaming.

use anyhow::{Result, bail};
use http::Uri;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Response {
    pub(crate) fn header(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Options {
    pub(crate) max_bytes: u64,
    pub(crate) timeout: Duration,
    /// Allow plain `http://` (initial URL and redirects). When
    /// false, only HTTPS is accepted, redirects included.
    pub(crate) allow_http: bool,
    /// Refuse DNS answers in loopback/private/link-local space.
    /// Vetted locally even when a proxy would resolve remotely,
    /// so a proxy cannot be used to reach internal addresses.
    /// Used by OCI pulls outside `--plain-http` local registries.
    pub(crate) block_private_dns: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_bytes: 100 * 1024 * 1024,
            timeout: Duration::from_secs(120),
            allow_http: false,
            block_private_dns: false,
        }
    }
}

/// Per-request TLS overrides (`helm registry login --insecure /
/// --ca-file / --cert-file / --key-file`). Kept out of `Options`
/// so existing callers' struct literals do not change; pass via
/// `get_with_tls`. PEM bytes are validated by
/// `validate_tls_options` before any network use, and the key
/// material is never logged or included in errors.
#[derive(Clone, Default)]
pub(crate) struct TlsOptions {
    /// Skip server certificate verification (upstream
    /// `--insecure`): the connection is still encrypted, but the
    /// peer is unauthenticated.
    pub(crate) insecure: bool,
    /// PEM CA bundle replacing the system roots (upstream
    /// `--ca-file` sets a custom root pool).
    pub(crate) ca_pem: Option<Vec<u8>>,
    /// PEM client certificate chain for mTLS (`--cert-file`).
    pub(crate) cert_pem: Option<Vec<u8>>,
    /// PEM client private key for mTLS (`--key-file`).
    pub(crate) key_pem: Option<Vec<u8>>,
}

impl std::fmt::Debug for TlsOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsOptions")
            .field("insecure", &self.insecure)
            .field("ca_pem", &self.ca_pem.as_ref().map(|_| "<pem>"))
            .field("cert_pem", &self.cert_pem.as_ref().map(|_| "<pem>"))
            .field("key_pem", &self.key_pem.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl TlsOptions {
    pub(crate) fn is_default(&self) -> bool {
        !self.insecure && self.ca_pem.is_none() && self.cert_pem.is_none() && self.key_pem.is_none()
    }
}

/// One GET, redirects NOT followed (OCI handles 3xx itself so
/// credentials are never forwarded to a redirect target).
pub(crate) async fn get(url: &str, headers: &[(&str, &str)], opts: &Options) -> Result<Response> {
    get_with_tls(url, headers, opts, None).await
}

/// `get` with per-request TLS overrides (registry login).
pub(crate) async fn get_with_tls(
    url: &str,
    headers: &[(&str, &str)],
    opts: &Options,
    tls: Option<&TlsOptions>,
) -> Result<Response> {
    let redacted = crate::util::redact_url(url);
    tokio::time::timeout(opts.timeout, get_inner(url, headers, opts, tls))
        .await
        .map_err(|_| anyhow::anyhow!("Error: fetching {redacted}: timed out"))?
}

/// GET following up to 5 redirects. `Authorization` is stripped
/// when a redirect crosses hosts (curl behavior); scheme and
/// internal-host rules are re-checked on every hop.
pub(crate) async fn get_follow(
    url: &str,
    headers: &[(&str, &str)],
    opts: &Options,
) -> Result<Response> {
    let redacted = crate::util::redact_url(url);
    tokio::time::timeout(opts.timeout, async {
        let initial_parsed = parse_url(url, opts.allow_http)?;
        // Redirect hops away from the initial origin get private-
        // DNS vetting even when the caller allowed a private
        // initial origin (local repo/registry): the literal-host
        // check below cannot see a hostname that resolves to
        // loopback/LAN, and get_inner connects to the vetted
        // addresses so the name cannot rebind between check and
        // connect.
        let mut hop_opts = opts.clone();
        // Once a chain leaves the initial origin it stays vetted:
        // an external hop must not redirect back into the initial
        // internal origin at an arbitrary path.
        let mut left_initial_origin = false;
        let mut current = url.to_string();
        let mut current_headers: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        for _ in 0..=5 {
            let refs: Vec<(&str, &str)> = current_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let resp = get_inner(&current, &refs, &hop_opts, None).await?;
            if !(300..400).contains(&resp.status) {
                return Ok(resp);
            }
            let Some(location) = resp.header("location") else {
                return Ok(resp);
            };
            let next = resolve_redirect(&current, &location)?;
            let current_parsed = parse_url(&current, true)?;
            // Never follow an https -> http downgrade, even when
            // the caller allowed plain http for the initial URL:
            // the redirect target is server-chosen, and plaintext
            // manifests/charts are unauthenticated (#92).
            let next_parsed =
                parse_url(&next, opts.allow_http && !current_parsed.https).map_err(|e| {
                    if current_parsed.https && next.starts_with("http://") {
                        anyhow::anyhow!(
                            "Error: refusing https -> http redirect downgrade to {}",
                            crate::util::redact_url(&next)
                        )
                    } else {
                        e
                    }
                })?;
            // Internal targets are only ever the initial origin
            // itself (a plain-http local registry redirecting
            // within itself); a redirect to any other internal
            // host/port is SSRF, even from a loopback start.
            if host_is_internal(&next_parsed.host)
                && (left_initial_origin
                    || next_parsed.host != initial_parsed.host
                    || next_parsed.port != initial_parsed.port)
            {
                bail!(
                    "Error: refusing redirect to internal host: {}",
                    next_parsed.host
                );
            }
            if (next_parsed.https, &next_parsed.host, next_parsed.port)
                != (
                    initial_parsed.https,
                    &initial_parsed.host,
                    initial_parsed.port,
                )
            {
                left_initial_origin = true;
            }
            hop_opts.block_private_dns = left_initial_origin
                || redirect_needs_private_vet(
                    &initial_parsed,
                    &next_parsed,
                    opts.block_private_dns,
                );
            if (next_parsed.https, &next_parsed.host, next_parsed.port)
                != (
                    current_parsed.https,
                    &current_parsed.host,
                    current_parsed.port,
                )
            {
                // Cross-origin (incl. https->http downgrade and
                // port change): credentials must not follow.
                current_headers.retain(|(k, _)| {
                    ![
                        "authorization",
                        "cookie",
                        "x-api-key",
                        "api-key",
                        "x-auth-token",
                        "x-amz-security-token",
                    ]
                    .iter()
                    .any(|sensitive| k.eq_ignore_ascii_case(sensitive))
                });
            }
            current = next;
        }
        bail!("Error: too many redirects fetching {redacted}")
    })
    .await
    .map_err(|_| anyhow::anyhow!("Error: fetching {redacted}: timed out"))?
}

/// Private-DNS vetting for a redirect hop: always when the caller
/// asked, and for any hop that leaves the initial origin (a
/// hostname resolving to loopback/LAN is SSRF even though it is
/// not a literal internal host).
fn redirect_needs_private_vet(initial: &Parsed, next: &Parsed, caller_block: bool) -> bool {
    caller_block
        || (next.https, &next.host, next.port) != (initial.https, &initial.host, initial.port)
}

struct Parsed {
    https: bool,
    host: String,      // normalized: lowercase, no brackets/trailing dot
    authority: String, // as written, for Host/CONNECT (brackets kept)
    port: u16,
    path_and_query: String,
}

fn parse_url(url: &str, allow_http: bool) -> Result<Parsed> {
    let redacted = crate::util::redact_url(url);
    if url.contains(['\r', '\n', '\0', ' ', '\t', '\\']) {
        bail!("Error: refusing malformed URL");
    }
    let uri: Uri = url
        .parse()
        .map_err(|_| anyhow::anyhow!("Error: refusing malformed URL: {redacted}"))?;
    let https = match uri.scheme_str() {
        Some("https") => true,
        Some("http") if allow_http && crate::util::fips_http_allowed() => false,
        Some("http") if allow_http => bail!(
            "Error: refusing plain-HTTP URL in FIPS build \
             (set KUBE_OXIDE_FIPS_ALLOW_HTTP=1 to allow): {redacted}"
        ),
        Some("http") => bail!("Error: refusing non-HTTPS URL: {redacted}"),
        _ => bail!("Error: refusing URL without http(s) scheme: {redacted}"),
    };
    let authority = uri
        .authority()
        .ok_or_else(|| anyhow::anyhow!("Error: URL has no host: {redacted}"))?;
    if authority.as_str().contains('@') {
        bail!("Error: refusing URL with userinfo host: {redacted}");
    }
    let host = normalize_host(authority.host())
        .ok_or_else(|| anyhow::anyhow!("Error: refusing malformed host in URL: {redacted}"))?;
    if host_is_nonstandard_numeric(&host) {
        bail!("Error: refusing URL with nonstandard numeric host: {host}");
    }
    if host_is_metadata(&host) {
        bail!("Error: refusing URL to metadata host: {host}");
    }
    if authority.port_u16() == Some(0) {
        bail!("Error: refusing URL with port 0: {redacted}");
    }
    Ok(Parsed {
        https,
        host,
        authority: authority.as_str().to_string(),
        port: authority.port_u16().unwrap_or(if https { 443 } else { 80 }),
        path_and_query: uri
            .path_and_query()
            .map(|pq| pq.as_str().to_string())
            .filter(|pq| !pq.is_empty())
            .unwrap_or_else(|| "/".to_string()),
    })
}

fn normalize_host(host: &str) -> Option<String> {
    if host.is_empty() || host.contains(['%', '\\', ' ', '\t', '\r', '\n', '\0']) {
        return None;
    }
    // http::uri::Authority::host() keeps IPv6 brackets
    // (`[fd00:ec2::254]`); strip a matched pair so IP
    // classification, DNS, TLS SNI, and NO_PROXY see the bare
    // address. Stray brackets are malformed, never a hostname.
    let host = if let Some(inner) = host.strip_prefix('[') {
        let inner = inner.strip_suffix(']')?;
        // Bracketed form is only valid for an IPv6 literal
        // (zone ids contain `%`, already refused above).
        inner.parse::<std::net::Ipv6Addr>().ok()?;
        inner
    } else if host.contains(['[', ']']) {
        return None;
    } else {
        host
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// inet_aton shorthand/hex/octal IPv4 (`2130706433`, `0x7f000001`,
/// `0177.0.0.1`, `127.1`): resolvers connect to the address
/// while naive parsers see a hostname (#80).
fn host_is_nonstandard_numeric(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 {
        return false;
    }
    // All-numeric (decimal/octal/hex) labels => an inet_aton form.
    parts.iter().all(|p| {
        !p.is_empty()
            && (p.chars().all(|c| c.is_ascii_digit())
                || p.strip_prefix("0x")
                    .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit())))
    })
}

fn host_ip(host: &str) -> Option<IpAddr> {
    host.parse::<IpAddr>().ok().map(normalize_ip)
}

/// IPv4-mapped (`::ffff:127.0.0.1`), deprecated IPv4-compatible
/// (`::127.0.0.1`), IPv4-translated (`::ffff:0:127.0.0.1`), and
/// NAT64 well-known-prefix (`64:ff9b::a9fe:a9fe`) addresses reach
/// the embedded IPv4 when connected to (directly or through a
/// NAT64 gateway), so classify them as that IPv4. DNS answers get
/// the same treatment as literal hosts.
pub(crate) fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            let seg = v6.segments();
            let embedded =
                (seg[..6] == [0; 6] && v6 != std::net::Ipv6Addr::LOCALHOST && !v6.is_unspecified())
                    || seg[..6] == [0, 0, 0, 0, 0xffff, 0]
                    || seg[..6] == [0x0064, 0xff9b, 0, 0, 0, 0];
            if embedded {
                return IpAddr::V4(std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    seg[6] as u8,
                    (seg[7] >> 8) as u8,
                    seg[7] as u8,
                ));
            }
            // 6to4 (`2002:<ipv4>::/48`) routes through a relay to
            // the embedded IPv4.
            if seg[0] == 0x2002 {
                return IpAddr::V4(std::net::Ipv4Addr::new(
                    (seg[1] >> 8) as u8,
                    seg[1] as u8,
                    (seg[2] >> 8) as u8,
                    seg[2] as u8,
                ));
            }
            IpAddr::V6(v6)
        }
        v4 => v4,
    }
}

fn ip_is_metadata(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => {
            (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6 == "fd00:ec2::254".parse::<std::net::Ipv6Addr>().unwrap()
        }
    }
}

fn host_is_metadata(host: &str) -> bool {
    // Short names resolve to the metadata service through the
    // cloud search domains (GCP `metadata`, EC2 `instance-data`).
    matches!(
        host,
        "metadata.google.internal" | "metadata" | "instance-data"
    ) || host_ip(host).is_some_and(ip_is_metadata)
}

pub(crate) fn ip_is_internal(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_unspecified()
                || o[0] == 0 // 0.0.0.0/8 "this host"
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT 100.64/10
                || (o[0] == 198 && (18..20).contains(&o[1])) // benchmarking 198.18/15
                || o[..3] == [192, 0, 0] // IETF special-purpose 192.0.0.0/24
                || o[0] >= 240 // reserved 240/4
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || (seg[0] & 0xffc0) == 0xfe80 // link-local
                || (seg[0] & 0xfe00) == 0xfc00 // unique-local
                || (seg[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
                || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation
                || seg[..4] == [0x0100, 0, 0, 0] // discard-only 100::/64
                || seg[..3] == [0x2001, 0x0002, 0] // benchmarking 2001:2::/48
                || seg[..3] == [0x0064, 0xff9b, 0x0001] // local-use NAT64 64:ff9b:1::/48
                || seg[..2] == [0x2001, 0] // Teredo 2001::/32 (tunnel endpoint)
                || (seg[0] == 0x2001 && (seg[1] & 0xfff0) == 0x0020) // ORCHIDv2 2001:20::/28
        }
    }
}

fn host_is_internal(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host_is_metadata(host)
        || host_ip(host).is_some_and(ip_is_internal)
}

pub(crate) fn resolve_redirect(current: &str, location: &str) -> Result<String> {
    // Fragments are client-side only and never sent on the wire.
    let location = location.trim().split('#').next().unwrap_or("");
    // Absolute URI only when it starts with a scheme; a relative
    // reference may contain "://" in its query.
    let has_scheme = location.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    if has_scheme {
        return Ok(location.to_string());
    }
    let parsed = parse_url(current, true)?;
    let scheme = if parsed.https { "https" } else { "http" };
    if let Some(rest) = location.strip_prefix("//") {
        return Ok(format!("{scheme}://{rest}"));
    }
    let (loc_path, loc_query) = match location.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (location, None),
    };
    let current_path = parsed.path_and_query.split('?').next().unwrap_or("/");
    let merged = if loc_path.is_empty() {
        current_path.to_string()
    } else if loc_path.starts_with('/') {
        loc_path.to_string()
    } else {
        let dir = current_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        format!("{dir}/{loc_path}")
    };
    let mut url = format!("{scheme}://{}{}", parsed.authority, normalize_path(&merged));
    if let Some(query) = loc_query {
        url.push('?');
        url.push_str(query);
    } else if loc_path.is_empty() && parsed.path_and_query.contains('?') {
        // Empty reference keeps the current query.
        url.push_str(&parsed.path_and_query[parsed.path_and_query.find('?').unwrap()..]);
    }
    Ok(url)
}

/// RFC 3986 dot-segment removal for a merged redirect path.
fn normalize_path(path: &str) -> String {
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut out = format!("/{}", parts.join("/"));
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

// ---- proxy environment (curl semantics) ----

struct Proxy {
    host: String,
    port: u16,
    basic_auth: Option<String>, // base64 user:pass
    /// Set for proxy schemes we cannot speak (https/socks):
    /// fail loudly instead of silently connecting directly.
    unsupported: Option<String>,
}

fn env_first(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))
}

fn no_proxy_matches(host: &str, port: u16) -> bool {
    let Some(list) = env_first(&["NO_PROXY", "no_proxy"]) else {
        return false;
    };
    no_proxy_list_matches(&list, host, port)
}

fn no_proxy_list_matches(list: &str, host: &str, port: u16) -> bool {
    list.split(',').any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            return false;
        }
        if entry == "*" {
            return true;
        }
        // CIDR entries (curl supports them): a LAN range the user
        // exempted must not be sent to the proxy after all.
        if let Some((network, prefix)) = entry.split_once('/')
            && let (Ok(network), Ok(prefix), Some(host_ip)) = (
                network.trim_matches(['[', ']']).parse::<IpAddr>(),
                prefix.parse::<u32>(),
                host_ip(host),
            )
        {
            let (network, host_ip) = (normalize_ip(network), host_ip);
            return match (network, host_ip) {
                (IpAddr::V4(net), IpAddr::V4(ip)) if prefix <= 32 => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u32::MAX << (32 - prefix)
                    };
                    u32::from(net) & mask == u32::from(ip) & mask
                }
                (IpAddr::V6(net), IpAddr::V6(ip)) if prefix <= 128 => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u128::MAX << (128 - prefix)
                    };
                    u128::from(net) & mask == u128::from(ip) & mask
                }
                _ => false,
            };
        }
        let (entry_host, entry_port) = match entry.rsplit_once(':') {
            // host:port (but not a bare IPv6 literal)
            Some((h, p)) if !h.contains(':') || h.starts_with('[') => (
                h.trim_matches(['[', ']']).to_string(),
                p.parse::<u16>().ok(),
            ),
            _ => (entry.trim_matches(['[', ']']).to_string(), None),
        };
        if entry_port.is_some_and(|p| p != port) {
            return false;
        }
        let entry_host = entry_host.trim_start_matches('.').trim_end_matches('.');
        host == entry_host || host.ends_with(&format!(".{entry_host}"))
    })
}

fn proxy_for(parsed: &Parsed) -> Result<Option<Proxy>> {
    if no_proxy_matches(&parsed.host, parsed.port) {
        return Ok(None);
    }
    let raw = if parsed.https {
        env_first(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"])
    } else {
        env_first(&["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"])
    };
    match raw {
        // A set-but-unparseable proxy must not silently fall back
        // to a direct connection the user did not ask for.
        Some(raw) => {
            let proxy = parse_proxy(&raw)
                .ok_or_else(|| anyhow::anyhow!("Error: invalid proxy in environment"))?;
            // A metadata/link-local proxy address is never a real
            // proxy; connecting to it is the SSRF (#91 IPv6 IMDS).
            if host_is_metadata(&proxy.host) {
                bail!("Error: refusing proxy to metadata host: {}", proxy.host);
            }
            Ok(Some(proxy))
        }
        None => Ok(None),
    }
}

fn parse_proxy(raw: &str) -> Option<Proxy> {
    let raw = raw.trim();
    let (rest, unsupported) = match raw.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (rest, None),
        Some((scheme, rest)) => (rest, Some(scheme.to_ascii_lowercase())),
        None => (raw, None),
    };
    let authority = rest.split('/').next().unwrap_or("");
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((user, hp)) => (Some(user), hp),
        None => (None, authority),
    };
    let (host, port) = if let Some(bracketed) = hostport.strip_prefix('[') {
        let (inside, after) = bracketed.split_once(']')?;
        let port = if after.is_empty() {
            8080
        } else {
            after.strip_prefix(':')?.parse().ok()?
        };
        (inside.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()?),
            None => (hostport.to_string(), 8080),
        }
    };
    // A malformed proxy must fail loudly (proxy_for turns None
    // into an error), not silently connect somewhere unintended:
    // bare IPv6 without brackets, whitespace/control, or port 0.
    if host.is_empty()
        || port == 0
        || host.contains([' ', '\t', '\r', '\n', '\0', '@', '/', '?', '#'])
        || (!hostport.starts_with('[') && host.contains(':'))
    {
        return None;
    }
    let basic_auth =
        userinfo.map(|user| crate::util::base64_encode(percent_decode(user).as_bytes()));
    Some(Proxy {
        host,
        port,
        basic_auth,
        unsupported,
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&value[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

// ---- transport ----

fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    static CONFIG: std::sync::OnceLock<std::result::Result<Arc<rustls::ClientConfig>, String>> =
        std::sync::OnceLock::new();
    CONFIG
        .get_or_init(|| {
            crate::crypto::install_crypto_provider().map_err(|e| e.to_string())?;
            let mut roots = rustls::RootCertStore::empty();
            let native = rustls_native_certs::load_native_certs();
            for cert in native.certs {
                let _ = roots.add(cert);
            }
            if roots.is_empty() {
                return Err("no system root certificates found".to_string());
            }
            let mut config =
                rustls::ClientConfig::builder_with_provider(crate::crypto::crypto_provider())
                    .with_safe_default_protocol_versions()
                    .map_err(|e| e.to_string())?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Ok(Arc::new(config))
        })
        .clone()
        .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))
}

/// Extract DER bodies of PEM blocks with one of `labels`.
/// Hand-rolled (no pemfile dependency): strict base64 via
/// `util::base64_decode`, block count/size capped by the
/// caller's file-size cap. Error messages name the expected
/// label only, never file contents (key material).
fn pem_blocks(pem: &[u8], labels: &[&str], what: &str) -> Result<Vec<Vec<u8>>> {
    let text = std::str::from_utf8(pem)
        .map_err(|_| anyhow::anyhow!("Error: {what} file is not valid PEM (not UTF-8)"))?;
    if text.contains("ENCRYPTED PRIVATE KEY") || text.contains("Proc-Type: 4,ENCRYPTED") {
        bail!("Error: {what} file is encrypted; an unencrypted PEM is required");
    }
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        let after = &rest[start + "-----BEGIN ".len()..];
        let Some(label_end) = after.find("-----") else {
            bail!("Error: {what} file is not valid PEM");
        };
        let label = after[..label_end].trim();
        let body = &after[label_end + "-----".len()..];
        let end_marker = format!("-----END {label}-----");
        let Some(end) = body.find(&end_marker) else {
            bail!("Error: {what} file is not valid PEM (unterminated {label} block)");
        };
        if labels.contains(&label) {
            // Legacy PEM headers (Key: Value lines before the
            // base64) are not part of the DER body.
            let encoded: String = body[..end]
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.contains(':'))
                .collect();
            let der = crate::util::base64_decode(&encoded)
                .filter(|der| !der.is_empty())
                .ok_or_else(|| anyhow::anyhow!("Error: {what} file has invalid base64"))?;
            out.push(der);
            if out.len() > 64 {
                bail!("Error: {what} file has too many PEM blocks");
            }
        }
        rest = &body[end + end_marker.len()..];
    }
    if out.is_empty() {
        bail!(
            "Error: {what} file contains no {} PEM block",
            labels.join(" / ")
        );
    }
    Ok(out)
}

/// `--insecure` verifier: accepts any server certificate but
/// still checks the handshake signatures with the provider's
/// algorithms (rustls' documented dangerous-verifier shape), so
/// the peer must at least hold the key for the cert it presents.
#[derive(Debug)]
struct InsecureVerifier(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for InsecureVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Build (and thereby validate) the client config for `tls`.
/// Callers run this before any network I/O so a bad CA/cert/key
/// file fails fast with a clear error.
pub(crate) fn validate_tls_options(tls: &TlsOptions) -> Result<()> {
    tls_config_for(Some(tls)).map(|_| ())
}

fn tls_config_for(tls: Option<&TlsOptions>) -> Result<Arc<rustls::ClientConfig>> {
    let Some(tls) = tls.filter(|tls| !tls.is_default()) else {
        return tls_config();
    };
    crate::crypto::install_crypto_provider()
        .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))?;
    let provider = crate::crypto::crypto_provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))?;
    // A given CA file is parsed/validated even when --insecure
    // makes it unused, so a bad file fails fast either way.
    let ca_certs = match &tls.ca_pem {
        Some(ca_pem) => Some(pem_blocks(ca_pem, &["CERTIFICATE"], "--ca-file")?),
        None => None,
    };
    let builder = if tls.insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(InsecureVerifier(provider)))
    } else if let Some(ca_certs) = ca_certs {
        // Upstream --ca-file installs a custom root pool
        // (replacing system roots for this connection).
        let mut roots = rustls::RootCertStore::empty();
        for der in ca_certs {
            roots
                .add(rustls::pki_types::CertificateDer::from(der))
                .map_err(|_| anyhow::anyhow!("Error: --ca-file contains an invalid certificate"))?;
        }
        if roots.is_empty() {
            bail!("Error: --ca-file contains no usable CA certificates");
        }
        builder.with_root_certificates(roots)
    } else {
        // mTLS without a custom CA: system roots, as default.
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls_native_certs::load_native_certs().certs {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            bail!("Error: TLS setup: no system root certificates found");
        }
        builder.with_root_certificates(roots)
    };
    let mut config = match (&tls.cert_pem, &tls.key_pem) {
        (Some(cert_pem), Some(key_pem)) => {
            let chain: Vec<rustls::pki_types::CertificateDer<'static>> =
                pem_blocks(cert_pem, &["CERTIFICATE"], "--cert-file")?
                    .into_iter()
                    .map(rustls::pki_types::CertificateDer::from)
                    .collect();
            let keys = pem_blocks(
                key_pem,
                &["PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"],
                "--key-file",
            )?;
            if keys.len() != 1 {
                bail!("Error: --key-file must contain exactly one private key");
            }
            let key = rustls::pki_types::PrivateKeyDer::try_from(keys.into_iter().next().unwrap())
                .map_err(|_| anyhow::anyhow!("Error: --key-file is not a supported private key"))?;
            builder.with_client_auth_cert(chain, key).map_err(|_| {
                anyhow::anyhow!(
                    "Error: --cert-file/--key-file do not form a usable client credential"
                )
            })?
        }
        (None, None) => builder.with_no_client_auth(),
        _ => bail!("Error: --cert-file and --key-file must be given together"),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Vet a host against the private-DNS block: literal internal
/// hosts are refused, and every DNS answer must be public.
/// Runs even when a proxy is configured — otherwise the proxy
/// resolves remotely and the block is bypassed entirely.
async fn vet_private_dns(parsed: &Parsed) -> Result<Vec<std::net::SocketAddr>> {
    vet_private_dns_via(parsed, false).await
}

async fn vet_private_dns_via(
    parsed: &Parsed,
    via_proxy: bool,
) -> Result<Vec<std::net::SocketAddr>> {
    if host_is_internal(&parsed.host) {
        bail!("Error: refusing {}: internal host", parsed.host);
    }
    let addrs: Vec<std::net::SocketAddr> =
        tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
            .await
            .map_err(|e| anyhow::anyhow!("Error: resolving {}: {e}", parsed.host))?
            .collect();
    if addrs.is_empty() {
        bail!("Error: resolving {}: no addresses", parsed.host);
    }
    // Fake-IP proxy DNS (Clash etc., and this VM) answers public
    // names from the 198.18.0.0/15 benchmarking range and the
    // proxy maps them back; that range holds no real services,
    // so it does not count as internal when proxying. Loopback/
    // private/link-local answers still block.
    let internal = |ip: IpAddr| {
        ip_is_internal(ip)
            && !(via_proxy
                && matches!(normalize_ip(ip), IpAddr::V4(v4)
                    if v4.octets()[0] == 198 && (18..20).contains(&v4.octets()[1])))
    };
    if addrs.iter().any(|a| internal(a.ip())) {
        bail!(
            "Error: refusing {}: resolves to an internal address",
            parsed.host
        );
    }
    Ok(addrs)
}

async fn connect_direct(parsed: &Parsed, opts: &Options) -> Result<TcpStream> {
    if opts.block_private_dns {
        // Resolve ourselves so a public name cannot rebind to an
        // internal address (and a literal internal address is
        // refused, not exempted); connect to a vetted address.
        let addrs = vet_private_dns(parsed).await?;
        let mut last_err = None;
        for addr in addrs {
            match TcpStream::connect(addr).await {
                Ok(stream) => return Ok(stream),
                Err(e) => last_err = Some(e),
            }
        }
        bail!(
            "Error: connecting to {}: {}",
            parsed.host,
            last_err.map(|e| e.to_string()).unwrap_or_default()
        );
    }
    TcpStream::connect((parsed.host.as_str(), parsed.port))
        .await
        .map_err(|e| anyhow::anyhow!("Error: connecting to {}: {e}", parsed.host))
}

async fn connect_proxy_tunnel(proxy: &Proxy, parsed: &Parsed) -> Result<TcpStream> {
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(|e| anyhow::anyhow!("Error: connecting to proxy {}: {e}", proxy.host))?;
    let target = format!("{}:{}", parsed.authority_host(), parsed.port);
    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(auth) = &proxy.basic_auth {
        request.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    // Read the CONNECT response head; a proxy must not send body
    // bytes before the tunnel is established.
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = find_subslice(&buf, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let status: u16 = head
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if status != 200 {
                bail!("Error: proxy CONNECT to {target} failed (HTTP {status})");
            }
            if buf.len() > end + 4 {
                bail!("Error: proxy sent unexpected bytes during CONNECT");
            }
            return Ok(stream);
        }
        if buf.len() > 64 * 1024 {
            bail!("Error: proxy CONNECT response too large");
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            bail!("Error: proxy closed connection during CONNECT");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

impl Parsed {
    fn authority_host(&self) -> String {
        // CONNECT target needs brackets for IPv6 literals.
        if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn get_inner(
    url: &str,
    headers: &[(&str, &str)],
    opts: &Options,
    tls: Option<&TlsOptions>,
) -> Result<Response> {
    let redacted = crate::util::redact_url(url);
    let parsed = parse_url(url, opts.allow_http)?;
    for (name, value) in headers {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
            || value.contains(['\r', '\n', '\0'])
            || [
                "host",
                "content-length",
                "transfer-encoding",
                "connection",
                "proxy-authorization",
            ]
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
        {
            bail!("Error: refusing request with malformed header");
        }
    }
    let proxy = proxy_for(&parsed)?;
    if opts.block_private_dns && proxy.is_some() {
        // The proxy would resolve remotely; vet locally first so
        // it cannot be steered to internal addresses.
        vet_private_dns_via(&parsed, true).await?;
    }
    if let Some(scheme) = proxy.as_ref().and_then(|p| p.unsupported.as_ref()) {
        bail!("Error: unsupported proxy scheme {scheme}:// (only http proxies)");
    }
    // Plain HTTP through a proxy uses absolute-form; everything
    // else is origin-form over a direct or CONNECT-tunneled stream.
    let absolute_form = proxy.is_some() && !parsed.https;
    let stream = match &proxy {
        Some(proxy) if parsed.https => connect_proxy_tunnel(proxy, &parsed).await?,
        Some(proxy) => TcpStream::connect((proxy.host.as_str(), proxy.port))
            .await
            .map_err(|e| anyhow::anyhow!("Error: connecting to proxy {}: {e}", proxy.host))?,
        None => connect_direct(&parsed, opts).await?,
    };

    let request_uri = if absolute_form {
        // Fragments are client-side only; never send one to a proxy.
        url.split('#').next().unwrap_or(url).to_string()
    } else {
        parsed.path_and_query.clone()
    };
    let mut builder = hyper::Request::builder()
        .method("GET")
        .uri(&request_uri)
        .header("host", &parsed.authority)
        .header(
            "user-agent",
            format!("kube-oxide/{}", env!("CARGO_PKG_VERSION")),
        )
        .header("accept-encoding", "identity");
    if absolute_form && let Some(auth) = proxy.as_ref().and_then(|p| p.basic_auth.as_ref()) {
        builder = builder.header("proxy-authorization", format!("Basic {auth}"));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder
        .body(Full::new(Bytes::new()))
        .map_err(|e| anyhow::anyhow!("Error: building request for {redacted}: {e}"))?;

    let response = if parsed.https {
        let connector = tokio_rustls::TlsConnector::from(tls_config_for(tls)?);
        let server_name = rustls::pki_types::ServerName::try_from(parsed.host.clone())
            .map_err(|_| anyhow::anyhow!("Error: invalid TLS server name: {}", parsed.host))?;
        let tls = connector
            .connect(server_name, stream)
            .await
            .map_err(|e| anyhow::anyhow!("Error: TLS handshake with {}: {e}", parsed.host))?;
        send_request(TokioIo::new(tls), request, url).await?
    } else {
        send_request(TokioIo::new(stream), request, url).await?
    };

    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                String::from_utf8_lossy(v.as_bytes()).to_string(),
            )
        })
        .collect();
    let mut body = Vec::new();
    let mut incoming = response.into_body();
    while let Some(frame) = incoming.frame().await {
        let frame = frame.map_err(|e| anyhow::anyhow!("Error: reading {redacted}: {e}"))?;
        if let Ok(data) = frame.into_data() {
            if body.len() as u64 + data.len() as u64 > opts.max_bytes {
                bail!(
                    "Error: response from {redacted} exceeds {} bytes",
                    opts.max_bytes
                );
            }
            body.extend_from_slice(&data);
        }
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

async fn send_request<S>(
    io: TokioIo<S>,
    request: hyper::Request<Full<Bytes>>,
    url: &str,
) -> Result<hyper::Response<hyper::body::Incoming>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let redacted = crate::util::redact_url(url);
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| anyhow::anyhow!("Error: HTTP handshake for {redacted}: {e}"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    sender
        .send_request(request)
        .await
        .map_err(|e| anyhow::anyhow!("Error: fetching {redacted}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation() {
        assert!(parse_url("https://example.com/x", false).is_ok());
        assert!(parse_url("http://example.com/x", false).is_err());
        assert!(parse_url("http://127.0.0.1:5000/x", true).is_ok());
        assert!(parse_url("https://user@example.com/x", false).is_err());
        assert!(parse_url("https://2130706433/x", false).is_err());
        assert!(parse_url("https://0x7f000001/x", false).is_err());
        assert!(parse_url("https://169.254.169.254/latest", true).is_err());
        assert!(parse_url("https://metadata.google.internal/", true).is_err());
        assert!(parse_url("https://[::1]:5000/x", true).is_ok());
        // IPv6 literals arrive bracketed from Authority::host();
        // classification must see through the brackets (#91).
        assert_eq!(parse_url("https://[::1]:5000/x", true).unwrap().host, "::1");
        assert_eq!(
            parse_url("https://[::1]:5000/x", true)
                .unwrap()
                .authority_host(),
            "[::1]"
        );
        for url in [
            "http://[fd00:ec2::254]/latest",
            "http://[::ffff:169.254.169.254]/latest",
            "http://[fe80::1]/latest",
        ] {
            let err = parse_url(url, true).map(|_| ()).unwrap_err().to_string();
            assert!(err.contains("metadata host"), "{url}: {err}");
        }
        assert!(host_is_internal("::1"));
        assert!(host_is_internal("::ffff:127.0.0.1"));
        assert!(no_proxy_list_matches("[::1]:443", "::1", 443));
        assert!(no_proxy_list_matches("::1", "::1", 443));
        assert_eq!(
            parse_url("https://EXAMPLE.com./x", false).unwrap().host,
            "example.com"
        );
        // Uppercase 0X is still inet_aton hex (getaddrinfo parses
        // 0X7f000001 as 127.0.0.1).
        assert!(parse_url("https://0X7f000001/x", false).is_err());
        assert!(parse_url("https://0X7F.0.0.1/x", false).is_err());
        // IPv4-mapped IPv6 must classify as the embedded IPv4:
        // connecting to ::ffff:127.0.0.1 reaches loopback.
        assert!(ip_is_internal("::ffff:127.0.0.1".parse().unwrap()));
        assert!(ip_is_internal("::ffff:192.168.1.1".parse().unwrap()));
        assert!(ip_is_metadata("::ffff:169.254.169.254".parse().unwrap()));
        assert!(ip_is_internal("100.64.0.1".parse().unwrap())); // CGNAT
        assert!(ip_is_internal("fd00::1".parse().unwrap())); // ULA
        // Embedded-IPv4 forms reach the embedded address.
        assert!(ip_is_internal("::127.0.0.1".parse().unwrap()));
        assert!(ip_is_internal("::ffff:0:127.0.0.1".parse().unwrap()));
        assert!(ip_is_internal("64:ff9b::7f00:1".parse().unwrap())); // NAT64
        assert!(ip_is_metadata("64:ff9b::a9fe:a9fe".parse().unwrap()));
        assert!(ip_is_internal("64:ff9b:1::1".parse().unwrap()));
        assert!(!ip_is_internal("64:ff9b::808:808".parse().unwrap()));
        assert!(parse_url("https://metadata/latest", true).is_err());
        assert!(parse_url("http://instance-data/latest", true).is_err());
        assert!(parse_url("https://example.com:0/x", false).is_err());
        // 6to4 embeds the IPv4 in segments 1-2; Teredo/ORCHID are
        // tunnel/identifier space, and 192.0.0.0/24 is IETF
        // special-purpose (incl. NAT64 DNS64 well-known addresses).
        assert!(ip_is_internal("2002:7f00:1::1".parse().unwrap())); // 6to4 127.0.0.1
        assert!(ip_is_metadata("2002:a9fe:a9fe::1".parse().unwrap()));
        assert!(!ip_is_internal("2002:808:808::1".parse().unwrap())); // 6to4 8.8.8.8
        assert!(ip_is_internal("2001:0:4136:e378::1".parse().unwrap())); // Teredo
        assert!(ip_is_internal("2001:20::1".parse().unwrap())); // ORCHIDv2
        assert!(ip_is_internal("192.0.0.170".parse().unwrap()));
    }

    #[test]
    fn no_proxy_cidr_and_proxy_validation() {
        assert!(no_proxy_list_matches("10.0.0.0/8", "10.1.2.3", 443));
        assert!(!no_proxy_list_matches("10.0.0.0/8", "11.1.2.3", 443));
        assert!(no_proxy_list_matches("fd00::/8", "fd00::1", 443));
        assert!(no_proxy_list_matches(".example.com", "a.example.com", 443));
        assert!(!no_proxy_list_matches(
            "example.com:8443",
            "example.com",
            443
        ));
        assert!(parse_proxy("http://[::1]:bad").is_none());
        assert!(parse_proxy("http://::1").is_none());
        assert!(parse_proxy("http://proxy.example:0").is_none());
        assert!(parse_proxy("http://pro xy.example:3128").is_none());
        assert_eq!(parse_proxy("http://[::1]").unwrap().port, 8080);
        // Metadata proxy hosts are refused, IPv6 IMDS included (#91).
        assert!(host_is_metadata("fd00:ec2::254"));
        assert!(host_is_metadata("169.254.169.254"));
        assert!(!host_is_metadata("proxy.example"));
    }

    #[test]
    fn redirect_private_vet_decision() {
        let initial = parse_url("http://127.0.0.1:5000/index.yaml", true).unwrap();
        let same = parse_url("http://127.0.0.1:5000/chart.tgz", true).unwrap();
        let other_name = parse_url("http://evil.example/chart.tgz", true).unwrap();
        let other_port = parse_url("http://127.0.0.1:2375/version", true).unwrap();
        assert!(!redirect_needs_private_vet(&initial, &same, false));
        assert!(redirect_needs_private_vet(&initial, &other_name, false));
        assert!(redirect_needs_private_vet(&initial, &other_port, false));
        assert!(redirect_needs_private_vet(&initial, &same, true));
    }

    #[test]
    fn redirect_resolution() {
        assert_eq!(
            resolve_redirect("https://a.example/charts/index.yaml", "chart.tgz").unwrap(),
            "https://a.example/charts/chart.tgz"
        );
        assert_eq!(
            resolve_redirect("https://a.example/charts/index.yaml", "/x.tgz").unwrap(),
            "https://a.example/x.tgz"
        );
        assert_eq!(
            resolve_redirect("https://a.example/x", "//b.example/y").unwrap(),
            "https://b.example/y"
        );
        assert_eq!(
            resolve_redirect("https://a.example/x", "https://b.example/y").unwrap(),
            "https://b.example/y"
        );
        // A relative reference whose query contains "://" is not
        // an absolute URL.
        assert_eq!(
            resolve_redirect("https://a.example/dir/x", "y?next=https://b.example/").unwrap(),
            "https://a.example/dir/y?next=https://b.example/"
        );
        // Fragments are never sent to the server; dot segments
        // resolve against the current directory.
        assert_eq!(
            resolve_redirect("https://a.example/dir/x", "../y#frag").unwrap(),
            "https://a.example/y"
        );
        assert_eq!(
            resolve_redirect("https://a.example/dir/x?old=1", "?new=2").unwrap(),
            "https://a.example/dir/x?new=2"
        );
    }

    #[tokio::test]
    async fn redirect_to_other_loopback_port_refused() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Plain-http loopback start must not redirect to another
        // loopback service (SSRF), credentials or not.
        let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source_port = source.local_addr().unwrap().port();
        let source_task = tokio::spawn(async move {
            let (mut sock, _) = source.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            sock.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:2375/version\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        });
        let opts = Options {
            allow_http: true,
            ..Default::default()
        };
        let result = get_follow(
            &format!("http://127.0.0.1:{source_port}/start"),
            &[("Authorization", "Bearer secret")],
            &opts,
        )
        .await;
        assert!(result.is_err(), "{result:?}");
        source_task.await.unwrap();
    }

    #[tokio::test]
    async fn redirect_same_loopback_authority_ok() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            for response in [
                "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            ] {
                let (mut sock, _) = server.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await.unwrap();
                sock.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let opts = Options {
            allow_http: true,
            ..Default::default()
        };
        let resp = get_follow(&format!("http://127.0.0.1:{port}/start"), &[], &opts)
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn private_dns_vet_refuses_internal_literal() {
        // The vet runs before proxying too, so a proxy cannot be
        // used to reach internal addresses by name or literal.
        for url in [
            "https://127.0.0.1/x",
            "https://192.168.1.1/x",
            "https://localhost/x",
            "https://[::ffff:10.0.0.1]/x",
        ] {
            let parsed = parse_url(url, false).unwrap();
            let err = vet_private_dns(&parsed).await.unwrap_err().to_string();
            assert!(err.contains("internal host"), "{url}: {err}");
        }
    }

    #[test]
    fn tls_options_validation() {
        // Garbage CA / unpaired cert-key / encrypted key fail
        // before any network use, without echoing contents.
        let bad_ca = TlsOptions {
            ca_pem: Some(b"not a pem".to_vec()),
            ..Default::default()
        };
        assert!(validate_tls_options(&bad_ca).is_err());
        let unpaired = TlsOptions {
            cert_pem: Some(
                b"-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n".to_vec(),
            ),
            ..Default::default()
        };
        let err = validate_tls_options(&unpaired).unwrap_err().to_string();
        assert!(err.contains("together"), "{err}");
        let encrypted = TlsOptions {
            cert_pem: Some(b"-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n".to_vec()),
            key_pem: Some(
                b"-----BEGIN ENCRYPTED PRIVATE KEY-----\nAA==\n-----END ENCRYPTED PRIVATE KEY-----\n"
                    .to_vec(),
            ),
            ..Default::default()
        };
        assert!(
            validate_tls_options(&encrypted)
                .unwrap_err()
                .to_string()
                .contains("encrypted")
        );
        assert!(
            validate_tls_options(&TlsOptions {
                insecure: true,
                ..Default::default()
            })
            .is_ok()
        );
        // Debug never carries key material.
        let debug = format!("{:?}", encrypted);
        assert!(!debug.contains("AA=="), "{debug}");
    }

    #[tokio::test]
    async fn tls_custom_ca_insecure_and_mtls() {
        // Self-signed server cert for 127.0.0.1: default roots
        // refuse it, --ca-file (the cert itself) and --insecure
        // accept it, and a client cert/key pair validates.
        crate::crypto::install_crypto_provider().unwrap();
        let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        params.subject_alt_names = vec![rcgen::SanType::IpAddress("127.0.0.1".parse().unwrap())];
        let cert = params.self_signed(&key_pair).unwrap();
        let cert_pem = cert.pem().into_bytes();
        let key_pem = key_pair.serialize_pem().into_bytes();

        let server_config =
            rustls::ServerConfig::builder_with_provider(crate::crypto::crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![rustls::pki_types::CertificateDer::from(cert.der().to_vec())],
                    rustls::pki_types::PrivateKeyDer::try_from(key_pair.serialize_der()).unwrap(),
                )
                .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            // Three connections: default (handshake fails),
            // ca-file, insecure.
            for _ in 0..3 {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut tls) = acceptor.accept(stream).await {
                        let mut buf = [0u8; 4096];
                        let _ = tls.read(&mut buf).await;
                        let _ = tls
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                            )
                            .await;
                    }
                });
            }
        });
        let url = format!("https://127.0.0.1:{port}/v2/");
        let opts = Options {
            timeout: Duration::from_secs(10),
            ..Default::default()
        };
        assert!(get(&url, &[], &opts).await.is_err());
        let ca = TlsOptions {
            ca_pem: Some(cert_pem.clone()),
            ..Default::default()
        };
        let resp = get_with_tls(&url, &[], &opts, Some(&ca)).await.unwrap();
        assert_eq!(resp.status, 200);
        let insecure_mtls = TlsOptions {
            insecure: true,
            cert_pem: Some(cert_pem),
            key_pem: Some(key_pem),
            ..Default::default()
        };
        validate_tls_options(&insecure_mtls).unwrap();
        let resp = get_with_tls(&url, &[], &opts, Some(&insecure_mtls))
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        server.abort();
    }

    #[test]
    fn proxy_parsing() {
        let proxy = parse_proxy("http://user:p%40ss@proxy.example:3128").unwrap();
        assert_eq!(proxy.host, "proxy.example");
        assert_eq!(proxy.port, 3128);
        assert_eq!(
            proxy.basic_auth.as_deref(),
            Some(crate::util::base64_encode(b"user:p@ss").as_str())
        );
        let proxy = parse_proxy("proxy.example").unwrap();
        assert_eq!(proxy.port, 8080);
        assert!(proxy.basic_auth.is_none());
    }
}
