// SPDX-License-Identifier: Apache-2.0
//! Filesystem helpers: capped reads of plantable config/cache files,
//! plus private temporary files/dirs (#65): unpredictable names, created
//! with `create_new` semantics and 0o700/0o600 modes from the start,
//! so secret-bearing YAML, chart archives, and screen dumps never sit
//! in a predictable, world-readable /tmp path (symlink clobber /
//! TOCTOU on shared hosts).

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Read a config/cache/index text file with a size cap: these
/// files live in user-writable dirs and may be planted, symlinked,
/// or simply huge; never read one whole without bound.
pub(crate) fn read_bytes_capped(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    // O_NONBLOCK so a planted FIFO/device cannot block the open
    // itself (metadata-after-open is too late); the fstat below
    // then refuses anything that is not a regular file. Symlinks
    // to regular files still work (kubeconfig/config symlinks).
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        const O_NONBLOCK: i32 = 0x0004;
        #[cfg(not(target_os = "macos"))]
        const O_NONBLOCK: i32 = 0o4000;
        options.custom_flags(O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    Some(bytes)
}

pub(crate) fn read_text_capped(path: &Path, max_bytes: u64) -> Option<String> {
    String::from_utf8(read_bytes_capped(path, max_bytes)?).ok()
}

pub(crate) fn random_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut buf = [0u8; 8];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| {
            use std::io::Read;
            f.read_exact(&mut buf)
        })
        .is_ok();
    if !filled {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mix = nanos
            ^ (std::process::id() as u64).rotate_left(32)
            ^ COUNTER
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_mul(0x9e3779b97f4a7c15);
        buf = mix.to_le_bytes();
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// A private temp directory removed on drop (last clone, when held
/// in an `Arc`).
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Create a fresh 0o700 directory under the system temp dir with an
/// unpredictable name. Fails rather than reusing an existing path.
pub fn private_temp_dir(prefix: &str) -> Result<TempDir> {
    // The prefix becomes one path component under the temp dir;
    // a separator in it would create the "private" dir elsewhere.
    if prefix.is_empty()
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || prefix.starts_with('.')
    {
        bail!("error: invalid temp dir prefix {prefix:?}");
    }
    for _ in 0..16 {
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            random_suffix()
        ));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => return Ok(TempDir { path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("creating private temp dir"),
        }
    }
    bail!("error: could not create a private temp dir")
}

/// Write `contents` to a new 0o600 file; never follows/truncates an
/// existing path (create_new), so a pre-planted symlink is refused.
pub fn write_private_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    if let Err(e) = file.write_all(contents) {
        // Never leave a partial (possibly credential-bearing)
        // file behind on a failed write.
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(e).context(format!("writing {}", path.display()));
    }
    Ok(())
}

/// Atomically replace `path` with `contents` via a private
/// (0o600, create_new, unpredictable name) sibling temp file +
/// rename. A pre-planted symlink at the temp path is refused, the
/// destination symlink (if any) is replaced rather than followed,
/// and the temp file is removed on failure so credential-bearing
/// contents never linger. Parent dir must already exist.
pub fn atomic_write_private(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    for _ in 0..16 {
        let tmp_name = format!(
            ".{file_name}.tmp-{}-{}",
            std::process::id(),
            random_suffix()
        );
        let tmp = match parent {
            Some(dir) => dir.join(tmp_name),
            None => PathBuf::from(tmp_name),
        };
        match write_private_file(&tmp, contents) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    // fsync before rename so a crash can't leave a
                    // torn credential file behind.
                    if let Ok(file) = std::fs::File::open(&tmp) {
                        let _ = file.sync_all();
                    }
                }
                return std::fs::rename(&tmp, path)
                    .map(|()| {
                        // fsync the parent so the rename itself
                        // survives a crash.
                        #[cfg(unix)]
                        if let Some(dir) = parent
                            && let Ok(dir_file) = std::fs::File::open(dir)
                        {
                            let _ = dir_file.sync_all();
                        }
                    })
                    .map_err(|e| {
                        let _ = std::fs::remove_file(&tmp);
                        anyhow::Error::new(e).context(format!("replacing {}", path.display()))
                    });
            }
            Err(e)
                if e.root_cause()
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    bail!("error: could not create a private temp file")
}

