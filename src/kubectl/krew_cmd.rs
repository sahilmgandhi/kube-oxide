// SPDX-License-Identifier: Apache-2.0
//! kubectl::krew_cmd — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) fn collect_glob(
    dir: &std::path::Path,
    pattern: &str,
    out: &mut Vec<std::path::PathBuf>,
) {
    let parts: Vec<&str> = pattern.split('/').collect();
    fn walk(dir: &std::path::Path, parts: &[&str], out: &mut Vec<std::path::PathBuf>) {
        if parts.is_empty() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if glob_match(parts[0], &name) {
                if parts.len() == 1 {
                    out.push(entry.path());
                } else if entry.path().is_dir() {
                    walk(&entry.path(), &parts[1..], out);
                }
            }
        }
    }
    walk(dir, &parts, out);
}

pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((prefix, suffix)) => {
            text.starts_with(prefix)
                && text.ends_with(suffix)
                && text.len() >= prefix.len() + suffix.len()
        }
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub(crate) fn krew_root() -> std::path::PathBuf {
    std::env::var("KREW_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".krew")
        })
}

pub(crate) async fn cmd_krew(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[1.min(opts.rest.len())..]);
    let root = krew_root();
    let index_dir = root.join("index/default");
    match sub.as_str() {
        "index" => {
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
                            let url = std::fs::read_to_string(
                                root.join("index").join(&name).join(".git/config"),
                            )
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
                    for plugin in krew_installed(&root) {
                        let source =
                            std::fs::read_to_string(root.join(format!("receipts/{plugin}.yaml")))
                                .ok()
                                .and_then(|text| serde_saphyr::from_str::<Value>(&text).ok())
                                .and_then(|v| {
                                    v.pointer("/status/source/name")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string())
                                });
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
        "update" => {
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
        "search" => {
            let keyword = args
                .first()
                .cloned()
                .unwrap_or_default()
                .to_lowercase()
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let plugins = krew_all_plugins(&root);
            let installed = krew_installed(&root);
            let mut rows = Vec::new();
            for (name, manifest) in plugins {
                if !keyword.is_empty() && !name.to_lowercase().contains(&keyword) {
                    continue;
                }
                rows.push(vec![
                    name.clone(),
                    manifest
                        .pointer("/spec/shortDescription")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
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
        "info" => {
            let raw = args.first().cloned().unwrap_or_default();
            let (index_name, name) = match raw.split_once('/') {
                Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
                None => (None, raw),
            };
            let Some(manifest) = krew_plugin_in_index(&root, index_name.as_deref(), &name) else {
                bail!("error: plugin \"{name}\" does not exist in the plugin index");
            };
            let manifest = &manifest;
            println!("NAME: {name}");
            println!(
                "VERSION: {}",
                manifest
                    .pointer("/spec/version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!(
                "HOMEPAGE: {}",
                manifest
                    .pointer("/spec/homepage")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!("DESCRIPTION:");
            println!(
                "{}",
                manifest
                    .pointer("/spec/description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(
                        manifest
                            .pointer("/spec/shortDescription")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                    )
            );
            Ok(())
        }
        "list" => {
            let installed = krew_installed(&root);
            let mut rows = Vec::new();
            for name in installed {
                let receipt = root.join(format!("receipts/{name}.yaml"));
                let version = std::fs::read_to_string(&receipt)
                    .ok()
                    .and_then(|t| serde_saphyr::from_str::<Value>(&t).ok())
                    .and_then(|v| {
                        v.pointer("/spec/version")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_default();
                rows.push(vec![name, version]);
            }
            print_table(&["PLUGIN".into(), "VERSION".into()], &rows, false);
            Ok(())
        }
        "install" => {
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
            let Some(manifest_owned) = krew_plugin_in_index(&root, index_name.as_deref(), &name)
            else {
                bail!("error: plugin \"{name}\" does not exist in the plugin index");
            };
            let manifest = &manifest_owned;
            let platforms = manifest
                .pointer("/spec/platforms")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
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
            let uri = platform.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let sha = platform
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let bin = platform
                .get("bin")
                .and_then(|v| v.as_str())
                .unwrap_or(&name)
                .to_string();
            if !uri.starts_with("https://") {
                bail!("error: plugin URI must be https");
            }
            println!("Installing plugin: {name}");
            // Private random dir: verified archive must not be
            // swappable between checksum and extract (#65).
            let tmp_guard = crate::fsutil::private_temp_dir("krew-plugin")?;
            let archive = tmp_guard.path().join("plugin.tar.gz");
            let status = tokio::process::Command::new("curl")
                .args([
                    "-fsSL",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--max-time",
                    "120",
                    "-o",
                    &archive.to_string_lossy(),
                    "--",
                    uri,
                ])
                .env_remove("KUBE_OXIDE_TOKEN")
                .status()
                .await?;
            if !status.success() {
                bail!("error: downloading plugin failed");
            }
            if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("error: plugin \"{name}\" has no valid sha256 checksum");
            }
            let archive_bytes = std::fs::read(&archive)?;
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
            if let Some(files) = platform.get("files").and_then(|v| v.as_array()) {
                for mapping in files {
                    let from = mapping.get("from").and_then(|v| v.as_str()).unwrap_or("");
                    let to = mapping.get("to").and_then(|v| v.as_str()).unwrap_or(".");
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
            let mut receipt = manifest.clone();
            if let Some(obj) = receipt.as_object_mut() {
                obj.insert(
                    "status".into(),
                    json!({"source": {"name": index_name.as_deref().unwrap_or("default")}}),
                );
            }
            std::fs::write(
                receipts.join(format!("{name}.yaml")),
                serde_saphyr::to_string(&receipt)?,
            )?;
            drop(tmp_guard);
            println!("Installed plugin: {name}");
            println!(
                "WARNING: You installed plugin \"{name}\" from the krew-index plugin repository."
            );
            println!("These plugins are not audited for security by the Krew maintainers.");
            Ok(())
        }
        "uninstall" => {
            let name = args.first().cloned().unwrap_or_default();
            if !valid_name(&name) {
                bail!("error: invalid plugin name");
            }
            if !root.join(format!("receipts/{name}.yaml")).exists() {
                bail!("error: plugin \"{name}\" is not installed");
            }
            let _ =
                std::fs::remove_file(root.join(format!("bin/kubectl-{}", name.replace('-', "_"))));
            let _ = std::fs::remove_dir_all(root.join(format!("store/{name}")));
            let _ = std::fs::remove_file(root.join(format!("receipts/{name}.yaml")));
            println!("Uninstalled plugin: {name}");
            Ok(())
        }
        "upgrade" => {
            let names = if args.is_empty() {
                krew_installed(&root)
            } else {
                args.clone()
            };
            for raw in names {
                let (index_name, name) = match raw.split_once('/') {
                    Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
                    None => (None, raw.clone()),
                };
                if !root.join(format!("receipts/{name}.yaml")).exists() {
                    bail!("error: plugin \"{name}\" is not installed");
                }
                let receipt = std::fs::read_to_string(root.join(format!("receipts/{name}.yaml")))
                    .ok()
                    .and_then(|text| serde_saphyr::from_str::<Value>(&text).ok());
                let installed_version = receipt.as_ref().and_then(|v| {
                    v.pointer("/spec/version")
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string())
                });
                // #74: no explicit index -> use receipt source index
                let index_name = index_name.or_else(|| {
                    receipt
                        .as_ref()
                        .and_then(|v| v.pointer("/status/source/name"))
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string())
                });
                let raw = match &index_name {
                    Some(idx) => format!("{idx}/{name}"),
                    None => raw,
                };
                let latest_version = krew_plugin_in_index(&root, index_name.as_deref(), &name)
                    .and_then(|m| {
                        m.pointer("/spec/version")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                    });
                if let (Some(installed), Some(latest)) = (&installed_version, &latest_version)
                    && installed == latest
                {
                    println!(
                        "Skipping plugin {name}, it is already at the latest version ({latest})."
                    );
                    continue;
                }
                let mut upgrade_opts = opts.clone();
                upgrade_opts.rest = vec!["install".into(), raw];
                Box::pin(cmd_krew(&upgrade_opts)).await?;
            }
            Ok(())
        }
        "version" => {
            println!("OPTION            VALUE");
            println!("GitTag            v{}", env!("CARGO_PKG_VERSION"));
            println!("GitCommit         ");
            println!("IndexURI          https://github.com/kubernetes-sigs/krew-index.git");
            println!("BasePath          {}", root.display());
            println!("IndexPath         {}", index_dir.display());
            println!("InstallPath       {}", root.join("store").display());
            println!("BinPath           {}", root.join("bin").display());
            Ok(())
        }
        _ => bail!(
            "error: krew subcommands: index, update, search, info, list, install, uninstall, upgrade, version"
        ),
    }
}

pub(crate) fn krew_plugin_in_index(
    root: &std::path::Path,
    index: Option<&str>,
    name: &str,
) -> Option<Value> {
    if !valid_name(name) {
        return None;
    }
    if let Some(index) = index {
        if !valid_name(index) {
            return None;
        }
        let path = root.join(format!("index/{index}/plugins/{name}.yaml"));
        let text = std::fs::read_to_string(path).ok()?;
        return serde_saphyr::from_str(&text).ok();
    }
    krew_one_plugin(root, name)
}

pub(crate) fn krew_one_plugin(root: &std::path::Path, name: &str) -> Option<Value> {
    if !valid_name(name) {
        return None;
    }
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("index"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
    for dir in dirs {
        let path = dir.join(format!("plugins/{name}.yaml"));
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(v) = serde_saphyr::from_str::<Value>(&text)
        {
            return Some(v);
        }
    }
    None
}

pub(crate) fn krew_all_plugins(
    root: &std::path::Path,
) -> std::collections::BTreeMap<String, Value> {
    let mut out = std::collections::BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(root.join("index")) {
        let mut dirs: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        // default index first so it wins name collisions
        dirs.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
        for dir in dirs {
            if let Ok(plugins) = krew_plugins(&dir) {
                for (name, manifest) in plugins {
                    out.entry(name).or_insert(manifest);
                }
            }
        }
    }
    out
}

pub(crate) fn krew_plugins(
    index_dir: &std::path::Path,
) -> Result<std::collections::BTreeMap<String, Value>> {
    let plugins_dir = index_dir.join("plugins");
    let entries = std::fs::read_dir(&plugins_dir)
        .map_err(|_| anyhow::anyhow!("error: plugin index not found; run `krew update` first"))?;
    let mut out = std::collections::BTreeMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e == "yaml").unwrap_or(false)
            && let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(value) = serde_saphyr::from_str::<Value>(&text)
        {
            let name = value
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if !name.is_empty() {
                out.insert(name, value);
            }
        }
    }
    Ok(out)
}

pub(crate) fn krew_installed(root: &std::path::Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("receipts")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(stripped) = name.strip_suffix(".yaml") {
                names.push(stripped.to_string());
            }
        }
    }
    names.sort();
    names
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Label-selector match over the {os, arch} labels krew exposes,
/// honoring both matchLabels and matchExpressions (In/NotIn/Exists/
/// DoesNotExist). Unknown keys never match.
pub(crate) fn krew_platform_matches(platform: &Value, os: &str, arch: &str) -> bool {
    let label = |key: &str| match key {
        "os" => Some(os),
        "arch" => Some(arch),
        _ => None,
    };
    if let Some(labels) = platform
        .pointer("/selector/matchLabels")
        .and_then(|v| v.as_object())
    {
        for (key, want) in labels {
            if label(key) != want.as_str() {
                return false;
            }
        }
    }
    if let Some(exprs) = platform
        .pointer("/selector/matchExpressions")
        .and_then(|v| v.as_array())
    {
        for expr in exprs {
            let key = expr.get("key").and_then(|v| v.as_str()).unwrap_or("");
            let op = expr.get("operator").and_then(|v| v.as_str()).unwrap_or("");
            let values: Vec<&str> = expr
                .get("values")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let ok = match op {
                "In" => label(key).map(|v| values.contains(&v)).unwrap_or(false),
                "NotIn" => label(key).map(|v| !values.contains(&v)).unwrap_or(false),
                "Exists" => label(key).is_some(),
                "DoesNotExist" => label(key).is_none(),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue68_match_expressions() {
        let linux_only = json!({"selector": {"matchExpressions": [
            {"key": "os", "operator": "In", "values": ["linux"]}]}});
        assert!(krew_platform_matches(&linux_only, "linux", "amd64"));
        assert!(!krew_platform_matches(&linux_only, "darwin", "arm64"));
        let not_windows = json!({"selector": {"matchExpressions": [
            {"key": "os", "operator": "NotIn", "values": ["windows"]},
            {"key": "arch", "operator": "In", "values": ["arm64", "amd64"]}]}});
        assert!(krew_platform_matches(&not_windows, "darwin", "arm64"));
        let labels = json!({"selector": {"matchLabels": {"os": "darwin", "arch": "arm64"}}});
        assert!(krew_platform_matches(&labels, "darwin", "arm64"));
        assert!(!krew_platform_matches(&labels, "linux", "arm64"));
        assert!(krew_platform_matches(&json!({}), "linux", "amd64"));
    }
}
