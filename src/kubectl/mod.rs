// SPDX-License-Identifier: Apache-2.0
//! kubectl port: the `kubectl-oxide`/`ko-ctl` symlink names and
//! `kube-oxide kubectl` (also `kubectl-oxide helm|krew`).
//!
//! Differential-tested against real kubectl on the envtest cluster. Shares the resource registry
//! and dynamic client with the TUI.

pub(crate) use anyhow::{Result, bail};
pub(crate) use clap::Parser;
pub(crate) use serde_json::{Value, json};

pub(crate) use crate::cli::Cli;
pub(crate) use crate::client::{KubeClient, TableData, TableResult};
pub(crate) use crate::resource::{
    Gvr, Resolved, ResourceDef, columns_for, now_unix, obj_name, obj_namespace, registry, resolve,
    row_for,
};

mod cluster;
mod config;
mod conform;
mod debug;
mod describe;
mod get;
mod helm_cmd;
mod helpers;
mod krew_cmd;
mod kustomize;
mod opts;
mod tools;
pub mod typed;
mod write;

pub(crate) use cluster::*;
pub(crate) use config::*;
pub(crate) use conform::*;
pub(crate) use debug::*;
pub(crate) use get::*;
pub(crate) use helm_cmd::*;
pub(crate) use helpers::*;
pub(crate) use krew_cmd::*;
pub(crate) use kustomize::*;
pub(crate) use opts::*;
pub(crate) use tools::*;
pub(crate) use write::*;

// Crate-internal API preserved from the monolithic module (#90).
pub(crate) use crate::util::{base64_encode, sha256_hex};
pub(crate) use describe::{describe_kubectl, three_way_patch};
pub(crate) use get::parse_type_names;
pub(crate) use helpers::{jsonpath, selector_matches};
pub(crate) use kustomize::go_template;
pub(crate) use opts::{GlobalOpts, parse_args_for};
pub(crate) use write::{flag_value, positionals};

pub(crate) fn print_help() {
    print_help_for(&[]);
}

