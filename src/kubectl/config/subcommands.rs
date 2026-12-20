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
                } else if matches!(norm.as_str(), "exec" | "authprovider")
                    || [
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

/// Only `--raw` disables redaction; `--flatten`/`--minify` do
/// not. Deliberate deviation from kubectl, which treats
/// `--flatten` as implying `--raw` (#51): flattening inlines
/// cert/key file contents, and printing them (plus tokens)
/// to anyone capturing `config view --flatten` output is a
/// credential leak. `--flatten --raw` is fully unredacted.
pub(crate) fn config_view_redacts(opts: &GlobalOpts) -> bool {
    !opts.has("--raw")
}

pub(crate) fn config_cmd_view(
    opts: &GlobalOpts,
    config: &mut Value,
    _save_path: &str,
    _path: &str,
) -> Result<()> {
    let mut view = config.clone();
    if opts.has("--minify") {
        let current = view
            .get("current-context")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ctx = view
            .get("contexts")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(&current))
                    .cloned()
            });
        let cluster_name = ctx
            .as_ref()
            .and_then(|c| c.pointer("/context/cluster"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let user_name = ctx
            .as_ref()
            .and_then(|c| c.pointer("/context/user"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let pick = |view: &Value, section: &str, name: &str| -> Vec<Value> {
            view.get(section)
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|e| e.get("name").and_then(|v| v.as_str()) == Some(name))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut minified = json!({
            "apiVersion": "v1",
            "kind": "Config",
            "current-context": current,
            "contexts": ctx.map(|c| vec![c]).unwrap_or_default(),
            "clusters": pick(&view, "clusters", &cluster_name),
            "users": pick(&view, "users", &user_name),
        });
        if let Some(prefs) = view.get("preferences") {
            minified["preferences"] = prefs.clone();
        }
        view = minified;
    }
    if opts.has("--flatten") {
        // Relative cert paths resolve against the kubeconfig's
        // directory, not the process cwd. An unreadable file keeps
        // its path entry instead of silently vanishing.
        let dirs: Vec<std::path::PathBuf> =
            crate::util::kubeconfig_paths(opts.kubeconfig.as_deref())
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
                            let bytes = crate::fsutil::read_bytes_capped(
                                std::path::Path::new(&file),
                                4 * 1024 * 1024,
                            )
                            .or_else(|| {
                                dirs.iter().find_map(|d| {
                                    crate::fsutil::read_bytes_capped(
                                        &d.join(&file),
                                        4 * 1024 * 1024,
                                    )
                                })
                            });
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
        flatten(&mut view, &dirs);
    }
    // --flatten alone is not --raw (see config_view_redacts):
    // flattened cert/key data becomes DATA+OMITTED/REDACTED
    // unless --raw is also passed.
    if config_view_redacts(opts) {
        redact_kubeconfig(&mut view);
    }
    match opts.output.as_deref() {
        Some("json") => println!("{}", serde_json::to_string_pretty(&view)?),
        Some(o) if o.starts_with("jsonpath=") => {
            let expr = o.trim_start_matches("jsonpath=");
            print!("{}", jsonpath(expr, &view).join(" "));
        }
        Some(o) if o.starts_with("jsonpath-as-json=") => {
            let expr = o.trim_start_matches("jsonpath-as-json=");
            println!("{}", json!(jsonpath(expr, &view)));
        }
        Some(o) if o.starts_with("go-template=") => {
            let template = o.trim_start_matches("go-template=");
            print!("{}", go_template(template, &view)?);
        }
        _ => print!("{}", crate::yaml::to_string(&view)?),
    }
    Ok(())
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
            arr.retain(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
        }
    }
    if opts.output.as_deref() == Some("name") {
        if let Some(ctxs) = config.get("contexts").and_then(|v| v.as_array()) {
            for c in ctxs {
                println!(
                    "{}",
                    crate::ui::clean_text(c.get("name").and_then(|v| v.as_str()).unwrap_or(""))
                );
            }
        }
    } else {
        let current = config
            .get("current-context")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let rows: Vec<Vec<String>> = config
            .get("contexts")
            .and_then(|v| v.as_array())
            .map(|ctxs| {
                ctxs.iter()
                    .map(|c| {
                        let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        vec![
                            if name == current {
                                "*".into()
                            } else {
                                "".into()
                            },
                            name.into(),
                            c.pointer("/context/cluster")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                            c.pointer("/context/user")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                            c.pointer("/context/namespace")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default();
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
        config
            .get("current-context")
            .and_then(|v| v.as_str())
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
    let existed = config
        .get("contexts")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .any(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
        })
        .unwrap_or(false);
    let contexts = config
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
        .entry("contexts")
        .or_insert_with(|| json!([]));
    if let Some(arr) = contexts.as_array_mut() {
        let existing = arr
            .iter_mut()
            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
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
            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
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
        if let Some(ca) = opts.flag("--certificate-authority") {
            if opts.has("--embed-certs") {
                let bytes =
                    crate::fsutil::read_bytes_capped(std::path::Path::new(&ca), 4 * 1024 * 1024)
                        .ok_or_else(|| {
                            anyhow::anyhow!("error: reading certificate-authority {ca}")
                        })?;
                cluster["certificate-authority-data"] = Value::String(base64_encode(&bytes));
            } else {
                cluster["certificate-authority"] = Value::String(ca);
            }
        }
        if let Some(name) = opts.flag("--tls-server-name") {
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
            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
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
        assert!(text.contains("DATA+OMITTED"), "{text}");
    }

    #[test]
    fn flatten_without_raw_still_redacts() {
        // Regression: --flatten used to skip redaction entirely,
        // printing tokens/private keys like --raw.
        let opts = |rest: &[&str]| GlobalOpts {
            rest: rest.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        assert!(config_view_redacts(&opts(&["view", "--flatten"])));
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
