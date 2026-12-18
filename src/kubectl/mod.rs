// SPDX-License-Identifier: Apache-2.0
//! kubectl port: `kubectl-oxide` binary and `ko kubectl`.
//!
//! Parity tracked in KUBECTL_PARITY.md; differential-tested against
//! real kubectl on the envtest cluster. Shares the resource registry
//! and dynamic client with the TUI.

pub(crate) use anyhow::{Result, bail};
pub(crate) use clap::Parser;
pub(crate) use serde_json::{Value, json};

pub(crate) use crate::cli::Cli;
pub(crate) use crate::client::KubeClient;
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

// Public API preserved from the monolithic module.
pub use describe::{describe_kubectl, three_way_patch};
pub use get::parse_type_names;
pub use helpers::{jsonpath, selector_matches};
pub use kustomize::{apply_json6902, go_template, strategic_merge};
pub use opts::{GlobalOpts, parse_args, parse_args_for};
pub use write::{base64_encode, chrono_now, flag_value, positionals};

#[cfg(unix)]
unsafe fn libc_signal_pipe() {
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    // SIGPIPE = 13, SIG_DFL = 0
    unsafe { signal(13, 0) };
}
#[cfg(not(unix))]
unsafe fn libc_signal_pipe() {}

pub(crate) fn print_help() {
    println!("kubectl-oxide controls the Kubernetes cluster manager (Rust port of kubectl).\n");
    println!("Commands:");
    for cmd in KUBECTL_COMMANDS {
        println!("  {cmd}");
    }
    println!(
        "\nGlobal flags: -n/--namespace, -A, --context, --kubeconfig, --as, --token, --server"
    );
    println!("Parity and gaps: KUBECTL_PARITY.md");
}

/// helm-oxide entry point (args without the leading "helm").
pub async fn run_helm(args: Vec<String>) -> i32 {
    let mut full = vec!["helm".to_string()];
    full.extend(args);
    run(full).await
}

/// krew-oxide entry point (args without the leading "krew").
pub async fn run_krew(args: Vec<String>) -> i32 {
    let mut full = vec!["krew".to_string()];
    full.extend(args);
    run(full).await
}

