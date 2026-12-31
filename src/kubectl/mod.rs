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

mod clap_front;
mod cluster;
mod config;
mod conform;
mod debug;
mod describe;
mod get;
mod helpers;
mod kustomize;
mod opts;
mod tools;
pub(crate) mod typed;
mod write;

pub(crate) use cluster::*;
pub(crate) use config::*;
pub(crate) use conform::*;
pub(crate) use debug::*;
pub(crate) use get::*;
pub(crate) use helpers::*;
pub(crate) use kustomize::*;
pub(crate) use opts::*;
pub(crate) use tools::*;
pub(crate) use write::*;

// Crate-internal API preserved from the monolithic module (#90).
pub(crate) use crate::util::{base64_encode, sha256_hex};
pub(crate) use describe::{
    apply_strategic_patch, describe_kubectl, strategic_to_merge_patch, three_way_patch,
};
pub(crate) use get::parse_type_names;
pub(crate) use helpers::{jsonpath, jsonpath_values, selector_matches};
pub(crate) use kustomize::go_template;
pub(crate) use opts::{GlobalOpts, parse_args_for};
pub(crate) use write::{flag_value, positionals};

/// kubectl-oxide CLI entry point. Shared pre-dispatch
/// (help/version/leading globals/flag parsing) lives in
/// `crate::cli_shared`; helm/krew subcommands delegate to
/// their own dispatch (#33).
pub async fn run(args: Vec<String>) -> i32 {
    let prepared = match crate::cli_shared::prepare(crate::cli_shared::CliTool::Kubectl, args) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let crate::cli_shared::Prepared {
        command,
        args,
        opts,
    } = prepared;
    if let Err(e) = validate_impersonation(&opts) {
        return crate::cli_shared::finish(Err(e));
    }
    // Dispatch through the typed command struct (#84): the variant
    // is the command, populated by parse_args_for after strict
    // flag validation. Unknown = kubectl plugin forwarding.
    let result = match run_dispatch_a(&opts, &command, &args)
        .await
        .or(run_dispatch_b(&opts, &command, &args).await)
        .or(run_dispatch_c(&opts, &command, &args).await)
    {
        Some(Ok(result)) => result,
        Some(Err(code)) => return code,
        None => unreachable!("run_dispatch dispatch"),
    };
    crate::cli_shared::finish(result)
}

