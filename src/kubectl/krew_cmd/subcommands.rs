// SPDX-License-Identifier: Apache-2.0
//! krew index/update/search/info/install/upgrade (split from krew_cmd.rs, #87).

use super::*;

/// Index clone source: https/file/ssh URL, scp-like `git@host:path`,
/// or an existing local path. Whitespace/control is refused, and
/// the host must not start with `-` (ssh would read it as an
/// option, e.g. `-oProxyCommand=...`).
fn valid_index_url(url: &str, local: bool) -> bool {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    for scheme in ["https://", "file://", "ssh://"] {
        if let Some(rest) = lower.strip_prefix(scheme) {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            let host = host.rsplit('@').next().unwrap_or("");
            return !host.is_empty() && !host.starts_with('-');
        }
    }
    if let Some(rest) = url.strip_prefix("git@") {
        let Some((host, path)) = rest.split_once(':') else {
            return false;
        };
        return !host.is_empty() && !host.starts_with('-') && !path.is_empty();
    }
    local
}

/// Hardened git invocation for index clone/pull. `update` pulls
/// every directory under the index root, so a planted `.git/config`
/// must not be able to execute code via `ext::` transport,
/// `core.sshCommand`, `core.fsmonitor`, hooks, pager, or a
/// credential helper; command-line `-c` overrides repo config.
/// Bounded in time, and never prompts on the terminal for
/// credentials (a hostile server must not hang or phish).
fn git_args(args: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = [
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "protocol.fd.allow=never",
        "-c",
        "core.fsmonitor=",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.sshCommand=ssh",
        "-c",
        "core.pager=cat",
        "-c",
        "credential.helper=",
        // askPass/gitProxy/alternateRefsCommand in a planted
        // config would otherwise run on an auth challenge, a
        // proxy lookup, or ref advertisement.
        "-c",
        "core.askPass=",
        "-c",
        "core.gitProxy=",
        "-c",
        "core.alternateRefsCommand=",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    out.extend(args.iter().map(|s| s.to_string()));
    out
}

/// Size cap for a krew index checkout (working tree + `.git`).
/// The real index is tens of MiB of YAML; a hostile or broken
/// index remote must not fill the disk during clone/pull. The
/// cap is enforced while git runs (polled), not just after: a
/// post-check would already have written the bytes.
const MAX_KREW_INDEX_BYTES: u64 = 512 * 1024 * 1024;

/// Total size of regular files under `dir`, not following
/// symlinks, stopping as soon as `cap` is exceeded (the return
/// value is then `> cap`, not the true total). Unreadable or
/// racing entries are skipped; git itself reports real errors.
fn dir_size_capped(dir: &std::path::Path, cap: u64) -> u64 {
    let mut total = 0u64;
    let mut entries = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(children) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in children.flatten() {
            entries += 1;
            if entries > 1_000_000 {
                return cap.saturating_add(1);
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            // DirEntry::metadata does not follow symlinks.
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                if total > cap {
                    return total;
                }
            }
        }
    }
    total
}

async fn run_git(args: &[&str], watch_dir: &std::path::Path) -> Result<std::process::ExitStatus> {
    run_git_capped(args, watch_dir, MAX_KREW_INDEX_BYTES).await
}

