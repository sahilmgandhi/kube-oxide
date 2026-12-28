use super::*;

/// Index clone source: https/file/ssh URL, scp-like `git@host:path`,
/// or an existing local path. Whitespace/control is refused, and
/// the host must not start with `-` (ssh would read it as an
/// option, e.g. `-oProxyCommand=...`).
pub(crate) fn valid_index_url(url: &str, local: bool) -> bool {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    // file:///path (empty authority) and file://localhost/path
    // are the local index forms; a remote file host is not.
    if let Some(rest) = lower.strip_prefix("file://") {
        let (host, path) = match rest.split_once('/') {
            Some((host, path)) => (host, path),
            None => (rest, ""),
        };
        return (host.is_empty() || host == "localhost") && !path.is_empty();
    }
    for scheme in ["https://", "ssh://"] {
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
/// every directory under the index root, so a planted
/// `.git/config` must not be able to execute code. Layers:
/// 1. Static `-c` overrides (below) for every fixed-name
///    executable config key, plus a transport allowlist
///    (https/ssh/git/file only; no ext::/fd::/http or
///    git-remote-<helper> transports).
/// 2. Enumerated exact-key overrides: filter/diff/merge
///    drivers and friends are named by the repo
///    (`.gitattributes` + `[filter "evil"] smudge = ...`), and
///    git has no wildcard `-c`, so `run_git` first lists the
///    effective config and overrides each dangerous key it
///    finds, whatever scope defined it.
/// 3. Refusal of accumulating local keys that `-c` cannot
///    neutralize (`include.path`, `url.*.insteadOf`, hostile
///    remote URLs/refspecs).
/// 4. A scrubbed environment (no inherited GIT_DIR/GIT_SSH/
///    GIT_CONFIG_*/GIT_EXTERNAL_DIFF/...), no pager, no
///    terminal credential prompt, empty clone template.
///
/// Bounded in time by the caller.
pub(crate) fn git_static_overrides() -> Vec<String> {
    [
        "protocol.allow=never",
        "protocol.https.allow=always",
        "protocol.ssh.allow=always",
        "protocol.git.allow=always",
        "protocol.file.allow=always",
        "protocol.ext.allow=never",
        "protocol.fd.allow=never",
        "core.fsmonitor=",
        "core.hooksPath=/dev/null",
        "core.sshCommand=ssh",
        "ssh.variant=openssh",
        "core.pager=cat",
        "credential.helper=",
        "credential.interactive=false",
        // askPass/gitProxy/alternateRefsCommand in a planted
        // config would otherwise run on an auth challenge, a
        // proxy lookup, or ref advertisement.
        "core.askPass=",
        "core.gitProxy=",
        "core.alternateRefsCommand=",
        "core.editor=true",
        "sequence.editor=true",
        // Repo .gitattributes/.git/info/attributes may still
        // name drivers, but layer 2 neutralizes every driver
        // definition; global/system attribute files are off.
        "core.attributesFile=/dev/null",
        "core.excludesFile=/dev/null",
        "core.untrackedCache=false",
        "feature.manyFiles=false",
        "feature.experimental=false",
        "core.protectHFS=true",
        "core.protectNTFS=true",
        "core.bare=false",
        "diff.external=",
        "diff.tool=",
        "merge.tool=",
        "merge.verifySignatures=false",
        "commit.gpgSign=false",
        "tag.gpgSign=false",
        "log.showSignature=false",
        "pull.rebase=false",
        "pull.ff=only",
        "rebase.autoStash=false",
        "submodule.recurse=false",
        "fetch.recurseSubmodules=false",
        "gc.auto=0",
        "maintenance.auto=false",
        "init.templateDir=/dev/null",
        // Local/file transport runs upload-pack in a child git
        // that inherits these -c values; its pack hook must
        // not come from the source repo's config.
        "uploadpack.packObjectsHook=",
        "http.sslVerify=true",
        // No redirects: git/curl would follow an initial
        // https -> http redirect to an internal host, past the
        // https-only index URL check (blind SSRF/downgrade).
        "http.followRedirects=false",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[cfg(test)]
pub(crate) fn git_args(args: &[&str]) -> Vec<String> {
    git_args_with(args, &[])
}

pub(crate) fn git_args_with(args: &[&str], overrides: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec!["--no-pager".to_string()];
    for override_ in git_static_overrides().iter().chain(overrides) {
        out.push("-c".to_string());
        out.push(override_.clone());
    }
    out.extend(args.iter().map(|s| s.to_string()));
    out
}

/// Scrub inherited git environment that could redirect the
/// repo, inject config, or name a helper command. The user's
/// proxy/SSL/SSH-agent environment is left alone.
pub(crate) fn harden_git_env(cmd: &mut tokio::process::Command) {
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("GIT_CONFIG_KEY_")
            || name.starts_with("GIT_CONFIG_VALUE_")
            || name.starts_with("GIT_TRACE")
        {
            cmd.env_remove(&key);
        }
    }
    for name in [
        "KUBE_OXIDE_TOKEN",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_CEILING_DIRECTORIES",
        "GIT_DISCOVERY_ACROSS_FILESYSTEM",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_ATTR_SOURCE",
        "GIT_TEMPLATE_DIR",
        "GIT_EXEC_PATH",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_SSH_VARIANT",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_PROXY_COMMAND",
        "GIT_EXTERNAL_DIFF",
        "GIT_DIFF_OPTS",
        "GIT_MERGE_AUTOEDIT",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "GIT_PAGER",
        "GIT_ALLOW_PROTOCOL",
        "GIT_PROTOCOL_FROM_USER",
        "GIT_LITERAL_PATHSPECS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
        "GIT_REFLOG_ACTION",
        "GIT_CURL_VERBOSE",
    ] {
        cmd.env_remove(name);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:git:file")
        .env("GIT_PROTOCOL_FROM_USER", "1")
        .env("GIT_ATTR_NOSYSTEM", "1");
}

#[derive(Debug, Clone)]
pub(crate) struct GitConfigEntry {
    pub(crate) scope: String,
    pub(crate) key: String,
    pub(crate) value: Option<String>,
}

/// Parse `git config --list --show-scope --show-origin --null`:
/// `scope\0origin\0key\nvalue\0` per entry (value absent for
/// valueless keys). Malformed records are skipped; a planted
/// config that git itself cannot parse fails enumeration
/// before this runs.
pub(crate) fn parse_git_config_list(bytes: &[u8]) -> Vec<GitConfigEntry> {
    let fields: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut entries = Vec::new();
    let mut i = 0;
    while i + 2 < fields.len() {
        let scope = String::from_utf8_lossy(fields[i]).to_string();
        // fields[i + 1] is the origin (file/command line).
        let record = fields[i + 2];
        i += 3;
        if scope.is_empty() && record.is_empty() {
            continue;
        }
        let (key, value) = match record.split_once(|b| *b == b'\n') {
            Some((k, v)) => (
                String::from_utf8_lossy(k).to_string(),
                Some(String::from_utf8_lossy(v).to_string()),
            ),
            None => (String::from_utf8_lossy(record).to_string(), None),
        };
        if !key.is_empty() {
            entries.push(GitConfigEntry { scope, key, value });
        }
    }
    entries
}

/// Remote URL a planted index config may pull from: the same
/// transports `index add` accepts, plus git:// for pre-existing
/// indexes and plain local paths. No ext::/fd::/http, no
/// transport helpers, no ssh option hosts.
pub(crate) fn valid_pull_remote_url(url: &str) -> bool {
    if url.is_empty()
        || url.starts_with('-')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    // Transport-helper syntax (`ext::cmd`, `fd::n`) has `::`
    // before the first slash.
    let head = url.split('/').next().unwrap_or("");
    if head.contains("::") {
        return false;
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "https" | "ssh" | "git" | "file"
        ) {
            return false;
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("");
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.split(']').next())
            .unwrap_or_else(|| host.split(':').next().unwrap_or(""));
        // file:///path has an empty authority.
        return (scheme.eq_ignore_ascii_case("file") && host.is_empty())
            || (!host.is_empty() && !host.starts_with('-'));
    }
    // scp-like [user@]host:path (colon before any slash).
    if let Some(colon) = url.find(':')
        && url[..colon].find('/').is_none()
        && !url.starts_with(['/', '.', '~'])
    {
        let host = url[..colon].rsplit('@').next().unwrap_or("");
        return !host.is_empty() && !host.starts_with('-') && colon + 1 < url.len();
    }
    // Local path.
    true
}

pub(crate) fn valid_fetch_refspec(remote: &str, value: &str) -> bool {
    let value = value.trim_prefix('+');
    let Some((src, dst)) = value.split_once(':') else {
        return false;
    };
    let clean = |part: &str| {
        !part.is_empty()
            && !part.contains("..")
            && !part.ends_with('/')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._/-*".contains(c))
    };
    clean(src)
        && clean(dst)
        && (src.starts_with("refs/heads/") || src.starts_with("refs/tags/"))
        && dst.starts_with(&format!("refs/remotes/{remote}/"))
        && src.matches('*').count() == dst.matches('*').count()
        && src.matches('*').count() <= 1
}

pub(crate) fn valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Exact `-c` overrides neutralizing every dangerous key in
/// the effective config. `planted_local` is true when the
/// local/worktree scope is the index repo being pulled (its
/// config is untrusted); for clone, local scope is merely the
/// enclosing repo and the user's global/system choices
/// (insteadOf mirrors, proxies, includes) stay in effect,
/// while driver definitions from any scope are still
/// neutralized because repo attributes can name them.
pub(crate) fn git_config_overrides(
    entries: &[GitConfigEntry],
    planted_local: bool,
    repo: Option<&str>,
) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for entry in entries {
        git_config_override_entry(entry, planted_local, repo, &mut out, &mut seen)?;
    }
    Ok(out)
}

fn git_config_override_entry(
    entry: &GitConfigEntry,
    planted_local: bool,
    repo: Option<&str>,
    out: &mut Vec<String>,
    seen: &mut std::collections::HashSet<String>,
) -> Result<()> {
    if entry.scope == "command" {
        return Ok(());
    }
    let Some((section, rest)) = entry.key.split_once('.') else {
        return Ok(());
    };
    let (subsection, name) = match rest.rsplit_once('.') {
        Some((subsection, name)) => (subsection, name),
        None => ("", rest),
    };
    let value = entry.value.as_deref().unwrap_or("");
    let local = planted_local && matches!(entry.scope.as_str(), "local" | "worktree");
    if git_local_override(entry, section, subsection, name, value, local)? {
        return Ok(());
    }
    // Dangerous in any scope: a repo attribute or a planted
    // remote can name a driver/helper defined globally.
    let any_scope: Option<&str> = match (section, name) {
        ("filter", "clean" | "smudge") => Some("cat"),
        ("filter", "process") => Some(""),
        ("filter", "required") => Some("false"),
        ("diff", "command" | "textconv") => Some(""),
        ("merge", "driver") => Some("false"),
        ("merge", "recursive") => Some(""),
        ("mergetool", "cmd") | ("difftool", "cmd") => Some(""),
        ("credential", "helper") => Some(""),
        ("pager", _) => Some("false"),
        ("browser", "cmd") | ("man", "cmd") => Some(""),
        ("gpg", "program") => Some("false"),
        ("interactive", "difffilter") => Some(""),
        ("submodule", "update") => Some("checkout"),
        ("remote", "vcs" | "proxy" | "partialclonefilter") => Some(""),
        ("remote", "uploadpack") => Some("git-upload-pack"),
        ("remote", "receivepack") => Some("git-receive-pack"),
        ("remote", "promisor") => Some("false"),
        ("uploadpack", "packobjectshook") => Some(""),
        ("protocol", "allow") if !subsection.is_empty() => Some(
            if matches!(
                subsection.to_ascii_lowercase().as_str(),
                "https" | "ssh" | "git" | "file"
            ) {
                "always"
            } else {
                "never"
            },
        ),
        _ => None,
    };
    let override_value = git_override_value(any_scope, section, name, repo, local);
    let Some(override_value) = override_value else {
        return Ok(());
    };
    // A key that cannot be written as `-c key=value`
    // (subsection containing `=`/controls/quotes) cannot
    // be neutralized exactly; refuse rather than guess.
    let safe_key = entry.key.len() <= 1024
        && !entry.key.starts_with('-')
        && entry
            .key
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '=' | '"' | '\\') || c == ' ')
        && section
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !safe_key {
        bail!(
            "error: refusing to pull krew index: cannot neutralize git config key {:?}",
            entry.key
        );
    }
    if seen.insert(entry.key.clone()) {
        out.push(format!("{}={override_value}", entry.key));
        if out.len() > 1000 {
            bail!("error: refusing to pull krew index: too many git config overrides");
        }
    }
    Ok(())
}

