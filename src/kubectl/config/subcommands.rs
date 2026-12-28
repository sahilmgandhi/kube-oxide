// SPDX-License-Identifier: Apache-2.0
//! config view/get-contexts/set-context/set-cluster/set-credentials (split from config.rs, #87).

use super::*;

/// Redact secrets like `kubectl config view` (without --raw):
/// credential fields in any spelling (token/password/secret/
/// private-key/api-key substrings, so extensions and
/// auth-provider config variants are covered), exec/auth-provider
/// blocks wholesale, and userinfo in server/proxy URLs.
pub(crate) fn redact_kubeconfig(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                let norm: String = k
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if norm == "certificateauthoritydata" {
                    *v = Value::String("DATA+OMITTED".into());
                } else if matches!(
                    norm.as_str(),
                    "clientcertificate" | "clientkey" | "certificateauthority" | "tokenfile"
                ) {
                    // Path fields are not secrets; upstream shows
                    // them (only *-data/token/password redact, #146).
                } else if [
                    "token",
                    "password",
                    "passwd",
                    "secret",
                    "privatekey",
                    "apikey",
                    "clientkeydata",
                    "clientcertificatedata",
                    "credential",
                    "authorization",
                    "bearer",
                    "keydata",
                    "accesskey",
                    "passphrase",
                    "session",
                    "cookie",
                    "signature",
                    "private",
                ]
                .iter()
                .any(|needle| norm.contains(needle))
                    || matches!(norm.as_str(), "key" | "cert" | "auth" | "pwd")
                {
                    *v = Value::String("REDACTED".into());
                } else if matches!(k.as_str(), "server" | "proxy-url")
                    && let Some(url) = v.as_str()
                {
                    // Strip query/fragment first: they can carry a
                    // signed token, and strip_url_userinfo keeps a
                    // query that has no preceding path.
                    let url = url.split(['?', '#']).next().unwrap_or(url);
                    *v = Value::String(crate::util::strip_url_userinfo(url));
                } else {
                    redact_kubeconfig(v);
                }
            }
        }
        Value::Array(arr) => arr.iter_mut().for_each(redact_kubeconfig),
        _ => {}
    }
}

/// `--raw` and `--flatten` both disable redaction, matching
/// kubectl: flattening inlines cert/key file contents into
/// *-data fields, and upstream prints them (plus tokens)
/// unredacted under `--flatten` alone (#51, verified vs
/// kubectl v1.32.2). `--minify` alone still redacts.
pub(crate) fn config_view_redacts(opts: &GlobalOpts) -> bool {
    !opts.has("--raw") && !opts.has("--flatten")
}

pub(crate) fn config_cmd_view(
    opts: &GlobalOpts,
    config: &mut Value,
    _save_path: &str,
    _path: &str,
) -> Result<()> {
    let mut view = config.clone();
    if opts.has("--minify") {
        config_view_minify(opts, &mut view);
    }
    if opts.has("--flatten") {
        config_view_flatten(opts, &mut view);
    }
    // --flatten implies --raw (see config_view_redacts).
    if config_view_redacts(opts) {
        redact_kubeconfig(&mut view);
    }
    match opts.output.as_deref() {
        Some("json") => println!("{}", serde_json::to_string_pretty(&view)?),
        Some(o) if o.starts_with("jsonpath=") || o.starts_with("jsonpath-file=") => {
            let expr = match o.strip_prefix("jsonpath-file=") {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading jsonpath file {path}: {e}"))?,
                None => o.trim_start_matches("jsonpath=").to_string(),
            };
            print!("{}", jsonpath(expr.trim(), &view).join(" "));
        }
        Some(o)
            if o.starts_with("jsonpath-as-json=") || o.starts_with("jsonpath-as-json-file=") =>
        {
            let expr = match o.strip_prefix("jsonpath-as-json-file=") {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading jsonpath file {path}: {e}"))?,
                None => o.trim_start_matches("jsonpath-as-json=").to_string(),
            };
            println!("{}", json!(jsonpath_values(expr.trim(), &view)));
        }
        Some(o) if o.starts_with("go-template=") || o.starts_with("go-template-file=") => {
            let template = match o.strip_prefix("go-template-file=") {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading go-template file {path}: {e}"))?,
                None => o.trim_start_matches("go-template=").to_string(),
            };
            print!("{}", go_template(&template, &view)?);
        }
        _ => print!("{}", crate::yaml::to_string(&view)?),
    }
    Ok(())
}

