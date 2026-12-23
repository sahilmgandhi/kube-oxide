use super::*;

/// Vet a host against the private-DNS block: literal internal
/// hosts are refused, and every DNS answer must be public.
/// Runs even when a proxy is configured — otherwise the proxy
/// resolves remotely and the block is bypassed entirely.
pub(crate) async fn vet_private_dns(parsed: &Parsed) -> Result<Vec<std::net::SocketAddr>> {
    vet_private_dns_via(parsed, false).await
}

pub(crate) async fn vet_private_dns_via(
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

/// Resolve `host` and refuse answers matching `refuse`, so the
/// address connected to is the address that was vetted (no
/// second, unchecked resolution at connect time, #109).
async fn resolve_vetted(
    host: &str,
    port: u16,
    refuse: fn(IpAddr) -> bool,
    what: &str,
) -> Result<Vec<std::net::SocketAddr>> {
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| anyhow::anyhow!("Error: resolving {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        bail!("Error: resolving {host}: no addresses");
    }
    if addrs.iter().any(|a| refuse(a.ip())) {
        bail!("Error: refusing {host}: resolves to a {what} address");
    }
    Ok(addrs)
}

async fn connect_pinned(addrs: &[std::net::SocketAddr], host: &str) -> Result<TcpStream> {
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }
    bail!(
        "Error: connecting to {host}: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    )
}

/// Connect to the proxy itself: its hostname must not resolve
/// to a metadata address either (private LAN proxies are fine).
async fn connect_proxy(proxy: &Proxy) -> Result<TcpStream> {
    let addrs = resolve_vetted(&proxy.host, proxy.port, ip_is_metadata, "metadata").await?;
    connect_pinned(&addrs, &proxy.host).await
}

pub(crate) async fn connect_direct(parsed: &Parsed, opts: &Options) -> Result<TcpStream> {
    if opts.block_private_dns {
        // Resolve ourselves so a public name cannot rebind to an
        // internal address (and a literal internal address is
        // refused, not exempted); connect to a vetted address.
        let addrs = vet_private_dns(parsed).await?;
        return connect_pinned(&addrs, &parsed.host).await;
    }
    // Private/loopback initial origins are the caller's explicit
    // choice here, but a DNS name must never resolve to a cloud
    // metadata address (#109): resolve, refuse metadata
    // answers, and connect to the vetted address.
    let addrs = resolve_vetted(&parsed.host, parsed.port, ip_is_metadata, "metadata").await?;
    connect_pinned(&addrs, &parsed.host).await
}

pub(crate) async fn connect_proxy_tunnel(
    proxy: &Proxy,
    parsed: &Parsed,
    pinned: Option<&[std::net::SocketAddr]>,
) -> Result<TcpStream> {
    // In block-private-DNS mode the caller vetted the target's
    // addresses locally; CONNECT to a vetted IP so the proxy
    // cannot re-resolve the name to an internal address
    // (rebinding, #109). TLS SNI / Host still use the name.
    let targets: Vec<String> = match pinned {
        Some(addrs) => addrs.iter().map(|a| a.to_string()).collect(),
        None => vec![format!("{}:{}", parsed.authority_host(), parsed.port)],
    };
    let mut last_err = None;
    for target in &targets {
        match connect_proxy_tunnel_to(proxy, target).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Error: proxy CONNECT failed")))
}

async fn connect_proxy_tunnel_to(proxy: &Proxy, target: &str) -> Result<TcpStream> {
    let mut stream = connect_proxy(proxy).await?;
    let target = target.to_string();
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
    pub(crate) fn authority_host(&self) -> String {
        // CONNECT target needs brackets for IPv6 literals.
        if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }
}

pub(crate) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(crate) async fn get_inner(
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
    let vetted = if opts.block_private_dns && proxy.is_some() {
        // Vet locally and pin: CONNECT goes to a vetted IP, so
        // the proxy cannot re-resolve the name internally.
        Some(vet_private_dns_via(&parsed, true).await?)
    } else {
        None
    };
    if let Some(scheme) = proxy.as_ref().and_then(|p| p.unsupported.as_ref()) {
        bail!("Error: unsupported proxy scheme {scheme}:// (only http proxies)");
    }
    // Plain HTTP through a proxy uses absolute-form, except in
    // block-private-DNS mode where absolute-form would let the
    // proxy resolve (and rebind) the name: there it tunnels via
    // CONNECT to the vetted IP and uses origin-form (#109).
    let absolute_form = proxy.is_some() && !parsed.https && vetted.is_none();
    let stream = match &proxy {
        Some(proxy) if parsed.https || vetted.is_some() => {
            connect_proxy_tunnel(proxy, &parsed, vetted.as_deref()).await?
        }
        Some(proxy) => connect_proxy(proxy).await?,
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

pub(crate) async fn send_request<S>(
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
