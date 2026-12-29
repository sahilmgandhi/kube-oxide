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

/// Resolve + vet the target for a direct connection. Runs on
/// every request, pooled or not: a pooled connection is only
/// reused when this request's vetted address set matches the
/// set the connection was opened to (see pool key), so reuse
/// cannot bypass DNS vetting or ride a rebound name.
pub(crate) async fn vet_direct_target(
    parsed: &Parsed,
    opts: &Options,
) -> Result<Vec<std::net::SocketAddr>> {
    if opts.block_private_dns {
        // Resolve ourselves so a public name cannot rebind to an
        // internal address (and a literal internal address is
        // refused, not exempted); connect to a vetted address.
        vet_private_dns(parsed).await
    } else {
        // Private/loopback initial origins are the caller's
        // explicit choice here, but a DNS name must never
        // resolve to a cloud metadata address (#109).
        resolve_vetted(&parsed.host, parsed.port, ip_is_metadata, "metadata").await
    }
}

/// Vet a proxied target's addresses locally and return them
/// for pinning (#109). With `block_private_dns`, every answer
/// must be public; without it (the caller's explicit private
/// origin / private-repo opt-in), private/loopback answers are
/// allowed but a cloud-metadata answer never is. Either way
/// the proxy is handed a vetted IP, never the hostname, so it
/// cannot re-resolve the name to a metadata (or, in
/// block-private mode, any internal) address.
pub(crate) async fn vet_proxy_target(
    parsed: &Parsed,
    block_private_dns: bool,
) -> Result<Vec<std::net::SocketAddr>> {
    if block_private_dns {
        vet_private_dns_via(parsed, true).await
    } else {
        resolve_vetted(&parsed.host, parsed.port, ip_is_metadata, "metadata").await
    }
}

pub(crate) async fn connect_proxy_tunnel(
    proxy: &Proxy,
    pinned: &[std::net::SocketAddr],
) -> Result<TcpStream> {
    // CONNECT to a vetted IP (see vet_proxy_target), so the
    // proxy cannot re-resolve the name (rebinding, #109).
    // TLS SNI / Host still use the name.
    let targets: Vec<String> = pinned.iter().map(|a| a.to_string()).collect();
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
    #[cfg(test)]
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
    request_inner("GET", url, headers, Vec::new(), opts, tls).await
}

pub(crate) async fn request_inner(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    opts: &Options,
    tls: Option<&TlsOptions>,
) -> Result<Response> {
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
    get_inner_with_proxy(
        method,
        url,
        &parsed,
        headers,
        body,
        opts,
        tls,
        proxy.as_ref(),
    )
    .await
}

