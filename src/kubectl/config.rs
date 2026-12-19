// SPDX-License-Identifier: Apache-2.0
//! kubectl::config — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) async fn cmd_config(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let paths = kubeconfig_paths(opts);
    let path = paths.first().cloned().unwrap_or_default();
    // Merge all KUBECONFIG files like kubectl (first definition wins).
    let mut config = json!({});
    let mut per_file: Vec<(String, Value)> = Vec::new();
    for file_path in &paths {
        let file_config = load_kubeconfig(file_path)?;
        if let Some(map) = file_config.as_object() {
            for (key, value) in map {
                if ["clusters", "contexts", "users"].contains(&key.as_str()) {
                    let existing = config
                        .as_object_mut()
                        .unwrap()
                        .entry(key.clone())
                        .or_insert_with(|| json!([]));
                    if let (Some(existing), Some(incoming)) =
                        (existing.as_array_mut(), value.as_array())
                    {
                        for entry in incoming {
                            let name = entry.get("name").and_then(|v| v.as_str());
                            if !existing
                                .iter()
                                .any(|e| e.get("name").and_then(|v| v.as_str()) == name)
                            {
                                existing.push(entry.clone());
                            }
                        }
                    }
                } else if config.get(key).is_none() {
                    config[key] = value.clone();
                }
            }
        }
        per_file.push((file_path.clone(), file_config));
    }
    // Mutations go to the file defining the entry, else the first file;
    // reload that file alone so merged entries aren't duplicated into it.
    let mutating = matches!(
        sub.as_str(),
        "use-context"
            | "set-context"
            | "delete-context"
            | "rename-context"
            | "set-cluster"
            | "set-credentials"
            | "unset"
    );
    let mut save_path = path.clone();
    if mutating && paths.len() > 1 {
        let section = match sub.as_str() {
            "set-cluster" => Some("clusters"),
            "set-credentials" => Some("users"),
            "use-context" | "set-context" | "delete-context" | "rename-context" => Some("contexts"),
            _ => None,
        };
        let entry_name = if sub == "set-context" && opts.has("--current") {
            config
                .get("current-context")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            opts.rest.get(1).cloned().unwrap_or_default()
        };
        if let Some(section) = section {
            for (file_path, file_config) in &per_file {
                let found = file_config
                    .get(section)
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .any(|e| e.get("name").and_then(|v| v.as_str()) == Some(&entry_name))
                    })
                    .unwrap_or(false);
                if found {
                    save_path = file_path.clone();
                    break;
                }
            }
        }
        // Keep merged current-context for --current resolution, but
        // don't write it into a file that didn't define it.
        let merged_current = config
            .get("current-context")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        config = load_kubeconfig(&save_path)?;
        if sub == "set-context"
            && opts.has("--current")
            && config.get("current-context").is_none()
            && let Some(current) = merged_current
        {
            config["current-context"] = Value::String(current);
        }
    }
    let save_config = |config: &Value| save_kubeconfig(&save_path, config);
    match sub.as_str() {
        "view" => {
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
                                    map.insert(
                                        data_key.into(),
                                        Value::String(base64_encode(&bytes)),
                                    );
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
        }
        "current-context" => {
            println!(
                "{}",
                config
                    .get("current-context")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
        }
        "get-contexts" => {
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
        }
        "use-context" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            config["current-context"] = Value::String(name.clone());
            save_config(&config)?;
            println!("Switched to context \"{name}\".");
        }
        "set-context" => {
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
            save_config(&config)?;
            println!(
                "Context \"{name}\" {}.",
                if existed { "modified" } else { "created" }
            );
        }
        "delete-context" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                arr.retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
            }
            save_config(&config)?;
            println!("Deleted context {name} from {path}");
        }
        "rename-context" => {
            let (old, new) = (
                opts.rest.get(1).cloned().unwrap_or_default(),
                opts.rest.get(2).cloned().unwrap_or_default(),
            );
            if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                for c in arr.iter_mut() {
                    if c.get("name").and_then(|v| v.as_str()) == Some(old.as_str()) {
                        c["name"] = Value::String(new.clone());
                    }
                }
            }
            if config.get("current-context").and_then(|v| v.as_str()) == Some(old.as_str()) {
                config["current-context"] = Value::String(new.clone());
            }
            save_config(&config)?;
            println!("Context \"{old}\" renamed to \"{new}\".");
        }
        "set-cluster" => {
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
            save_config(&config)?;
            println!("Cluster \"{name}\" set.");
        }
        "set-credentials" => {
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
            save_config(&config)?;
            println!("User \"{name}\" set.");
        }
        "unset" => {
            let key = opts.rest.get(1).cloned().unwrap_or_default();
            // current-context, contexts.NAME, clusters.NAME, users.NAME
            if key == "current-context" {
                if let Some(map) = config.as_object_mut() {
                    map.remove("current-context");
                }
            } else if let Some((section, name)) = key.split_once('.')
                && let Some(arr) = config.get_mut(section).and_then(|v| v.as_array_mut())
            {
                arr.retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name));
            }
            save_config(&config)?;
            println!("Property \"{key}\" unset.");
        }
        other => bail!("error: unknown config subcommand \"{other}\""),
    }
    Ok(())
}

