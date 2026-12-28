use super::*;

/// Parse and authorize one `kubectl proxy` request (#144).
/// The proxy holds cluster credentials, so: localhost Host
/// only (DNS rebinding), no Origin / cross-site fetch
/// metadata (CSRF), allowlisted methods, path-absolute API
/// paths only, no duplicate-Content-Length / chunked+length
/// smuggling shapes. Bodies (JSON, YAML, SSA) and chunked
/// encoding forward verbatim.
pub(crate) struct ProxyRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) body: Vec<u8>,
    pub(crate) headers: Vec<(String, String)>,
}

/// Decode an HTTP chunked body (capped), rejecting malformed
/// chunk sizes / missing terminator (#144).
pub(crate) fn decode_chunked(body: &[u8]) -> std::result::Result<Vec<u8>, (u16, &'static str)> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let Some(nl) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Err((400, "bad chunked body"));
        };
        let size_str = std::str::from_utf8(&rest[..nl]).map_err(|_| (400, "bad chunked body"))?;
        let size = usize::from_str_radix(size_str.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| (400, "bad chunked body"))?;
        rest = &rest[nl + 2..];
        if size == 0 {
            // Optional trailers end with an empty line.
            if rest.is_empty()
                || rest.starts_with(b"\r\n")
                || rest.windows(4).any(|w| w == b"\r\n\r\n")
            {
                return Ok(out);
            }
            return Err((400, "bad chunked body"));
        }
        if out.len() + size > 10 * 1024 * 1024 || rest.len() < size + 2 {
            return Err((400, "bad chunked body"));
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return Err((400, "bad chunked body"));
        }
        rest = &rest[size + 2..];
    }
}

pub(crate) fn parse_proxy_request(
    request: &[u8],
) -> std::result::Result<ProxyRequest, (u16, &'static str)> {
    let Some(header_end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err((400, "bad request"));
    };
    let header_block =
        std::str::from_utf8(&request[..header_end]).map_err(|_| (400, "bad request"))?;
    let raw_body = &request[header_end + 4..];
    let mut lines = header_block.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if !matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1")) || parts.next().is_some() {
        return Err((400, "bad request line"));
    }
    if !matches!(
        method,
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
    ) {
        return Err((405, "method not allowed"));
    }
    if crate::client::validate_api_path(path).is_err() {
        return Err((400, "bad path"));
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err((400, "bad header"));
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        let value_lower = value.to_ascii_lowercase();
        match name.as_str() {
            "host" => hosts.push(value_lower),
            "origin" => return Err((403, "forbidden origin")),
            "sec-fetch-site" if !matches!(value_lower.as_str(), "same-origin" | "none") => {
                return Err((403, "forbidden origin"));
            }
            "transfer-encoding" => {
                if value_lower == "chunked" {
                    chunked = true;
                } else {
                    return Err((400, "transfer-encoding not supported"));
                }
            }
            "content-length" => {
                let parsed = value
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n <= 10 * 1024 * 1024);
                if content_length.is_some() || parsed.is_none() {
                    return Err((400, "bad content-length"));
                }
                content_length = parsed;
            }
            // Preserve content negotiation verbatim (#144):
            // YAML/SSA patch content types, Accept for watches.
            "content-type" | "accept" => headers.push((name, value)),
            _ => {}
        }
    }
    let host_ok = hosts.len() == 1 && {
        let host = hosts[0].trim();
        let host = if let Some(rest) = host.strip_prefix('[') {
            rest.split(']').next().unwrap_or("")
        } else {
            host.split(':').next().unwrap_or("")
        };
        matches!(host, "127.0.0.1" | "localhost" | "::1")
    };
    if !host_ok {
        return Err((403, "forbidden host"));
    }
    if chunked && content_length.is_some() {
        return Err((400, "chunked with content-length"));
    }
    // Non-JSON bodies forward verbatim (#144); length must
    // match exactly so truncated mutations never forward.
    let body = if chunked {
        decode_chunked(raw_body)?
    } else {
        if raw_body.len() != content_length.unwrap_or(0) {
            return Err((400, "body length does not match content-length"));
        }
        raw_body.to_vec()
    };
    Ok(ProxyRequest {
        method: method.to_string(),
        path: path.to_string(),
        body,
        headers,
    })
}

