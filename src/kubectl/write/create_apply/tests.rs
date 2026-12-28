use super::*;

#[test]
fn prune_allowlist_matches_upstream_kinds() {
    // Upstream default prune allowlist (#142): core ConfigMap,
    // Endpoints, PVC, Pod, ReplicationController, Secret, Service;
    // apps DaemonSet/Deployment/ReplicaSet/StatefulSet; batch
    // Job/CronJob; networking Ingress. Nothing else.
    for resource in [
        "configmaps",
        "endpoints",
        "persistentvolumeclaims",
        "pods",
        "replicationcontrollers",
        "secrets",
        "services",
    ] {
        assert!(
            prune_allowlisted(&Gvr::new("", "v1", resource)),
            "{resource}"
        );
    }
    for resource in ["daemonsets", "deployments", "replicasets", "statefulsets"] {
        assert!(
            prune_allowlisted(&Gvr::new("apps", "v1", resource)),
            "{resource}"
        );
    }
    for resource in ["jobs", "cronjobs"] {
        assert!(
            prune_allowlisted(&Gvr::new("batch", "v1", resource)),
            "{resource}"
        );
    }
    assert!(prune_allowlisted(&Gvr::new(
        "networking.k8s.io",
        "v1",
        "ingresses"
    )));
    // Not in upstream's default list.
    for (group, resource) in [
        ("", "serviceaccounts"),
        ("", "namespaces"),
        ("networking.k8s.io", "networkpolicies"),
        ("rbac.authorization.k8s.io", "roles"),
        ("rbac.authorization.k8s.io", "rolebindings"),
        ("autoscaling", "horizontalpodautoscalers"),
        ("policy", "poddisruptionbudgets"),
        ("example.com", "widgets"),
        ("example.com", "deployments"),
    ] {
        assert!(
            !prune_allowlisted(&Gvr::new(group, "v1", resource)),
            "{group}/{resource}"
        );
    }
}

