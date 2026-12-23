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
//! (system `git`, pure-Rust `sha2`).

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
}
