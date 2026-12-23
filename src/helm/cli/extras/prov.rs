use super::*;

#[derive(Debug, Default)]
pub(crate) struct ProvInfo {
    pub name: String,
    pub version: String,
    /// (file name, sha256 hex) from the provenance `files:` map.
    pub files: Vec<(String, String)>,
}

/// Parse a Helm provenance file: a PGP clear-signed message whose
/// body is the chart's Chart.yaml, a `...` document separator,
/// and a `files:` map of chart archive digests.
pub(crate) fn parse_prov(text: &str) -> Result<ProvInfo> {
    let Some(start) = text.find("-----BEGIN PGP SIGNED MESSAGE-----") else {
        bail!("Error: provenance file is not a PGP signed message");
    };
    let rest = &text[start..];
    // Headers end at the first blank line (LF or CRLF, whichever
    // comes first; a later LF blank line inside the body must
    // not win over an earlier CRLF header terminator, #97).
    let body_start = match (rest.find("\n\n"), rest.find("\r\n\r\n")) {
        (Some(lf), Some(crlf)) => lf.min(crlf),
        (Some(lf), None) => lf,
        (None, Some(crlf)) => crlf,
        (None, None) => bail!("Error: malformed provenance file (no signed body)"),
    };
    let body = &rest[body_start..];
    let Some(sig_start) = body.find("-----BEGIN PGP SIGNATURE-----") else {
        bail!("Error: provenance file has no PGP signature");
    };
    let body = &body[..sig_start];
    // Clear-sign dash-escaping: lines starting "- " were "-".
    let body: String = body
        .lines()
        .map(|line| line.strip_prefix("- ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    parse_prov_body(&body)
}

/// Parse the (GPG-verified) signed body of a provenance file:
/// Chart.yaml, `...`, then the `files:` digest map.
pub(crate) fn parse_prov_body(body: &str) -> Result<ProvInfo> {
    let body = body.trim_start_matches(['\r', '\n']);
    let (chart_doc, files_doc) = match body.split_once("\n...\n") {
        Some((chart, files)) => (chart, files),
        None => (body, ""),
    };
    let chart_meta = crate::types::ChartMeta::from_yaml(chart_doc).unwrap_or_default();
    let files_doc: crate::types::ProvFiles =
        crate::types::from_yaml_lenient(files_doc).unwrap_or_default();
    let mut files = Vec::new();
    for (name, digest) in &files_doc.files {
        if let Some(digest) = digest {
            let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
            files.push((name.clone(), hex.to_ascii_lowercase()));
        }
    }
    if files.is_empty() {
        bail!("Error: provenance file lists no chart digests");
    }
    Ok(ProvInfo {
        name: chart_meta.name().to_string(),
        version: chart_meta.version().to_string(),
        files,
    })
}

pub(crate) fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Parse `gpg --status-fd` lines for proof of a valid
/// signature: requires `[GNUPG:] VALIDSIG <fingerprint>` and a
/// non-empty signer from `GOODSIG`, and rejects bad/error/
/// revoked-key signatures. The fingerprint comes from VALIDSIG,
/// not the spoofable human-readable stderr text (#108).
pub(crate) fn parse_gpg_status(stderr: &str) -> Option<(String, String)> {
    let mut signer = String::new();
    let mut fingerprint = String::new();
    for line in stderr.lines() {
        let Some(status) = line.strip_prefix("[GNUPG:] ") else {
            continue;
        };
        let mut parts = status.splitn(3, ' ');
        match parts.next() {
            Some("VALIDSIG") => {
                fingerprint = parts.next().unwrap_or_default().to_string();
            }
            Some("GOODSIG") => {
                let _keyid = parts.next();
                signer = parts.next().unwrap_or_default().trim().to_string();
            }
            Some("BADSIG" | "ERRSIG" | "REVKEYSIG") => return None,
            _ => {}
        }
    }
    if signer.is_empty() {
        // Fall back to the human-readable line for the signer
        // name only; VALIDSIG above is the actual proof.
        signer = stderr
            .lines()
            .find_map(|line| line.split("Good signature from ").nth(1))
            .map(|rest| {
                rest.trim()
                    .trim_end_matches("[unknown]")
                    .trim()
                    .trim_matches('"')
                    .to_string()
            })
            .unwrap_or_default();
    }
    let fingerprint_ok =
        fingerprint.len() >= 16 && fingerprint.chars().all(|c| c.is_ascii_hexdigit());
    if signer.is_empty() || !fingerprint_ok {
        return None;
    }
    Some((signer, fingerprint))
}

/// GPG-check the clear-signed provenance with the system `gpg`
/// (there is no OpenPGP implementation in-tree) and return
/// (signer, fingerprint, verified body). The body comes from
/// gpg's own output (`--decrypt`), never from re-parsing the
/// raw file, so what is checked is what was signed (#97).
pub(crate) fn gpg_verify_prov(
    prov_path: &Path,
    keyring: Option<&Path>,
) -> Result<(String, String, String)> {
    let Some(gpg) = find_in_path("gpg") else {
        bail!(
            "Error: chart hash verified, but the GPG signature was not checked: \
             no `gpg` binary in PATH (signature verification needs GnuPG)"
        );
    };
    let mut command = std::process::Command::new(gpg);
    command.env_remove("KUBE_OXIDE_TOKEN").args([
        "--batch",
        "--yes",
        "--trust-model",
        "always",
        // Machine-readable status on stderr (stdout is the
        // verified body): a successful --decrypt alone does not
        // prove a signature — an unsigned literal packet also
        // decrypts fine (#108).
        "--status-fd=2",
    ]);
    if let Some(keyring) = keyring {
        command
            .arg("--no-default-keyring")
            .arg("--keyring")
            .arg(keyring);
    }
    let output = command
        .args(["--output", "-", "--decrypt", "--"])
        .arg(prov_path)
        .output()
        .map_err(|e| anyhow::anyhow!("Error: running gpg: {e}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        let detail: String = stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(4)
            .collect::<Vec<_>>()
            .join("; ");
        bail!(
            "Error: GPG signature verification failed: {}",
            crate::ui::clean_text(&detail)
        );
    }
    let (signer, fingerprint) = parse_gpg_status(&stderr).ok_or_else(|| {
        anyhow::anyhow!(
            "Error: GPG signature verification failed: no valid signature              (missing VALIDSIG status)"
        )
    })?;
    let body = String::from_utf8(output.stdout)
        .map_err(|_| anyhow::anyhow!("Error: GPG-verified provenance body is not UTF-8"))?;
    Ok((signer, fingerprint, body))
}

/// Resolve the keyring for provenance checks: explicit
/// `--keyring` (must exist), else Helm's default
/// ~/.gnupg/pubring.gpg when present, else gpg's own keyring.
pub(crate) fn resolve_keyring(explicit: Option<&str>) -> Result<Option<PathBuf>> {
    match explicit {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_file() {
                bail!("Error: keyring not found: {}", path.display());
            }
            Ok(Some(path))
        }
        None => Ok(
            // Absolute HOME only: a cwd-relative keyring could
            // be planted by the chart's own checkout.
            crate::util::home_dir()
                .map(|home| home.join(".gnupg/pubring.gpg"))
                .filter(|default| default.is_file()),
        ),
    }
}

/// Verify chart archive bytes against provenance text: digest
/// for `file_name`, signed Chart.yaml name/version match, then
/// the GPG signature (via a private temp copy when the prov
/// was fetched, not read from disk). Shared by `helm verify`
/// and `dependency update/build --verify`. Returns
/// (signer, fingerprint, sha256 hex).
pub(crate) fn verify_prov_bytes(
    bytes: &[u8],
    file_name: &str,
    prov_text: &str,
    prov_path: Option<&Path>,
    keyring: Option<&Path>,
) -> Result<(String, String, String)> {
    let prov = parse_prov(prov_text)?;
    // Digest check first (offline, always possible): the entry
    // for this archive's file name, or the sole entry.
    let expected = prov
        .files
        .iter()
        .find(|(name, _)| name == file_name)
        .or_else(|| {
            if prov.files.len() == 1 {
                prov.files.first()
            } else {
                None
            }
        })
        .map(|(_, digest)| digest.clone())
        .ok_or_else(|| anyhow::anyhow!("Error: provenance file has no digest for {file_name}"))?;
    let actual = sha256_hex(bytes);
    if actual != expected {
        bail!(
            "Error: chart hash verification failed for {file_name}: \
             provenance sha256:{expected}, actual sha256:{actual}"
        );
    }
    // The signed Chart.yaml must describe this archive.
    if !prov.name.is_empty() {
        let chart = crate::helm::load_chart_bytes(bytes)?;
        if chart.name != prov.name || (!prov.version.is_empty() && chart.version != prov.version) {
            bail!(
                "Error: provenance describes {}-{}, archive is {}-{}",
                prov.name,
                prov.version,
                chart.name,
                chart.version
            );
        }
    }
    // Signature check via gpg; fetched provenance goes through
    // a private temp file (gpg needs a path). The digest/name
    // checks above are only a pre-check on the raw text: the
    // authoritative checks run on the GPG-verified body, so a
    // raw file whose unsigned regions differ cannot pass.
    let (signer, fingerprint, verified_body) = match prov_path {
        Some(path) => gpg_verify_prov(path, keyring)?,
        None => {
            let staging = crate::fsutil::private_temp_dir("helm-prov")?;
            let path = staging.path().join("chart.tgz.prov");
            crate::fsutil::atomic_write_private(&path, prov_text.as_bytes())?;
            gpg_verify_prov(&path, keyring)?
        }
    };
    let verified = parse_prov_body(&verified_body)?;
    let verified_expected = verified
        .files
        .iter()
        .find(|(name, _)| name == file_name)
        .or_else(|| {
            if verified.files.len() == 1 {
                verified.files.first()
            } else {
                None
            }
        })
        .map(|(_, digest)| digest.clone())
        .ok_or_else(|| anyhow::anyhow!("Error: provenance file has no digest for {file_name}"))?;
    if actual != verified_expected {
        bail!(
            "Error: chart hash verification failed for {file_name}: \
             provenance sha256:{verified_expected}, actual sha256:{actual}"
        );
    }
    if !verified.name.is_empty() {
        let chart = crate::helm::load_chart_bytes(bytes)?;
        if chart.name != verified.name
            || (!verified.version.is_empty() && chart.version != verified.version)
        {
            bail!(
                "Error: provenance describes {}-{}, archive is {}-{}",
                verified.name,
                verified.version,
                chart.name,
                chart.version
            );
        }
    }
    Ok((signer, fingerprint, actual))
}

pub(crate) async fn helm_cmd_verify(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    let chart_path = PathBuf::from(args.first().cloned().unwrap_or_default());
    if chart_path.is_dir() {
        bail!("Error: helm verify requires a packaged chart (.tgz), not a directory");
    }
    // Cap before allocating, not after.
    let bytes =
        crate::fsutil::read_bytes_capped(&chart_path, 256 * 1024 * 1024).ok_or_else(|| {
            anyhow::anyhow!(
                "Error: reading chart {}: missing, not a regular file, or over 256 MiB",
                chart_path.display()
            )
        })?;
    let prov_path = PathBuf::from(format!("{}.prov", chart_path.display()));
    let prov_text = read_text_capped(&prov_path, 16 * 1024 * 1024).ok_or_else(|| {
        anyhow::anyhow!("Error: provenance file not found: {}", prov_path.display())
    })?;
    let file_name = chart_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let keyring = resolve_keyring(rest_flag(&opts.rest, &["--keyring"]).as_deref())?;
    let (signer, fingerprint, actual) = verify_prov_bytes(
        &bytes,
        &file_name,
        &prov_text,
        Some(&prov_path),
        keyring.as_deref(),
    )?;
    if !signer.is_empty() {
        println!("Signed by: {signer}");
    }
    if !fingerprint.is_empty() {
        println!("Using Key With Fingerprint: {fingerprint}");
    }
    println!("Chart Hash Verified: sha256:{actual}");
    Ok(())
}
