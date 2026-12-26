use super::*;

/// In-memory exec stdout cap. The only in-memory caller is the
/// `cp` upload path, whose remote command prints nothing; a pod
/// streaming unbounded stdout must not OOM the client.
pub(crate) const MAX_EXEC_COLLECT_BYTES: u64 = 64 * 1024 * 1024;
/// `cp` download cap. The tarball streams to a temp file (no
/// memory blow-up), but a hostile/broken pod still must not fill
/// the disk without bound.
pub(crate) const MAX_CP_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// `cp` upload cap. The tarball streams through a temp file
/// (bounded memory), but staging it must not fill the disk
/// without bound either.
pub(crate) const MAX_CP_UPLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// Exec stderr kept for error reporting; the rest is drained and
/// discarded so the pod never blocks on a full stderr pipe.
pub(crate) const MAX_EXEC_STDERR_BYTES: usize = 1024 * 1024;

/// Read at most `max` bytes; exceeding the cap is a clear error,
/// never an unbounded buffer.
pub(crate) async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max: u64,
    what: &str,
) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut data = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok(data);
        }
        if data.len() as u64 + n as u64 > max {
            bail!("error: {what} exceeds {max} byte cap; aborting");
        }
        data.extend_from_slice(&chunk[..n]);
    }
}

/// Stream at most `max` bytes to `writer`; exceeding the cap is
/// a clear error. Returns bytes written.
pub(crate) async fn copy_capped<
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
>(
    reader: &mut R,
    writer: &mut W,
    max: u64,
    what: &str,
) -> Result<u64> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut written: u64 = 0;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            writer.flush().await?;
            return Ok(written);
        }
        if written + n as u64 > max {
            bail!("error: {what} exceeds {max} byte cap; aborting");
        }
        writer.write_all(&chunk[..n]).await?;
        written += n as u64;
    }
}

/// Read to EOF keeping only the first `max` bytes (plus a
/// truncation marker), draining the rest.
pub(crate) async fn read_truncating<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut data = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let keep = max.saturating_sub(data.len()).min(n);
                data.extend_from_slice(&chunk[..keep]);
                truncated |= keep < n;
            }
        }
    }
    if truncated {
        data.extend_from_slice(b"\n[stderr truncated]");
    }
    data
}

pub(crate) enum ExecSink {
    Memory,
    File(tokio::fs::File),
}

pub(crate) enum ExecInput {
    Empty,
    /// Streamed to stdin in bounded chunks, never buffered whole.
    File(tokio::fs::File),
}

