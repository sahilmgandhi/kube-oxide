// SPDX-License-Identifier: Apache-2.0
//! config view/get-contexts/set-context/set-cluster/set-credentials (split from config.rs, #87).

use super::*;

#[allow(unused_variables)]
pub(crate) fn config_cmd_view(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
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
        fn flatten(value: &mut Value) {
            match value {
                Value::Object(map) => {
                    for (file_key, data_key) in [
                        ("certificate-authority", "certificate-authority-data"),
                        ("client-certificate", "client-certificate-data"),
                        ("client-key", "client-key-data"),
                    ] {
                        if let Some(file) = map
                            .remove(file_key)
                            .and_then(|v| v.as_str().map(|s| s.to_string()))
                            && let Ok(bytes) = std::fs::read(&file)
                        {
                            map.insert(data_key.into(), Value::String(base64_encode(&bytes)));
                        }
                    }
                    for v in map.values_mut() {
                        flatten(v);
                    }
                }
                Value::Array(arr) => arr.iter_mut().for_each(flatten),
                _ => {}
            }
        }
        flatten(&mut view);
    }
    if !opts.has("--raw") && !opts.has("--flatten") {
        // Redact secrets like kubectl config view.
        fn redact(value: &mut Value) {
            match value {
                Value::Object(map) => {
                    for (k, v) in map.iter_mut() {
                        if k == "certificate-authority-data" {
                            *v = Value::String("DATA+OMITTED".into());
                        } else if k == "exec"
                            || k == "auth-provider"
                            || [
                                "token",
                                "password",
                                "client-key-data",
                                "client-certificate-data",
                                "id-token",
                                "access-token",
                                "refresh-token",
                                "client-secret",
                            ]
                            .contains(&k.as_str())
                        {
                            *v = Value::String("REDACTED".into());
                        } else {
                            redact(v);
                        }
                    }
                }
                Value::Array(arr) => arr.iter_mut().for_each(redact),
                _ => {}
            }
        }
        redact(&mut view);
    }
    match opts.output.as_deref() {
        Some("json") => println!("{}", serde_json::to_string_pretty(&view)?),
        Some(o) if o.starts_with("jsonpath=") => {
            let expr = o.trim_start_matches("jsonpath=");
            print!("{}", jsonpath(expr, &view).join(" "));
        }
        Some(o) if o.starts_with("jsonpath-as-json=") => {
            let expr = o.trim_start_matches("jsonpath-as-json=");
            println!("{}", jsonpath(expr, &view).join(" "));
        }
        _ => print!("{}", crate::yaml::to_string(&view)?),
    }
    Ok(())
}

#[allow(unused_variables)]
pub(crate) fn config_cmd_get_contexts(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    if opts.output.as_deref() == Some("name") {
        if let Some(ctxs) = config.get("contexts").and_then(|v| v.as_array()) {
            for c in ctxs {
                println!("{}", c.get("name").and_then(|v| v.as_str()).unwrap_or(""));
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

#[allow(unused_variables)]
pub(crate) fn config_cmd_set_context(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let name = if opts.has("--current") {
        config
            .get("current-context")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        opts.rest
            .get(1)
            .filter(|s| !s.starts_with('-'))
            .cloned()
            .unwrap_or_default()
    };
    if name.is_empty() {
        bail!("error: you must specify a context name or --current");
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
        if let Some(cluster) = opts.flag("--cluster").or_else(|| opts.cluster.clone()) {
            entry["context"]["cluster"] = Value::String(cluster);
        }
        if let Some(user) = opts.flag("--user").or_else(|| opts.user.clone()) {
            entry["context"]["user"] = Value::String(user);
        }
        if let Some(ns) = opts.flag("--namespace").or_else(|| opts.namespace.clone()) {
            entry["context"]["namespace"] = Value::String(ns);
        }
    }
    save_config(config)?;
    println!(
        "Context \"{name}\" {}.",
        if existed { "modified" } else { "created" }
    );
    Ok(())
}

#[allow(unused_variables)]
pub(crate) fn config_cmd_set_cluster(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let name = opts.rest.get(1).cloned().unwrap_or_default();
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
        if let Some(server) = opts.flag("--server").or_else(|| opts.server.clone()) {
            entry["cluster"]["server"] = Value::String(server);
        }
        if opts.insecure
            || opts
                .rest
                .iter()
                .any(|a| a == "--insecure-skip-tls-verify=true")
        {
            entry["cluster"]["insecure-skip-tls-verify"] = json!(true);
        }
        if let Some(ca) = opts.flag("--certificate-authority") {
            if opts.has("--embed-certs") {
                entry["cluster"]["certificate-authority-data"] =
                    Value::String(base64_encode(&std::fs::read(&ca)?));
            } else {
                entry["cluster"]["certificate-authority"] = Value::String(ca);
            }
        }
        if let Some(name) = opts.flag("--tls-server-name") {
            entry["cluster"]["tls-server-name"] = Value::String(name);
        }
        if let Some(proxy) = opts.flag("--proxy-url") {
            entry["cluster"]["proxy-url"] = Value::String(proxy);
        }
    }
    save_config(config)?;
    println!("Cluster \"{name}\" set.");
    Ok(())
}

#[allow(unused_variables)]
pub(crate) fn config_cmd_set_credentials(
    opts: &GlobalOpts,
    config: &mut Value,
    save_path: &str,
    path: &str,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let name = opts.rest.get(1).cloned().unwrap_or_default();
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
        if let Some(token) = opts.flag("--token").or_else(|| opts.token.clone()) {
            entry["user"]["token"] = Value::String(token);
        }
        if let Some(username) = opts.flag("--username") {
            entry["user"]["username"] = Value::String(username);
        }
        if let Some(password) = opts.flag("--password") {
            entry["user"]["password"] = Value::String(password);
        }
    }
    save_config(config)?;
    println!("User \"{name}\" set.");
    Ok(())
}
