use super::*;

/// Private-DNS vetting for a redirect hop: always when the caller
/// asked, and for any hop that leaves the initial origin (a
/// hostname resolving to loopback/LAN is SSRF even though it is
/// not a literal internal host).
pub(crate) fn redirect_needs_private_vet(
    initial: &Parsed,
    next: &Parsed,
    caller_block: bool,
) -> bool {
    caller_block || next.origin() != initial.origin()
}

impl Parsed {
    /// (scheme, host, port): the origin identity redirects,
    /// TLS overrides, and pool reuse are scoped to.
    pub(crate) fn origin(&self) -> (bool, &str, u16) {
        (self.https, &self.host, self.port)
    }
}

pub(crate) struct Parsed {
    pub(crate) https: bool,
    pub(crate) host: String, // normalized: lowercase, no brackets/trailing dot
    pub(crate) authority: String, // as written, for Host/CONNECT (brackets kept)
    pub(crate) port: u16,
    pub(crate) path_and_query: String,
}

pub(crate) fn parse_url(url: &str, allow_http: bool) -> Result<Parsed> {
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

pub(crate) fn normalize_host(host: &str) -> Option<String> {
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
pub(crate) fn host_is_nonstandard_numeric(host: &str) -> bool {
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
                    .or_else(|| p.strip_prefix("0X"))
                    .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit())))
    })
}

pub(crate) fn host_ip(host: &str) -> Option<IpAddr> {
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

pub(crate) fn ip_is_metadata(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        // Link-local (169.254.169.254 IMDS, 169.254.170.2 ECS)
        // plus Alibaba Cloud's 100.100.100.200 metadata address.
        IpAddr::V4(v4) => v4.is_link_local() || v4.octets() == [100, 100, 100, 200],
        IpAddr::V6(v6) => {
            (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6 == "fd00:ec2::254".parse::<std::net::Ipv6Addr>().unwrap()
        }
    }
}

pub(crate) fn host_is_metadata(host: &str) -> bool {
    // Normalize defensively: callers include proxy parsing,
    // where `METADATA.GOOGLE.INTERNAL.` must not slip past
    // (#109). Short names resolve to the metadata service
    // through the cloud search domains (GCP `metadata`, EC2
    // `instance-data`); `metadata.goog` is GCP's alias.
    let Some(host) = normalize_host(host) else {
        return false;
    };
    matches!(
        host.as_str(),
        "metadata.google.internal" | "metadata.goog" | "metadata" | "instance-data"
    ) || host_ip(&host).is_some_and(ip_is_metadata)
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
                || v4.is_multicast() // 224.0.0.0/4
                || o[0] >= 240 // reserved 240/4
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || (seg[0] & 0xffc0) == 0xfe80 // link-local
                || (seg[0] & 0xff00) == 0xff00 // multicast ff00::/8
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

pub(crate) fn host_is_internal(host: &str) -> bool {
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
pub(crate) fn normalize_path(path: &str) -> String {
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
