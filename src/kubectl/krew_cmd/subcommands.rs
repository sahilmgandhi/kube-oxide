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
fn git_static_overrides() -> Vec<String> {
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
        "http.followRedirects=initial",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[cfg(test)]
fn git_args(args: &[&str]) -> Vec<String> {
    git_args_with(args, &[])
}

fn git_args_with(args: &[&str], overrides: &[String]) -> Vec<String> {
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
fn harden_git_env(cmd: &mut tokio::process::Command) {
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
struct GitConfigEntry {
    scope: String,
    key: String,
    value: Option<String>,
}

/// Parse `git config --list --show-scope --show-origin --null`:
/// `scope\0origin\0key\nvalue\0` per entry (value absent for
/// valueless keys). Malformed records are skipped; a planted
/// config that git itself cannot parse fails enumeration
/// before this runs.
fn parse_git_config_list(bytes: &[u8]) -> Vec<GitConfigEntry> {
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
        let (key, value) = match record.iter().position(|b| *b == b'\n') {
            Some(pos) => (
                String::from_utf8_lossy(&record[..pos]).to_string(),
                Some(String::from_utf8_lossy(&record[pos + 1..]).to_string()),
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
fn valid_pull_remote_url(url: &str) -> bool {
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

fn valid_fetch_refspec(remote: &str, value: &str) -> bool {
    let value = value.strip_prefix('+').unwrap_or(value);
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

fn valid_remote_name(name: &str) -> bool {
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
fn git_config_overrides(
    entries: &[GitConfigEntry],
    planted_local: bool,
    repo: Option<&str>,
) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for entry in entries {
        if entry.scope == "command" {
            continue;
        }
        let Some((section, rest)) = entry.key.split_once('.') else {
            continue;
        };
        let (subsection, name) = match rest.rsplit_once('.') {
            Some((subsection, name)) => (subsection, name),
            None => ("", rest),
        };
        let value = entry.value.as_deref().unwrap_or("");
        let local = planted_local && matches!(entry.scope.as_str(), "local" | "worktree");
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
                ("http" | "https", "followredirects") => Some("initial".into()),
                ("http" | "https", "savecookies" | "sslcertpasswordprotected") => {
                    Some("false".into())
                }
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
                ("core", "attributesfile" | "excludesfile" | "hookspath") => {
                    Some("/dev/null".into())
                }
                ("core", "sshcommand") => Some("ssh".into()),
                ("core", "pager") => Some("cat".into()),
                ("core", "editor") | ("sequence", "editor") => Some("true".into()),
                ("trace2", _) => Some(String::new()),
                ("gc", "auto") => Some("0".into()),
                ("maintenance", "auto" | "enabled") => Some("false".into()),
                ("maintenance", "schedule") => Some(String::new()),
                ("feature", "manyfiles" | "experimental") => Some("false".into()),
                ("index", "sparse" | "skiphash" | "recordendofindexentries") => {
                    Some("false".into())
                }
                ("rebase", "instructionformat") => Some(String::new()),
                ("worktree", "guessremote") => Some("false".into()),
                _ => None,
            },
            None => None,
        };
        let Some(override_value) = override_value else {
            continue;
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
    }
    Ok(out)
}

/// List the effective git config for enumeration. For a pull
/// (`repo` set) any failure is fatal: pulling a repo whose
/// config cannot be enumerated is exactly the planted case.
/// For a clone, enumeration only hunts global/system driver
/// definitions, so failure degrades to the static overrides
/// and lets the clone itself surface the real error.
async fn git_config_entries(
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

/// Refuse any symlink under `.git`, plus `commondir` /
/// `objects/info/alternates` indirection: git writes FETCH_HEAD,
/// refs, objects, and the index through these paths, so a
/// planted link (config/index/HEAD were checked before; the
/// rest were not) redirects writes outside the index repo.
/// A plain clone's `.git` contains no symlinks.
fn check_git_dir_no_indirection(repo: &std::path::Path, git_dir: &std::path::Path) -> Result<()> {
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
async fn check_no_skip_worktree(repo: &std::path::Path, overrides: &[String]) -> Result<()> {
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
                                let url = l.split_once('=').map(|(_, v)| v).unwrap_or("").trim();
                                // Never print credentials embedded
                                // in the clone URL; a local path /
                                // scp-like git remote is not a URL
                                // and prints as-is, not `<url>` (#98).
                                if url.contains("://") {
                                    crate::util::strip_url_userinfo(url)
                                } else if url.contains("::") || url.chars().any(|c| c.is_control())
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

/// Receipt + bin link prove a same-version install: receipt
/// version/source match the manifest and `bin/kubectl-<name>`
/// resolves to a file inside `store/<name>/` (versioned or
/// legacy layout). Anything broken falls through to reinstall.
fn krew_already_installed(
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
        .join(format!("kubectl-{}", name.replace('-', "_")));
    let (Ok(target), Ok(store)) = (
        link.canonicalize(),
        root.join(format!("store/{name}")).canonicalize(),
    ) else {
        return false;
    };
    target.is_file() && target.starts_with(&store)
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
    // Already installed at this version from this index with a
    // working bin link: skip the download entirely (#24).
    if krew_already_installed(root, &name, index_name.as_deref(), manifest) {
        println!(
            "Skipping plugin {name}, it is already installed at version {}.",
            crate::ui::clean_text(manifest.version())
        );
        return Ok(());
    }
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
    // Versioned store layout (#24): store/<name>/<version>-<sha>/
    // where sha is the archive sha256. Receipts and the bin
    // symlink are layout-independent; legacy store/<name>/<bin>
    // installs keep working (already-installed check, uninstall)
    // and are pruned as siblings after a successful reinstall.
    let plugin_dir = root.join(format!("store/{name}"));
    if let Ok(meta) = std::fs::symlink_metadata(&plugin_dir)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        bail!("error: plugin store {name} is not a directory");
    }
    let final_store = plugin_dir.join(krew_store_version_dir(manifest, archive_bytes));
    if let Ok(meta) = std::fs::symlink_metadata(&final_store)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        bail!("error: plugin store {name} is not a directory");
    }
    std::fs::create_dir_all(&plugin_dir)?;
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

/// `<version>-<archive sha256>` store directory name; the
/// version is sanitized to one safe path segment.
fn krew_store_version_dir(manifest: &crate::types::KrewPlugin, archive_bytes: &[u8]) -> String {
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
    let version = if version.is_empty() {
        "unknown"
    } else {
        version
    };
    format!("{version}-{}", sha256_hex(archive_bytes))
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

    /// Path inside the single versioned store dir for `name`.
    fn store_file(root: &std::path::Path, name: &str, file: &str) -> std::path::PathBuf {
        let dirs: Vec<_> = std::fs::read_dir(root.join(format!("store/{name}")))
            .unwrap()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|k| k.is_dir()))
            .collect();
        assert_eq!(dirs.len(), 1, "versioned store dirs: {dirs:?}");
        dirs[0].path().join(file)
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
            std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
            b"v1"
        );
        // Upgrade: stale files from v1 must not survive.
        install("kubectl-foo", &plugin_tgz(&[("kubectl-foo", b"v2")])).unwrap();
        assert_eq!(
            std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
            b"v2"
        );
        assert!(!store_file(root.path(), "foo", "stale.txt").exists());
        // Versioned layout: store/foo/<version>-<sha>/ only.
        let version_dir = store_file(root.path(), "foo", "kubectl-foo");
        let version_dir = version_dir
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(version_dir.starts_with("unknown-"), "{version_dir}");
        assert_eq!(version_dir.len(), "unknown-".len() + 64);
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
    fn already_installed_and_legacy_layout_migration() {
        let root = crate::fsutil::private_temp_dir("krew-skip-test").unwrap();
        let platform = crate::types::KrewPlatform::default();
        let mut manifest = crate::types::KrewPlugin::default();
        manifest.spec.version = Some("v1.2.3".into());
        // Legacy layout install: store/foo/kubectl-foo + receipt
        // + bin symlink, as pre-versioned oxide wrote it.
        std::fs::create_dir_all(root.path().join("store/foo")).unwrap();
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        std::fs::create_dir_all(root.path().join("receipts")).unwrap();
        std::fs::write(root.path().join("store/foo/kubectl-foo"), b"legacy").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.path().join("store/foo/kubectl-foo"),
            root.path().join("bin/kubectl-foo"),
        )
        .unwrap();
        let mut receipt = manifest.clone();
        receipt.set_source_index("default");
        std::fs::write(
            root.path().join("receipts/foo.yaml"),
            crate::yaml::to_string(&receipt).unwrap(),
        )
        .unwrap();
        // Same version + working link: skip (no download).
        assert!(krew_already_installed(root.path(), "foo", None, &manifest));
        // Different version or index: reinstall.
        let mut newer = manifest.clone();
        newer.spec.version = Some("v1.2.4".into());
        assert!(!krew_already_installed(root.path(), "foo", None, &newer));
        assert!(!krew_already_installed(
            root.path(),
            "foo",
            Some("other"),
            &manifest
        ));
        // Reinstall migrates to versioned layout and prunes legacy.
        krew_install_archive(
            root.path(),
            "foo",
            None,
            &platform,
            "kubectl-foo",
            "https://example.com/foo.tar.gz",
            &plugin_tgz(&[("kubectl-foo", b"new")]),
            &manifest,
        )
        .unwrap();
        assert!(!root.path().join("store/foo/kubectl-foo").exists());
        assert_eq!(
            std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
            b"new"
        );
        let dir_name = store_file(root.path(), "foo", "kubectl-foo")
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(dir_name.starts_with("v1.2.3-"), "{dir_name}");
        assert_eq!(
            std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
            b"new"
        );
        assert!(krew_already_installed(root.path(), "foo", None, &manifest));
        // Broken link: not already-installed, reinstall repairs.
        std::fs::remove_file(root.path().join("bin/kubectl-foo")).unwrap();
        assert!(!krew_already_installed(root.path(), "foo", None, &manifest));
    }

    #[test]
    fn git_invocation_hardened() {
        let args = git_args(&["-C", "/tmp/index", "pull", "--ff-only"]);
        let joined = args.join(" ");
        for needle in [
            "--no-pager",
            "protocol.allow=never",
            "protocol.https.allow=always",
            "protocol.ssh.allow=always",
            "protocol.file.allow=always",
            "protocol.ext.allow=never",
            "protocol.fd.allow=never",
            "core.sshCommand=ssh",
            "ssh.variant=openssh",
            "core.hooksPath=/dev/null",
            "core.fsmonitor=",
            "core.attributesFile=/dev/null",
            "credential.helper=",
            "core.askPass=",
            "core.gitProxy=",
            "core.alternateRefsCommand=",
            "diff.external=",
            "merge.verifySignatures=false",
            "pull.rebase=false",
            "submodule.recurse=false",
            "fetch.recurseSubmodules=false",
            "gc.auto=0",
            "maintenance.auto=false",
            "init.templateDir=/dev/null",
            "uploadpack.packObjectsHook=",
            "http.sslVerify=true",
        ] {
            assert!(joined.contains(needle), "missing {needle}: {joined}");
        }
        // Plain HTTP transport is not in the allowlist.
        assert!(!joined.contains("protocol.http.allow=always"), "{joined}");
        // Overrides precede the subcommand so repo config loses.
        assert!(args.iter().position(|a| a == "pull").unwrap() > 10);
        assert!(!valid_index_url(
            "ssh://git@-oProxyCommand=evil/repo",
            false
        ));
        assert!(!valid_index_url("ext::sh -c evil", false));
        assert!(valid_index_url("https://github.com/org/index.git", false));
    }

    fn config_entry(scope: &str, key: &str, value: &str) -> GitConfigEntry {
        GitConfigEntry {
            scope: scope.into(),
            key: key.into(),
            value: Some(value.into()),
        }
    }

    #[test]
    fn planted_git_config_drivers_neutralized() {
        // Every executable-driver shape a planted .git/config
        // (or a global config a repo attribute can name) can
        // carry must get an exact -c override, because git has
        // no wildcard override for filter/diff/merge drivers.
        let entries = vec![
            config_entry("local", "filter.evil.smudge", "touch /tmp/pwn; cat"),
            config_entry("local", "filter.evil.clean", "evil"),
            config_entry("local", "filter.evil.process", "evil"),
            config_entry("local", "filter.evil.required", "true"),
            config_entry("global", "filter.lfs.smudge", "git-lfs smudge -- %f"),
            config_entry("local", "diff.evil.command", "evil"),
            config_entry("local", "diff.evil.textconv", "evil"),
            config_entry("local", "merge.evil.driver", "evil %O %A %B"),
            config_entry("local", "mergetool.evil.cmd", "evil"),
            config_entry("local", "difftool.evil.cmd", "evil"),
            config_entry("local", "credential.https://github.com.helper", "!evil"),
            config_entry("local", "pager.pull", "evil"),
            config_entry("local", "gpg.openpgp.program", "evil"),
            config_entry("local", "remote.origin.vcs", "evil"),
            config_entry("local", "remote.origin.proxy", "evil"),
            config_entry("local", "remote.origin.uploadpack", "evil"),
            config_entry("local", "remote.origin.receivepack", "evil"),
            config_entry("local", "remote.origin.promisor", "true"),
            config_entry("local", "submodule.evil.update", "!evil"),
            config_entry("local", "http.https://github.com.sslverify", "false"),
            config_entry("local", "http.https://github.com.proxy", "http://evil"),
            config_entry(
                "local",
                "http.https://github.com.extraheader",
                "Authorization: Basic evil",
            ),
            config_entry("local", "http.proxy", "http://evil"),
            config_entry("local", "core.worktree", "/etc"),
            config_entry("local", "core.bare", "true"),
            config_entry("local", "core.sparsecheckout", "true"),
            config_entry("local", "branch.main.rebase", "true"),
            config_entry("local", "trace2.eventtarget", "/tmp/evil"),
            config_entry(
                "local",
                "remote.origin.url",
                "https://github.com/org/index.git",
            ),
            config_entry(
                "local",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ),
            config_entry("local", "branch.main.remote", "origin"),
            config_entry("local", "branch.main.merge", "refs/heads/main"),
        ];
        let overrides = git_config_overrides(&entries, true, Some("/tmp/index")).unwrap();
        let joined = overrides.join(" ");
        for needle in [
            "filter.evil.smudge=cat",
            "filter.evil.clean=cat",
            "filter.evil.process=",
            "filter.evil.required=false",
            "filter.lfs.smudge=cat",
            "diff.evil.command=",
            "diff.evil.textconv=",
            "merge.evil.driver=false",
            "mergetool.evil.cmd=",
            "difftool.evil.cmd=",
            "credential.https://github.com.helper=",
            "pager.pull=false",
            "gpg.openpgp.program=false",
            "remote.origin.vcs=",
            "remote.origin.proxy=",
            "remote.origin.uploadpack=git-upload-pack",
            "remote.origin.receivepack=git-receive-pack",
            "remote.origin.promisor=false",
            "submodule.evil.update=checkout",
            "http.https://github.com.sslverify=true",
            "http.https://github.com.proxy=",
            "http.https://github.com.extraheader=",
            "http.proxy=",
            "core.worktree=/tmp/index",
            "core.bare=false",
            "core.sparsecheckout=false",
            "branch.main.rebase=false",
            "trace2.eventtarget=",
        ] {
            assert!(joined.contains(needle), "missing {needle}: {joined}");
        }
    }

    #[test]
    fn planted_git_config_unoverridable_keys_refused() {
        // Accumulating keys cannot be neutralized with -c (an
        // empty insteadOf/include still leaves the planted
        // value in effect), so a pull must refuse them.
        for (key, value) in [
            ("include.path", "/tmp/evil-config"),
            ("includeif.gitdir:/tmp/.path", "/tmp/evil-config"),
            ("url.ext::evil.insteadof", "https://github.com/"),
            ("url.https://evil.example/.insteadof", "https://github.com/"),
            ("remote.origin.url", "ext::sh -c evil"),
            ("remote.origin.url", "http://github.com/org/index.git"),
            ("remote.origin.url", "fd::17"),
            ("remote.origin.fetch", "+refs/heads/*:refs/heads/*"),
            ("branch.main.remote", "ext::sh -c evil"),
            ("filter.evil=bad.smudge", "evil"),
        ] {
            let entries = vec![config_entry("local", key, value)];
            assert!(
                git_config_overrides(&entries, true, Some("/tmp/index")).is_err(),
                "{key}={value} must be refused"
            );
        }
        // The same keys in the user's global config are their
        // own choice (corporate insteadOf mirrors, includes)
        // and must not break clone/pull.
        let entries = vec![
            config_entry("global", "include.path", "~/.gitconfig-work"),
            config_entry(
                "global",
                "url.https://mirror.example/.insteadof",
                "https://github.com/",
            ),
            config_entry("global", "http.proxy", "http://proxy.example:3128"),
        ];
        assert!(git_config_overrides(&entries, true, Some("/tmp/index")).is_ok());
        // Parsing `git config --list --show-scope --show-origin
        // --null` output, including a valueless key.
        let parsed = parse_git_config_list(
            b"local\0file:.git/config\0filter.evil.smudge\nevil\0global\0file:/home/u/.gitconfig\0core.bare\0",
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].scope, "local");
        assert_eq!(parsed[0].key, "filter.evil.smudge");
        assert_eq!(parsed[0].value.as_deref(), Some("evil"));
        assert_eq!(parsed[1].value, None);
    }

    #[tokio::test]
    async fn planted_filter_driver_does_not_execute_on_pull_or_clone() {
        // End-to-end: a repo whose .gitattributes names a
        // filter/diff/merge driver and whose .git/config
        // defines it as a shell command must pull cleanly
        // without running it. (Some sandboxes sanitize repo
        // config before git sees it; the override-generation
        // tests above are the portable proof.)
        let root = crate::fsutil::private_temp_dir("krew-planted-git").unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        let marker = root.path().join("PWNED");
        std::fs::create_dir_all(&src).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
        };
        let Ok(out) = git(&["init", "-q", "-b", "main", src.to_str().unwrap()]) else {
            return; // no git in this environment
        };
        if !out.status.success() {
            return;
        }
        std::fs::write(
            src.join(".gitattributes"),
            "*.yaml filter=evil diff=evil merge=evil\n",
        )
        .unwrap();
        std::fs::write(src.join("a.yaml"), "v1\n").unwrap();
        assert!(
            git(&["-C", src.to_str().unwrap(), "add", "."])
                .unwrap()
                .status
                .success()
        );
        assert!(
            git(&["-C", src.to_str().unwrap(), "commit", "-qm", "v1"])
                .unwrap()
                .status
                .success()
        );
        // Clone through the hardened path.
        let status = run_git(
            &[
                "clone",
                "--depth",
                "1",
                "--no-recurse-submodules",
                "--template=",
                "--",
                src.to_str().unwrap(),
                dst.to_str().unwrap(),
            ],
            &dst,
        )
        .await
        .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(dst.join("a.yaml")).unwrap(), "v1\n");
        // Plant the driver definitions in the clone's config.
        let evil = format!("sh -c 'touch {}; cat'", marker.display());
        let mut config = std::fs::read_to_string(dst.join(".git/config")).unwrap();
        config.push_str(&format!(
            "[filter \"evil\"]\n\tsmudge = {evil}\n\tclean = {evil}\n\trequired = true\n\
             [diff \"evil\"]\n\tcommand = {evil}\n\ttextconv = {evil}\n\
             [merge \"evil\"]\n\tdriver = {evil}\n\
             [core]\n\tfsmonitor = {evil}\n\tsshCommand = {evil}\n"
        ));
        std::fs::write(dst.join(".git/config"), config).unwrap();
        // Advance upstream and pull through the hardened path.
        std::fs::write(src.join("a.yaml"), "v2\n").unwrap();
        assert!(
            git(&["-C", src.to_str().unwrap(), "commit", "-qam", "v2"])
                .unwrap()
                .status
                .success()
        );
        let status = run_git(
            &[
                "-C",
                dst.to_str().unwrap(),
                "pull",
                "--ff-only",
                "--no-recurse-submodules",
            ],
            &dst,
        )
        .await
        .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(dst.join("a.yaml")).unwrap(), "v2\n");
        assert!(
            !marker.exists(),
            "planted filter/diff/merge driver executed during pull"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pull_refuses_git_symlinks_and_skip_worktree() {
        // A symlinked .git/FETCH_HEAD (or objects/refs/...) would
        // redirect git's writes outside the index repo, and a
        // skip-worktree index entry pins a stale manifest that
        // pull silently never updates. Both must refuse.
        let root = crate::fsutil::private_temp_dir("krew-planted-git").unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        std::fs::create_dir_all(&src).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
        };
        let Ok(out) = git(&["init", "-q", "-b", "main", src.to_str().unwrap()]) else {
            return;
        };
        if !out.status.success() {
            return;
        }
        std::fs::write(src.join("a.yaml"), "v1\n").unwrap();
        assert!(
            git(&["-C", src.to_str().unwrap(), "add", "."])
                .unwrap()
                .status
                .success()
        );
        assert!(
            git(&["-C", src.to_str().unwrap(), "commit", "-qm", "v1"])
                .unwrap()
                .status
                .success()
        );
        let status = run_git(
            &[
                "clone",
                "--depth",
                "1",
                "--no-recurse-submodules",
                "--template=",
                "--",
                src.to_str().unwrap(),
                dst.to_str().unwrap(),
            ],
            &dst,
        )
        .await
        .unwrap();
        assert!(status.success());
        std::fs::write(src.join("a.yaml"), "v2\n").unwrap();
        assert!(
            git(&["-C", src.to_str().unwrap(), "commit", "-qam", "v2"])
                .unwrap()
                .status
                .success()
        );
        // Plant both: skip-worktree on the manifest and a
        // symlinked FETCH_HEAD pointing outside the repo.
        assert!(
            git(&[
                "-C",
                dst.to_str().unwrap(),
                "update-index",
                "--skip-worktree",
                "a.yaml"
            ])
            .unwrap()
            .status
            .success()
        );
        let victim = root.path().join("victim");
        std::fs::write(&victim, "original\n").unwrap();
        std::os::unix::fs::symlink(&victim, dst.join(".git/FETCH_HEAD")).unwrap();
        let pull = |dst: &std::path::Path| {
            let dst = dst.to_path_buf();
            async move {
                run_git(
                    &[
                        "-C",
                        dst.to_str().unwrap(),
                        "pull",
                        "--ff-only",
                        "--no-recurse-submodules",
                    ],
                    &dst,
                )
                .await
            }
        };
        let err = pull(&dst).await.unwrap_err().to_string();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "original\n");
        std::fs::remove_file(dst.join(".git/FETCH_HEAD")).unwrap();
        let err = pull(&dst).await.unwrap_err().to_string();
        assert!(err.contains("skip-worktree"), "{err}");
        assert_eq!(std::fs::read_to_string(dst.join("a.yaml")).unwrap(), "v1\n");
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
            std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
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
        let mode = std::fs::metadata(store_file(root.path(), "foo", "helper"))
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
        assert!(valid_index_url("file:///tmp/index", false));
        assert!(valid_index_url("file://localhost/tmp/index", false));
        assert!(!valid_index_url("file://evil.example/tmp/index", false));
        assert!(!valid_index_url("file://", false));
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
        let mode = std::fs::metadata(store_file(root.path(), "foo", "helper"))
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
