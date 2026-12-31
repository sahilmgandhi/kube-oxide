// SPDX-License-Identifier: Apache-2.0
//! Shared global-opts surface and post-parse validation.
//! Flag parsing itself is the clap front-end in `clap_front` (#84).

use super::*;
mod validate_args;
pub(crate) use validate_args::*;
mod validate_rest;
pub(crate) use validate_rest::*;
mod globals;
pub(crate) use globals::*;
#[cfg(test)]
mod tests;

#[derive(Default, Debug, Clone)]
pub struct GlobalOpts {
    pub namespace: Option<String>,
    pub all_namespaces: bool,
    pub output: Option<String>,
    pub selector: Option<String>,
    pub field_selector: Option<String>,
    pub sort_by: Option<String>,
    pub show_labels: bool,
    pub no_headers: bool,
    pub watch: bool,
    /// `--watch`/`-w` was given explicitly (rollout status defaults
    /// to watching, so it must tell `--watch=false` from unset).
    pub watch_set: bool,
    pub watch_only: bool,
    pub color: bool,
    pub show_managed_fields: bool,
    pub ignore_not_found: bool,
    /// `--ignore-not-found` given explicitly (delete --all/selector
    /// defaults it true unless explicitly false, #143).
    pub ignore_not_found_set: bool,
    pub filename: Vec<String>,
    pub dry_run: Option<String>,
    pub context: Option<String>,
    pub kubeconfig: Option<String>,
    pub cluster: Option<String>,
    pub user: Option<String>,
    pub impersonate: Option<String>,
    pub impersonate_groups: Vec<String>,
    pub token: Option<String>,
    /// `--token-file PATH` global (#121): bearer token read from
    /// a file at connect time, like kubectl.
    pub token_file: Option<String>,
    pub insecure: bool,
    /// `--insecure-skip-tls-verify` was given explicitly (config
    /// set-cluster must tell `=false` from unset).
    pub insecure_set: bool,
    pub server: Option<String>,
    /// Standard kubectl connection globals (#126).
    pub request_timeout: Option<String>,
    /// `-v`/`--v` verbosity level (validated, not yet acted on:
    /// there is no klog-style request logging to raise).
    pub verbosity: Option<String>,
    pub certificate_authority: Option<String>,
    pub client_certificate: Option<String>,
    pub client_key: Option<String>,
    pub impersonate_uid: Option<String>,
    pub cache_dir: Option<String>,
    pub tls_server_name: Option<String>,
    /// Helm persistent `--debug` (#105).
    pub debug: bool,
    pub rest: Vec<String>,
    /// Helm values files in CLI order (-f/--values interleaved).
    pub ordered_values: Vec<String>,
    /// Verbatim argv after `--` (exec/run/debug command).
    pub after_dashdash: Vec<String>,
    /// Typed per-command options (#84), populated by
    /// `parse_args_for` after the clap parse. `Unknown` for
    /// plugin commands / manually built opts.
    pub typed: super::typed::TypedCommand,
    /// Captured-output sink (MCP in-process writes): when set,
    /// `emit` appends here instead of printing to stdout, which
    /// is the MCP protocol channel. CLI leaves it None.
    pub capture: Option<std::sync::Arc<std::sync::Mutex<String>>>,
    /// Manifest text for `-f -` when stdin is not available
    /// (MCP apply); CLI reads real stdin.
    pub stdin_manifest: Option<String>,
}

impl GlobalOpts {
    /// One output line: captured for MCP, printed for CLI.
    pub(crate) fn emit(&self, line: &str) {
        match &self.capture {
            Some(sink) => {
                // Captured output is an MCP response, not a
                // terminal: cap it so a drain/apply/helm run
                // over a huge cluster cannot buffer unbounded
                // text (and then serialize it twice).
                const MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;
                let mut buf = sink.lock().unwrap_or_else(|e| e.into_inner());
                const TRUNCATED: &str = "... [captured output truncated]\n";
                if buf.ends_with(TRUNCATED) {
                    return;
                }
                if buf.len() + line.len() + 1 > MAX_CAPTURE_BYTES {
                    buf.push_str(TRUNCATED);
                    return;
                }
                buf.push_str(line);
                buf.push('\n');
            }
            None => println!("{line}"),
        }
    }
}

pub(crate) fn parse_bool(flag: &str, value: Option<&str>) -> Result<bool> {
    // pflag uses strconv.ParseBool: 1/t/T/TRUE/true/True and
    // 0/f/F/FALSE/false/False (yes/no kept as leniency).
    match value {
        None | Some("true" | "True" | "TRUE" | "t" | "T" | "1" | "yes") => Ok(true),
        Some("false" | "False" | "FALSE" | "f" | "F" | "0" | "no") => Ok(false),
        Some(other) => bail!("error: invalid boolean value \"{other}\" for {flag}"),
    }
}

pub fn parse_args_for(command: &str, args: &[String]) -> Result<GlobalOpts> {
    let mut opts = super::clap_front::parse(command, args)?;
    if opts.output.is_none() {
        for (name, value) in super::kuberc_defaults(command) {
            if name == "output" {
                opts.output = Some(value);
            }
        }
    }
    Ok(opts)
}

/// `-k/--kustomize DIR` value from `rest` (space, `=`, and
/// attached `-kDIR` forms; last wins, pflag semantics).
pub(crate) fn kustomize_dir(opts: &GlobalOpts) -> Option<String> {
    let mut result = None;
    let mut iter = opts.rest.iter().take_while(|a| a.as_str() != "--");
    while let Some(arg) = iter.next() {
        if arg == "-k" || arg == "--kustomize" {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some(value) = arg
            .strip_prefix("--kustomize=")
            .or_else(|| arg.strip_prefix("-k="))
        {
            result = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("-k").filter(|v| !v.is_empty()) {
            result = Some(value.to_string());
        }
    }
    result
}

/// Upstream FilenameOptions conflicts, shared by get/describe/
/// delete/apply: `-k` excludes `-f` (and `-R`, except apply
/// where `-R -k` has long parsed here); a manifest source
/// (`-f`/`-k`) excludes positional resource names. Returns the
/// kustomize directory when `-k` was given.
pub(crate) fn validate_filename_options(
    opts: &GlobalOpts,
    pos: &[String],
    kustomize_recursive_ok: bool,
) -> Result<Option<String>> {
    let kustomize = kustomize_dir(opts);
    if let Some(dir) = &kustomize {
        if dir.is_empty() {
            bail!("error: flag -k/--kustomize needs a value");
        }
        if !opts.filename.is_empty() {
            bail!("error: -k/--kustomize and -f/--filename cannot be specified together");
        }
        if !kustomize_recursive_ok && (opts.has("--recursive") || opts.has("-R")) {
            bail!("error: -k/--kustomize and -R/--recursive cannot be specified together");
        }
    }
    if (!opts.filename.is_empty() || kustomize.is_some()) && !pos.is_empty() {
        // Mixing them must not silently ignore the file/dir.
        bail!("error: -f/--filename and resource names cannot be specified together");
    }
    Ok(kustomize)
}
