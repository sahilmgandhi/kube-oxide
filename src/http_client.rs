// SPDX-License-Identifier: Apache-2.0
//! Shared in-process HTTP(S) GET client (#83), replacing the
//! `curl` shell-outs for Helm repo/chart downloads, OCI registry
//! pulls, and Krew plugin downloads.
//!
//! hyper (HTTP/1.1) over tokio-rustls, so TLS uses the same
//! crypto provider as the Kubernetes client (`ring`, or the
//! AWS-LC FIPS module in `fips` builds) and the system root
//! store. Proxy environment (`HTTP_PROXY`/`HTTPS_PROXY`/
//! `ALL_PROXY`, `NO_PROXY`) is honored like curl, except the
//! target is always vetted locally and pinned: CONNECT goes to
//! a vetted IP (plain HTTP too, with origin-form), never the
//! hostname, so a proxy cannot resolve a name to a metadata
//! address (#109).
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
mod url;
pub(crate) use url::*;
mod proxy;
pub(crate) use proxy::*;
mod tls;
pub(crate) use tls::*;
mod transport;
pub(crate) use transport::*;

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
    /// When false, private answers are allowed (explicit
    /// private origin) but metadata answers are still refused
    /// and proxied targets are still pinned to vetted IPs.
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

/// One GET with per-request TLS overrides, redirects NOT followed.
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

/// One request with a body (OCI push HEAD/POST/PUT, #149),
/// redirects NOT followed. Same vetting/TLS as `get_with_tls`.
pub(crate) async fn request_with_tls(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    opts: &Options,
    tls: Option<&TlsOptions>,
) -> Result<Response> {
    let redacted = crate::util::redact_url(url);
    tokio::time::timeout(
        opts.timeout,
        request_inner(method, url, headers, body, opts, tls),
    )
    .await
    .map_err(|_| anyhow::anyhow!("Error: fetching {redacted}: timed out"))?
}

/// Headers that must not cross an origin boundary on a
/// redirect: credentials (unless pass_credentials_all) and
/// cache validators (always; an ETag is origin-scoped).
fn strip_cross_origin_headers(headers: &mut Vec<(String, String)>, pass_credentials_all: bool) {
    headers.retain(|(k, _)| {
        let conditional = ["if-none-match", "if-modified-since"]
            .iter()
            .any(|h| k.eq_ignore_ascii_case(h));
        let credential = [
            "authorization",
            "cookie",
            "x-api-key",
            "api-key",
            "x-auth-token",
            "x-amz-security-token",
        ]
        .iter()
        .any(|h| k.eq_ignore_ascii_case(h));
        !conditional && (pass_credentials_all || !credential)
    });
}

/// GET following up to 5 redirects. `Authorization` is stripped
/// when a redirect crosses hosts (curl behavior); scheme and
/// internal-host rules are re-checked on every hop.
pub(crate) async fn get_follow(
    url: &str,
    headers: &[(&str, &str)],
    opts: &Options,
) -> Result<Response> {
    get_follow_with_tls(url, headers, opts, None, false).await
}

/// `get_follow` with per-request TLS overrides and, when
/// `pass_credentials_all` is set (Helm repositories.yaml /
/// `--pass-credentials-all`, #149), Authorization kept across
/// cross-origin redirects. Default strips it, as before.
pub(crate) async fn get_follow_with_tls(
    url: &str,
    headers: &[(&str, &str)],
    opts: &Options,
    tls: Option<&TlsOptions>,
    pass_credentials_all: bool,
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
        // TLS overrides (mTLS client cert, --insecure, custom
        // CA) belong to the initial origin only: a cross-origin
        // redirect must not receive the client certificate or
        // inherit --insecure.
        let mut hop_tls: Option<TlsOptions> = tls.cloned();
        let mut current_headers: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        for _ in 0..=5 {
            let refs: Vec<(&str, &str)> = current_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let resp = get_inner(&current, &refs, &hop_opts, hop_tls.as_ref()).await?;
            // Only real redirect statuses are followed. Other
            // 3xx (304 Not Modified above all) are answers, not
            // hops: following a 304's Location would let a
            // server turn a cache revalidation into a fetch of
            // an arbitrary URL.
            if !matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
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
            if next_parsed.origin() != initial_parsed.origin() {
                left_initial_origin = true;
            }
            hop_opts.block_private_dns = left_initial_origin
                || redirect_needs_private_vet(
                    &initial_parsed,
                    &next_parsed,
                    opts.block_private_dns,
                );
            if next_parsed.origin() != current_parsed.origin() {
                // Cross-origin (incl. https->http downgrade and
                // port change): TLS overrides and credential /
                // validator headers stay on the origin that
                // received them.
                hop_tls = None;
                strip_cross_origin_headers(&mut current_headers, pass_credentials_all);
            }
            current = next;
        }
        bail!("Error: too many redirects fetching {redacted}")
    })
    .await
    .map_err(|_| anyhow::anyhow!("Error: fetching {redacted}: timed out"))?
}

