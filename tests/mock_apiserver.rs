// SPDX-License-Identifier: Apache-2.0
//! Integration tests against a mock Kubernetes API server.
//!
//! No cluster, Docker, or kind needed: a tiny HTTP server speaks just
//! enough of the apiserver API (list/get/delete/logs/version/discovery)
//! to exercise the real kube-rs client stack end to end. Real-cluster
//! tests with kind are tracked in PARITY.md.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use kube_oxide::client::KubeClient;
use kube_oxide::resource::Gvr;

/// Start a mock apiserver on an ephemeral port. Returns its base URL and a
/// receiver that yields "METHOD path" for every request it handled.
fn mock_apiserver() -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let tx = tx.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut parts = request.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let _ = tx.send(format!("{method} {path}"));

                let (content_type, body) = route(&method, &path);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    (format!("http://{addr}"), rx)
}

fn route(method: &str, path: &str) -> (&'static str, String) {
    if path.contains("watch=true") {
        return (
            "application/json",
            concat!(
                "{\"type\":\"ADDED\",\"object\":{\"metadata\":{\"name\":\"new-pod\",\"namespace\":\"default\",\"uid\":\"u9\"}}}\n",
                "{\"type\":\"BOOKMARK\",\"object\":{\"metadata\":{\"resourceVersion\":\"42\"}}}\n"
            )
            .into(),
        );
    }
    if path.contains("/configmaps") && path.contains("continue=page2") {
        return (
            "application/json",
            r#"{"kind":"ConfigMapList","metadata":{},"items":[{"metadata":{"name":"cm-2"}}]}"#
                .into(),
        );
    }
    if path.contains("/configmaps") {
        return ("application/json", r#"{"kind":"ConfigMapList","metadata":{"continue":"page2","resourceVersion":"7"},"items":[{"metadata":{"name":"cm-1"}}]}"#.into());
    }
    let path_only = path.split('?').next().unwrap_or(path);
    match (method, path_only) {
        ("GET", "/version") => (
            "application/json",
            r#"{"gitVersion":"v1.34.0-mock"}"#.into(),
        ),
        ("GET", "/api/v1/namespaces/default/pods") => (
            "application/json",
            r#"{"apiVersion":"v1","kind":"PodList","items":[
                {"apiVersion":"v1","kind":"Pod",
                 "metadata":{"name":"web-abc","namespace":"default",
                             "creationTimestamp":"2026-12-14T00:00:00Z"},
                 "status":{"phase":"Running","containerStatuses":[
                    {"name":"web","ready":true,"restartCount":0}]}}
            ]}"#
            .into(),
        ),
        ("GET", "/api/v1/namespaces/default/pods/web-abc/log") => {
            ("text/plain", "hello from web-abc\n".into())
        }
        ("DELETE", "/api/v1/namespaces/default/pods/web-abc") => (
            "application/json",
            r#"{"kind":"Status","apiVersion":"v1","status":"Success"}"#.into(),
        ),
        ("PATCH", "/apis/apps/v1/namespaces/default/deployments/web") => (
            "application/json",
            r#"{"apiVersion":"apps/v1","kind":"Deployment",
                "metadata":{"name":"web","namespace":"default"},
                "spec":{"replicas":5}}"#
                .into(),
        ),
        ("GET", "/api/v1") => (
            "application/json",
            r#"{"kind":"APIResourceList","groupVersion":"v1","resources":[
                {"name":"pods","namespaced":true,"kind":"Pod",
                 "verbs":["get","list","watch","delete"]},
                {"name":"pods/log","namespaced":true,"kind":"Pod",
                 "verbs":["get"]}
            ]}"#
            .into(),
        ),
        ("GET", "/apis") => (
            "application/json",
            r#"{"kind":"APIGroupList","groups":[
                {"name":"example.com",
                 "preferredVersion":{"groupVersion":"example.com/v1","version":"v1"},
                 "versions":[{"groupVersion":"example.com/v1","version":"v1"}]}
            ]}"#
            .into(),
        ),
        ("GET", "/apis/example.com/v1") => (
            "application/json",
            r#"{"kind":"APIResourceList","groupVersion":"example.com/v1","resources":[
                {"name":"widgets","namespaced":true,"kind":"Widget",
                 "verbs":["get","list","watch"]}
            ]}"#
            .into(),
        ),
        _ => (
            "application/json",
            r#"{"kind":"Status","apiVersion":"v1","status":"Success"}"#.into(),
        ),
    }
}