/// Run exec, streaming `input` to stdin, collecting
/// stderr/status and stdout into `sink` under a hard
/// `max_stdout` cap.
/// Returns (stdout bytes in memory — empty for `File`, total
/// stdout bytes, exit_code, stderr).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn exec_sink(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<&str>,
    command: &[String],
    input: ExecInput,
    sink: ExecSink,
    max_stdout: u64,
) -> Result<(Vec<u8>, u64, i32, String)> {
    use tokio::io::AsyncWriteExt;
    let mut attached = client
        .exec_command(ns, pod, container, command, false)
        .await?;
    let status = attached.take_status();
    let mut stdin = attached.stdin();
    let mut stdout = attached.stdout();
    let mut stderr = attached.stderr();
    let write_task = tokio::spawn(async move {
        if let Some(mut s) = stdin.take() {
            if let ExecInput::File(mut file) = input {
                // Stdin write errors are not surfaced directly: a
                // remote command that exits early (tar refusing
                // the archive) breaks the pipe, and its exit code
                // + stderr are the useful error.
                let _ = copy_capped(&mut file, &mut s, MAX_CP_UPLOAD_BYTES, "cp upload").await;
            }
            let _ = s.flush().await;
            // Dropping does not close stdin in kube-rs; shutdown is EOF.
            let _ = s.shutdown().await;
        }
    });
    let out_task = tokio::spawn(async move {
        let Some(mut out) = stdout.take() else {
            return Ok((Vec::new(), 0));
        };
        match sink {
            ExecSink::Memory => {
                let data = read_capped(&mut out, max_stdout, "exec stdout").await?;
                let bytes = data.len() as u64;
                Ok((data, bytes))
            }
            ExecSink::File(mut file) => {
                let bytes = copy_capped(&mut out, &mut file, max_stdout, "cp download").await?;
                Ok((Vec::new(), bytes))
            }
        }
    });
    let err_task = tokio::spawn(async move {
        match stderr.take() {
            Some(mut err) => read_truncating(&mut err, MAX_EXEC_STDERR_BYTES).await,
            None => Vec::new(),
        }
    });
    let (data, bytes) = match out_task.await {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            // Cap exceeded / IO error: stop feeding and draining,
            // drop the exec stream, surface the error. Exit code
            // is meaningless once we abort the transfer.
            write_task.abort();
            err_task.abort();
            drop(attached);
            return Err(e);
        }
        Err(e) => {
            write_task.abort();
            err_task.abort();
            drop(attached);
            return Err(anyhow::anyhow!("error: exec stdout task: {e}"));
        }
    };
    let err = err_task.await.unwrap_or_default();
    let _ = write_task.await;
    let mut code = 0;
    if let Some(status) = status
        && let Some(status) = status.await
        && status.status.as_deref() == Some("Failure")
    {
        code = status_exit_code(&status).unwrap_or(1);
    }
    Ok((data, bytes, code, String::from_utf8_lossy(&err).to_string()))
}

/// Run exec, streaming `file` to stdin in bounded chunks,
/// collecting stdout (capped at `MAX_EXEC_COLLECT_BYTES`),
/// stderr and status. Returns (exit_code, stderr).
pub(crate) async fn exec_from_file(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<&str>,
    command: &[String],
    file: tokio::fs::File,
) -> Result<(i32, String)> {
    let (_, _, code, err) = exec_sink(
        client,
        ns,
        pod,
        container,
        command,
        ExecInput::File(file),
        ExecSink::Memory,
        MAX_EXEC_COLLECT_BYTES,
    )
    .await?;
    Ok((code, err))
}

/// Run exec streaming stdout to `file` (capped at
/// `MAX_CP_DOWNLOAD_BYTES`) instead of buffering it in memory.
/// Returns (bytes written, exit_code, stderr).
pub(crate) async fn exec_to_file(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<&str>,
    command: &[String],
    file: tokio::fs::File,
) -> Result<(u64, i32, String)> {
    let (_, bytes, code, err) = exec_sink(
        client,
        ns,
        pod,
        container,
        command,
        ExecInput::Empty,
        ExecSink::File(file),
        MAX_CP_DOWNLOAD_BYTES,
    )
    .await?;
    Ok((bytes, code, err))
}

