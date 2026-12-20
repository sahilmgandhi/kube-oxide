use super::*;

// ---- proxy environment (curl semantics) ----

pub(crate) struct Proxy {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) basic_auth: Option<String>, // base64 user:pass
    /// Set for proxy schemes we cannot speak (https/socks):
    /// fail loudly instead of silently connecting directly.
    pub(crate) unsupported: Option<String>,
}

pub(crate) fn env_first(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))
}

pub(crate) fn no_proxy_matches(host: &str, port: u16) -> bool {
    let Some(list) = env_first(&["NO_PROXY", "no_proxy"]) else {
        return false;
    };
    no_proxy_list_matches(&list, host, port)
}

pub(crate) fn no_proxy_list_matches(list: &str, host: &str, port: u16) -> bool {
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

pub(crate) fn proxy_for(parsed: &Parsed) -> Result<Option<Proxy>> {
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

pub(crate) fn parse_proxy(raw: &str) -> Option<Proxy> {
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

pub(crate) fn percent_decode(value: &str) -> String {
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
