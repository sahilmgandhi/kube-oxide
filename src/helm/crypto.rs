//! Sprig certificate generation, split from helm.rs (#87).

use super::*;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::Read;
#[cfg(any(feature = "ring", feature = "fips"))]
mod certs;
#[cfg(any(feature = "ring", feature = "fips"))]
pub(crate) use certs::*;
// Neither provider: rcgen is not compiled, and lib.rs already
// emits the compile_error! naming the fix; these stubs keep
// that the only error instead of a cascade (#112).
#[cfg(not(any(feature = "ring", feature = "fips")))]
pub(crate) fn cert_dict(cert_pem: String, key_pem: String) -> Value {
    json!({"Cert": cert_pem, "Key": key_pem})
}
#[cfg(not(any(feature = "ring", feature = "fips")))]
pub(crate) fn gen_self_signed(
    _cn: &str,
    _ips: &Value,
    _dns_names: &Value,
    _days: &Value,
    _is_ca: bool,
    _given_key_pem: Option<&str>,
) -> Result<Value> {
    bail!("error: certificate generation requires the ring or fips feature")
}
#[cfg(not(any(feature = "ring", feature = "fips")))]
pub(crate) fn gen_signed(
    _cn: &str,
    _ips: &Value,
    _dns_names: &Value,
    _days: &Value,
    _ca: &Value,
    _given_key_pem: Option<&str>,
) -> Result<Value> {
    bail!("error: certificate generation requires the ring or fips feature")
}
#[cfg(not(any(feature = "ring", feature = "fips")))]
pub(crate) fn gen_private_key(_kind: &str) -> Result<String> {
    bail!("error: certificate generation requires the ring or fips feature")
}
mod aes_cbc;
pub(crate) use aes_cbc::*;
mod der_hash;
pub(crate) use der_hash::*;
mod semver;
pub(crate) use semver::*;
mod password_hash;
pub(crate) use password_hash::*;
mod render_api;
pub(crate) use render_api::*;
#[cfg(test)]
mod tests;

// ---- Sprig certificate generation (genCA, genSignedCert, ...) ----
//
// Real X.509 via rcgen. Sprig generates 2048-bit RSA keys; the ring
// backend cannot generate RSA keys, so generated keys are ECDSA
// P-256 (PKCS#8 PEM) in ring builds and RSA in aws-lc/FIPS builds
// only for genPrivateKey "rsa". Signing with an existing RSA/EC CA
// key (buildCustomCert, gen*WithKey) works in both: PKCS#1/SEC1 PEM
// is wrapped into PKCS#8 below for rcgen's parser.