#[tokio::test]
async fn list_logs_delete_and_version() {
    let (url, requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");

    let items = client.list(&pods, Some("default")).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["metadata"]["name"], "web-abc");

    let logs = client
        .pod_logs("default", "web-abc", Some("web"), 100, false, Some(300))
        .await
        .unwrap();
    assert!(logs.contains("hello from web-abc"));

    client
        .delete(&pods, Some("default"), "web-abc")
        .await
        .unwrap();

    assert_eq!(client.server_version().await.unwrap(), "v1.34.0-mock");

    let seen: Vec<String> = requests.try_iter().collect();
    assert!(
        seen.iter()
            .any(|r| r.starts_with("GET /api/v1/namespaces/default/pods"))
    );
    assert!(
        seen.iter()
            .any(|r| r.starts_with("DELETE /api/v1/namespaces/default/pods/web-abc"))
    );
}

#[tokio::test]
async fn discovery_finds_crds_and_skips_subresources() {
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let discovered = client.discover().await.unwrap();
    assert!(
        discovered
            .iter()
            .any(|(gvr, ns, kind)| gvr.resource == "widgets" && *ns && kind == "Widget"),
        "CRD widgets should be discovered: {discovered:?}"
    );
    assert!(
        discovered
            .iter()
            .all(|(gvr, _, _)| !gvr.resource.contains('/')),
        "subresources must be skipped"
    );
}

#[tokio::test]
async fn scale_patch() {
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let deployments = Gvr::new("apps", "v1", "deployments");
    let patched = client
        .merge_patch(
            &deployments,
            Some("default"),
            "web",
            serde_json::json!({"spec": {"replicas": 5}}),
        )
        .await
        .unwrap();
    assert_eq!(patched["spec"]["replicas"], 5);
}

#[tokio::test]
async fn watch_and_log_streams() {
    use futures::StreamExt;
    use futures::io::AsyncBufReadExt;
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");

    let stream = client
        .watch_stream(&pods, Some("default"), "41")
        .await
        .unwrap();
    let lines: Vec<String> = stream.lines().map(|l| l.unwrap()).collect().await;
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("ADDED"));

    let stream = client
        .pod_logs_stream("default", "web-abc", Some("web"), 100, false, None)
        .await
        .unwrap();
    let lines: Vec<String> = stream.lines().map(|l| l.unwrap()).collect().await;
    assert_eq!(lines, vec!["hello from web-abc".to_string()]);
}

#[tokio::test]
async fn kill_evict_create_and_field_selector() {
    let (url, requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");
    client
        .kill(&pods, Some("default"), "web-abc")
        .await
        .unwrap();
    client.evict_pod("default", "web-abc").await.unwrap();
    let jobs = Gvr::new("batch", "v1", "jobs");
    client
        .create(
            &jobs,
            Some("default"),
            serde_json::json!({"apiVersion": "batch/v1", "kind": "Job",
                "metadata": {"name": "manual-1"}}),
        )
        .await
        .unwrap();
    let _ = client
        .list_field_selector(&pods, None, "spec.nodeName=node-1")
        .await
        .unwrap();
    let seen: Vec<String> = requests.try_iter().collect();
    assert!(
        seen.iter().any(|r| r.starts_with("DELETE")),
        "kill request missing: {seen:?}"
    );
    assert!(
        seen.iter()
            .any(|r| r == "POST /apis/batch/v1/namespaces/default/jobs"),
        "{seen:?}"
    );
    assert!(seen.iter().any(|r| r.contains("/eviction")), "{seen:?}");
    assert!(seen.iter().any(|r| r.contains("fieldSelector")), "{seen:?}");
}

#[tokio::test]
async fn list_pagination_follows_continue() {
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let cms = Gvr::new("", "v1", "configmaps");
    let items = client.list(&cms, Some("default")).await.unwrap();
    let names: Vec<&str> = items
        .iter()
        .map(|i| i["metadata"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["cm-1", "cm-2"]);
}
