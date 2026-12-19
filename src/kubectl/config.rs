// SPDX-License-Identifier: Apache-2.0
//! kubectl::config — split from the former monolithic kubectl.rs.

use super::*;

mod subcommands;
#[allow(unused_imports)]
pub(crate) use subcommands::*;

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
        "view" => config_cmd_view(opts, &mut config, &save_path, &path)?,
        "current-context" => {
            println!(
                "{}",
                config
                    .get("current-context")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
        }
        "get-contexts" => config_cmd_get_contexts(opts, &mut config, &save_path, &path)?,
        "use-context" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            config["current-context"] = Value::String(name.clone());
            save_config(&config)?;
            println!("Switched to context \"{name}\".");
        }
        "set-context" => config_cmd_set_context(opts, &mut config, &save_path, &path)?,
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
        "set-cluster" => config_cmd_set_cluster(opts, &mut config, &save_path, &path)?,
        "set-credentials" => config_cmd_set_credentials(opts, &mut config, &save_path, &path)?,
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