async fn run_git_capped(
    args: &[&str],
    watch_dir: &std::path::Path,
    max_bytes: u64,
) -> Result<std::process::ExitStatus> {
    if dir_size_capped(watch_dir, max_bytes) > max_bytes {
        bail!(
            "error: krew index at {} exceeds the {max_bytes} byte size cap;              refusing to clone/pull into it",
            watch_dir.display()
        );
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(git_args(args))
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        if let Some(status) = child.try_wait()? {
            // Final check: the last poll may have raced the
            // checkout writing its largest file.
            if dir_size_capped(watch_dir, max_bytes) > max_bytes {
                bail!(
                    "error: krew index at {} exceeds the {max_bytes} byte size cap",
                    watch_dir.display()
                );
            }
            return Ok(status);
        }
        if dir_size_capped(watch_dir, max_bytes) > max_bytes {
            let _ = child.kill().await;
            bail!(
                "error: krew index at {} exceeds the {max_bytes} byte size cap;                  clone/pull aborted",
                watch_dir.display()
            );
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            bail!("error: git operation timed out");
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Capped text read for files under the (plantable) index root.
pub(crate) fn read_text_capped_local(path: &std::path::Path, max_bytes: u64) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().map(|m| m.len()).unwrap_or(u64::MAX) > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub(crate) async fn krew_cmd_index(
    _opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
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
                    let url = read_text_capped_local(
                        &root.join("index").join(&name).join(".git/config"),
                        1024 * 1024,
                    )
                    .and_then(|config| {
                        config
                            .lines()
                            .find(|l| l.trim_start().starts_with("url ="))
                            .map(|l| {
                                // Never print credentials
                                // embedded in the clone URL.
                                crate::util::strip_url_userinfo(
                                    l.split_once('=').map(|(_, v)| v).unwrap_or("").trim(),
                                )
                            })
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

pub(crate) async fn krew_cmd_update(
    _opts: &GlobalOpts,
    _args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    std::fs::create_dir_all(root.join("index"))?;
    if index_dir.join(".git").exists() {
        let dir_arg = index_dir.to_string_lossy().to_string();
        let status = run_git(&["-C", &dir_arg, "pull", "--ff-only"], index_dir).await?;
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
                let _ = run_git(&["-C", &dir_arg, "pull", "--ff-only"], &dir).await;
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
    Ok(())
}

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

async fn krew_install_one(
    _opts: &GlobalOpts,
    raw: &str,
    root: &std::path::Path,
    _index_dir: &std::path::Path,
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
        crate::fsutil::random_suffix()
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
                    // the archive), stripping setuid/setgid and
                    // group/other write: a world-writable plugin
                    // binary is replaceable by any local user.
                    #[cfg(unix)]
                    if let Some(mode) = entry.unix_mode() {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(
                            &dest,
                            std::fs::Permissions::from_mode(mode & 0o755),
                        );
                    }
                }
            }
        } else {
            // Cap the decompressed stream too: PAX/GNU-longname
            // extension headers are read fully into memory by the
            // tar parser before per-entry accounting runs, so a
            // gzip bomb there must not expand unbounded. Slack
            // covers headers/padding around the extracted cap.
            let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(archive_bytes));
            let limited = std::io::Read::take(gz, 512 * 1024 * 1024 + 128 * 1024 * 1024);
            let mut tar = tar::Archive::new(limited);
            // Never group/other-writable, whatever the umask.
            tar.set_mask(0o022);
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
                // Effective size (entry.size()), not the raw
                // header field: a PAX `size=` override replaces
                // the header size, and accounting the raw field
                // let a tiny gzip unpack far past the cap.
                extracted = extracted.saturating_add(entry.size());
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
        if platform.files.len() > 1000 {
            bail!("error: too many files mappings in plugin manifest");
        }
        for mapping in &platform.files {
            let from = mapping.from.as_deref().unwrap_or("");
            let to = mapping.to.as_deref().unwrap_or(".");
            // Backslash is a separator on Windows, and a drive
            // prefix (`C:...`) is absolute there; both must be
            // refused on every platform. Length/component caps
            // bound the glob walk a hostile manifest can force.
            let unsafe_path = |path: &str| {
                path.starts_with('/')
                    || path.contains('\\')
                    || path.contains('\0')
                    || path.len() > 1024
                    || path.split('/').count() > 32
                    || path.split('/').any(|c| c == "..")
                    || path.get(1..2).is_some_and(|c| {
                        c == ":" && path[..1].chars().all(|c| c.is_ascii_alphabetic())
                    })
            };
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
        if bin.is_empty()
            || bin.starts_with('/')
            || bin.contains('\\')
            || bin.contains('\0')
            || bin.split('/').any(|c| c == "..")
        {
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
    // one is in, and restore it if the swap fails. The backup
    // name is unpredictable: a stale/planted `.backup-<name>-<pid>`
    // from a crashed install must not break (or be clobbered by)
    // this swap.
    let backup = root.join(format!(
        "store/.backup-{name}-{}-{}",
        std::process::id(),
        crate::fsutil::random_suffix()
    ));
    let had_old = final_store.exists();
    if had_old && let Err(e) = std::fs::rename(&final_store, &backup) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e.into());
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

pub(crate) async fn krew_cmd_upgrade(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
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

    #[test]
    fn git_invocation_hardened() {
        let args = git_args(&["-C", "/tmp/index", "pull", "--ff-only"]);
        let joined = args.join(" ");
        for needle in [
            "protocol.ext.allow=never",
            "core.sshCommand=ssh",
            "core.hooksPath=/dev/null",
            "credential.helper=",
            "core.askPass=",
            "core.gitProxy=",
            "core.alternateRefsCommand=",
        ] {
            assert!(joined.contains(needle), "{joined}");
        }
        // Overrides precede the subcommand so repo config loses.
        assert!(args.iter().position(|a| a == "pull").unwrap() > 10);
        assert!(!valid_index_url(
            "ssh://git@-oProxyCommand=evil/repo",
            false
        ));
        assert!(!valid_index_url("ext::sh -c evil", false));
        assert!(valid_index_url("https://github.com/org/index.git", false));
    }

    #[test]
    fn dir_size_capped_counts_files_not_symlinks() {
        let root = crate::fsutil::private_temp_dir("kube-oxide-krew").unwrap();
        std::fs::create_dir_all(root.path().join("sub")).unwrap();
        std::fs::write(root.path().join("a.yaml"), vec![b'x'; 100]).unwrap();
        std::fs::write(root.path().join("sub/b.yaml"), vec![b'x'; 50]).unwrap();
        assert_eq!(dir_size_capped(root.path(), 1024), 150);
        assert!(dir_size_capped(root.path(), 100) > 100);
        #[cfg(unix)]
        {
            // A symlink to a huge file outside must not count
            // (and must not be followed into a cycle).
            let outside = root.path().join("outside.bin");
            let file = std::fs::File::create(&outside).unwrap();
            file.set_len(10 * 1024 * 1024).unwrap();
            drop(file);
            let index = root.path().join("index");
            std::fs::create_dir_all(&index).unwrap();
            std::os::unix::fs::symlink(&outside, index.join("link.bin")).unwrap();
            std::os::unix::fs::symlink(&index, index.join("loop")).unwrap();
            assert_eq!(dir_size_capped(&index, 1024), 0);
        }
    }

    #[tokio::test]
    async fn run_git_refuses_oversized_index_dir() {
        let root = crate::fsutil::private_temp_dir("kube-oxide-krew").unwrap();
        std::fs::write(root.path().join("big.yaml"), vec![b'x'; 2048]).unwrap();
        // Pre-check fires before git is even spawned.
        let err = run_git_capped(&["--version"], root.path(), 1024)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("size cap"), "{err}");
    }

    fn install_with(
        root: &std::path::Path,
        platform: &crate::types::KrewPlatform,
        bin: &str,
        bytes: &[u8],
    ) -> Result<()> {
        krew_install_archive(
            root,
            "foo",
            None,
            platform,
            bin,
            "https://example.com/foo.tar.gz",
            bytes,
            &crate::types::KrewPlugin::default(),
        )
    }

    #[test]
    fn tar_pax_size_cannot_bypass_extracted_cap() {
        // PAX `size=` overrides the header size field; accounting
        // must use the effective entry size or a tiny gzip of
        // zeros unpacks far past the extracted-size cap.
        use std::io::Write;
        let size: u64 = 600 * 1024 * 1024;
        let mut record = format!(" size={size}\n");
        record = format!("{}{record}", record.len() + 2);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let write_entry = |gz: &mut flate2::write::GzEncoder<Vec<u8>>,
                           path: &str,
                           kind: tar::EntryType,
                           data: &[u8]| {
            let mut header = tar::Header::new_ustar();
            header.set_path(path).unwrap();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_entry_type(kind);
            header.set_cksum();
            gz.write_all(header.as_bytes()).unwrap();
            gz.write_all(data).unwrap();
            let pad = (512 - data.len() % 512) % 512;
            gz.write_all(&vec![0u8; pad]).unwrap();
        };
        write_entry(
            &mut gz,
            "PaxHeaders/kubectl-foo",
            tar::EntryType::XHeader,
            record.as_bytes(),
        );
        let mut header = tar::Header::new_ustar();
        header.set_path("kubectl-foo").unwrap();
        header.set_size(0); // effective size comes from PAX above
        header.set_mode(0o755);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        gz.write_all(header.as_bytes()).unwrap();
        let zeros = vec![0u8; 1024 * 1024];
        for _ in 0..(size / zeros.len() as u64) {
            gz.write_all(&zeros).unwrap();
        }
        gz.write_all(&[0u8; 1024]).unwrap();
        let bytes = gz.finish().unwrap();
        let root = crate::fsutil::private_temp_dir("krew-pax-test").unwrap();
        let result = install_with(
            root.path(),
            &crate::types::KrewPlatform::default(),
            "kubectl-foo",
            &bytes,
        );
        assert!(
            result.is_err_and(|e| e.to_string().contains("too large")),
            "PAX size override bypassed the extracted cap"
        );
    }

    #[test]
    fn files_mapping_backslash_and_count_rejected() {
        let root = crate::fsutil::private_temp_dir("krew-mapping-test").unwrap();
        let bytes = plugin_tgz(&[("kubectl-foo", b"v1")]);
        // Backslash is a path separator on Windows: a mapping
        // target of `..\..\evil` must not escape the store there.
        let platform = crate::types::KrewPlatform {
            files: vec![crate::types::KrewFileMapping {
                from: Some("kubectl-foo".into()),
                to: Some("..\\..\\evil".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(install_with(root.path(), &platform, "kubectl-foo", &bytes).is_err());
        // An index manifest with unbounded mappings is a CPU sink
        // (each one walks the store); cap the count.
        let platform = crate::types::KrewPlatform {
            files: (0..1001)
                .map(|_| crate::types::KrewFileMapping {
                    from: Some("nope*".into()),
                    to: Some(".".into()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        assert!(install_with(root.path(), &platform, "kubectl-foo", &bytes).is_err());
    }

    #[test]
    fn install_survives_stale_backup_dir() {
        let root = crate::fsutil::private_temp_dir("krew-backup-test").unwrap();
        let platform = crate::types::KrewPlatform::default();
        install_with(
            root.path(),
            &platform,
            "kubectl-foo",
            &plugin_tgz(&[("kubectl-foo", b"v1")]),
        )
        .unwrap();
        // A leftover backup from a crashed install (same pid name
        // the swap used to pick) must not break or leak staging.
        let stale = root
            .path()
            .join(format!("store/.backup-foo-{}", std::process::id()));
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("leftover"), b"x").unwrap();
        install_with(
            root.path(),
            &platform,
            "kubectl-foo",
            &plugin_tgz(&[("kubectl-foo", b"v2")]),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(root.path().join("store/foo/kubectl-foo")).unwrap(),
            b"v2"
        );
        let staging: Vec<String> = std::fs::read_dir(root.path().join("store"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".staging-"))
            .collect();
        assert!(staging.is_empty(), "{staging:?}");
    }

    #[cfg(unix)]
    #[test]
    fn archive_modes_not_group_or_other_writable() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::fsutil::private_temp_dir("krew-mode-test").unwrap();
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for path in ["kubectl-foo", "helper"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(2);
            header.set_mode(0o777);
            header.set_cksum();
            builder.append_data(&mut header, path, &b"v1"[..]).unwrap();
        }
        let bytes = builder.into_inner().unwrap().finish().unwrap();
        install_with(
            root.path(),
            &crate::types::KrewPlatform::default(),
            "kubectl-foo",
            &bytes,
        )
        .unwrap();
        let mode = std::fs::metadata(root.path().join("store/foo/helper"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o022,
            0,
            "helper mode {mode:o} is writable by others"
        );
    }

    #[test]
    fn index_url_validation() {
        assert!(valid_index_url("https://github.com/org/index.git", false));
        assert!(valid_index_url("git@github.com:org/index.git", false));
        assert!(valid_index_url("/local/path", true));
        assert!(!valid_index_url("ssh://-oProxyCommand=evil/repo", false));
        assert!(!valid_index_url("git@-oProxyCommand=evil:repo", false));
        assert!(!valid_index_url("https://exa mple.com/repo", false));
        assert!(!valid_index_url("ext::sh -c evil", false));
        assert!(!valid_index_url("http://example.com/repo", false));
        assert!(!valid_index_url("", true));
    }

    #[cfg(unix)]
    #[test]
    fn zip_modes_not_group_or_other_writable() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o777);
        for path in ["kubectl-foo", "helper"] {
            writer.start_file(path, options).unwrap();
            writer.write_all(b"v1").unwrap();
        }
        let bytes = writer.finish().unwrap().into_inner();
        let root = crate::fsutil::private_temp_dir("krew-zip-mode-test").unwrap();
        krew_install_archive(
            root.path(),
            "foo",
            None,
            &crate::types::KrewPlatform::default(),
            "kubectl-foo",
            "https://example.com/foo.zip",
            &bytes,
            &crate::types::KrewPlugin::default(),
        )
        .unwrap();
        let mode = std::fs::metadata(root.path().join("store/foo/helper"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o022,
            0,
            "helper mode {mode:o} is writable by others"
        );
        assert_ne!(mode & 0o100, 0, "helper lost its executable bit");
    }
}
