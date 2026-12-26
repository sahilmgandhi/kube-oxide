use super::*;

pub(crate) fn helm_plugins_dir() -> PathBuf {
    std::env::var("HELM_PLUGINS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| helm_data_dir().join("plugins"))
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PluginMeta {
    pub name: String,
    pub version: String,
    pub description: String,
    pub usage: String,
    pub command: String,
    /// `platformCommand:` entries (os, arch, command); empty
    /// os/arch matches any. Takes precedence over `command`
    /// when an entry matches this platform (upstream Helm).
    pub platform_commands: Vec<(String, String, String)>,
    pub hook_install: Option<String>,
    pub hook_update: Option<String>,
}

impl PluginMeta {
    /// Command for this platform: first matching
    /// platformCommand entry, else the plain `command`.
    pub(crate) fn command_for_platform(&self) -> &str {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        };
        self.platform_commands
            .iter()
            .find(|(want_os, want_arch, _)| {
                (want_os.is_empty() || want_os == os) && (want_arch.is_empty() || want_arch == arch)
            })
            .map(|(_, _, command)| command.as_str())
            .unwrap_or(&self.command)
    }
}

pub(crate) fn parse_plugin_yaml(text: &str) -> Result<PluginMeta> {
    let yaml: crate::types::HelmPluginYaml = crate::types::from_yaml_lenient(text)
        .map_err(|_| anyhow::anyhow!("Error: plugin.yaml is invalid YAML"))?;
    let meta = PluginMeta {
        name: yaml.name,
        version: yaml.version,
        description: yaml.description,
        usage: yaml.usage,
        command: yaml.command,
        platform_commands: yaml
            .platform_command
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let command = entry.command?;
                Some((entry.os, entry.arch, command))
            })
            .collect(),
        hook_install: yaml.hooks.as_ref().and_then(|h| h.install.clone()),
        hook_update: yaml.hooks.as_ref().and_then(|h| h.update.clone()),
    };
    if !valid_name(&meta.name) {
        bail!("Error: plugin.yaml: invalid or missing plugin name");
    }
    Ok(meta)
}

pub(crate) fn read_plugin_meta(dir: &Path) -> Result<PluginMeta> {
    let text = read_text_capped(&dir.join("plugin.yaml"), 1024 * 1024)
        .ok_or_else(|| anyhow::anyhow!("Error: {} has no readable plugin.yaml", dir.display()))?;
    parse_plugin_yaml(&text)
}

pub(crate) fn list_plugins(plugins_dir: &Path) -> Vec<(PluginMeta, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && let Ok(meta) = read_plugin_meta(&path)
            {
                out.push((meta, path));
            }
        }
    }
    out.sort_by(|a, b| a.0.name.cmp(&b.0.name).then_with(|| a.1.cmp(&b.1)));
    out
}

/// Installed plugin whose metadata name is `name`, for
/// `helm <plugin>` dispatch. The name must be a plain plugin
/// name (no path separators/traversal — `valid_name`), and the
/// match is on plugin.yaml's `name:`, like upstream, not the
/// directory name.
pub(crate) fn find_plugin(plugins_dir: &Path, name: &str) -> Option<(PluginMeta, PathBuf)> {
    if !valid_name(name) {
        return None;
    }
    list_plugins(plugins_dir)
        .into_iter()
        .find(|(meta, _)| meta.name == name)
}