/// Per-command usage (#29): `help <cmd>`, `<cmd> --help`,
/// `helm help <sub>`, `krew help <sub>` all print the specific
/// usage offline. Returns false for an unknown topic.
pub(crate) fn print_help_for(topic: &[String]) -> bool {
    let usage = match topic {
        [] => {
            let prog = std::env::args()
                .next()
                .as_deref()
                .map(|a| {
                    std::path::Path::new(a)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "kubectl-oxide".into())
                })
                .unwrap_or_else(|| "kubectl-oxide".into());
            println!("{prog} controls the Kubernetes cluster manager (Rust port of kubectl).\n");
            println!("Commands:");
            for cmd in KUBECTL_COMMANDS {
                println!("  {cmd}");
            }
            println!("  helm, krew (also the helm-oxide / krew-oxide symlink names)");
            println!(
                "\nGlobal flags: -n/--namespace, -A/--all-namespaces, -o/--output, -l/--selector, --context/--kube-context, --kubeconfig, --cluster, --user, --as, --as-group, --token, --server, --insecure-skip-tls-verify, --color"
            );
            println!("Run `{prog} help <command>` for command usage.");
            return true;
        }
        [cmd] => match cmd.as_str() {
            "get" => {
                "get TYPE [NAME...] | get -f FILE|-|DIR|URL|GLOB [-R] | get -k DIR [-o json|yaml|wide|name|jsonpath=...] [-l selector] [-A] [-w] [--sort-by field] [--show-labels] [--no-headers] [--ignore-not-found]"
            }
            "describe" => {
                "describe TYPE [NAME...] | describe -f FILE|-|DIR|URL|GLOB [-R] | describe -k DIR"
            }
            "create" => {
                "create -f FILE | create namespace|configmap|secret|serviceaccount|deployment|job|cronjob|service|token NAME [flags]"
            }
            "apply" => {
                "apply -f FILE|-k DIR [--server-side] [--prune -l selector] [--force-conflicts] [-R] [--dry-run=client|server]"
            }
            "delete" => {
                "delete TYPE NAME... | delete -f FILE|-|DIR|URL|GLOB [-R] | delete -k DIR [--all] [-l selector] [--cascade background|foreground|orphan] [--wait[=false]] [--timeout DURATION] [--force] [--grace-period N] [-o name|json|yaml|jsonpath=...] [--ignore-not-found] [--dry-run=client|server]"
            }
            "edit" => "edit TYPE NAME",
            "patch" => "patch TYPE NAME -p PATCH [--type strategic|merge|json]",
            "replace" => "replace -f FILE [--force]",
            "scale" => "scale TYPE NAME --replicas N",
            "rollout" => {
                "rollout status|history|restart|pause|resume|undo TYPE NAME [--timeout S] [--to-revision N]"
            }
            "set" => "set image|env|resources TYPE NAME [KEY=VALUE...] [--limits L] [--requests R]",
            "expose" => {
                "expose TYPE NAME --port P [--target-port P] [--type ClusterIP|NodePort|LoadBalancer] [--name NAME]"
            }
            "run" => {
                "run NAME --image IMAGE [--restart Always|OnFailure|Never] [--port P] [--command] [-- CMD...]"
            }
            "autoscale" => "autoscale TYPE NAME --min N --max N [--cpu-percent N]",
            "wait" => "wait TYPE NAME --for=condition=Ready|delete|jsonpath=... [--timeout S]",
            "diff" => "diff -f FILE",
            "label" => "label TYPE NAME KEY=VALUE... [--overwrite]",
            "annotate" => "annotate TYPE NAME KEY=VALUE... [--overwrite]",
            "logs" => {
                "logs POD [-c CONTAINER] [--all-containers] [-f] [-p] [--tail N] [--since S] [--timestamps] [--prefix] [-l selector]"
            }
            "exec" => "exec POD [-c CONTAINER] [-i] [-t] -- CMD...",
            "attach" => "attach POD [-c CONTAINER] [-i] [-t]",
            "port-forward" => "port-forward TYPE/NAME [LOCAL:]REMOTE... [--address ADDR]",
            "cp" => "cp SRC DST [-c CONTAINER]  (pod path: [NS/]POD:/path)",
            "stern" => {
                "stern QUERY [-c CONTAINER-REGEX] [-l selector] [--tail N] [--since S] [--timestamps] [--include RE] [--exclude RE] [--no-follow]"
            }
            "tree" => "tree TYPE NAME",
            "capacity" => "capacity [--util] [--pods] [-o json]",
            "ctx" => "ctx [CONTEXT|-] [-d CONTEXT...] [-u] [-c] [NEW=OLD]",
            "ns" => "ns [NAMESPACE|-] [-u] [-c]",
            "popeye" => "popeye [-A] [-o json|yaml]",
            "conform" | "validate" => {
                "conform FILE... [-f FILE] [-o json] [-summary] [-ignore-missing-schemas] [--kubernetes-version V] [--live]"
            }
            "kubecm" => "kubecm merge FILE... [-f FILE] [-o OUTPUT]",
            "alpha" => "alpha events|debug ...",
            "debug" => "debug POD|node/NODE [--image IMAGE] [-c CONTAINER] [-i] [-t] [-- CMD...]",
            "proxy" => "proxy [--port P] [--address ADDR]",
            "top" => "top pods|nodes [-A]",
            "events" => "events [-A] [-w]",
            "explain" => "explain TYPE[.FIELD...] [--recursive]",
            "api-resources" => {
                "api-resources [-o wide|name|json|yaml] [--api-group GROUP] [--namespaced[=true|false]] [--verbs list,get] [--categories all] [--sort-by=name|kind] [--cached=false] [--no-headers]"
            }
            "api-versions" => "api-versions",
            "cluster-info" => "cluster-info",
            "version" => "version [--client]",
            "auth" => "auth can-i VERB RESOURCE | auth can-i --list | auth whoami",
            "cordon" => "cordon NODE...",
            "uncordon" => "uncordon NODE...",
            "drain" => {
                "drain NODE [--ignore-daemonsets] [--delete-emptydir-data] [--force] [--timeout S]"
            }
            "taint" => "taint NODE KEY=VALUE:EFFECT... [--overwrite]",
            "certificate" => "certificate approve|deny CSR...",
            "config" => {
                "config view [--minify] [--flatten] [--raw] | current-context | get-contexts | use-context NAME | set-context NAME [--current] | delete-context NAME | rename-context OLD NEW | set-cluster NAME --server URL | set-credentials NAME | unset PATH"
            }
            "completion" => "completion bash|zsh|fish",
            "kustomize" => "kustomize DIR",
            "helm" => {
                return {
                    println!("helm-oxide: the Kubernetes package manager (Rust port of Helm).\n");
                    println!("Commands:");
                    for c in [
                        "template",
                        "lint",
                        "show",
                        "install",
                        "upgrade",
                        "uninstall",
                        "list",
                        "history",
                        "status",
                        "get",
                        "rollback",
                        "repo",
                        "search",
                        "package",
                        "pull",
                        "create",
                        "env",
                        "dependency",
                        "test",
                        "registry",
                        "plugin",
                        "verify",
                        "version",
                        "completion",
                    ] {
                        println!("  {c}");
                    }
                    let plugins = list_plugins(&helm_plugins_dir());
                    if !plugins.is_empty() {
                        println!("\nPlugins:");
                        for (meta, _) in &plugins {
                            println!(
                                "  {}{}",
                                meta.name,
                                if meta.description.is_empty() {
                                    String::new()
                                } else {
                                    format!(" - {}", crate::ui::clean_text(&meta.description))
                                }
                            );
                        }
                    }
                    println!("\nRun `helm-oxide help <command>` for command usage.");
                    true
                };
            }
            "krew" => {
                return {
                    println!("krew-oxide: kubectl plugin manager (Rust port of Krew).\n");
                    println!("Commands:");
                    for c in [
                        "index",
                        "update",
                        "search",
                        "info",
                        "list",
                        "install",
                        "uninstall",
                        "upgrade",
                        "version",
                    ] {
                        println!("  {c}");
                    }
                    println!("\nRun `krew-oxide help <command>` for command usage.");
                    true
                };
            }
            "plugin" => "plugin list",
            _ => return false,
        },
        [cmd, sub] if cmd == "helm" => match sub.as_str() {
            "template" => {
                "helm template [RELEASE] CHART [--generate-name] [-f VALUES] [--set K=V] [--show-only FILE] [--output-dir DIR] [--include-crds] [--skip-tests] [--version V] [--kube-version V]"
            }
            "lint" => "helm lint CHART [-f VALUES] [--set K=V]",
            "show" => "helm show chart|values|readme|crds|all CHART [--version V]",
            "install" => {
                "helm install RELEASE CHART [-n NS] [--create-namespace] [--generate-name] [--replace] [-f VALUES] [--set K=V] [--wait] [--atomic] [--timeout S] [--dry-run]"
            }
            "upgrade" => {
                "helm upgrade RELEASE CHART [--install] [--reuse-values] [-f VALUES] [--set K=V] [--wait] [--atomic] [--timeout S] [--dry-run]"
            }
            "uninstall" => "helm uninstall RELEASE [-n NS] [--keep-history] [--dry-run]",
            "list" | "ls" => "helm list [-n NS] [-A] [-o json|yaml]",
            "history" => "helm history RELEASE [-n NS]",
            "status" => "helm status RELEASE [-n NS]",
            "get" => "helm get manifest|values|notes|hooks|metadata|all RELEASE [--all]",
            "rollback" => "helm rollback RELEASE [REVISION]",
            "repo" => "helm repo add NAME URL [--force-update] | list | update | remove NAME",
            "search" => "helm search repo KEYWORD [-o json|yaml]",
            "package" => "helm package CHART [-d DIR]",
            "pull" => "helm pull CHART [--version V] [-d DIR] [--untar] [--plain-http]",
            "create" => "helm create NAME",
            "env" => "helm env",
            "dependency" | "dependencies" => "helm dependency list|update|build CHART",
            "test" => "helm test RELEASE [-n NS]",
            "registry" => "helm registry login|logout HOST [-u USER] [-p PASSWORD] [--plain-http]",
            "plugin" => "helm plugin list | install SOURCE | uninstall NAME... | update [NAME...]",
            "verify" => "helm verify CHART.tgz [--keyring FILE]",
            "version" => "helm version",
            "completion" => "helm completion bash|zsh|fish",
            "help" => "helm help [subcommand]",
            _ => return false,
        },
        [cmd, sub, nested] if cmd == "helm" => match (sub.as_str(), nested.as_str()) {
            ("registry", "login") => {
                "helm registry login HOST [-u USER] [-p PASSWORD] [--plain-http] [--ca-file FILE] [--cert-file FILE] [--key-file FILE]"
            }
            ("registry", "logout") => "helm registry logout HOST",
            ("plugin", "list") => "helm plugin list",
            ("plugin", "install") => "helm plugin install SOURCE",
            ("plugin", "uninstall") => "helm plugin uninstall NAME...",
            ("plugin", "update") => "helm plugin update [NAME...]",
            ("repo", "add") => "helm repo add NAME URL [--force-update] [--plain-http]",
            ("repo", "list") => "helm repo list",
            ("repo", "update") => "helm repo update [REPO...]",
            ("repo", "remove") => "helm repo remove NAME...",
            ("dependency", "list") => "helm dependency list [CHART]",
            ("dependency", "update") => "helm dependency update [CHART]",
            ("dependency", "build") => "helm dependency build [CHART]",
            ("search", "repo") => "helm search repo [KEYWORD] [-o json|yaml]",
            ("search", "hub") => "helm search hub [KEYWORD] [-o json|yaml]",
            _ => return false,
        },
        [cmd, sub] if cmd == "krew" => match sub.as_str() {
            "index" => "krew index list | add NAME URL | remove NAME",
            "update" => "krew update",
            "search" => "krew search [KEYWORD]",
            "info" => "krew info PLUGIN",
            "list" => "krew list",
            "install" => "krew install PLUGIN",
            "uninstall" => "krew uninstall PLUGIN",
            "upgrade" => "krew upgrade [PLUGIN...]",
            "version" => "krew version",
            "help" => "krew help [subcommand]",
            _ => return false,
        },
        _ => return false,
    };
    println!("Usage: {usage}");
    println!("\nGlobal flags may appear before or after the command. Unknown flags are errors.");
    true
}