fn config_view_minify(opts: &GlobalOpts, view: &mut Value) {
    let typed = crate::types::Kubeconfig::parse(view);
    let current = opts
        .context
        .clone()
        .filter(|c| !c.is_empty())
        .or_else(|| typed.current_context.clone())
        .unwrap_or_default();
    let ctx = view["contexts"].as_array().and_then(|arr| {
        arr.iter()
            .find(|c| config_entry_name(c).as_deref() == Some(&current))
            .cloned()
    });
    let ctx_body = ctx
        .as_ref()
        .and_then(|c| crate::types::KubeconfigContext::parse(c).context);
    let cluster_name = ctx_body
        .as_ref()
        .and_then(|b| b.cluster.clone())
        .unwrap_or_default();
    let user_name = ctx_body
        .as_ref()
        .and_then(|b| b.user.clone())
        .unwrap_or_default();
    let pick = |view: &Value, section: &str, name: &str| -> Vec<Value> {
        view.get(section)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|e| config_entry_name(e).as_deref() == Some(name))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut minified = json!({
        "apiVersion": "v1",
        "kind": "Config",
        "current-context": current,
        "contexts": ctx.map_or_default(|c| vec![c]),
        "clusters": pick(view, "clusters", &cluster_name),
        "users": pick(view, "users", &user_name),
    });
    if let Some(prefs) = &typed.preferences {
        minified["preferences"] = prefs.clone();
    }
    *view = minified;
}

fn config_view_flatten(opts: &GlobalOpts, view: &mut Value) {
    // Relative cert paths resolve against the kubeconfig's
    // directory, not the process cwd. An unreadable file keeps
    // its path entry instead of silently vanishing.
    let dirs: Vec<std::path::PathBuf> = crate::util::kubeconfig_paths(opts.kubeconfig.as_deref())
        .iter()
        .filter_map(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf()))
        .collect();
    fn flatten(value: &mut Value, dirs: &[std::path::PathBuf]) {
        match value {
            Value::Object(map) => {
                for (file_key, data_key) in [
                    ("certificate-authority", "certificate-authority-data"),
                    ("client-certificate", "client-certificate-data"),
                    ("client-key", "client-key-data"),
                ] {
                    if let Some(file) = map
                        .get(file_key)
                        .and_then(|v| v.as_str().map(|s| s.to_string()))
                    {
                        // Capped: cert/key files are small; a
                        // kubeconfig pointing at a huge file
                        // must not OOM `config view --flatten`.
                        // Owning kubeconfig dir first; cwd never
                        // wins for a relative path (#146). Absolute
                        // paths read directly.
                        let bytes = if std::path::Path::new(&file).is_absolute() {
                            crate::fsutil::read_bytes_capped(
                                std::path::Path::new(&file),
                                4 * 1024 * 1024,
                            )
                        } else {
                            dirs.iter().find_map(|d| {
                                crate::fsutil::read_bytes_capped(&d.join(&file), 4 * 1024 * 1024)
                            })
                        };
                        if let Some(bytes) = bytes {
                            map.remove(file_key);
                            map.insert(data_key.into(), Value::String(base64_encode(&bytes)));
                        }
                    }
                }
                for v in map.values_mut() {
                    flatten(v, dirs);
                }
            }
            Value::Array(arr) => arr.iter_mut().for_each(|v| flatten(v, dirs)),
            _ => {}
        }
    }
    flatten(view, &dirs);
}