#[test]
fn apply_prune_all_allowlist_and_flag_combos_142() {
    let parse = |args: &[&str]| {
        parse_args_for(
            "apply",
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    // --prune --all needs no selector; --prune-allowlist parses.
    assert!(parse(&["-f", "x.yaml", "--prune", "--all"]).is_ok());
    assert!(
        parse(&[
            "-f",
            "x.yaml",
            "--prune",
            "-l",
            "app=demo",
            "--prune-allowlist",
            "core/v1/ConfigMap,apps/v1/Deployment",
        ])
        .is_ok()
    );
    // Incompatible combos are rejected, not silently ignored.
    for args in [
        &["-f", "x.yaml", "--force-conflicts"][..],
        &["-f", "x.yaml", "--server-side", "--dry-run=client"][..],
        &["-f", "x.yaml", "--server-side", "--force"][..],
        &["-f", "x.yaml", "--all"][..],
        &["-f", "x.yaml", "--prune-allowlist", "core/v1/ConfigMap"][..],
        &[
            "-f",
            "x.yaml",
            "--prune",
            "--all",
            "--prune-allowlist",
            "bogus",
        ][..],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
    // diff accepts the SSA flags upstream diff has.
    assert!(
        parse_args_for(
            "diff",
            &[
                "-f".to_string(),
                "x.yaml".to_string(),
                "--server-side".to_string(),
                "--force-conflicts".to_string(),
            ],
        )
        .is_ok()
    );
}

#[test]
fn prune_guard_allowlist_parse_and_field_manager_142() {
    // Data-loss guard: only last-applied objects may be pruned.
    assert!(!has_last_applied(&json!({
        "metadata": {"name": "manual", "labels": {"app": "demo"}}
    })));
    assert!(has_last_applied(&json!({
        "metadata": {"name": "orphan", "annotations": {
            "kubectl.kubernetes.io/last-applied-configuration": "{}"}}
    })));
    assert_eq!(
        parse_prune_allowlist(&[
            "core/v1/ConfigMap,apps/v1/Deployment".to_string(),
            "example.com/v1/Widget".to_string(),
        ])
        .unwrap(),
        vec![
            ("".to_string(), "v1".to_string(), "ConfigMap".to_string()),
            (
                "apps".to_string(),
                "v1".to_string(),
                "Deployment".to_string()
            ),
            (
                "example.com".to_string(),
                "v1".to_string(),
                "Widget".to_string()
            ),
        ]
    );
    assert!(parse_prune_allowlist(&["ConfigMap".to_string()]).is_err());
    assert!(parse_prune_allowlist(&["core/v1/".to_string()]).is_err());
    // SSA default manager matches upstream kubectl.
    assert_eq!(apply_field_manager(None), "kubectl");
    assert_eq!(apply_field_manager(Some("mine")), "mine");
    // SMP only for built-in groups; CRDs get JSON merge patch.
    assert!(strategic_merge_supported(&Gvr::new(
        "apps",
        "v1",
        "deployments"
    )));
    assert!(strategic_merge_supported(&Gvr::new("", "v1", "configmaps")));
    assert!(!strategic_merge_supported(&Gvr::new(
        "example.com",
        "v1",
        "widgets"
    )));
    // Structured Status classification, not bare-word matching.
    let invalid = anyhow::anyhow!(
        "path: ApiError(Status {{ reason: \"Invalid\", code: 422, message: \"bad\" }})"
    );
    assert!(is_conflict_or_invalid(&invalid));
    let mentions = anyhow::anyhow!("object named conflict-422 is fine");
    assert!(!is_conflict_or_invalid(&mentions));
    assert!(!api_is_not_found(&mentions));
}

#[test]
fn client_apply_patch_noop_with_annotation_142() {
    // Full apply-level no-op: annotation equals the manifest,
    // live carries apiserver defaults -> empty patch (unchanged,
    // no PATCH sent), never a sparse wipe of nested fields.
    let manifest = json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"name": "web", "namespace": "default"},
        "spec": {"replicas": 1, "template": {"spec": {"containers": [
            {"name": "web", "image": "nginx:1",
             "livenessProbe": {"httpGet": {"path": "/health", "port": 8080}}}
        ]}}}
    });
    let prepared = prepare_client_apply_obj(&manifest).unwrap();
    let mut live = prepared.clone();
    live["metadata"]["uid"] = json!("u1");
    live["metadata"]["managedFields"] = json!([{"manager": "kubectl"}]);
    let container = &mut live["spec"]["template"]["spec"]["containers"][0];
    container["livenessProbe"]["httpGet"]["scheme"] = json!("HTTP");
    container["livenessProbe"]["periodSeconds"] = json!(10);
    assert_eq!(client_apply_patch(&prepared, &live), json!({}));
}

/// Mock apiserver for #142 routing tests: records
/// "METHOD path ct=<content-type> body=<body>" per request.
fn mock_142<F>(handler: F) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>)
where
    F: Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static,
{
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_thread = seen.clone();
    let handler = std::sync::Arc::new(handler);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let seen = seen_thread.clone();
            let handler = handler.clone();
            std::thread::spawn(move || {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break buf.len();
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let content_length: usize = headers
                    .lines()
                    .find_map(|l| {
                        l.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().ok())
                                .flatten()
                        })
                    })
                    .unwrap_or(0);
                while buf.len() < header_end + content_length {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8_lossy(&buf[header_end..])
                    .trim()
                    .to_string();
                let mut parts = headers.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let content_type = headers
                    .lines()
                    .find_map(|l| {
                        l.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("content-type")
                                .then(|| value.trim().to_string())
                        })
                    })
                    .unwrap_or_default();
                seen.lock()
                    .unwrap()
                    .push(format!("{method} {path} ct={content_type} body={body}"));
                let (code, response_body) = handler(&method, &path, &body);
                let status = match code {
                    200 => "200 OK",
                    201 => "201 Created",
                    404 => "404 Not Found",
                    409 => "409 Conflict",
                    422 => "422 Unprocessable Entity",
                    _ => "500 Internal Server Error",
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    (format!("http://{addr}"), seen)
}

fn status_142(reason: &str, code: u16) -> String {
    json!({"kind": "Status", "apiVersion": "v1", "status": "Failure",
           "reason": reason, "code": code, "message": format!("{reason} (mock)")})
    .to_string()
}