async fn run_dispatch_a(
    opts: &GlobalOpts,
    _command: &str,
    _args: &[String],
) -> Option<Result<Result<()>, i32>> {
    if !run_dispatch_a_matches(opts) {
        return None;
    }
    let result: Result<Result<()>, i32> = async {
        Ok(match &opts.typed {
            typed::TypedCommand::Get(_) => Box::pin(cmd_get(opts)).await,
            typed::TypedCommand::Describe(_) => Box::pin(cmd_describe(opts)).await,
            typed::TypedCommand::ApiResources(_) => Box::pin(cmd_api_resources(opts)).await,
            typed::TypedCommand::ApiVersions(_) => Box::pin(cmd_api_versions(opts)).await,
            typed::TypedCommand::Version(_) => Box::pin(cmd_version(opts)).await,
            typed::TypedCommand::ClusterInfo(_) => Box::pin(cmd_cluster_info(opts)).await,
            typed::TypedCommand::Events(_) => Box::pin(cmd_events(opts)).await,
            typed::TypedCommand::Top(_) => Box::pin(cmd_top(opts)).await,
            typed::TypedCommand::Auth(_) => Box::pin(cmd_auth(opts)).await,
            typed::TypedCommand::Explain(_) => Box::pin(cmd_explain(opts)).await,
            typed::TypedCommand::Cordon(_) => Box::pin(cmd_cordon(opts, true)).await,
            typed::TypedCommand::Uncordon(_) => Box::pin(cmd_cordon(opts, false)).await,
            typed::TypedCommand::Completion(_) => cmd_completion(opts),
            typed::TypedCommand::Kustomize(_) => Box::pin(cmd_kustomize(opts)).await,
            typed::TypedCommand::Config(_) => Box::pin(cmd_config(opts)).await,
            typed::TypedCommand::Kuberc => cmd_kuberc(opts),
            typed::TypedCommand::Certificate(_) => Box::pin(cmd_certificate(opts)).await,
            typed::TypedCommand::Taint(_) => Box::pin(cmd_taint(opts)).await,
            typed::TypedCommand::Drain(_) => Box::pin(cmd_drain(opts)).await,
            typed::TypedCommand::Proxy(_) => Box::pin(cmd_proxy(opts)).await,
            typed::TypedCommand::Debug(_) => Box::pin(cmd_debug(opts)).await,
            typed::TypedCommand::Cp(_) => Box::pin(cmd_cp(opts)).await,
            typed::TypedCommand::PortForward(_) => Box::pin(cmd_port_forward(opts)).await,
            typed::TypedCommand::Attach(_) => Box::pin(cmd_attach(opts)).await,
            typed::TypedCommand::Exec(_) => Box::pin(cmd_exec(opts)).await,
            typed::TypedCommand::Logs(_) => Box::pin(cmd_logs(opts)).await,
            typed::TypedCommand::Label(_) => Box::pin(cmd_label_annotate(opts, false)).await,
            typed::TypedCommand::Annotate(_) => Box::pin(cmd_label_annotate(opts, true)).await,
            typed::TypedCommand::Edit(_) => Box::pin(cmd_edit(opts)).await,
            typed::TypedCommand::Diff(_) => Box::pin(cmd_diff(opts)).await,
            typed::TypedCommand::Wait(_) => Box::pin(cmd_wait(opts)).await,
            typed::TypedCommand::Autoscale(_) => Box::pin(cmd_autoscale(opts)).await,
            typed::TypedCommand::Run(_) => Box::pin(cmd_run(opts)).await,
            typed::TypedCommand::Expose(_) => Box::pin(cmd_expose(opts)).await,
            typed::TypedCommand::Set(_) => Box::pin(cmd_set(opts)).await,
            typed::TypedCommand::Rollout(_) => Box::pin(cmd_rollout(opts)).await,
            typed::TypedCommand::Scale(_) => Box::pin(cmd_scale(opts)).await,
            typed::TypedCommand::Patch(_) => Box::pin(cmd_patch(opts)).await,
            typed::TypedCommand::Delete(_) => Box::pin(cmd_delete(opts)).await,
            typed::TypedCommand::Replace(_) => Box::pin(cmd_replace(opts)).await,
            typed::TypedCommand::Apply(_) => Box::pin(cmd_apply(opts)).await,
            typed::TypedCommand::Create(_) => Box::pin(cmd_create(opts)).await,
            typed::TypedCommand::Stern(_) => Box::pin(cmd_stern(opts)).await,
            typed::TypedCommand::Tree(_) => Box::pin(cmd_tree(opts)).await,
            typed::TypedCommand::Capacity(_) => Box::pin(cmd_capacity(opts)).await,
            typed::TypedCommand::Ctx(_) => Box::pin(cmd_ctx_ns(opts, false)).await,
            typed::TypedCommand::Ns(_) => Box::pin(cmd_ctx_ns(opts, true)).await,
            typed::TypedCommand::Popeye(_) => Box::pin(cmd_popeye(opts)).await,
            typed::TypedCommand::Conform(_) => Box::pin(cmd_conform(opts)).await,
            typed::TypedCommand::Kubecm(_) => Box::pin(cmd_kubecm(opts)).await,
            // Helm/krew dispatch lives in their own modules (#33);
            // delegate with the opts prepared by cli_shared.
            typed::TypedCommand::Helm(_) => return Err(crate::helm::run_prepared(opts).await),
            typed::TypedCommand::Krew(_) => return Err(crate::krew::run_prepared(opts).await),
            _ => unreachable!(),
        })
    }
    .await;
    Some(result)
}

