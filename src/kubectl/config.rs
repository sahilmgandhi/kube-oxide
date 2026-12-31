// SPDX-License-Identifier: Apache-2.0
//! `config` kubeconfig view/edit commands and shell completion.

use super::*;

mod subcommands;
pub(crate) use subcommands::*;

pub(crate) fn config_entry_exists(config: &Value, section: &str, name: &str) -> bool {
    crate::types::Kubeconfig::parse(config)
        .entry_names(section)
        .into_iter()
        .any(|entry| entry == Some(name))
}

/// Entry name of one kubeconfig list entry being edited in
/// place (the document itself stays `Value` so unknown fields
/// and ordering survive the round-trip).
pub(crate) fn config_entry_name(entry: &Value) -> Option<String> {
    crate::types::KubeconfigNamed::parse(entry).name
}

pub(crate) fn kuberc_path(opts: &GlobalOpts) -> std::path::PathBuf {
    if let Some(p) = opts.flag("--kuberc") {
        return p.into();
    }
    if let Ok(p) = std::env::var("KUBERC")
        && !p.is_empty()
        && p != "off"
    {
        return p.into();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new(&home).join(".kube/kuberc")
}
pub(crate) fn kuberc_defaults(command: &str) -> Vec<(String, String)> {
    if std::env::var("KUBECTL_KUBERC").is_ok_and(|v| v == "false")
        || std::env::var("KUBERC").is_ok_and(|v| v == "off")
    {
        return vec![];
    }
    let opts = GlobalOpts::default();
    let Ok(text) = std::fs::read_to_string(kuberc_path(&opts)) else {
        return vec![];
    };
    let Ok(v) = crate::yaml::from_str::<Value>(&text) else {
        return vec![];
    };
    let mut out = vec![];
    if let Some(defaults) = v.get("defaults").and_then(Value::as_array) {
        for d in defaults {
            if d.get("command").and_then(Value::as_str) == Some(command)
                && let Some(options) = d.get("options").and_then(Value::as_array)
            {
                for o in options {
                    if let (Some(n), Some(val)) = (
                        o.get("name").and_then(Value::as_str),
                        o.get("default").and_then(Value::as_str),
                    ) {
                        out.push((n.to_string(), val.to_string()));
                    }
                }
            }
        }
    }
    out
}
pub(crate) fn cmd_kuberc(opts: &GlobalOpts) -> Result<()> {
    let pos = positionals(&opts.rest);
    let sub = pos.first().map(|s| s.as_str()).unwrap_or("view");
    let path = kuberc_path(opts);
    let mut doc: Value = std::fs::read_to_string(&path).ok()
        .and_then(|t| crate::yaml::from_str(&t).ok())
        .unwrap_or_else(|| json!({"apiVersion":"kubectl.config.k8s.io/v1beta1","kind":"Preference","defaults":[],"aliases":[]}));
    match sub {
        "view" => {
            match opts.output.as_deref() {
                Some("json") => println!("{}", serde_json::to_string_pretty(&doc)?),
                Some(o @ ("yaml" | "kyaml")) => print!("{}", crate::yaml::to_output(o, &doc)?),
                _ => print!("{}", crate::yaml::to_string(&doc)?),
            }
            Ok(())
        }
        "set" => {
            let section = opts.flag("--section").unwrap_or_else(|| "defaults".into());
            let command = opts
                .flag("--command")
                .ok_or_else(|| anyhow::anyhow!("error: --command is required"))?;
            let option = opts
                .flag("--option")
                .ok_or_else(|| anyhow::anyhow!("error: --option is required"))?;
            let (name, value) = option
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("error: --option must be name=value"))?;
            if section != "defaults" {
                bail!("error: unsupported kuberc section \"{section}\"");
            }
            let defaults = doc["defaults"]
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("error: invalid kuberc"))?;
            let entry = match defaults
                .iter_mut()
                .find(|d| d.get("command").and_then(Value::as_str) == Some(&command))
            {
                Some(e) => e,
                None => {
                    defaults.push(json!({"command":command,"options":[]}));
                    defaults.last_mut().unwrap()
                }
            };
            let options = entry["options"].as_array_mut().unwrap();
            match options
                .iter_mut()
                .find(|o| o.get("name").and_then(Value::as_str) == Some(name))
            {
                Some(o) => o["default"] = json!(value),
                None => options.push(json!({"name":name,"default":value})),
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            crate::fsutil::atomic_write_private(&path, crate::yaml::to_string(&doc)?.as_bytes())?;
            Ok(())
        }
        other => bail!("error: unknown kuberc subcommand \"{other}\""),
    }
}

