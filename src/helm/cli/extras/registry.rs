use super::*;

/// Value of `--name value` / `--name=value` in raw argv, for
/// flags the typed layer does not model yet (see module note).
pub(crate) fn rest_flag(rest: &[String], names: &[&str]) -> Option<String> {
    let mut iter = rest.iter().take_while(|a| a.as_str() != "--");
    while let Some(arg) = iter.next() {
        if names.contains(&arg.as_str()) {
            return iter.next().cloned();
        }
        if let Some((flag, value)) = arg.split_once('=')
            && names.contains(&flag)
        {
            return Some(value.to_string());
        }
        // Attached short value: -ufoo.
        if let Some(name) = names
            .iter()
            .find(|name| name.len() == 2 && arg.starts_with(*name) && arg.len() > 2)
        {
            return Some(arg[name.len()..].to_string());
        }
    }
    None
}

/// Boolean flag value from raw argv, honoring `--flag=false`
/// (a plain presence check would treat that as enabled).
/// Last occurrence wins, like pflag.
pub(crate) fn rest_bool_flag(rest: &[String], names: &[&str]) -> bool {
    let mut value = false;
    for arg in rest.iter().take_while(|a| a.as_str() != "--") {
        if names.contains(&arg.as_str()) {
            value = true;
        } else if let Some((flag, inline)) = arg.split_once('=')
            && names.contains(&flag)
        {
            // Fail closed, as in GlobalOpts::has.
            value = matches!(inline, "true" | "True" | "TRUE" | "t" | "T" | "1" | "yes");
        }
    }
    value
}

/// Builtin helm subcommands: these always shadow an installed
/// plugin of the same name (upstream cobra registers builtins
/// first). `ls`/`dependencies` are builtin aliases.
pub(crate) const HELM_BUILTIN_SUBCOMMANDS: &[&str] = &[
    "template",
    "lint",
    "show",
    "install",
    "upgrade",
    "uninstall",
    "list",
    "ls",
    "history",
    "status",
    "get",
    "rollback",
    "repo",
    "search",
    "package",
    "version",
    "env",
    "create",
    "pull",
    "push",
    "dependency",
    "dependencies",
    "test",
    "registry",
    "plugin",
    "verify",
    "completion",
    "help",
];

// ---- helm registry login/logout ----

pub(crate) fn registry_config_path() -> PathBuf {
    helm_config_dir().join("registry/config.json")
}

/// Normalize a login target: `host[:port]`, optionally with an
/// `oci://`/`https://`/`http://` scheme. Returns the config key
/// (bare host, or `scheme://host` when a scheme was given — the
/// shapes `oci_stored_auth` reads back), the bare host, and the
/// explicit scheme if any. Paths/userinfo are refused: a login
/// is for a registry authority, not a URL.
pub(crate) fn normalize_registry_host(input: &str) -> Result<(String, String, Option<String>)> {
    let (scheme, rest) = match input.split_once("://") {
        Some((scheme, rest)) if matches!(scheme, "oci" | "https" | "http") => {
            (Some(scheme.to_string()), rest)
        }
        Some(_) => bail!("Error: unsupported registry scheme in {input:?}"),
        None => (None, input),
    };
    let host = rest.trim_end_matches('/');
    if host.is_empty() || host.contains(['/', '?', '#', '@', ' ', '\t']) {
        bail!("Error: invalid registry host: {input}");
    }
    crate::helm::oci_validate_host_port(host)?;
    let key = match scheme.as_deref() {
        Some("https") => format!("https://{host}"),
        Some("http") => format!("http://{host}"),
        _ => host.to_string(),
    };
    Ok((key, host.to_string(), scheme))
}

pub(crate) fn read_registry_config(path: &Path) -> Value {
    read_text_capped(path, 16 * 1024 * 1024)
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"auths": {}}))
}

/// Store `auth` under `key`, preserving other entries/fields.
/// The file holds credentials: private atomic write (0600).
pub(crate) fn registry_login_store(
    path: &Path,
    key: &str,
    username: &str,
    password: &str,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut config = read_registry_config(path);
    let auths = config
        .as_object_mut()
        .unwrap()
        .entry("auths")
        .or_insert_with(|| json!({}));
    if !auths.is_object() {
        *auths = json!({});
    }
    auths.as_object_mut().unwrap().insert(
        key.to_string(),
        json!({"auth": base64_encode(format!("{username}:{password}").as_bytes())}),
    );
    crate::fsutil::atomic_write_private(path, serde_json::to_string_pretty(&config)?.as_bytes())?;
    Ok(())
}