/// `get_inner` with the proxy already chosen (tests inject a
/// loopback proxy without mutating proxy environment, which
/// parallel tests would observe).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn get_inner_with_proxy(
    method: &str,
    url: &str,
    parsed: &Parsed,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    opts: &Options,
    tls: Option<&TlsOptions>,
    proxy: Option<&Proxy>,
) -> Result<Response> {
    let redacted = crate::util::redact_url(url);
    if let Some(scheme) = proxy.and_then(|p| p.unsupported.as_ref()) {
        bail!("Error: unsupported proxy scheme {scheme}:// (only http proxies)");
    }
    // Always vet + pin the target (#109), pooled or not:
    // handing a proxy the hostname (CONNECT authority or
    // absolute-form URI) lets it resolve the name to a
    // cloud-metadata address even when private origins are
    // allowed (block_private_dns=false, e.g. a user-typed
    // manifest URL or the private-repo opt-in). Plain HTTP
    // therefore also tunnels via CONNECT to the vetted IP
    // and uses origin-form, never absolute-form with the
    // hostname. The vetted set is part of the pool key, so a
    // connection is only reused for the exact addresses this
    // request just vetted.
    let vetted = match proxy {
        Some(_) => vet_proxy_target(parsed, opts.block_private_dns).await?,
        None => vet_direct_target(parsed, opts).await?,
    };
    let key = pool_key(parsed, opts, tls, proxy, &vetted);
    let body = Bytes::from(body);
    let build_request = || {
        let mut builder = hyper::Request::builder()
            .method(method)
            .uri(&parsed.path_and_query)
            .header("host", &parsed.authority)
            .header(
                "user-agent",
                format!("kube-oxide/{}", env!("CARGO_PKG_VERSION")),
            )
            .header("accept-encoding", "gzip");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder
            .body(Full::new(body.clone()))
            .map_err(|e| anyhow::anyhow!("Error: building request for {redacted}: {e}"))
    };
    // A pooled connection may have been closed by the server
    // while idle; hyper only learns that on send. Idempotent
    // methods retry once on a fresh connection.
    let idempotent = matches!(method, "GET" | "HEAD");
    let mut attempt = 0;
    let (sender, response) = loop {
        attempt += 1;
        let (mut sender, reused) = match pool_checkout(&key) {
            Some(sender) => (sender, true),
            None => (
                connect_sender(parsed, tls, proxy, &vetted, url).await?,
                false,
            ),
        };
        match sender.send_request(build_request()?).await {
            Ok(response) => break (sender, response),
            Err(e) if reused && idempotent && attempt == 1 => {
                let _ = e;
                continue;
            }
            Err(e) => bail!("Error: fetching {redacted}: {e}"),
        }
    };
    let reusable = response_reusable(&response);

    let status = response.status().as_u16();
    let headers: Vec<(String, String)> = response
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
    // Body fully consumed: the connection may be reused.
    // On any error above the sender is dropped instead, so a
    // half-read response never returns to the pool.
    if reusable && !sender.is_closed() {
        pool_checkin(key, sender);
    }
    // Bounded gzip: max_bytes applies to decompressed size.
    let gzipped = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("content-encoding")
            && v.split(',').any(|e| e.trim().eq_ignore_ascii_case("gzip"))
    });
    if gzipped && !body.is_empty() {
        use std::io::Read as _;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&body[..])
            .take(opts.max_bytes.saturating_add(1))
            .read_to_end(&mut out)
            .map_err(|e| anyhow::anyhow!("Error: gunzip {redacted}: {e}"))?;
        if out.len() as u64 > opts.max_bytes {
            bail!(
                "Error: response from {redacted} exceeds {} bytes",
                opts.max_bytes
            );
        }
        body = out;
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

// ---- keep-alive connection pool ----
//
// Process-global and bounded. Reuse is keyed by everything
// that decided how the connection was opened -- origin,
// vetted address set, proxy identity, TLS overrides,
// private-DNS mode -- so a connection opened with mTLS /
// --insecure / a custom CA, through a proxy, or to a
// since-rebound address is never reused for a request that
// did not ask for exactly that. DNS is still resolved and
// vetted on every request before checkout.

type Sender = hyper::client::conn::http1::SendRequest<Full<Bytes>>;

const POOL_MAX_PER_KEY: usize = 4;
const POOL_MAX_TOTAL: usize = 64;
const POOL_IDLE: Duration = Duration::from_secs(60);

struct Pooled {
    sender: Sender,
    idle_since: std::time::Instant,
}

