use super::*;
use crate::client::{TableColumn, TableRow};

fn pod_table() -> TableData {
    TableData {
        columns: vec![
            TableColumn {
                name: "Name".into(),
                priority: 0,
            },
            TableColumn {
                name: "Ready".into(),
                priority: 0,
            },
            TableColumn {
                name: "IP".into(),
                priority: 1,
            },
        ],
        rows: vec![TableRow {
            cells: vec!["coredns-abc".into(), "1/1".into(), "10.0.0.1".into()],
            name: "coredns-abc".into(),
            namespace: "kube-system".into(),
            labels: vec![("app".into(), "coredns".into())],
        }],
    }
}

fn def(namespaced: bool) -> ResourceDef {
    ResourceDef {
        gvr: Gvr::new("", "v1", "pods"),
        kind: "Pod".into(),
        namespaced,
        aliases: &[],
    }
}

#[test]
fn describe_events_lease_and_explain_candidates() {
    // Cluster-scoped Node: no namespace (never
    // namespaces//), name+kind selector across namespaces.
    let node_def = ResourceDef {
        gvr: Gvr::new("", "v1", "nodes"),
        kind: "Node".into(),
        namespaced: false,
        aliases: &[],
    };
    let node = json!({"metadata": {"name": "node-1"}});
    let (ns, selector) = describe_events_query(&node_def, &node);
    assert_eq!(ns, None);
    assert_eq!(
        selector,
        "involvedObject.name=node-1,involvedObject.kind=Node"
    );
    // Namespaced object scopes to its namespace.
    let pod = json!({"metadata": {"name": "web", "namespace": "prod"}});
    let (ns, selector) = describe_events_query(&def(true), &pod);
    assert_eq!(ns.as_deref(), Some("prod"));
    assert_eq!(selector, "involvedObject.name=web,involvedObject.kind=Pod");
    // Lease section.
    let lease = json!({"spec": {"holderIdentity": "node-1",
        "acquireTime": "2026-12-19T00:00:00Z",
        "renewTime": "2026-12-19T01:00:00Z"}});
    let lines = node_lease_lines(Some(&lease));
    assert_eq!(lines[0], "Lease:");
    assert!(lines[1].contains("HolderIdentity:  node-1"), "{lines:?}");
    assert!(lines[3].contains("RenewTime:"), "{lines:?}");
    assert!(node_lease_lines(None).is_empty());
    // explain widgets.example.com.spec: the guessed
    // full-length candidate is rejected, the real
    // widgets.example.com candidate accepted.
    let parts: Vec<&str> = "widgets.example.com.spec".split('.').collect();
    let guessed = ResourceDef {
        gvr: Gvr::new("example.com.spec", "v1", "widgets"),
        kind: "widgets".into(),
        namespaced: true,
        aliases: &[],
    };
    assert!(!explain_candidate_ok(&guessed, &parts, 4));
    let real = ResourceDef {
        gvr: Gvr::new("example.com", "v1alpha1", "widgets"),
        kind: "Widget".into(),
        namespaced: true,
        aliases: &[],
    };
    assert!(explain_candidate_ok(&real, &parts, 3));
}

#[test]
fn server_table_all_namespaces_prepends_namespace() {
    // #58: `get po -A` (also -o wide / --show-labels /
    // multiple types) must show NAMESPACE first.
    let table = pod_table();
    let opts = GlobalOpts {
        all_namespaces: true,
        ..Default::default()
    };
    let (headers, rows) = server_table_rows(&opts, &def(true), &table, false);
    assert_eq!(headers, ["NAMESPACE", "NAME", "READY"]);
    assert_eq!(rows, [["kube-system", "coredns-abc", "1/1"]]);

    let opts = GlobalOpts {
        all_namespaces: true,
        output: Some("wide".into()),
        show_labels: true,
        ..Default::default()
    };
    let (headers, rows) = server_table_rows(&opts, &def(true), &table, false);
    assert_eq!(headers, ["NAMESPACE", "NAME", "READY", "IP", "LABELS"]);
    assert_eq!(
        rows,
        [[
            "kube-system",
            "coredns-abc",
            "1/1",
            "10.0.0.1",
            "app=coredns"
        ]]
    );

    let opts = GlobalOpts {
        all_namespaces: true,
        ..Default::default()
    };
    let (headers, rows) = server_table_rows(&opts, &def(true), &table, true);
    assert_eq!(headers, ["NAMESPACE", "NAME", "READY"]);
    assert_eq!(rows, [["kube-system", "pod/coredns-abc", "1/1"]]);
}

