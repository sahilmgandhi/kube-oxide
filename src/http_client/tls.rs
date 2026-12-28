use super::*;

/// System roots loaded once per process: the mTLS path used
/// to re-read the OS keychain/store on every request.
fn native_certs() -> Vec<rustls::pki_types::CertificateDer<'static>> {
    static CERTS: std::sync::OnceLock<Vec<rustls::pki_types::CertificateDer<'static>>> =
        std::sync::OnceLock::new();
    CERTS
        .get_or_init(|| rustls_native_certs::load_native_certs().certs)
        .clone()
}

pub(crate) fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    static CONFIG: std::sync::OnceLock<std::result::Result<Arc<rustls::ClientConfig>, String>> =
        std::sync::OnceLock::new();
    CONFIG
        .get_or_init(|| {
            crate::crypto::install_crypto_provider().map_err(|e| e.to_string())?;
            let mut roots = rustls::RootCertStore::empty();
            for cert in native_certs() {
                let _ = roots.add(cert);
            }
            if roots.is_empty() {
                return Err("no system root certificates found".to_string());
            }
            let mut config =
                rustls::ClientConfig::builder_with_provider(crate::crypto::crypto_provider())
                    .with_safe_default_protocol_versions()
                    .map_err(|e| e.to_string())?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Ok(Arc::new(config))
        })
        .clone()
        .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))
}

/// Extract DER bodies of PEM blocks with one of `labels`.
/// Hand-rolled (no pemfile dependency): strict base64 via
/// `util::base64_decode`, block count/size capped by the
/// caller's file-size cap. Error messages name the expected
/// label only, never file contents (key material).
pub(crate) fn pem_blocks(pem: &[u8], labels: &[&str], what: &str) -> Result<Vec<Vec<u8>>> {
    let text = std::str::from_utf8(pem)
        .map_err(|_| anyhow::anyhow!("Error: {what} file is not valid PEM (not UTF-8)"))?;
    if text.contains("ENCRYPTED PRIVATE KEY") || text.contains("Proc-Type: 4,ENCRYPTED") {
        bail!("Error: {what} file is encrypted; an unencrypted PEM is required");
    }
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        let after = &rest[start + "-----BEGIN ".len()..];
        let Some(label_end) = after.find("-----") else {
            bail!("Error: {what} file is not valid PEM");
        };
        let label = after[..label_end].trim();
        let body = &after[label_end + "-----".len()..];
        let end_marker = format!("-----END {label}-----");
        let Some(end) = body.find(&end_marker) else {
            bail!("Error: {what} file is not valid PEM (unterminated {label} block)");
        };
        if labels.contains(&label) {
            // Legacy PEM headers (Key: Value lines before the
            // base64) are not part of the DER body.
            let encoded: String = body[..end]
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.contains(':'))
                .collect();
            let der = crate::util::base64_decode(&encoded)
                .filter(|der| !der.is_empty())
                .ok_or_else(|| anyhow::anyhow!("Error: {what} file has invalid base64"))?;
            out.push(der);
            if out.len() > 2048 {
                bail!("Error: {what} file has too many PEM blocks");
            }
        }
        rest = &body[end + end_marker.len()..];
    }
    if out.is_empty() {
        bail!(
            "Error: {what} file contains no {} PEM block",
            labels.join(" / ")
        );
    }
    Ok(out)
}

/// `--insecure` verifier: accepts any server certificate but
/// still checks the handshake signatures with the provider's
/// algorithms (rustls' documented dangerous-verifier shape), so
/// the peer must at least hold the key for the cert it presents.
#[derive(Debug)]
pub(crate) struct InsecureVerifier(pub(crate) Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for InsecureVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Build (and thereby validate) the client config for `tls`.
/// Callers run this before any network I/O so a bad CA/cert/key
/// file fails fast with a clear error.
pub(crate) fn validate_tls_options(tls: &TlsOptions) -> Result<()> {
    tls_config_for(Some(tls)).map(|_| ())
}

pub(crate) fn tls_config_for(tls: Option<&TlsOptions>) -> Result<Arc<rustls::ClientConfig>> {
    let Some(tls) = tls.filter(|tls| !tls.is_default()) else {
        return tls_config();
    };
    crate::crypto::install_crypto_provider()
        .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))?;
    let provider = crate::crypto::crypto_provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))?;
    // A given CA file is parsed/validated even when --insecure
    // makes it unused, so a bad file fails fast either way.
    let ca_certs = match &tls.ca_pem {
        Some(ca_pem) => Some(pem_blocks(ca_pem, &["CERTIFICATE"], "--ca-file")?),
        None => None,
    };
    let builder = if tls.insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(InsecureVerifier(provider)))
    } else if let Some(ca_certs) = ca_certs {
        // Upstream --ca-file installs a custom root pool
        // (replacing system roots for this connection).
        let mut roots = rustls::RootCertStore::empty();
        for der in ca_certs {
            roots
                .add(rustls::pki_types::CertificateDer::from(der))
                .map_err(|_| anyhow::anyhow!("Error: --ca-file contains an invalid certificate"))?;
        }
        if roots.is_empty() {
            bail!("Error: --ca-file contains no usable CA certificates");
        }
        builder.with_root_certificates(roots)
    } else {
        // mTLS without a custom CA: system roots, as default.
        let mut roots = rustls::RootCertStore::empty();
        for cert in native_certs() {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            bail!("Error: TLS setup: no system root certificates found");
        }
        builder.with_root_certificates(roots)
    };
    let mut config = match (&tls.cert_pem, &tls.key_pem) {
        (Some(cert_pem), Some(key_pem)) => {
            let chain: Vec<rustls::pki_types::CertificateDer<'static>> =
                pem_blocks(cert_pem, &["CERTIFICATE"], "--cert-file")?
                    .into_iter()
                    .map(rustls::pki_types::CertificateDer::from)
                    .collect();
            let keys = pem_blocks(
                key_pem,
                &["PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"],
                "--key-file",
            )?;
            if keys.len() != 1 {
                bail!("Error: --key-file must contain exactly one private key");
            }
            let key = rustls::pki_types::PrivateKeyDer::try_from(keys.into_iter().next().unwrap())
                .map_err(|_| anyhow::anyhow!("Error: --key-file is not a supported private key"))?;
            builder.with_client_auth_cert(chain, key).map_err(|_| {
                anyhow::anyhow!(
                    "Error: --cert-file/--key-file do not form a usable client credential"
                )
            })?
        }
        (None, None) => builder.with_no_client_auth(),
        _ => bail!("Error: --cert-file and --key-file must be given together"),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}
