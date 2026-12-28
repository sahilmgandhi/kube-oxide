use super::*;

/// GET with caller-decided the caller decides private-DNS
/// vetting: server-supplied URLs (redirect hops, token realms)
/// that leave the registry origin are vetted even under
/// `plain_http`, so a hostname resolving to loopback/LAN cannot
/// be reached from a local-registry session.
pub(crate) async fn oci_http_get_vetted(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    plain_http: bool,
    block_private_dns: bool,
    tls: Option<&crate::http_client::TlsOptions>,
) -> Result<HttpResponse> {
    oci_http_request_vetted(
        "GET",
        url,
        headers,
        Vec::new(),
        max_bytes,
        plain_http,
        block_private_dns,
        tls,
    )
    .await
}

/// `oci_http_get_vetted` with method/body for OCI push (#149).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn oci_http_request_vetted(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    max_bytes: u64,
    plain_http: bool,
    block_private_dns: bool,
    tls: Option<&crate::http_client::TlsOptions>,
) -> Result<HttpResponse> {
    oci_validate_url(url, plain_http)?;
    for (name, value) in headers {
        if name.is_empty()
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            || value.contains(['\r', '\n', '\0'])
        {
            bail!("Error: refusing OCI request with malformed header");
        }
    }
    // In-process hyper/rustls (#83): redirects are NOT followed
    // here; callers handle 3xx so credentials are never forwarded
    // to a redirect target (e.g. S3 blob storage).
    crate::http_client::request_with_tls(
        method,
        url,
        headers,
        body,
        &crate::http_client::Options {
            max_bytes,
            timeout: std::time::Duration::from_secs(120),
            allow_http: plain_http,
            block_private_dns,
        },
        tls,
    )
    .await
}

pub(crate) fn url_query_escape(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Stored registry credentials from `helm registry login`
/// (~/.config/helm/registry/config.json, Docker config format).
/// Scheme is part of what the user logged in to: an
/// `https://`-keyed credential must not go over plain HTTP
/// (and vice versa), and a bare-host key (what
/// `helm registry login <host>` writes, with no scheme) must
/// not go over plain HTTP either, except to loopback/localhost
/// where plain HTTP is the local-registry login shape.
pub(crate) async fn oci_stored_auth(host: &str, plain_http: bool) -> Option<String> {
    for path in oci_registry_config_paths() {
        let Some(config) = read_registry_config_json(&path).await else {
            continue;
        };
        if let Some(auth) = oci_stored_auth_from(&config, host, plain_http) {
            return Some(auth);
        }
        // credHelpers (per-host) / credsStore (global) (#149):
        // docker-credential-<helper> get, server URL on stdin.
        if let Some(auth) = oci_credential_helper_auth(&config, host, plain_http).await {
            return Some(auth);
        }
    }
    None
}

/// Registry config search order (#149): HELM_REGISTRY_CONFIG,
/// Helm registry config (HELM_CONFIG_HOME / XDG_CONFIG_HOME /
/// ~/.config/helm), then Docker config (DOCKER_CONFIG /
/// ~/.docker). Only absolute paths: a cwd-relative config a
/// checkout could plant must not supply credentials/helpers.
pub(crate) fn oci_registry_config_paths() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_absolute() && !out.contains(&path) {
            out.push(path);
        }
    };
    if let Ok(file) = std::env::var("HELM_REGISTRY_CONFIG") {
        push(PathBuf::from(file));
    }
    if let Ok(dir) = std::env::var("HELM_CONFIG_HOME") {
        push(PathBuf::from(dir).join("registry/config.json"));
    }
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        push(PathBuf::from(dir).join("helm/registry/config.json"));
    }
    if let Some(home) = crate::util::home_dir() {
        push(home.join(".config/helm/registry/config.json"));
    }
    if let Ok(dir) = std::env::var("DOCKER_CONFIG") {
        push(PathBuf::from(dir).join("config.json"));
    }
    if let Some(home) = crate::util::home_dir() {
        push(home.join(".docker/config.json"));
    }
    out
}

async fn read_registry_config_json(path: &std::path::Path) -> Option<Value> {
    let file = tokio::fs::File::open(path).await.ok()?;
    if file.metadata().await.map(|m| m.len()).unwrap_or(u64::MAX) > 16 * 1024 * 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    use tokio::io::AsyncReadExt;
    file.take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Helper name from config: bare name only, never a path.
pub(crate) fn oci_credential_helper_name(config: &Value, host: &str) -> Option<String> {
    let parsed = crate::types::DockerConfig::parse(config);
    let target = oci_normalize_host(host)?;
    let mut helper = None;
    for (key, value) in &parsed.cred_helpers {
        let key_host = key
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or(""))
            .unwrap_or(key);
        if oci_normalize_host(key_host).as_deref() == Some(target.as_str()) {
            helper = value.clone();
        }
    }
    let helper = helper.or(parsed.creds_store)?;
    let valid = !helper.is_empty()
        && helper.len() <= 128
        && helper
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    valid.then_some(helper)
}

