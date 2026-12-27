use super::*;

pub(crate) async fn krew_cmd_install(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    index_dir: &std::path::Path,
) -> Result<()> {
    // --manifest/--archive local install (#125).
    let flag = |name: &str| -> Option<String> {
        let mut result = None;
        let mut iter = opts.rest.iter().take_while(|a| a.as_str() != "--");
        while let Some(arg) = iter.next() {
            if arg == name {
                result = iter.next().cloned();
            } else if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
                result = Some(value.to_string());
            }
        }
        result
    };
    let manifest_path = flag("--manifest");
    let archive_path = flag("--archive");
    if archive_path.is_some() && manifest_path.is_none() {
        bail!("error: --archive requires --manifest");
    }
    if let Some(manifest_path) = manifest_path {
        if !args.is_empty() {
            bail!("error: --manifest cannot be combined with plugin names");
        }
        let text =
            crate::fsutil::read_text_capped(std::path::Path::new(&manifest_path), 4 * 1024 * 1024)
                .ok_or_else(|| anyhow::anyhow!("error: reading manifest {manifest_path}"))?;
        let manifest: crate::types::KrewPlugin = crate::types::from_yaml_lenient(&text)
            .map_err(|e| anyhow::anyhow!("error: parsing manifest {manifest_path}: {e}"))?;
        let name = manifest.metadata.name.clone().unwrap_or_default();
        if !valid_name(&name) {
            bail!("error: manifest has no valid metadata.name");
        }
        return krew_install_manifest(
            root,
            &name,
            Some("detached"),
            &manifest,
            archive_path.as_deref(),
        )
        .await;
    }
    let mut plugin_args: Vec<String> = args.to_vec();
    if plugin_args.is_empty() && !std::io::stdin().is_terminal() {
        // `krew install` reads newline-delimited plugin names from
        // stdin when none were given on the command line (#159).
        use std::io::BufRead;
        for line in std::io::stdin().lock().lines() {
            let line = line.unwrap_or_default();
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                plugin_args.push(trimmed.to_string());
            }
        }
    }
    if plugin_args.is_empty() {
        bail!("error: usage: krew install <plugin>... | --manifest=FILE [--archive=FILE]");
    }
    // Upstream installs every named plugin, not just the first.
    let mut failures: Vec<(String, anyhow::Error)> = Vec::new();
    for raw in &plugin_args {
        if let Err(e) = krew_install_one(opts, raw, root, index_dir).await {
            failures.push((raw.clone(), e));
        }
    }
    if !failures.is_empty() {
        for (name, err) in &failures {
            eprintln!("error installing plugin {name}: {err}");
        }
        bail!("error: failed to install {} plugin(s)", failures.len());
    }
    Ok(())
}

/// Platform identity for selector matching: KREW_OS/KREW_ARCH
/// overrides win over the build target (#125).
pub(crate) fn krew_os_arch() -> (String, String) {
    krew_os_arch_from(
        std::env::var("KREW_OS").ok(),
        std::env::var("KREW_ARCH").ok(),
    )
}

pub(crate) fn krew_os_arch_from(
    env_os: Option<String>,
    env_arch: Option<String>,
) -> (String, String) {
    let os = env_os
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "darwin".into()
            } else if cfg!(target_os = "windows") {
                "windows".into()
            } else {
                "linux".into()
            }
        });
    let arch = env_arch
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_arch = "aarch64") {
                "arm64".into()
            } else if cfg!(target_arch = "arm") {
                "arm".into()
            } else if cfg!(target_arch = "x86") {
                "386".into()
            } else if cfg!(target_arch = "riscv64") {
                "riscv64".into()
            } else if cfg!(target_arch = "powerpc64") {
                "ppc64le".into()
            } else if cfg!(target_arch = "s390x") {
                "s390x".into()
            } else {
                "amd64".into()
            }
        });
    (os, arch)
}

pub(crate) fn print_krew_caveats(manifest: &crate::types::KrewPlugin) {
    if let Some(caveats) = manifest
        .spec
        .caveats
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        eprintln!("CAVEATS:");
        eprintln!("{}", crate::ui::clean_lines(caveats));
    }
}

/// `bin/` link name for a plugin: `kubectl-<name>` with
/// dashes as underscores, plus `.exe` on Windows (#157).
pub(crate) fn plugin_name_to_bin(name: &str, os: &str) -> String {
    let base = format!("kubectl-{}", name.replace('-', "_"));
    if os == "windows" {
        format!("{base}.exe")
    } else {
        base
    }
}