fn opts_142(
    cmd: &str,
    server: &str,
    manifest: &str,
    extra: &[&str],
) -> (GlobalOpts, crate::fsutil::TempDir) {
    let dir = crate::fsutil::private_temp_dir("kube-oxide-142").unwrap();
    let manifest_path = dir.path().join("manifest.yaml");
    std::fs::write(&manifest_path, manifest).unwrap();
    let kubeconfig_path = dir.path().join("kubeconfig");
    std::fs::write(
        &kubeconfig_path,
        format!(
            "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: {server}}}\ncontexts:\n- name: ctx\n  context: {{cluster: c, user: u, namespace: default}}\ncurrent-context: ctx\nusers:\n- name: u\n  user: {{}}\n"
        ),
    )
    .unwrap();
    let manifest_arg = manifest_path.to_string_lossy().to_string();
    let mut args: Vec<String> = vec!["-f".into(), manifest_arg];
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut opts = parse_args_for(cmd, &args).unwrap();
    opts.kubeconfig = Some(kubeconfig_path.to_string_lossy().to_string());
    (opts, dir)
}

const CM_142: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: other\n  labels: {app: demo}\ndata: {a: b}\n";

fn live_cm_142() -> String {
    let annotation = json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": "other", "namespace": "default",
                     "labels": {"app": "demo"}},
        "data": {"a": "old"}
    })
    .to_string();
    json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": "other", "namespace": "default",
                     "labels": {"app": "demo"},
                     "annotations": {
                         "kubectl.kubernetes.io/last-applied-configuration": annotation}},
        "data": {"a": "old"}
    })
    .to_string()
}