async fn oci_credential_helper_auth(
    config: &Value,
    host: &str,
    plain_http: bool,
) -> Option<String> {
    let helper = oci_credential_helper_name(config, host)?;
    let program = format!("docker-credential-{helper}");
    let server = format!("{}://{host}", if plain_http { "http" } else { "https" });
    let mut child = tokio::process::Command::new(&program)
        .arg("get")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    use tokio::io::AsyncWriteExt;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(server.as_bytes()).await;
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() || output.stdout.len() > 1024 * 1024 {
        return None;
    }
    let doc: Value = serde_json::from_slice(&output.stdout).ok()?;
    let username = doc.get("Username").and_then(Value::as_str)?;
    let secret = doc.get("Secret").and_then(Value::as_str)?;
    if username.is_empty() {
        return None;
    }
    // Identity-token helpers report <token> as username; the
    // secret is then a bearer-ish password Helm passes as basic.
    Some(b64_encode(format!("{username}:{secret}").as_bytes()))
}

pub(crate) fn oci_stored_auth_from(config: &Value, host: &str, plain_http: bool) -> Option<String> {
    let config = crate::types::DockerConfig::parse(config);
    let auths = config.auths.as_ref()?;
    let target_host = oci_normalize_host(host)?;
    let default_port = if plain_http { 80 } else { 443 };
    let target_port = oci_authority_port(host, default_port)?;
    let loopback = target_host == "localhost"
        || target_host.ends_with(".localhost")
        || oci_host_ip(&target_host).is_some_and(|ip| ip.is_loopback());
    // Scheme-keyed entries beat bare-host entries; within a
    // class the first match wins (keys are unique authorities
    // after normalization in any config Helm writes).
    let mut best: Option<(u8, String)> = None;
    for (key, entry) in auths {
        let owned_auth;
        let auth = match entry.auth.as_deref().filter(|auth| !auth.is_empty()) {
            Some(auth) => auth,
            None => match (&entry.username, &entry.password) {
                (Some(user), Some(pass)) => {
                    owned_auth = b64_encode(format!("{user}:{pass}").as_bytes());
                    &owned_auth
                }
                _ => continue,
            },
        };
        let (priority, authority) = if let Some((scheme, rest)) = key.split_once("://") {
            let scheme_ok = if plain_http {
                scheme.eq_ignore_ascii_case("http")
            } else {
                scheme.eq_ignore_ascii_case("https")
            };
            if !scheme_ok {
                continue;
            }
            let (authority, path) = match rest.split_once('/') {
                Some((authority, path)) => (authority, path),
                None => (rest, ""),
            };
            if !path.is_empty() && path != "v1/" && path != "v1" {
                continue;
            }
            (2, authority)
        } else {
            // Bare host: no scheme was recorded at login, so
            // only HTTPS (or loopback plain HTTP) may use it.
            if plain_http && !loopback {
                continue;
            }
            let (authority, path) = match key.split_once('/') {
                Some((authority, path)) => (authority, path),
                None => (key.as_str(), ""),
            };
            if !path.is_empty() {
                continue;
            }
            (1, authority)
        };
        let key_host = oci_normalize_host(authority);
        let docker_alias = target_host == "registry-1.docker.io"
            && matches!(
                key_host.as_deref(),
                Some(
                    "docker.io" | "index.docker.io" | "registry.docker.io" | "registry-1.docker.io"
                )
            );
        if !docker_alias && key_host.as_deref() != Some(target_host.as_str()) {
            continue;
        }
        if oci_authority_port(authority, default_port) != Some(target_port) {
            continue;
        }
        if best.as_ref().is_none_or(|(p, _)| priority > *p) {
            best = Some((priority, auth.to_string()));
        }
    }
    best.map(|(_, auth)| auth)
}

/// Extract `name="value"` from a WWW-Authenticate challenge,
/// matching `name` only at a parameter boundary (start, or after
/// whitespace/comma/semicolon) so `xrealm=` cannot spoof `realm=`
/// (#80).
pub(crate) fn oci_challenge_field(challenge: &str, name: &str) -> Option<String> {
    // Scan parameters, skipping quoted strings so a value like
    // error="x realm=\"https://evil\"" cannot spoof a field.
    // Parameter names are case-insensitive (RFC 9110).
    let bytes = challenge.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        let at_boundary = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b',' | b';');
        if at_boundary {
            let rest = &challenge[i..];
            if rest.len() > name.len()
                && rest
                    .get(..name.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
                && !rest[name.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let after = rest[name.len()..].trim_start_matches([' ', '\t']);
                if let Some(quoted) = after.strip_prefix('=') {
                    let quoted = quoted.trim_start_matches([' ', '\t']);
                    if let Some(value) = quoted.strip_prefix('"') {
                        let mut out = String::new();
                        let mut chars = value.chars();
                        loop {
                            match chars.next()? {
                                '\\' => out.push(chars.next()?),
                                '"' => return Some(out),
                                c => out.push(c),
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Is `url` on the registry's own scheme://host:port authority?
/// Server-supplied URLs (realms, redirects) on any other
/// authority get private-DNS vetting even in plain-http
/// local-registry mode. Scheme and each side's own default port
/// matter: a plain-http registry on `127.0.0.1` (port 80) must
/// not treat `https://127.0.0.1/...` (port 443, a different
/// service) as itself.
pub(crate) fn oci_same_authority(registry_host: &str, plain_http: bool, url: &str) -> bool {
    let (Some(registry), Some(host)) = (oci_normalize_host(registry_host), oci_url_host(url))
    else {
        return false;
    };
    if registry != host {
        return false;
    }
    let url_https = url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if url_https == plain_http {
        return false;
    }
    let authority = url
        .split("://")
        .nth(1)
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    oci_authority_port(registry_host, if plain_http { 80 } else { 443 })
        == oci_authority_port(authority, if url_https { 443 } else { 80 })
}
