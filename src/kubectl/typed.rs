// SPDX-License-Identifier: Apache-2.0
//! Typed per-command option structs (#84).
//!
//! These structs are the flag-shape source of truth: the clap
//! front-end in `clap_front` generates each command's clap
//! `Command` from the struct definition (local flags) plus the
//! shared global flags, parses argv with clap, and populates
//! [`GlobalOpts::typed`] with the command's typed struct.
//! Dispatch in mod.rs matches on that enum, and command bodies
//! read typed fields instead of `opts.has("--foo")` /
//! `opts.flag("--foo")` string lookups where they have been
//! migrated.
//!
//! `from_opts` conversion deliberately replicates the exact
//! semantics of the string lookups it replaces (last bool wins,
//! short-flag clusters only where the command already accepted
//! them), reading the `rest` occurrence list the clap front-end
//! reconstructs.
use super::*;
use clap::{Args, Parser};
#[macro_use]
mod kubectl_args;
pub(crate) use kubectl_args::*;
#[macro_use]
mod helm_args;
pub(crate) use helm_args::*;
mod krew_args;
pub(crate) use krew_args::*;
mod typed_command;
pub(crate) use typed_command::*;
#[cfg(test)]
mod tests;

/// Global flags every kubectl command accepts, as clap models them.
#[derive(Args, Debug, Clone, Default)]
pub struct CommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short = 'l', long)]
    pub selector: Option<String>,
    #[arg(long = "field-selector")]
    pub field_selector: Option<String>,
    #[arg(long = "sort-by")]
    pub sort_by: Option<String>,
    #[arg(long = "show-labels")]
    pub show_labels: bool,
    #[arg(long = "no-headers")]
    pub no_headers: bool,
    #[arg(short, long)]
    pub watch: bool,
    #[arg(long = "watch-only")]
    pub watch_only: bool,
    #[arg(long)]
    pub color: bool,
    #[arg(long = "show-managed-fields")]
    pub show_managed_fields: bool,
    #[arg(long = "ignore-not-found")]
    pub ignore_not_found: bool,
    #[arg(short, long)]
    pub filename: Vec<String>,
    #[arg(long = "dry-run")]
    pub dry_run: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(long = "token-file")]
    pub token_file: Option<String>,
    #[arg(long = "insecure-skip-tls-verify")]
    pub insecure: bool,
    #[arg(short, long)]
    pub server: Option<String>,
    #[arg(long = "request-timeout")]
    pub request_timeout: Option<String>,
    #[arg(short = 'v', long = "v")]
    pub verbosity: Option<String>,
    #[arg(long = "certificate-authority")]
    pub certificate_authority: Option<String>,
    #[arg(long = "client-certificate")]
    pub client_certificate: Option<String>,
    #[arg(long = "client-key")]
    pub client_key: Option<String>,
    #[arg(long = "as-uid")]
    pub impersonate_uid: Option<String>,
    #[arg(long = "cache-dir")]
    pub cache_dir: Option<String>,
    #[arg(long = "tls-server-name")]
    pub tls_server_name: Option<String>,
}

impl From<&GlobalOpts> for CommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            selector: o.selector.clone(),
            field_selector: o.field_selector.clone(),
            sort_by: o.sort_by.clone(),
            show_labels: o.show_labels,
            no_headers: o.no_headers,
            watch: o.watch,
            watch_only: o.watch_only,
            color: o.color,
            show_managed_fields: o.show_managed_fields,
            ignore_not_found: o.ignore_not_found,
            filename: o.filename.clone(),
            dry_run: o.dry_run.clone(),
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            token_file: o.token_file.clone(),
            insecure: o.insecure,
            server: o.server.clone(),
            request_timeout: o.request_timeout.clone(),
            verbosity: o.verbosity.clone(),
            certificate_authority: o.certificate_authority.clone(),
            client_certificate: o.client_certificate.clone(),
            client_key: o.client_key.clone(),
            impersonate_uid: o.impersonate_uid.clone(),
            cache_dir: o.cache_dir.clone(),
            tls_server_name: o.tls_server_name.clone(),
        }
    }
}

