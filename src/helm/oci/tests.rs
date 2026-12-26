use super::*;

#[test]
fn oci_ref_parsing_and_escaping() {
    let r = parse_oci_ref("oci://registry.example.com:5000/team/chart:1.2.3").unwrap();
    assert_eq!(r.host, "registry.example.com:5000");
    assert_eq!(r.repository, "team/chart");
    assert_eq!(r.reference.as_deref(), Some("1.2.3"));
    let r = parse_oci_ref("oci://ghcr.io/team/chart").unwrap();
    assert_eq!(r.reference, None);
    assert!(parse_oci_ref("https://ghcr.io/team/chart").is_err());
    assert!(parse_oci_ref("oci://ghcr.io/Team/Chart").is_err());
    assert_eq!(url_query_escape("a b/c"), "a%20b%2Fc");
    assert_eq!(
        oci_challenge_field(
            "Bearer realm=\"https://auth.example/token\", service=\"reg\"",
            "service"
        )
        .as_deref(),
        Some("reg")
    );
}

#[test]
fn digest_and_stored_auth_and_authority() {
    // sha256("abc")
    let digest = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert!(oci_verify_digest(b"abc", digest).is_ok());
    assert!(oci_verify_digest(b"evil", digest).is_err());
    assert!(oci_verify_digest(b"abc", "sha256:xyz").is_err());

    let config = json!({"auths": {
        "https://reg.example.com": {"auth": "aHR0cHM="},
        "http://plain.example.com": {"auth": "cGxhaW4="},
        "bare.example.com": {"auth": "YmFyZQ=="},
        "localhost:5000": {"auth": "bG9jYWw="},
        "127.0.0.1:5000": {"auth": "bG9vcA=="},
        "[::1]:5000": {"auth": "djY="},
        "https://secure.example.com:443": {"auth": "c2VjdXJl"},
    }});
    // https-keyed credential is not sent over plain HTTP.
    assert_eq!(
        oci_stored_auth_from(&config, "reg.example.com", false).as_deref(),
        Some("aHR0cHM=")
    );
    assert_eq!(oci_stored_auth_from(&config, "reg.example.com", true), None);
    // http-keyed credential is explicit plain-HTTP login: it
    // is used over HTTP, never upgraded to an HTTPS request
    // the user did not log in to.
    assert_eq!(
        oci_stored_auth_from(&config, "plain.example.com", true).as_deref(),
        Some("cGxhaW4=")
    );
    assert_eq!(
        oci_stored_auth_from(&config, "plain.example.com", false),
        None
    );
    // Bare-host keys (what `helm registry login <host>`
    // writes) carry no scheme, so they must not leak over
    // plain HTTP to a non-loopback host; HTTPS is fine.
    assert_eq!(
        oci_stored_auth_from(&config, "bare.example.com", false).as_deref(),
        Some("YmFyZQ==")
    );
    assert_eq!(
        oci_stored_auth_from(&config, "bare.example.com", true),
        None
    );
    assert_eq!(
        oci_stored_auth_from(&config, "bare.example.com:5000", true),
        None
    );
    // Loopback/localhost bare keys are the local-registry
    // login shape and stay usable over plain HTTP.
    for (host, auth) in [
        ("localhost:5000", "bG9jYWw="),
        ("127.0.0.1:5000", "bG9vcA=="),
        ("[::1]:5000", "djY="),
    ] {
        assert_eq!(
            oci_stored_auth_from(&config, host, true).as_deref(),
            Some(auth),
            "{host}"
        );
    }
    // Default-port spelling differences still match.
    assert_eq!(
        oci_stored_auth_from(&config, "secure.example.com", false).as_deref(),
        Some("c2VjdXJl")
    );
}

