//! Sprig certificate generation, split from helm.rs (#87).

use super::*;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::Read;
mod certs;
pub(crate) use certs::*;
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