fn git_local_override(
    entry: &GitConfigEntry,
    section: &str,
    subsection: &str,
    name: &str,
    value: &str,
    local: bool,
) -> Result<bool> {
    if local {
        // Accumulating keys: a -c override adds to, rather
        // than replaces, the planted value, so refuse.
        let refuse = match (section, name) {
            ("include", "path") | ("includeif", "path") => {
                Some("config includes are not allowed in a krew index")
            }
            ("url", "insteadof" | "pushinsteadof") => {
                Some("url rewrites are not allowed in a krew index")
            }
            ("remote", "url" | "pushurl") if !valid_pull_remote_url(value) => {
                Some("remote URL is not an allowed index transport")
            }
            ("remote", "fetch") if !valid_fetch_refspec(subsection, value) => {
                Some("fetch refspec escapes the remote-tracking refs")
            }
            ("branch", "remote") if !valid_remote_name(value) => {
                Some("branch remote is not a plain remote name")
            }
            ("submodule", "url") if !valid_pull_remote_url(value) => {
                Some("submodule URL is not an allowed index transport")
            }
            ("extensions", ext)
                if !matches!(
                    ext,
                    "objectformat" | "refstorage" | "compatobjectformat" | "worktreeconfig"
                ) =>
            {
                Some("unknown repository extension in krew index")
            }
            _ => None,
        };
        if let Some(reason) = refuse {
            bail!(
                "error: refusing to pull krew index: {reason} ({} in .git/config)",
                entry.key
            );
        }
    }
    Ok(false)
}