#[test]
fn server_table_no_namespace_without_all_namespaces_or_cluster_scoped() {
    let table = pod_table();
    let (headers, rows) = server_table_rows(&GlobalOpts::default(), &def(true), &table, false);
    assert_eq!(headers, ["NAME", "READY"]);
    assert_eq!(rows, [["coredns-abc", "1/1"]]);

    let opts = GlobalOpts {
        all_namespaces: true,
        ..Default::default()
    };
    let (headers, _) = server_table_rows(&opts, &def(false), &table, false);
    assert_eq!(headers, ["NAME", "READY"]);
}

#[test]
fn version_output_json_and_yaml_shape() {
    let doc = version_value(None);
    assert_eq!(
        doc["clientVersion"]["gitVersion"],
        format!("kube-oxide {}", env!("CARGO_PKG_VERSION"))
    );
    assert!(doc["kustomizeVersion"].is_string());
    assert!(doc.get("serverVersion").is_none());
    let json = serde_json::to_string_pretty(&doc).unwrap();
    let parsed: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, doc);
    let yaml = crate::yaml::to_string(&doc).unwrap();
    assert!(yaml.contains("clientVersion:"), "{yaml}");
    assert!(yaml.contains("gitVersion:"), "{yaml}");
    let with_server = version_value(Some(json!({"gitVersion": "v1.30.0"})));
    assert_eq!(with_server["serverVersion"]["gitVersion"], "v1.30.0");
}

fn discovered(
    group: &str,
    version: &str,
    resource: &str,
    kind: &str,
    namespaced: bool,
    verbs: &[&str],
) -> crate::client::DiscoveredResource {
    crate::client::DiscoveredResource {
        gvr: Gvr::new(group, version, resource),
        namespaced,
        kind: kind.into(),
        shortnames: vec![],
        verbs: verbs.iter().map(|v| v.to_string()).collect(),
        categories: vec![],
        singular_name: resource.trim_end_matches('s').to_string(),
    }
}

#[test]
fn api_resources_wide_verbs_and_filters() {
    let mut all = vec![
        discovered(
            "apps",
            "v1",
            "deployments",
            "Deployment",
            true,
            &["watch", "get", "list", "get"],
        ),
        discovered("", "v1", "pods", "Pod", true, &["get", "list", "watch"]),
        discovered("", "v1", "nodes", "Node", false, &["get", "list"]),
        discovered(
            "apps",
            "v1",
            "daemonsets",
            "DaemonSet",
            true,
            &["get", "list"],
        ),
    ];
    // pods/deployments are in category "all" upstream.
    all[0].categories = vec!["all".into()];
    all[1].categories = vec!["all".into()];
    all[1].shortnames = vec!["po".into()];
    let args = |rest: &[&str]| {
        let opts = parse_args_for(
            "api-resources",
            &rest.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .unwrap();
        let super::typed::TypedCommand::ApiResources(args) = opts.typed else {
            unreachable!()
        };
        args
    };
    // Wide adds VERBS + CATEGORIES (sorted, deduped); core first.
    let (headers, rows) = api_resource_table(&all, &args(&["-o", "wide"]), None, true);
    assert_eq!(
        headers,
        [
            "NAME",
            "SHORTNAMES",
            "APIVERSION",
            "NAMESPACED",
            "KIND",
            "VERBS",
            "CATEGORIES"
        ]
    );
    assert_eq!(rows[0][0], "nodes");
    assert_eq!(rows[1][0], "pods");
    assert_eq!(rows[1][6], "all");
    assert_eq!(rows[2][0], "daemonsets");
    assert_eq!(rows[2][6], "");
    assert_eq!(rows[3][5], "get,list,watch");
    assert_eq!(rows[3][6], "all");
    // --categories filters (any-match across repeats/commas).
    let (_, rows) = api_resource_table(&all, &args(&["--categories=all"]), None, false);
    assert_eq!(
        rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(),
        ["pods", "deployments"]
    );
    let (_, rows) = api_resource_table(&all, &args(&["--categories=nope,all"]), None, false);
    assert_eq!(rows.len(), 2);
    let (_, rows) = api_resource_table(&all, &args(&["--categories=nope"]), None, false);
    assert!(rows.is_empty());
    // -o json|yaml document: APIResourceList, per-resource
    // group/version/singularName/categories/shortNames.
    let doc = api_resources_value(&all, &args(&["--categories=all"]), None);
    assert_eq!(doc["kind"], "APIResourceList");
    assert_eq!(doc["apiVersion"], "v1");
    let resources = doc["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 2);
    assert_eq!(resources[0]["name"], "pods");
    assert_eq!(resources[0]["singularName"], "pod");
    assert_eq!(resources[0]["categories"], json!(["all"]));
    assert_eq!(resources[0]["shortNames"], json!(["po"]));
    assert!(resources[0].get("group").is_none());
    assert_eq!(resources[1]["group"], "apps");
    assert_eq!(resources[1]["version"], "v1");
    let yaml = crate::yaml::to_string(&doc).unwrap();
    assert!(yaml.contains("kind: APIResourceList"), "{yaml}");
    assert!(yaml.contains("categories:"), "{yaml}");
    // Filters: namespaced=false, api-group, verbs all-match.
    let (_, rows) = api_resource_table(&all, &args(&["--namespaced=false"]), None, false);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], "nodes");
    let (_, rows) = api_resource_table(&all, &args(&["--api-group=apps"]), None, false);
    assert_eq!(rows.len(), 2);
    let (_, rows) = api_resource_table(&all, &args(&["--verbs=list,watch"]), None, false);
    assert_eq!(
        rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(),
        ["pods", "deployments"]
    );
    // --sort-by=name|kind.
    let (_, rows) = api_resource_table(&all, &args(&[]), Some("name"), false);
    assert_eq!(rows[0][0], "daemonsets");
    let (_, rows) = api_resource_table(&all, &args(&[]), Some("kind"), false);
    assert_eq!(rows[0][4], "DaemonSet");
}