/// Canonical registry authority for logout matching: scheme
/// and path dropped, host lowercased, and a default port
/// (`:443` https/bare, `:80` http) removed, so
/// `login https://reg.example:443` + `logout reg.example`
/// removes the entry (#97).
pub(crate) fn canonical_registry_authority(key: &str) -> String {
    let (scheme, rest) = match key.split_once("://") {
        Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
        None => (None, key),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        match bracketed.split_once(']') {
            Some((inside, after)) => (
                format!("[{}]", inside.to_ascii_lowercase()),
                after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()),
            ),
            None => (authority.to_ascii_lowercase(), None),
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (
                host.trim_end_matches('.').to_ascii_lowercase(),
                port.parse::<u16>().ok(),
            ),
            _ => (authority.trim_end_matches('.').to_ascii_lowercase(), None),
        }
    };
    let default_port = match scheme.as_deref() {
        Some("http") => 80,
        _ => 443,
    };
    match port {
        Some(port) if port != default_port => format!("{host}:{port}"),
        _ => host,
    }
}

/// Remove every entry for `host` (bare and scheme-keyed).
/// Returns whether anything was removed.
pub(crate) fn registry_logout_store(path: &Path, host: &str) -> Result<bool> {
    let mut config = read_registry_config(path);
    let Some(auths) = config.get_mut("auths").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let target = canonical_registry_authority(host);
    let keys: Vec<String> = auths
        .keys()
        .filter(|key| canonical_registry_authority(key) == target)
        .cloned()
        .collect();
    for key in &keys {
        auths.remove(key);
    }
    if keys.is_empty() {
        return Ok(false);
    }
    crate::fsutil::atomic_write_private(path, serde_json::to_string_pretty(&config)?.as_bytes())?;
    Ok(true)
}

pub(crate) fn registry_is_loopback(host: &str) -> bool {
    let Some(normalized) = crate::helm::oci_normalize_host(host) else {
        return false;
    };
    normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Verify credentials against `GET /v2/`, following the Bearer
/// token challenge when the realm is trusted for this registry
/// (same rule as OCI pulls, so credentials never go to an
/// arbitrary realm). Helm only stores credentials that verify.
pub(crate) async fn registry_verify_login(
    host: &str,
    plain_http: bool,
    username: &str,
    password: &str,
    tls: &crate::http_client::TlsOptions,
) -> Result<()> {
    let scheme = if plain_http { "http" } else { "https" };
    let basic = base64_encode(format!("{username}:{password}").as_bytes());
    let auth = format!("Basic {basic}");
    // A public registry must not resolve into private space
    // (DNS rebinding), but a host the user typed as a literal
    // internal address/localhost is an explicit private
    // registry (the --ca-file/--insecure use case), like the
    // plain-http local opt-in.
    let explicit_internal = registry_is_loopback(host)
        || crate::helm::oci_normalize_host(host)
            .and_then(|normalized| normalized.parse::<std::net::IpAddr>().ok())
            .is_some_and(crate::http_client::ip_is_internal);
    let opts = crate::http_client::Options {
        max_bytes: 1024 * 1024,
        timeout: std::time::Duration::from_secs(30),
        allow_http: plain_http,
        block_private_dns: !plain_http && !explicit_internal,
    };
    let url = format!("{scheme}://{host}/v2/");
    let resp =
        crate::http_client::get_with_tls(&url, &[("Authorization", &auth)], &opts, Some(tls))
            .await
            .map_err(|e| anyhow::anyhow!("Error: login to {host} failed: {e}"))?;
    match resp.status {
        200 => Ok(()),
        401 => {
            let challenge = resp.header("www-authenticate").unwrap_or_default();
            let Some(realm) = crate::helm::oci_challenge_field(&challenge, "realm")
                .filter(|realm| realm.starts_with("http://") || realm.starts_with("https://"))
            else {
                bail!("Error: login to {host} failed: unauthorized (check username/password)");
            };
            if !crate::helm::oci_realm_trusted(host, &realm) {
                bail!(
                    "Error: login to {host} failed: token realm is not trusted for this registry"
                );
            }
            // Fragment is client-side only; never append query
            // parameters after it (#97).
            let mut token_url = realm.split('#').next().unwrap_or("").to_string();
            let mut sep = if token_url.contains('?') { '&' } else { '?' };
            for field in ["service", "scope"] {
                if let Some(value) = crate::helm::oci_challenge_field(&challenge, field) {
                    token_url.push(sep);
                    sep = '&';
                    token_url.push_str(&format!(
                        "{field}={}",
                        crate::helm::url_query_escape(&value)
                    ));
                }
            }
            // The realm is server-controlled: private-DNS
            // vetting stays on unless the realm is the very
            // authority the user typed.
            let realm_authority = token_url
                .split_once("://")
                .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""))
                .unwrap_or("");
            let same_authority = realm_authority.eq_ignore_ascii_case(host);
            if token_url.starts_with("http://") && !same_authority {
                bail!(
                    "Error: login to {host} failed: token realm is plaintext http on another host"
                );
            }
            let token_opts = crate::http_client::Options {
                allow_http: plain_http && token_url.starts_with("http://"),
                // Plain-http opt-in covers only the authority
                // the user typed; a realm on another host is
                // server-chosen and stays private-DNS vetted.
                block_private_dns: if plain_http {
                    !same_authority
                } else {
                    !(explicit_internal && same_authority)
                },
                ..opts.clone()
            };
            let token_resp = crate::http_client::get_with_tls(
                &token_url,
                &[("Authorization", &auth)],
                &token_opts,
                Some(tls),
            )
            .await
            .map_err(|e| anyhow::anyhow!("Error: login to {host} failed: {e}"))?;
            if token_resp.status != 200 {
                bail!(
                    "Error: login to {host} failed: unauthorized (HTTP {} from token realm)",
                    token_resp.status
                );
            }
            let body: Value = serde_json::from_slice(&token_resp.body).unwrap_or(json!({}));
            if !crate::types::OciTokenResponse::parse(&body).has_any() {
                bail!("Error: login to {host} failed: token realm returned no token");
            }
            Ok(())
        }
        status => bail!("Error: login to {host} failed (HTTP {status})"),
    }
}