fn git_override_value(
    any_scope: Option<&str>,
    section: &str,
    name: &str,
    repo: Option<&str>,
    local: bool,
) -> Option<String> {
    let override_value: Option<String> = match any_scope {
        Some(value) => Some(value.to_string()),
        None if local => match (section, name) {
            ("http" | "https", "sslverify") => Some("true".into()),
            (
                "http" | "https",
                "proxy" | "extraheader" | "sslcainfo" | "sslcapath" | "sslcert" | "sslkey"
                | "pinnedpubkey" | "curloptresolve" | "sslversion" | "sslcipherlist"
                | "proxysslcert" | "proxysslkey" | "proxysslcainfo" | "proxyauthmethod"
                | "authmethod" | "cookiefile" | "cookiejar",
            ) => Some(String::new()),
            // "initial" would re-enable the https->http
            // downgrade the static override disables; the
            // dynamic override is appended after it and wins.
            ("http" | "https", "followredirects") => Some("false".into()),
            ("http" | "https", "savecookies" | "sslcertpasswordprotected") => Some("false".into()),
            ("credential", "username") => Some(String::new()),
            ("remote", "mirror" | "prune") => Some("false".into()),
            ("remote", "tagopt") => Some(String::new()),
            ("branch", "rebase") => Some("false".into()),
            ("branch", "mergeoptions") => Some(String::new()),
            ("pull", "rebase" | "autostash") => Some("false".into()),
            ("pull", "ff") => Some("only".into()),
            ("fetch", "recursesubmodules" | "prune") => Some("false".into()),
            ("submodule", "fetchrecursesubmodules") => Some("false".into()),
            ("core", "worktree") => repo.map(|repo| repo.to_string()),
            ("core", "bare" | "sparsecheckout" | "sparsecheckoutcone" | "untrackedcache") => {
                Some("false".into())
            }
            ("core", "fsmonitor" | "askpass" | "gitproxy" | "alternaterefscommand") => {
                Some(String::new())
            }
            ("core", "attributesfile" | "excludesfile" | "hookspath") => Some("/dev/null".into()),
            ("core", "sshcommand") => Some("ssh".into()),
            ("core", "pager") => Some("cat".into()),
            ("core", "editor") | ("sequence", "editor") => Some("true".into()),
            ("trace2", _) => Some(String::new()),
            ("gc", "auto") => Some("0".into()),
            ("maintenance", "auto" | "enabled") => Some("false".into()),
            ("maintenance", "schedule") => Some(String::new()),
            ("feature", "manyfiles" | "experimental") => Some("false".into()),
            ("index", "sparse" | "skiphash" | "recordendofindexentries") => Some("false".into()),
            ("rebase", "instructionformat") => Some(String::new()),
            ("worktree", "guessremote") => Some("false".into()),
            _ => None,
        },
        None => None,
    };
    override_value
}