pub(crate) const KUBECTL_COMMANDS: &[&str] = &[
    "get",
    "describe",
    "create",
    "apply",
    "delete",
    "edit",
    "patch",
    "replace",
    "scale",
    "rollout",
    "set",
    "expose",
    "run",
    "autoscale",
    "wait",
    "diff",
    "label",
    "annotate",
    "logs",
    "exec",
    "attach",
    "port-forward",
    "cp",
    "stern",
    "tree",
    "capacity",
    "ctx",
    "ns",
    "popeye",
    "conform",
    "kubecm",
    "alpha",
    "debug",
    "proxy",
    "top",
    "events",
    "explain",
    "api-resources",
    "api-versions",
    "cluster-info",
    "version",
    "auth",
    "cordon",
    "uncordon",
    "drain",
    "taint",
    "certificate",
    "config",
    "completion",
    "kustomize",
];

pub(crate) fn cmd_completion(opts: &GlobalOpts) -> Result<()> {
    let shell = opts.rest.first().map(|s| s.as_str()).unwrap_or("bash");
    let commands = KUBECTL_COMMANDS.join(" ");
    match shell {
        "bash" => println!(
            "_kubectl_oxide() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  COMPREPLY=( $(compgen -W \"{commands}\" -- \"$cur\") )\n}}\ncomplete -F _kubectl_oxide kubectl-oxide ko-ctl"
        ),
        "zsh" => println!(
            "#compdef kubectl-oxide ko-ctl\n_kubectl_oxide() {{\n  local -a commands\n  commands=({commands})\n  _describe 'command' commands\n}}\n_kubectl_oxide \"$@\""
        ),
        "fish" => {
            for cmd in KUBECTL_COMMANDS {
                println!("complete -c kubectl-oxide -c ko-ctl -n '__fish_use_subcommand' -a {cmd}");
            }
        }
        other => bail!("error: unknown shell \"{other}\" (bash|zsh|fish)"),
    }
    Ok(())
}

pub(crate) fn kubeconfig_paths(opts: &GlobalOpts) -> Vec<String> {
    if let Some(path) = &opts.kubeconfig {
        return path
            .split(':')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    if let Ok(env) = std::env::var("KUBECONFIG")
        && !env.is_empty()
    {
        return env
            .split(':')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    vec![format!(
        "{}/.kube/config",
        std::env::var("HOME").unwrap_or_default()
    )]
}

pub(crate) fn load_kubeconfig(path: &str) -> Result<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let value: Value = crate::yaml::from_str(&text)
                .map_err(|e| anyhow::anyhow!("error: parsing kubeconfig {path}: {e}"))?;
            if value.is_null() {
                Ok(json!({}))
            } else if value.is_object() {
                Ok(value)
            } else {
                bail!("error: kubeconfig {path} is not a mapping")
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => bail!("error: reading kubeconfig {path}: {e}"),
    }
}

pub(crate) fn save_kubeconfig(path: &str, config: &Value) -> Result<()> {
    let mut owned;
    let config = if config.get("apiVersion").is_none() || config.get("kind").is_none() {
        owned = config.clone();
        if owned.get("apiVersion").is_none() {
            owned["apiVersion"] = json!("v1");
        }
        if owned.get("kind").is_none() {
            owned["kind"] = json!("Config");
        }
        &owned
    } else {
        config
    };
    let tmp = format!(
        "{path}.tmp-{}-{}",
        std::process::id(),
        now_unix() % 1_000_000
    );
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(crate::yaml::to_string(config)?.as_bytes())?;
        file.sync_all()?;
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    std::fs::rename(&tmp, &target)?;
    Ok(())
}

/// Previous context/namespace, stored next to the first kubeconfig
/// (kubectx uses ~/.kube/kubectx the same way).
pub(crate) fn previous_file(opts: &GlobalOpts, kind: &str) -> String {
    let first = kubeconfig_paths(opts)
        .into_iter()
        .next()
        .unwrap_or_default();
    let dir = std::path::Path::new(&first)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{dir}/.kube-oxide-previous-{kind}")
}

pub(crate) fn read_previous(opts: &GlobalOpts, kind: &str) -> Option<String> {
    std::fs::read_to_string(previous_file(opts, kind))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn write_previous(opts: &GlobalOpts, kind: &str, value: &str) {
    let _ = std::fs::write(previous_file(opts, kind), value);
}

/// All contexts across KUBECONFIG files (first file wins on duplicates),
/// plus the effective current-context.
pub(crate) fn merged_contexts(opts: &GlobalOpts) -> Result<(Vec<Value>, Option<String>)> {
    let mut contexts: Vec<Value> = Vec::new();
    let mut current: Option<String> = None;
    for path in kubeconfig_paths(opts) {
        let config = load_kubeconfig(&path)?;
        if current.is_none() {
            current = config
                .get("current-context")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
        if let Some(entries) = config.get("contexts").and_then(|v| v.as_array()) {
            for entry in entries {
                let name = entry.get("name").and_then(|v| v.as_str());
                if !contexts
                    .iter()
                    .any(|c| c.get("name").and_then(|v| v.as_str()) == name)
                {
                    contexts.push(entry.clone());
                }
            }
        }
    }
    Ok((contexts, current))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kubeconfig_paths_default() {
        let o = GlobalOpts::default();
        assert!(!kubeconfig_paths(&o).is_empty());
        let o = GlobalOpts {
            kubeconfig: Some("/tmp/a:/tmp/b".into()),
            ..Default::default()
        };
        assert_eq!(kubeconfig_paths(&o), ["/tmp/a", "/tmp/b"]);
    }
}