pub(crate) fn config_cmd_get_contexts(
    opts: &GlobalOpts,
    config: &mut Value,
    _save_path: &str,
    _path: &str,
) -> Result<()> {
    let pos = positionals(&opts.rest);
    if let Some(name) = pos.get(1) {
        if pos.len() > 2 {
            bail!("error: unexpected argument \"{}\"", pos[2]);
        }
        if !config_entry_exists(config, "contexts", name) {
            bail!("error: no context exists with the name \"{name}\"");
        }
        if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
            arr.retain(|c| config_entry_name(c).as_deref() == Some(name.as_str()));
        }
    }
    let typed = crate::types::Kubeconfig::parse(config);
    if opts.output.as_deref() == Some("name") {
        for c in &typed.contexts {
            println!("{}", crate::ui::clean_text(c.name.as_deref().unwrap_or("")));
        }
    } else {
        let current = typed.current_context.as_deref().unwrap_or("");
        let rows: Vec<Vec<String>> = typed
            .contexts
            .iter()
            .map(|c| {
                let name = c.name.as_deref().unwrap_or("");
                let body = c.context.as_ref();
                vec![
                    if name == current {
                        "*".into()
                    } else {
                        "".into()
                    },
                    name.into(),
                    body.and_then(|b| b.cluster.clone()).unwrap_or_default(),
                    body.and_then(|b| b.user.clone()).unwrap_or_default(),
                    body.and_then(|b| b.namespace.clone()).unwrap_or_default(),
                ]
            })
            .collect();
        print_table(
            &[
                "CURRENT".into(),
                "NAME".into(),
                "CLUSTER".into(),
                "AUTHINFO".into(),
                "NAMESPACE".into(),
            ],
            &rows,
            opts.no_headers,
        );
    }
    Ok(())
}

/// Ensure `entry[field]` is an object before assigning into it;
/// malformed kubeconfigs (context: "foo") error instead of panic.
pub(crate) fn ensure_entry_object<'a>(
    entry: &'a mut Value,
    field: &str,
    name: &str,
) -> Result<&'a mut Value> {
    let map = entry
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("error: kubeconfig entry \"{name}\" is not a mapping"))?;
    let value = map.entry(field.to_string()).or_insert_with(|| json!({}));
    if !value.is_object() {
        bail!("error: kubeconfig entry \"{name}\" field \"{field}\" is not a mapping");
    }
    Ok(value)
}

pub(crate) fn config_cmd_set_context(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    _path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let name = if opts.has("--current") {
        crate::types::Kubeconfig::parse(config)
            .current_context
            .as_deref()
            .unwrap_or("")
            .to_string()
    } else {
        positionals(&opts.rest).get(1).cloned().unwrap_or_default()
    };
    if name.is_empty() {
        bail!("error: you must specify a context name or --current");
    }
    if positionals(&opts.rest).len() > 2 {
        bail!("error: unexpected argument");
    }
    let existed = config_entry_exists(config, "contexts", &name);
    let contexts = config
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
        .entry("contexts")
        .or_insert_with(|| json!([]));
    if let Some(arr) = contexts.as_array_mut() {
        let existing = arr
            .iter_mut()
            .find(|c| config_entry_name(c).as_deref() == Some(name.as_str()));
        let entry = match existing {
            Some(e) => e,
            None => {
                arr.push(json!({"name": name, "context": {}}));
                arr.last_mut().unwrap()
            }
        };
        let context = ensure_entry_object(entry, "context", &name)?;
        if let Some(cluster) = opts.flag("--cluster").or_else(|| opts.cluster.clone()) {
            context["cluster"] = Value::String(cluster);
        }
        if let Some(user) = opts.flag("--user").or_else(|| opts.user.clone()) {
            context["user"] = Value::String(user);
        }
        if let Some(ns) = opts.flag("--namespace").or_else(|| opts.namespace.clone()) {
            context["namespace"] = Value::String(ns);
        }
    }
    save_config(config)?;
    println!(
        "Context \"{name}\" {}.",
        if existed { "modified" } else { "created" }
    );
    Ok(())
}

