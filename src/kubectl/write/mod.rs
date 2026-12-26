// SPDX-License-Identifier: Apache-2.0
//! Mutating commands: create/apply/delete/edit/patch/replace/
//! scale/rollout/set/expose/run/autoscale/wait/diff/label/annotate.
//! Split by command group (#33): manifests (loading + shared
//! helpers), create_apply, delete, mutate.

use super::*;

mod create_apply;
mod delete;
mod manifests;
mod mutate;

pub(crate) use create_apply::*;
pub(crate) use delete::*;
pub(crate) use manifests::*;
pub(crate) use mutate::*;
#[cfg(test)]
mod tests {
    use super::*;

    fn def(namespaced: bool) -> ResourceDef {
        ResourceDef {
            gvr: Gvr::new("rbac.authorization.k8s.io", "v1", "clusterroles"),
            kind: "ClusterRole".into(),
            namespaced,
            aliases: &[],
        }
    }

    #[test]
    fn delete_target_namespace_cluster_scoped_is_none() {
        // #67: `delete clusterrole -l ...` / `--all` must not send
        // DELETE .../namespaces//clusterroles/<name>.
        let obj = json!({"metadata": {"name": "audit"}});
        assert_eq!(delete_target_namespace(&def(false), &obj, None), None);
        assert_eq!(
            delete_target_namespace(&def(false), &obj, Some("default")),
            None
        );
        // Even a stray namespace on the object is ignored.
        let obj = json!({"metadata": {"name": "audit", "namespace": "kube-system"}});
        assert_eq!(delete_target_namespace(&def(false), &obj, None), None);
    }

    #[test]
    fn delete_target_namespace_namespaced_uses_object_namespace() {
        let obj = json!({"metadata": {"name": "web", "namespace": "prod"}});
        // Under -A the fallback scope is None; the object's own
        // namespace wins.
        assert_eq!(
            delete_target_namespace(&def(true), &obj, None).as_deref(),
            Some("prod")
        );
        let obj = json!({"metadata": {"name": "web"}});
        assert_eq!(
            delete_target_namespace(&def(true), &obj, Some("staging")).as_deref(),
            Some("staging")
        );
        let obj = json!({"metadata": {"name": "web", "namespace": ""}});
        assert_eq!(
            delete_target_namespace(&def(true), &obj, Some("staging")).as_deref(),
            Some("staging")
        );
    }

