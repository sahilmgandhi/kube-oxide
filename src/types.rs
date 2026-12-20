// SPDX-License-Identifier: Apache-2.0
//! Typed structs for well-known shapes (#85).
//!
//! The generic engine stays `serde_json::Value`-based by design:
//! CRDs are schemaless, Helm values/`--set` trees and JSON Schemas
//! are arbitrary user data, and Go-template rendering operates on
//! dynamic values. Everything with a known shape gets a struct so
//! field names are checked at compile time instead of being
//! stringly-typed `.get("deprecatedLastTimestamp")` lookups:
//!
//! - Borrowed core-k8s projections (`Pod`, `Service`, ...):
//!   `&str` fields deserialize straight out of a `&Value` with no
//!   clone (`Event::parse(value)`). They are meant for `&Value`
//!   input (API responses, parsed manifests); scalar fields are
//!   lenient — a wrong-typed field reads as absent instead of
//!   failing the whole projection, matching the old `.get()` code.
//! - Owned file/release structs (`ChartMeta`, `HelmRelease`,
//!   `KrewPlugin`, k9s config/views/hotkeys/plugins, ...):
//!   `Serialize + Deserialize`, parsed directly from YAML/JSON
//!   text at the load sites. User files are tolerant the same way
//!   the old `Value` walkers were: unknown keys are preserved in
//!   `extra` where the file is written back, null/wrong-typed leaf
//!   fields read as absent, and null map entries become defaults
//!   instead of failing the file.

use serde::de::{self, DeserializeOwned, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
mod de_owned;
pub(crate) use de_owned::*;
#[macro_use]
mod de_borrowed;
pub(crate) use de_borrowed::*;
mod k8s_core;
pub(crate) use k8s_core::*;
mod k8s_workloads;
pub(crate) use k8s_workloads::*;
mod k8s_more;
pub(crate) use k8s_more::*;
mod k8s_metrics_rbac;
pub(crate) use k8s_metrics_rbac::*;
#[macro_use]
mod k9s_config;
pub(crate) use k9s_config::*;
mod chart;
pub(crate) use chart::*;
mod helm_release;
pub(crate) use helm_release::*;
mod krew_kubeconfig;
pub(crate) use krew_kubeconfig::*;
#[cfg(test)]
mod tests;
