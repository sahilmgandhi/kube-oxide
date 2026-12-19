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
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn krew_cmd_install(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    if args.is_empty() {
        bail!("error: usage: krew install <plugin>...");
    }
    // Upstream installs every named plugin, not just the first.
    for raw in args {
        krew_install_one(opts, raw, root, index_dir).await?;
    }
    Ok(())
}

#[allow(unused_variables)]
async fn krew_install_one(
    opts: &GlobalOpts,
    raw: &str,
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    let raw = raw.to_string();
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
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "arm") {
        "arm"
    } else if cfg!(target_arch = "x86") {
        "386"
    } else if cfg!(target_arch = "riscv64") {
        "riscv64"
    } else if cfg!(target_arch = "powerpc64") {
        "ppc64le"
    } else if cfg!(target_arch = "s390x") {
        "s390x"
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
    if !uri
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        bail!("error: plugin URI must be https");
    }
    // Validate the checksum shape before fetching: a manifest
    // without one must not trigger a request at all.
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("error: plugin \"{name}\" has no valid sha256 checksum");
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
            // The URI comes from the index, not the user: a
            // manifest must not steer the download at the LAN.
            block_private_dns: true,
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
    let actual = sha256_hex(&archive_bytes);
    if actual != sha.to_lowercase() {
        bail!("error: checksum verification failed for plugin \"{name}\"");
    }
    krew_install_archive(
        root,
        &name,
        index_name.as_deref(),
        platform,
        &bin,
        uri,
        &archive_bytes,
        manifest,
    )?;
    println!("Installed plugin: {name}");
    println!("WARNING: You installed plugin \"{name}\" from the krew-index plugin repository.");
    println!("These plugins are not audited for security by the Krew maintainers.");
    Ok(())
}