#[test]
fn authority_and_internal_hosts() {
    assert!(oci_same_authority(
        "localhost:5000",
        true,
        "http://localhost:5000/token"
    ));
    assert!(!oci_same_authority(
        "localhost:5000",
        true,
        "http://localhost:2375/token"
    ));
    assert!(oci_same_authority(
        "reg.example.com",
        false,
        "https://reg.example.com/token"
    ));
    assert!(!oci_same_authority(
        "reg.example.com",
        false,
        "https://auth.example.com/token"
    ));
    // Scheme/default-port confusion: plain-http registry on
    // 127.0.0.1:80 is not the https service on 127.0.0.1:443.
    assert!(!oci_same_authority(
        "127.0.0.1",
        true,
        "https://127.0.0.1/admin"
    ));
    assert!(oci_same_authority(
        "127.0.0.1",
        true,
        "http://127.0.0.1:80/token"
    ));

    // Embedded-IPv4 literals are internal even in plain mode.
    assert!(oci_host_is_internal("::127.0.0.1"));
    assert!(oci_host_is_internal("64:ff9b::7f00:1"));
    assert!(oci_host_is_metadata("64:ff9b::a9fe:a9fe"));
    // Embedded-IPv4 literal forms are refused outright, even
    // in plain-http mode (use the dotted-quad form instead).
    assert!(oci_validate_url("http://[::127.0.0.1]:2375/", true).is_err());
    assert!(oci_validate_url("http://metadata/latest", true).is_err());
    assert!(parse_oci_ref("oci://a..b/team/chart").is_err());
    assert!(parse_oci_ref("oci://-bad.example.com/team/chart").is_err());
}

#[test]
fn realm_trust_public_suffix_gaps() {
    // Two-level public suffixes and multi-tenant hosts where a
    // sibling subdomain is a different operator: registry
    // credentials must not follow the realm there.
    for (registry, realm) in [
        ("registry.example.co.il", "https://auth.evil.co.il/token"),
        ("registry.example.org.au", "https://auth.evil.org.au/token"),
        ("registry.example.com.tw", "https://auth.evil.com.tw/token"),
        ("myreg.ngrok.io", "https://evil.ngrok.io/token"),
        ("myreg.onrender.com", "https://evil.onrender.com/token"),
        ("myreg.myshopify.com", "https://evil.myshopify.com/token"),
        ("myreg.blogspot.com", "https://evil.blogspot.com/token"),
        ("myreg.bitbucket.io", "https://evil.bitbucket.io/token"),
        ("myreg.supabase.co", "https://evil.supabase.co/token"),
        ("myreg.duckdns.org", "https://evil.duckdns.org/token"),
        // Private/multi-tenant suffixes: each tenant label is
        // a different operator.
        ("victim.github.io", "https://evil.github.io/token"),
        (
            "registry.victim.github.io",
            "https://auth.evil.github.io/token",
        ),
        (
            "victim.s3.amazonaws.com",
            "https://evil.s3.amazonaws.com/token",
        ),
        (
            "victim.s3.us-east-1.amazonaws.com",
            "https://evil.s3.us-east-1.amazonaws.com/token",
        ),
        (
            "111.dkr.ecr.us-east-1.amazonaws.com",
            "https://222.dkr.ecr.us-east-1.amazonaws.com/token",
        ),
        ("victim.appspot.com", "https://evil.appspot.com/token"),
        ("victim.herokuapp.com", "https://evil.herokuapp.com/token"),
        (
            "victim.azurewebsites.net",
            "https://evil.azurewebsites.net/token",
        ),
        ("victim.cloudfront.net", "https://evil.cloudfront.net/token"),
        ("victim.netlify.app", "https://evil.netlify.app/token"),
        ("victim.vercel.app", "https://evil.vercel.app/token"),
        ("victim.pages.dev", "https://evil.pages.dev/token"),
        ("victim.workers.dev", "https://evil.workers.dev/token"),
        ("victim.r2.dev", "https://evil.r2.dev/token"),
        (
            "victim.firebaseapp.com",
            "https://evil.firebaseapp.com/token",
        ),
        ("victim.web.app", "https://evil.web.app/token"),
        ("victim.blogspot.com", "https://evil.blogspot.com/token"),
        ("victim.wordpress.com", "https://evil.wordpress.com/token"),
        ("victim.gitlab.io", "https://evil.gitlab.io/token"),
        ("victim.readthedocs.io", "https://evil.readthedocs.io/token"),
        ("victim.ngrok.io", "https://evil.ngrok.io/token"),
        ("victim.tumblr.com", "https://evil.tumblr.com/token"),
        ("victim.neocities.org", "https://evil.neocities.org/token"),
        (
            "victim.pythonanywhere.com",
            "https://evil.pythonanywhere.com/token",
        ),
        ("victim.b-cdn.net", "https://evil.b-cdn.net/token"),
        (
            "victim.azurestaticapps.net",
            "https://evil.azurestaticapps.net/token",
        ),
        ("victim.amplifyapp.com", "https://evil.amplifyapp.com/token"),
        (
            "victim.elasticbeanstalk.com",
            "https://evil.elasticbeanstalk.com/token",
        ),
    ] {
        assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
    }
}

