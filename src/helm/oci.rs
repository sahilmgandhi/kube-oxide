//! OCI registry chart pull (oci://host/repo/chart[:tag]), split
//! from helm.rs (#87).

use super::{Chart, b64_encode};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::PathBuf;
mod validate;
pub(crate) use validate::*;
mod suffix_auth_host;
pub(crate) use suffix_auth_host::*;
mod http_auth;
pub(crate) use http_auth::*;
mod client;
pub(crate) use client::*;
#[cfg(test)]
mod tests;

// ---- OCI registry chart pull (oci://host/repo/chart[:tag]) ----