/// Globals helm honors (validate_globals in opts.rs). No `-s`:
/// `helm template -s` is `--show-only`, not `--server`.
#[derive(Args, Debug, Clone, Default)]
pub struct HelmCommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short, long = "filename")]
    pub filename: Vec<String>,
    #[arg(long = "dry-run")]
    pub dry_run: Option<String>,
    #[arg(long = "ignore-not-found")]
    pub ignore_not_found: bool,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(long = "token-file")]
    pub token_file: Option<String>,
    #[arg(long)]
    pub server: Option<String>,
    #[arg(long = "request-timeout")]
    pub request_timeout: Option<String>,
    #[arg(short = 'v', long = "v")]
    pub verbosity: Option<String>,
    #[arg(long = "certificate-authority")]
    pub certificate_authority: Option<String>,
    #[arg(long = "client-certificate")]
    pub client_certificate: Option<String>,
    #[arg(long = "client-key")]
    pub client_key: Option<String>,
    #[arg(long = "as-uid")]
    pub impersonate_uid: Option<String>,
    #[arg(long = "cache-dir")]
    pub cache_dir: Option<String>,
    #[arg(long = "tls-server-name")]
    pub tls_server_name: Option<String>,
}

impl From<&GlobalOpts> for HelmCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            filename: o.filename.clone(),
            dry_run: o.dry_run.clone(),
            ignore_not_found: o.ignore_not_found,
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            token_file: o.token_file.clone(),
            server: o.server.clone(),
            request_timeout: o.request_timeout.clone(),
            verbosity: o.verbosity.clone(),
            certificate_authority: o.certificate_authority.clone(),
            client_certificate: o.client_certificate.clone(),
            client_key: o.client_key.clone(),
            impersonate_uid: o.impersonate_uid.clone(),
            cache_dir: o.cache_dir.clone(),
            tls_server_name: o.tls_server_name.clone(),
        }
    }
}

/// Globals stern honors. No `-f`: stern's `-f` is `--follow`.
#[derive(Args, Debug, Clone, Default)]
pub struct SternCommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short = 'l', long)]
    pub selector: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(long = "token-file")]
    pub token_file: Option<String>,
    #[arg(short, long)]
    pub server: Option<String>,
    #[arg(long = "request-timeout")]
    pub request_timeout: Option<String>,
    #[arg(short = 'v', long = "v")]
    pub verbosity: Option<String>,
    #[arg(long = "certificate-authority")]
    pub certificate_authority: Option<String>,
    #[arg(long = "client-certificate")]
    pub client_certificate: Option<String>,
    #[arg(long = "client-key")]
    pub client_key: Option<String>,
    #[arg(long = "as-uid")]
    pub impersonate_uid: Option<String>,
    #[arg(long = "cache-dir")]
    pub cache_dir: Option<String>,
    #[arg(long = "tls-server-name")]
    pub tls_server_name: Option<String>,
}

impl From<&GlobalOpts> for SternCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            selector: o.selector.clone(),
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            token_file: o.token_file.clone(),
            server: o.server.clone(),
            request_timeout: o.request_timeout.clone(),
            verbosity: o.verbosity.clone(),
            certificate_authority: o.certificate_authority.clone(),
            client_certificate: o.client_certificate.clone(),
            client_key: o.client_key.clone(),
            impersonate_uid: o.impersonate_uid.clone(),
            cache_dir: o.cache_dir.clone(),
            tls_server_name: o.tls_server_name.clone(),
        }
    }
}

/// Globals tree/capacity/popeye honor.
#[derive(Args, Debug, Clone, Default)]
pub struct ToolCommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(long = "no-headers")]
    pub no_headers: bool,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(long = "token-file")]
    pub token_file: Option<String>,
    #[arg(short, long)]
    pub server: Option<String>,
    #[arg(long = "request-timeout")]
    pub request_timeout: Option<String>,
    #[arg(short = 'v', long = "v")]
    pub verbosity: Option<String>,
    #[arg(long = "certificate-authority")]
    pub certificate_authority: Option<String>,
    #[arg(long = "client-certificate")]
    pub client_certificate: Option<String>,
    #[arg(long = "client-key")]
    pub client_key: Option<String>,
    #[arg(long = "as-uid")]
    pub impersonate_uid: Option<String>,
    #[arg(long = "cache-dir")]
    pub cache_dir: Option<String>,
    #[arg(long = "tls-server-name")]
    pub tls_server_name: Option<String>,
}