/// Concurrent `kubectl proxy` connections. Without a cap, a
/// local (or, with `--address 0.0.0.0`, remote) client could pin
/// unbounded tasks/sockets/upstream requests; excess connections
/// get an immediate 503 instead of queueing.
pub(crate) const PROXY_MAX_CONNECTIONS: usize = 128;
pub(crate) const PROXY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub(crate) const PROXY_UPSTREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
pub(crate) const PROXY_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) fn proxy_try_acquire(
    semaphore: &std::sync::Arc<tokio::sync::Semaphore>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    semaphore.clone().try_acquire_owned().ok()
}

/// Backoff before retrying `accept()` after a transient error,
/// or `None` for a fatal listener error. A client that aborts
/// before accept, or fd/memory exhaustion (EMFILE/ENFILE/
/// ENOBUFS/ENOMEM) while existing connections drain, must not
/// kill a long-lived `kubectl proxy` (or port-forward); the
/// listener itself is still valid. Backoff grows with
/// consecutive failures and is capped, so a persistent error
/// neither busy-loops nor wedges the proxy for long.
pub(crate) fn accept_retry_backoff(
    err: &std::io::Error,
    consecutive_failures: u32,
) -> Option<std::time::Duration> {
    use std::io::ErrorKind;
    #[cfg(unix)]
    let resource_exhausted = matches!(
        err.raw_os_error(),
        // EMFILE, ENFILE, ENOMEM; ENOBUFS differs by OS.
        Some(24 | 23 | 12)
    ) || {
        #[cfg(target_os = "linux")]
        {
            err.raw_os_error() == Some(105) // ENOBUFS
        }
        #[cfg(target_os = "macos")]
        {
            err.raw_os_error() == Some(55) // ENOBUFS
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            false
        }
    };
    #[cfg(not(unix))]
    let resource_exhausted = false;
    let base_ms: u64 = if resource_exhausted {
        50
    } else {
        match err.kind() {
            ErrorKind::Interrupted => 0,
            ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset
            | ErrorKind::WouldBlock
            | ErrorKind::TimedOut
            // accept(2) EPERM: firewall forbade this one
            // connection, not the listener.
            | ErrorKind::PermissionDenied => 10,
            _ => return None,
        }
    };
    let shift = consecutive_failures.saturating_sub(1).min(6);
    Some(std::time::Duration::from_millis(
        (base_ms << shift).min(5_000),
    ))
}

pub(crate) fn proxy_response(status: u16, payload: &str) -> String {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    };
    let retry_after = if status == 503 {
        "Retry-After: 1\r\n"
    } else {
        ""
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{retry_after}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    )
}

/// Write one response with a deadline: a client that never reads
/// must not pin its connection permit.
pub(crate) async fn write_proxy_response<W>(socket: &mut W, status: u16, payload: &str)
where
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt;
    let _ = tokio::time::timeout(
        PROXY_WRITE_TIMEOUT,
        socket.write_all(proxy_response(status, payload).as_bytes()),
    )
    .await;
}

