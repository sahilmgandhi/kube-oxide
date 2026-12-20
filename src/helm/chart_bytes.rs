use super::*;

/// Load a chart from verified in-memory .tgz bytes (#76: unpack
/// directly from the buffer whose digest was checked, never
/// re-opening a path that could have been swapped).
pub fn load_chart_bytes(bytes: &[u8]) -> Result<Chart> {
    {
        let tmp_guard = crate::fsutil::private_temp_dir("helm-chart")?;
        let tmp = tmp_guard.path().to_path_buf();
        let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        // Cap the decompressed stream itself: PAX/GNU-longname
        // headers are read into memory by the tar parser, so the
        // per-entry accounting below is not the only bound needed.
        let mut tar = tar::Archive::new(std::io::Read::take(
            gz,
            512 * 1024 * 1024 + 16 * 1024 * 1024,
        ));
        tar.set_mask(0o022);
        // Cap decompressed size / entry count: a crafted chart
        // must not gzip-bomb the temp dir (krew uses the same cap).
        let mut extracted: u64 = 0;
        let mut entries: usize = 0;
        for entry in tar.entries()? {
            let mut entry = entry?;
            entries += 1;
            if entries > 100_000 {
                bail!("error: chart archive has too many entries");
            }
            let entry_path = entry.path()?.to_path_buf();
            if entry_path.is_absolute() || entry_path.components().any(|c| c.as_os_str() == "..") {
                bail!("error: unsafe path in chart archive");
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
                bail!("error: non-regular entry in chart archive");
            }
            // Effective size, not raw header field: a PAX `size=`
            // override replaces it (same bypass fixed in krew).
            extracted = extracted.saturating_add(entry.size());
            if extracted > 512 * 1024 * 1024 {
                bail!("error: chart archive too large");
            }
            if !entry.unpack_in(&tmp)? {
                bail!("error: unsafe path in chart archive");
            }
        }
        // chart root is the single top-level dir
        let mut roots: Vec<PathBuf> = std::fs::read_dir(&tmp)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        roots.sort();
        if let Some(root) = roots.first() {
            let mut chart = load_chart(root)?;
            chart.temp_dir = Some(std::sync::Arc::new(tmp_guard));
            return Ok(chart);
        }
        bail!("error: no chart found in archive");
    }
}

/// Per-file and whole-chart caps for chart contents. A chart
/// directory is untrusted input (cloned, extracted, shared): one
/// huge or special file must not exhaust memory or block forever
/// (FIFO) when the chart is merely loaded or linted.
pub(crate) const MAX_CHART_FILE_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_CHART_TOTAL_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const MAX_CHART_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Read a regular file with a size cap. With `follow_symlink`
/// false the open itself refuses symlinks (O_NOFOLLOW where
/// available), so a symlinked Chart.yaml/values.yaml/README/
/// template inside an untrusted chart cannot pull in files from
/// outside the chart; non-regular files (FIFO/device/socket)
/// are refused instead of blocking on read.
pub(crate) fn read_regular_file(
    path: &Path,
    max_bytes: u64,
    follow_symlink: bool,
) -> Option<Vec<u8>> {
    use std::io::Read;
    if !follow_symlink
        && std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    if !follow_symlink {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(not(target_os = "macos"))]
        const O_NOFOLLOW: i32 = 0o400000;
        options.custom_flags(O_NOFOLLOW);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    Some(bytes)
}