#[test]
fn realm_trust_cc_tld_and_tenant_suffixes() {
    for (registry, realm) in [
        // ccTLD second-level public suffixes, incl. ones the
        // old hand list missed, and wildcard suffixes.
        ("registry.example.co.uk", "https://auth.evil.co.uk/token"),
        ("registry.evil.co.uk", "https://auth.victim.co.uk/token"),
        ("registry.example.com.au", "https://auth.evil.com.au/token"),
        ("registry.example.co.jp", "https://auth.evil.co.jp/token"),
        ("registry.example.com.br", "https://auth.evil.com.br/token"),
        ("registry.example.co.nz", "https://auth.evil.co.nz/token"),
        ("registry.example.com.tr", "https://auth.evil.com.tr/token"),
        ("registry.example.org.pl", "https://auth.evil.org.pl/token"),
        ("registry.example.gob.mx", "https://auth.evil.gob.mx/token"),
        ("registry.example.sch.uk", "https://auth.evil.sch.uk/token"),
        ("registry.school.sch.uk", "https://auth.other.sch.uk/token"),
        (
            "registry.example.kawasaki.jp",
            "https://auth.evil.kawasaki.jp/token",
        ),
        ("registry.example.com.bd", "https://auth.evil.com.bd/token"),
        ("registry.victim.bd", "https://auth.evil.bd/token"),
        (
            "registry.example.k12.ca.us",
            "https://auth.evil.k12.ca.us/token",
        ),
        // Storage/workspace tenant suffixes: one label per
        // account, so a sibling is a different operator.
        (
            "victim.r2.cloudflarestorage.com",
            "https://evil.r2.cloudflarestorage.com/token",
        ),
        (
            "victim.firebasestorage.app",
            "https://evil.firebasestorage.app/token",
        ),
        ("victim.github.dev", "https://evil.github.dev/token"),
        ("victim.gitpod.io", "https://evil.gitpod.io/token"),
        ("victim.hf.space", "https://evil.hf.space/token"),
        ("victim.streamlit.app", "https://evil.streamlit.app/token"),
        // A public suffix itself is not a registrable domain.
        ("github.io", "https://evil.github.io/token"),
        ("example.co.uk", "https://co.uk/token"),
    ] {
        assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
    }
    // Same registrable domain under a two-level suffix is fine.
    assert!(oci_realm_trusted(
        "registry.example.co.il",
        "https://auth.example.co.il/token"
    ));
    assert!(oci_realm_trusted(
        "registry.example.co.uk",
        "https://auth.example.co.uk/token"
    ));
    assert!(oci_realm_trusted(
        "registry.example.com",
        "https://auth.example.com/token"
    ));
    // Exact tenant host and well-known Docker auth host.
    assert!(oci_realm_trusted(
        "victim.github.io",
        "https://victim.github.io/token"
    ));
    assert!(oci_realm_trusted(
        "registry.hub.docker.com",
        "https://auth.docker.io/token"
    ));
    assert!(oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io/token"
    ));
}

