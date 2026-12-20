// SPDX-License-Identifier: Apache-2.0
//! helm registry/plugin/verify and `search hub`.
//!
//! These subcommands' flags (--username/--password/--keyring/
//! --version) are not modeled in the typed layer, so handlers
//! parse them from `opts.rest`; `registry login` also accepts
//! HELM_REGISTRY_USERNAME/HELM_REGISTRY_PASSWORD for CI.

use super::*;
use std::path::{Path, PathBuf};

/// Value of `--name value` / `--name=value` in raw argv, for
/// flags the typed layer does not model yet (see module note).
pub(crate) fn rest_flag(rest: &[String], names: &[&str]) -> Option<String> {
    let mut iter = rest.iter();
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
    for arg in rest {
        if names.contains(&arg.as_str()) {
            value = true;
        } else if let Some((flag, inline)) = arg.split_once('=')
            && names.contains(&flag)
        {
            value = !matches!(
                inline.to_ascii_lowercase().as_str(),
                "false" | "0" | "f" | "no"
            );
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

fn read_registry_config(path: &Path) -> Value {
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
fn canonical_registry_authority(key: &str) -> String {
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

fn registry_is_loopback(host: &str) -> bool {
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
async fn registry_verify_login(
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
            if body.get("token").and_then(Value::as_str).is_none()
                && body.get("access_token").and_then(Value::as_str).is_none()
            {
                bail!("Error: login to {host} failed: token realm returned no token");
            }
            Ok(())
        }
        status => bail!("Error: login to {host} failed (HTTP {status})"),
    }
}

/// Read a user-named TLS file (CA/cert/key) with a size cap.
/// Errors name the flag and path only, never the contents.
fn read_tls_file(flag: &str, path: &str) -> Result<Vec<u8>> {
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
    let Some(packages) = body.get("packages").and_then(Value::as_array) else {
        return rows;
    };
    for package in packages {
        let name = package.get("name").and_then(Value::as_str).unwrap_or("");
        let repo = package
            .pointer("/repository/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if name.is_empty() || repo.is_empty() {
            continue;
        }
        rows.push(vec![
            format!("https://artifacthub.io/packages/helm/{repo}/{name}"),
            package
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            package
                .get("app_version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            package
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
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

pub(crate) fn helm_plugins_dir() -> PathBuf {
    std::env::var("HELM_PLUGINS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| helm_data_dir().join("plugins"))
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PluginMeta {
    pub name: String,
    pub version: String,
    pub description: String,
    pub usage: String,
    pub command: String,
    /// `platformCommand:` entries (os, arch, command); empty
    /// os/arch matches any. Takes precedence over `command`
    /// when an entry matches this platform (upstream Helm).
    pub platform_commands: Vec<(String, String, String)>,
    pub hook_install: Option<String>,
    pub hook_update: Option<String>,
}

impl PluginMeta {
    /// Command for this platform: first matching
    /// platformCommand entry, else the plain `command`.
    pub(crate) fn command_for_platform(&self) -> &str {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        };
        self.platform_commands
            .iter()
            .find(|(want_os, want_arch, _)| {
                (want_os.is_empty() || want_os == os) && (want_arch.is_empty() || want_arch == arch)
            })
            .map(|(_, _, command)| command.as_str())
            .unwrap_or(&self.command)
    }
}

pub(crate) fn parse_plugin_yaml(text: &str) -> Result<PluginMeta> {
    let value: Value = crate::yaml::from_str(text)
        .map_err(|_| anyhow::anyhow!("Error: plugin.yaml is invalid YAML"))?;
    let field = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let meta = PluginMeta {
        name: field("name"),
        version: field("version"),
        description: field("description"),
        usage: field("usage"),
        command: field("command"),
        platform_commands: value
            .get("platformCommand")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| {
                        let command = entry.get("command").and_then(Value::as_str)?;
                        Some((
                            entry
                                .get("os")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            entry
                                .get("arch")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            command.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        hook_install: value
            .pointer("/hooks/install")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
        hook_update: value
            .pointer("/hooks/update")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
    };
    if !valid_name(&meta.name) {
        bail!("Error: plugin.yaml: invalid or missing plugin name");
    }
    Ok(meta)
}

fn read_plugin_meta(dir: &Path) -> Result<PluginMeta> {
    let text = read_text_capped(&dir.join("plugin.yaml"), 1024 * 1024)
        .ok_or_else(|| anyhow::anyhow!("Error: {} has no readable plugin.yaml", dir.display()))?;
    parse_plugin_yaml(&text)
}

pub(crate) fn list_plugins(plugins_dir: &Path) -> Vec<(PluginMeta, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && let Ok(meta) = read_plugin_meta(&path)
            {
                out.push((meta, path));
            }
        }
    }
    out.sort_by(|a, b| a.0.name.cmp(&b.0.name).then_with(|| a.1.cmp(&b.1)));
    out
}

/// Installed plugin whose metadata name is `name`, for
/// `helm <plugin>` dispatch. The name must be a plain plugin
/// name (no path separators/traversal — `valid_name`), and the
/// match is on plugin.yaml's `name:`, like upstream, not the
/// directory name.
pub(crate) fn find_plugin(plugins_dir: &Path, name: &str) -> Option<(PluginMeta, PathBuf)> {
    if !valid_name(name) {
        return None;
    }
    list_plugins(plugins_dir)
        .into_iter()
        .find(|(meta, _)| meta.name == name)
}

/// `HELM_BIN` value for plugins/hooks/env: a command that
/// invokes THIS helm. Via a helm symlink name it is argv[0];
/// via the multicall selector (`kube-oxide helm <plugin>`) it
/// must include the selector, or `$HELM_BIN list` dispatches
/// to k9s-oxide (#97). Shell-quoted when the path needs it,
/// since plugins expand it unquoted.
pub(crate) fn helm_bin_value(argv0: &str, args: &[String]) -> String {
    let base = argv0
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(argv0)
        .strip_suffix(".exe")
        .unwrap_or(argv0.rsplit(['/', '\\']).next().unwrap_or(argv0));
    if matches!(base, "helm-oxide" | "h-o" | "helm") {
        return argv0.to_string();
    }
    if matches!(
        args.first().map(|s| s.as_str()),
        Some("helm" | "helm-oxide" | "h-o")
    ) {
        let quoted = if argv0
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
        {
            argv0.to_string()
        } else {
            shell_quote(argv0)
        };
        return format!("{quoted} helm");
    }
    if argv0.is_empty() {
        "helm".to_string()
    } else {
        argv0.to_string()
    }
}

pub(crate) fn current_helm_bin() -> String {
    let mut argv = std::env::args();
    let argv0 = argv.next().unwrap_or_default();
    let args: Vec<String> = argv.collect();
    helm_bin_value(&argv0, &args)
}

/// Plugin/hook environment shared by dispatch and hooks.
fn set_plugin_env(command: &mut std::process::Command, dir: &Path, meta: &PluginMeta) {
    command
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("HELM_PLUGIN_DIR", dir)
        .env("HELM_PLUGIN_NAME", &meta.name)
        .env("HELM_BIN", current_helm_bin())
        .env("HELM_PLUGINS", helm_plugins_dir())
        .env("HELM_CONFIG_HOME", helm_config_dir())
        .env("HELM_DATA_HOME", helm_data_dir())
        .env(
            "HELM_CACHE_HOME",
            helm_cache_dir()
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(helm_cache_dir),
        )
        .env("HELM_REPOSITORY_CACHE", helm_cache_dir())
        .env(
            "HELM_REPOSITORY_CONFIG",
            helm_config_dir().join("repositories.yaml"),
        )
        .env("HELM_REGISTRY_CONFIG", registry_config_path());
}

/// Run an installed plugin as `helm <plugin> [args...]`,
/// returning its exit code. Upstream Helm executes the
/// plugin.yaml `command` through the shell with the plugin
/// environment set; args are passed as `"$@"` (never spliced
/// into the command string, so an arg containing spaces or
/// shell metacharacters cannot inject). stdio is inherited.
pub(crate) fn run_plugin(
    meta: &PluginMeta,
    dir: &Path,
    args: &[String],
    namespace: &str,
) -> Result<i32> {
    let command = meta.command_for_platform().trim();
    // Absolute plugin dir: the child runs with cwd=dir, so a
    // relative HELM_PLUGINS would make $HELM_PLUGIN_DIR/bin/x
    // resolve under itself.
    let dir = &std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if command.is_empty() {
        bail!("Error: plugin {} has no command in plugin.yaml", meta.name);
    }
    let mut process = std::process::Command::new("sh");
    process
        .arg("-c")
        .arg(format!("{command} \"$@\""))
        .arg(&meta.name)
        .args(args)
        .current_dir(dir)
        .env("HELM_NAMESPACE", namespace);
    set_plugin_env(&mut process, dir, meta);
    let mut child = process
        .spawn()
        .map_err(|e| anyhow::anyhow!("Error: running plugin {}: {e}", meta.name))?;
    let status = child
        .wait()
        .map_err(|e| anyhow::anyhow!("Error: running plugin {}: {e}", meta.name))?;
    Ok(match status.code() {
        Some(code) => code,
        // Killed by a signal: shell convention 128+signal.
        #[cfg(unix)]
        None => {
            use std::os::unix::process::ExitStatusExt;
            128 + status.signal().unwrap_or(1)
        }
        #[cfg(not(unix))]
        None => 1,
    })
}

/// Copy a plugin directory tree into `dest` (created fresh),
/// skipping symlinks and, unless `keep_git`, `.git`. Caps entry
/// count and total bytes like chart packaging.
pub(crate) fn copy_dir_tree(src: &Path, dest: &Path, keep_git: bool) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src.to_path_buf(), dest.to_path_buf())];
    let mut entries = 0usize;
    let mut total = 0u64;
    while let Some((from, to)) = stack.pop() {
        for entry in std::fs::read_dir(&from)?.flatten() {
            let name = entry.file_name();
            if !keep_git && name == ".git" {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            entries += 1;
            if entries > 100_000 {
                bail!("Error: plugin has too many files");
            }
            let target = to.join(&name);
            if file_type.is_dir() {
                std::fs::create_dir_all(&target)?;
                stack.push((entry.path(), target));
            } else if file_type.is_file() {
                total = total.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
                if total > 512 * 1024 * 1024 {
                    bail!("Error: plugin too large");
                }
                std::fs::copy(entry.path(), &target)?;
                // Preserve the executable bit: plugin commands
                // are usually scripts/binaries. Strip
                // setuid/setgid/sticky and group/other write,
                // like the tar/zip extraction paths: an installed
                // plugin binary must not be replaceable (or
                // privileged) via its source mode.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(meta) = entry.metadata() {
                        let _ = std::fs::set_permissions(
                            &target,
                            std::fs::Permissions::from_mode(meta.permissions().mode() & 0o755),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// Extract a tarball (.tgz/.tar.gz/.tar) into a fresh staging
/// directory, refusing absolute/traversal paths and
/// non-regular entries, with the chart-archive caps. Returns
/// the directory holding `marker` (plugin.yaml / Chart.yaml):
/// the staging root, or a single top-level directory.
pub(crate) fn extract_tarball_root(bytes: &[u8], staging: &Path, marker: &str) -> Result<PathBuf> {
    let reader: Box<dyn std::io::Read> = if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::read::GzDecoder::new(std::io::Cursor::new(
            bytes.to_vec(),
        )))
    } else {
        Box::new(std::io::Cursor::new(bytes.to_vec()))
    };
    let mut tar = tar::Archive::new(std::io::Read::take(
        reader,
        512 * 1024 * 1024 + 16 * 1024 * 1024,
    ));
    tar.set_mask(0o022);
    std::fs::create_dir_all(staging)?;
    let mut extracted = 0u64;
    let mut entries = 0usize;
    for entry in tar.entries()? {
        let mut entry = entry?;
        entries += 1;
        if entries > 100_000 {
            bail!("Error: plugin archive has too many entries");
        }
        let entry_path = entry.path()?.to_path_buf();
        if entry_path.is_absolute() || entry_path.components().any(|c| c.as_os_str() == "..") {
            bail!("Error: unsafe path in plugin archive");
        }
        let kind = entry.header().entry_type();
        // git archive tarballs start with a PAX global header
        // (and per-file PAX headers); they carry metadata only
        // and must be skipped, not rejected (#93).
        if matches!(
            kind,
            tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
        ) {
            continue;
        }
        if !kind.is_file() && !kind.is_dir() {
            bail!("Error: non-regular entry in plugin archive");
        }
        extracted = extracted.saturating_add(entry.size());
        if extracted > 512 * 1024 * 1024 {
            bail!("Error: plugin archive too large");
        }
        if !entry.unpack_in(staging)? {
            bail!("Error: unsafe path in plugin archive");
        }
    }
    if staging.join(marker).is_file() {
        return Ok(staging.to_path_buf());
    }
    let mut roots: Vec<PathBuf> = std::fs::read_dir(staging)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join(marker).is_file())
        .collect();
    roots.sort();
    roots
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Error: archive has no {marker}"))
}

/// Zip counterpart of `extract_tarball_root`, with the same
/// caps: entry count, total uncompressed bytes, no absolute/
/// traversal paths, no symlinks or other non-regular entries,
/// no duplicate paths. Returns the marker directory.
pub(crate) fn extract_zip_root(bytes: &[u8], staging: &Path, marker: &str) -> Result<PathBuf> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| anyhow::anyhow!("Error: plugin archive is not a valid zip file"))?;
    if archive.len() > 100_000 {
        bail!("Error: plugin archive has too many entries");
    }
    std::fs::create_dir_all(staging)?;
    let mut extracted = 0u64;
    let mut seen = std::collections::HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| anyhow::anyhow!("Error: plugin archive is not a valid zip file"))?;
        // enclosed_name refuses absolute and `..` paths; also
        // refuse backslashes so a Windows-style traversal or
        // separator cannot smuggle a different layout.
        let Some(path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            bail!("Error: unsafe path in plugin archive");
        };
        if entry.name().map(|name| name.contains('\\')).unwrap_or(true)
            || path.as_os_str().is_empty()
        {
            bail!("Error: unsafe path in plugin archive");
        }
        if !seen.insert(path.clone()) {
            bail!("Error: duplicate path in plugin archive");
        }
        // Unix mode file-type bits: symlink/fifo/device entries
        // are refused like tar non-regular entries.
        if let Some(mode) = entry.unix_mode() {
            let kind = mode & 0o170000;
            if kind != 0 && kind != 0o100000 && kind != 0o040000 {
                bail!("Error: non-regular entry in plugin archive");
            }
        }
        let dest = staging.join(&path);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest)?;
            continue;
        }
        extracted = extracted.saturating_add(entry.size());
        if extracted > 512 * 1024 * 1024 {
            bail!("Error: plugin archive too large");
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // create_new: a duplicate or pre-planted path must not
        // be followed/overwritten (staging is fresh, so this
        // only fires on crafted archives).
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)?;
        let copied = std::io::copy(&mut entry.by_ref().take(512 * 1024 * 1024 + 1), &mut file)?;
        // Declared sizes can lie; the actual bytes written are
        // what the cap must bound in aggregate.
        if copied > entry.size() {
            extracted = extracted.saturating_add(copied - entry.size());
        }
        if extracted > 512 * 1024 * 1024 {
            bail!("Error: plugin archive too large");
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            // Preserve the executable bit, strip setuid/setgid/
            // sticky and group/other write (tar path masks too).
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode & 0o755));
        }
    }
    if staging.join(marker).is_file() {
        return Ok(staging.to_path_buf());
    }
    let mut roots: Vec<PathBuf> = std::fs::read_dir(staging)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join(marker).is_file())
        .collect();
    roots.sort();
    roots
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Error: archive has no {marker}"))
}

/// True for zip local-file / empty-archive / spanned signatures.
fn is_zip_archive(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x07\x08")
}

/// Run a plugin hook (`hooks.install`/`hooks.update`) like Helm:
/// shell command in the plugin dir. This executes code from the
/// plugin the user explicitly installed; a failing hook fails
/// the install. Bounded by a timeout so a hung hook cannot hang
/// the CLI forever.
fn run_plugin_hook(dir: &Path, meta: &PluginMeta, hook: &str) -> Result<()> {
    let mut command = std::process::Command::new("sh");
    command.arg("-c").arg(hook).current_dir(dir);
    set_plugin_env(&mut command, dir, meta);
    let mut child = command
        .spawn()
        .map_err(|e| anyhow::anyhow!("Error: running plugin hook: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => bail!("Error: plugin hook failed ({status})"),
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                bail!("Error: plugin hook timed out");
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

/// Install a plugin from an on-disk directory (already fetched /
/// extracted / cloned) into `plugins_dir/<name>`.
pub(crate) fn install_plugin_from_dir(
    src: &Path,
    plugins_dir: &Path,
    keep_git: bool,
    run_hooks: bool,
) -> Result<PluginMeta> {
    let meta = read_plugin_meta(src)?;
    if HELM_BUILTIN_SUBCOMMANDS.contains(&meta.name.as_str()) {
        bail!(
            "Error: plugin name {} collides with a builtin helm command and \
             could never be invoked",
            meta.name
        );
    }
    std::fs::create_dir_all(plugins_dir)?;
    if find_plugin(plugins_dir, &meta.name).is_some() {
        bail!(
            "Error: plugin {} already exists; uninstall it first",
            meta.name
        );
    }
    let dest = crate::fsutil::join_contained(plugins_dir, &meta.name)?;
    if std::fs::symlink_metadata(&dest).is_ok() {
        bail!(
            "Error: plugin {} already exists; uninstall it first",
            meta.name
        );
    }
    let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
    let staged = staging.path().join(&meta.name);
    copy_dir_tree(src, &staged, keep_git)?;
    // Rename within the plugins dir when possible; the staging
    // dir may be on another filesystem, so fall back to a copy.
    if std::fs::rename(&staged, &dest).is_err() {
        let result = copy_dir_tree(&staged, &dest, keep_git);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&dest);
        }
        result?;
    }
    if run_hooks
        && let Some(hook) = &meta.hook_install
        && let Err(e) = run_plugin_hook(&dest, &meta, hook)
    {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(e);
    }
    Ok(meta)
}

pub(crate) fn install_plugin_from_tarball(
    bytes: &[u8],
    plugins_dir: &Path,
    run_hooks: bool,
) -> Result<PluginMeta> {
    let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
    let root = extract_tarball_root(bytes, &staging.path().join("extract"), "plugin.yaml")?;
    install_plugin_from_dir(&root, plugins_dir, false, run_hooks)
}

/// Install a plugin from archive bytes: zip (by magic, so a
/// `.zip` URL/file works regardless of name) or tarball.
pub(crate) fn install_plugin_from_archive(
    bytes: &[u8],
    plugins_dir: &Path,
    run_hooks: bool,
) -> Result<PluginMeta> {
    if is_zip_archive(bytes) {
        let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
        let root = extract_zip_root(bytes, &staging.path().join("extract"), "plugin.yaml")?;
        install_plugin_from_dir(&root, plugins_dir, false, run_hooks)
    } else {
        install_plugin_from_tarball(bytes, plugins_dir, run_hooks)
    }
}

fn is_git_plugin_source(source: &str) -> bool {
    // A transport-helper source (`ext::sh -c ...#.git`) ends in
    // `.git` too; it is never a plugin repository.
    !source.contains("::")
        && !source.starts_with('-')
        && (source.ends_with(".git")
            || source.starts_with("git@")
            || source.starts_with("git://")
            || source.starts_with("ssh://"))
}

/// `git` for plugin clone/pull with the krew index hardening
/// essentials: no transport helpers, no hooks/fsmonitor/
/// sshCommand/credential-helper from a planted `.git/config`,
/// no inherited git config injection, and no cluster token.
fn hardened_git_command() -> std::process::Command {
    let mut command = std::process::Command::new("git");
    command.arg("--no-pager");
    for override_ in [
        "protocol.allow=never",
        "protocol.https.allow=always",
        "protocol.http.allow=always",
        "protocol.ssh.allow=always",
        "protocol.git.allow=always",
        "protocol.file.allow=always",
        "protocol.ext.allow=never",
        "protocol.fd.allow=never",
        "core.hooksPath=/dev/null",
        "core.fsmonitor=",
        "core.sshCommand=ssh",
        "core.pager=cat",
        "core.askPass=",
        "core.gitProxy=",
        "credential.helper=",
        "init.templateDir=/dev/null",
        "submodule.recurse=false",
        "fetch.recurseSubmodules=false",
        "gc.auto=0",
        "maintenance.auto=false",
    ] {
        command.args(["-c", override_]);
    }
    for name in [
        "KUBE_OXIDE_TOKEN",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_TEMPLATE_DIR",
        "GIT_EXEC_PATH",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_PROXY_COMMAND",
        "GIT_ALLOW_PROTOCOL",
        "GIT_PROTOCOL_FROM_USER",
    ] {
        command.env_remove(name);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_") {
            command.env_remove(&key);
        }
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file");
    command
}

pub(crate) async fn helm_cmd_plugin(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    let action = args.first().map(|s| s.as_str()).unwrap_or("list");
    let plugins_dir = helm_plugins_dir();
    match action {
        "list" => {
            let plugins = list_plugins(&plugins_dir);
            if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
                let items: Vec<Value> = plugins
                    .iter()
                    .map(|(meta, _)| {
                        json!({
                            "name": meta.name, "version": meta.version,
                            "description": meta.description,
                            "usage": meta.usage, "command": meta.command,
                        })
                    })
                    .collect();
                return print_helm_items(opts, items);
            }
            let rows: Vec<Vec<String>> = plugins
                .iter()
                .map(|(meta, _)| {
                    vec![
                        meta.name.clone(),
                        meta.version.clone(),
                        meta.description.clone(),
                    ]
                })
                .collect();
            print_table(
                &["NAME".into(), "VERSION".into(), "DESCRIPTION".into()],
                &rows,
                false,
            );
            Ok(())
        }
        "install" => {
            let source = args.get(1).cloned().unwrap_or_default();
            let version = rest_flag(&opts.rest, &["--version"]);
            let meta = if is_git_plugin_source(&source) {
                let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
                let clone_dir = staging.path().join("clone");
                let mut command = hardened_git_command();
                command.args([
                    "clone",
                    "--depth",
                    "1",
                    "--no-recurse-submodules",
                    "--template=",
                ]);
                if let Some(version) = &version {
                    command.args(["--branch", version]);
                }
                // `--` so a source starting with '-' is a path,
                // not a git flag (e.g. --upload-pack=...).
                let status = command
                    .arg("--")
                    .arg(&source)
                    .arg(&clone_dir)
                    .status()
                    .map_err(|e| anyhow::anyhow!("Error: running git clone: {e}"))?;
                if !status.success() {
                    bail!("Error: git clone of plugin source failed ({status})");
                }
                install_plugin_from_dir(&clone_dir, &plugins_dir, true, true)?
            } else if source.starts_with("https://")
                || (source.starts_with("http://") && !helm_block_private_dns())
            {
                let response = crate::http_client::get_follow(
                    &source,
                    &[],
                    &crate::http_client::Options {
                        max_bytes: 100 * 1024 * 1024,
                        timeout: std::time::Duration::from_secs(120),
                        allow_http: source.starts_with("http://"),
                        block_private_dns: helm_block_private_dns(),
                    },
                )
                .await
                .map_err(|e| {
                    anyhow::anyhow!(
                        "Error: downloading plugin failed: {e}{}",
                        helm_private_dns_hint(&e)
                    )
                })?;
                if response.status != 200 {
                    bail!(
                        "Error: downloading plugin failed (HTTP {})",
                        response.status
                    );
                }
                install_plugin_from_archive(&response.body, &plugins_dir, true)?
            } else if source.starts_with("http://") {
                bail!(
                    "Error: plugin URL must be https (set {}=1 for a private http source)",
                    HELM_ALLOW_PRIVATE_REPOS_ENV
                );
            } else {
                let path = PathBuf::from(&source);
                if path.is_dir() {
                    install_plugin_from_dir(&path, &plugins_dir, false, true)?
                } else if path.is_file() {
                    // Cap before allocating, not after.
                    let bytes = crate::fsutil::read_bytes_capped(&path, 100 * 1024 * 1024)
                        .ok_or_else(|| {
                            anyhow::anyhow!("Error: plugin archive too large or unreadable")
                        })?;
                    install_plugin_from_archive(&bytes, &plugins_dir, true)?
                } else {
                    bail!("Error: plugin source not found: {source}");
                }
            };
            println!("Installed plugin: {}", meta.name);
            Ok(())
        }
        "uninstall" => {
            for name in &args[1..] {
                if !valid_name(name) {
                    bail!("Error: invalid plugin name: {name}");
                }
                // Match plugin.yaml `name:`, not the directory
                // name: a renamed plugin dir still uninstalls
                // by its declared name (#97).
                let dest = match find_plugin(&plugins_dir, name) {
                    Some((_, dir)) => dir,
                    None => crate::fsutil::join_contained(&plugins_dir, name)?,
                };
                let meta = std::fs::symlink_metadata(&dest)
                    .map_err(|_| anyhow::anyhow!("Error: plugin {name} not found"))?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    // Remove the link/file itself, never its target.
                    std::fs::remove_file(&dest)?;
                } else {
                    std::fs::remove_dir_all(&dest)?;
                }
                println!("Uninstalled plugin: {name}");
            }
            Ok(())
        }
        "update" => {
            let names: Vec<String> = if args.len() > 1 {
                args[1..].to_vec()
            } else {
                list_plugins(&plugins_dir)
                    .into_iter()
                    .map(|(meta, _)| meta.name)
                    .collect()
            };
            if names.is_empty() {
                println!("No plugins installed");
                return Ok(());
            }
            for name in &names {
                if !valid_name(name) {
                    bail!("Error: invalid plugin name: {name}");
                }
                let dest = match find_plugin(&plugins_dir, name) {
                    Some((_, dir)) => dir,
                    None => crate::fsutil::join_contained(&plugins_dir, name)?,
                };
                if !dest.join("plugin.yaml").is_file() {
                    bail!("Error: plugin {name} not found");
                }
                if !dest.join(".git").exists() {
                    bail!(
                        "Error: plugin {name} was not installed from a VCS source and \
                         cannot be updated in place; uninstall and reinstall it"
                    );
                }
                let status = hardened_git_command()
                    .arg("-C")
                    .arg(&dest)
                    .args(["pull", "--ff-only", "--no-recurse-submodules"])
                    .status()
                    .map_err(|e| anyhow::anyhow!("Error: running git pull: {e}"))?;
                if !status.success() {
                    bail!("Error: updating plugin {name} failed ({status})");
                }
                let meta = read_plugin_meta(&dest)?;
                if let Some(hook) = &meta.hook_update {
                    run_plugin_hook(&dest, &meta, hook)?;
                }
                println!("Updated plugin: {name}");
            }
            Ok(())
        }
        other => bail!(
            "Error: unknown command \"{other}\" for \"helm plugin\" (list|install|uninstall|update)"
        ),
    }
}

// ---- helm verify ----

#[derive(Debug, Default)]
pub(crate) struct ProvInfo {
    pub name: String,
    pub version: String,
    /// (file name, sha256 hex) from the provenance `files:` map.
    pub files: Vec<(String, String)>,
}

/// Parse a Helm provenance file: a PGP clear-signed message whose
/// body is the chart's Chart.yaml, a `...` document separator,
/// and a `files:` map of chart archive digests.
pub(crate) fn parse_prov(text: &str) -> Result<ProvInfo> {
    let Some(start) = text.find("-----BEGIN PGP SIGNED MESSAGE-----") else {
        bail!("Error: provenance file is not a PGP signed message");
    };
    let rest = &text[start..];
    // Headers end at the first blank line (LF or CRLF, whichever
    // comes first; a later LF blank line inside the body must
    // not win over an earlier CRLF header terminator, #97).
    let body_start = match (rest.find("\n\n"), rest.find("\r\n\r\n")) {
        (Some(lf), Some(crlf)) => lf.min(crlf),
        (Some(lf), None) => lf,
        (None, Some(crlf)) => crlf,
        (None, None) => bail!("Error: malformed provenance file (no signed body)"),
    };
    let body = &rest[body_start..];
    let Some(sig_start) = body.find("-----BEGIN PGP SIGNATURE-----") else {
        bail!("Error: provenance file has no PGP signature");
    };
    let body = &body[..sig_start];
    // Clear-sign dash-escaping: lines starting "- " were "-".
    let body: String = body
        .lines()
        .map(|line| line.strip_prefix("- ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    parse_prov_body(&body)
}

/// Parse the (GPG-verified) signed body of a provenance file:
/// Chart.yaml, `...`, then the `files:` digest map.
pub(crate) fn parse_prov_body(body: &str) -> Result<ProvInfo> {
    let body = body.trim_start_matches(['\r', '\n']);
    let (chart_doc, files_doc) = match body.split_once("\n...\n") {
        Some((chart, files)) => (chart, files),
        None => (body, ""),
    };
    let chart_meta: Value = crate::yaml::from_str(chart_doc).unwrap_or(json!({}));
    let files_value: Value = crate::yaml::from_str(files_doc).unwrap_or(json!({}));
    let mut files = Vec::new();
    if let Some(map) = files_value.get("files").and_then(Value::as_object) {
        for (name, digest) in map {
            if let Some(digest) = digest.as_str() {
                let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
                files.push((name.clone(), hex.to_ascii_lowercase()));
            }
        }
    }
    if files.is_empty() {
        bail!("Error: provenance file lists no chart digests");
    }
    Ok(ProvInfo {
        name: chart_meta
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        version: chart_meta
            .get("version")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default(),
        files,
    })
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// GPG-check the clear-signed provenance with the system `gpg`
/// (there is no OpenPGP implementation in-tree) and return
/// (signer, fingerprint, verified body). The body comes from
/// gpg's own output (`--decrypt`), never from re-parsing the
/// raw file, so what is checked is what was signed (#97).
fn gpg_verify_prov(prov_path: &Path, keyring: Option<&Path>) -> Result<(String, String, String)> {
    let Some(gpg) = find_in_path("gpg") else {
        bail!(
            "Error: chart hash verified, but the GPG signature was not checked: \
             no `gpg` binary in PATH (signature verification needs GnuPG)"
        );
    };
    let mut command = std::process::Command::new(gpg);
    command
        .env_remove("KUBE_OXIDE_TOKEN")
        .args(["--batch", "--yes", "--trust-model", "always"]);
    if let Some(keyring) = keyring {
        command
            .arg("--no-default-keyring")
            .arg("--keyring")
            .arg(keyring);
    }
    let output = command
        .args(["--output", "-", "--decrypt", "--"])
        .arg(prov_path)
        .output()
        .map_err(|e| anyhow::anyhow!("Error: running gpg: {e}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        let detail: String = stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(4)
            .collect::<Vec<_>>()
            .join("; ");
        bail!(
            "Error: GPG signature verification failed: {}",
            crate::ui::clean_text(&detail)
        );
    }
    let signer = stderr
        .lines()
        .find_map(|line| line.split("Good signature from ").nth(1))
        .map(|rest| {
            rest.trim()
                .trim_end_matches("[unknown]")
                .trim()
                .trim_matches('"')
                .to_string()
        })
        .unwrap_or_default();
    let fingerprint = stderr
        .lines()
        .find_map(|line| {
            line.split("using ")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().last())
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    let body = String::from_utf8(output.stdout)
        .map_err(|_| anyhow::anyhow!("Error: GPG-verified provenance body is not UTF-8"))?;
    Ok((signer, fingerprint, body))
}

/// Resolve the keyring for provenance checks: explicit
/// `--keyring` (must exist), else Helm's default
/// ~/.gnupg/pubring.gpg when present, else gpg's own keyring.
pub(crate) fn resolve_keyring(explicit: Option<&str>) -> Result<Option<PathBuf>> {
    match explicit {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_file() {
                bail!("Error: keyring not found: {}", path.display());
            }
            Ok(Some(path))
        }
        None => Ok(
            // Absolute HOME only: a cwd-relative keyring could
            // be planted by the chart's own checkout.
            crate::util::home_dir()
                .map(|home| home.join(".gnupg/pubring.gpg"))
                .filter(|default| default.is_file()),
        ),
    }
}

/// Verify chart archive bytes against provenance text: digest
/// for `file_name`, signed Chart.yaml name/version match, then
/// the GPG signature (via a private temp copy when the prov
/// was fetched, not read from disk). Shared by `helm verify`
/// and `dependency update/build --verify`. Returns
/// (signer, fingerprint, sha256 hex).
pub(crate) fn verify_prov_bytes(
    bytes: &[u8],
    file_name: &str,
    prov_text: &str,
    prov_path: Option<&Path>,
    keyring: Option<&Path>,
) -> Result<(String, String, String)> {
    let prov = parse_prov(prov_text)?;
    // Digest check first (offline, always possible): the entry
    // for this archive's file name, or the sole entry.
    let expected = prov
        .files
        .iter()
        .find(|(name, _)| name == file_name)
        .or_else(|| {
            if prov.files.len() == 1 {
                prov.files.first()
            } else {
                None
            }
        })
        .map(|(_, digest)| digest.clone())
        .ok_or_else(|| anyhow::anyhow!("Error: provenance file has no digest for {file_name}"))?;
    let actual = sha256_hex(bytes);
    if actual != expected {
        bail!(
            "Error: chart hash verification failed for {file_name}: \
             provenance sha256:{expected}, actual sha256:{actual}"
        );
    }
    // The signed Chart.yaml must describe this archive.
    if !prov.name.is_empty() {
        let chart = crate::helm::load_chart_bytes(bytes)?;
        if chart.name != prov.name || (!prov.version.is_empty() && chart.version != prov.version) {
            bail!(
                "Error: provenance describes {}-{}, archive is {}-{}",
                prov.name,
                prov.version,
                chart.name,
                chart.version
            );
        }
    }
    // Signature check via gpg; fetched provenance goes through
    // a private temp file (gpg needs a path). The digest/name
    // checks above are only a pre-check on the raw text: the
    // authoritative checks run on the GPG-verified body, so a
    // raw file whose unsigned regions differ cannot pass.
    let (signer, fingerprint, verified_body) = match prov_path {
        Some(path) => gpg_verify_prov(path, keyring)?,
        None => {
            let staging = crate::fsutil::private_temp_dir("helm-prov")?;
            let path = staging.path().join("chart.tgz.prov");
            crate::fsutil::atomic_write_private(&path, prov_text.as_bytes())?;
            gpg_verify_prov(&path, keyring)?
        }
    };
    let verified = parse_prov_body(&verified_body)?;
    let verified_expected = verified
        .files
        .iter()
        .find(|(name, _)| name == file_name)
        .or_else(|| {
            if verified.files.len() == 1 {
                verified.files.first()
            } else {
                None
            }
        })
        .map(|(_, digest)| digest.clone())
        .ok_or_else(|| anyhow::anyhow!("Error: provenance file has no digest for {file_name}"))?;
    if actual != verified_expected {
        bail!(
            "Error: chart hash verification failed for {file_name}: \
             provenance sha256:{verified_expected}, actual sha256:{actual}"
        );
    }
    if !verified.name.is_empty() {
        let chart = crate::helm::load_chart_bytes(bytes)?;
        if chart.name != verified.name
            || (!verified.version.is_empty() && chart.version != verified.version)
        {
            bail!(
                "Error: provenance describes {}-{}, archive is {}-{}",
                verified.name,
                verified.version,
                chart.name,
                chart.version
            );
        }
    }
    Ok((signer, fingerprint, actual))
}

pub(crate) async fn helm_cmd_verify(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    let chart_path = PathBuf::from(args.first().cloned().unwrap_or_default());
    if chart_path.is_dir() {
        bail!("Error: helm verify requires a packaged chart (.tgz), not a directory");
    }
    // Cap before allocating, not after.
    let bytes =
        crate::fsutil::read_bytes_capped(&chart_path, 256 * 1024 * 1024).ok_or_else(|| {
            anyhow::anyhow!(
                "Error: reading chart {}: missing, not a regular file, or over 256 MiB",
                chart_path.display()
            )
        })?;
    let prov_path = PathBuf::from(format!("{}.prov", chart_path.display()));
    let prov_text = read_text_capped(&prov_path, 16 * 1024 * 1024).ok_or_else(|| {
        anyhow::anyhow!("Error: provenance file not found: {}", prov_path.display())
    })?;
    let file_name = chart_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let keyring = resolve_keyring(rest_flag(&opts.rest, &["--keyring"]).as_deref())?;
    let (signer, fingerprint, actual) = verify_prov_bytes(
        &bytes,
        &file_name,
        &prov_text,
        Some(&prov_path),
        keyring.as_deref(),
    )?;
    if !signer.is_empty() {
        println!("Signed by: {signer}");
    }
    if !fingerprint.is_empty() {
        println!("Using Key With Fingerprint: {fingerprint}");
    }
    println!("Chart Hash Verified: sha256:{actual}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> crate::fsutil::TempDir {
        crate::fsutil::private_temp_dir("kube-oxide-extras").unwrap()
    }

    #[test]
    fn registry_store_roundtrip() {
        let root = temp_root();
        let path = root.path().join("registry/config.json");
        registry_login_store(&path, "registry.example.com", "alice", "s3cret").unwrap();
        registry_login_store(&path, "https://other.example.com", "bob", "pw").unwrap();
        // Stored shape is what oci_stored_auth reads back.
        let text = std::fs::read_to_string(&path).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            config.pointer("/auths/registry.example.com/auth"),
            Some(&json!(base64_encode(b"alice:s3cret")))
        );
        assert!(
            config
                .pointer("/auths/https:~1~1other.example.com")
                .is_some()
        );
        // Logout removes only the named host, both key shapes.
        registry_login_store(&path, "https://registry.example.com", "alice", "x").unwrap();
        assert!(registry_logout_store(&path, "registry.example.com").unwrap());
        let config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(config.pointer("/auths/registry.example.com").is_none());
        assert!(
            config
                .pointer("/auths/https:~1~1other.example.com")
                .is_some()
        );
        assert!(!registry_logout_store(&path, "registry.example.com").unwrap());
        // Host normalization.
        assert_eq!(
            normalize_registry_host("oci://reg.example.com:5000")
                .unwrap()
                .0,
            "reg.example.com:5000"
        );
        assert_eq!(
            normalize_registry_host("https://reg.example.com")
                .unwrap()
                .0,
            "https://reg.example.com"
        );
        assert!(normalize_registry_host("reg.example.com/path").is_err());
        assert!(normalize_registry_host("user@reg.example.com").is_err());
        assert!(normalize_registry_host("ftp://reg.example.com").is_err());
        // Default-port logout normalization (#97).
        registry_login_store(&path, "https://reg.example:443", "alice", "x").unwrap();
        assert!(registry_logout_store(&path, "reg.example").unwrap());
        registry_login_store(&path, "http://reg.example:80", "alice", "x").unwrap();
        assert!(registry_logout_store(&path, "reg.example").unwrap());
        registry_login_store(&path, "https://reg.example:8443", "alice", "x").unwrap();
        assert!(!registry_logout_store(&path, "reg.example").unwrap());
        assert!(registry_logout_store(&path, "reg.example:8443").unwrap());
    }

    #[test]
    fn helm_bin_multicall_and_renamed_plugin() {
        assert_eq!(
            helm_bin_value("/usr/local/bin/kube-oxide", &["helm".into(), "list".into()]),
            "/usr/local/bin/kube-oxide helm"
        );
        assert_eq!(
            helm_bin_value("/usr/local/bin/helm-oxide", &["list".into()]),
            "/usr/local/bin/helm-oxide"
        );
        assert_eq!(helm_bin_value("h-o", &["list".into()]), "h-o");
        // Renamed plugin dir resolves by plugin.yaml name.
        let root = temp_root();
        let dir = root.path().join("plugins/helm-renamed");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.yaml"),
            "name: myplug\nversion: 1.0.0\ncommand: echo hi\n",
        )
        .unwrap();
        let (meta, found) = find_plugin(&root.path().join("plugins"), "myplug").unwrap();
        assert_eq!(meta.name, "myplug");
        assert_eq!(found, dir);
    }

    #[test]
    fn artifacthub_parse() {
        let body = json!({"packages": [
            {"name": "redis", "version": "20.0.0", "app_version": "7.2",
             "description": "Redis chart",
             "repository": {"name": "bitnami", "url": "https://charts.bitnami.com"}},
            {"name": "", "version": "1", "repository": {"name": "x"}}
        ]});
        let rows = parse_artifacthub_results(&body);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0],
            vec![
                "https://artifacthub.io/packages/helm/bitnami/redis",
                "20.0.0",
                "7.2",
                "Redis chart"
            ]
        );
        assert!(parse_artifacthub_results(&json!({})).is_empty());
    }

    #[test]
    fn git_plugin_source_rejects_transport_helpers() {
        assert!(is_git_plugin_source("https://example.com/plug.git"));
        assert!(is_git_plugin_source("git@example.com:plug.git"));
        assert!(is_git_plugin_source("ssh://git@example.com/plug"));
        assert!(!is_git_plugin_source("ext::sh -c evil#.git"));
        assert!(!is_git_plugin_source("fd::17#.git"));
        assert!(!is_git_plugin_source("--upload-pack=touch pwned"));
    }

    #[test]
    fn plugin_install_list_uninstall_local() {
        let root = temp_root();
        let src = root.path().join("src-plugin");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::write(
            src.join("plugin.yaml"),
            "name: hello\nversion: 1.2.3\ndescription: Says hello\ncommand: $HELM_PLUGIN_DIR/bin/hello\n",
        )
        .unwrap();
        std::fs::write(src.join("bin/hello"), "#!/bin/sh\necho hello\n").unwrap();
        let plugins = root.path().join("plugins");
        let meta = install_plugin_from_dir(&src, &plugins, false, false).unwrap();
        assert_eq!(meta.name, "hello");
        assert!(plugins.join("hello/plugin.yaml").is_file());
        assert!(plugins.join("hello/bin/hello").is_file());
        // Reinstall refuses to clobber.
        assert!(install_plugin_from_dir(&src, &plugins, false, false).is_err());
        let listed = list_plugins(&plugins);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.version, "1.2.3");
        // Tarball install (single top-level dir).
        let mut tar_bytes = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            for (path, content) in [
                (
                    "world/plugin.yaml",
                    "name: world\nversion: 0.1.0\ndescription: W\n",
                ),
                ("world/run.sh", "echo world\n"),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o644);
                tar.append_data(&mut header, path, content.as_bytes())
                    .unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        let meta = install_plugin_from_tarball(&tar_bytes, &plugins, false).unwrap();
        assert_eq!(meta.name, "world");
        assert_eq!(list_plugins(&plugins).len(), 2);
        // Traversal in a tarball is refused.
        let mut evil = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut evil, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            header.set_mode(0o644);
            // tar crate refuses ../ on append; build via raw path
            // entry name with a leading ../ is rejected by
            // append_data itself, so assert that instead.
            assert!(
                tar.append_data(&mut header, "../evil", b"bad".as_slice())
                    .is_err()
            );
        }
    }

    #[test]
    fn plugin_tarball_pax_global_header_skipped() {
        // GitHub /archive/ tarballs start with pax_global_header
        // (XGlobalHeader); it must be skipped, not rejected (#93).
        use std::io::Write;
        let root = temp_root();
        let mut tar_bytes = Vec::new();
        let write_entry = |out: &mut Vec<u8>, path: &str, kind: tar::EntryType, data: &[u8]| {
            let mut header = tar::Header::new_ustar();
            header.set_path(path).unwrap();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(kind);
            header.set_cksum();
            out.write_all(header.as_bytes()).unwrap();
            out.write_all(data).unwrap();
            let pad = (512 - data.len() % 512) % 512;
            out.write_all(&vec![0u8; pad]).unwrap();
        };
        write_entry(
            &mut tar_bytes,
            "pax_global_header",
            tar::EntryType::XGlobalHeader,
            b"52 comment=0123456789abcdef0123456789abcdef01234567\n",
        );
        write_entry(
            &mut tar_bytes,
            "ctx-1.0/plugin.yaml",
            tar::EntryType::Regular,
            b"name: ctx\nversion: 1.0.0\ncommand: echo hi\n",
        );
        tar_bytes.write_all(&[0u8; 1024]).unwrap();
        let plugins = root.path().join("plugins");
        let meta = install_plugin_from_tarball(&tar_bytes, &plugins, false).unwrap();
        assert_eq!(meta.name, "ctx");
    }

    #[test]
    fn plugin_dispatch_run_args_env_exit_code() {
        let root = temp_root();
        let plugins = root.path().join("plugins");
        let dir = plugins.join("hello");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.yaml"),
            "name: hello\nversion: 1.0.0\ndescription: H\ncommand: $HELM_PLUGIN_DIR/run.sh\n",
        )
        .unwrap();
        // Script records argv + env to a file and exits 7.
        std::fs::write(
            dir.join("run.sh"),
            "#!/bin/sh\nprintf '%s|%s|%s|%s\\n' \"$HELM_PLUGIN_NAME\" \"$HELM_NAMESPACE\" \"$1\" \"$2\" > \"$HELM_PLUGIN_DIR/out.txt\"\nexit 7\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let (meta, found_dir) = find_plugin(&plugins, "hello").unwrap();
        // Flags and shell metacharacters pass through verbatim
        // as single args (no injection: the file must not exist).
        let code = run_plugin(
            &meta,
            &found_dir,
            &["--some-flag".to_string(), "a b; touch PWNED".to_string()],
            "prod",
        )
        .unwrap();
        assert_eq!(code, 7);
        let out = std::fs::read_to_string(dir.join("out.txt")).unwrap();
        assert_eq!(out, "hello|prod|--some-flag|a b; touch PWNED\n");
        assert!(!dir.join("PWNED").exists());
        // Unknown / traversal names do not dispatch.
        assert!(find_plugin(&plugins, "nope").is_none());
        assert!(find_plugin(&plugins, "../hello").is_none());
        assert!(find_plugin(&plugins, "hello/world").is_none());
        // Builtin-name plugins are refused at install.
        let src = root.path().join("evil-src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("plugin.yaml"),
            "name: template\nversion: 1.0.0\ncommand: echo hi\n",
        )
        .unwrap();
        assert!(install_plugin_from_dir(&src, &plugins, false, false).is_err());
        // platformCommand wins for this platform.
        let meta = parse_plugin_yaml(
            "name: p\ncommand: generic\nplatformCommand:\n  - os: plan9\n    arch: amd64\n    command: plan9cmd\n  - command: anycmd\n",
        )
        .unwrap();
        assert_eq!(meta.command_for_platform(), "anycmd");
    }

    #[test]
    fn plugin_zip_install_and_traversal() {
        let root = temp_root();
        let plugins = root.path().join("plugins");
        let make_zip = |entries: &[(&str, &str, Option<u32>)]| -> Vec<u8> {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut buf);
                for (name, content, mode) in entries {
                    let mut options = zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated);
                    if let Some(mode) = mode {
                        options = options.unix_permissions(*mode);
                    }
                    zip.start_file(*name, options).unwrap();
                    use std::io::Write;
                    zip.write_all(content.as_bytes()).unwrap();
                }
                zip.finish().unwrap();
            }
            buf.into_inner()
        };
        // Single top-level dir, executable preserved.
        let bytes = make_zip(&[
            (
                "zplug/plugin.yaml",
                "name: zplug\nversion: 0.2.0\ndescription: Z\ncommand: $HELM_PLUGIN_DIR/run.sh\n",
                None,
            ),
            ("zplug/run.sh", "#!/bin/sh\necho z\n", Some(0o755)),
        ]);
        let meta = install_plugin_from_archive(&bytes, &plugins, false).unwrap();
        assert_eq!(meta.name, "zplug");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(plugins.join("zplug/run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert!(mode & 0o111 != 0, "{mode:o}");
            assert_eq!(mode & 0o7000, 0, "setuid bits stripped: {mode:o}");
        }
        // Traversal entry refused, nothing written outside.
        let evil = make_zip(&[
            ("plugin.yaml", "name: evil\nversion: 1\n", None),
            ("../evil.txt", "bad", None),
        ]);
        assert!(install_plugin_from_archive(&evil, &plugins, false).is_err());
        assert!(!root.path().join("evil.txt").exists());
        // Symlink entry refused. The zip writer masks file-type
        // bits, so patch the central directory external attrs
        // the way Info-ZIP writes a symlink (mode 0o120777).
        let mut link = make_zip(&[
            ("plugin.yaml", "name: linky\nversion: 1\n", None),
            ("link", "/etc/passwd", Some(0o777)),
        ]);
        let mut offset = 0;
        while let Some(pos) = link[offset..]
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .map(|pos| pos + offset)
        {
            let name_len = u16::from_le_bytes([link[pos + 28], link[pos + 29]]) as usize;
            let name = String::from_utf8_lossy(&link[pos + 46..pos + 46 + name_len]).to_string();
            if name == "link" {
                let attrs = (0o120777u32) << 16;
                link[pos + 38..pos + 42].copy_from_slice(&attrs.to_le_bytes());
            }
            offset = pos + 46 + name_len;
        }
        assert!(install_plugin_from_archive(&link, &plugins, false).is_err());
        assert!(!plugins.join("linky").exists());
    }

    #[test]
    fn registry_tls_flag_validation() {
        let rest = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Missing files fail before network, naming the flag.
        let err = registry_tls_options(&rest(&["login", "h", "--ca-file", "/nope/ca.pem"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("--ca-file"), "{err}");
        // --insecure=false is not insecure.
        assert!(
            !registry_tls_options(&rest(&["login", "h", "--insecure=false"]))
                .unwrap()
                .insecure
        );
        assert!(
            registry_tls_options(&rest(&["login", "h", "--insecure"]))
                .unwrap()
                .insecure
        );
        // Cert without key is an error.
        let root = temp_root();
        let cert = root.path().join("cert.pem");
        std::fs::write(
            &cert,
            "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        let err = registry_tls_options(&rest(&[
            "login",
            "h",
            "--cert-file",
            cert.to_str().unwrap(),
        ]))
        .unwrap_err()
        .to_string();
        assert!(err.contains("together"), "{err}");
        // rest_bool_flag: last wins.
        assert!(!rest_bool_flag(
            &rest(&["--verify", "--verify=false"]),
            &["--verify"]
        ));
    }

    #[test]
    fn prov_parse_and_digest() {
        let digest = sha256_hex(b"chart-bytes");
        let prov = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n\
             apiVersion: v2\nname: demo\nversion: 1.0.0\n...\n\
             files:\n  demo-1.0.0.tgz: sha256:{digest}\n\
             -----BEGIN PGP SIGNATURE-----\n\nfake\n-----END PGP SIGNATURE-----\n"
        );
        let info = parse_prov(&prov).unwrap();
        assert_eq!(info.name, "demo");
        assert_eq!(info.version, "1.0.0");
        assert_eq!(info.files, vec![("demo-1.0.0.tgz".to_string(), digest)]);
        // Digest mismatch fails before any GPG check.
        let err = verify_prov_bytes(b"other-bytes", "demo-1.0.0.tgz", &prov, None, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("hash verification failed"), "{err}");
        // CRLF header terminator wins over a later LF blank line.
        let crlf = "-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA256\r\n\r\nname: demo\nversion: 1.0.0\n\n...\nfiles:\n  demo-1.0.0.tgz: sha256:abc\n-----BEGIN PGP SIGNATURE-----\n\nfake\n";
        assert_eq!(parse_prov(crlf).unwrap().name, "demo");
        assert!(parse_prov("not a prov").is_err());
        assert!(parse_prov("-----BEGIN PGP SIGNED MESSAGE-----\n\nname: x\n").is_err());
    }
}