/// Read a user-named TLS file (CA/cert/key) with a size cap.
/// Errors name the flag and path only, never the contents.
pub(crate) fn read_tls_file(flag: &str, path: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    const MAX: u64 = 4 * 1024 * 1024;
    let handle =
        std::fs::File::open(path).map_err(|e| anyhow::anyhow!("Error: {flag} {path}: {e}"))?;
    let mut bytes = Vec::new();
    handle
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| anyhow::anyhow!("Error: {flag} {path}: {e}"))?;
    if bytes.len() as u64 > MAX {
        bail!("Error: {flag} {path}: file too large");
    }
    if bytes.is_empty() {
        bail!("Error: {flag} {path}: file is empty");
    }
    Ok(bytes)
}

/// Parse + validate `registry login|logout` TLS flags
/// (--insecure/--ca-file/--cert-file/--key-file, upstream
/// Helm v3). Files are read and the rustls config built here,
/// before any network I/O or password prompt.
pub(crate) fn registry_tls_options(rest: &[String]) -> Result<crate::http_client::TlsOptions> {
    let tls = crate::http_client::TlsOptions {
        insecure: rest_bool_flag(rest, &["--insecure"]),
        ca_pem: rest_flag(rest, &["--ca-file"])
            .map(|path| read_tls_file("--ca-file", &path))
            .transpose()?,
        cert_pem: rest_flag(rest, &["--cert-file"])
            .map(|path| read_tls_file("--cert-file", &path))
            .transpose()?,
        key_pem: rest_flag(rest, &["--key-file"])
            .map(|path| read_tls_file("--key-file", &path))
            .transpose()?,
    };
    crate::http_client::validate_tls_options(&tls)?;
    Ok(tls)
}

