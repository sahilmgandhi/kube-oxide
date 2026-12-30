// SPDX-License-Identifier: Apache-2.0
//! helm registry/plugin/verify and `search hub`.
//!
//! These subcommands' flags (--username/--password/--keyring/
//! --version) are not modeled in the typed layer, so handlers
//! parse them from `opts.rest`; `registry login` also accepts
//! HELM_REGISTRY_USERNAME/HELM_REGISTRY_PASSWORD for CI.

use super::*;
use std::path::{Path, PathBuf};
mod registry;
pub(crate) use registry::*;
mod plugin;
pub(crate) use plugin::*;
#[cfg(test)]
mod coverage_tests;
mod plugin_cmd;
pub(crate) use plugin_cmd::*;
mod prov;
pub(crate) use prov::*;
#[cfg(test)]
mod tests;
