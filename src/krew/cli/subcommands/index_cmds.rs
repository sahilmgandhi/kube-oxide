use super::*;

pub(crate) async fn krew_cmd_index(
    _opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
) -> Result<()> {
    let action = args.first().cloned().unwrap_or_default();
    // normalize aliases
    let action = match action.as_str() {
        "rm" => "remove".to_string(),
        "ls" => "list".to_string(),
        _ => action.clone(),
    };
    let args: Vec<String> = args.to_vec();
    if let Some(r) = krew_index_a(&args, root, &action).await {
        return r;
    }
    if let Some(r) = krew_index_b(&args, root, &action).await {
        return r;
    }
    if let Some(r) = krew_index_c(&args, root, &action).await {
        return r;
    }
    anyhow::bail!("error: unknown index command \"{action}\"")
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
                            // Read [remote "origin"] url entry only (#159).
                            let mut in_origin = false;
                            config
                                .lines()
                                .find(|l| {
                                    let t = l.trim();
                                    if t.starts_with("[remote") {
                                        in_origin = t.contains("\"origin\"");
                                        false
                                    } else {
                                        in_origin
                                            && t.trim_start()
                                                .strip_prefix("url")
                                                .map(|rest| {
                                                    rest.is_empty() || rest.starts_with('=')
                                                })
                                                .unwrap_or(false)
                                    }
                                })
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
                eprintln!("Added index {name}.");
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
            eprintln!("Removed index {name}.");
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
    eprintln!("Updated the local copy of plugin index.");
    Ok(())
}

pub(crate) async fn krew_cmd_search(
    _opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
) -> Result<()> {
    // Upstream joins all search args with a space (#159).
    let keyword = args.join(" ").to_lowercase();
    let plugins = krew_all_plugins(root);
    let installed = krew_installed(root);
    let installed_canonical: std::collections::BTreeSet<String> = installed
        .iter()
        .filter_map(|name| {
            krew_receipt(root, name)
                .and_then(|r| r.source_index().map(|idx| format!("{idx}/{name}")))
        })
        .collect();
    let installed_default: std::collections::BTreeSet<String> = installed
        .iter()
        .filter(|name| {
            krew_receipt(root, name)
                .map(|r| matches!(r.source_index(), None | Some("default")))
                .unwrap_or(true)
        })
        .cloned()
        .collect();
    let (os, arch) = krew_os_arch();
    let mut rows = Vec::new();
    for ((index_name, name), manifest) in &plugins {
        // Match name, shortDescription, and description (#125).
        let display = if index_name == "default" {
            name.clone()
        } else {
            format!("{index_name}/{name}")
        };
        let matches = keyword.is_empty()
            || display.to_lowercase().contains(&keyword)
            || name.to_lowercase().contains(&keyword)
            || index_name.to_lowercase().contains(&keyword)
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
        let platform_ok = manifest
            .spec
            .platforms
            .iter()
            .any(|p| krew_platform_matches(p, &os, &arch));
        let installed_col = if installed_canonical.contains(&display)
            || (index_name == "default" && installed_default.contains(name))
        {
            "yes".into()
        } else if !platform_ok {
            format!("unavailable on {os}/{arch}")
        } else {
            "no".into()
        };
        rows.push(vec![
            display,
            manifest.spec.short_description.clone().unwrap_or_default(),
            installed_col,
        ]);
    }
    if rows.is_empty() {
        return Ok(());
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
    // Bare names resolve against `default` only (#159).
    let index_lookup = index_name.clone().unwrap_or_else(|| "default".to_string());
    let Some(manifest) = krew_plugin_in_index(root, Some(&index_lookup), &name) else {
        bail!("error: plugin \"{name}\" does not exist in the plugin index");
    };
    // Index-controlled text: strip terminal escapes.
    println!("NAME: {}", crate::ui::clean_text(&name));
    if !manifest.version().is_empty() {
        println!("VERSION: {}", crate::ui::clean_text(manifest.version()));
    }
    println!("INDEX: {}", crate::ui::clean_text(&index_lookup));
    let (os, arch) = krew_os_arch();
    if let Some(platform) = manifest
        .spec
        .platforms
        .iter()
        .find(|p| krew_platform_matches(p, &os, &arch))
    {
        if let Some(uri) = &platform.uri {
            println!("URI: {}", crate::ui::clean_text(uri));
        }
        if let Some(sha) = &platform.sha256 {
            println!("SHA256: {}", crate::ui::clean_text(sha));
        }
    }
    if let Some(homepage) = manifest.spec.homepage.as_deref().filter(|h| !h.is_empty()) {
        println!("HOMEPAGE: {}", crate::ui::clean_text(homepage));
    }
    let description = manifest
        .spec
        .description
        .as_deref()
        .unwrap_or_else(|| manifest.spec.short_description.as_deref().unwrap_or(""));
    if !description.is_empty() {
        println!("DESCRIPTION:");
        println!("{}", crate::ui::clean_lines(description));
    }
    print_krew_caveats(&manifest);
    Ok(())
}
