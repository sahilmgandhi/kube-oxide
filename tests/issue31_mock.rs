// SPDX-License-Identifier: Apache-2.0
//! Issue #31 regression tests: drain/PDB eviction, watch 410 relist,
//! multi-page pagination, cordon/taint/CSR request shapes — against a
//! stateful mock apiserver, no cluster needed.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use kube_oxide::client::KubeClient;
use kube_oxide::resource::Gvr;

type Handler = Arc<dyn Fn(&str, &str) -> (u16, String) + Send + Sync>;

fn mock(handler: Handler) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let handler = handler.clone();
            let seen = seen2.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut parts = request.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                seen.lock().unwrap().push(format!("{method} {path}"));
                let (status, body) = handler(&method, &path);
                let reason = match status {
                    200 => "OK",
                    201 => "Created",
                    410 => "Gone",
                    429 => "Too Many Requests",
                    _ => "Status",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn pagination_three_pages_with_encoded_continue() {
    // Continue tokens are opaque and may need URL-encoding (+/=).
    let (url, seen) = mock(Arc::new(|_, path| {
        if path.contains("continue=tok%2B2%3D") {
            (200, r#"{"kind":"ConfigMapList","metadata":{"continue":"tok3"},"items":[{"metadata":{"name":"cm-2"}}]}"#.into())
        } else if path.contains("continue=tok3") {
            (
                200,
                r#"{"kind":"ConfigMapList","metadata":{},"items":[{"metadata":{"name":"cm-3"}}]}"#
                    .into(),
            )
        } else {
            (200, r#"{"kind":"ConfigMapList","metadata":{"continue":"tok+2=","resourceVersion":"9"},"items":[{"metadata":{"name":"cm-1"}}]}"#.into())
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    let (items, rv) = client
        .list_with_rv(&Gvr::new("", "v1", "configmaps"), Some("default"))
        .await
        .unwrap();
    let names: Vec<&str> = items
        .iter()
        .map(|i| i["metadata"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["cm-1", "cm-2", "cm-3"]);
    assert_eq!(rv.as_deref(), Some("9"));
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn watch_410_error_then_relist_recovers() {
    use futures::StreamExt;
    let lists = Arc::new(AtomicUsize::new(0));
    let lists2 = lists.clone();
    let (url, _seen) = mock(Arc::new(move |_, path| {
        if path.contains("watch=true") {
            // Expired resourceVersion: ERROR Status code 410, stream ends.
            (200, "{\"type\":\"ERROR\",\"object\":{\"kind\":\"Status\",\"status\":\"Failure\",\"reason\":\"Expired\",\"code\":410,\"message\":\"too old resource version\"}}\n".into())
        } else {
            let n = lists2.fetch_add(1, Ordering::SeqCst);
            let rv = if n == 0 { "41" } else { "99" };
            (
                200,
                format!(
                    r#"{{"kind":"PodList","metadata":{{"resourceVersion":"{rv}"}},"items":[{{"metadata":{{"name":"web-1","namespace":"default"}}}}]}}"#
                ),
            )
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");
    let (_items, rv) = client.list_with_rv(&pods, Some("default")).await.unwrap();
    assert_eq!(rv.as_deref(), Some("41"));

    let stream = client
        .watch_stream(&pods, Some("default"), "41")
        .await
        .unwrap();
    let lines: Vec<String> = stream.map(|l| l.unwrap()).collect().await;
    assert_eq!(lines.len(), 1);
    let event: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(event["type"], "ERROR");
    assert_eq!(event["object"]["code"], 410);

    // Relist (what the TUI does on ERROR) gets a fresh resourceVersion.
    let (items, rv) = client.list_with_rv(&pods, Some("default")).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(rv.as_deref(), Some("99"));
}

#[tokio::test]
async fn eviction_pdb_429_then_success() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts2 = attempts.clone();
    let (url, seen) = mock(Arc::new(move |method, path| {
        if method == "POST" && path.contains("/eviction") {
            if attempts2.fetch_add(1, Ordering::SeqCst) == 0 {
                (429, r#"{"kind":"Status","status":"Failure","reason":"TooManyRequests","code":429,"message":"Cannot evict pod as it would violate the pod's disruption budget."}"#.into())
            } else {
                (201, r#"{"kind":"Status","status":"Success"}"#.into())
            }
        } else {
            (200, r#"{"kind":"Status","status":"Success"}"#.into())
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    // kube-rs retries 429 internally; drain adds its own PDB retry
    // loop (is_pdb_block) for refusals that outlast transport retries.
    client.evict_pod("default", "web-1").await.unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|r| r == "POST /api/v1/namespaces/default/pods/web-1/eviction")
    );
}

#[tokio::test]
async fn cordon_taint_and_csr_request_shapes() {
    let (url, seen) = mock(Arc::new(|_, path| {
        if path.contains("/nodes/node-1") {
            (200, r#"{"kind":"Node","metadata":{"name":"node-1"},"spec":{"taints":[{"key":"dedicated","value":"gpu","effect":"NoSchedule"}]}}"#.into())
        } else {
            (200, r#"{"kind":"Status","status":"Success"}"#.into())
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    let nodes = Gvr::new("", "v1", "nodes");
    // cordon
    client
        .merge_patch(
            &nodes,
            None,
            "node-1",
            serde_json::json!({"spec": {"unschedulable": true}}),
        )
        .await
        .unwrap();
    // taint replace (get + replace round-trip)
    let mut node = client.get(&nodes, None, "node-1").await.unwrap();
    node["spec"]["taints"] = serde_json::json!([]);
    client.replace(&nodes, None, "node-1", node).await.unwrap();
    // certificate approve subresource
    client
        .raw_request(
            "PUT",
            "/apis/certificates.k8s.io/v1/certificatesigningrequests/csr-1/approval",
            Some(serde_json::json!({"status": {"conditions": [{"type": "Approved", "status": "True"}]}})),
        )
        .await
        .unwrap();
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|r| r.starts_with("PATCH /api/v1/nodes/node-1")),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|r| r.starts_with("PUT /api/v1/nodes/node-1")),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|r| r
                == "PUT /apis/certificates.k8s.io/v1/certificatesigningrequests/csr-1/approval"),
        "{seen:?}"
    );
}

#[tokio::test]
async fn pagination_over_1000_objects_three_pages() {
    // 2500 objects at limit=1000: three pages, continue tokens
    // chained, no duplicates or drops at page boundaries.
    let (url, seen) = mock(Arc::new(|_, path| {
        let page = |start: usize, cont: Option<&str>| {
            let items: Vec<String> = (start..start + 1000.min(2500 - start))
                .map(|i| format!(r#"{{"metadata":{{"name":"cm-{i:04}"}}}}"#))
                .collect();
            let cont = cont
                .map(|c| format!(r#","continue":"{c}""#))
                .unwrap_or_default();
            (
                200,
                format!(
                    r#"{{"kind":"ConfigMapList","metadata":{{"resourceVersion":"7"{cont}}},"items":[{}]}}"#,
                    items.join(",")
                ),
            )
        };
        if path.contains("continue=p3") {
            page(2000, None)
        } else if path.contains("continue=p2") {
            page(1000, Some("p3"))
        } else {
            assert!(path.contains("limit=1000"), "{path}");
            page(0, Some("p2"))
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    let (items, rv) = client
        .list_with_rv(&Gvr::new("", "v1", "configmaps"), Some("default"))
        .await
        .unwrap();
    assert_eq!(items.len(), 2500);
    assert_eq!(rv.as_deref(), Some("7"));
    let names: std::collections::HashSet<&str> = items
        .iter()
        .map(|i| i["metadata"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 2500);
    assert!(names.contains("cm-0000") && names.contains("cm-2499"));
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn watch_churn_events_then_relist() {
    // ADDED/MODIFIED/DELETED churn + BOOKMARK in one stream,
    // then a relist reflecting the post-churn state.
    use futures::StreamExt;
    let lists = Arc::new(AtomicUsize::new(0));
    let lists2 = lists.clone();
    let (url, _seen) = mock(Arc::new(move |_, path| {
        if path.contains("watch=true") {
            let ev = |t: &str, name: &str, rv: &str| {
                format!(
                    r#"{{"type":"{t}","object":{{"kind":"Pod","metadata":{{"name":"{name}","namespace":"default","resourceVersion":"{rv}"}}}}}}"#
                )
            };
            (
                200,
                [
                    ev("ADDED", "web-2", "42"),
                    ev("MODIFIED", "web-1", "43"),
                    ev("DELETED", "web-2", "44"),
                    r#"{"type":"BOOKMARK","object":{"kind":"Pod","metadata":{"resourceVersion":"45"}}}"#
                        .to_string(),
                ]
                .join("\n")
                    + "\n",
            )
        } else if lists2.fetch_add(1, Ordering::SeqCst) == 0 {
            (200, r#"{"kind":"PodList","metadata":{"resourceVersion":"41"},"items":[{"metadata":{"name":"web-1","namespace":"default"}}]}"#.into())
        } else {
            (200, r#"{"kind":"PodList","metadata":{"resourceVersion":"45"},"items":[{"metadata":{"name":"web-1","namespace":"default"}}]}"#.into())
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");
    let (_items, rv) = client.list_with_rv(&pods, Some("default")).await.unwrap();
    assert_eq!(rv.as_deref(), Some("41"));
    let stream = client
        .watch_stream(&pods, Some("default"), "41")
        .await
        .unwrap();
    let lines: Vec<String> = stream.map(|l| l.unwrap()).collect().await;
    let types: Vec<String> = lines
        .iter()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(types, vec!["ADDED", "MODIFIED", "DELETED", "BOOKMARK"]);
    let (items, rv) = client.list_with_rv(&pods, Some("default")).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(rv.as_deref(), Some("45"));
}

#[tokio::test]
async fn crd_upgrade_apply_request_shape() {
    // CRD version upgrade: server-side apply PATCH of the CRD
    // with a new served/storage version, fieldManager set.
    let (url, seen) = mock(Arc::new(|method, path| {
        if method == "PATCH" && path.contains("customresourcedefinitions/widgets.example.com") {
            (
                200,
                r#"{"kind":"CustomResourceDefinition","metadata":{"name":"widgets.example.com"},"spec":{"versions":[{"name":"v1","served":true,"storage":true}]}}"#
                    .into(),
            )
        } else {
            (200, r#"{"kind":"Status","status":"Success"}"#.into())
        }
    }));
    let client = KubeClient::from_url(&url, "default").unwrap();
    let crd = serde_json::json!({
        "apiVersion": "apiextensions.k8s.io/v1",
        "kind": "CustomResourceDefinition",
        "metadata": {"name": "widgets.example.com"},
        "spec": {
            "group": "example.com",
            "names": {"kind": "Widget", "plural": "widgets"},
            "scope": "Namespaced",
            "versions": [
                {"name": "v1beta1", "served": true, "storage": false,
                 "schema": {"openAPIV3Schema": {"type": "object"}}},
                {"name": "v1", "served": true, "storage": true,
                 "schema": {"openAPIV3Schema": {"type": "object"}}}
            ]
        }
    });
    let out = client
        .raw_request(
            "PATCH",
            "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/widgets.example.com?fieldManager=kubectl-oxide&force=true",
            Some(crd),
        )
        .await
        .unwrap();
    assert_eq!(out["spec"]["versions"][0]["storage"], true);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0].starts_with("PATCH /apis/apiextensions.k8s.io/v1/customresourcedefinitions/"),
        "{seen:?}"
    );
    assert!(seen[0].contains("fieldManager=kubectl-oxide"), "{seen:?}");
}