/// Receipt + bin link prove a same-version install: receipt
/// version/source match the manifest and `bin/kubectl-<name>`
/// resolves to a file inside `store/<name>/` (versioned or
/// legacy layout). Anything broken falls through to reinstall.
pub(crate) fn krew_already_installed(
    root: &std::path::Path,
    name: &str,
    index_name: Option<&str>,
    manifest: &crate::types::KrewPlugin,
) -> bool {
    if manifest.version().is_empty() {
        return false;
    }
    let Some(receipt) = krew_receipt(root, name) else {
        return false;
    };
    if receipt.version() != manifest.version() {
        return false;
    }
    let want_index = index_name.unwrap_or("default");
    if receipt.source_index().unwrap_or("default") != want_index {
        return false;
    }
    let link = root
        .join("bin")
        .join(plugin_name_to_bin(name, &krew_os_arch().0));
    let (Ok(target), Ok(store)) = (
        link.canonicalize(),
        root.join(format!("store/{name}")).canonicalize(),
    ) else {
        return false;
    };
    target.is_file() && target.starts_with(&store)
}

pub(crate) async fn krew_install_one(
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
    let Some(manifest) = krew_plugin_in_index(root, index_name.as_deref(), &name) else {
        bail!("error: plugin \"{name}\" does not exist in the plugin index");
    };
    krew_install_manifest(root, &name, index_name.as_deref(), &manifest, None).await
}

/// Install from a manifest: download the platform archive, or
/// use a local --archive file when given (#125).
pub(crate) async fn krew_install_manifest(
    root: &std::path::Path,
    name: &str,
    index_name: Option<&str>,
    manifest: &crate::types::KrewPlugin,
    archive_path: Option<&str>,
) -> Result<()> {
    if archive_path.is_none() && krew_already_installed(root, name, index_name, manifest) {
        println!(
            "Skipping plugin {name}, it is already installed at version {}.",
            crate::ui::clean_text(manifest.version())
        );
        print_krew_caveats(manifest);
        return Ok(());
    }
    let (os, arch) = krew_os_arch();
    let Some(platform) = manifest
        .spec
        .platforms
        .iter()
        .find(|p| krew_platform_matches(p, &os, &arch))
    else {
        bail!("error: plugin \"{name}\" does not offer installation for {os}/{arch}");
    };
    let uri = platform.uri.as_deref().unwrap_or("");
    let sha = platform.sha256.as_deref().unwrap_or("");
    let bin = platform.bin.as_deref().unwrap_or(name).to_string();
    eprintln!("Installing plugin: {name}");
    let (archive_bytes, archive_uri) = if let Some(path) = archive_path {
        let bytes = crate::fsutil::read_bytes_capped(std::path::Path::new(path), 512 * 1024 * 1024)
            .ok_or_else(|| anyhow::anyhow!("error: reading archive {path}"))?;
        // A manifest checksum, when present, still binds the
        // local archive.
        if !sha.is_empty() && sha256_hex(&bytes) != sha.to_lowercase() {
            bail!("error: checksum verification failed for plugin \"{name}\"");
        }
        (bytes, path.to_string())
    } else {
        if !uri
            .get(..8)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        {
            bail!("error: plugin URI must be https");
        }
        if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("error: plugin \"{name}\" has no valid sha256 checksum");
        }
        let response = crate::http_client::get_follow(
            uri,
            &[],
            &crate::http_client::Options {
                max_bytes: 512 * 1024 * 1024,
                timeout: std::time::Duration::from_secs(120),
                allow_http: false,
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
        if sha256_hex(&response.body) != sha.to_lowercase() {
            bail!("error: checksum verification failed for plugin \"{name}\"");
        }
        (response.body, uri.to_string())
    };
    krew_install_archive(
        root,
        name,
        index_name,
        platform,
        &bin,
        &archive_uri,
        &archive_bytes,
        manifest,
        &os,
    )?;
    eprintln!("Installed plugin: {name}");
    if archive_path.is_none() {
        eprintln!(
            "WARNING: You installed plugin \"{name}\" from the krew-index plugin repository."
        );
        eprintln!("These plugins are not audited for security by the Krew maintainers.");
    }
    print_krew_caveats(manifest);
    Ok(())
}

/// Extract a checksum-verified plugin archive into a staging
/// store and swap it into place. Split from the download path
/// so install semantics are testable without a network.
#[allow(clippy::too_many_arguments)]
pub(crate) fn krew_install_archive(
    root: &std::path::Path,
    name: &str,
    index_name: Option<&str>,
    platform: &crate::types::KrewPlatform,
    bin: &str,
    uri: &str,
    archive_bytes: &[u8],
    manifest: &crate::types::KrewPlugin,
    os: &str,
) -> Result<()> {
    // Upstream store layout (#157): store/<name>/<version>/.
    // Legacy store/<name>/<bin> and <version>-<sha> installs
    // keep working (already-installed check, uninstall) and
    // are pruned as siblings after a successful reinstall.
    let plugin_dir = root.join(format!("store/{name}"));
    if let Ok(meta) = std::fs::symlink_metadata(&plugin_dir)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        bail!("error: plugin store {name} is not a directory");
    }
    let final_store = plugin_dir.join(krew_store_version_dir(manifest));
    if let Ok(meta) = std::fs::symlink_metadata(&final_store)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        bail!("error: plugin store {name} is not a directory");
    }
    std::fs::create_dir_all(&plugin_dir)?;
    // Extract into a fresh download staging dir (never over a
    // previous install: stale files, planted symlinks, and a
    // half-written store on failure all came from extracting
    // in place). With files: mappings, matched entries move
    // into a separate clean install staging dir and unmatched
    // archive files are discarded, like upstream (#157).
    let staging = root.join(format!(
        "store/.staging-{name}-{}-{}",
        std::process::id(),
        crate::fsutil::random_suffix()
    ));
    std::fs::create_dir(&staging)?;
    let install_result = krew_extract_archive(&staging, bin, uri, archive_bytes, platform);
    let staging = match install_result {
        Ok(staging) => staging,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    let finish = krew_install_finish(
        root,
        name,
        index_name,
        bin,
        manifest,
        &final_store,
        &staging,
        os,
    );
    if finish.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    finish
}