pub(crate) fn config_cmd_set_cluster(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    _path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let name = positionals(&opts.rest).get(1).cloned().unwrap_or_default();
    if name.is_empty() || name.starts_with('-') {
        bail!("error: you must specify a cluster name");
    }
    if positionals(&opts.rest).len() > 2 {
        bail!("error: unexpected argument");
    }
    let clusters = config
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
        .entry("clusters")
        .or_insert_with(|| json!([]));
    if let Some(arr) = clusters.as_array_mut() {
        let existing = arr
            .iter_mut()
            .find(|c| config_entry_name(c).as_deref() == Some(name.as_str()));
        let entry = match existing {
            Some(e) => e,
            None => {
                arr.push(json!({"name": name, "cluster": {}}));
                arr.last_mut().unwrap()
            }
        };
        let cluster = ensure_entry_object(entry, "cluster", &name)?;
        if let Some(server) = opts.flag("--server").or_else(|| opts.server.clone()) {
            cluster["server"] = Value::String(server);
        }
        if opts.insecure_set {
            // Explicit =false clears a previous true; unset leaves it.
            cluster["insecure-skip-tls-verify"] = json!(opts.insecure);
        }
        if let Some(ca) = opts
            .flag("--certificate-authority")
            .or_else(|| opts.certificate_authority.clone())
        {
            if opts.has("--embed-certs") {
                let bytes =
                    crate::fsutil::read_bytes_capped(std::path::Path::new(&ca), 4 * 1024 * 1024)
                        .ok_or_else(|| {
                            anyhow::anyhow!("error: reading certificate-authority {ca}")
                        })?;
                cluster["certificate-authority-data"] = Value::String(base64_encode(&bytes));
                cluster
                    .as_object_mut()
                    .map(|m| m.remove("certificate-authority"));
            } else {
                cluster["certificate-authority"] = Value::String(ca);
                cluster
                    .as_object_mut()
                    .map(|m| m.remove("certificate-authority-data"));
            }
        }
        if let Some(name) = opts
            .flag("--tls-server-name")
            .or_else(|| opts.tls_server_name.clone())
        {
            cluster["tls-server-name"] = Value::String(name);
        }
        if let Some(proxy) = opts.flag("--proxy-url") {
            cluster["proxy-url"] = Value::String(proxy);
        }
    }
    save_config(config)?;
    println!("Cluster \"{name}\" set.");
    Ok(())
}

pub(crate) fn config_cmd_set_credentials(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    _path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let name = positionals(&opts.rest).get(1).cloned().unwrap_or_default();
    if name.is_empty() || name.starts_with('-') {
        bail!("error: you must specify a user name");
    }
    if positionals(&opts.rest).len() > 2 {
        bail!("error: unexpected argument");
    }
    let users = config
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
        .entry("users")
        .or_insert_with(|| json!([]));
    if let Some(arr) = users.as_array_mut() {
        let existing = arr
            .iter_mut()
            .find(|c| config_entry_name(c).as_deref() == Some(name.as_str()));
        let entry = match existing {
            Some(e) => e,
            None => {
                arr.push(json!({"name": name, "user": {}}));
                arr.last_mut().unwrap()
            }
        };
        let user = ensure_entry_object(entry, "user", &name)?;
        if let Some(token) = opts.flag("--token").or_else(|| opts.token.clone()) {
            user["token"] = Value::String(token);
        }
        if let Some(username) = opts.flag("--username") {
            user["username"] = Value::String(username);
        }
        if let Some(password) = opts.flag("--password") {
            user["password"] = Value::String(password);
        }
        // --client-certificate/--client-key are globals (#126)
        // and this subcommand's locals upstream: write them
        // into the user entry, embedding with --embed-certs.
        for (flag, value, field, data_field) in [
            (
                "--client-certificate",
                &opts.client_certificate,
                "client-certificate",
                "client-certificate-data",
            ),
            (
                "--client-key",
                &opts.client_key,
                "client-key",
                "client-key-data",
            ),
        ] {
            if let Some(path) = opts.flag(flag).or_else(|| value.clone()) {
                if opts.has("--embed-certs") {
                    let bytes = crate::fsutil::read_bytes_capped(
                        std::path::Path::new(&path),
                        4 * 1024 * 1024,
                    )
                    .ok_or_else(|| anyhow::anyhow!("error: reading {field} {path}"))?;
                    user[data_field] = Value::String(base64_encode(&bytes));
                    user.as_object_mut().map(|m| m.remove(field));
                } else {
                    user[field] = Value::String(path);
                    user.as_object_mut().map(|m| m.remove(data_field));
                }
            }
        }
    }
    save_config(config)?;
    println!("User \"{name}\" set.");
    Ok(())
}