#[tokio::test]
async fn get_filename_fetches_manifest_objects_from_cluster() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = paths.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                seen.lock().unwrap().push(path.clone());
                let (status, body) = if path.contains("/configmaps/cm1") {
                    (
                        "200 OK",
                        json!({"apiVersion": "v1", "kind": "ConfigMap",
                               "metadata": {"name": "cm1", "namespace": "prod",
                                            "labels": {"app": "web"}},
                               "data": {"live": "yes"}}),
                    )
                } else if path.contains("/services/svc") {
                    (
                        "200 OK",
                        json!({"apiVersion": "v1", "kind": "Service",
                               "metadata": {"name": "svc", "namespace": "ctxns"}}),
                    )
                } else {
                    (
                        "404 Not Found",
                        json!({"kind": "Status", "reason": "NotFound",
                               "message": "not found"}),
                    )
                };
                let body = body.to_string();
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    let client = KubeClient::from_url(&format!("http://{addr}"), "ctxns").unwrap();
    // Multi-doc incl. manifest namespace (prod), no namespace
    // (context ctxns), and a missing object skipped via
    // --ignore-not-found. Live object wins over manifest data.
    let manifests = vec![
        json!({"apiVersion": "v1", "kind": "ConfigMap",
               "metadata": {"name": "cm1", "namespace": "prod"}}),
        json!({"apiVersion": "v1", "kind": "Service",
               "metadata": {"name": "svc"}}),
        json!({"apiVersion": "v1", "kind": "Pod",
               "metadata": {"name": "ghost", "namespace": "prod"}}),
    ];
    let opts = GlobalOpts {
        ignore_not_found: true,
        ..Default::default()
    };
    let items = fetch_manifest_objects(&client, &opts, &manifests)
        .await
        .unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].1["data"]["live"], "yes");
    assert_eq!(items[1].0.kind, "Service");
    let seen = paths.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|p| p == "/api/v1/namespaces/prod/configmaps/cm1"),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|p| p == "/api/v1/namespaces/ctxns/services/svc"),
        "{seen:?}"
    );
    // -n conflicting with the manifest namespace errors
    // before any fetch (upstream), it does not override.
    let before = paths.lock().unwrap().len();
    let opts = GlobalOpts {
        namespace: Some("staging".into()),
        ..Default::default()
    };
    assert!(
        fetch_manifest_objects(&client, &opts, &manifests[..1])
            .await
            .is_err()
    );
    assert_eq!(paths.lock().unwrap().len(), before);
    // -n matching / filling in is accepted; selector filters.
    let opts = GlobalOpts {
        namespace: Some("prod".into()),
        selector: Some("app=db".into()),
        ..Default::default()
    };
    let items = fetch_manifest_objects(&client, &opts, &manifests[..1])
        .await
        .unwrap();
    assert!(items.is_empty());
    // Nameless manifest object is a preflight error.
    let bad = vec![json!({"apiVersion": "v1", "kind": "Pod", "metadata": {}})];
    assert!(
        fetch_manifest_objects(&client, &GlobalOpts::default(), &bad)
            .await
            .is_err()
    );
}

#[test]
fn explain_type_names() {
    assert_eq!(
        explain_type_name(
            &json!({"type": "array", "items": {"$ref": "#/definitions/io.k8s.api.core.v1.ContainerPort"}})
        ),
        "[]ContainerPort"
    );
    assert_eq!(
        explain_type_name(&json!({"type": "object", "additionalProperties": {"type": "string"}})),
        "map[string]string"
    );
    assert_eq!(
        explain_type_name(&json!({"type": "integer", "format": "int32"})),
        "int32"
    );
}
