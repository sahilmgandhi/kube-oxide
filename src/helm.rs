// Helm-compatible chart rendering and release management.
// Releases stored as Secrets labeled owner=helm, like Helm v3,
// payload base64(gzip(base64(json))) compatible with `helm list`
// readers (including this crate's TUI helm view).

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

mod chart_bytes;
pub(crate) mod cli;
pub(crate) mod crypto;
mod eval;
mod eval_extra;
mod eval_fns2;
mod funcs;
pub(crate) mod oci;
mod parse;
mod render;
mod vars;
pub(crate) use chart_bytes::*;
mod helmignore;
pub(crate) use helmignore::*;
mod chart_load;
pub(crate) use chart_load::*;
mod values;
pub(crate) use values::*;
#[cfg(test)]
mod tests;

/// Arguments shared by the four `eval_call_fns*` Sprig groups.
pub(crate) struct CallArgs<'a> {
    pub head: &'a str,
    pub parts: &'a [&'a str],
    pub args: &'a [Value],
    pub eff_args: &'a [Value],
    pub last: &'a Value,
    pub piped: &'a Option<Value>,
    pub ctx: &'a Value,
    pub root: &'a Value,
}
pub(crate) use crypto::decode_release_payload;
pub(crate) use crypto::*;
#[allow(unused_imports)]
pub(crate) use eval::*;
#[allow(unused_imports)]
pub(crate) use eval_extra::*;
pub(crate) use funcs::*;
#[allow(unused_imports)]
pub(crate) use oci::*;
pub(crate) use oci::{OciOpts, load_oci_chart};
pub(crate) use parse::*;
pub(crate) use render::*;
pub(crate) use vars::*;

#[derive(Debug, Clone, Default)]
pub struct Chart {
    pub name: String,
    pub version: String,
    pub app_version: String,
    pub description: String,
    pub chart_yaml: String,
    pub readme: String,
    pub values_schema: Option<Value>,
    pub values: Value,
    /// Verbatim values.yaml text (comments preserved for
    /// `helm show values`, #117).
    pub values_yaml: String,
    pub templates: Vec<(String, String)>, // path, content
    pub crds: Vec<String>,
    files: Vec<(String, String)>,
    pub dir: PathBuf,
    /// Unpacked-archive temp dir, removed when the last Chart clone
    /// drops (#65: predictable /tmp chart dirs leaked forever).
    pub temp_dir: Option<std::sync::Arc<crate::fsutil::TempDir>>,
    /// `.helmignore` rules loaded with the chart.
    pub ignore: HelmIgnore,
    /// Original .tgz bytes when loaded from an archive, so
    /// `helm pull` writes them verbatim (digest/provenance
    /// preserved) instead of re-archiving the unpacked tree.
    pub archive_bytes: Option<std::sync::Arc<Vec<u8>>>,
}

impl Chart {
    /// Typed Chart.yaml metadata (#85). `chart_yaml` stays the
    /// verbatim text for `helm show chart` / packaging; this is
    /// the parsed view. Malformed YAML reads as empty metadata.
    pub fn meta(&self) -> crate::types::ChartMeta {
        crate::types::ChartMeta::from_yaml(&self.chart_yaml).unwrap_or_default()
    }
}

/// helm-oxide CLI entry point (#33): independent of
/// `kubectl::run`. Shared pre-dispatch (help/version/leading
/// globals/flag parsing) lives in `crate::cli_shared`;
/// dispatch is `cli::cmd_helm`.
pub async fn run(args: Vec<String>) -> i32 {
    let prepared = match crate::cli_shared::prepare(crate::cli_shared::CliTool::Helm, args) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    run_prepared(&prepared.opts).await
}

/// Dispatch an already-prepared helm invocation. The
/// `kubectl-oxide helm ...` subcommand delegates here with
/// opts from the shared prepare, so normalization and its
/// error messages happen exactly once.
pub(crate) async fn run_prepared(opts: &crate::kubectl::GlobalOpts) -> i32 {
    crate::cli_shared::finish(cli::cmd_helm(opts).await)
}
