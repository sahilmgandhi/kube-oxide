use super::*;

pub(crate) async fn krew_cmd_index(
    _opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
) -> Result<()> {
    let action = args.first().cloned().unwrap_or_default();
    if let Some(r) = krew_index_a(args, root, &action).await {
        return r;
    }
    if let Some(r) = krew_index_b(args, root, &action).await {
        return r;
    }
    if let Some(r) = krew_index_c(args, root, &action).await {
        return r;
    }
    unreachable!("krew_index dispatch")
}

async fn krew_index_a(
    _args: &[String],
    root: &std::path::Path,
    action: &str,
) -> Option<Result<()>> {
    if !matches!(action, "list") {
        return None;
    }
    let result: Result<()> = async {
        match action {
            "list" => {
                let mut rows = Vec::new();
                if let Ok(entries) = std::fs::read_dir(root.join("index")) {
                    let mut names: Vec<String> = entries
                        .flatten()
                        .filter(|e| e.path().is_dir())
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .collect();
                    names.sort();
                    for name in names {
                        let url = read_text_capped_local(
                            &root.join("index").join(&name).join(".git/config"),
                            1024 * 1024,
                        )
                        .and_then(|config| {
                            config
                                .lines()
                                .find(|l| l.trim_start().starts_with("url ="))
                                .map(|l| {
                                    let url =
                                        l.split_once('=').map(|(_, v)| v).unwrap_or("").trim();
                                    // Never print credentials embedded
                                    // in the clone URL; a local path /
                                    // scp-like git remote is not a URL
                                    // and prints as-is, not `<url>` (#98).
                                    if url.contains("://") {
                                        crate::util::strip_url_userinfo(url)
                                    } else if url.contains("::")
                                        || url.chars().any(|c| c.is_control())
                                    {
                                        "<url>".to_string()
                                    } else {
                                        crate::ui::clean_text(url)
                                    }
                                })
                        })
                        .unwrap_or_default();
                        rows.push(vec![name, url]);
                    }
                }
                print_table(&["INDEX".into(), "URL".into()], &rows, false);
                Ok(())
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn krew_index_b(args: &[String], root: &std::path::Path, action: &str) -> Option<Result<()>> {
    if !matches!(action, "add") {
        return None;
    }
    let result: Result<()> = async {
        match action {
            "add" => {
                let name = args.get(1).cloned().unwrap_or_default();
                let url = args.get(2).cloned().unwrap_or_default();
                let local = std::path::Path::new(&url).exists();
                if !valid_name(&name) || name == "default" || !valid_index_url(&url, local) {
                    bail!("error: usage: krew index add <name> <https-url|local-path>");
                }
                let dir = root.join("index").join(&name);
                if dir.exists() {
                    bail!("error: index {name} already exists");
                }
                std::fs::create_dir_all(root.join("index"))?;
                let dir_arg = dir.to_string_lossy().to_string();
                // `dir` did not exist above, so anything there after
                // a failed/aborted clone is a partial checkout we
                // created: remove it rather than leaving a bloated
                // or half-trusted index behind.
                let cloned = run_git(
                    &[
                        "clone",
                        "--depth",
                        "1",
                        "--no-recurse-submodules",
                        // No template hooks/config in the new repo.
                        "--template=",
                        "--",
                        &url,
                        &dir_arg,
                    ],
                    &dir,
                )
                .await;
                match cloned {
                    Ok(status) if status.success() => {}
                    Ok(_) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        bail!("error: cloning index {name} failed");
                    }
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(e);
                    }
                }
                println!("Added index {name}.");
                Ok(())
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn krew_index_c(args: &[String], root: &std::path::Path, action: &str) -> Option<Result<()>> {
    if !matches!(action, "remove") {
        return None;
    }
    let result: Result<()> = async {
        match action {
        "remove" => {
            let name = args.get(1).cloned().unwrap_or_default();
            if !valid_name(&name) || name == "default" {
                bail!("error: cannot remove index {name}");
            }
            let dir = root.join("index").join(&name);
            if !dir.exists() {
                bail!("error: index {name} not found");
            }
            // Refuse to orphan plugins installed from this index.
            for plugin in krew_installed(root) {
                let source =
                    krew_receipt(root, &plugin).and_then(|r| r.source_index().map(str::to_string));
                if source.as_deref() == Some(name.as_str()) {
                    bail!(
                        "error: cannot remove index {name}: plugin \"{plugin}\" is installed from it"
                    );
                }
            }
            std::fs::remove_dir_all(&dir)?;
            println!("Removed index {name}.");
            Ok(())
        }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn krew_cmd_update(
    _opts: &GlobalOpts,
    _args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    std::fs::create_dir_all(root.join("index"))?;
    if index_dir.join(".git").exists() {
        let dir_arg = index_dir.to_string_lossy().to_string();
        let status = run_git(
            &[
                "-C",
                &dir_arg,
                "pull",
                "--ff-only",
                "--no-recurse-submodules",
            ],
            index_dir,
        )
        .await?;
        if !status.success() {
            bail!("error: updating krew index failed");
        }
    } else {
        let dir_arg = index_dir.to_string_lossy().to_string();
        let existed_before = index_dir.exists();
        let cloned = run_git(
            &[
                "clone",
                "--depth",
                "1",
                "--no-recurse-submodules",
                "--template=",
                "--",
                "https://github.com/kubernetes-sigs/krew-index.git",
                &dir_arg,
            ],
            index_dir,
        )
        .await;
        match cloned {
            Ok(status) if status.success() => {}
            Ok(_) => {
                if !existed_before {
                    let _ = std::fs::remove_dir_all(index_dir);
                }
                bail!("error: cloning krew index failed");
            }
            Err(e) => {
                if !existed_before {
                    let _ = std::fs::remove_dir_all(index_dir);
                }
                return Err(e);
            }
        }
    }
    // also pull custom indexes
    if let Ok(entries) = std::fs::read_dir(root.join("index")) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() && dir != index_dir && dir.join(".git").exists() {
                let dir_arg = dir.to_string_lossy().to_string();
                let _ = run_git(
                    &[
                        "-C",
                        &dir_arg,
                        "pull",
                        "--ff-only",
                        "--no-recurse-submodules",
                    ],
                    &dir,
                )
                .await;
            }
        }
    }
    println!("Updated the local copy of plugin index.");
    Ok(())
}

pub(crate) async fn krew_cmd_search(
    _opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
) -> Result<()> {
    let keyword = args
        .first()
        .cloned()
        .unwrap_or_default()
        .to_lowercase()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let plugins = krew_all_plugins(root);
    let installed = krew_installed(root);
    let mut rows = Vec::new();
    for (name, manifest) in plugins {
        // Match name, shortDescription, and description (#125).
        let matches = keyword.is_empty()
            || name.to_lowercase().contains(&keyword)
            || manifest
                .spec
                .short_description
                .as_deref()
                .is_some_and(|d| d.to_lowercase().contains(&keyword))
            || manifest
                .spec
                .description
                .as_deref()
                .is_some_and(|d| d.to_lowercase().contains(&keyword));
        if !matches {
            continue;
        }
        rows.push(vec![
            name.clone(),
            manifest.spec.short_description.clone().unwrap_or_default(),
            if installed.contains(&name) {
                "yes".into()
            } else {
                "no".into()
            },
        ]);
    }
    print_table(
        &["NAME".into(), "DESCRIPTION".into(), "INSTALLED".into()],
        &rows,
        false,
    );
    Ok(())
}

pub(crate) async fn krew_cmd_info(
    _opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
) -> Result<()> {
    let raw = args.first().cloned().unwrap_or_default();
    let (index_name, name) = match raw.split_once('/') {
        Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
        None => (None, raw),
    };
    let Some(manifest) = krew_plugin_in_index(root, index_name.as_deref(), &name) else {
        bail!("error: plugin \"{name}\" does not exist in the plugin index");
    };
    // Index-controlled text: strip terminal escapes.
    println!("NAME: {}", crate::ui::clean_text(&name));
    println!("VERSION: {}", crate::ui::clean_text(manifest.version()));
    println!(
        "HOMEPAGE: {}",
        crate::ui::clean_text(manifest.spec.homepage.as_deref().unwrap_or(""))
    );
    println!("DESCRIPTION:");
    println!(
        "{}",
        crate::ui::clean_lines(
            manifest
                .spec
                .description
                .as_deref()
                .unwrap_or_else(|| manifest.spec.short_description.as_deref().unwrap_or(""))
        )
    );
    print_krew_caveats(&manifest);
    Ok(())
}