/// List the effective git config for enumeration. For a pull
/// (`repo` set) any failure is fatal: pulling a repo whose
/// config cannot be enumerated is exactly the planted case.
/// For a clone, enumeration only hunts global/system driver
/// definitions, so failure degrades to the static overrides
/// and lets the clone itself surface the real error.
pub(crate) async fn git_config_entries(
    repo: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
) -> Result<Vec<GitConfigEntry>> {
    use tokio::io::AsyncReadExt;
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("--no-pager");
    for override_ in git_static_overrides() {
        cmd.arg("-c").arg(override_);
    }
    if let Some(repo) = repo {
        cmd.arg("-C").arg(repo);
    } else if let Some(cwd) = cwd.filter(|cwd| cwd.is_dir()) {
        cmd.current_dir(cwd);
    }
    cmd.args([
        "config",
        "--list",
        "--show-scope",
        "--show-origin",
        "--null",
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);
    harden_git_env(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) if repo.is_some() => return Err(e.into()),
        Err(_) => return Ok(Vec::new()),
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await?;
        Ok::<_, std::io::Error>(bytes)
    };
    let bytes = match tokio::time::timeout(std::time::Duration::from_secs(15), read).await {
        Ok(Ok(bytes)) => bytes,
        _ if repo.is_some() => {
            let _ = child.kill().await;
            bail!("error: refusing to pull krew index: cannot enumerate its git config");
        }
        _ => {
            let _ = child.kill().await;
            return Ok(Vec::new());
        }
    };
    let status = match tokio::time::timeout(std::time::Duration::from_secs(15), child.wait()).await
    {
        Ok(Ok(status)) => status,
        _ if repo.is_some() => {
            let _ = child.kill().await;
            bail!("error: refusing to pull krew index: cannot enumerate its git config");
        }
        _ => {
            let _ = child.kill().await;
            return Ok(Vec::new());
        }
    };
    if !status.success() || bytes.len() > 4 * 1024 * 1024 {
        if repo.is_some() {
            bail!("error: refusing to pull krew index: cannot enumerate its git config");
        }
        return Ok(Vec::new());
    }
    Ok(parse_git_config_list(&bytes))
}

