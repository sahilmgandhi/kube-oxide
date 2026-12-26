// SPDX-License-Identifier: Apache-2.0
//! TLS crypto-provider selection (#55).
//!
//! Exactly one provider feature must be enabled (enforced by the
//! `compile_error!` guards in `lib.rs`): `ring` (default, not FIPS
//! validated) or `fips` (aws-lc-rs backed by the AWS-LC FIPS module).
//! With both or neither, rustls 0.23 cannot pick a process-default
//! provider and panics at the first TLS connection.
//!
//! Every tool entry point calls [`install_crypto_provider`] before
//! doing anything else. In a `fips` build that installs the aws-lc-rs
//! provider explicitly and refuses to start unless it reports FIPS
//! mode, instead of trusting crate-feature wiring alone. See
//! SECURITY.md for the network/hashing paths this does *not* cover
//! (system `git`).

/// Install (and, for `fips` builds, verify) the process-default
/// rustls crypto provider. Idempotent: entry points nest (the TUI's
/// `kubectl` subcommand re-enters `kubectl::run`), so a second call
/// re-checks the already-installed provider instead of failing.
/// The provider selected by the `ring`/`fips` feature, for
/// explicit `ClientConfig::builder_with_provider` use.
// ring is the deliberate non-FIPS provider (no PQ support); the
// fips feature swaps in aws-lc-rs. Silence rustls's deprecation.
#[allow(deprecated)]
pub fn crypto_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    #[cfg(feature = "fips")]
    {
        std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider())
    }
    #[cfg(all(feature = "ring", not(feature = "fips")))]
    {
        std::sync::Arc::new(rustls::crypto::ring::default_provider())
    }
    #[cfg(not(any(feature = "ring", feature = "fips")))]
    {
        // lib.rs compile_error! is the real diagnostic (#112).
        unreachable!("no TLS crypto provider feature enabled")
    }
}

pub fn install_crypto_provider() -> anyhow::Result<()> {
    #[cfg(feature = "fips")]
    {
        use rustls::crypto::CryptoProvider;

        let provider = rustls::crypto::aws_lc_rs::default_provider();
        if !provider.fips() {
            anyhow::bail!(
                "fips build: aws-lc-rs crypto provider is not in FIPS mode; \
                 refusing to start with non-FIPS TLS"
            );
        }
        // Err means a provider was already installed (by an earlier
        // call here, or by something else before startup); whatever
        // is installed is what TLS will use, so verify that one.
        if provider.install_default().is_err() {
            match CryptoProvider::get_default() {
                Some(installed) if installed.fips() => {}
                _ => anyhow::bail!(
                    "fips build: a non-FIPS rustls crypto provider is already \
                     installed; refusing to start with non-FIPS TLS"
                ),
            }
        }
    }
    // Non-FIPS build: `ring` is the only provider compiled in, so
    // rustls selects it from crate features unambiguously; there is
    // nothing to install or assert.
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn install_is_idempotent() {
        // Entry points nest (tui -> kubectl subcommand), so calling
        // twice must succeed in both provider configurations.
        super::install_crypto_provider().unwrap();
        super::install_crypto_provider().unwrap();
    }

    #[cfg(feature = "fips")]
    #[test]
    fn fips_provider_is_installed_and_in_fips_mode() {
        super::install_crypto_provider().unwrap();
        let installed = rustls::crypto::CryptoProvider::get_default()
            .expect("fips build must install a default crypto provider");
        assert!(installed.fips(), "installed provider must report FIPS mode");
    }

    #[cfg(feature = "fips")]
    #[tokio::test]
    async fn fips_tls_handshake() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Self-signed localhost cert via rcgen exercises the FIPS
        // signing path; the handshake must succeed under FIPS.
        super::install_crypto_provider().unwrap();
        let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        params.subject_alt_names = vec![rcgen::SanType::IpAddress("127.0.0.1".parse().unwrap())];
        let cert = params.self_signed(&key_pair).unwrap();

        let server_config =
            rustls::ServerConfig::builder_with_provider(crate::crypto::crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![rustls::pki_types::CertificateDer::from(cert.der().to_vec())],
                    rustls::pki_types::PrivateKeyDer::try_from(key_pair.serialize_der()).unwrap(),
                )
                .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server_config));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            if let Ok(mut tls) = acceptor.accept(stream).await {
                let mut buf = [0u8; 1024];
                let _ = tls.read(&mut buf).await;
                let _ = tls.write_all(b"ping").await;
            }
        });

        let client_config =
            rustls::ClientConfig::builder_with_provider(crate::crypto::crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates({
                    let mut roots = rustls::RootCertStore::empty();
                    roots
                        .add(rustls::pki_types::CertificateDer::from(cert.der().to_vec()))
                        .unwrap();
                    roots
                })
                .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(client_config));
        let addr = format!("127.0.0.1:{port}");
        let stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let server_name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
        let mut tls_stream = connector.connect(server_name, stream).await.unwrap();
        tls_stream.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 1024];
        let n = tls_stream.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ping");
        server.abort();
    }
}