/// `HELM_BIN` value for plugins/hooks/env: a command that
/// invokes THIS helm. Via a helm symlink name it is argv[0];
/// via the multicall selector (`kube-oxide helm <plugin>`) it
/// must include the selector, or `$HELM_BIN list` dispatches
/// to k9s-oxide (#97). Shell-quoted when the path needs it,
/// since plugins expand it unquoted.
pub(crate) fn helm_bin_value(argv0: &str, args: &[String]) -> String {
    let base = argv0
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(argv0)
        .strip_suffix(".exe")
        .unwrap_or(argv0.rsplit(['/', '\\']).next().unwrap_or(argv0));
    if matches!(base, "helm-oxide" | "h-o" | "helm") {
        return argv0.to_string();
    }
    if matches!(
        args.first().map(|s| s.as_str()),
        Some("helm" | "helm-oxide" | "h-o")
    ) {
        let quoted = if argv0
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
        {
            argv0.to_string()
        } else {
            shell_quote(argv0)
        };
        return format!("{quoted} helm");
    }
    if argv0.is_empty() {
        "helm".to_string()
    } else {
        argv0.to_string()
    }
}

pub(crate) fn current_helm_bin() -> String {
    let mut argv = std::env::args();
    let argv0 = argv.next().unwrap_or_default();
    let args: Vec<String> = argv.collect();
    helm_bin_value(&argv0, &args)
}

/// Plugin/hook environment shared by dispatch and hooks.
pub(crate) fn set_plugin_env(command: &mut std::process::Command, dir: &Path, meta: &PluginMeta) {
    command
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("HELM_PLUGIN_DIR", dir)
        .env("HELM_PLUGIN_NAME", &meta.name)
        .env("HELM_BIN", current_helm_bin())
        .env("HELM_PLUGINS", helm_plugins_dir())
        .env("HELM_CONFIG_HOME", helm_config_dir())
        .env("HELM_DATA_HOME", helm_data_dir())
        .env(
            "HELM_CACHE_HOME",
            helm_cache_dir()
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(helm_cache_dir),
        )
        .env("HELM_REPOSITORY_CACHE", helm_cache_dir())
        .env(
            "HELM_REPOSITORY_CONFIG",
            helm_config_dir().join("repositories.yaml"),
        )
        .env("HELM_REGISTRY_CONFIG", registry_config_path());
}

/// Run an installed plugin as `helm <plugin> [args...]`,
/// returning its exit code. Upstream Helm executes the
/// plugin.yaml `command` through the shell with the plugin
/// environment set; args are passed as `"$@"` (never spliced
/// into the command string, so an arg containing spaces or
/// shell metacharacters cannot inject). stdio is inherited.
pub(crate) fn run_plugin(
    meta: &PluginMeta,
    dir: &Path,
    args: &[String],
    namespace: &str,
) -> Result<i32> {
    let command = meta.command_for_platform().trim();
    // Absolute plugin dir: the child runs with cwd=dir, so a
    // relative HELM_PLUGINS would make $HELM_PLUGIN_DIR/bin/x
    // resolve under itself.
    let dir = &std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if command.is_empty() {
        bail!("Error: plugin {} has no command in plugin.yaml", meta.name);
    }
    let mut process = std::process::Command::new("sh");
    process
        .arg("-c")
        .arg(format!("{command} \"$@\""))
        .arg(&meta.name)
        .args(args)
        .current_dir(dir)
        .env("HELM_NAMESPACE", namespace);
    set_plugin_env(&mut process, dir, meta);
    let mut child = process
        .spawn()
        .map_err(|e| anyhow::anyhow!("Error: running plugin {}: {e}", meta.name))?;
    let status = child
        .wait()
        .map_err(|e| anyhow::anyhow!("Error: running plugin {}: {e}", meta.name))?;
    Ok(match status.code() {
        Some(code) => code,
        // Killed by a signal: shell convention 128+signal.
        #[cfg(unix)]
        None => {
            use std::os::unix::process::ExitStatusExt;
            128 + status.signal().unwrap_or(1)
        }
        #[cfg(not(unix))]
        None => 1,
    })
}