impl From<&GlobalOpts> for ToolCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            no_headers: o.no_headers,
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            token_file: o.token_file.clone(),
            server: o.server.clone(),
            request_timeout: o.request_timeout.clone(),
            verbosity: o.verbosity.clone(),
            certificate_authority: o.certificate_authority.clone(),
            client_certificate: o.client_certificate.clone(),
            client_key: o.client_key.clone(),
            impersonate_uid: o.impersonate_uid.clone(),
            cache_dir: o.cache_dir.clone(),
            tls_server_name: o.tls_server_name.clone(),
        }
    }
}

/// Globals ctx/ns honor.
#[derive(Args, Debug, Clone, Default)]
pub struct CtxNsCommonArgs {
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
}

impl From<&GlobalOpts> for CtxNsCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            kubeconfig: o.kubeconfig.clone(),
            context: o.context.clone(),
        }
    }
}

/// Globals conform/validate honor.
#[derive(Args, Debug, Clone, Default)]
pub struct ConformCommonArgs {
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short, long)]
    pub filename: Vec<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
}

impl From<&GlobalOpts> for ConformCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            output: o.output.clone(),
            filename: o.filename.clone(),
            kubeconfig: o.kubeconfig.clone(),
            context: o.context.clone(),
        }
    }
}

/// Globals kubecm honors.
#[derive(Args, Debug, Clone, Default)]
pub struct KubecmCommonArgs {
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short, long)]
    pub filename: Vec<String>,
}

impl From<&GlobalOpts> for KubecmCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            output: o.output.clone(),
            filename: o.filename.clone(),
        }
    }
}

/// Krew honors no kubectl globals.
#[derive(Args, Debug, Clone, Default)]
pub struct NoCommonArgs {}

impl From<&GlobalOpts> for NoCommonArgs {
    fn from(_o: &GlobalOpts) -> Self {
        Self {}
    }
}

// Conversion helpers. These are the one place string flag names
// remain for typed commands; semantics match GlobalOpts::has/flag.
fn b(o: &GlobalOpts, aliases: &[&str]) -> bool {
    aliases.iter().any(|a| o.has(a))
}
/// Optional bool flag: None when never given (api-resources
/// --namespaced distinguishes unset=all from =true/=false).
fn ob(o: &GlobalOpts, name: &str) -> Option<bool> {
    let mut result = None;
    for a in o.rest.iter().take_while(|a| a.as_str() != "--") {
        if a == name {
            result = Some(true);
        } else if let Some(v) = a.strip_prefix(&format!("{name}=")) {
            result = Some(!matches!(
                v,
                "false" | "False" | "FALSE" | "f" | "F" | "0" | "no"
            ));
        }
    }
    result
}
fn v(o: &GlobalOpts, aliases: &[&str]) -> Option<String> {
    // pflag semantics: the last occurrence in argv order wins,
    // regardless of which alias spelled it.
    let mut result = None;
    let mut iter = o.rest.iter().take_while(|a| a.as_str() != "--");
    while let Some(arg) = iter.next() {
        if aliases.contains(&arg.as_str()) {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some((flag, value)) = arg.split_once('=')
            && aliases.contains(&flag)
        {
            result = Some(value.to_string());
        } else if let Some(alias) = aliases
            .iter()
            .find(|a| a.len() == 2 && arg.starts_with(*a) && arg.len() > 2)
        {
            // Attached short value: -cfoo.
            result = Some(arg[alias.len()..].to_string());
        }
    }
    result
}
fn vs(o: &GlobalOpts, name: &str) -> Vec<String> {
    o.flag_all(name)
}
fn pos(o: &GlobalOpts) -> Vec<String> {
    positionals(&o.rest)
}
fn pos_skip(o: &GlobalOpts, n: usize) -> Vec<String> {
    positionals(o.rest.get(n..).unwrap_or(&[]))
}
fn after(o: &GlobalOpts) -> Vec<String> {
    o.after_dashdash.clone()
}