pub(crate) async fn helm_cmd_registry(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    let action = args.first().map(|s| s.as_str()).unwrap_or("");
    let target = args.get(1).cloned().unwrap_or_default();
    match action {
        "login" => {
            let (key, host, scheme) = normalize_registry_host(&target)?;
            // TLS flags validate (files readable, PEM usable)
            // before the password is read or the network touched.
            let tls = registry_tls_options(&opts.rest)?;
            let username = rest_flag(&opts.rest, &["--username", "-u"])
                .or_else(|| std::env::var("HELM_REGISTRY_USERNAME").ok())
                .filter(|u| !u.is_empty());
            let password = if rest_bool_flag(&opts.rest, &["--password-stdin"]) {
                use std::io::Read;
                let mut text = String::new();
                std::io::stdin()
                    .take(1024 * 1024 + 1)
                    .read_to_string(&mut text)?;
                if text.len() > 1024 * 1024 {
                    bail!("Error: --password-stdin exceeds 1 MiB");
                }
                Some(text.trim_end_matches(['\n', '\r']).to_string())
            } else {
                rest_flag(&opts.rest, &["--password", "-p"])
                    .or_else(|| std::env::var("HELM_REGISTRY_PASSWORD").ok())
            };
            let (Some(username), Some(password)) = (username, password) else {
                bail!(
                    "Error: helm registry login requires --username and \
                     --password/--password-stdin (or HELM_REGISTRY_USERNAME / \
                     HELM_REGISTRY_PASSWORD)"
                );
            };
            let explicit_plain_http =
                rest_bool_flag(&opts.rest, &["--plain-http"]) || scheme.as_deref() == Some("http");
            if explicit_plain_http && !tls.is_default() {
                bail!(
                    "Error: --insecure/--ca-file/--cert-file/--key-file cannot be \
                     combined with --plain-http"
                );
            }
            // Loopback defaults to plain HTTP only when the user
            // gave no TLS flags (those signal an HTTPS registry).
            let plain_http = explicit_plain_http
                || (scheme.is_none() && tls.is_default() && registry_is_loopback(&host));
            registry_verify_login(&host, plain_http, &username, &password, &tls).await?;
            registry_login_store(&registry_config_path(), &key, &username, &password)?;
            println!("Login Succeeded");
            Ok(())
        }
        "logout" => {
            let (_, host, _) = normalize_registry_host(&target)?;
            // Upstream accepts the same TLS flags on logout;
            // validate them (files exist/parse) even though
            // logout itself only edits the local config.
            let _tls = registry_tls_options(&opts.rest)?;
            if registry_logout_store(&registry_config_path(), &host)? {
                println!("Removing login credentials for {host}");
                Ok(())
            } else {
                bail!("Error: not logged in to {host}");
            }
        }
        "" => bail!("Error: helm registry login|logout HOST"),
        other => bail!("Error: unknown command \"{other}\" for \"helm registry\" (login|logout)"),
    }
}

// ---- helm search hub (Artifact Hub) ----

/// Rows for `search hub`: URL, chart version, app version,
/// description — Helm's columns.
pub(crate) fn parse_artifacthub_results(body: &Value) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let search = crate::types::ArtifactHubSearch::parse(body);
    let Some(packages) = search.packages else {
        return rows;
    };
    for package in &packages {
        let name = package.name.as_deref().unwrap_or("");
        let repo = package
            .repository
            .as_ref()
            .and_then(|r| r.name.as_deref())
            .unwrap_or("");
        if name.is_empty() || repo.is_empty() {
            continue;
        }
        rows.push(vec![
            format!("https://artifacthub.io/packages/helm/{repo}/{name}"),
            package.version.clone().unwrap_or_default(),
            package.app_version.clone().unwrap_or_default(),
            package.description.clone().unwrap_or_default(),
        ]);
    }
    rows
}

pub(crate) async fn helm_search_hub(opts: &GlobalOpts, keyword: &str) -> Result<()> {
    let base = std::env::var("KUBE_OXIDE_ARTIFACTHUB_URL")
        .unwrap_or_else(|_| "https://artifacthub.io".to_string());
    let base = base.trim_end_matches('/');
    let url = format!(
        "{base}/api/v1/packages/search?ts_query_web={}&kind=0&offset=0&limit=20&deprecated=false",
        crate::helm::url_query_escape(keyword)
    );
    let response = crate::http_client::get_follow(
        &url,
        &[("Accept", "application/json")],
        &crate::http_client::Options {
            max_bytes: 16 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(30),
            // Plain HTTP only for an explicitly overridden base
            // (local mirror/test server), never for artifacthub.io.
            allow_http: base.starts_with("http://"),
            block_private_dns: helm_block_private_dns(),
        },
    )
    .await
    .map_err(|e| {
        anyhow::anyhow!(
            "Error: searching Artifact Hub failed: {e}{}",
            helm_private_dns_hint(&e)
        )
    })?;
    if response.status != 200 {
        bail!(
            "Error: searching Artifact Hub failed (HTTP {})",
            response.status
        );
    }
    let body: Value = serde_json::from_slice(&response.body)
        .map_err(|_| anyhow::anyhow!("Error: Artifact Hub returned invalid JSON"))?;
    let rows = parse_artifacthub_results(&body);
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "url": row[0], "chart_version": row[1],
                    "app_version": row[2], "description": row[3],
                })
            })
            .collect();
        return print_helm_items(opts, items);
    }
    if rows.is_empty() {
        println!("No results found");
        return Ok(());
    }
    print_table(
        &[
            "URL".into(),
            "CHART VERSION".into(),
            "APP VERSION".into(),
            "DESCRIPTION".into(),
        ],
        &rows,
        false,
    );
    Ok(())
}

// ---- helm plugin ----