// ---- transport ----

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation() {
        assert!(parse_url("https://example.com/x", false).is_ok());
        assert!(parse_url("http://example.com/x", false).is_err());
        // Plain HTTP is rejected outright in FIPS builds unless
        // KUBE_OXIDE_FIPS_ALLOW_HTTP=1 (#100).
        #[cfg(feature = "fips")]
        let fips_http = crate::util::fips_http_allowed();
        #[cfg(not(feature = "fips"))]
        assert!(parse_url("http://127.0.0.1:5000/x", true).is_ok());
        #[cfg(feature = "fips")]
        assert_eq!(
            parse_url("http://127.0.0.1:5000/x", true).is_ok(),
            fips_http
        );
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
        for host in ["[fd00:ec2::254]", "[::ffff:169.254.169.254]", "[fe80::1]"] {
            // HTTPS reaches the metadata-host check in every build.
            let url = format!("https://{host}/latest");
            let err = parse_url(&url, true).map(|_| ()).unwrap_err().to_string();
            assert!(err.contains("metadata host"), "{url}: {err}");
            // Plain HTTP is refused earlier in FIPS builds unless
            // KUBE_OXIDE_FIPS_ALLOW_HTTP=1 (#100), before host
            // classification.
            let url = format!("http://{host}/latest");
            let err = parse_url(&url, true).map(|_| ()).unwrap_err().to_string();
            #[cfg(not(feature = "fips"))]
            assert!(err.contains("metadata host"), "{url}: {err}");
            #[cfg(feature = "fips")]
            if fips_http {
                assert!(err.contains("metadata host"), "{url}: {err}");
            } else {
                assert!(err.contains("plain-HTTP URL in FIPS build"), "{url}: {err}");
            }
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
        // #109: multicast and Alibaba metadata.
        assert!(ip_is_internal("224.0.0.1".parse().unwrap()));
        assert!(ip_is_internal("239.255.255.255".parse().unwrap()));
        assert!(ip_is_internal("ff02::1".parse().unwrap()));
        assert!(ip_is_metadata("100.100.100.200".parse().unwrap()));
        assert!(host_is_metadata("METADATA.GOOGLE.INTERNAL."));
        assert!(host_is_metadata("metadata.goog"));
        assert!(parse_url("https://metadata.goog/x", false).is_err());
        assert!(parse_url("https://100.100.100.200/x", false).is_err());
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
    #[cfg(not(feature = "fips"))]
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
    #[cfg(not(feature = "fips"))]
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
    #[cfg(not(feature = "fips"))]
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
    #[cfg(not(feature = "fips"))]
    async fn not_modified_is_not_a_redirect_and_validators_stay_on_origin() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // 304 + Location is an answer, not a redirect hop.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut sock, _) = server.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            sock.write_all(
                b"HTTP/1.1 304 Not Modified\r\nLocation: /evil\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        });
        let opts = Options {
            allow_http: true,
            ..Default::default()
        };
        let resp = get_follow(
            &format!("http://127.0.0.1:{port}/index.yaml"),
            &[("If-None-Match", "\"abc\"")],
            &opts,
        )
        .await
        .unwrap();
        assert_eq!(resp.status, 304);
        task.await.unwrap();

        // Validators/credentials never cross origins; with
        // pass_credentials_all only the validators are stripped.
        let mut headers = vec![
            ("Authorization".to_string(), "Basic x".to_string()),
            ("If-None-Match".to_string(), "\"abc\"".to_string()),
            ("If-Modified-Since".to_string(), "today".to_string()),
            ("Accept".to_string(), "*/*".to_string()),
        ];
        strip_cross_origin_headers(&mut headers, false);
        assert_eq!(headers, vec![("Accept".to_string(), "*/*".to_string())]);
        let mut headers = vec![
            ("Authorization".to_string(), "Basic x".to_string()),
            ("If-None-Match".to_string(), "\"abc\"".to_string()),
        ];
        strip_cross_origin_headers(&mut headers, true);
        assert_eq!(
            headers,
            vec![("Authorization".to_string(), "Basic x".to_string())]
        );
    }

    #[tokio::test]
    #[cfg(not(feature = "fips"))]
    async fn keep_alive_pool_reuses_one_connection_for_two_gets() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // No Connection: close: HTTP/1.1 keep-alive. The second
        // GET must reuse the pooled connection, so the server
        // accepts exactly once and serves both requests on it.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let server_accepts = accepts.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = server.accept().await else {
                    return;
                };
                server_accepts.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        while let Some(end) = find_subslice(&buf, b"\r\n\r\n") {
                            buf.drain(..end + 4);
                            if sock
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                });
            }
        });
        let opts = Options {
            allow_http: true,
            ..Default::default()
        };
        for _ in 0..2 {
            let resp = get_with_tls(&format!("http://127.0.0.1:{port}/x"), &[], &opts, None)
                .await
                .unwrap();
            assert_eq!(resp.status, 200);
            assert_eq!(resp.body, b"ok");
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    #[cfg(not(feature = "fips"))]
    async fn keep_alive_pool_retries_get_on_stale_connection() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Server closes after the first response despite
        // keep-alive (idle timeout): the pooled sender is
        // stale, and the second GET must land on a fresh
        // connection instead of erroring.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let server_accepts = accepts.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = server.accept().await else {
                    return;
                };
                server_accepts.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    if sock.read(&mut buf).await.unwrap_or(0) > 0 {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                            .await;
                    }
                    // Close immediately: pooled sender goes stale.
                });
            }
        });
        let opts = Options {
            allow_http: true,
            ..Default::default()
        };
        for _ in 0..2 {
            let resp = get_with_tls(&format!("http://127.0.0.1:{port}/x"), &[], &opts, None)
                .await
                .unwrap();
            assert_eq!(resp.status, 200);
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[test]
    fn pool_key_separates_origin_proxy_tls_and_vetting() {
        let parsed = parse_url("https://charts.example.com:8443/index.yaml", false).unwrap();
        let opts = Options::default();
        let addrs: Vec<std::net::SocketAddr> = vec!["203.0.113.7:8443".parse().unwrap()];
        let base = pool_key(&parsed, &opts, None, None, &addrs);
        // Address order does not matter; a different vetted set does.
        let mut two = addrs.clone();
        two.push("203.0.113.8:8443".parse().unwrap());
        assert_ne!(base, pool_key(&parsed, &opts, None, None, &two));
        let blocked = Options {
            block_private_dns: true,
            ..Default::default()
        };
        assert_ne!(base, pool_key(&parsed, &blocked, None, None, &addrs));
        let insecure = TlsOptions {
            insecure: true,
            ..Default::default()
        };
        assert_ne!(
            base,
            pool_key(&parsed, &opts, Some(&insecure), None, &addrs)
        );
        let proxy = Proxy {
            host: "proxy.example".into(),
            port: 3128,
            basic_auth: Some("dXNlcjpwYXNz".into()),
            unsupported: None,
        };
        assert_ne!(base, pool_key(&parsed, &opts, None, Some(&proxy), &addrs));
        let other_auth = Proxy {
            basic_auth: Some("b3RoZXI6cGFzcw==".into()),
            ..Proxy {
                host: "proxy.example".into(),
                port: 3128,
                basic_auth: None,
                unsupported: None,
            }
        };
        assert_ne!(
            pool_key(&parsed, &opts, None, Some(&proxy), &addrs),
            pool_key(&parsed, &opts, None, Some(&other_auth), &addrs)
        );
        // Secrets never appear in the key itself.
        assert!(!pool_key(&parsed, &opts, None, Some(&proxy), &addrs).contains("dXNlcjpwYXNz"));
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

    #[tokio::test]
    async fn proxy_target_vet_refuses_metadata_allows_private() {
        // #109: with block_private_dns=false (private origins
        // allowed, e.g. the private-repo opt-in) a proxied
        // target resolving to a metadata address is still
        // refused, while private/loopback targets vet fine and
        // are pinned. Literal metadata hosts are already
        // refused by parse_url; construct Parsed directly to
        // exercise the DNS-answer vet a rebinding name hits.
        let parsed = |host: &str| Parsed {
            https: true,
            host: host.to_string(),
            authority: host.to_string(),
            port: 443,
            path_and_query: "/".to_string(),
        };
        for host in ["169.254.169.254", "100.100.100.200", "fd00:ec2::254"] {
            let err = vet_proxy_target(&parsed(host), false)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("metadata"), "{host}: {err}");
        }
        for host in ["192.168.1.10", "10.0.0.5", "127.0.0.1", "localhost"] {
            let addrs = vet_proxy_target(&parsed(host), false).await.unwrap();
            assert!(!addrs.is_empty(), "{host}");
            assert!(addrs.iter().all(|a| !ip_is_metadata(a.ip())), "{host}");
        }
        // Block-private mode still refuses the private targets.
        assert!(
            vet_proxy_target(&parsed("192.168.1.10"), true)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn proxy_connect_pins_vetted_ip_when_private_allowed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // #109 repro shape: HTTPS through a proxy with
        // block_private_dns=false must CONNECT to the locally
        // vetted IP, never the hostname the proxy could
        // re-resolve to a metadata address.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_seen = seen.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                server_seen
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).to_string());
                let _ = sock
                    .write_all(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n")
                    .await;
            }
        });
        let proxy = Proxy {
            host: "127.0.0.1".into(),
            port: proxy_port,
            basic_auth: None,
            unsupported: None,
        };
        let url = "https://localhost:8443/manifest.yaml";
        let parsed = parse_url(url, false).unwrap();
        let opts = Options {
            block_private_dns: false,
            ..Default::default()
        };
        let err = get_inner_with_proxy(
            "GET",
            url,
            &parsed,
            &[],
            Vec::new(),
            &opts,
            None,
            Some(&proxy),
        )
        .await
        .unwrap_err()
        .to_string();
        server.abort();
        assert!(err.contains("403"), "{err}");
        let seen = seen.lock().unwrap().clone();
        assert!(!seen.is_empty());
        for request in &seen {
            let target = request.split_whitespace().nth(1).unwrap_or("");
            assert!(
                target == "127.0.0.1:8443" || target == "[::1]:8443",
                "CONNECT target must be a vetted IP, got: {request}"
            );
            assert!(!request.contains("localhost"), "{request}");
        }
    }

    #[tokio::test]
    #[cfg(not(feature = "fips"))]
    async fn proxy_plain_http_tunnels_to_vetted_ip_origin_form() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // #109: plain HTTP through a proxy must not use
        // absolute-form with the hostname either; it CONNECTs
        // to the vetted IP and sends origin-form inside.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let connect = String::from_utf8_lossy(&buf[..n]).to_string();
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let n = sock.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await
                .unwrap();
            (connect, request)
        });
        let proxy = Proxy {
            host: "127.0.0.1".into(),
            port: proxy_port,
            basic_auth: None,
            unsupported: None,
        };
        let url = "http://localhost:8080/cm.yaml";
        let parsed = parse_url(url, true).unwrap();
        let opts = Options {
            allow_http: true,
            block_private_dns: false,
            ..Default::default()
        };
        let resp = get_inner_with_proxy(
            "GET",
            url,
            &parsed,
            &[],
            Vec::new(),
            &opts,
            None,
            Some(&proxy),
        )
        .await
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"ok");
        let (connect, request) = server.await.unwrap();
        let target = connect.split_whitespace().nth(1).unwrap_or("");
        assert!(
            target == "127.0.0.1:8080" || target == "[::1]:8080",
            "CONNECT target must be a vetted IP, got: {connect}"
        );
        assert!(request.starts_with("GET /cm.yaml "), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("host: localhost:8080"),
            "{request}"
        );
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
    #[cfg(any(feature = "ring", feature = "fips"))]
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
        assert!(get_with_tls(&url, &[], &opts, None).await.is_err());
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