fn pool() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<Pooled>>> {
    static POOL: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<Pooled>>>,
    > = std::sync::OnceLock::new();
    POOL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn fingerprint(parts: &[Option<&[u8]>]) -> String {
    let mut buf = Vec::new();
    for part in parts {
        match part {
            Some(bytes) => {
                buf.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
            None => buf.extend_from_slice(&u64::MAX.to_be_bytes()),
        }
    }
    crate::util::sha256_hex(&buf)
}

pub(crate) fn pool_key(
    parsed: &Parsed,
    opts: &Options,
    tls: Option<&TlsOptions>,
    proxy: Option<&Proxy>,
    vetted: &[std::net::SocketAddr],
) -> String {
    let mut addrs: Vec<String> = vetted.iter().map(|a| a.to_string()).collect();
    addrs.sort();
    addrs.dedup();
    let proxy_id = match proxy {
        Some(proxy) => format!(
            "{}:{}:{}",
            proxy.host,
            proxy.port,
            fingerprint(&[proxy.basic_auth.as_deref().map(str::as_bytes)])
        ),
        None => "direct".to_string(),
    };
    let tls_id = match tls.filter(|tls| !tls.is_default()) {
        Some(tls) => fingerprint(&[
            Some(&[u8::from(tls.insecure)]),
            tls.ca_pem.as_deref(),
            tls.cert_pem.as_deref(),
            tls.key_pem.as_deref(),
        ]),
        None => "default".to_string(),
    };
    format!(
        "{}://{}:{}|{}|{}|{}|{}",
        if parsed.https { "https" } else { "http" },
        parsed.host,
        parsed.port,
        addrs.join(","),
        proxy_id,
        tls_id,
        opts.block_private_dns,
    )
}

fn pool_checkout(key: &str) -> Option<Sender> {
    let mut pool = pool().lock().unwrap_or_else(|e| e.into_inner());
    let entries = pool.get_mut(key)?;
    entries.retain(|entry| entry.idle_since.elapsed() < POOL_IDLE && !entry.sender.is_closed());
    let sender = entries.pop().map(|entry| entry.sender);
    if entries.is_empty() {
        pool.remove(key);
    }
    sender
}

fn pool_checkin(key: String, sender: Sender) {
    let mut pool = pool().lock().unwrap_or_else(|e| e.into_inner());
    for entries in pool.values_mut() {
        entries.retain(|entry| entry.idle_since.elapsed() < POOL_IDLE);
    }
    pool.retain(|_, entries| !entries.is_empty());
    let total: usize = pool.values().map(Vec::len).sum();
    let entries = pool.entry(key).or_default();
    if entries.len() < POOL_MAX_PER_KEY && total < POOL_MAX_TOTAL {
        entries.push(Pooled {
            sender,
            idle_since: std::time::Instant::now(),
        });
    }
}

/// HTTP/1.1 keep-alive unless `Connection: close`; HTTP/1.0
/// only with explicit `Connection: keep-alive`.
fn response_reusable(response: &hyper::Response<hyper::body::Incoming>) -> bool {
    let tokens: Vec<String> = response
        .headers()
        .get_all("connection")
        .iter()
        .flat_map(|value| {
            String::from_utf8_lossy(value.as_bytes())
                .split(',')
                .map(|token| token.trim().to_ascii_lowercase())
                .collect::<Vec<_>>()
        })
        .collect();
    match response.version() {
        hyper::Version::HTTP_11 => !tokens.iter().any(|token| token == "close"),
        hyper::Version::HTTP_10 => tokens.iter().any(|token| token == "keep-alive"),
        _ => false,
    }
}

/// Open a fresh connection to a vetted address (direct, or
/// CONNECT tunnel through the proxy) and hand it to hyper.
async fn connect_sender(
    parsed: &Parsed,
    tls: Option<&TlsOptions>,
    proxy: Option<&Proxy>,
    vetted: &[std::net::SocketAddr],
    url: &str,
) -> Result<Sender> {
    let redacted = crate::util::redact_url(url);
    let stream = match proxy {
        Some(proxy) => connect_proxy_tunnel(proxy, vetted).await?,
        None => connect_pinned(vetted, &parsed.host).await?,
    };
    if parsed.https {
        let connector = tokio_rustls::TlsConnector::from(tls_config_for(tls)?);
        let server_name = rustls::pki_types::ServerName::try_from(parsed.host.clone())
            .map_err(|_| anyhow::anyhow!("Error: invalid TLS server name: {}", parsed.host))?;
        let tls = connector
            .connect(server_name, stream)
            .await
            .map_err(|e| anyhow::anyhow!("Error: TLS handshake with {}: {e}", parsed.host))?;
        handshake(TokioIo::new(tls), &redacted).await
    } else {
        handshake(TokioIo::new(stream), &redacted).await
    }
}

async fn handshake<S>(io: TokioIo<S>, redacted: &str) -> Result<Sender>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| anyhow::anyhow!("Error: HTTP handshake for {redacted}: {e}"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(sender)
}