/// Run exec with no stdin, collecting stdout (capped).
/// Returns (exit_code, stdout, stderr).
pub(crate) async fn exec_collect(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<&str>,
    command: &[String],
) -> Result<(i32, Vec<u8>, String)> {
    let (data, _, code, err) = exec_sink(
        client,
        ns,
        pod,
        container,
        command,
        ExecInput::Empty,
        ExecSink::Memory,
        MAX_EXEC_COLLECT_BYTES,
    )
    .await?;
    Ok((code, data, err))
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Parse a `pod:path` / `ns/pod:path` cp operand. A local path
/// with a colon only counts as remote if the part before ':' has
/// no '.' or '/' beyond ns/pod (so ./a:b and file.txt:x stay
/// local-ish; kubectl uses the same heuristic).
pub(crate) fn parse_cp_remote(s: &str, default_ns: &str) -> Option<(String, String, String)> {
    let (left, path) = s.split_once(':')?;
    if left.is_empty() || left.starts_with('.') || left.starts_with('/') {
        return None;
    }
    match left.split_once('/') {
        Some((ns, pod)) if !pod.contains('/') && !ns.is_empty() && !pod.is_empty() => {
            Some((ns.into(), pod.into(), path.into()))
        }
        Some(_) => None,
        None => Some((default_ns.into(), left.into(), path.into())),
    }
}

/// Remote directory + final name for an upload: `pod:/` and
/// `pod:/tmp/` keep the local basename inside that directory;
/// `pod:/tmp/name` renames to `name`. Empty/dot destinations are
/// errors, not a silent `mv` into the parent.
pub(crate) fn cp_upload_target(remote_path: &str, base: &str) -> Result<(String, String)> {
    if remote_path.is_empty() {
        bail!("error: invalid remote path {remote_path}");
    }
    if remote_path.ends_with('/') {
        let dir = remote_path.trim_end_matches('/');
        return Ok((
            if dir.is_empty() {
                "/".into()
            } else {
                dir.into()
            },
            base.into(),
        ));
    }
    let dest_name = remote_path.rsplit('/').next().unwrap_or("");
    if dest_name.is_empty() || dest_name == "." || dest_name == ".." {
        bail!("error: invalid remote path {remote_path}");
    }
    let dir = match remote_path.rsplit_once('/') {
        Some((p, _)) if !p.is_empty() => p.to_string(),
        Some(_) => "/".to_string(),
        None => ".".to_string(),
    };
    Ok((dir, dest_name.to_string()))
}

/// Sync writer that refuses to pass more than `max` bytes: the
/// `cp` upload tarball streams through a temp file, and staging
/// it must not fill the disk without bound.
pub(crate) struct CappedWriter<W: std::io::Write> {
    pub(crate) inner: W,
    pub(crate) written: u64,
    pub(crate) max: u64,
}

impl<W: std::io::Write> std::io::Write for CappedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written + buf.len() as u64 > self.max {
            return Err(std::io::Error::other(format!(
                "error: cp upload exceeds {} byte cap; aborting",
                self.max
            )));
        }
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Stream the `cp` upload tarball for `parent`/`base` to
/// `writer` under a hard `max` byte cap; returns bytes written.
/// Memory stays bounded regardless of source size: the tar
/// builder copies file contents in chunks. Symlinks are stored
/// as symlinks, never followed (`follow_symlinks(false)`), and
/// member modes pass through exactly as the in-memory builder
/// produced them.
#[cfg(test)]
pub(crate) fn build_cp_upload_tar<W: std::io::Write>(
    parent: &str,
    base: &str,
    writer: W,
    max: u64,
) -> Result<u64> {
    build_cp_upload_tar_as(parent, base, base, writer, max)
}

/// Like `build_cp_upload_tar`, but the archive member is named
/// `dest_name` (#144): renaming uploads rewrite the tar header
/// client-side instead of extract-then-mv in the container.
pub(crate) fn build_cp_upload_tar_as<W: std::io::Write>(
    parent: &str,
    base: &str,
    dest_name: &str,
    writer: W,
    max: u64,
) -> Result<u64> {
    use std::io::Write;
    let capped = CappedWriter {
        inner: writer,
        written: 0,
        max,
    };
    let mut builder = tar::Builder::new(capped);
    builder.follow_symlinks(false);
    let full = std::path::Path::new(parent).join(base);
    if full.is_dir() {
        builder.append_dir_all(dest_name, &full)?;
    } else {
        builder.append_path_with_name(&full, dest_name)?;
    }
    builder.finish()?;
    let mut capped = builder.into_inner()?;
    capped.flush()?;
    Ok(capped.written)
}

/// Stage the `cp` upload tarball in `dir` (a private temp dir
/// owned by the caller, removed on drop — including on error,
/// so a failed staging or transfer leaves nothing behind) and
/// return the archive path. Building the whole archive before
/// exec starts preserves the old in-memory error behavior: a
/// local read/cap failure aborts before anything reaches the
/// pod, never a partial remote extraction.
#[cfg(test)]
pub(crate) fn stage_cp_upload_tar(
    dir: &std::path::Path,
    parent: &str,
    base: &str,
    max: u64,
) -> Result<std::path::PathBuf> {
    stage_cp_upload_tar_as(dir, parent, base, base, max)
}

pub(crate) fn stage_cp_upload_tar_as(
    dir: &std::path::Path,
    parent: &str,
    base: &str,
    dest_name: &str,
    max: u64,
) -> Result<std::path::PathBuf> {
    let archive_path = dir.join("upload.tar");
    let archive_file = crate::fsutil::create_file_no_follow(&archive_path)?;
    let writer = std::io::BufWriter::with_capacity(64 * 1024, archive_file);
    build_cp_upload_tar_as(parent, base, dest_name, writer, max)?;
    Ok(archive_path)
}

/// Upload extract command (#144): direct `tar -xmf - -C dir`,
/// no sh/mktemp/mv, so non-root/read-only-parent and minimal
/// containers work when the destination dir is writable.
pub(crate) fn cp_upload_command(remote_dir: &str) -> Vec<String> {
    vec![
        "tar".into(),
        "-xmf".into(),
        "-".into(),
        "-C".into(),
        remote_dir.into(),
    ]
}

/// Resolve upload destination after the `test -d` probe:
/// an existing remote directory (with or without trailing
/// `/`) receives the local basename inside it.
pub(crate) fn cp_upload_resolved(
    remote_path: &str,
    base: &str,
    remote_is_dir: bool,
) -> Result<(String, String)> {
    if remote_is_dir {
        let dir = remote_path.trim_end_matches('/');
        return Ok((
            if dir.is_empty() {
                "/".into()
            } else {
                dir.into()
            },
            base.into(),
        ));
    }
    if remote_path.ends_with('/') {
        bail!("error: remote destination directory {remote_path} does not exist");
    }
    cp_upload_target(remote_path, base)
}

/// Download source split, honoring a trailing `/.` (contents
/// of the directory). Returns (parent, base, contents_only).
pub(crate) fn cp_download_source(remote_path: &str) -> Result<(String, String, bool)> {
    let mut path = remote_path;
    let mut contents_only = false;
    if let Some(stripped) = path.strip_suffix("/.") {
        contents_only = true;
        path = if stripped.is_empty() { "/" } else { stripped };
    } else if path == "." {
        contents_only = true;
        path = ".";
    }
    if contents_only {
        // Tar `.` from inside the directory: members are
        // ./file, ./sub/... with no leading dir name.
        return Ok((path.to_string(), ".".into(), true));
    }
    let trimmed = path.trim_end_matches('/');
    let (parent, base): (String, String) = match trimmed.rsplit_once('/') {
        Some((p, b)) if !b.is_empty() => {
            (if p.is_empty() { "/".into() } else { p.into() }, b.into())
        }
        _ => (".".into(), trimmed.into()),
    };
    if base == ".." || base == "." || base.is_empty() {
        bail!("error: invalid remote path {remote_path}");
    }
    Ok((parent, base, false))
}

pub(crate) async fn cmd_cp(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Cp(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    if positional.len() != 2 {
        bail!("error: You must specify source and destination.");
    }
    let container = args.container.clone();
    let (src, dst) = (&positional[0], &positional[1]);
    let default_ns = effective_namespace(opts, &client);
    let src_remote = parse_cp_remote(src, default_ns);
    let dst_remote = parse_cp_remote(dst, default_ns);
    if src_remote.is_some() && dst_remote.is_some() {
        bail!("error: one of source/destination must be a local path");
    }
    if cp_download(opts, &client, container.clone(), dst, src_remote).await? {
        return Ok(());
    }
    if cp_upload(opts, &client, container.clone(), src, dst_remote).await? {
        return Ok(());
    }
    bail!("error: one of source/destination must be pod:path");
}

async fn cp_download(
    _opts: &GlobalOpts,
    client: &KubeClient,
    container: Option<String>,
    dst: &str,
    src_remote: Option<(String, String, String)>,
) -> Result<bool> {
    if let Some((ns, pod, remote_path)) = src_remote {
        // Download: tar the basename from its parent so members are
        // relative (real-remote.txt, rdir/sub/f.txt), like kubectl.
        let container = default_container(client, &ns, &pod, container.clone()).await?;
        let (parent, base, contents_only) = cp_download_source(&remote_path)?;
        let command = vec![
            "tar".into(),
            "cf".into(),
            "-".into(),
            "-C".into(),
            parent,
            "--".into(),
            base.clone(),
        ];
        // Stream the tarball to a private temp file instead of
        // buffering it in memory: a large (or hostile) download
        // must not OOM the client. Separate dir from the
        // extraction dir so a remote basename can never collide
        // with the archive file itself.
        let archive_guard = crate::fsutil::private_temp_dir("kube-oxide-cp-archive")?;
        let archive_path = archive_guard.path().join("download.tar");
        let archive_file = crate::fsutil::create_file_no_follow(&archive_path)?;
        let (bytes, code, err) = exec_to_file(
            client,
            &ns,
            &pod,
            container.as_deref(),
            &command,
            tokio::fs::File::from_std(archive_file),
        )
        .await?;
        if code != 0 || bytes == 0 {
            bail!(
                "error: {}",
                if err.trim().is_empty() {
                    format!("tar: {remote_path}: not found in container")
                } else {
                    err.trim().to_string()
                }
            );
        }
        // Extract to a temp dir, validating members, then move into place.
        let tmp_guard = crate::fsutil::private_temp_dir("kube-oxide-cp")?;
        let tmp = tmp_guard.path().to_path_buf();
        {
            let archive_path = archive_path.clone();
            let tmp = tmp.clone();
            let base = base.clone();
            tokio::task::spawn_blocking(move || {
                extract_cp_tar(std::fs::File::open(&archive_path)?, &tmp, &base)
            })
            .await
            .map_err(|e| anyhow::anyhow!("error: cp extract task: {e}"))??;
        }
        drop(archive_guard);
        let extracted = if contents_only {
            tmp.clone()
        } else {
            tmp.join(&base)
        };
        if !extracted.exists() {
            bail!("error: {remote_path} not found in container");
        }
        // `-` destination: file contents to stdout (#144).
        if dst == "-" {
            if extracted.is_dir() && !contents_only {
                bail!("error: cannot copy a directory to stdout");
            }
            if contents_only {
                bail!("error: cannot copy directory contents to stdout");
            }
            use std::io::Write;
            let bytes = std::fs::read(&extracted)?;
            std::io::stdout().write_all(&bytes)?;
            drop(tmp_guard);
            return Ok(true);
        }
        let dst_path = std::path::Path::new(dst);
        if contents_only {
            // Merge contents into the destination directory.
            std::fs::create_dir_all(dst_path)?;
            copy_dir(&extracted, dst_path)?;
            drop(tmp_guard);
            return Ok(true);
        }
        let target = if dst_path.is_dir() || dst.ends_with('/') {
            std::fs::create_dir_all(dst_path)?;
            dst_path.join(&base)
        } else {
            if let Some(parent) = dst_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            dst_path.to_path_buf()
        };
        place_cp_download(&extracted, &target)?;
        drop(tmp_guard);
        // Upstream kubectl cp is silent on stdout (#144).
        return Ok(true);
    }
    Ok(false)
}

async fn cp_upload(
    _opts: &GlobalOpts,
    client: &KubeClient,
    container: Option<String>,
    src: &str,
    dst_remote: Option<(String, String, String)>,
) -> Result<bool> {
    if let Some((ns, pod, remote_path)) = dst_remote {
        let container = default_container(client, &ns, &pod, container.clone()).await?;
        // Probe whether the destination is an existing remote
        // directory (#144), like upstream `test -d`: uploading
        // to `pod:/tmp` must land inside /tmp, not mktemp in /.
        let probe = vec!["test".into(), "-d".into(), remote_path.clone()];
        let (probe_code, _, _) =
            exec_collect(client, &ns, &pod, container.as_deref(), &probe).await?;
        let remote_is_dir = probe_code == 0;
        // Stage source in a private temp dir (stdin `-` too).
        let stage_guard = crate::fsutil::private_temp_dir("kube-oxide-cp-src")?;
        let (parent, base) = if src == "-" {
            // stdin upload: name it after the destination.
            let dest_base = remote_path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty() && *n != "." && *n != "..")
                .unwrap_or("stdin")
                .to_string();
            let base = if remote_is_dir {
                "stdin".to_string()
            } else {
                dest_base
            };
            let staged = stage_guard.path().join(&base);
            let mut file =
                tokio::fs::File::from_std(crate::fsutil::create_file_no_follow(&staged)?);
            let mut stdin = tokio::io::stdin();
            copy_capped(&mut stdin, &mut file, MAX_CP_UPLOAD_BYTES, "cp upload").await?;
            drop(file);
            (stage_guard.path().to_string_lossy().to_string(), base)
        } else {
            let src_path = std::path::Path::new(src);
            if !src_path.exists() {
                bail!("error: {src}: no such file or directory");
            }
            let base = src_path
                .file_name()
                .ok_or_else(|| anyhow::anyhow!("error: invalid source path {src}"))?
                .to_string_lossy()
                .to_string();
            let parent = src_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| ".".into());
            (parent, base)
        };
        let (remote_dir, dest_name) = cp_upload_resolved(&remote_path, &base, remote_is_dir)?;
        let archive_guard = crate::fsutil::private_temp_dir("kube-oxide-cp-upload")?;
        let archive_path = {
            let dir = archive_guard.path().to_path_buf();
            let parent = parent.clone();
            let base = base.clone();
            let dest_name = dest_name.clone();
            tokio::task::spawn_blocking(move || {
                stage_cp_upload_tar_as(&dir, &parent, &base, &dest_name, MAX_CP_UPLOAD_BYTES)
            })
            .await
            .map_err(|e| anyhow::anyhow!("error: cp staging task: {e}"))??
        };
        drop(stage_guard);
        // Direct tar extract, no sh/mktemp/mv (#144).
        let command = cp_upload_command(&remote_dir);
        let archive_file = std::fs::File::open(&archive_path)?;
        let (code, err) = exec_from_file(
            client,
            &ns,
            &pod,
            container.as_deref(),
            &command,
            tokio::fs::File::from_std(archive_file),
        )
        .await?;
        drop(archive_guard);
        if code != 0 {
            bail!(
                "error: {}",
                if err.trim().is_empty() {
                    "remote tar extract failed".to_string()
                } else {
                    err.trim().to_string()
                }
            );
        }
        // Upstream kubectl cp is silent on stdout (#144).
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    // Never follow symlinks on either side: a symlink in the
    // extracted tree or at the destination must not redirect the
    // copy outside the target directory.
    if let Ok(meta) = std::fs::symlink_metadata(dst) {
        if meta.file_type().is_symlink() {
            std::fs::remove_file(dst)?;
        } else if !meta.is_dir() {
            bail!("error: {} exists and is not a directory", dst.display());
        }
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            bail!("error: refusing to copy symlink {}", entry.path().display());
        } else if file_type.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    bail!("error: {} exists and is a directory", target.display());
                }
                // Unlink first: truncating in place would write
                // through a hardlink to a file outside dst.
                std::fs::remove_file(&target)?;
            }
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Extract a `kubectl cp` download tarball into `tmp`. Every
/// member must live under `base` (the requested remote basename),
/// be a regular file or directory (no symlinks/hardlinks/devices/
/// sparse files), and loses suid/sgid/sticky + group/world-write
/// bits from the pod-supplied mode.
pub(crate) fn extract_cp_tar(
    data: impl std::io::Read,
    tmp: &std::path::Path,
    base: &str,
) -> Result<()> {
    let mut archive = tar::Archive::new(data);
    let mut members = 0usize;
    let mut total_bytes = 0u64;
    for entry in archive.entries()? {
        let mut entry = entry?;
        // PAX headers carry metadata only (git/GNU tar); the
        // effective entry.size() honors a PAX size= override,
        // the raw header field does not (#98).
        if matches!(
            entry.header().entry_type(),
            tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
        ) {
            continue;
        }
        members += 1;
        total_bytes = total_bytes.saturating_add(entry.size());
        // Member/depth/total caps: a hostile pod's tarball must
        // not exhaust inodes, stack (copy_dir recursion), or disk
        // beyond the download cap.
        if members > 100_000 || total_bytes > MAX_CP_DOWNLOAD_BYTES {
            bail!(
                "error: refusing oversized tar download ({members} members, {total_bytes} bytes)"
            );
        }
        let path = entry.path()?.into_owned();
        if path.components().count() > 128 {
            bail!(
                "error: refusing too-deep tar member {}",
                crate::ui::clean_text(&path.display().to_string())
            );
        }
        let mut components = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir));
        // base "." = directory-contents download: members are
        // ./file with no leading name to match (#144).
        let first_ok = if base == "." {
            matches!(
                components.next(),
                Some(std::path::Component::Normal(_)) | None
            )
        } else {
            matches!(
                components.next(),
                Some(std::path::Component::Normal(name)) if name == base
            )
        };
        if path.is_absolute()
            || !first_ok
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!(
                "error: refusing unsafe tar member {}",
                crate::ui::clean_text(&path.display().to_string())
            );
        }
        // Regular file ('0'/NUL) and directory ('5') only; sparse
        // files could expand far beyond the archive size. A
        // nested symlink/non-regular member is skipped with a
        // warning like `kubectl cp`, not an abort of the whole
        // directory copy (#118); the requested top-level member
        // itself being a symlink is still refused.
        if !matches!(entry.header().entry_type().as_byte(), b'0' | 0 | b'5') {
            if path.components().count() > 1 {
                eprintln!(
                    "warning: skipping non-regular tar member {}",
                    crate::ui::clean_text(&path.display().to_string())
                );
                continue;
            }
            bail!(
                "error: refusing non-regular tar member {}",
                crate::ui::clean_text(&path.display().to_string())
            );
        }
        entry.set_mask(0o7022);
        entry.unpack_in(tmp)?;
    }
    Ok(())
}

/// Move an extracted download into place without ever recursively
/// deleting an existing destination tree: a type mismatch is an
/// error, directory-over-directory merges (tar semantics), and a
/// destination symlink is replaced, never followed.
pub(crate) fn place_cp_download(
    extracted: &std::path::Path,
    target: &std::path::Path,
) -> Result<()> {
    let extracted_is_dir = extracted.is_dir();
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            std::fs::remove_file(target)?;
        } else if meta.is_dir() && extracted_is_dir {
            return copy_dir(extracted, target);
        } else if meta.is_dir() != extracted_is_dir {
            bail!(
                "error: {} exists and is a {}",
                target.display(),
                if meta.is_dir() { "directory" } else { "file" }
            );
        } else {
            std::fs::remove_file(target)?;
        }
    }
    std::fs::rename(extracted, target).or_else(|_| -> Result<()> {
        // Cross-filesystem fallback.
        if extracted_is_dir {
            copy_dir(extracted, target)
        } else {
            std::fs::copy(extracted, target)?;
            Ok(())
        }
    })
}