/// Join an untrusted relative path under `base`, refusing absolute
/// paths and `..` traversal (chart names, template paths, repo
/// names from files/archives). Lexical only: a pre-existing symlink
/// inside `base` is the caller's responsibility.
pub fn join_contained(base: &Path, rel: &str) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("error: unsafe path {rel:?}");
    }
    let rel_path = Path::new(rel);
    let mut out = base.to_path_buf();
    let mut any = false;
    for component in rel_path.components() {
        match component {
            std::path::Component::Normal(part) => {
                out.push(part);
                any = true;
            }
            std::path::Component::CurDir => {}
            _ => bail!("error: unsafe path {rel:?}"),
        }
    }
    if !any {
        bail!("error: unsafe path {rel:?}");
    }
    Ok(out)
}

/// O_NOFOLLOW value for this platform. It is NOT one constant
/// across Linux architectures: arm/aarch64/powerpc use 0x8000,
/// where the generic 0o400000 is O_LARGEFILE (a no-op), which
/// silently disabled symlink refusal on ARM64 Linux.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
pub(crate) const O_NOFOLLOW: i32 = {
    #[cfg(target_os = "macos")]
    {
        0x0100
    }
    #[cfg(all(
        not(target_os = "macos"),
        any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        )
    ))]
    {
        0x8000
    }
    #[cfg(all(
        not(target_os = "macos"),
        not(any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        ))
    ))]
    {
        0o400000
    }
};

/// Open `path` for writing (create/truncate), refusing to follow
/// a symlink at the final component. A pre-planted symlink where
/// a chart archive or rendered manifest is about to be written
/// must not redirect the write at an arbitrary file.
pub fn create_file_no_follow(path: &Path) -> Result<std::fs::File> {
    if std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        bail!(
            "error: refusing to write through symlink {}",
            path.display()
        );
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // New files start 0o600 regardless of umask: callers
        // write chart archives, rendered manifests (which can
        // embed Secret values), and cp downloads. An existing
        // file keeps the mode its owner chose.
        options.mode(0o600);
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
        options.custom_flags(O_NOFOLLOW);
    }
    options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))
}

/// Create `rel` as a directory under `base`, refusing symlinked
/// components below `base` (a pre-planted `base/<chart>` symlink
/// must not redirect rendered output outside `base`). `base`
/// itself is user-chosen and may be a symlink; it is created if
/// missing.
pub fn ensure_contained_dir(base: &Path, rel: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(base).with_context(|| format!("creating {}", base.display()))?;
    let mut out = base.to_path_buf();
    let mut any = false;
    for component in Path::new(rel).components() {
        match component {
            std::path::Component::Normal(part) => {
                out.push(part);
                any = true;
                match std::fs::symlink_metadata(&out) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() || !meta.is_dir() {
                            bail!("error: refusing to write through {}", out.display());
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        match std::fs::create_dir(&out) {
                            Ok(()) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                                if std::fs::symlink_metadata(&out)
                                    .map(|m| m.file_type().is_symlink() || !m.is_dir())
                                    .unwrap_or(true)
                                {
                                    bail!("error: refusing to write through {}", out.display());
                                }
                            }
                            Err(e) => {
                                return Err(e).context(format!("creating {}", out.display()));
                            }
                        }
                    }
                    Err(e) => return Err(e).context(format!("checking {}", out.display())),
                }
            }
            std::path::Component::CurDir => {}
            _ => bail!("error: unsafe path {rel:?}"),
        }
    }
    if !any {
        bail!("error: unsafe path {rel:?}");
    }
    Ok(out)
}

/// Write `contents` to `rel` under `base`: lexical containment,
/// no symlinked directory components below `base`, and no
/// symlink at the final file. Returns the written path.
pub fn write_contained(base: &Path, rel: &str, contents: &[u8]) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("error: unsafe path {rel:?}");
    }
    let rel_path = Path::new(rel);
    let file_name = rel_path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("error: unsafe path {rel:?}"))?;
    let parent_rel = rel_path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let dir = if parent_rel.is_empty() || parent_rel == "." {
        std::fs::create_dir_all(base).with_context(|| format!("creating {}", base.display()))?;
        base.to_path_buf()
    } else {
        ensure_contained_dir(base, &parent_rel)?
    };
    let out = dir.join(file_name);
    let mut file = create_file_no_follow(&out)?;
    file.write_all(contents)
        .with_context(|| format!("writing {}", out.display()))?;
    Ok(out)
}

