// SPDX-License-Identifier: Apache-2.0
//! Typed per-command option structs (#84, incremental clap migration).
//!
//! The hand-rolled parser in opts.rs remains the argv front-end
//! (kubectl allows flags anywhere, plugins, `--` verbatim, etc.),
//! but main commands now convert into strongly-typed structs so
//! field access is compile-checked instead of `opts.has("--foo")`
//! string lookups. New commands should add a struct here; the
//! long-term goal is clap-derive parsing per binary.

use super::*;

// Incremental migration: structs are converted/tested now, dispatch
// wiring lands command-by-command.
#[allow(dead_code)]
const _TYPED_WIP: () = ();
use clap::{Args, Parser};

/// Shared connection/output flags, as clap would model them.
#[allow(dead_code)]
#[derive(Args, Debug, Clone, Default)]
pub struct CommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
}

impl From<&GlobalOpts> for CommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
        }
    }
}

#[allow(dead_code)]
#[derive(Parser, Debug, Clone, Default)]
#[command(name = "kubectl-oxide get", disable_help_flag = true)]
pub struct GetArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    #[arg(short = 'l', long = "selector")]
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
    #[arg(long = "ignore-not-found")]
    pub ignore_not_found: bool,
    pub resources: Vec<String>,
}

impl GetArgs {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        Self {
            common: o.into(),
            selector: o.selector.clone(),
            field_selector: o.field_selector.clone(),
            sort_by: o.sort_by.clone(),
            show_labels: o.show_labels,
            no_headers: o.no_headers,
            watch: o.watch,
            ignore_not_found: o.ignore_not_found,
            resources: positionals(&o.rest),
        }
    }
}

#[allow(dead_code)]
#[derive(Parser, Debug, Clone, Default)]
#[command(name = "kubectl-oxide delete", disable_help_flag = true)]
pub struct DeleteArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    #[arg(short = 'l', long = "selector")]
    pub selector: Option<String>,
    #[arg(long)]
    pub all: bool,
    #[arg(long = "ignore-not-found")]
    pub ignore_not_found: bool,
    #[arg(long = "dry-run")]
    pub dry_run: Option<String>,
    pub resources: Vec<String>,
}

impl DeleteArgs {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        Self {
            common: o.into(),
            selector: o.selector.clone(),
            all: o.has("--all"),
            ignore_not_found: o.ignore_not_found,
            dry_run: o.dry_run.clone(),
            resources: positionals(&o.rest),
        }
    }
}

#[allow(dead_code)]
#[derive(Parser, Debug, Clone, Default)]
#[command(name = "kubectl-oxide logs", disable_help_flag = true)]
pub struct LogsArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    #[arg(short, long)]
    pub container: Option<String>,
    #[arg(short, long)]
    pub follow: bool,
    #[arg(long)]
    pub tail: Option<i64>,
    #[arg(short, long)]
    pub previous: bool,
    #[arg(long)]
    pub timestamps: bool,
    pub pod: Option<String>,
}

impl LogsArgs {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        Self {
            common: o.into(),
            container: o.flag("-c").or_else(|| o.flag("--container")),
            follow: o.has("-f") || o.has("--follow"),
            tail: o.flag("--tail").and_then(|v| v.parse().ok()),
            previous: o.has("-p") || o.has("--previous"),
            timestamps: o.has("--timestamps"),
            pod: positionals(&o.rest).into_iter().next(),
        }
    }
}

#[allow(dead_code)]
#[derive(Parser, Debug, Clone, Default)]
#[command(name = "helm-oxide template", disable_help_flag = true)]
pub struct HelmTemplateArgs {
    pub release: Option<String>,
    pub chart: Option<String>,
    #[arg(short = 'f', long = "values")]
    pub values: Vec<String>,
    #[arg(long = "set")]
    pub set: Vec<String>,
    #[arg(short, long)]
    pub namespace: Option<String>,
}

impl HelmTemplateArgs {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        let pos = positionals(&o.rest);
        Self {
            release: pos.first().cloned(),
            chart: pos.get(1).cloned(),
            values: o.ordered_values.clone(),
            set: o.flag_all("--set"),
            namespace: o.namespace.clone(),
        }
    }
}

#[allow(dead_code)]
#[derive(Parser, Debug, Clone, Default)]
#[command(name = "krew-oxide install", disable_help_flag = true)]
pub struct KrewInstallArgs {
    pub plugins: Vec<String>,
}

impl KrewInstallArgs {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        Self {
            plugins: positionals(&o.rest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Incremental migration: structs are converted/tested now, dispatch
    // wiring lands command-by-command.
    #[allow(dead_code)]
    const _TYPED_WIP: () = ();

    fn opts(args: &[&str]) -> GlobalOpts {
        opts_for("", args)
    }
    fn opts_for(cmd: &str, args: &[&str]) -> GlobalOpts {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn typed_get_delete_logs() {
        let g = GetArgs::from_opts(&opts_for(
            "get",
            &["pods", "-A", "-l", "app=x", "--ignore-not-found"],
        ));
        assert!(g.common.all_namespaces && g.ignore_not_found);
        assert_eq!(g.selector.as_deref(), Some("app=x"));
        assert_eq!(g.resources, ["pods"]);
        let d = DeleteArgs::from_opts(&opts_for("delete", &["pod", "x", "--dry-run=client"]));
        assert_eq!(d.dry_run.as_deref(), Some("client"));
        let l = LogsArgs::from_opts(&opts_for(
            "logs",
            &["mypod", "-c", "main", "--tail=50", "-f"],
        ));
        assert_eq!(l.pod.as_deref(), Some("mypod"));
        assert_eq!(l.tail, Some(50));
        assert!(l.follow);
    }

    #[test]
    fn typed_helm_krew_and_clap_parse() {
        let h = HelmTemplateArgs::from_opts(&opts(&["rel", "chart", "--set", "a=1"]));
        assert_eq!(h.chart.as_deref(), Some("chart"));
        assert_eq!(h.set, ["a=1"]);
        // clap derive actually parses argv for these structs.
        let g = GetArgs::try_parse_from(["get", "pods", "-A"]).unwrap();
        assert!(g.common.all_namespaces);
        assert!(GetArgs::try_parse_from(["get", "--bogus"]).is_err());
    }
}
