use super::*;

pub(crate) async fn helm_cmd_plugin(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    let action = args.first().map(|s| s.as_str()).unwrap_or("list");
    let plugins_dir = helm_plugins_dir();
    if let Some(r) = helm_plugin_a(opts, action, args, &plugins_dir).await {
        return r;
    }
    if let Some(r) = helm_plugin_b(opts, action, args, &plugins_dir).await {
        return r;
    }
    if let Some(r) = helm_plugin_c(opts, action, args, &plugins_dir).await {
        return r;
    }
    if let Some(r) = helm_plugin_d(opts, action, args, &plugins_dir).await {
        return r;
    }
    unreachable!("helm_plugin dispatch")
}

pub(crate) async fn helm_plugin_a(
    opts: &GlobalOpts,
    action: &str,
    _args: &[String],
    plugins_dir: &std::path::Path,
) -> Option<Result<()>> {
    if !matches!(action, "list") {
        return None;
    }
    let result: Result<()> = async {
        match action {
            "list" => {
                let plugins = list_plugins(plugins_dir);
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
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn helm_plugin_b(
    opts: &GlobalOpts,
    action: &str,
    args: &[String],
    plugins_dir: &std::path::Path,
) -> Option<Result<()>> {
    if !matches!(action, "install") {
        return None;
    }
    let result: Result<()> = async {
        match action {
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
                install_plugin_from_dir(&clone_dir, plugins_dir, true, true)?
            } else if source.starts_with("https://") || helm_http_url_allowed(&source) {
                let response = crate::http_client::get_follow(
                    &source,
                    &[],
                    &crate::http_client::Options {
                        max_bytes: 100 * 1024 * 1024,
                        timeout: std::time::Duration::from_secs(120),
                        allow_http: helm_http_url_allowed(&source),
                        block_private_dns: helm_block_private_dns_for(&source),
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
                install_plugin_from_archive(&response.body, plugins_dir, true)?
            } else if source.starts_with("http://") {
                bail!(
                    "Error: plugin URL must be https (plain http is allowed only for loopback, or set {}=1 for a private http source)",
                    HELM_ALLOW_PRIVATE_REPOS_ENV
                );
            } else {
                let path = PathBuf::from(&source);
                if path.is_dir() {
                    install_plugin_from_dir(&path, plugins_dir, false, true)?
                } else if path.is_file() {
                    // Cap before allocating, not after.
                    let bytes = crate::fsutil::read_bytes_capped(&path, 100 * 1024 * 1024)
                        .ok_or_else(|| {
                            anyhow::anyhow!("Error: plugin archive too large or unreadable")
                        })?;
                    install_plugin_from_archive(&bytes, plugins_dir, true)?
                } else {
                    bail!("Error: plugin source not found: {source}");
                }
            };
            println!("Installed plugin: {}", meta.name);
            Ok(())
        }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn helm_plugin_c(
    _opts: &GlobalOpts,
    action: &str,
    args: &[String],
    plugins_dir: &std::path::Path,
) -> Option<Result<()>> {
    if !matches!(action, "uninstall") {
        return None;
    }
    let result: Result<()> = async {
        match action {
            "uninstall" => {
                for name in &args[1..] {
                    if !valid_name(name) {
                        bail!("Error: invalid plugin name: {name}");
                    }
                    // Match plugin.yaml `name:`, not the directory
                    // name: a renamed plugin dir still uninstalls
                    // by its declared name (#97).
                    let dest = match find_plugin(plugins_dir, name) {
                        Some((_, dir)) => dir,
                        None => crate::fsutil::join_contained(plugins_dir, name)?,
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
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn helm_plugin_d(
    _opts: &GlobalOpts,
    action: &str,
    args: &[String],
    plugins_dir: &std::path::Path,
) -> Option<Result<()>> {
    let result: Result<()> = async {
        match action {
        "update" => {
            let names: Vec<String> = if args.len() > 1 {
                args[1..].to_vec()
            } else {
                list_plugins(plugins_dir)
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
                let dest = match find_plugin(plugins_dir, name) {
                    Some((_, dir)) => dir,
                    None => crate::fsutil::join_contained(plugins_dir, name)?,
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
    .await;
    Some(result)
}

// ---- helm verify ----