pub async fn run(args: Vec<String>) -> i32 {
    // Before anything can open a TLS connection; in a `fips` build
    // this installs the aws-lc-rs provider and asserts FIPS mode.
    // Covers kubectl/helm/krew (all route through here).
    if let Err(e) = crate::cli_shared::install_runtime() {
        eprintln!("error: {e}");
        return 1;
    }
    let mut args = args;
    if args.first().map(|s| s.as_str()) == Some("alpha") {
        // `alpha --help`, `alpha help`, `alpha events --help`
        // print usage and exit 0, like every other command.
        let rest: Vec<&str> = args[1..].iter().map(|s| s.as_str()).collect();
        let help_topic: Option<Vec<String>> = match rest.as_slice() {
            ["--help" | "-h" | "help"] => Some(vec!["alpha".into()]),
            ["events" | "debug", "--help" | "-h"] => Some(vec![rest[0].into()]),
            ["help", topic @ ("events" | "debug")] => Some(vec![topic.to_string()]),
            _ => None,
        };
        if let Some(topic) = help_topic {
            return if print_help_for(&topic) { 0 } else { 2 };
        }
        args.remove(0);
        match args.first().map(|s| s.as_str()) {
            Some("events") | Some("debug") => {}
            _ => {
                eprintln!("error: unknown alpha subcommand (events|debug)");
                return 2;
            }
        }
    }
    // --help/-h anywhere before `--` prints per-command usage and
    // exits 0 without contacting the API server (#29).
    {
        let help_flag = args
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| matches!(a.as_str(), "--help" | "-h" | "--help=true"));
        if args.is_empty() {
            print_help();
            return 0;
        }
        if args[0] == "help" {
            return if print_help_for(&args[1..]) {
                0
            } else {
                eprintln!("error: unknown help topic \"{}\"", args[1..].join(" "));
                2
            };
        }
        if matches!(args[0].as_str(), "helm" | "krew")
            && args.get(1).map(|s| s.as_str()) == Some("help")
        {
            let mut topic = vec![args[0].clone()];
            topic.extend_from_slice(&args[2..]);
            return if print_help_for(&topic) || (topic.len() == 3 && print_help_for(&topic[..2])) {
                0
            } else {
                eprintln!("error: unknown help topic \"{}\"", topic.join(" "));
                2
            };
        }
        if help_flag && (args[0].starts_with('-') || KNOWN_COMMANDS.contains(&args[0].as_str())) {
            let mut topic: Vec<String> = Vec::new();
            for arg in &args {
                if arg.starts_with('-') {
                    break;
                }
                topic.push(arg.clone());
                // helm registry login / plugin list: 3 levels.
                let max = if matches!(topic[0].as_str(), "helm" | "krew") {
                    3
                } else {
                    1
                };
                if topic.len() == max {
                    break;
                }
            }
            return if print_help_for(&topic) || (topic.len() == 3 && print_help_for(&topic[..2])) {
                0
            } else {
                eprintln!("error: unknown help topic \"{}\"", topic.join(" "));
                2
            };
        }
        if matches!(args[0].as_str(), "helm" | "krew")
            && args.len() == 2
            && matches!(args[1].as_str(), "--version" | "-v")
        {
            args[1] = "version".into();
        }
        if matches!(args[0].as_str(), "--version" | "-v") && args.len() == 1 {
            println!("kubectl-oxide {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
    }
    // Global flags may precede the subcommand (kubectl --context x
    // get, helm-oxide --kube-context x list). Reorder them after it
    // so one parser handles both positions.
    {
        const VALUE_GLOBALS: &[&str] = &[
            "-n",
            "--namespace",
            "-o",
            "--output",
            "-l",
            "--selector",
            "--field-selector",
            "--sort-by",
            "--context",
            "--kube-context",
            "--kubeconfig",
            "--cluster",
            "--user",
            "--as",
            "--as-group",
            "--token",
            "--server",
            "-s",
            "--color",
            "--dry-run",
            "-f",
            "--filename",
        ];
        let prefix = if matches!(args[0].as_str(), "helm" | "krew") {
            1
        } else {
            0
        };
        let mut leading: Vec<String> = Vec::new();
        let mut idx = prefix;
        while idx < args.len() && args[idx].starts_with('-') && args[idx] != "-" {
            let flag = args[idx].split('=').next().unwrap_or("").to_string();
            leading.push(args[idx].clone());
            idx += 1;
            if VALUE_GLOBALS.contains(&flag.as_str()) && !leading.last().unwrap().contains('=') {
                let needs_value = flag != "--color" && flag != "--dry-run";
                match args.get(idx) {
                    Some(value)
                        if !(flag == "--color"
                            && !matches!(value.as_str(), "always" | "never" | "auto"))
                            && !(flag == "--dry-run"
                                && !matches!(
                                    value.as_str(),
                                    "client" | "server" | "none" | "true" | "false"
                                )) =>
                    {
                        if needs_value
                            && value.starts_with('-')
                            && value.len() > 1
                            && !value[1..].starts_with(|c: char| c.is_ascii_digit())
                        {
                            eprintln!("error: flag {flag} needs a value");
                            return 2;
                        }
                        leading.push(value.clone());
                        idx += 1;
                    }
                    _ if needs_value => {
                        eprintln!("error: flag {flag} needs a value");
                        return 2;
                    }
                    _ => {}
                }
            }
        }
        // Helm plugin dispatch: leading globals belong to helm
        // (e.g. `helm -n prod <plugin>` sets HELM_NAMESPACE) and
        // must not be reordered after the plugin name, where
        // they would become plugin args.
        let helm_plugin = args[0] == "helm"
            && args
                .get(idx)
                .is_some_and(|sub| !HELM_BUILTIN_SUBCOMMANDS.contains(&sub.as_str()));
        if !leading.is_empty() && (!helm_plugin || idx >= args.len()) {
            if idx >= args.len() {
                eprintln!(
                    "error: missing command (flags given: {})",
                    leading.join(" ")
                );
                return 2;
            }
            let mut reordered: Vec<String> = args[..prefix].to_vec();
            reordered.push(args[idx].clone());
            reordered.extend(leading);
            reordered.extend_from_slice(&args[idx + 1..]);
            args = reordered;
        }
    }
    let Some(command) = args.first().cloned() else {
        print_help();
        return 0;
    };
    let opts = match parse_args_for(&command, &args[1..]) {
        Ok(opts) => {
            set_color_enabled(opts.color);
            opts
        }
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    // Dispatch through the typed command struct (#84): the variant
    // is the command, populated by parse_args_for after strict
    // flag validation. Unknown = kubectl plugin forwarding.
    let result = match &opts.typed {
        typed::TypedCommand::Get(_) => cmd_get(&opts).await,
        typed::TypedCommand::Describe(_) => cmd_describe(&opts).await,
        typed::TypedCommand::ApiResources(_) => cmd_api_resources(&opts).await,
        typed::TypedCommand::ApiVersions(_) => cmd_api_versions(&opts).await,
        typed::TypedCommand::Version(_) => cmd_version(&opts).await,
        typed::TypedCommand::ClusterInfo(_) => cmd_cluster_info(&opts).await,
        typed::TypedCommand::Events(_) => cmd_events(&opts).await,
        typed::TypedCommand::Top(_) => cmd_top(&opts).await,
        typed::TypedCommand::Auth(_) => cmd_auth(&opts).await,
        typed::TypedCommand::Explain(_) => cmd_explain(&opts).await,
        typed::TypedCommand::Cordon(_) => cmd_cordon(&opts, true).await,
        typed::TypedCommand::Uncordon(_) => cmd_cordon(&opts, false).await,
        typed::TypedCommand::Completion(_) => cmd_completion(&opts),
        typed::TypedCommand::Kustomize(_) => cmd_kustomize(&opts).await,
        typed::TypedCommand::Config(_) => cmd_config(&opts).await,
        typed::TypedCommand::Certificate(_) => cmd_certificate(&opts).await,
        typed::TypedCommand::Taint(_) => cmd_taint(&opts).await,
        typed::TypedCommand::Drain(_) => cmd_drain(&opts).await,
        typed::TypedCommand::Proxy(_) => cmd_proxy(&opts).await,
        typed::TypedCommand::Debug(_) => cmd_debug(&opts).await,
        typed::TypedCommand::Cp(_) => cmd_cp(&opts).await,
        typed::TypedCommand::PortForward(_) => cmd_port_forward(&opts).await,
        typed::TypedCommand::Attach(_) => cmd_attach(&opts).await,
        typed::TypedCommand::Exec(_) => cmd_exec(&opts).await,
        typed::TypedCommand::Logs(_) => cmd_logs(&opts).await,
        typed::TypedCommand::Label(_) => cmd_label_annotate(&opts, false).await,
        typed::TypedCommand::Annotate(_) => cmd_label_annotate(&opts, true).await,
        typed::TypedCommand::Edit(_) => cmd_edit(&opts).await,
        typed::TypedCommand::Diff(_) => cmd_diff(&opts).await,
        typed::TypedCommand::Wait(_) => cmd_wait(&opts).await,
        typed::TypedCommand::Autoscale(_) => cmd_autoscale(&opts).await,
        typed::TypedCommand::Run(_) => cmd_run(&opts).await,
        typed::TypedCommand::Expose(_) => cmd_expose(&opts).await,
        typed::TypedCommand::Set(_) => cmd_set(&opts).await,
        typed::TypedCommand::Rollout(_) => cmd_rollout(&opts).await,
        typed::TypedCommand::Scale(_) => cmd_scale(&opts).await,
        typed::TypedCommand::Patch(_) => cmd_patch(&opts).await,
        typed::TypedCommand::Delete(_) => cmd_delete(&opts).await,
        typed::TypedCommand::Replace(_) => cmd_replace(&opts).await,
        typed::TypedCommand::Apply(_) => cmd_apply(&opts).await,
        typed::TypedCommand::Create(_) => cmd_create(&opts).await,
        typed::TypedCommand::Stern(_) => cmd_stern(&opts).await,
        typed::TypedCommand::Tree(_) => cmd_tree(&opts).await,
        typed::TypedCommand::Capacity(_) => cmd_capacity(&opts).await,
        typed::TypedCommand::Ctx(_) => cmd_ctx_ns(&opts, false).await,
        typed::TypedCommand::Ns(_) => cmd_ctx_ns(&opts, true).await,
        typed::TypedCommand::Popeye(_) => cmd_popeye(&opts).await,
        typed::TypedCommand::Conform(_) => cmd_conform(&opts).await,
        typed::TypedCommand::Kubecm(_) => cmd_kubecm(&opts).await,
        typed::TypedCommand::Helm(_) => cmd_helm(&opts).await,
        typed::TypedCommand::Krew(_) => cmd_krew(&opts).await,
        typed::TypedCommand::Plugin(_) => {
            // kubectl plugin list: kubectl-* executables on PATH.
            let mut seen = std::collections::BTreeSet::new();
            if let Some(path) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path) {
                    if let Ok(entries) = std::fs::read_dir(&dir) {
                        for entry in entries.flatten() {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if name.starts_with("kubectl-") && seen.insert(name.clone()) {
                                println!(
                                    "{}/{}",
                                    crate::ui::clean_text(&dir.display().to_string()),
                                    crate::ui::clean_text(&name)
                                );
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        typed::TypedCommand::Unknown => {
            let other = command.as_str();
            if other.contains('/') || other.starts_with('-') || other.contains("..") {
                Err(anyhow::anyhow!("error: unknown command \"{other}\""))
            } else {
                // Spec: hyphens -> underscores; multi-word joins with '-'.
                let mut candidates = vec![(format!("kubectl-{}", other.replace('-', "_")), 1usize)];
                // args[1] becomes part of the executable name: a
                // slash/dot there would turn PATH lookup into
                // executing an arbitrary relative path.
                if args.len() > 1
                    && !args[1].starts_with('-')
                    && args[1]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    candidates.push((format!("kubectl-{other}-{}", args[1]), 2));
                    candidates.push((
                        format!(
                            "kubectl-{}_{}",
                            other.replace('-', "_"),
                            args[1].replace('-', "_")
                        ),
                        2,
                    ));
                }
                let mut result = None;
                for (plugin, consumed) in candidates {
                    match std::process::Command::new(&plugin)
                        .args(&args[consumed..])
                        .env_remove("KUBE_OXIDE_TOKEN")
                        .status()
                    {
                        Ok(status) => return status.code().unwrap_or(1),
                        Err(e) => result = Some(e),
                    }
                }
                let _ = result;
                Err(anyhow::anyhow!("error: unknown command \"{other}\""))
            }
        }
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            if let Some(code) = crate::util::exit_code_of(&e) {
                return code;
            }
            let message = e.to_string();
            eprintln!("{}", crate::ui::clean_lines(&format_api_error(&message)));
            if message.starts_with("error: unknown")
                || message.starts_with("error: flag")
                || message.contains("needs a value")
            {
                2
            } else {
                1
            }
        }
    }
}

pub(crate) use crate::util::format_api_error;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kustomize_generator_hash_matches_kubectl() {
        let dir = std::env::temp_dir().join(format!("kust-hash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("kustomization.yaml"),
            "configMapGenerator:\n- name: my-cfg\n  literals: [FOO=bar, NUM=42]\nsecretGenerator:\n- name: my-sec\n  literals: [USER=admin, PASS=s3cr3t]\n",
        )
        .unwrap();
        let docs = kustomize_build(&dir).unwrap();
        let names: Vec<&str> = docs.iter().map(obj_name).collect();
        assert!(names.contains(&"my-cfg-fbm84kfh86"), "{names:?}");
        assert!(names.contains(&"my-sec-h224c8cmk2"), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helm_release_secret_upstream_shape_round_trip() {
        // Oxide-written release: modifiedAt label, info.notes
        // (+ top-level), chart.templates; decoding the secret
        // payload round-trips notes/manifest like `get`.
        let release = crate::types::HelmRelease {
            name: Some("rel".into()),
            namespace: Some("ns".into()),
            version: Some(1),
            info: Some(crate::types::HelmReleaseInfo {
                status: Some("deployed".into()),
                notes: Some("hello notes".into()),
                ..Default::default()
            }),
            chart: Some(crate::types::HelmReleaseChart {
                templates: Some(vec![crate::types::HelmChartFile {
                    name: Some("templates/cm.yaml".into()),
                    data: Some(crate::helm::b64_encode(b"kind: ConfigMap")),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            manifest: Some("kind: ConfigMap\n".into()),
            notes: Some("hello notes".into()),
            ..Default::default()
        };
        let secret = helm_release_secret(&release, 1_700_000_000).unwrap();
        let labels = &secret["metadata"]["labels"];
        assert_eq!(labels["modifiedAt"], "1700000000");
        assert_eq!(labels["owner"], "helm");
        assert_eq!(labels["name"], "rel");
        assert_eq!(labels["status"], "deployed");
        assert_eq!(labels["version"], "1");
        let payload = String::from_utf8(crate::helm::b64_decode(
            secret["data"]["release"].as_str().unwrap(),
        ))
        .unwrap();
        let decoded = crate::helm::decode_release_payload(payload.trim()).unwrap();
        assert_eq!(decoded["info"]["notes"], "hello notes");
        assert_eq!(decoded["notes"], "hello notes");
        assert_eq!(
            decoded["chart"]["templates"][0]["name"],
            "templates/cm.yaml"
        );
        let back = crate::types::HelmRelease::parse(&decoded);
        assert_eq!(back.notes(), "hello notes");
        assert_eq!(back.manifest(), "kind: ConfigMap\n");
    }

    #[test]
    fn kustomize_labels_include_templates_by_default() {
        // Upstream: labels pairs land on pod templates unless
        // includeTemplates: false; selectors only when asked.
        let dir = std::env::temp_dir().join(format!("kust-labels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("deploy.yaml"),
            "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: web}\nspec:\n  selector: {matchLabels: {app: web}}\n  template:\n    metadata: {labels: {app: web}}\n    spec: {containers: [{name: web, image: nginx}]}\n",
        )
        .unwrap();
        let build = |kust: &str| {
            std::fs::write(dir.join("kustomization.yaml"), kust).unwrap();
            kustomize_build(&dir).unwrap().remove(0)
        };
        let doc = build("resources: [deploy.yaml]\nlabels:\n- pairs: {env: staging}\n");
        assert_eq!(doc.pointer("/metadata/labels/env").unwrap(), "staging");
        assert_eq!(
            doc.pointer("/spec/template/metadata/labels/env").unwrap(),
            "staging",
            "includeTemplates defaults true"
        );
        assert!(doc.pointer("/spec/selector/matchLabels/env").is_none());
        let doc = build(
            "resources: [deploy.yaml]\nlabels:\n- pairs: {env: staging}\n  includeTemplates: false\n",
        );
        assert!(doc.pointer("/spec/template/metadata/labels/env").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue73_hook_edge_cases() {
        // uninstall --timeout is a known flag.
        let opts = parse_args_for(
            "helm",
            &[
                "uninstall".into(),
                "rel".into(),
                "--timeout".into(),
                "60s".into(),
            ],
        )
        .unwrap();
        assert_eq!(opts.typed.timeout(), Some("60s"));
        // Mixed regular + hook file splits per document.
        let rendered = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: regular\n---\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: hook\n  annotations:\n    helm.sh/hook: pre-install\n";
        let docs = split_manifest_docs(rendered);
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert!(docs[0].contains("regular") && !docs[0].contains("helm.sh/hook"));
        assert!(docs[1].contains("pre-install"));
        // Job with failed pods but no Failed condition is not failed
        // yet (backoffLimit retries may still succeed).
        assert_eq!(
            job_hook_outcome(&json!({"status": {"failed": 1, "active": 0}})),
            None
        );
        assert_eq!(
            job_hook_outcome(&json!({"status": {
                "failed": 3,
                "conditions": [{"type": "Failed", "status": "True"}]
            }})),
            Some(false)
        );
        assert_eq!(
            job_hook_outcome(&json!({"status": {"succeeded": 1}})),
            Some(true)
        );
        // Install hooks run for install, not upgrade (upgrade
        // --install on a new release passes operation=install).
        let hook = json!({"kind": "Job", "metadata": {
            "name": "h", "annotations": {"helm.sh/hook": "pre-install,post-install"}
        }});
        assert!(hook_runs_for(&hook, "install"));
        assert!(!hook_runs_for(&hook, "upgrade"));
    }

    #[test]
    fn boolean_flag_equals_syntax() {
        let opts = parse_args_for("logs", &["pod".into(), "--all-containers=true".into()]).unwrap();
        assert!(matches!(&opts.typed, typed::TypedCommand::Logs(a) if a.all_containers));
        let opts =
            parse_args_for("logs", &["pod".into(), "--all-containers=false".into()]).unwrap();
        assert!(matches!(&opts.typed, typed::TypedCommand::Logs(a) if !a.all_containers));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn dry_run_space_none_and_ignored_commands() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        // Space form consumes the value (pflag), it is not a
        // positional resource name.
        let opts = parse("delete", &["pod", "web", "--dry-run", "server"]).unwrap();
        assert_eq!(opts.dry_run.as_deref(), Some("server"));
        assert_eq!(opts.rest, ["pod", "web"]);
        // --dry-run=none after =client really turns it off.
        let opts = parse(
            "apply",
            &["-f", "x.yaml", "--dry-run=client", "--dry-run=none"],
        )
        .unwrap();
        assert_eq!(opts.dry_run, None);
        // Commands that cannot honor --dry-run must reject it
        // instead of silently executing (exec/cp/config mutate).
        for (cmd, args) in [
            (
                "exec",
                &["pod", "--dry-run=client", "--", "rm", "-rf", "/"][..],
            ),
            ("cp", &["pod:/tmp/a", "./a", "--dry-run=client"][..]),
            ("config", &["use-context", "prod", "--dry-run=client"][..]),
            ("get", &["pods", "--dry-run=client"][..]),
            ("rollout", &["status", "deploy/web", "--dry-run=client"][..]),
            ("create", &["token", "sa", "--dry-run=client"][..]),
            ("edit", &["pod/web", "--dry-run=client"][..]),
            ("debug", &["pod/web", "--dry-run=client"][..]),
        ] {
            assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
        }
        // Honoring commands still accept it.
        assert!(parse("drain", &["node1", "--dry-run=server"]).is_ok());
        assert!(parse("rollout", &["restart", "deploy/web", "--dry-run=client"]).is_ok());
    }

    #[test]
    fn exec_stdin_tty_equals_and_repeated_value_last_wins() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
        };
        let opts = parse("exec", &["pod", "--stdin=false", "--tty=true", "--", "sh"]);
        assert!(
            matches!(&opts.typed, typed::TypedCommand::Exec(a) if !a.stdin && a.tty),
            "{:?}",
            opts.typed
        );
        // pflag: the last occurrence of a value flag wins.
        let opts = parse(
            "delete",
            &["pod", "web", "--grace-period=0", "--grace-period=30"],
        );
        assert!(
            matches!(&opts.typed, typed::TypedCommand::Delete(a) if a.grace_period.as_deref() == Some("30")),
            "{:?}",
            opts.typed
        );
        let opts = parse("exec", &["pod", "-c", "a", "-c", "b", "--", "sh"]);
        assert!(
            matches!(&opts.typed, typed::TypedCommand::Exec(a) if a.container.as_deref() == Some("b")),
            "{:?}",
            opts.typed
        );
    }

    #[test]
    fn strict_unknown_flags() {
        assert!(parse_args_for("get", &["pods".into(), "--bogus".into()]).is_err());
        assert!(
            parse_args_for("get", &["pods".into(), "--kube-contex".into(), "x".into()]).is_err()
        );
        assert!(
            parse_args_for(
                "helm",
                &["list".into(), "--kube-context".into(), "x".into()]
            )
            .is_ok()
        );
        assert!(parse_args_for("get", &["pods".into(), "-Z".into()]).is_err());
        assert!(
            parse_args_for(
                "exec",
                &["pod".into(), "--".into(), "ls".into(), "-la".into()]
            )
            .is_ok()
        );
        assert!(
            parse_args_for(
                "conform",
                &["-output".into(), "json".into(), "f.yaml".into()]
            )
            .is_ok()
        );
    }

    #[test]
    fn strict_per_command_flags() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        // Flag valid elsewhere, not here.
        assert!(parse("get", &["pods", "--atomic"]).is_err());
        assert!(parse("get", &["pods", "--tail", "5"]).is_err());
        assert!(parse("helm", &["list", "--set", "x=1"]).is_err());
        assert!(parse("krew", &["search", "--wait"]).is_err());
        assert!(parse("krew", &["-n", "x", "search"]).is_err());
        // Missing values.
        assert!(parse("logs", &["pod", "--since"]).is_err());
        assert!(parse("logs", &["pod", "-c"]).is_err());
        assert!(parse("get", &["pods", "--namespace"]).is_err());
        assert!(parse("get", &["pods", "--namespace", "--all-namespaces"]).is_err());
        assert!(parse("helm", &["install", "rel", "chart", "--set"]).is_err());
        assert!(parse("get", &["pods", "--output="]).is_err());
        // Boolean values validated.
        assert!(parse("get", &["pods", "--all-namespaces=banana"]).is_err());
        assert!(parse("logs", &["pod", "--all-containers=banana"]).is_err());
        assert!(parse("apply", &["-f", "x.yaml", "--dry-run=banana"]).is_err());
        // Unknown subcommands. (Helm: a non-builtin word may be
        // an installed plugin, so it parses and cmd_helm errors
        // listing subcommands when no such plugin exists.)
        assert!(parse("helm", &["bogus", "--plugin-flag", "x"]).is_ok());
        assert!(parse("krew", &["bogus"]).is_err());
        assert!(parse("config", &["bogus"]).is_err());
        assert!(parse("rollout", &["bogus", "deploy/x"]).is_err());
        // Valid forms still parse: attached, combined, inline, globals.
        assert!(parse("logs", &["pod", "-cfoo", "--tail=5", "-pf"]).is_ok());
        assert!(parse("exec", &["pod", "-it", "-c", "main", "--", "sh"]).is_ok());
        assert!(
            parse(
                "helm",
                &["install", "rel", "chart", "--set", "a=1", "--wait"]
            )
            .is_ok()
        );
        assert!(parse("helm", &["--kube-context", "x", "list"]).is_ok());
        assert!(
            parse(
                "helm",
                &[
                    "registry",
                    "login",
                    "reg.example.com",
                    "-u",
                    "alice",
                    "--insecure",
                    "--ca-file",
                    "ca.pem",
                    "--cert-file",
                    "cert.pem",
                    "--key-file",
                    "key.pem"
                ]
            )
            .is_ok()
        );
        assert!(
            parse(
                "helm",
                &[
                    "dependency",
                    "update",
                    "./chart",
                    "--username",
                    "alice",
                    "--password",
                    "s3cret",
                    "--skip-refresh",
                    "--verify",
                    "--keyring",
                    "pubring.gpg"
                ]
            )
            .is_ok()
        );
        assert!(parse("get", &["pods", "-A", "-ojson", "-lapp=web"]).is_ok());
        assert!(parse("conform", &["-summary", "-output", "json", "f.yaml"]).is_ok());
        assert!(parse("ctx", &["-d", "old"]).is_ok());
        assert!(parse("ns", &["-d", "old"]).is_err());
    }

    #[test]
    fn help_topics() {
        assert!(print_help_for(&[]));
        assert!(print_help_for(&["get".into()]));
        assert!(print_help_for(&["helm".into(), "template".into()]));
        assert!(print_help_for(&["krew".into(), "search".into()]));
        assert!(!print_help_for(&["bogus".into()]));
        assert!(!print_help_for(&["helm".into(), "bogus".into()]));
    }

    #[test]
    fn issues_49_50_51_53() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        // #49: -s show-only, -q short, values order
        let opts = parse(
            "helm",
            &["template", "rel", "./c", "-s", "templates/a.yaml"],
        )
        .unwrap();
        assert_eq!(opts.typed.helm().show_only(), vec!["templates/a.yaml"]);
        assert!(parse("helm", &["list", "-q"]).is_ok());
        assert!(parse("helm", &["list", "--short"]).is_ok());
        let opts = parse(
            "helm",
            &[
                "template", "rel", "./c", "-f", "v1.yaml", "--values", "v2.yaml", "-f", "v3.yaml",
            ],
        )
        .unwrap();
        assert_eq!(opts.ordered_values, vec!["v1.yaml", "v2.yaml", "v3.yaml"]);
        // #51 flags
        assert!(parse("create", &["job", "x", "--from=cronjob/cj"]).is_ok());
        assert!(
            parse(
                "create",
                &[
                    "service",
                    "nodeport",
                    "x",
                    "--tcp=80:8080",
                    "--node-port=30080"
                ]
            )
            .is_ok()
        );
        assert!(
            parse(
                "apply",
                &["-f", "x.yaml", "--server-side", "--field-manager=mgr"]
            )
            .is_ok()
        );
        assert!(parse("top", &["pods", "--containers"]).is_ok());
        assert!(parse("conform", &["-strict", "f.yaml"]).is_ok());
        assert!(parse("conform", &["--strict", "f.yaml"]).is_ok());
        assert!(parse("stern", &["app", "-t", "--no-follow"]).is_ok());
        // #50 replacements array paths
        let mut doc = json!({"spec": {"template": {"spec": {"containers": [
            {"name": "app", "env": [{"name": "REPLACED_VAL", "value": "old"}]}
        ]}}}});
        set_field_path(
            &mut doc,
            "spec.template.spec.containers.0.env.0.value",
            json!("new"),
        );
        assert_eq!(
            get_field_path(
                &doc,
                "spec.template.spec.containers.[name=app].env.[name=REPLACED_VAL].value"
            ),
            Some(&json!("new"))
        );
        set_field_path(
            &mut doc,
            "spec.template.spec.containers.[name=app].env.[name=REPLACED_VAL].value",
            json!("newer"),
        );
        assert_eq!(
            get_field_path(&doc, "spec.template.spec.containers.0.env.0.value"),
            Some(&json!("newer"))
        );
        // #51 jsonpath range no leading space via join logic parts
        let value = json!({"items": [
            {"metadata": {"name": "a"}, "status": {"phase": "Running"}},
            {"metadata": {"name": "b"}, "status": {"phase": "Pending"}}
        ]});
        let parts = jsonpath(
            "{range .items[*]}{.metadata.name}={.status.phase}{\"\\n\"}{end}",
            &value,
        );
        assert_eq!(parts.join(""), "a=Running\nb=Pending\n");
    }

    #[test]
    fn sha256_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn selector_forms() {
        let labels = json!({"app": "web", "tier": "frontend"});
        assert!(selector_matches("app=web", &labels));
        assert!(selector_matches("app!=api", &labels));
        assert!(selector_matches("app in (web,api)", &labels));
        assert!(selector_matches("app notin (api)", &labels));
        assert!(selector_matches("app", &labels));
        assert!(selector_matches("!missing", &labels));
        assert!(!selector_matches("!!!", &labels));
        assert!(!selector_matches("!=", &labels));
        assert!(!selector_matches("app=api", &labels));
    }

    #[test]
    fn field_selector_forms() {
        let obj = json!({"metadata": {"name": "web", "namespace": "default"},
                         "status": {"phase": "Running"}});
        assert!(field_matches("metadata.name=web", &obj));
        assert!(field_matches("status.phase!=Pending", &obj));
        assert!(!field_matches("bogus!=x", &obj));
        assert!(!field_matches("garbage", &obj));
    }

    #[test]
    fn jsonpath_forms() {
        let obj = json!({"metadata": {"name": "web"},
                         "items": [{"metadata": {"name": "a"}},
                                   {"metadata": {"name": "b"}}]});
        assert_eq!(jsonpath("{.metadata.name}", &obj), vec!["web"]);
        assert_eq!(jsonpath("{.items[*].metadata.name}", &obj), vec!["a", "b"]);
        assert_eq!(jsonpath("{.items[0].metadata.name}", &obj), vec!["a"]);
        let obj = json!({
            "metadata": {"annotations": {"note": "hi",
                "kubectl.kubernetes.io/last-applied-configuration": "{}"}},
            "status": {"conditions": [
                {"type": "Ready", "status": "True"},
                {"type": "Initialized", "status": "True"}]},
            "items": [{"metadata": {"name": "a"}}, {"metadata": {"name": "b"}}]
        });
        assert_eq!(
            jsonpath("{.metadata.annotations['note']}", &obj),
            vec!["hi"]
        );
        assert_eq!(
            jsonpath(
                r"{.metadata.annotations.kubectl\.kubernetes\.io/last-applied-configuration}",
                &obj
            ),
            vec!["{}"]
        );
        assert_eq!(
            jsonpath("{.status.conditions[?(@.type==\"Ready\")].status}", &obj),
            vec!["True"]
        );
        assert_eq!(
            jsonpath("{range .items[*]}{.metadata.name}{\"\\n\"}{end}", &obj),
            vec!["a\n", "b\n"]
        );
        assert_eq!(
            go_template("{{index .metadata.annotations \"note\"}}", &obj).unwrap(),
            "hi"
        );
    }

    #[test]
    fn arg_parsing() {
        let args: Vec<String> = ["get", "po", "-A", "-n", "prod", "-ojson"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let opts = parse_args_for("get", &args[1..]).unwrap();
        assert!(opts.all_namespaces);
        assert_eq!(opts.namespace.as_deref(), Some("prod"));
        assert_eq!(opts.output.as_deref(), Some("json"));
        let args: Vec<String> = ["exec", "pod", "--", "grep", "-n", "x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let opts = parse_args_for("exec", &args[1..]).unwrap();
        assert_eq!(opts.after_dashdash, vec!["grep", "-n", "x"]);
        let args: Vec<String> = vec!["pods".into(), "--color=false".into()];
        assert!(!parse_args_for("get", &args).unwrap().color);
        let args: Vec<String> = vec!["pods".into(), "--color".into()];
        assert!(parse_args_for("get", &args).unwrap().color);
        for (args, want) in [
            (vec!["--color=never"], false),
            (vec!["--color=always"], true),
            (vec!["--color", "never"], false),
            (vec!["--color", "always"], true),
        ] {
            let mut full: Vec<String> = vec!["pods".into()];
            full.extend(args.iter().map(|s| s.to_string()));
            let args = full;
            let opts = parse_args_for("get", &args).unwrap();
            assert_eq!(opts.color, want, "{args:?}");
            assert_eq!(opts.rest, ["pods"], "{args:?}");
        }
        assert!(parse_args_for("get", &["--color=bogus".into()]).is_err());
        let opts = parse_args_for("get", &["--show-managed-fields".into(), "pods".into()]).unwrap();
        assert!(opts.show_managed_fields);
        assert_eq!(opts.rest, vec!["pods"]);
        assert_eq!(positionals(&["-".into()]), vec!["-"]);
        assert_eq!(
            positionals(&["-output".into(), "json".into(), "valid.yaml".into()]),
            vec!["valid.yaml"]
        );
        assert_eq!(
            format_api_error(
                r#"ApiError: Status { status: "Failure", message: "pods \"x\" not found", reason: "NotFound", code: 404 }"#
            ),
            "Error from server (NotFound): pods \"x\" not found"
        );
    }
}