/// Extract a checksum-verified plugin archive into a staging
/// store and swap it into place. Split from the download path
/// so install semantics are testable without a network.
#[allow(clippy::too_many_arguments)]
fn krew_install_archive(
    root: &std::path::Path,
    name: &str,
    index_name: Option<&str>,
    platform: &crate::types::KrewPlatform,
    bin: &str,
    uri: &str,
    archive_bytes: &[u8],
    manifest: &crate::types::KrewPlugin,
) -> Result<()> {
    let final_store = root.join(format!("store/{name}"));
    if let Ok(meta) = std::fs::symlink_metadata(&final_store)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        bail!("error: plugin store {name} is not a directory");
    }
    std::fs::create_dir_all(root.join("store"))?;
    // Extract into a fresh staging dir (never over a previous
    // install: stale files, planted symlinks, and a half-written
    // store on failure all came from extracting in place).
    let staging = root.join(format!(
        "store/.staging-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir(&staging)?;
    let store = staging.clone();
    let install_result = (|| -> Result<()> {
        let uri_path = uri.split(['?', '#']).next().unwrap_or(uri);
        if uri_path.to_ascii_lowercase().ends_with(".zip") {
            // Unpack from the verified buffer (#76).
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive_bytes))
                .map_err(|e| anyhow::anyhow!("error: reading plugin zip: {e}"))?;
            if zip.len() > 100_000 {
                bail!("error: plugin archive has too many entries");
            }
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
                    // Preserve executable bits (helper binaries in
                    // the archive), stripping setuid/setgid.
                    #[cfg(unix)]
                    if let Some(mode) = entry.unix_mode() {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(
                            &dest,
                            std::fs::Permissions::from_mode(mode & 0o777),
                        );
                    }
                }
            }
        } else {
            let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(archive_bytes));
            let mut tar = tar::Archive::new(gz);
            let mut extracted: u64 = 0;
            let mut entries: usize = 0;
            for entry in tar.entries()? {
                let mut entry = entry?;
                entries += 1;
                if entries > 100_000 {
                    bail!("error: plugin archive has too many entries");
                }
                let path = entry.path()?.to_path_buf();
                if path.is_absolute() || path.components().any(|c| c.as_os_str() == "..") {
                    bail!("error: unsafe path in plugin archive");
                }
                let kind = entry.header().entry_type();
                if !kind.is_file() && !kind.is_dir() {
                    bail!("error: non-regular entry in plugin archive");
                }
                extracted = extracted.saturating_add(entry.header().size().unwrap_or(0));
                if extracted > 512 * 1024 * 1024 {
                    bail!("error: plugin archive too large");
                }
                if !entry.unpack_in(&store)? {
                    bail!("error: unsafe path in plugin archive");
                }
            }
        }
        // Honor files: from/to mappings (glob * in from) inside the
        // staging store, before bin validation.
        for mapping in &platform.files {
            let from = mapping.from.as_deref().unwrap_or("");
            let to = mapping.to.as_deref().unwrap_or(".");
            let unsafe_path =
                |path: &str| path.starts_with('/') || path.split('/').any(|c| c == "..");
            if unsafe_path(from) || unsafe_path(to) {
                bail!("error: unsafe files mapping in plugin manifest");
            }
            let mut matches = Vec::new();
            collect_glob(&store, from, &mut matches);
            for matched in matches {
                let dest_dir = store.join(to);
                std::fs::create_dir_all(&dest_dir)?;
                if let Some(file_name) = matched.file_name() {
                    let dest = dest_dir.join(file_name);
                    if matched != dest {
                        std::fs::rename(&matched, &dest)
                            .or_else(|_| std::fs::copy(&matched, &dest).map(|_| ()))?;
                    }
                }
            }
        }
        if bin.is_empty() || bin.starts_with('/') || bin.split('/').any(|c| c == "..") {
            bail!("error: invalid plugin bin path");
        }
        let staged_target = store.join(bin);
        let canonical_store = store.canonicalize().unwrap_or_else(|_| store.clone());
        let canonical_target = staged_target
            .canonicalize()
            .map_err(|_| anyhow::anyhow!("error: plugin bin \"{bin}\" not found in archive"))?;
        if !canonical_target.starts_with(&canonical_store) || !canonical_target.is_file() {
            bail!("error: plugin bin escapes plugin store or is not a file");
        }
        Ok(())
    })();
    if let Err(e) = install_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    // Swap staging into place; keep the old store until the new
    // one is in, and restore it if the swap fails.
    let backup = root.join(format!("store/.backup-{name}-{}", std::process::id()));
    let had_old = final_store.exists();
    if had_old {
        std::fs::rename(&final_store, &backup)?;
    }
    if let Err(e) = std::fs::rename(&staging, &final_store) {
        if had_old {
            let _ = std::fs::rename(&backup, &final_store);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e.into());
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let link = bin_dir.join(format!("kubectl-{}", name.replace('-', "_")));
    let target = final_store.join(bin);
    // Absolute canonical target: a relative KREW_ROOT would make
    // a relative symlink resolve from bin/ and break.
    let canonical_target = target.canonicalize().unwrap_or(target);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&canonical_target, std::fs::Permissions::from_mode(0o755));
    }
    let _ = std::fs::remove_file(&link);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&canonical_target, &link)?;
    let receipts = root.join("receipts");
    std::fs::create_dir_all(&receipts)?;
    let mut receipt: crate::types::KrewReceipt = manifest.clone();
    receipt.set_source_index(index_name.unwrap_or("default"));
    crate::fsutil::atomic_write_private(
        &receipts.join(format!("{name}.yaml")),
        crate::yaml::to_string(&receipt)?.as_bytes(),
    )?;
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
        if !valid_name(&name)
            || index_name.as_deref().is_some_and(|i| !valid_name(i))
            || !root.join(format!("receipts/{name}.yaml")).exists()
        {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_tgz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *content).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn install_archive_swaps_store_and_preserves_old_on_failure() {
        let root = crate::fsutil::private_temp_dir("krew-install-test").unwrap();
        let platform = crate::types::KrewPlatform::default();
        let manifest = crate::types::KrewPlugin::default();
        let install = |bin: &str, bytes: &[u8]| {
            krew_install_archive(
                root.path(),
                "foo",
                None,
                &platform,
                bin,
                "https://example.com/foo.tar.gz",
                bytes,
                &manifest,
            )
        };
        install(
            "kubectl-foo",
            &plugin_tgz(&[("kubectl-foo", b"v1"), ("stale.txt", b"old")]),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(root.path().join("store/foo/kubectl-foo")).unwrap(),
            b"v1"
        );
        // Upgrade: stale files from v1 must not survive.
        install("kubectl-foo", &plugin_tgz(&[("kubectl-foo", b"v2")])).unwrap();
        assert_eq!(
            std::fs::read(root.path().join("store/foo/kubectl-foo")).unwrap(),
            b"v2"
        );
        assert!(!root.path().join("store/foo/stale.txt").exists());
        assert_eq!(
            std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
            b"v2"
        );
        // Failed upgrade (bin missing / empty bin): previous
        // install, symlink, and receipt stay intact.
        assert!(install("kubectl-foo", &plugin_tgz(&[("other", b"x")])).is_err());
        assert!(install("", &plugin_tgz(&[("kubectl-foo", b"v3")])).is_err());
        assert_eq!(
            std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
            b"v2"
        );
        assert!(root.path().join("receipts/foo.yaml").exists());
        // No staging/backup dirs leak.
        let leftovers: Vec<String> = std::fs::read_dir(root.path().join("store"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}