/// Unpack into `download` staging; with files: mappings,
/// move matches into a fresh sibling install staging dir
/// (returned) and drop the download dir. Without mappings
/// the download dir itself is the install staging.
fn krew_extract_archive(
    download: &std::path::Path,
    bin: &str,
    uri: &str,
    archive_bytes: &[u8],
    platform: &crate::types::KrewPlatform,
) -> Result<std::path::PathBuf> {
    krew_unpack_archive(download, uri, archive_bytes)?;
    let store = if platform.files.is_empty() {
        download.to_path_buf()
    } else {
        let install = download.with_file_name(format!(
            "{}.install",
            download.file_name().unwrap_or_default().to_string_lossy()
        ));
        let moved = std::fs::create_dir(&install)
            .map_err(anyhow::Error::from)
            .and_then(|()| krew_apply_file_mappings(download, &install, platform));
        if let Err(e) = moved {
            let _ = std::fs::remove_dir_all(&install);
            return Err(e);
        }
        let _ = std::fs::remove_dir_all(download);
        install
    };
    // Bin validation failure must not leak the install
    // staging dir (the caller only knows the download dir).
    if let Err(e) = validate_staged_bin(&store, bin) {
        let _ = std::fs::remove_dir_all(&store);
        return Err(e);
    }
    Ok(store)
}

fn validate_staged_bin(store: &std::path::Path, bin: &str) -> Result<()> {
    if bin.is_empty()
        || bin.starts_with('/')
        || bin.contains('\\')
        || bin.contains('\0')
        || bin.split('/').any(|c| c == "..")
    {
        bail!("error: invalid plugin bin path");
    }
    let staged_target = store.join(bin);
    let canonical_store = store.canonicalize().unwrap_or_else(|_| store.to_path_buf());
    let canonical_target = staged_target
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("error: plugin bin \"{bin}\" not found in archive"))?;
    if !canonical_target.starts_with(&canonical_store) || !canonical_target.is_file() {
        bail!("error: plugin bin escapes plugin store or is not a file");
    }
    Ok(())
}