pub async fn run(args: Vec<String>) -> i32 {
    // Die quietly on broken pipe like kubectl (head, grep -q, ...).
    unsafe {
        libc_signal_pipe();
    }
    let mut args = args;
    if args.first().map(|s| s.as_str()) == Some("alpha") {
        args.remove(0);
        match args.first().map(|s| s.as_str()) {
            Some("events") | Some("debug") => {}
            _ => {
                eprintln!("error: alpha subcommands: events, debug");
                return 1;
            }
        }
    }
    // --help/-h anywhere before `--` prints usage, never runs live.
    let help_at = args
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--help" || a == "-h")
        || matches!(args.first().map(|s| s.as_str()), Some("help"))
        || (matches!(args.first().map(|s| s.as_str()), Some("helm" | "krew"))
            && args.get(1).map(|s| s.as_str()) == Some("help"));
    if help_at || args.is_empty() {
        print_help();
        return 0;
    }
    // Global flags may precede the subcommand (kubectl --context x get).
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
        ];
        let mut leading: Vec<String> = Vec::new();
        let mut idx = 0;
        while idx < args.len() && args[idx].starts_with('-') && args[idx] != "-" {
            let flag = args[idx].split('=').next().unwrap_or("");
            leading.push(args[idx].clone());
            idx += 1;
            if VALUE_GLOBALS.contains(&flag)
                && !args[idx - 1].contains('=')
                && idx < args.len()
                && !(flag == "--color"
                    && !matches!(args[idx].as_str(), "always" | "never" | "auto"))
            {
                leading.push(args[idx].clone());
                idx += 1;
            }
        }
        if !leading.is_empty() && idx < args.len() {
            let command = args[idx].clone();
            let mut reordered = vec![command];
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
            unsafe { std::env::set_var("KUBECTL_OXIDE_COLOR", if opts.color { "1" } else { "0" }) };
            opts
        }
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let result = match command.as_str() {
        "get" => cmd_get(&opts).await,
        "describe" => cmd_describe(&opts).await,
        "api-resources" => cmd_api_resources(&opts).await,
        "api-versions" => cmd_api_versions(&opts).await,
        "version" => cmd_version(&opts).await,
        "cluster-info" => cmd_cluster_info(&opts).await,
        "events" => cmd_events(&opts).await,
        "top" => cmd_top(&opts).await,
        "auth" => cmd_auth(&opts).await,
        "explain" => cmd_explain(&opts).await,
        "cordon" => cmd_cordon(&opts, true).await,
        "uncordon" => cmd_cordon(&opts, false).await,
        "completion" => cmd_completion(&opts),
        "kustomize" => cmd_kustomize(&opts).await,
        "config" => cmd_config(&opts).await,
        "certificate" => cmd_certificate(&opts).await,
        "taint" => cmd_taint(&opts).await,
        "drain" => cmd_drain(&opts).await,
        "proxy" => cmd_proxy(&opts).await,
        "debug" => cmd_debug(&opts).await,
        "cp" => cmd_cp(&opts).await,
        "port-forward" => cmd_port_forward(&opts).await,
        "attach" => cmd_attach(&opts).await,
        "exec" => cmd_exec(&opts).await,
        "logs" => cmd_logs(&opts).await,
        "label" => cmd_label_annotate(&opts, false).await,
        "annotate" => cmd_label_annotate(&opts, true).await,
        "edit" => cmd_edit(&opts).await,
        "diff" => cmd_diff(&opts).await,
        "wait" => cmd_wait(&opts).await,
        "autoscale" => cmd_autoscale(&opts).await,
        "run" => cmd_run(&opts).await,
        "expose" => cmd_expose(&opts).await,
        "set" => cmd_set(&opts).await,
        "rollout" => cmd_rollout(&opts).await,
        "scale" => cmd_scale(&opts).await,
        "patch" => cmd_patch(&opts).await,
        "delete" => cmd_delete(&opts).await,
        "replace" => cmd_replace(&opts).await,
        "apply" => cmd_apply(&opts).await,
        "create" => cmd_create(&opts).await,
        "stern" => cmd_stern(&opts).await,
        "tree" => cmd_tree(&opts).await,
        "capacity" => cmd_capacity(&opts).await,
        "ctx" => cmd_ctx_ns(&opts, false).await,
        "ns" => cmd_ctx_ns(&opts, true).await,
        "popeye" => cmd_popeye(&opts).await,
        "conform" | "validate" => cmd_conform(&opts).await,
        "kubecm" => cmd_kubecm(&opts).await,
        "helm" => cmd_helm(&opts).await,
        "krew" => cmd_krew(&opts).await,
        "plugin" => {
            // kubectl plugin list: kubectl-* executables on PATH.
            let mut seen = std::collections::BTreeSet::new();
            if let Some(path) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path) {
                    if let Ok(entries) = std::fs::read_dir(&dir) {
                        for entry in entries.flatten() {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if name.starts_with("kubectl-") && seen.insert(name.clone()) {
                                println!("{}/{}", dir.display(), name);
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        other => {
            if other.contains('/') || other.starts_with('-') || other.contains("..") {
                Err(anyhow::anyhow!("error: unknown command \"{other}\""))
            } else {
                // Spec: hyphens -> underscores; multi-word joins with '-'.
                let mut candidates = vec![(format!("kubectl-{}", other.replace('-', "_")), 1usize)];
                if args.len() > 1 && !args[1].starts_with('-') {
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
                        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
                        Err(e) => result = Some(e),
                    }
                }
                let _ = result;
                Err(anyhow::anyhow!(
                    "error: unknown command \"{other}\" (see KUBECTL_PARITY.md for what's implemented)"
                ))
            }
        }
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", format_api_error(&e.to_string()));
            1
        }
    }
}

/// kube-rs errors Debug-print the Status struct; kubectl prints
/// `Error from server (NotFound): <message>`.
pub(crate) fn format_api_error(text: &str) -> String {
    if !text.contains("ApiError") && !text.contains("Status {") {
        return text.to_string();
    }
    let extract = |key: &str| -> Option<String> {
        let start = text.find(&format!("{key}: \""))? + key.len() + 3;
        let rest = &text[start..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                }
                _ => out.push(c),
            }
        }
        None
    };
    match (extract("reason"), extract("message")) {
        (Some(reason), Some(message)) => {
            format!("Error from server ({reason}): {message}")
        }
        (_, Some(message)) => format!("Error from server: {message}"),
        _ => text.to_string(),
    }
}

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
    fn boolean_flag_equals_syntax() {
        let opts = parse_args_for("logs", &["pod".into(), "--all-containers=true".into()]).unwrap();
        assert!(opts.has("--all-containers"));
        let opts =
            parse_args_for("logs", &["pod".into(), "--all-containers=false".into()]).unwrap();
        assert!(!opts.has("--all-containers"));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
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
            go_template("{{index .metadata.annotations \"note\"}}", &obj),
            "hi"
        );
    }

    #[test]
    fn image_pinning() {
        assert!(image_is_pinned("nginx:1.28"));
        assert!(image_is_pinned("localhost:5000/app:1.2"));
        assert!(image_is_pinned("app@sha256:abc123"));
        assert!(!image_is_pinned("nginx"));
        assert!(!image_is_pinned("nginx:latest"));
        assert!(!image_is_pinned("localhost:5000/app"));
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
        let args: Vec<String> = vec!["--color=false".into()];
        assert!(!parse_args_for("get", &args).unwrap().color);
        let args: Vec<String> = vec!["--color".into()];
        assert!(parse_args_for("get", &args).unwrap().color);
        for (args, want) in [
            (vec!["--color=never"], false),
            (vec!["--color=always"], true),
            (vec!["--color", "never"], false),
            (vec!["--color", "always"], true),
        ] {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let opts = parse_args_for("get", &args).unwrap();
            assert_eq!(opts.color, want, "{args:?}");
            assert!(opts.rest.is_empty(), "{args:?}");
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