#[cfg(test)]
mod redact_tests {
    use super::*;

    #[test]
    fn config_view_redaction_covers_variants_and_userinfo() {
        let mut view = json!({
            "clusters": [{"name": "c", "cluster": {
                "server": "https://user:pass@host:6443/k8s",
                "proxy-url": "http://u:p@proxy:3128",
                "certificate-authority-data": "Q0VEQQ==",
                "extensions": [{"extension": {"api_key": "k1", "client_secret": "s1"}}]
            }}],
            "users": [{"name": "u", "user": {
                "token": "t1", "refresh_token": "t2", "password": "p1",
                "client-key-data": "KEY", "exec": {"command": "aws", "args": ["--secret", "x"]},
                "auth-provider": {"config": {"id-token": "t3"}}
            }}]
        });
        redact_kubeconfig(&mut view);
        let text = view.to_string();
        for leaked in [
            "user:pass",
            "u:p@",
            "Q0VEQQ",
            "\"k1\"",
            "\"s1\"",
            "\"t1\"",
            "\"t2\"",
            "\"p1\"",
            "KEY",
            "\"t3\"",
        ] {
            assert!(!text.contains(leaked), "leaked {leaked}: {text}");
        }
        assert!(text.contains("https://host:6443/k8s"), "{text}");
        // exec structure/paths stay visible (#146).
        assert!(text.contains("\"aws\""), "{text}");
        assert!(text.contains("DATA+OMITTED"), "{text}");
    }

    #[test]
    fn flatten_implies_raw() {
        // Upstream kubectl: --flatten implies --raw (#51).
        let opts = |rest: &[&str]| GlobalOpts {
            rest: rest.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        assert!(!config_view_redacts(&opts(&["view", "--flatten"])));
        assert!(config_view_redacts(&opts(&["view", "--minify"])));
        assert!(!config_view_redacts(&opts(&["view", "--flatten", "--raw"])));
        // --flatten --raw output is valid YAML with correctly
        // indented token/data lines that round-trip (#51).
        let token = "eyJhbGciOiJSUzI1NiIsImtpZCI6InRlc3QifQ.eyJpc3MiOiJrdWJlcm5ldGVzL3NlcnZpY2VhY2NvdW50In0.signature-part_123";
        let view = json!({
            "apiVersion": "v1", "kind": "Config",
            "users": [{"name": "u", "user": {"token": token}}],
            "clusters": [{"name": "c", "cluster": {
                "server": "https://host:6443",
                "certificate-authority-data": "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0t"
            }}]
        });
        let text = crate::yaml::to_string(&view).unwrap();
        assert!(
            text.lines().any(|l| l == format!("    token: {token}")),
            "{text}"
        );
        let back: Value = crate::yaml::from_str(&text).unwrap();
        assert_eq!(back["users"][0]["user"]["token"], token);
        // Query-string credentials and generic credential fields.
        let mut view = json!({
            "clusters": [{"name": "c", "cluster": {
                "server": "https://host:6443?token=querysecret",
                "proxy-url": "http://proxy:3128#fragsecret"
            }}],
            "users": [{"name": "u", "user": {
                "authorization": "Bearer abc", "credential": "c1",
                "key-data": "kdata", "access-key": "ak1",
                "passphrase": "pp1", "session-cookie": "sc1",
                "signature": "sig1", "key": "k9", "auth": "a9"
            }}]
        });
        redact_kubeconfig(&mut view);
        let text = view.to_string();
        for leaked in [
            "querysecret",
            "fragsecret",
            "Bearer abc",
            "\"c1\"",
            "kdata",
            "ak1",
            "pp1",
            "sc1",
            "sig1",
            "\"k9\"",
            "\"a9\"",
        ] {
            assert!(!text.contains(leaked), "leaked {leaked}: {text}");
        }
    }
}