fn sniff_archive_format(bytes: &[u8], uri: &str) -> &'static str {
    // Sniff magic bytes first (#157); fall back to extension only.
    if bytes.len() >= 4
        && &bytes[0..2] == b"PK"
        && matches!((bytes[2], bytes[3]), (3, 4) | (5, 6) | (7, 8))
    {
        return "zip";
    }
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        return "gzip-tar";
    }
    if bytes.len() >= 6 && &bytes[0..6] == b"\xfd7zXZ\x00" {
        return "xz-tar";
    }
    if bytes.len() >= 262 && &bytes[257..262] == b"ustar" {
        return "tar";
    }
    let uri_path = uri.split(['?', '#']).next().unwrap_or(uri);
    let low = uri_path.to_ascii_lowercase();
    if low.ends_with(".zip") {
        return "zip";
    }
    if low.ends_with(".tar.xz") || low.ends_with(".txz") {
        return "xz-tar";
    }
    if low.ends_with(".tar.gz") || low.ends_with(".tgz") {
        return "gzip-tar";
    }
    if low.ends_with(".tar") {
        return "tar";
    }
    "gzip-tar"
}

fn krew_unpack_archive(store: &std::path::Path, uri: &str, archive_bytes: &[u8]) -> Result<()> {
    let uri_path = uri.split(['?', '#']).next().unwrap_or(uri);
    let _ = uri_path;
    let format = sniff_archive_format(archive_bytes, uri);
    if format == "zip" {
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
        let reader: Box<dyn std::io::Read> = if format == "xz-tar" {
            // .tar.xz (#125): no xz decoder in-tree; stream
            // through the system xz with capped output. The
            // archive bytes are checksum-verified already
            // (or user-supplied via --archive).
            Box::new(std::io::Cursor::new(xz_decompress_capped(archive_bytes)?))
        } else if format == "tar" {
            Box::new(std::io::Cursor::new(archive_bytes.to_vec()))
        } else {
            Box::new(flate2::read::GzDecoder::new(std::io::Cursor::new(
                archive_bytes,
            )))
        };
        let limited = std::io::Read::take(reader, 512 * 1024 * 1024 + 128 * 1024 * 1024);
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
            // git archive tarballs start with a PAX global header
            // (and per-file PAX headers); they carry metadata only
            // and must be skipped, not rejected (#93).
            if matches!(
                kind,
                tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
            ) {
                continue;
            }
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
            if !entry.unpack_in(store)? {
                bail!("error: unsafe path in plugin archive");
            }
        }
    }
    Ok(())
}