#[cfg(not(feature = "fips"))]
fn loopback_direct() -> bool {
    let proxied = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|v| !v.trim().is_empty()));
    if !proxied {
        return true;
    }
    ["NO_PROXY", "no_proxy"].iter().any(|name| {
        std::env::var(name).is_ok_and(|v| v.split(',').any(|e| e.trim() == "127.0.0.1"))
    })
}

#[cfg(not(feature = "fips"))]
/// Serve `responses` in order on loopback, recording request paths.
async fn serve(
    responses: Vec<String>,
) -> (
    u16,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = paths.clone();
    let task = tokio::spawn(async move {
        for response in responses {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            recorded
                .lock()
                .unwrap()
                .push(request.split_whitespace().nth(1).unwrap_or("").to_string());
            let _ = sock.write_all(response.as_bytes()).await;
        }
    });
    (port, paths, task)
}

#[cfg(not(feature = "fips"))]
fn http_response(status: &str, extra_headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
#[cfg(not(feature = "fips"))]
async fn manifest_digest_reference_is_verified() {
    if !loopback_direct() {
        return;
    }
    // Pulling by digest pins the manifest: a registry (or a
    // plain-http intermediary) returning different bytes must
    // not be able to substitute another chart.
    let (port, _paths, task) = serve(vec![http_response("200 OK", "", r#"{"layers":[]}"#)]).await;
    let digest = "a".repeat(64);
    let result = load_oci_chart(
        &format!("oci://127.0.0.1:{port}/team/chart@sha256:{digest}"),
        &OciOpts::default(),
    )
    .await;
    task.await.unwrap();
    let err = result.unwrap_err().to_string();
    assert!(err.contains("digest verification"), "{err}");
}

#[tokio::test]
#[cfg(not(feature = "fips"))]
async fn redirect_relative_resolves_against_current_url() {
    if !loopback_direct() {
        return;
    }
    let (port, paths, task) = serve(vec![
        http_response("302 Found", "Location: /other/step\r\n", ""),
        http_response("302 Found", "Location: final\r\n", ""),
        http_response("200 OK", "", r#"{"layers":[]}"#),
    ])
    .await;
    let _ = load_oci_chart(
        &format!("oci://127.0.0.1:{port}/team/chart:1.0.0"),
        &OciOpts::default(),
    )
    .await;
    task.await.unwrap();
    assert_eq!(
        *paths.lock().unwrap(),
        vec![
            "/v2/team/chart/manifests/1.0.0",
            "/other/step",
            "/other/final"
        ]
    );
}

#[tokio::test]
#[cfg(not(feature = "fips"))]
async fn realm_to_other_loopback_port_not_contacted() {
    if !loopback_direct() {
        return;
    }
    // A plain-http local registry must not steer even an
    // anonymous token request at another loopback service.
    let (target_port, target_paths, target_task) =
        serve(vec![http_response("200 OK", "", r#"{"token":"x"}"#)]).await;
    let challenge = format!(
        "WWW-Authenticate: Bearer realm=\"http://127.0.0.1:{target_port}/token\",service=\"reg\"\r\n"
    );
    let (port, _paths, task) = serve(vec![
        http_response("401 Unauthorized", &challenge, ""),
        http_response("200 OK", "", r#"{"layers":[]}"#),
    ])
    .await;
    let opts = OciOpts {
        username: Some("user".into()),
        password: Some("pass".into()),
        ..Default::default()
    };
    let _ = load_oci_chart(&format!("oci://127.0.0.1:{port}/team/chart:1.0.0"), &opts).await;
    task.abort();
    target_task.abort();
    assert!(
        target_paths.lock().unwrap().is_empty(),
        "token realm on another loopback port was contacted"
    );
}
