// SPDX-License-Identifier: Apache-2.0
//! krew index/update/search/info/install/upgrade (split from krew_cmd.rs, #87).

use super::*;

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_index(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    let action = args.first().cloned().unwrap_or_default();
    match action.as_str() {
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
                    let url =
                        std::fs::read_to_string(root.join("index").join(&name).join(".git/config"))
                            .ok()
                            .and_then(|config| {
                                config
                                    .lines()
                                    .find(|l| l.trim_start().starts_with("url ="))
                                    .map(|l| l.split('=').nth(1).unwrap_or("").trim().to_string())
                            })
                            .unwrap_or_default();
                    rows.push(vec![name, url]);
                }
            }
            print_table(&["INDEX".into(), "URL".into()], &rows, false);
            Ok(())
        }
        "add" => {
            let name = args.get(1).cloned().unwrap_or_default();
            let url = args.get(2).cloned().unwrap_or_default();
            let local = std::path::Path::new(&url).exists();
            if !valid_name(&name)
                || name == "default"
                || !(url.starts_with("https://")
                    || url.starts_with("file://")
                    || url.starts_with("git@")
                    || url.starts_with("ssh://")
                    || local)
            {
                bail!("error: usage: krew index add <name> <https-url|local-path>");
            }
            let dir = root.join("index").join(&name);
            if dir.exists() {
                bail!("error: index {name} already exists");
            }
            std::fs::create_dir_all(root.join("index"))?;
            let status = tokio::process::Command::new("git")
                .args(["clone", "--depth", "1", "--", &url, &dir.to_string_lossy()])
                .env_remove("KUBE_OXIDE_TOKEN")
                .status()
                .await?;
            if !status.success() {
                bail!("error: cloning index {name} failed");
            }
            println!("Added index {name}.");
            Ok(())
        }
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
        _ => bail!("error: usage: krew index add|list|remove"),
    }
}

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_update(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    std::fs::create_dir_all(root.join("index"))?;
    if index_dir.join(".git").exists() {
        let status = tokio::process::Command::new("git")
            .args(["-C", &index_dir.to_string_lossy(), "pull", "--ff-only"])
            .env_remove("KUBE_OXIDE_TOKEN")
            .status()
            .await?;
        if !status.success() {
            bail!("error: updating krew index failed");
        }
    } else {
        let status = tokio::process::Command::new("git")
            .args([
                "clone",
                "--depth",
                "1",
                "https://github.com/kubernetes-sigs/krew-index.git",
                &index_dir.to_string_lossy(),
            ])
            .env_remove("KUBE_OXIDE_TOKEN")
            .status()
            .await?;
        if !status.success() {
            bail!("error: cloning krew index failed");
        }
    }
    // also pull custom indexes
    if let Ok(entries) = std::fs::read_dir(root.join("index")) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() && dir != index_dir && dir.join(".git").exists() {
                let _ = tokio::process::Command::new("git")
                    .args(["-C", &dir.to_string_lossy(), "pull", "--ff-only"])
                    .env_remove("KUBE_OXIDE_TOKEN")
                    .status()
                    .await;
            }
        }
    }
    println!("Updated the local copy of plugin index.");
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_search(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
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
        if !keyword.is_empty() && !name.to_lowercase().contains(&keyword) {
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

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_info(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    let raw = args.first().cloned().unwrap_or_default();
    let (index_name, name) = match raw.split_once('/') {
        Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
        None => (None, raw),
    };
    let Some(manifest) = krew_plugin_in_index(root, index_name.as_deref(), &name) else {
        bail!("error: plugin \"{name}\" does not exist in the plugin index");
    };
    println!("NAME: {name}");
    println!("VERSION: {}", manifest.version());
    println!(
        "HOMEPAGE: {}",
        manifest.spec.homepage.as_deref().unwrap_or("")
    );
    println!("DESCRIPTION:");
    println!(
        "{}",
        manifest
            .spec
            .description
            .as_deref()
            .unwrap_or_else(|| manifest.spec.short_description.as_deref().unwrap_or(""))
    );
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_install(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    let raw = args.first().cloned().unwrap_or_default();
    let (index_name, name) = match raw.split_once('/') {
        Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
        None => (None, raw),
    };
    if !valid_name(&name)
        || index_name
            .as_deref()
            .map(|i| !valid_name(i))
            .unwrap_or(false)
    {
        bail!("error: invalid plugin name");
    }
    let Some(manifest_owned) = krew_plugin_in_index(root, index_name.as_deref(), &name) else {
        bail!("error: plugin \"{name}\" does not exist in the plugin index");
    };
    let manifest = &manifest_owned;
    let platforms = &manifest.spec.platforms;
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let platform = platforms
        .iter()
        .find(|p| krew_platform_matches(p, os, arch));
    let Some(platform) = platform else {
        bail!("error: plugin \"{name}\" does not offer installation for {os}/{arch}");
    };
    let uri = platform.uri.as_deref().unwrap_or("");
    let sha = platform.sha256.as_deref().unwrap_or("");
    let bin = platform.bin.as_deref().unwrap_or(&name).to_string();
    if !uri.starts_with("https://") {
        bail!("error: plugin URI must be https");
    }
    println!("Installing plugin: {name}");
    // In-process download (#83); checksum verified
    // below before extracting from the buffer.
    let response = crate::http_client::get_follow(
        uri,
        &[],
        &crate::http_client::Options {
            max_bytes: 512 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(120),
            allow_http: false,
            block_private_dns: false,
        },
    )
    .await
    .map_err(|e| anyhow::anyhow!("error: downloading plugin failed: {e}"))?;
    if response.status != 200 {
        bail!(
            "error: downloading plugin failed (HTTP {})",
            response.status
        );
    }
    let archive_bytes = response.body;
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("error: plugin \"{name}\" has no valid sha256 checksum");
    }
    let actual = sha256_hex(&archive_bytes);
    if actual != sha.to_lowercase() {
        bail!("error: checksum verification failed for plugin \"{name}\"");
    }
    let store = root.join(format!("store/{name}"));
    std::fs::create_dir_all(&store)?;
    if uri.ends_with(".zip") {
        // Unpack from the verified buffer (#76).
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&archive_bytes))
            .map_err(|e| anyhow::anyhow!("error: reading plugin zip: {e}"))?;
        let mut extracted: u64 = 0;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let Some(path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                bail!("error: unsafe path in plugin archive");
            };
            if entry.is_symlink() {
                bail!("error: links not allowed in plugin archive");
            }
            let dest = store.join(&path);
            if entry.is_dir() {
                std::fs::create_dir_all(&dest)?;
            } else {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut out = std::fs::File::create(&dest)?;
                // Track actual bytes copied; entry.size() is
                // untrusted and may under/overstate.
                let remaining = 512 * 1024 * 1024 - extracted;
                let mut limited = std::io::Read::take(&mut entry, remaining + 1);
                let copied = std::io::copy(&mut limited, &mut out)?;
                if copied > remaining {
                    bail!("error: plugin archive too large");
                }
                extracted += copied;
            }
        }
    } else {
        let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(&archive_bytes));
        let mut tar = tar::Archive::new(gz);
        let mut extracted: u64 = 0;
        for entry in tar.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.to_path_buf();
            if path.is_absolute() || path.components().any(|c| c.as_os_str() == "..") {
                bail!("error: unsafe path in plugin archive");
            }
            let kind = entry.header().entry_type();
            if kind.is_symlink() || kind.is_hard_link() {
                bail!("error: links not allowed in plugin archive");
            }
            extracted = extracted.saturating_add(entry.header().size().unwrap_or(0));
            if extracted > 512 * 1024 * 1024 {
                bail!("error: plugin archive too large");
            }
            entry.unpack_in(&store)?;
        }
    }
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let link = bin_dir.join(format!("kubectl-{}", name.replace('-', "_")));
    let _ = std::fs::remove_file(&link);
    // Honor files: from/to mappings (glob * in from).
    {
        for mapping in &platform.files {
            let from = mapping.from.as_deref().unwrap_or("");
            let to = mapping.to.as_deref().unwrap_or(".");
            if from.contains("..") || to.contains("..") || to.starts_with('/') {
                continue;
            }
            let mut matches = Vec::new();
            collect_glob(&store, from, &mut matches);
            for matched in matches {
                let dest_dir = store.join(to);
                let _ = std::fs::create_dir_all(&dest_dir);
                if let Some(file_name) = matched.file_name() {
                    let dest = dest_dir.join(file_name);
                    if matched != dest {
                        let _ = std::fs::rename(&matched, &dest)
                            .or_else(|_| std::fs::copy(&matched, &dest).map(|_| ()));
                    }
                }
            }
        }
    }
    if bin.starts_with('/') || bin.split('/').any(|c| c == "..") {
        bail!("error: invalid plugin bin path");
    }
    let target = store.join(&bin);
    let canonical_store = store.canonicalize().unwrap_or_else(|_| store.clone());
    let canonical_target = target
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("error: plugin bin \"{bin}\" not found in archive"))?;
    if !canonical_target.starts_with(&canonical_store) {
        bail!("error: plugin bin escapes plugin store");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }
    let receipts = root.join("receipts");
    std::fs::create_dir_all(&receipts)?;
    let mut receipt: crate::types::KrewReceipt = manifest.clone();
    receipt.set_source_index(index_name.as_deref().unwrap_or("default"));
    std::fs::write(
        receipts.join(format!("{name}.yaml")),
        crate::yaml::to_string(&receipt)?,
    )?;
    println!("Installed plugin: {name}");
    println!("WARNING: You installed plugin \"{name}\" from the krew-index plugin repository.");
    println!("These plugins are not audited for security by the Krew maintainers.");
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_upgrade(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    let names = if args.is_empty() {
        krew_installed(root)
    } else {
        args.to_vec()
    };
    for raw in names {
        let (index_name, name) = match raw.split_once('/') {
            Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
            None => (None, raw.clone()),
        };
        if !root.join(format!("receipts/{name}.yaml")).exists() {
            bail!("error: plugin \"{name}\" is not installed");
        }
        let receipt = krew_receipt(root, &name);
        let installed_version = receipt.as_ref().and_then(|r| r.spec.version.clone());
        // #74: no explicit index -> use receipt source index
        let index_name = index_name.or_else(|| {
            receipt
                .as_ref()
                .and_then(|r| r.source_index().map(str::to_string))
        });
        let raw = match &index_name {
            Some(idx) => format!("{idx}/{name}"),
            None => raw,
        };
        let latest_version =
            krew_plugin_in_index(root, index_name.as_deref(), &name).and_then(|m| m.spec.version);
        if let (Some(installed), Some(latest)) = (&installed_version, &latest_version)
            && installed == latest
        {
            println!("Skipping plugin {name}, it is already at the latest version ({latest}).");
            continue;
        }
        let mut upgrade_opts = opts.clone();
        upgrade_opts.rest = vec!["install".into(), raw];
        Box::pin(cmd_krew(&upgrade_opts)).await?;
    }
    Ok(())
}
