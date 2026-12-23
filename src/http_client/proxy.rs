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
        // exempted must not be sent to the proxy after all. A
        // malformed CIDR matches nothing (it must not fall
        // through to hostname matching, #109).
        if let Some((network, prefix)) = entry.split_once('/') {
            let parsed = (
                network.trim_matches(['[', ']']).parse::<IpAddr>(),
                prefix.parse::<u32>(),
                host_ip(host),
            );
            let (Ok(network), Ok(prefix), Some(host_ip)) = parsed else {
                return false;
            };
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
        // `[::1]`, `[::1]:8080`, bare `::1`, `example.com`,
        // `example.com:8080`. A malformed port (`example.com:x`,
        // `:0`, `:99999`) makes the entry match nothing (#109).
        let valid_port = |p: &str| p.parse::<u16>().ok().filter(|port| *port != 0);
        let (entry_host, entry_port) = if let Some(rest) = entry.strip_prefix('[') {
            let Some((inside, after)) = rest.split_once(']') else {
                return false;
            };
            let port = if after.is_empty() {
                None
            } else if let Some(p) = after.strip_prefix(':') {
                match valid_port(p) {
                    Some(port) => Some(port),
                    None => return false,
                }
            } else {
                return false;
            };
            (inside.to_string(), port)
        } else if entry.parse::<IpAddr>().is_ok() {
            (entry.clone(), None)
        } else if let Some((h, p)) = entry.rsplit_once(':') {
            if h.contains(':') {
                return false;
            }
            match valid_port(p) {
                Some(port) => (h.to_string(), Some(port)),
                None => return false,
            }
        } else {
            (entry.clone(), None)
        };
        if entry_port.is_some_and(|p| p != port) {
            return false;
        }
        let entry_host = entry_host.trim_start_matches('.').trim_end_matches('.');
        if entry_host.is_empty() {
            return false;
        }
        // IP entries match exactly (normalized); hostname suffix
        // matching must not let `1` exempt `127.0.0.1`.
        if let Ok(entry_ip) = entry_host.parse::<IpAddr>() {
            return host_ip(host) == Some(normalize_ip(entry_ip));
        }
        if host_ip(host).is_some() {
            return false;
        }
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
    // Normalize like target hosts and refuse inet_aton forms:
    // `0xa9fea9fe`, `METADATA.GOOGLE.INTERNAL`, and
    // `metadata.google.internal.` must not bypass the metadata
    // proxy check in proxy_for (#109).
    let host = normalize_host(&host)?;
    if host_is_nonstandard_numeric(&host) {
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
    // Decode from bytes, never slicing the &str: `%aé` in proxy
    // userinfo sliced inside the multibyte char and panicked (#111).
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decode_multibyte_after_percent_does_not_panic() {
        // #111 exact repro shape: HTTPS_PROXY userinfo `%aé`.
        assert_eq!(percent_decode("user:%aé"), "user:%aé");
        assert_eq!(percent_decode("user:p%40ss"), "user:p@ss");
        assert!(parse_proxy("http://user:%aé@127.0.0.1:8080").is_some());
    }

    #[test]
    fn proxy_metadata_bypasses_refused() {
        // #109 exact repros: hex inet_aton, uppercase, and
        // trailing-dot metadata proxy hosts.
        assert!(parse_proxy("http://0xa9fea9fe:80").is_none());
        assert!(parse_proxy("http://0XA9FEA9FE:80").is_none());
        for raw in [
            "http://METADATA.GOOGLE.INTERNAL:80",
            "http://metadata.google.internal.:80",
            "http://metadata.goog:80",
            "http://100.100.100.200:80",
        ] {
            let proxy = parse_proxy(raw).unwrap();
            assert!(host_is_metadata(&proxy.host), "{raw}: {}", proxy.host);
        }
        // Ordinary proxies still parse, normalized.
        let proxy = parse_proxy("http://Proxy.Example.COM.:3128").unwrap();
        assert_eq!(proxy.host, "proxy.example.com");
        assert_eq!(proxy.port, 3128);
    }

    #[test]
    fn no_proxy_ipv6_and_malformed_ports() {
        // #109: bracketed IPv6 without port, bare IPv6, and
        // malformed ports.
        assert!(no_proxy_list_matches("[::1]", "::1", 443));
        assert!(no_proxy_list_matches("[::1]:8080", "::1", 8080));
        assert!(!no_proxy_list_matches("[::1]:8080", "::1", 443));
        assert!(no_proxy_list_matches("::1", "::1", 443));
        assert!(no_proxy_list_matches("[0:0::1]", "::1", 443));
        assert!(!no_proxy_list_matches(
            "example.com:notaport",
            "example.com",
            80
        ));
        assert!(!no_proxy_list_matches("example.com:0", "example.com", 80));
        assert!(!no_proxy_list_matches(
            "example.com:99999",
            "example.com",
            80
        ));
        assert!(no_proxy_list_matches(
            "example.com:8080",
            "example.com",
            8080
        ));
        assert!(no_proxy_list_matches(".example.com", "www.example.com", 80));
        // Hostname suffix matching must not exempt IP hosts.
        assert!(!no_proxy_list_matches("1", "127.0.0.1", 80));
        assert!(no_proxy_list_matches("127.0.0.1", "127.0.0.1", 80));
        // Malformed CIDR matches nothing.
        assert!(!no_proxy_list_matches("10.0.0.0/33", "10.0.0.1", 80));
        assert!(no_proxy_list_matches("10.0.0.0/8", "10.0.0.1", 80));
    }
}
