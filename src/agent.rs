// SPDX-License-Identifier: Apache-2.0
//! Agent-friendly surface: structured, non-interactive queries shared by
//! the CLI subcommands (`list`, `get`, `describe`, `logs`, `pulse`, ...)
//! and the MCP stdio server (`mcp`). Everything returns JSON values so
//! agents never parse terminal output. Mutations require `write: true`
//! (CLI `--write` / `mcp --write`); read-only is the default.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::client::KubeClient;
use crate::demo;
use crate::resource::{
    Gvr, Resolved, ResourceDef, columns_for, event_count, event_last_seen, event_message,
    event_object, matches_filter, obj_name, obj_namespace, registry, resolve, row_for,
    validate_filter,
};
mod redact;
pub(crate) use redact::*;
mod agent_tools;
mod mcp_tools;
pub(crate) use mcp_tools::*;
mod call_tool_impl;
mod expand;
mod mcp;
pub(crate) use mcp::*;
#[cfg(test)]
mod tests;

pub struct Agent {
    pub client: Option<KubeClient>,
    pub demo: bool,
    pub write: bool,
    /// Effective read-only (--readonly or config readOnly, unless
    /// --write overrides): blocks mutations and secret reveal even
    /// in demo mode (#45).
    pub readonly: bool,
    pub aliases: Vec<(String, String)>,
    /// Secret values are redacted unless explicitly opted in
    /// (CLI `--show-secrets`; MCP only honors it with `--write`).
    pub show_secrets: bool,
    /// Startup namespace scope from -n/config defaultNamespace:
    /// MCP list/events/pulse/sanitize use it when the call omits
    /// namespace (else all namespaces, as documented) (#124).
    pub default_namespace: Option<String>,
    /// Startup connection flags, forwarded to delegated
    /// kubectl/helm MCP tools (src/agent/expand.rs).
    pub kubeconfig: Option<String>,
    pub context: Option<String>,
    pub cluster: Option<String>,
    pub user: Option<String>,
    /// Binary delegated tools spawn; None = current_exe.
    /// Tests point this at the built kube-oxide binary.
    pub self_exe: Option<std::path::PathBuf>,
}