fn xz_decompress_capped(archive_bytes: &[u8]) -> Result<Vec<u8>> {
    use std::io::{Read, Write};
    let mut child = std::process::Command::new("xz")
        .args(["-dc", "--no-warn"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| anyhow::anyhow!("error: .tar.xz plugin archive needs `xz` on PATH: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input = archive_bytes.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let cap = 512 * 1024 * 1024 + 128 * 1024 * 1024;
    let mut out = Vec::new();
    let read_result = child
        .stdout
        .take()
        .expect("piped stdout")
        .take(cap + 1)
        .read_to_end(&mut out);
    if out.len() as u64 > cap {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let _ = writer.join();
    read_result?;
    if out.len() as u64 > cap {
        bail!("error: plugin archive too large");
    }
    if !status.success() {
        bail!("error: decompressing .tar.xz plugin archive failed");
    }
    Ok(out)
}

/// Apply files: from/to mappings from the download staging
/// dir into the clean install staging dir, upstream
/// move.go semantics (#157): a literal existing `from` is a
/// direct move (`to` is the target path, or basename under
/// the root when `to == "."`); otherwise `from` is a glob
/// whose matches land under `to`, erroring on zero matches.
fn krew_apply_file_mappings(
    download: &std::path::Path,
    install: &std::path::Path,
    platform: &crate::types::KrewPlatform,
) -> Result<()> {
    if platform.files.len() > 1000 {
        bail!("error: too many files mappings in plugin manifest");
    }
    // Normalize leading ./ and repeated / in from and to.
    let normalize = |path: &str| -> String {
        path.split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .collect::<Vec<_>>()
            .join("/")
    };
    for mapping in &platform.files {
        let from_raw = mapping.from.as_deref().unwrap_or("");
        let to_raw = mapping.to.as_deref().unwrap_or(".");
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
                || path
                    .get(1..2)
                    .is_some_and(|c| c == ":" && path[..1].chars().all(|c| c.is_ascii_alphabetic()))
        };
        if unsafe_path(from_raw) || unsafe_path(to_raw) {
            bail!("error: unsafe files mapping in plugin manifest");
        }
        let from = normalize(from_raw);
        let to = normalize(to_raw);
        let dest_for = |base: &str| -> std::path::PathBuf {
            if to.is_empty() {
                install.join(base)
            } else if base.is_empty() {
                install.join(&to)
            } else {
                install.join(&to).join(base)
            }
        };
        let literal = download.join(&from);
        if !from.is_empty() && literal.symlink_metadata().is_ok() {
            // Direct move: `to` names the target itself.
            let dest = if to.is_empty() {
                dest_for(from.rsplit('/').next().unwrap_or(&from))
            } else {
                install.join(&to)
            };
            copy_recursive(&literal, &dest)?;
            continue;
        }
        if from.is_empty() {
            // from: "." moves the whole archive contents.
            for entry in std::fs::read_dir(download)? {
                let entry = entry?;
                copy_recursive(
                    &entry.path(),
                    &dest_for(&entry.file_name().to_string_lossy()),
                )?;
            }
            continue;
        }
        let mut matches = Vec::new();
        collect_glob(download, &from, &mut matches);
        if matches.is_empty() {
            bail!("error: no files match files mapping from \"{from_raw}\"");
        }
        matches.sort();
        for matched in matches {
            let Some(file_name) = matched.file_name() else {
                continue;
            };
            copy_recursive(&matched, &dest_for(&file_name.to_string_lossy()))?;
        }
    }
    Ok(())
}

/// Copy a file or directory tree (rename across staging dirs
/// can hit EXDEV; copy always works). Links are refused:
/// extraction already rejects them, so one here is planted.
fn copy_recursive(src: &std::path::Path, dest: &std::path::Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        bail!("error: links not allowed in plugin archive");
    }
    if meta.is_dir() {
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dest)?;
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn krew_install_finish(
    root: &std::path::Path,
    name: &str,
    index_name: Option<&str>,
    bin: &str,
    manifest: &crate::types::KrewPlugin,
    final_store: &std::path::Path,
    staging: &std::path::Path,
    os: &str,
) -> Result<()> {
    let plugin_dir = root.join(format!("store/{name}"));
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
    if had_old && let Err(e) = std::fs::rename(final_store, &backup) {
        let _ = std::fs::remove_dir_all(staging);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(staging, final_store) {
        if had_old {
            let _ = std::fs::rename(&backup, final_store);
        }
        let _ = std::fs::remove_dir_all(staging);
        return Err(e.into());
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let link = bin_dir.join(plugin_name_to_bin(name, os));
    let target = final_store.join(bin);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }
    // Relative symlink (../store/<name>/<version>/<bin>),
    // upstream-style, so moving KREW_ROOT keeps it working
    // (#157). bin/ and store/ are siblings under root.
    let version_dir = final_store
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let relative_target = std::path::PathBuf::from("..")
        .join("store")
        .join(name)
        .join(&version_dir)
        .join(bin);
    let _ = std::fs::remove_file(&link);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&relative_target, &link)?;
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&relative_target, &link)
        .or_else(|_| std::fs::hard_link(&target, &link))
        .or_else(|_| std::fs::copy(&target, &link).map(|_| ()))?;
    let receipts = root.join("receipts");
    std::fs::create_dir_all(&receipts)?;
    let mut receipt: crate::types::KrewReceipt = manifest.clone();
    receipt.set_source_index(index_name.unwrap_or("default"));
    crate::fsutil::atomic_write_private(
        &receipts.join(format!("{name}.yaml")),
        crate::yaml::to_string(&receipt)?.as_bytes(),
    )?;
    // Prune sibling entries (previous versions, legacy layout
    // files) now that link + receipt point at the new store.
    // Never follow symlinks while pruning.
    if let Ok(entries) = std::fs::read_dir(&plugin_dir) {
        for entry in entries.flatten() {
            if entry.path() == final_store {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
                Ok(_) => {
                    let _ = std::fs::remove_file(entry.path());
                }
                Err(_) => {}
            }
        }
    }
    Ok(())
}

/// Upstream store directory name: the plugin version,
/// sanitized to one safe path segment (#157).
pub(crate) fn krew_store_version_dir(manifest: &crate::types::KrewPlugin) -> String {
    let version: String = manifest
        .version()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let version = version.trim_matches(['.', '-']);
    if version.is_empty() {
        "unknown".to_string()
    } else {
        version.to_string()
    }
}