pub(crate) async fn cmd_config(opts: &GlobalOpts) -> Result<()> {
    // Flags may precede the subcommand (`config --raw view`);
    // positionals are the subcommand and its arguments.
    let pos = positionals(&opts.rest);
    let sub = pos.first().cloned().unwrap_or_default();
    let paths = crate::util::kubeconfig_paths(opts.kubeconfig.as_deref());
    // An explicitly named kubeconfig that does not exist is an
    // error, not an empty config (kubectl: `stat ...: no such
    // file or directory`). The set-* commands are exempt: they
    // create the file. A missing *default* kubeconfig stays an
    // empty config, like kubectl.
    if opts.kubeconfig.is_some()
        && !matches!(
            sub.as_str(),
            "set-context" | "set-cluster" | "set-credentials" | "set"
        )
    {
        for file_path in &paths {
            if !std::path::Path::new(file_path).exists() {
                bail!("error: stat {file_path}: no such file or directory");
            }
        }
    }
    let (path, mut config, merged, merged_current, save_path) =
        config_load(opts, &pos, &sub, &paths)?;
    let mut ctx = ConfigCmdCtx {
        opts,
        pos: &pos,
        sub: &sub,
        path: &path,
        paths: &paths,
        config: &mut config,
        merged: &merged,
        merged_current: &merged_current,
        save_path: &save_path,
    };
    if cmd_config_a(&mut ctx)? || cmd_config_b(&mut ctx)? || cmd_config_c(&mut ctx)? {
        return Ok(());
    }
    bail!("error: unknown config subcommand \"{sub}\"")
}

fn config_load(
    opts: &GlobalOpts,
    pos: &[String],
    sub: &str,
    paths: &[String],
) -> Result<(String, Value, Value, Option<String>, String)> {
    let path = paths.first().cloned().unwrap_or_default();
    let (mut config, per_file) = config_merge_files(paths)?;
    // Mutations go to the file defining the entry, else the first file;
    // reload that file alone so merged entries aren't duplicated into it.
    let mutating = matches!(
        sub,
        "use-context"
            | "set-context"
            | "delete-context"
            | "rename-context"
            | "set-cluster"
            | "set-credentials"
            | "unset"
            | "set"
            | "delete-cluster"
            | "delete-user"
    );
    // Merged view for existence validation; `config` below may be
    // reloaded from a single file for the actual mutation.
    let merged = config.clone();
    let merged_current = crate::types::Kubeconfig::parse(&config).current_context;
    let mut save_path = path.clone();
    if mutating && paths.len() > 1 {
        // current-context is read first-file-wins, so use-context
        // must write it to the first file even when the context is
        // defined in a later one, or the switch is shadowed.
        let section = match sub {
            "set-cluster" => Some("clusters"),
            "set-credentials" => Some("users"),
            "set-context" | "delete-context" | "rename-context" => Some("contexts"),
            "delete-cluster" => Some("clusters"),
            "delete-user" => Some("users"),
            "unset" | "set" => match pos
                .get(1)
                .and_then(|k| k.split_once('.'))
                .map(|(section, _)| section)
            {
                Some(section @ ("contexts" | "clusters" | "users")) => Some(section),
                _ => None,
            },
            _ => None,
        };
        let entry_name = if sub == "unset" || sub == "set" {
            // contexts.NAME[.property]: NAME may contain dots;
            // strip a trailing known property segment.
            pos.get(1)
                .and_then(|k| k.split_once('.'))
                .map(|(_, rest)| {
                    let known = [
                        "namespace",
                        "cluster",
                        "user",
                        "server",
                        "certificate-authority",
                        "certificate-authority-data",
                        "insecure-skip-tls-verify",
                        "token",
                        "username",
                        "password",
                        "client-certificate",
                        "client-certificate-data",
                        "client-key",
                        "client-key-data",
                        "proxy-url",
                        "tls-server-name",
                    ];
                    match rest.rsplit_once('.') {
                        Some((name, prop)) if known.contains(&prop) => name.to_string(),
                        _ => rest.to_string(),
                    }
                })
                .unwrap_or_default()
        } else if sub == "set-context" && opts.has("--current") {
            crate::types::Kubeconfig::parse(&config)
                .current_context
                .unwrap_or_default()
        } else {
            pos.get(1).cloned().unwrap_or_default()
        };
        if let Some(section) = section {
            for (file_path, file_config) in &per_file {
                let found = config_entry_exists(file_config, section, &entry_name);
                if found {
                    save_path = file_path.clone();
                    break;
                }
            }
        }
        config = load_kubeconfig(&save_path)?;
        if sub == "set-context"
            && opts.has("--current")
            && crate::types::Kubeconfig::parse(&config)
                .current_context
                .is_none()
            && let Some(current) = &merged_current
        {
            config["current-context"] = Value::String(current.clone());
        }
    }
    Ok((path, config, merged, merged_current, save_path))
}