/// Copy a plugin directory tree into `dest` (created fresh),
/// skipping symlinks and, unless `keep_git`, `.git`. Caps entry
/// count and total bytes like chart packaging.
pub(crate) fn copy_dir_tree(src: &Path, dest: &Path, keep_git: bool) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src.to_path_buf(), dest.to_path_buf())];
    let mut entries = 0usize;
    let mut total = 0u64;
    while let Some((from, to)) = stack.pop() {
        for entry in std::fs::read_dir(&from)?.flatten() {
            let name = entry.file_name();
            if !keep_git && name == ".git" {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            entries += 1;
            if entries > 100_000 {
                bail!("Error: plugin has too many files");
            }
            let target = to.join(&name);
            if file_type.is_dir() {
                std::fs::create_dir_all(&target)?;
                stack.push((entry.path(), target));
            } else if file_type.is_file() {
                total = total.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
                if total > 512 * 1024 * 1024 {
                    bail!("Error: plugin too large");
                }
                std::fs::copy(entry.path(), &target)?;
                // Preserve the executable bit: plugin commands
                // are usually scripts/binaries. Strip
                // setuid/setgid/sticky and group/other write,
                // like the tar/zip extraction paths: an installed
                // plugin binary must not be replaceable (or
                // privileged) via its source mode.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(meta) = entry.metadata() {
                        let _ = std::fs::set_permissions(
                            &target,
                            std::fs::Permissions::from_mode(meta.permissions().mode() & 0o755),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// Extract a tarball (.tgz/.tar.gz/.tar) into a fresh staging
/// directory, refusing absolute/traversal paths and
/// non-regular entries, with the chart-archive caps. Returns
/// the directory holding `marker` (plugin.yaml / Chart.yaml):
/// the staging root, or a single top-level directory.
pub(crate) fn extract_tarball_root(bytes: &[u8], staging: &Path, marker: &str) -> Result<PathBuf> {
    let reader: Box<dyn std::io::Read> = if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::read::GzDecoder::new(std::io::Cursor::new(
            bytes.to_vec(),
        )))
    } else {
        Box::new(std::io::Cursor::new(bytes.to_vec()))
    };
    let mut tar = tar::Archive::new(std::io::Read::take(
        reader,
        512 * 1024 * 1024 + 16 * 1024 * 1024,
    ));
    tar.set_mask(0o022);
    std::fs::create_dir_all(staging)?;
    let mut extracted = 0u64;
    let mut entries = 0usize;
    for entry in tar.entries()? {
        let mut entry = entry?;
        entries += 1;
        if entries > 100_000 {
            bail!("Error: plugin archive has too many entries");
        }
        let entry_path = entry.path()?.to_path_buf();
        if entry_path.is_absolute() || entry_path.components().any(|c| c.as_os_str() == "..") {
            bail!("Error: unsafe path in plugin archive");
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
            bail!("Error: non-regular entry in plugin archive");
        }
        extracted = extracted.saturating_add(entry.size());
        if extracted > 512 * 1024 * 1024 {
            bail!("Error: plugin archive too large");
        }
        if !entry.unpack_in(staging)? {
            bail!("Error: unsafe path in plugin archive");
        }
    }
    if staging.join(marker).is_file() {
        return Ok(staging.to_path_buf());
    }
    let mut roots: Vec<PathBuf> = std::fs::read_dir(staging)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join(marker).is_file())
        .collect();
    roots.sort();
    roots
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Error: archive has no {marker}"))
}

/// Zip counterpart of `extract_tarball_root`, with the same
/// caps: entry count, total uncompressed bytes, no absolute/
/// traversal paths, no symlinks or other non-regular entries,
/// no duplicate paths. Returns the marker directory.
pub(crate) fn extract_zip_root(bytes: &[u8], staging: &Path, marker: &str) -> Result<PathBuf> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| anyhow::anyhow!("Error: plugin archive is not a valid zip file"))?;
    if archive.len() > 100_000 {
        bail!("Error: plugin archive has too many entries");
    }
    std::fs::create_dir_all(staging)?;
    let mut extracted = 0u64;
    let mut seen = std::collections::HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| anyhow::anyhow!("Error: plugin archive is not a valid zip file"))?;
        // enclosed_name refuses absolute and `..` paths; also
        // refuse backslashes so a Windows-style traversal or
        // separator cannot smuggle a different layout.
        let Some(path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            bail!("Error: unsafe path in plugin archive");
        };
        if entry.name().map(|name| name.contains('\\')).unwrap_or(true)
            || path.as_os_str().is_empty()
        {
            bail!("Error: unsafe path in plugin archive");
        }
        if !seen.insert(path.clone()) {
            bail!("Error: duplicate path in plugin archive");
        }
        // Unix mode file-type bits: symlink/fifo/device entries
        // are refused like tar non-regular entries.
        if let Some(mode) = entry.unix_mode() {
            let kind = mode & 0o170000;
            if kind != 0 && kind != 0o100000 && kind != 0o040000 {
                bail!("Error: non-regular entry in plugin archive");
            }
        }
        let dest = staging.join(&path);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest)?;
            continue;
        }
        extracted = extracted.saturating_add(entry.size());
        if extracted > 512 * 1024 * 1024 {
            bail!("Error: plugin archive too large");
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // create_new: a duplicate or pre-planted path must not
        // be followed/overwritten (staging is fresh, so this
        // only fires on crafted archives).
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)?;
        let copied = std::io::copy(&mut entry.by_ref().take(512 * 1024 * 1024 + 1), &mut file)?;
        // Declared sizes can lie; the actual bytes written are
        // what the cap must bound in aggregate.
        if copied > entry.size() {
            extracted = extracted.saturating_add(copied - entry.size());
        }
        if extracted > 512 * 1024 * 1024 {
            bail!("Error: plugin archive too large");
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            // Preserve the executable bit, strip setuid/setgid/
            // sticky and group/other write (tar path masks too).
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode & 0o755));
        }
    }
    if staging.join(marker).is_file() {
        return Ok(staging.to_path_buf());
    }
    let mut roots: Vec<PathBuf> = std::fs::read_dir(staging)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join(marker).is_file())
        .collect();
    roots.sort();
    roots
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Error: archive has no {marker}"))
}