/// Size cap for a krew index checkout (working tree + `.git`).
/// The real index is tens of MiB of YAML; a hostile or broken
/// index remote must not fill the disk during clone/pull. The
/// cap is enforced while git runs (polled), not just after: a
/// post-check would already have written the bytes.
pub(crate) const MAX_KREW_INDEX_BYTES: u64 = 512 * 1024 * 1024;

/// Total size of regular files under `dir`, not following
/// symlinks, stopping as soon as `cap` is exceeded (the return
/// value is then `> cap`, not the true total). Unreadable or
/// racing entries are skipped; git itself reports real errors.
pub(crate) fn dir_size_capped(dir: &std::path::Path, cap: u64) -> u64 {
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

pub(crate) async fn run_git(
    args: &[&str],
    watch_dir: &std::path::Path,
) -> Result<std::process::ExitStatus> {
    run_git_capped(args, watch_dir, MAX_KREW_INDEX_BYTES).await
}

/// Refuse any symlink under `.git`, plus `commondir` /
/// `objects/info/alternates` indirection: git writes FETCH_HEAD,
/// refs, objects, and the index through these paths, so a
/// planted link (config/index/HEAD were checked before; the
/// rest were not) redirects writes outside the index repo.
/// A plain clone's `.git` contains no symlinks.
pub(crate) fn check_git_dir_no_indirection(
    repo: &std::path::Path,
    git_dir: &std::path::Path,
) -> Result<()> {
    for name in ["commondir", "objects/info/alternates", "info/grafts"] {
        if std::fs::symlink_metadata(git_dir.join(name)).is_ok() {
            bail!(
                "error: refusing to pull krew index at {}: .git/{name} indirection is not allowed",
                repo.display()
            );
        }
    }
    let mut stack = vec![git_dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(children) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in children.flatten() {
            seen += 1;
            if seen > 1_000_000 {
                bail!(
                    "error: refusing to pull krew index at {}: .git has too many entries",
                    repo.display()
                );
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                bail!(
                    "error: refusing to pull krew index at {}: .git/{} is a symlink",
                    repo.display(),
                    entry
                        .path()
                        .strip_prefix(git_dir)
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Refuse skip-worktree / assume-unchanged index entries: pull
/// silently never updates those files, pinning a stale (possibly
/// planted) plugin manifest while reporting success.
pub(crate) async fn check_no_skip_worktree(
    repo: &std::path::Path,
    overrides: &[String],
) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(git_args_with(
        &["-C", &repo.to_string_lossy(), "ls-files", "-v", "-z"],
        overrides,
    ))
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);
    harden_git_env(&mut cmd);
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await?;
        Ok::<_, std::io::Error>(bytes)
    };
    let bytes = match tokio::time::timeout(std::time::Duration::from_secs(15), read).await {
        Ok(Ok(bytes)) if bytes.len() <= 16 * 1024 * 1024 => bytes,
        _ => {
            let _ = child.kill().await;
            bail!("error: refusing to pull krew index: cannot inspect its index entries");
        }
    };
    match tokio::time::timeout(std::time::Duration::from_secs(15), child.wait()).await {
        Ok(Ok(status)) if status.success() => {}
        _ => {
            let _ = child.kill().await;
            bail!("error: refusing to pull krew index: cannot inspect its index entries");
        }
    }
    // `ls-files -v` tags: 'S' = skip-worktree, lowercase =
    // assume-unchanged (e.g. 'h'); 'H' is the normal cached tag.
    if bytes
        .split(|b| *b == 0)
        .filter(|entry| entry.len() > 2)
        .any(|entry| entry[0] == b'S' || entry[0].is_ascii_lowercase())
    {
        bail!(
            "error: refusing to pull krew index at {}: skip-worktree/assume-unchanged entries pin stale files",
            repo.display()
        );
    }
    Ok(())
}

pub(crate) async fn run_git_capped(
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
    // A symlinked index dir, or a `.git` file/symlink pointing
    // at some other repo, would make pull operate on a repo
    // outside the index root. A real clone has a plain `.git`
    // directory; require exactly that for pulls.
    if std::fs::symlink_metadata(watch_dir)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
    {
        bail!(
            "error: refusing to clone/pull krew index through symlink {}",
            watch_dir.display()
        );
    }
    let repo = args
        .windows(2)
        .find(|pair| pair[0] == "-C")
        .map(|pair| std::path::PathBuf::from(pair[1]));
    if let Some(repo) = &repo {
        let git_dir = repo.join(".git");
        let plain_git_dir = std::fs::symlink_metadata(&git_dir)
            .map(|meta| meta.is_dir() && !meta.file_type().is_symlink())
            .unwrap_or(false);
        if !plain_git_dir {
            bail!(
                "error: refusing to pull krew index at {}: .git is not a plain directory",
                repo.display()
            );
        }
        check_git_dir_no_indirection(repo, &git_dir)?;
    }
    // Enumerate the effective config and neutralize every
    // named driver/helper it contains (see git_config_overrides).
    let entries = git_config_entries(repo.as_deref(), watch_dir.parent()).await?;
    let overrides = git_config_overrides(
        &entries,
        repo.is_some(),
        repo.as_deref()
            .map(|repo| repo.to_string_lossy().to_string())
            .as_deref(),
    )?;
    if let Some(repo) = &repo {
        check_no_skip_worktree(repo, &overrides).await?;
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(git_args_with(args, &overrides)).kill_on_drop(true);
    harden_git_env(&mut cmd);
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

pub(crate) use crate::fsutil::read_text_capped as read_text_capped_local;
