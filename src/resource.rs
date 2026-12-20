// SPDX-License-Identifier: Apache-2.0
//! Resource registry: the generic engine behind every table view.
//!
//! k9s has a hand-written viewer + renderer per resource. kube-oxide keeps
//! one registry of resource definitions (GVR, scope, aliases, columns) and
//! renders all of them through the same table code, with per-resource
//! column extractors where k9s shows specialized data. Anything not in the
//! registry (CRDs, new API groups) is resolved through API discovery at
//! runtime and rendered with generic columns.

use serde_json::Value;
#[macro_use]
mod registry_defs;
pub(crate) use registry_defs::*;
mod resolve;
pub(crate) use resolve::*;
mod rows;
pub(crate) use rows::*;
mod filter;
pub(crate) use filter::*;
#[cfg(test)]
mod tests;

/// A group/version/resource triple. Core group is "".
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Gvr {
    pub group: String,
    pub version: String,
    pub resource: String,
}

impl Gvr {
    pub fn new(group: &str, version: &str, resource: &str) -> Self {
        Self {
            group: group.into(),
            version: version.into(),
            resource: resource.into(),
        }
    }

    /// k9s-style string form: `apps/v1/deployments`, `v1/pods`.
    pub fn to_string_k9s(&self) -> String {
        if self.group.is_empty() {
            format!("{}/{}", self.version, self.resource)
        } else {
            format!("{}/{}/{}", self.group, self.version, self.resource)
        }
    }

    /// API path prefix for list/get/delete, e.g. `/apis/apps/v1` or `/api/v1`.
    pub fn api_prefix(&self) -> String {
        if self.group.is_empty() {
            format!("/api/{}", encode_segment(&self.version))
        } else {
            format!(
                "/apis/{}/{}",
                encode_segment(&self.group),
                encode_segment(&self.version)
            )
        }
    }

    /// Full collection path, optionally namespaced.
    pub fn collection_path(&self, namespace: Option<&str>) -> String {
        match namespace {
            Some(ns) => format!(
                "{}/namespaces/{}/{}",
                self.api_prefix(),
                encode_segment(ns),
                encode_segment(&self.resource)
            ),
            None => format!("{}/{}", self.api_prefix(), encode_segment(&self.resource)),
        }
    }

    pub fn object_path(&self, namespace: Option<&str>, name: &str) -> String {
        format!(
            "{}/{}",
            self.collection_path(namespace),
            encode_segment(name)
        )
    }
}

/// One registered resource view.
#[derive(Clone, Debug)]
pub struct ResourceDef {
    pub gvr: Gvr,
    pub kind: String,
    pub namespaced: bool,
    pub aliases: &'static [&'static str],
}

impl ResourceDef {
    pub fn title(&self) -> String {
        // k9s titles look like "Pods" / "Deployments" (kind pluralized loosely).
        let k = self.kind.as_str();
        if k.ends_with('s') || k.ends_with('x') {
            format!("{k}es")
        } else if let Some(stripped) = k.strip_suffix('y') {
            format!("{stripped}ies")
        } else {
            format!("{k}s")
        }
    }
}