/// True for zip local-file / empty-archive / spanned signatures.
pub(crate) fn is_zip_archive(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x07\x08")
}

/// Run a plugin hook (`hooks.install`/`hooks.update`) like Helm:
/// shell command in the plugin dir. This executes code from the
/// plugin the user explicitly installed; a failing hook fails
/// the install. Bounded by a timeout so a hung hook cannot hang
/// the CLI forever.
pub(crate) fn run_plugin_hook(dir: &Path, meta: &PluginMeta, hook: &str) -> Result<()> {
    let mut command = std::process::Command::new("sh");
    command.arg("-c").arg(hook).current_dir(dir);
    set_plugin_env(&mut command, dir, meta);
    let mut child = command
        .spawn()
        .map_err(|e| anyhow::anyhow!("Error: running plugin hook: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => bail!("Error: plugin hook failed ({status})"),
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                bail!("Error: plugin hook timed out");
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

/// Install a plugin from an on-disk directory (already fetched /
/// extracted / cloned) into `plugins_dir/<name>`.
pub(crate) fn install_plugin_from_dir(
    src: &Path,
    plugins_dir: &Path,
    keep_git: bool,
    run_hooks: bool,
) -> Result<PluginMeta> {
    let meta = read_plugin_meta(src)?;
    if HELM_BUILTIN_SUBCOMMANDS.contains(&meta.name.as_str()) {
        bail!(
            "Error: plugin name {} collides with a builtin helm command and \
             could never be invoked",
            meta.name
        );
    }
    std::fs::create_dir_all(plugins_dir)?;
    if find_plugin(plugins_dir, &meta.name).is_some() {
        bail!(
            "Error: plugin {} already exists; uninstall it first",
            meta.name
        );
    }
    let dest = crate::fsutil::join_contained(plugins_dir, &meta.name)?;
    if std::fs::symlink_metadata(&dest).is_ok() {
        bail!(
            "Error: plugin {} already exists; uninstall it first",
            meta.name
        );
    }
    let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
    let staged = staging.path().join(&meta.name);
    copy_dir_tree(src, &staged, keep_git)?;
    // Rename within the plugins dir when possible; the staging
    // dir may be on another filesystem, so fall back to a copy.
    if std::fs::rename(&staged, &dest).is_err() {
        let result = copy_dir_tree(&staged, &dest, keep_git);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&dest);
        }
        result?;
    }
    if run_hooks
        && let Some(hook) = &meta.hook_install
        && let Err(e) = run_plugin_hook(&dest, &meta, hook)
    {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(e);
    }
    Ok(meta)
}

pub(crate) fn install_plugin_from_tarball(
    bytes: &[u8],
    plugins_dir: &Path,
    run_hooks: bool,
) -> Result<PluginMeta> {
    let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
    let root = extract_tarball_root(bytes, &staging.path().join("extract"), "plugin.yaml")?;
    install_plugin_from_dir(&root, plugins_dir, false, run_hooks)
}

/// Install a plugin from archive bytes: zip (by magic, so a
/// `.zip` URL/file works regardless of name) or tarball.
pub(crate) fn install_plugin_from_archive(
    bytes: &[u8],
    plugins_dir: &Path,
    run_hooks: bool,
) -> Result<PluginMeta> {
    if is_zip_archive(bytes) {
        let staging = crate::fsutil::private_temp_dir("helm-plugin")?;
        let root = extract_zip_root(bytes, &staging.path().join("extract"), "plugin.yaml")?;
        install_plugin_from_dir(&root, plugins_dir, false, run_hooks)
    } else {
        install_plugin_from_tarball(bytes, plugins_dir, run_hooks)
    }
}

pub(crate) fn is_git_plugin_source(source: &str) -> bool {
    // A transport-helper source (`ext::sh -c ...#.git`) ends in
    // `.git` too; it is never a plugin repository.
    !source.contains("::")
        && !source.starts_with('-')
        && (source.ends_with(".git")
            || source.starts_with("git@")
            || source.starts_with("git://")
            || source.starts_with("ssh://"))
}

/// `git` for plugin clone/pull with the krew index hardening
/// essentials: no transport helpers, no hooks/fsmonitor/
/// sshCommand/credential-helper from a planted `.git/config`,
/// no inherited git config injection, and no cluster token.
pub(crate) fn hardened_git_command() -> std::process::Command {
    let mut command = std::process::Command::new("git");
    command.arg("--no-pager");
    for override_ in [
        "protocol.allow=never",
        "protocol.https.allow=always",
        "protocol.http.allow=always",
        "protocol.ssh.allow=always",
        "protocol.git.allow=always",
        "protocol.file.allow=always",
        "protocol.ext.allow=never",
        "http.sslVerify=true",
        // No redirects: an https clone must not be bounced to
        // plain http / an internal host by the server.
        "http.followRedirects=false",
        "protocol.fd.allow=never",
        "core.hooksPath=/dev/null",
        "core.fsmonitor=",
        "core.sshCommand=ssh",
        "core.pager=cat",
        "core.askPass=",
        "core.gitProxy=",
        "credential.helper=",
        "init.templateDir=/dev/null",
        "submodule.recurse=false",
        "fetch.recurseSubmodules=false",
        "gc.auto=0",
        "maintenance.auto=false",
    ] {
        command.args(["-c", override_]);
    }
    for name in [
        "KUBE_OXIDE_TOKEN",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_TEMPLATE_DIR",
        "GIT_EXEC_PATH",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_PROXY_COMMAND",
        "GIT_ALLOW_PROTOCOL",
        "GIT_PROTOCOL_FROM_USER",
    ] {
        command.env_remove(name);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_") {
            command.env_remove(&key);
        }
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file");
    command
}