pub(crate) async fn cmd_proxy(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Proxy(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let port: u16 = match &args.port {
        Some(v) => v
            .parse()
            .map_err(|_| anyhow::anyhow!("error: invalid --port value \"{v}\""))?,
        None => 8001,
    };
    let address = args.address.clone().unwrap_or_else(|| "127.0.0.1".into());
    if address != "127.0.0.1" && address != "localhost" && address != "::1" {
        eprintln!(
            "WARNING: proxy on {} exposes cluster credentials to the network without authentication",
            crate::ui::clean_text(&address)
        );
    }
    // Validate --reject-paths regexes / --api-prefix up front.
    let reject_paths: Vec<String> = args
        .reject_paths
        .as_deref()
        .map(|list| {
            list.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    for pattern in &reject_paths {
        crate::util::cached_regex(pattern)
            .map_err(|e| anyhow::anyhow!("error: invalid --reject-paths regex: {e}"))?;
    }
    let api_prefix = args.api_prefix.clone().unwrap_or_else(|| "/".into());
    if !api_prefix.starts_with('/') {
        bail!("error: --api-prefix must start with /");
    }
    let listener = tokio::net::TcpListener::bind((address.as_str(), port)).await?;
    println!(
        "Starting to serve on {}:{port}",
        crate::ui::clean_text(&address)
    );
    let connections = std::sync::Arc::new(tokio::sync::Semaphore::new(PROXY_MAX_CONNECTIONS));
    let mut accept_failures = 0u32;
    loop {
        proxy_accept(
            &client,
            &listener,
            &connections,
            &mut accept_failures,
            &api_prefix,
            &reject_paths,
        )
        .await?;
    }
}

async fn proxy_accept(
    client: &KubeClient,
    listener: &tokio::net::TcpListener,
    connections: &std::sync::Arc<tokio::sync::Semaphore>,
    accept_failures: &mut u32,
    api_prefix: &str,
    reject_paths: &[String],
) -> Result<()> {
    // Transient accept errors (aborted connection, EMFILE
    // while connections drain) back off and keep serving;
    // only a fatal listener error exits the proxy.
    let (mut socket, _) = match listener.accept().await {
        Ok(accepted) => {
            *accept_failures = 0;
            accepted
        }
        Err(e) => {
            *accept_failures += 1;
            match accept_retry_backoff(&e, *accept_failures) {
                Some(backoff) => {
                    if *accept_failures == 1 || accept_failures.is_power_of_two() {
                        eprintln!("proxy accept failed ({e}); retrying");
                    }
                    tokio::time::sleep(backoff).await;
                    return Ok(());
                }
                None => return Err(e.into()),
            }
        }
    };
    let Some(permit) = proxy_try_acquire(connections) else {
        // At capacity: refuse fast (503) rather than spawning
        // an unbounded task or leaving the client hanging.
        tokio::spawn(async move {
            let payload =
                serde_json::json!({"error": "too many concurrent proxy connections"}).to_string();
            write_proxy_response(&mut socket, 503, &payload).await;
        });
        return Ok(());
    };
    proxy_spawn(
        client,
        socket,
        permit,
        api_prefix.to_string(),
        reject_paths.to_vec(),
    );
    Ok(())
}

/// Percent-decode and lexically resolve a proxy path.
/// Encoded separators/control characters are refused rather
/// than decoded into structure the matcher cannot see.
fn proxy_normalize_path(path: &str) -> std::result::Result<String, (u16, &'static str)> {
    let mut segments: Vec<String> = Vec::new();
    for raw in path.split('/') {
        let bytes = raw.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = raw.get(i + 1..i + 3).ok_or((400, "bad path"))?;
                let byte = u8::from_str_radix(hex, 16).map_err(|_| (400, "bad path"))?;
                if matches!(byte, b'/' | b'\\') || byte.is_ascii_control() {
                    // %2f is a separator to the apiserver; treat
                    // it as one here too by splitting the segment.
                    if byte == b'/' {
                        decoded.push(b'/');
                        i += 3;
                        continue;
                    }
                    return Err((400, "bad path"));
                }
                decoded.push(byte);
                i += 3;
            } else {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
        let segment = String::from_utf8(decoded).map_err(|_| (400, "bad path"))?;
        for part in segment.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                _ => segments.push(part.to_string()),
            }
        }
    }
    Ok(format!("/{}", segments.join("/")))
}

/// Apply --api-prefix (strip it; paths outside it 404) and
/// --reject-paths (regexes -> 403) to a proxy path (#122).
pub(crate) fn proxy_map_path(
    path: &str,
    api_prefix: &str,
    reject_paths: &[String],
) -> std::result::Result<String, (u16, &'static str)> {
    let (path_only, query) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    // Normalize before prefix/reject matching: //, /../ and
    // %73ecrets must not slip past --reject-paths or
    // --api-prefix while the apiserver resolves them.
    let normalized = proxy_normalize_path(path_only)?;
    let path_only = normalized.as_str();
    let prefix = api_prefix.trim_end_matches('/');
    let mapped = if prefix.is_empty() {
        path_only.to_string()
    } else if let Some(rest) = path_only.strip_prefix(prefix) {
        if rest.is_empty() {
            "/".to_string()
        } else if rest.starts_with('/') {
            rest.to_string()
        } else {
            return Err((404, "not found"));
        }
    } else {
        return Err((404, "not found"));
    };
    for pattern in reject_paths {
        if crate::util::cached_regex(pattern)
            .map(|re| re.is_match(&mapped))
            .unwrap_or(false)
        {
            return Err((403, "forbidden path"));
        }
    }
    Ok(match query {
        Some(q) => format!("{mapped}?{q}"),
        None => mapped,
    })
}

fn proxy_spawn(
    client: &KubeClient,
    socket: tokio::net::TcpStream,
    permit: tokio::sync::OwnedSemaphorePermit,
    api_prefix: String,
    reject_paths: Vec<String>,
) {
    let client = client.clone();
    let mut socket = socket;
    tokio::spawn(async move {
        let _permit = permit;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Read headers, then Content-Length or chunked body
        // (#66/#144). Caps + deadline vs slow-loris.
        let read_request = async {
            let mut raw: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 16384];
            let header_end = loop {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos + 4);
                }
                if raw.len() > 1024 * 1024 {
                    break None;
                }
                match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => raw.extend_from_slice(&chunk[..n]),
                }
            };
            if let Some(header_end) = header_end {
                let headers = String::from_utf8_lossy(&raw[..header_end]).to_lowercase();
                let chunked = headers
                    .lines()
                    .any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked"));
                if chunked {
                    // Read until the terminating 0-chunk.
                    while raw.len() <= 11 * 1024 * 1024
                        && decode_chunked(&raw[header_end..]).is_err()
                    {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                } else {
                    let content_length: usize = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .filter(|n| *n <= 10 * 1024 * 1024)
                        .unwrap_or(0);
                    while raw.len() < header_end + content_length {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    raw.truncate(header_end + content_length);
                }
            }
            raw
        };
        let raw = match tokio::time::timeout(PROXY_READ_TIMEOUT, read_request).await {
            Ok(raw) => raw,
            Err(_) => return,
        };
        let parsed = match parse_proxy_request(&raw) {
            Ok(parsed) => parsed,
            Err((status, error)) => {
                let payload = serde_json::json!({"error": error}).to_string();
                write_proxy_response(&mut socket, status, &payload).await;
                return;
            }
        };
        let path = match proxy_map_path(&parsed.path, &api_prefix, &reject_paths) {
            Ok(mapped) => mapped,
            Err((status, error)) => {
                let payload = serde_json::json!({"error": error}).to_string();
                write_proxy_response(&mut socket, status, &payload).await;
                return;
            }
        };
        // Deadline covers establishing the upstream response,
        // not streaming its body: watches stay open (#144).
        let response = match tokio::time::timeout(
            PROXY_UPSTREAM_TIMEOUT,
            client.proxy_request(&parsed.method, &path, &parsed.headers, parsed.body),
        )
        .await
        {
            Ok(Ok(response)) => response,
            Ok(Err(e)) => {
                let payload = serde_json::json!({"error": format!("{e}")}).to_string();
                write_proxy_response(&mut socket, 500, &payload).await;
                return;
            }
            Err(_) => {
                let payload =
                    serde_json::json!({"error": "upstream request timed out"}).to_string();
                write_proxy_response(&mut socket, 504, &payload).await;
                return;
            }
        };
        // Stream status + Content-Type + body verbatim,
        // chunked, so watch responses flow (#144).
        let (parts, mut body) = response.into_parts();
        let status = parts.status.as_u16();
        let reason = parts.status.canonical_reason().unwrap_or("");
        let content_type = parts
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_string();
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        if tokio::time::timeout(PROXY_WRITE_TIMEOUT, socket.write_all(head.as_bytes()))
            .await
            .is_err()
        {
            return;
        }
        let mut upstream_failed = false;
        if parsed.method != "HEAD" {
            use http_body_util::BodyExt;
            while let Some(frame) = body.frame().await {
                let frame = match frame {
                    Ok(f) => f,
                    Err(_) => {
                        upstream_failed = true;
                        break;
                    }
                };
                {
                    if let Ok(data) = frame.into_data()
                        && !data.is_empty()
                    {
                        let chunk_head = format!("{:x}\r\n", data.len());
                        let write = async {
                            socket.write_all(chunk_head.as_bytes()).await?;
                            socket.write_all(&data).await?;
                            socket.write_all(b"\r\n").await?;
                            socket.flush().await
                        };
                        if tokio::time::timeout(PROXY_WRITE_TIMEOUT, write)
                            .await
                            .map(|r| r.is_err())
                            .unwrap_or(true)
                        {
                            return;
                        }
                    }
                }
            }
        }
        if !upstream_failed {
            let _ = tokio::time::timeout(PROXY_WRITE_TIMEOUT, socket.write_all(b"0\r\n\r\n")).await;
        } // else: close without terminator so client sees truncation
    });
}

// ---- cluster / config commands ----