    #[test]
    fn delete_grace_and_positional_groups() {
        assert_eq!(parse_delete_grace(None, false, false).unwrap(), None);
        assert_eq!(
            parse_delete_grace(Some("30"), false, false).unwrap(),
            Some(30)
        );
        assert_eq!(parse_delete_grace(None, false, true).unwrap(), Some(1));
        assert!(parse_delete_grace(Some("30"), true, false).is_err());
        assert!(parse_delete_grace(Some("banana"), false, false).is_err());
        assert!(parse_delete_grace(Some("-1"), false, false).is_err());
        // --cascade mapping/default; --timeout 0/absent waits
        // (nearly) forever upstream, positive bounds the wait.
        assert_eq!(delete_propagation_policy(None).unwrap(), "Background");
        assert_eq!(
            delete_propagation_policy(Some("foreground")).unwrap(),
            "Foreground"
        );
        assert_eq!(delete_propagation_policy(Some("orphan")).unwrap(), "Orphan");
        assert!(delete_propagation_policy(Some("true")).is_err());
        assert_eq!(
            delete_wait_timeout(None).unwrap(),
            std::time::Duration::from_secs(168 * 3600)
        );
        assert_eq!(
            delete_wait_timeout(Some("0")).unwrap(),
            std::time::Duration::from_secs(168 * 3600)
        );
        assert_eq!(
            delete_wait_timeout(Some("5s")).unwrap(),
            std::time::Duration::from_secs(5)
        );
        assert!(delete_wait_timeout(Some("banana")).is_err());
        let groups = |args: &[&str]| {
            delete_positional_groups(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            groups(&["pod", "a", "b"]),
            [("pod".into(), vec!["a".into(), "b".into()])]
        );
        // `delete pod/a svc/b` must not delete a pod named "svc/b".
        assert_eq!(
            groups(&["pod/a", "svc/b", "pod/c"]),
            [
                ("pod".into(), vec!["a".into(), "c".into()]),
                ("svc".into(), vec!["b".into()]),
            ]
        );
        assert_eq!(
            groups(&["pod,svc"]),
            [("pod".into(), vec![]), ("svc".into(), vec![])]
        );
        // Space-form value flags are not positionals (apply
        // --field-manager mgr / -k dir used to bail as unexpected).
        assert_eq!(
            positionals(&[
                "--field-manager".into(),
                "mgr".into(),
                "-k".into(),
                "dir".into(),
            ]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn token_duration_and_prune_allowlist() {
        assert_eq!(parse_token_duration(None).unwrap(), 3600);
        assert_eq!(parse_token_duration(Some("2h")).unwrap(), 7200);
        assert!(parse_token_duration(Some("banana")).is_err());
        assert!(parse_token_duration(Some("0")).is_err());
        assert!(parse_token_duration(Some("-5m")).is_err());
        assert!(prune_allowlisted(&Gvr::new("apps", "v1", "deployments")));
        assert!(prune_allowlisted(&Gvr::new("", "v1", "configmaps")));
        // Same plural, foreign group: not pruneable.
        assert!(!prune_allowlisted(&Gvr::new(
            "example.com",
            "v1",
            "deployments"
        )));
        // Upstream default allowlist includes Secrets/Pods (#142).
        assert!(prune_allowlisted(&Gvr::new("", "v1", "secrets")));
        assert!(prune_allowlisted(&Gvr::new("", "v1", "pods")));
        assert!(!prune_allowlisted(&Gvr::new("", "v1", "namespaces")));
    }

    #[test]
    fn manifest_namespace_mismatch_rejected() {
        let def = def(true);
        let obj = json!({"metadata": {"name": "web", "namespace": "prod"}});
        let opts = GlobalOpts {
            namespace: Some("staging".into()),
            ..Default::default()
        };
        assert!(check_manifest_namespace(&opts, &def, &obj).is_err());
        let opts = GlobalOpts {
            namespace: Some("prod".into()),
            ..Default::default()
        };
        assert!(check_manifest_namespace(&opts, &def, &obj).is_ok());
        // No -n: manifest namespace wins over context, no error.
        assert!(check_manifest_namespace(&GlobalOpts::default(), &def, &obj).is_ok());
    }

    #[test]
    fn dry_run_classification_and_merge_preview() {
        // #59: client (and legacy true) never mutates; server must
        // reach the apiserver with dryRun=All.
        let opts = |v: Option<&str>| GlobalOpts {
            dry_run: v.map(|s| s.to_string()),
            ..Default::default()
        };
        assert!(is_client_dry(&opts(Some("client"))));
        assert!(is_client_dry(&opts(Some("true"))));
        assert!(!is_client_dry(&opts(Some("server"))));
        assert!(is_server_dry(&opts(Some("server"))));
        assert!(!is_server_dry(&opts(None)));
        assert_eq!(
            dry_verb(&opts(Some("client")), "scaled"),
            "scaled (dry run)"
        );
        assert_eq!(dry_verb(&opts(None), "scaled"), "scaled");
        // Client preview applies the merge patch locally, incl.
        // null-deletes (label/annotation removal).
        let mut obj = json!({"metadata": {"name": "cm", "labels": {"a": "1", "b": "2"}},
                             "spec": {"replicas": 1}});
        apply_merge_patch(
            &mut obj,
            &json!({"metadata": {"labels": {"a": null, "c": "3"}},
                    "spec": {"replicas": 3}}),
        );
        assert_eq!(obj.pointer("/metadata/labels/a"), None);
        assert_eq!(obj.pointer("/metadata/labels/b").unwrap(), "2");
        assert_eq!(obj.pointer("/metadata/labels/c").unwrap(), "3");
        assert_eq!(obj.pointer("/spec/replicas").unwrap(), 3);
    }

    fn deploy(status: Value) -> Value {
        json!({
            "metadata": {"name": "web", "generation": 2},
            "spec": {"replicas": 1},
            "status": status,
        })
    }

    #[test]
    fn rollout_status_complete_only_when_fully_available() {
        // #60 repro 1: new pod failing readiness (0/1 ready).
        let stalled = deploy(json!({
            "observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 0, "availableReplicas": 0,
        }));
        assert!(rollout_waiting_reason("Deployment", &stalled).is_some());
        // #60 repro 2: old pod available, new pod failing
        // (replicas=2, updated=1, ready=available=desired=1) must
        // not report success.
        let stuck_update = deploy(json!({
            "observedGeneration": 2, "replicas": 2, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 1,
        }));
        let reason = rollout_waiting_reason("Deployment", &stuck_update).unwrap();
        assert!(
            reason.contains("old replicas are pending termination"),
            "{reason}"
        );
        // Generation not yet observed.
        let unobserved = deploy(json!({
            "observedGeneration": 1, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 1,
        }));
        assert!(rollout_waiting_reason("Deployment", &unobserved).is_some());
        // Available lags ready (minReadySeconds).
        let unavailable = deploy(json!({
            "observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 0,
        }));
        assert!(rollout_waiting_reason("Deployment", &unavailable).is_some());
        // Genuinely complete, and scaled to zero.
        let done = deploy(json!({
            "observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 1,
        }));
        assert_eq!(rollout_waiting_reason("Deployment", &done), None);
        let mut zero = deploy(json!({"observedGeneration": 2}));
        zero["spec"]["replicas"] = json!(0);
        assert_eq!(rollout_waiting_reason("Deployment", &zero), None);
    }

    #[test]
    fn rollout_status_watches_by_default_and_parses_timeout() {
        let parse = |args: &[&str]| {
            parse_args_for(
                "rollout",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap()
        };
        // Unset --watch: status watches (watch_set distinguishes
        // unset from explicit --watch=false).
        let opts = parse(&["status", "deploy/web", "--timeout=1m"]);
        assert!(!opts.watch_set && !opts.watch);
        assert_eq!(
            parse_timeout_flag(&opts, None).unwrap(),
            Some(std::time::Duration::from_secs(60))
        );
        let opts = parse(&["status", "deploy/web", "--watch=false"]);
        assert!(opts.watch_set && !opts.watch);
        let opts = parse(&["status", "deploy/web", "-w"]);
        assert!(opts.watch_set && opts.watch);
        // Explicit 0 = no timeout; invalid errors instead of 0.
        let opts = parse(&["status", "deploy/web", "--timeout=0"]);
        assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
        // Invalid --timeout is rejected at parse time.
        assert!(
            parse_args_for(
                "rollout",
                &[
                    "status".into(),
                    "deploy/web".into(),
                    "--timeout=banana".into()
                ]
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn client_dry_run_without_kubeconfig() {
        // No kubeconfig is required for client dry-run previews
        // of built-in types (create/apply/run/delete by name).
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-dry-run-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("cm.yaml");
        std::fs::write(
            &manifest,
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm1\ndata: {a: b}\n",
        )
        .unwrap();
        let manifest = manifest.to_string_lossy().to_string();
        // Isolate from the developer's real kubeconfig (#99):
        // an empty temp kubeconfig, so no host exec plugin
        // (e.g. aws SSO) runs during the test.
        let empty_kubeconfig = dir.join("kubeconfig");
        std::fs::write(&empty_kubeconfig, "").unwrap();
        let empty_kubeconfig = empty_kubeconfig.to_string_lossy().to_string();
        let opts = |cmd: &str, args: &[&str]| {
            let mut opts =
                parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                    .unwrap();
            opts.kubeconfig = Some(empty_kubeconfig.clone());
            opts
        };
        cmd_create(&opts(
            "create",
            &["--dry-run=client", "-f", &manifest, "-o", "yaml"],
        ))
        .await
        .unwrap();
        cmd_apply(&opts("apply", &["--dry-run=client", "-f", &manifest]))
            .await
            .unwrap();
        cmd_replace(&opts("replace", &["--dry-run=client", "-f", &manifest]))
            .await
            .unwrap();
        cmd_create(&opts(
            "create",
            &[
                "configmap",
                "cm2",
                "--from-literal=a=b",
                "--dry-run=client",
                "-o",
                "yaml",
            ],
        ))
        .await
        .unwrap();
        cmd_create(&opts(
            "create",
            &[
                "deployment",
                "web",
                "--image=nginx",
                "--dry-run=client",
                "-o",
                "yaml",
            ],
        ))
        .await
        .unwrap();
        cmd_create(&opts("create", &["namespace", "prod", "--dry-run=client"]))
            .await
            .unwrap();
        cmd_run(&opts(
            "run",
            &["web", "--image=nginx", "--dry-run=client", "-o", "yaml"],
        ))
        .await
        .unwrap();
        cmd_delete(&opts("delete", &["configmap/cm1", "--dry-run=client"]))
            .await
            .unwrap();
        // An explicit nonexistent kubeconfig is still an error,
        // not a silent offline preview.
        let mut bad = opts("create", &["--dry-run=client", "-f", &manifest]);
        bad.kubeconfig = Some(dir.join("nope").to_string_lossy().to_string());
        assert!(cmd_create(&bad).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_output_formats_validated_before_mutation() {
        assert!(!delete_output_needs_object(None).unwrap());
        assert!(!delete_output_needs_object(Some("name")).unwrap());
        for fmt in [
            "json",
            "yaml",
            "jsonpath={.metadata.name}",
            "go-template={{.metadata.name}}",
            "custom-columns=NAME:.metadata.name",
        ] {
            assert!(delete_output_needs_object(Some(fmt)).unwrap(), "{fmt}");
        }
        // wide/bogus/empty-template are errors, never a delete
        // followed by a print failure.
        for fmt in ["wide", "bogus", "jsonpath=", ""] {
            assert!(delete_output_needs_object(Some(fmt)).is_err(), "{fmt}");
        }
    }

    #[test]
    fn load_manifests_list_flattening_and_recursive_dir() {
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-manifests-{}-{}",
            std::process::id(),
            now_unix()
        ));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            dir.join("list.yaml"),
            "apiVersion: v1\nkind: List\nitems:\n- kind: ConfigMap\n  metadata: {name: a}\n- apiVersion: v1\n  kind: Secret\n  metadata: {name: b}\n---\napiVersion: apps/v1\nkind: DeploymentList\nitems:\n- metadata: {name: web}\n",
        )
        .unwrap();
        std::fs::write(
            sub.join("cm.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: nested}\n",
        )
        .unwrap();
        let opts = |args: &[&str]| {
            parse_args_for(
                "get",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap()
        };
        let dir_s = dir.to_string_lossy().to_string();
        // Non-recursive: only the top-level file, List flattened
        // with apiVersion/kind inherited by items.
        let docs = load_manifests(&opts(&["-f", &dir_s])).unwrap();
        assert_eq!(docs.len(), 3);
        assert_eq!(docs[0]["apiVersion"], "v1");
        assert_eq!(docs[2]["kind"], "Deployment");
        assert_eq!(docs[2]["apiVersion"], "apps/v1");
        // -R recurses into sub/.
        let docs = load_manifests(&opts(&["-f", &dir_s, "-R"])).unwrap();
        assert_eq!(docs.len(), 4);
        // Glob patterns in -f (kubectl delete -f '*.json'):
        // sorted matches, meta in any segment, classes, no-match
        // and bad-pattern errors, literal bracketed filename wins.
        std::fs::write(
            dir.join("cm[1].yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: bracketed}\n",
        )
        .unwrap();
        let glob = format!("{dir_s}/*.yaml");
        let docs = load_manifests(&opts(&["-f", &glob])).unwrap();
        let names: Vec<&str> = docs
            .iter()
            .map(|d| d["metadata"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bracketed", "a", "b", "web"], "sorted glob");
        let glob = format!("{dir_s}/sub/*.yaml");
        let docs = load_manifests(&opts(&["-f", &glob])).unwrap();
        assert_eq!(docs[0]["metadata"]["name"], "nested");
        let glob = format!("{dir_s}/cm[[]1[]].yaml");
        let docs = load_manifests(&opts(&["-f", &glob])).unwrap();
        assert_eq!(docs[0]["metadata"]["name"], "bracketed");
        let literal = format!("{dir_s}/cm[1].yaml");
        let docs = load_manifests(&opts(&["-f", &literal])).unwrap();
        assert_eq!(docs[0]["metadata"]["name"], "bracketed");
        let glob = format!("{dir_s}/*.json");
        let err = load_manifests(&opts(&["-f", &glob]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not exist"), "{err}");
        let glob = format!("{dir_s}/[bad.yaml");
        assert!(load_manifests(&opts(&["-f", &glob])).is_err());
        assert!(glob_segment_match("cm-?.yaml", "cm-a.yaml").unwrap());
        assert!(!glob_segment_match("cm-?.yaml", "cm-ab.yaml").unwrap());
        assert!(glob_segment_match("[^a]m.yaml", "cm.yaml").unwrap());
        assert!(!glob_segment_match("[^a]m.yaml", "am.yaml").unwrap());
        // A URL in the sync loader is a clear error, not ENOENT
        // on a literal path.
        let err = load_manifests(&opts(&["-f", "https://example.com/cm.yaml"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not supported"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn load_manifests_url_and_delete_dry_run_output() {
        // Plain-http loopback manifest fetch (FIPS builds reject
        // plain HTTP first, #112); delete dry-run below runs in
        // both builds.
        #[cfg(not(feature = "fips"))]
        {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let _ = sock.read(&mut buf).await;
                        let body = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: from-url}\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    });
                }
            });
            let url = format!("http://{addr}/cm.yaml");
            let opts = parse_args_for(
                "get",
                &[
                    "-f".to_string(),
                    url.clone(),
                    "-o".to_string(),
                    "json".to_string(),
                ],
            )
            .unwrap();
            let docs = load_manifests_async(&opts).await.unwrap();
            assert_eq!(docs.len(), 1);
            assert_eq!(docs[0]["metadata"]["name"], "from-url");
        }
        // Delete client dry-run previews every -o format offline
        // (named stub + manifest object), and -o wide is refused.
        let parse = |args: &[&str]| {
            parse_args_for(
                "delete",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap()
        };
        for fmt in ["name", "json", "yaml", "jsonpath={.metadata.name}"] {
            cmd_delete(&parse(&["configmap/cm1", "--dry-run=client", "-o", fmt]))
                .await
                .unwrap();
        }
        let mut bad = parse(&["configmap/cm1", "--dry-run=client"]);
        bad.output = Some("wide".into());
        assert!(cmd_delete(&bad).await.is_err());
    }
}