#[tokio::test]
async fn apply_ssa_and_csa_dry_run_routing_142() {
    // SSA: no upfront GET, default field manager kubectl.
    let (server, seen) = mock_142(|method, _path, _body| match method {
        "PATCH" => (200, live_cm_142()),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("apply", &server, CM_142, &["--server-side"]);
    cmd_apply(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(
        seen[0]
            .starts_with("PATCH /api/v1/namespaces/default/configmaps/other?fieldManager=kubectl"),
        "{seen:?}"
    );
    assert!(
        seen[0].contains("ct=application/apply-patch+yaml"),
        "{seen:?}"
    );

    // SSA dry-run + force-conflicts: dryRun=All AND force=true.
    let (server, seen) = mock_142(|_m, _p, _b| (200, live_cm_142()));
    let (opts, _dir) = opts_142(
        "apply",
        &server,
        CM_142,
        &["--server-side", "--force-conflicts", "--dry-run=server"],
    );
    cmd_apply(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert!(seen[0].contains("force=true"), "{seen:?}");
    assert!(seen[0].contains("dryRun=All"), "{seen:?}");

    // CSA --dry-run=server: GET + strategic-merge dry patch,
    // never SSA apply-patch.
    let (server, seen) = mock_142(|method, _path, _body| match method {
        "GET" => (200, live_cm_142()),
        "PATCH" => (200, live_cm_142()),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("apply", &server, CM_142, &["--dry-run=server"]);
    cmd_apply(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[1].starts_with("PATCH "), "{seen:?}");
    assert!(
        seen[1].contains("ct=application/strategic-merge-patch+json"),
        "{seen:?}"
    );
    assert!(seen[1].contains("dryRun=All"), "{seen:?}");
    assert!(seen[1].contains("fieldManager=kubectl"), "{seen:?}");
}

#[tokio::test]
async fn apply_force_only_on_invalid_and_replace_waits_142() {
    // Healthy object + --force: patch only, no DELETE.
    let (server, seen) = mock_142(|method, _path, _body| match method {
        "GET" => (200, live_cm_142()),
        "PATCH" => (200, live_cm_142()),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("apply", &server, CM_142, &["--force"]);
    cmd_apply(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.iter().any(|r| r.starts_with("DELETE")), "{seen:?}");

    // Invalid patch + --force: DELETE, wait NotFound, recreate.
    let gets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gets_handler = gets.clone();
    let (server, seen) = mock_142(move |method, _path, _body| match method {
        "GET" => {
            if gets_handler.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                (200, live_cm_142())
            } else {
                (404, status_142("NotFound", 404))
            }
        }
        "PATCH" => (422, status_142("Invalid", 422)),
        "DELETE" => (200, status_142("Success", 200)),
        "POST" => (201, live_cm_142()),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("apply", &server, CM_142, &["--force"]);
    cmd_apply(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    let methods: Vec<&str> = seen
        .iter()
        .map(|r| r.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        methods,
        ["GET", "PATCH", "DELETE", "GET", "POST"],
        "{seen:?}"
    );

    // --force --dry-run=server + Invalid: never really delete.
    let (server, seen) = mock_142(|method, _path, _body| match method {
        "GET" => (200, live_cm_142()),
        "PATCH" => (422, status_142("Invalid", 422)),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("apply", &server, CM_142, &["--force", "--dry-run=server"]);
    assert!(cmd_apply(&opts).await.is_err());
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.iter().any(|r| r.starts_with("DELETE")), "{seen:?}");

    // replace --force: object still Terminating on first GET
    // after DELETE; create only after NotFound.
    let gets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gets_handler = gets.clone();
    let (server, seen) = mock_142(move |method, _path, _body| match method {
        "DELETE" => (200, status_142("Success", 200)),
        "GET" => {
            if gets_handler.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                (200, live_cm_142())
            } else {
                (404, status_142("NotFound", 404))
            }
        }
        "POST" => (201, live_cm_142()),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("replace", &server, CM_142, &["--force"]);
    cmd_replace(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    let methods: Vec<&str> = seen
        .iter()
        .map(|r| r.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(methods, ["DELETE", "GET", "GET", "POST"], "{seen:?}");
}

#[tokio::test]
async fn apply_prune_scans_allowlist_and_guards_manual_142() {
    // Exact #142 repro: manual CM (no last-applied) sharing the
    // selector survives; orphan CM and orphan Deployment (kind
    // no longer in the manifest) are pruned; the full allowlist
    // (secrets/pods/endpoints/...) is scanned.
    let annotation = "{}";
    let cm_list = json!({"apiVersion": "v1", "kind": "ConfigMapList", "items": [
        {"metadata": {"name": "manual", "namespace": "default",
                      "labels": {"app": "demo"}}},
        {"metadata": {"name": "orphan", "namespace": "default",
                      "labels": {"app": "demo"},
                      "annotations": {
                          "kubectl.kubernetes.io/last-applied-configuration": annotation}}},
        {"metadata": {"name": "other", "namespace": "default",
                      "labels": {"app": "demo"},
                      "annotations": {
                          "kubectl.kubernetes.io/last-applied-configuration": annotation}}}
    ]})
    .to_string();
    let deploy_list = json!({"apiVersion": "apps/v1", "kind": "DeploymentList", "items": [
        {"metadata": {"name": "orphan-deploy", "namespace": "default",
                      "labels": {"app": "demo"},
                      "annotations": {
                          "kubectl.kubernetes.io/last-applied-configuration": annotation}}}
    ]})
    .to_string();
    let (server, seen) = mock_142(move |method, path, _body| {
        let path_only = path.split('?').next().unwrap_or(path);
        match (method, path_only) {
            ("GET", "/api/v1/namespaces/default/configmaps/other") => {
                (404, status_142("NotFound", 404))
            }
            ("POST", "/api/v1/namespaces/default/configmaps") => (201, live_cm_142()),
            ("GET", "/api/v1/namespaces/default/configmaps") => (200, cm_list.clone()),
            ("GET", "/apis/apps/v1/namespaces/default/deployments") => (200, deploy_list.clone()),
            ("DELETE", _) => (200, status_142("Success", 200)),
            ("GET", _) => (
                200,
                json!({"apiVersion": "v1", "kind": "List", "items": []}).to_string(),
            ),
            _ => (404, status_142("NotFound", 404)),
        }
    });
    let (opts, _dir) = opts_142("apply", &server, CM_142, &["--prune", "-l", "app=demo"]);
    cmd_apply(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    let deletes: Vec<&String> = seen.iter().filter(|r| r.starts_with("DELETE")).collect();
    assert_eq!(deletes.len(), 2, "{seen:?}");
    assert!(
        deletes.iter().any(|r| r.contains("/configmaps/orphan")),
        "{seen:?}"
    );
    assert!(
        deletes
            .iter()
            .any(|r| r.contains("/deployments/orphan-deploy")),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|r| r.contains("manual")), "{seen:?}");
    for kind in ["secrets", "pods", "endpoints", "replicationcontrollers"] {
        assert!(
            seen.iter()
                .any(|r| r.starts_with("GET") && r.contains(&format!("/{kind}?"))),
            "allowlist scan missing {kind}: {seen:?}"
        );
    }
}

const DEPLOY_142: &str = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 1\n  template:\n    metadata: {labels: {app: web}}\n    spec:\n      containers:\n      - name: web\n        image: nginx:1\n        livenessProbe:\n          httpGet: {path: /health, port: 8080}\n";

fn live_deploy_142(replicas: i64) -> String {
    let annotation = json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"name": "web", "namespace": "default"},
        "spec": {"replicas": 1, "template": {
            "metadata": {"labels": {"app": "web"}},
            "spec": {"containers": [
                {"name": "web", "image": "nginx:1",
                 "livenessProbe": {"httpGet": {"path": "/health", "port": 8080}}}]}}}
    })
    .to_string();
    json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"name": "web", "namespace": "default", "uid": "u1",
                     "resourceVersion": "9", "generation": 1,
                     "managedFields": [{"manager": "kubectl"}],
                     "annotations": {
                         "kubectl.kubernetes.io/last-applied-configuration": annotation}},
        "spec": {"replicas": replicas,
                 "strategy": {"type": "RollingUpdate"},
                 "template": {"metadata": {"labels": {"app": "web"}},
                              "spec": {"dnsPolicy": "ClusterFirst",
                                       "containers": [
                {"name": "web", "image": "nginx:1",
                 "imagePullPolicy": "IfNotPresent",
                 "livenessProbe": {"httpGet": {"path": "/health", "port": 8080,
                                               "scheme": "HTTP"},
                                   "periodSeconds": 10}}]}}},
        "status": {"readyReplicas": 1}
    })
    .to_string()
}

#[tokio::test]
async fn diff_server_dry_run_merged_142() {
    // Unchanged manifest vs defaulted live object: empty patch,
    // no PATCH, exit 0 (was false-positive exit 1).
    let (server, seen) = mock_142(|method, _path, _body| match method {
        "GET" => (200, live_deploy_142(1)),
        _ => (500, status_142("InternalError", 500)),
    });
    let (opts, _dir) = opts_142("diff", &server, DEPLOY_142, &[]);
    cmd_diff(&opts).await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");

    // Changed replicas: MERGED comes from a dry-run strategic
    // patch; defaults match LIVE so only replicas diff, exit 1.
    let changed = DEPLOY_142.replace("replicas: 1", "replicas: 2");
    let (server, seen) = mock_142(|method, _path, _body| match method {
        "GET" => (200, live_deploy_142(1)),
        "PATCH" => (200, live_deploy_142(2)),
        _ => (404, status_142("NotFound", 404)),
    });
    let (opts, _dir) = opts_142("diff", &server, &changed, &[]);
    let err = cmd_diff(&opts).await.unwrap_err();
    assert_eq!(crate::util::exit_code_of(&err), Some(1), "{err}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[1].contains("dryRun=All"), "{seen:?}");
    assert!(
        seen[1].contains("ct=application/strategic-merge-patch+json"),
        "{seen:?}"
    );
}

#[test]
fn ssa_prune_eligible_via_managed_fields() {
    let obj = serde_json::json!({"metadata": {"managedFields": [
        {"manager": "kubectl", "operation": "Apply"}]}});
    assert!(prune_eligible(&obj, true, "kubectl"));
    assert!(!prune_eligible(&obj, false, "kubectl"));
    assert!(!prune_eligible(&obj, true, "other"));
}