/// Ensure `path` is a private (0o700) directory we can write to:
/// create it 0o700 if missing; if it already exists, refuse symlinks
/// and tighten permissions. A directory pre-created by another user
/// fails the chmod/write path instead of being silently shared.
pub fn ensure_private_dir(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                bail!("error: {} is not a directory", path.display());
            }
            secure_dir(path)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(path)
                .with_context(|| format!("creating {}", path.display()))?;
            // recursive(true) may have raced another creator (or a
            // planted symlink); verify + tighten through an
            // O_NOFOLLOW fd rather than trusting the path again.
            secure_dir(path)
        }
        Err(e) => Err(e).context("checking private dir"),
    }
}

/// Tighten `path` to 0o700, refusing symlinks. On Linux/macOS the
/// chmod goes through an O_NOFOLLOW directory fd, so swapping the
/// path for a symlink between the check and the chmod cannot
/// redirect it at another directory.
fn secure_dir(path: &Path) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let open_dir = || {
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW)
                .open(path)
        };
        let dir = match open_dir() {
            Ok(dir) => dir,
            // An owned but unreadable (0o000) dir cannot be opened
            // to fchmod it; chmod by path (after re-checking it is
            // not a symlink) and retry through the fd.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                if std::fs::symlink_metadata(path)
                    .map(|m| m.file_type().is_symlink() || !m.is_dir())
                    .unwrap_or(true)
                {
                    bail!("error: {} is not a directory", path.display());
                }
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("securing {}", path.display()))?;
                open_dir().with_context(|| format!("securing {}", path.display()))?
            }
            Err(e) => {
                return Err(e).context(format!("securing {}", path.display()));
            }
        };
        if !dir.metadata().map(|m| m.is_dir()).unwrap_or(false) {
            bail!("error: {} is not a directory", path.display());
        }
        dir.set_permissions(std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("securing {}", path.display()))?;
        Ok(())
    }
    #[cfg(all(
        unix,
        not(any(target_os = "linux", target_os = "android", target_os = "macos"))
    ))]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink() || !m.is_dir())
            .unwrap_or(true)
        {
            bail!("error: {} is not a directory", path.display());
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("securing {}", path.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Sanitize an untrusted name for use as a single file-name component.
pub fn safe_file_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.');
    if cleaned.is_empty() || cleaned == ".." {
        "object".to_string()
    } else {
        // Cap the component length so an untrusted long name
        // cannot fail (or overflow) filename limits downstream.
        cleaned.chars().take(128).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_temp_dir_is_unpredictable_and_removed() {
        let a = private_temp_dir("kube-oxide-test").unwrap();
        let b = private_temp_dir("kube-oxide-test").unwrap();
        assert_ne!(a.path(), b.path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(a.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let path = a.path().to_path_buf();
        drop(a);
        assert!(!path.exists());
    }

    #[test]
    fn read_capped_refuses_fifo_without_blocking() {
        // A planted FIFO where a config/cache/index file is
        // expected must read as absent, not block on open.
        let dir = private_temp_dir("kube-oxide-test").unwrap();
        let fifo = dir.path().join("config.yaml");
        #[cfg(unix)]
        {
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(read_bytes_capped(&fifo, 1024).is_none());
            assert!(read_text_capped(&fifo, 1024).is_none());
            // A symlink to a regular file still reads.
            let real = dir.path().join("real.yaml");
            std::fs::write(&real, b"k9s: {}\n").unwrap();
            let link = dir.path().join("link.yaml");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(read_text_capped(&link, 1024).unwrap(), "k9s: {}\n");
            // Directories read as absent too.
            assert!(read_bytes_capped(dir.path(), 1024).is_none());
        }
    }

    #[test]
    fn write_private_file_refuses_existing_and_is_0600() {
        let dir = private_temp_dir("kube-oxide-test").unwrap();
        let path = dir.path().join("secret.yaml");
        write_private_file(&path, b"data").unwrap();
        assert!(write_private_file(&path, b"again").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn atomic_write_private_replaces_symlink_not_target() {
        let dir = private_temp_dir("kube-oxide-test").unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"original").unwrap();
        let link = dir.path().join("config");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        atomic_write_private(&link, b"secret").unwrap();
        assert_eq!(std::fs::read(&link).unwrap(), b"secret");
        #[cfg(unix)]
        {
            // Target untouched; link replaced by a 0o600 file.
            assert_eq!(std::fs::read(&target).unwrap(), b"original");
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&link).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            assert!(
                !std::fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
        // No temp leftovers.
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().all(|n| !n.contains(".tmp-")), "{names:?}");
    }

    #[cfg(unix)]
    #[test]
    fn create_file_no_follow_new_file_is_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_temp_dir("kube-oxide-test").unwrap();
        let path = dir.path().join("rendered.yaml");
        drop(create_file_no_follow(&path).unwrap());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // An existing file keeps its owner's chosen mode.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(create_file_no_follow(&path).unwrap());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn join_contained_blocks_traversal() {
        let base = Path::new("/tmp/out");
        assert_eq!(
            join_contained(base, "chart/templates/a.yaml").unwrap(),
            Path::new("/tmp/out/chart/templates/a.yaml")
        );
        for bad in ["../evil", "a/../../evil", "/etc/passwd", "", ".", ".."] {
            assert!(join_contained(base, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn safe_file_stem_blocks_traversal() {
        assert_eq!(safe_file_stem("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_file_stem(".."), "object");
        assert_eq!(safe_file_stem("web-1"), "web-1");
        assert_eq!(safe_file_stem(&"a".repeat(500)).len(), 128);
    }

    #[test]
    fn private_temp_dir_rejects_traversal_prefix() {
        assert!(private_temp_dir("../evil").is_err());
        assert!(private_temp_dir("a/b").is_err());
        assert!(private_temp_dir("").is_err());
    }

    #[test]
    fn ensure_private_dir_refuses_symlink_and_tightens() {
        let base = private_temp_dir("kube-oxide-test").unwrap();
        let real = base.path().join("real");
        std::fs::create_dir(&real).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
            let link = base.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(ensure_private_dir(&link).is_err());
            // The symlink target must not have been chmodded.
            let mode = std::fs::metadata(&real).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
            ensure_private_dir(&real).unwrap();
            let mode = std::fs::metadata(&real).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            // Nested creation ends up private too.
            let nested = base.path().join("a/b/c");
            ensure_private_dir(&nested).unwrap();
            let mode = std::fs::metadata(&nested).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn write_contained_refuses_symlink_escape() {
        let base = private_temp_dir("kube-oxide-test").unwrap();
        let out = base.path().join("out");
        let victim = base.path().join("victim");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("cm.yaml"), b"original").unwrap();
        // Normal contained write works, creating parents.
        let written = write_contained(&out, "chart/templates/cm.yaml", b"rendered").unwrap();
        assert_eq!(std::fs::read(&written).unwrap(), b"rendered");
        // Traversal is refused lexically.
        assert!(write_contained(&out, "../victim/cm.yaml", b"x").is_err());
        #[cfg(unix)]
        {
            // Pre-planted symlinked chart dir must not redirect.
            std::os::unix::fs::symlink(&victim, out.join("evil")).unwrap();
            assert!(write_contained(&out, "evil/cm.yaml", b"pwned").is_err());
            assert_eq!(std::fs::read(victim.join("cm.yaml")).unwrap(), b"original");
            // Pre-planted symlinked final file must not redirect.
            std::os::unix::fs::symlink(
                victim.join("cm.yaml"),
                out.join("chart/templates/link.yaml"),
            )
            .unwrap();
            assert!(write_contained(&out, "chart/templates/link.yaml", b"pwned").is_err());
            assert_eq!(std::fs::read(victim.join("cm.yaml")).unwrap(), b"original");
            // create_file_no_follow refuses a symlinked archive path.
            assert!(create_file_no_follow(&out.join("chart/templates/link.yaml")).is_err());
        }
    }
}