fn config_merge_files(paths: &[String]) -> Result<(Value, Vec<(String, Value)>)> {
    // Merge all KUBECONFIG files like kubectl (first definition wins).
    let mut config = json!({});
    let mut per_file: Vec<(String, Value)> = Vec::new();
    for file_path in paths {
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
                            let name = config_entry_name(entry);
                            if !existing.iter().any(|e| config_entry_name(e) == name) {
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
    Ok((config, per_file))
}

/// Loaded kubeconfig state shared by the `config` subcommand
/// groups; each returns whether it handled `sub`.
struct ConfigCmdCtx<'a> {
    opts: &'a GlobalOpts,
    pos: &'a [String],
    sub: &'a str,
    path: &'a str,
    paths: &'a [String],
    config: &'a mut Value,
    merged: &'a Value,
    merged_current: &'a Option<String>,
    save_path: &'a str,
}

fn cmd_config_a(ctx: &mut ConfigCmdCtx<'_>) -> Result<bool> {
    let (opts, pos, sub, path) = (ctx.opts, ctx.pos, ctx.sub, ctx.path);
    let (merged, save_path) = (ctx.merged, ctx.save_path);
    let config = &mut *ctx.config;
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    match sub {
        "view" => config_cmd_view(opts, config, save_path, path)?,
        "current-context" => {
            if pos.len() > 1 {
                bail!("error: unexpected argument \"{}\"", pos[1]);
            }
            println!(
                "{}",
                crate::ui::clean_text(
                    crate::types::Kubeconfig::parse(config)
                        .current_context
                        .as_deref()
                        .unwrap_or(""),
                )
            );
        }
        "get-contexts" => config_cmd_get_contexts(opts, config, save_path, path)?,
        "use-context" => {
            let name = pos.get(1).cloned().unwrap_or_default();
            if name.is_empty() || name.starts_with('-') || pos.len() > 2 {
                bail!("error: you must specify a context name");
            }
            if !config_entry_exists(merged, "contexts", &name) {
                bail!("error: no context exists with the name \"{name}\"");
            }
            config["current-context"] = Value::String(name.clone());
            save_config(config)?;
            println!("Switched to context \"{}\".", crate::ui::clean_text(&name));
        }
        "set-context" => config_cmd_set_context(opts, config, save_path, path)?,
        "delete-context" => {
            let name = pos.get(1).cloned().unwrap_or_default();
            if name.is_empty() || pos.len() > 2 {
                bail!("error: you must specify a context name");
            }
            if !config_entry_exists(merged, "contexts", &name) {
                bail!("error: no context exists with the name \"{name}\"");
            }
            if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                arr.retain(|c| config_entry_name(c).as_deref() != Some(name.as_str()));
            }
            save_config(config)?;
            println!(
                "Deleted context {} from {}",
                crate::ui::clean_text(&name),
                crate::ui::clean_text(save_path)
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn cmd_config_b(ctx: &mut ConfigCmdCtx<'_>) -> Result<bool> {
    let (opts, pos, sub, path) = (ctx.opts, ctx.pos, ctx.sub, ctx.path);
    let (merged, merged_current, save_path) = (ctx.merged, ctx.merged_current, ctx.save_path);
    let config = &mut *ctx.config;
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    match sub {
        "rename-context" => {
            let (old, new) = (
                pos.get(1).cloned().unwrap_or_default(),
                pos.get(2).cloned().unwrap_or_default(),
            );
            if old.is_empty() || new.is_empty() || new.starts_with('-') || pos.len() > 3 {
                bail!("error: you must specify the old and new context names");
            }
            if !config_entry_exists(merged, "contexts", &old) {
                bail!("error: no context exists with the name \"{old}\"");
            }
            if config_entry_exists(merged, "contexts", &new) {
                bail!("error: context \"{new}\" already exists");
            }
            if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                for c in arr.iter_mut() {
                    if config_entry_name(c).as_deref() == Some(old.as_str()) {
                        c["name"] = Value::String(new.clone());
                    }
                }
            }
            if crate::types::Kubeconfig::parse(config)
                .current_context
                .as_deref()
                == Some(old.as_str())
            {
                config["current-context"] = Value::String(new.clone());
            }
            save_config(config)?;
            // The effective current-context is first-file-wins; if
            // the renamed context was current and its entry lives
            // in a later file, update the first file too or the
            // merged view still points at the old name.
            if merged_current.as_deref() == Some(old.as_str()) && save_path != path {
                let mut first = load_kubeconfig(path)?;
                first["current-context"] = Value::String(new.clone());
                save_kubeconfig(path, &first)?;
            }
            println!(
                "Context \"{}\" renamed to \"{}\".",
                crate::ui::clean_text(&old),
                crate::ui::clean_text(&new)
            );
        }
        "set-cluster" => config_cmd_set_cluster(opts, config, save_path, path)?,
        "set-credentials" => config_cmd_set_credentials(opts, config, save_path, path)?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn cmd_config_c(ctx: &mut ConfigCmdCtx<'_>) -> Result<bool> {
    let (pos, sub, paths) = (ctx.pos, ctx.sub, ctx.paths);
    let (merged, save_path) = (ctx.merged, ctx.save_path);
    let config = &mut *ctx.config;
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    match sub {
        "unset" => config_cmd_unset(pos, paths, merged, save_path, config)?,
        "get-clusters" => {
            println!("NAME");
            if let Some(arr) = config.get("clusters").and_then(|v| v.as_array()) {
                for entry in arr {
                    if let Some(name) = config_entry_name(entry) {
                        println!("{}", crate::ui::clean_text(&name));
                    }
                }
            }
        }
        "get-users" => {
            println!("NAME");
            if let Some(arr) = config.get("users").and_then(|v| v.as_array()) {
                for entry in arr {
                    if let Some(name) = config_entry_name(entry) {
                        println!("{}", crate::ui::clean_text(&name));
                    }
                }
            }
        }
        "delete-cluster" | "delete-user" => {
            let section = if sub == "delete-cluster" {
                "clusters"
            } else {
                "users"
            };
            let name = pos.get(1).cloned().unwrap_or_default();
            if name.is_empty() || pos.len() > 2 {
                bail!("error: you must specify a name");
            }
            if !config_entry_exists(merged, section, &name) {
                bail!("error: no {section} entry exists with the name \"{name}\"");
            }
            if let Some(arr) = config.get_mut(section).and_then(|v| v.as_array_mut()) {
                arr.retain(|c| config_entry_name(c).as_deref() != Some(name.as_str()));
            }
            save_config(config)?;
            println!(
                "Deleted {} {} from {}",
                section.trim_end_matches('s'),
                crate::ui::clean_text(&name),
                crate::ui::clean_text(save_path)
            );
        }
        "set" => config_cmd_set(pos, merged, save_path, config)?,
        other => bail!("error: unknown config subcommand \"{other}\""),
    }
    Ok(true)
}

fn config_cmd_unset(
    pos: &[String],
    paths: &[String],
    merged: &Value,
    save_path: &str,
    config: &mut Value,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    let key = pos.get(1).cloned().unwrap_or_default();
    if key.is_empty() || pos.len() > 2 {
        bail!("error: you must specify a property to unset");
    }
    // current-context, contexts.NAME, clusters.NAME, users.NAME
    if key == "current-context" {
        if paths.len() > 1 {
            // Remove from every file defining it, or a later
            // file's value resurfaces in the merged view.
            for file_path in paths {
                let mut file_config = load_kubeconfig(file_path)?;
                if let Some(map) = file_config.as_object_mut()
                    && map.remove("current-context").is_some()
                {
                    save_kubeconfig(file_path, &file_config)?;
                }
            }
        } else {
            if let Some(map) = config.as_object_mut() {
                map.remove("current-context");
            }
            save_config(config)?;
        }
    } else if let Some((section, rest)) = key.split_once('.')
        && ["contexts", "clusters", "users"].contains(&section)
    {
        // contexts.NAME[.property]: entry names may
        // contain dots; a trailing known property means
        // unset just that field (#122).
        let singular = section.trim_end_matches('s');
        let known: &[&str] = match section {
            "contexts" => &["namespace", "cluster", "user"],
            "clusters" => &[
                "server",
                "certificate-authority",
                "certificate-authority-data",
                "insecure-skip-tls-verify",
                "proxy-url",
                "tls-server-name",
            ],
            _ => &[
                "token",
                "username",
                "password",
                "client-certificate",
                "client-certificate-data",
                "client-key",
                "client-key-data",
            ],
        };
        let (name, property) = match rest.rsplit_once('.') {
            Some((name, prop))
                if known.contains(&prop) && config_entry_exists(merged, section, name) =>
            {
                (name.to_string(), Some(prop.to_string()))
            }
            _ => (rest.to_string(), None),
        };
        if !config_entry_exists(merged, section, &name) {
            bail!("error: no {section} entry exists with the name \"{name}\"");
        }
        // Multi-file: unset in every file defining it, or a
        // later file's value (e.g. client-key-data) resurfaces.
        let unset_in = |cfg: &mut Value| {
            if let Some(arr) = cfg.get_mut(section).and_then(|v| v.as_array_mut()) {
                if let Some(property) = &property {
                    for entry in arr.iter_mut() {
                        if config_entry_name(entry).as_deref() == Some(name.as_str())
                            && let Some(inner) =
                                entry.get_mut(singular).and_then(|v| v.as_object_mut())
                        {
                            inner.remove(property);
                        }
                    }
                } else {
                    arr.retain(|c| config_entry_name(c).as_deref() != Some(name.as_str()));
                }
            }
        };
        if paths.len() > 1 {
            for file_path in paths {
                let mut file_config = load_kubeconfig(file_path)?;
                let before = file_config.clone();
                unset_in(&mut file_config);
                if file_config != before {
                    save_kubeconfig(file_path, &file_config)?;
                }
            }
        } else {
            unset_in(config);
            save_config(config)?;
        }
    } else {
        bail!("error: unknown property \"{key}\"");
    }
    println!("Property \"{}\" unset.", crate::ui::clean_text(&key));
    Ok(())
}

fn config_cmd_set(
    pos: &[String],
    merged: &Value,
    save_path: &str,
    config: &mut Value,
) -> Result<()> {
    let save_config = |config: &Value| save_kubeconfig(save_path, config);
    // config set PROPERTY VALUE, e.g.
    // contexts.NAME.namespace VALUE / current-context VALUE
    let property = pos.get(1).cloned().unwrap_or_default();
    let value = pos.get(2).cloned().unwrap_or_default();
    if property.is_empty() || pos.len() > 3 {
        bail!("error: usage: config set PROPERTY VALUE");
    }
    if property == "current-context" {
        config["current-context"] = Value::String(value);
    } else if let Some((section, rest)) = property.split_once('.')
        && ["contexts", "clusters", "users"].contains(&section)
    {
        let singular = section.trim_end_matches('s');
        let (name, field) = rest
            .rsplit_once('.')
            .ok_or_else(|| anyhow::anyhow!("error: unknown property \"{property}\""))?;
        // Like upstream, `config set` creates a missing
        // entry (#132); the merged_entry fallback below
        // builds it. Also creates it in the save file if
        // it was merged from another file.
        if config
            .get(section)
            .and_then(|v| v.as_array())
            .is_none_or(|arr| {
                !arr.iter()
                    .any(|c| config_entry_name(c).as_deref() == Some(name))
            })
        {
            let merged_entry = merged
                .get(section)
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find(|c| config_entry_name(c).as_deref() == Some(name))
                        .cloned()
                })
                .unwrap_or_else(|| json!({"name": name, singular: {}}));
            if config.get(section).and_then(|v| v.as_array()).is_none() {
                config[section] = json!([]);
            }
            if let Some(arr) = config.get_mut(section).and_then(|v| v.as_array_mut()) {
                arr.push(merged_entry);
            }
        }
        if let Some(arr) = config.get_mut(section).and_then(|v| v.as_array_mut()) {
            for entry in arr.iter_mut() {
                if config_entry_name(entry).as_deref() == Some(name) {
                    if entry.get(singular).is_none() {
                        entry[singular] = json!({});
                    }
                    entry[singular][field] = if value == "true" {
                        json!(true)
                    } else if value == "false" {
                        json!(false)
                    } else {
                        Value::String(value.clone())
                    };
                }
            }
        }
    } else {
        bail!("error: unknown property \"{property}\"");
    }
    save_config(config)?;
    println!("Property \"{}\" set.", crate::ui::clean_text(&property));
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
    "helm",
    "krew",
    "plugin",
    "validate",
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
    "kuberc",
    "completion",
    "kustomize",
];

pub(crate) fn cmd_completion(opts: &GlobalOpts) -> Result<()> {
    let positional = positionals(&opts.rest);
    let shell = positional.first().map(|s| s.as_str()).unwrap_or("bash");
    let commands = KUBECTL_COMMANDS.join(" ");
    match shell {
        "bash" => println!(
            "_kubectl_oxide() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  COMPREPLY=( $(compgen -W \"{commands}\" -- \"$cur\") )\n}}\ncomplete -F _kubectl_oxide kubectl-oxide ko-ctl"
        ),
        "zsh" => println!(
            "#compdef kubectl-oxide ko-ctl\n_kubectl_oxide() {{\n  local -a commands\n  commands=({commands})\n  _describe 'command' commands\n}}\ncompdef _kubectl_oxide kubectl-oxide ko-ctl"
        ),
        "fish" => {
            for cmd in KUBECTL_COMMANDS {
                println!("complete -c kubectl-oxide -c ko-ctl -n '__fish_use_subcommand' -a {cmd}");
            }
        }
        "powershell" => {
            println!(
                "Register-ArgumentCompleter -CommandName 'kubectl-oxide','ko-ctl' -ScriptBlock {{ param($wordToComplete, $commandAst, $cursorPosition) @({}) | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }} }}",
                KUBECTL_COMMANDS
                    .iter()
                    .map(|c| format!("'{c}'"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        other => bail!("error: unknown shell \"{other}\" (bash|zsh|fish|powershell)"),
    }
    Ok(())
}

pub(crate) fn load_kubeconfig(path: &str) -> Result<Value> {
    // Capped read: a planted/huge kubeconfig (or a symlink to
    // /dev/zero) must not OOM/hang config commands. Oversize is
    // an error, never an empty config a later save would write
    // back over the real one.
    let read = (|| -> std::io::Result<String> {
        use std::io::Read;
        let file = std::fs::File::open(path)?;
        if file.metadata().map(|m| m.len()).unwrap_or(u64::MAX) > 16 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "kubeconfig exceeds 16 MiB",
            ));
        }
        let mut bytes = Vec::new();
        file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "kubeconfig exceeds 16 MiB",
            ));
        }
        String::from_utf8(bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    })();
    match read {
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
    let typed = crate::types::Kubeconfig::parse(config);
    let config = if typed.api_version.is_none() || typed.kind.is_none() {
        owned = config.clone();
        if typed.api_version.is_none() {
            owned["apiVersion"] = json!("v1");
        }
        if typed.kind.is_none() {
            owned["kind"] = json!("Config");
        }
        &owned
    } else {
        config
    };
    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        // Race-safe: another process may create it first.
        match std::fs::create_dir_all(parent) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    // Only tighten a directory we may have just
                    // created empty; create_dir_all on an existing
                    // dir is Ok too, so check emptiness first.
                    let empty = std::fs::read_dir(parent)
                        .map(|mut entries| entries.next().is_none())
                        .unwrap_or(false);
                    if empty {
                        let _ = std::fs::set_permissions(
                            parent,
                            std::fs::Permissions::from_mode(0o700),
                        );
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    // Serialize first so a failure never leaves a credential
    // temp file behind; clean the temp up on any later failure.
    let text = crate::yaml::to_string(config)?;
    // Unpredictable suffix: a guessable temp name lets a local
    // attacker pre-plant it (create_new then fails the save).
    let tmp = format!(
        "{path}.tmp-{}-{}",
        std::process::id(),
        crate::fsutil::random_suffix()
    );
    let write_tmp = || -> Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(())
    };
    if let Err(e) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    if let Err(e) = std::fs::rename(&tmp, &target) {
        // Symlinked kubeconfig on another filesystem: rename
        // gives EXDEV; copy through instead (#121).
        let cross_device = e.raw_os_error() == Some(18);
        if cross_device {
            let result = (|| -> Result<()> {
                use std::io::Write;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).truncate(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(&target)?;
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
                Ok(())
            })();
            let _ = std::fs::remove_file(&tmp);
            return result;
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Previous context/namespace, stored next to the first kubeconfig
/// (kubectx uses ~/.kube/kubectx the same way).
pub(crate) fn previous_file(opts: &GlobalOpts, kind: &str) -> String {
    let first = crate::util::kubeconfig_paths(opts.kubeconfig.as_deref())
        .into_iter()
        .next()
        .unwrap_or_default();
    let dir = std::path::Path::new(&first)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    if dir.is_empty() {
        // Kubeconfig in the cwd: previous file lives there too,
        // not at the filesystem root.
        format!(".kube-oxide-previous-{kind}")
    } else {
        format!("{dir}/.kube-oxide-previous-{kind}")
    }
}

pub(crate) fn read_previous(opts: &GlobalOpts, kind: &str) -> Option<String> {
    crate::fsutil::read_text_capped(std::path::Path::new(&previous_file(opts, kind)), 64 * 1024)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn write_previous(opts: &GlobalOpts, kind: &str, value: &str) {
    // Atomic + symlink-safe: this file sits next to the kubeconfig.
    let _ = crate::fsutil::atomic_write_private(
        std::path::Path::new(&previous_file(opts, kind)),
        value.as_bytes(),
    );
}

/// All contexts across KUBECONFIG files (first file wins on duplicates),
/// plus the effective current-context.
pub(crate) fn merged_contexts(opts: &GlobalOpts) -> Result<(Vec<Value>, Option<String>)> {
    let mut contexts: Vec<Value> = Vec::new();
    let mut current: Option<String> = None;
    for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
        if opts.kubeconfig.is_some() && !std::path::Path::new(&path).exists() {
            bail!("error: stat {path}: no such file or directory");
        }
        let config = load_kubeconfig(&path)?;
        if current.is_none() {
            current = crate::types::Kubeconfig::parse(&config)
                .current_context
                .filter(|s| !s.is_empty());
        }
        if let Some(entries) = config["contexts"].as_array() {
            for entry in entries {
                let name = config_entry_name(entry);
                if !contexts.iter().any(|c| config_entry_name(c) == name) {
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
        assert!(!crate::util::kubeconfig_paths(o.kubeconfig.as_deref()).is_empty());
        let o = GlobalOpts {
            kubeconfig: Some("/tmp/a:/tmp/b".into()),
            ..Default::default()
        };
        assert_eq!(
            crate::util::kubeconfig_paths(o.kubeconfig.as_deref()),
            ["/tmp/a", "/tmp/b"]
        );
    }

    #[test]
    fn load_kubeconfig_rejects_oversized() {
        let dir = crate::fsutil::private_temp_dir("kube-oxide-config-test").unwrap();
        let path = dir.path().join("config");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(16 * 1024 * 1024 + 1).unwrap();
        drop(file);
        assert!(load_kubeconfig(path.to_str().unwrap()).is_err());
        // Missing file is still an empty config, not an error.
        assert_eq!(
            load_kubeconfig(dir.path().join("absent").to_str().unwrap()).unwrap(),
            json!({})
        );
    }

    #[test]
    fn previous_file_relative_kubeconfig() {
        let o = GlobalOpts {
            kubeconfig: Some("config".into()),
            ..Default::default()
        };
        assert_eq!(previous_file(&o, "context"), ".kube-oxide-previous-context");
        let o = GlobalOpts {
            kubeconfig: Some("/home/u/.kube/config".into()),
            ..Default::default()
        };
        assert_eq!(
            previous_file(&o, "context"),
            "/home/u/.kube/.kube-oxide-previous-context"
        );
    }

    #[tokio::test]
    async fn config_validation_and_multifile_current_context() {
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-config-test-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first");
        let second = dir.join("second");
        std::fs::write(
            &first,
            "apiVersion: v1\nkind: Config\ncurrent-context: alpha\ncontexts:\n- name: alpha\n  context: {cluster: c1, user: u1}\n",
        )
        .unwrap();
        std::fs::write(
            &second,
            "apiVersion: v1\nkind: Config\ncontexts:\n- name: beta\n  context: {cluster: c2, user: u2}\n",
        )
        .unwrap();
        let kubeconfig = format!("{}:{}", first.display(), second.display());
        let run = |args: &[&str]| {
            let opts = parse_args_for(
                "config",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap();
            let mut opts = opts;
            opts.kubeconfig = Some(kubeconfig.clone());
            async move { cmd_config(&opts).await }
        };
        // Bogus names error instead of silently "succeeding".
        assert!(run(&["use-context", "nope"]).await.is_err());
        assert!(run(&["delete-context", "nope"]).await.is_err());
        assert!(run(&["rename-context", "alpha", "beta"]).await.is_err());
        assert!(run(&["rename-context", "nope", "gamma"]).await.is_err());
        assert!(run(&["unset", "contexts.nope"]).await.is_err());
        assert!(run(&["unset", "bogus"]).await.is_err());
        // Missing cluster name is a parse-time usage error now.
        assert!(
            parse_args_for(
                "config",
                &["set-cluster".into(), "--server".into(), "https://x".into()]
            )
            .is_err()
        );
        assert!(run(&["get-contexts", "nope"]).await.is_err());
        // beta lives in the second file; the switch must land in
        // the first file or first-file-wins merging shadows it.
        run(&["use-context", "beta"]).await.unwrap();
        let first_cfg = load_kubeconfig(first.to_str().unwrap()).unwrap();
        assert_eq!(first_cfg["current-context"], "beta");
        // Rename the current context (entry in second file):
        // first file's current-context follows.
        run(&["rename-context", "beta", "gamma"]).await.unwrap();
        let first_cfg = load_kubeconfig(first.to_str().unwrap()).unwrap();
        assert_eq!(first_cfg["current-context"], "gamma");
        let second_cfg = load_kubeconfig(second.to_str().unwrap()).unwrap();
        assert!(config_entry_exists(&second_cfg, "contexts", "gamma"));
        // Unset an entry defined in the second file.
        run(&["unset", "contexts.gamma"]).await.unwrap();
        let second_cfg = load_kubeconfig(second.to_str().unwrap()).unwrap();
        assert!(!config_entry_exists(&second_cfg, "contexts", "gamma"));
        // set-cluster --insecure-skip-tls-verify=false clears true.
        run(&[
            "set-cluster",
            "c1",
            "--server",
            "https://x",
            "--insecure-skip-tls-verify=true",
        ])
        .await
        .unwrap();
        run(&["set-cluster", "c1", "--insecure-skip-tls-verify=false"])
            .await
            .unwrap();
        let first_cfg = load_kubeconfig(first.to_str().unwrap()).unwrap();
        assert_eq!(
            first_cfg.pointer("/clusters/0/cluster/insecure-skip-tls-verify"),
            Some(&json!(false))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn explicit_missing_kubeconfig_errors_except_set_commands() {
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-config-missing-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("does-not-exist");
        let run = |args: &[&str], kubeconfig: &std::path::Path| {
            let mut opts = parse_args_for(
                "config",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap();
            opts.kubeconfig = Some(kubeconfig.to_string_lossy().to_string());
            async move { cmd_config(&opts).await }
        };
        for args in [
            &["view"][..],
            &["current-context"][..],
            &["get-contexts"][..],
            &["use-context", "prod"][..],
            &["delete-context", "prod"][..],
            &["rename-context", "a", "b"][..],
            &["unset", "current-context"][..],
        ] {
            let err = run(args, &missing).await.unwrap_err().to_string();
            assert!(err.contains("no such file"), "{args:?}: {err}");
        }
        // set-cluster creates the file; then view works.
        run(
            &["set-cluster", "c1", "--server", "https://example.com:6443"],
            &missing,
        )
        .await
        .unwrap();
        assert!(missing.exists());
        run(&["view"], &missing).await.unwrap();
        run(&["get-contexts"], &missing).await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn config_unset_property_set_and_delete_cluster_user() {
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-config-test2-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(
            &file,
            "apiVersion: v1\nkind: Config\ncurrent-context: alpha\n\
             contexts:\n- name: alpha\n  context: {cluster: c1, user: u1, namespace: prod}\n\
             clusters:\n- name: c1\n  cluster: {server: https://x}\n\
             users:\n- name: u1\n  user: {token: abc}\n",
        )
        .unwrap();
        let kubeconfig = file.to_string_lossy().to_string();
        let run = |args: &[&str]| {
            let mut opts = parse_args_for(
                "config",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap();
            opts.kubeconfig = Some(kubeconfig.clone());
            async move { cmd_config(&opts).await }
        };
        // 3-segment unset removes only the property (#122).
        run(&["unset", "contexts.alpha.namespace"]).await.unwrap();
        let cfg = load_kubeconfig(&kubeconfig).unwrap();
        assert!(config_entry_exists(&cfg, "contexts", "alpha"));
        assert_eq!(cfg.pointer("/contexts/0/context/namespace"), None);
        // config set writes it back.
        run(&["set", "contexts.alpha.namespace", "staging"])
            .await
            .unwrap();
        let cfg = load_kubeconfig(&kubeconfig).unwrap();
        assert_eq!(
            cfg.pointer("/contexts/0/context/namespace"),
            Some(&json!("staging"))
        );
        // config set creates a missing entry like upstream (#132).
        run(&["set", "clusters.newcluster.server", "https://10.0.0.1:6443"])
            .await
            .unwrap();
        let cfg = load_kubeconfig(&kubeconfig).unwrap();
        assert!(config_entry_exists(&cfg, "clusters", "newcluster"));
        assert_eq!(
            cfg.pointer("/clusters/1/cluster/server"),
            Some(&json!("https://10.0.0.1:6443"))
        );
        run(&["get-clusters"]).await.unwrap();
        run(&["get-users"]).await.unwrap();
        run(&["delete-cluster", "c1"]).await.unwrap();
        run(&["delete-user", "u1"]).await.unwrap();
        let cfg = load_kubeconfig(&kubeconfig).unwrap();
        assert!(!config_entry_exists(&cfg, "clusters", "c1"));
        assert!(!config_entry_exists(&cfg, "users", "u1"));
        assert!(run(&["delete-cluster", "c1"]).await.is_err());
        // Completion: powershell accepted, commands current.
        assert!(KUBECTL_COMMANDS.contains(&"helm"));
        assert!(KUBECTL_COMMANDS.contains(&"validate"));
        // `alpha` is a prefix for events/debug, not a command
        // of its own; it must not appear in completion (#122).
        assert!(!KUBECTL_COMMANDS.contains(&"alpha"));
        let opts = GlobalOpts {
            rest: vec!["powershell".into()],
            ..Default::default()
        };
        cmd_completion(&opts).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