fn run_dispatch_a_matches(opts: &GlobalOpts) -> bool {
    matches!(
        &opts.typed,
        typed::TypedCommand::Get(_)
            | typed::TypedCommand::Describe(_)
            | typed::TypedCommand::ApiResources(_)
            | typed::TypedCommand::ApiVersions(_)
            | typed::TypedCommand::Version(_)
            | typed::TypedCommand::ClusterInfo(_)
            | typed::TypedCommand::Events(_)
            | typed::TypedCommand::Top(_)
            | typed::TypedCommand::Auth(_)
            | typed::TypedCommand::Explain(_)
            | typed::TypedCommand::Cordon(_)
            | typed::TypedCommand::Uncordon(_)
            | typed::TypedCommand::Completion(_)
            | typed::TypedCommand::Kustomize(_)
            | typed::TypedCommand::Config(_)
            | typed::TypedCommand::Kuberc
            | typed::TypedCommand::Certificate(_)
            | typed::TypedCommand::Taint(_)
            | typed::TypedCommand::Drain(_)
            | typed::TypedCommand::Proxy(_)
            | typed::TypedCommand::Debug(_)
            | typed::TypedCommand::Cp(_)
            | typed::TypedCommand::PortForward(_)
            | typed::TypedCommand::Attach(_)
            | typed::TypedCommand::Exec(_)
            | typed::TypedCommand::Logs(_)
            | typed::TypedCommand::Label(_)
            | typed::TypedCommand::Annotate(_)
            | typed::TypedCommand::Edit(_)
            | typed::TypedCommand::Diff(_)
            | typed::TypedCommand::Wait(_)
            | typed::TypedCommand::Autoscale(_)
            | typed::TypedCommand::Run(_)
            | typed::TypedCommand::Expose(_)
            | typed::TypedCommand::Set(_)
            | typed::TypedCommand::Rollout(_)
            | typed::TypedCommand::Scale(_)
            | typed::TypedCommand::Patch(_)
            | typed::TypedCommand::Delete(_)
            | typed::TypedCommand::Replace(_)
            | typed::TypedCommand::Apply(_)
            | typed::TypedCommand::Create(_)
            | typed::TypedCommand::Stern(_)
            | typed::TypedCommand::Tree(_)
            | typed::TypedCommand::Capacity(_)
            | typed::TypedCommand::Ctx(_)
            | typed::TypedCommand::Ns(_)
            | typed::TypedCommand::Popeye(_)
            | typed::TypedCommand::Conform(_)
            | typed::TypedCommand::Kubecm(_)
            | typed::TypedCommand::Helm(_)
            | typed::TypedCommand::Krew(_)
    )
}

async fn run_dispatch_b(
    opts: &GlobalOpts,
    _command: &str,
    _args: &[String],
) -> Option<Result<Result<()>, i32>> {
    if !matches!(&opts.typed, typed::TypedCommand::Plugin(_)) {
        return None;
    }
    let result: Result<Result<()>, i32> = async {
        Ok(match &opts.typed {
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
            _ => unreachable!(),
        })
    }
    .await;
    Some(result)
}

