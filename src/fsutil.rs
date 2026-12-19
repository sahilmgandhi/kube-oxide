// SPDX-License-Identifier: Apache-2.0
//! Private temporary files/dirs (#65): unpredictable names, created
//! with `create_new` semantics and 0o700/0o600 modes from the start,
//! so secret-bearing YAML, chart archives, and screen dumps never sit
//! in a predictable, world-readable /tmp path (symlink clobber /
//! TOCTOU on shared hosts).

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn random_suffix() -> String {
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
    file.write_all(contents)?;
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
                return std::fs::rename(&tmp, path).map_err(|e| {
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
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("securing {}", path.display()))?;
            }
            Ok(())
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
            // recursive(true) may have raced another creator; re-check.
            if std::fs::symlink_metadata(path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(true)
            {
                bail!("error: {} is not a directory", path.display());
            }
            Ok(())
        }
        Err(e) => Err(e).context("checking private dir"),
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
        cleaned.to_string()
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
    }
}