async fn run_dispatch_c(
    opts: &GlobalOpts,
    command: &str,
    args: &[String],
) -> Option<Result<Result<()>, i32>> {
    if !matches!(&opts.typed, typed::TypedCommand::Unknown) {
        return None;
    }
    let result: Result<Result<()>, i32> = async {
        Ok(match &opts.typed {
            typed::TypedCommand::Unknown => {
                let other = command;
                if other.contains('/') || other.starts_with('-') || other.contains("..") {
                    Err(anyhow::anyhow!("error: unknown command \"{other}\""))
                } else {
                    // Longest-prefix match wins (#122): with both
                    // kubectl-foo and kubectl-foo-baz on PATH,
                    // `foo baz` runs kubectl-foo-baz. Hyphens in
                    // a word become underscores; words join '-'.
                    // Words past the first become part of the
                    // executable name: a slash/dot there would
                    // turn PATH lookup into an arbitrary path.
                    let mut words = vec![other.to_string()];
                    for arg in &args[1..] {
                        if arg.starts_with('-')
                            || !arg
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                        {
                            break;
                        }
                        words.push(arg.clone());
                    }
                    let mut candidates = Vec::new();
                    for take in (1..=words.len()).rev() {
                        candidates.push((
                            format!(
                                "kubectl-{}",
                                words[..take]
                                    .iter()
                                    .map(|w| w.replace('-', "_"))
                                    .collect::<Vec<_>>()
                                    .join("-")
                            ),
                            take,
                        ));
                        if take > 1 {
                            candidates.push((format!("kubectl-{}", words[..take].join("-")), take));
                        }
                    }
                    let mut result = None;
                    for (plugin, consumed) in candidates {
                        match std::process::Command::new(&plugin)
                            .args(&args[consumed..])
                            .env_remove("KUBE_OXIDE_TOKEN")
                            .status()
                        {
                            Ok(status) => return Err(status.code().unwrap_or(1)),
                            Err(e) => result = Some(e),
                        }
                    }
                    let _ = result;
                    Err(anyhow::anyhow!("error: unknown command \"{other}\""))
                }
            }
            _ => unreachable!(),
        })
    }
    .await;
    Some(result)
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
        let secret = crate::helm::cli::helm_release_secret(&release, 1_700_000_000).unwrap();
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
    fn kustomize_labels_include_templates_opt_in() {
        // Upstream: labels pairs land on pod templates only
        // with includeTemplates: true; selectors only when asked.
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
        assert!(
            doc.pointer("/spec/template/metadata/labels/env").is_none(),
            "includeTemplates defaults false"
        );
        assert!(doc.pointer("/spec/selector/matchLabels/env").is_none());
        let doc = build(
            "resources: [deploy.yaml]\nlabels:\n- pairs: {env: staging}\n  includeTemplates: true\n",
        );
        assert_eq!(
            doc.pointer("/spec/template/metadata/labels/env").unwrap(),
            "staging"
        );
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
        let docs = crate::helm::cli::split_manifest_docs(rendered);
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert!(docs[0].contains("regular") && !docs[0].contains("helm.sh/hook"));
        assert!(docs[1].contains("pre-install"));
        // Job with failed pods but no Failed condition is not failed
        // yet (backoffLimit retries may still succeed).
        assert_eq!(
            crate::helm::cli::job_hook_outcome(&json!({"status": {"failed": 1, "active": 0}})),
            None
        );
        assert_eq!(
            crate::helm::cli::job_hook_outcome(&json!({"status": {
                "failed": 3,
                "conditions": [{"type": "Failed", "status": "True"}]
            }})),
            Some(false)
        );
        assert_eq!(
            crate::helm::cli::job_hook_outcome(&json!({"status": {"succeeded": 1}})),
            Some(true)
        );
        // Install hooks run for install, not upgrade (upgrade
        // --install on a new release passes operation=install).
        let hook = json!({"kind": "Job", "metadata": {
            "name": "h", "annotations": {"helm.sh/hook": "pre-install,post-install"}
        }});
        assert!(crate::helm::cli::hook_runs_for(&hook, "install"));
        assert!(!crate::helm::cli::hook_runs_for(&hook, "upgrade"));
    }

    #[test]
    fn boolean_flag_equals_syntax() {
        let opts = parse_args_for("logs", &["pod".into(), "--all-containers=true".into()]).unwrap();
        assert!(matches!(&opts.typed, typed::TypedCommand::Logs(a) if a.all_containers));
        let opts =
            parse_args_for("logs", &["pod".into(), "--all-containers=false".into()]).unwrap();
        assert!(matches!(&opts.typed, typed::TypedCommand::Logs(a) if !a.all_containers));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        // pflag spellings of false must not enable a flag
        // (plain-http=FALSE sent credentials in plaintext).
        for spelling in ["FALSE", "False", "f", "F", "0", "no"] {
            let opts = parse_args_for(
                "logs",
                &["pod".into(), format!("--all-containers={spelling}")],
            )
            .unwrap();
            assert!(
                matches!(&opts.typed, typed::TypedCommand::Logs(a) if !a.all_containers),
                "{spelling}"
            );
            assert!(!opts.has("--all-containers"), "{spelling}");
        }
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
        assert!(crate::cli_shared::print_help_for(&[]));
        assert!(crate::cli_shared::print_help_for(&["get".into()]));
        assert!(crate::cli_shared::print_help_for(&[
            "helm".into(),
            "template".into()
        ]));
        assert!(crate::cli_shared::print_help_for(&[
            "krew".into(),
            "search".into()
        ]));
        assert!(!crate::cli_shared::print_help_for(&["bogus".into()]));
        assert!(!crate::cli_shared::print_help_for(&[
            "helm".into(),
            "bogus".into()
        ]));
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
            crate::util::format_api_error(
                r#"ApiError: Status { status: "Failure", message: "pods \"x\" not found", reason: "NotFound", code: 404 }"#
            ),
            "Error from server (NotFound): pods \"x\" not found"
        );
    }
}
