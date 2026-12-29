// SPDX-License-Identifier: Apache-2.0
//! Integration tests against a mock Kubernetes API server.
//!
//! No cluster, Docker, or kind needed: a tiny HTTP server speaks just
//! enough of the apiserver API (list/get/delete/logs/version/discovery)
//! to exercise the real kube-rs client stack end to end. Known
//! gaps (including real-cluster coverage) are listed in the README.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use crate::client::{KubeClient, TableResult};
use crate::resource::Gvr;

/// Start a mock apiserver on an ephemeral port. Returns its base URL and a
/// receiver that yields "METHOD path" for every request it handled.
fn mock_apiserver() -> (String, mpsc::Receiver<String>) {
    mock_apiserver_agg(true)
}

fn mock_apiserver_agg(aggregated: bool) -> (String, mpsc::Receiver<String>) {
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
                let accept = request
                    .lines()
                    .find_map(|l| {
                        l.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("accept")
                                .then(|| value.trim().to_string())
                        })
                    })
                    .unwrap_or_default();
                let _ = tx.send(format!("{method} {path} accept={accept}"));

                let (status, content_type, body) = route(&method, &path, &accept, aggregated);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    (format!("http://{addr}"), rx)
}

fn route(
    method: &str,
    path: &str,
    accept: &str,
    aggregated: bool,
) -> (&'static str, &'static str, String) {
    if path.contains("watch=true") {
        return (
            "200 OK",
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
            "200 OK",
            "application/json",
            r#"{"kind":"ConfigMapList","metadata":{},"items":[{"metadata":{"name":"cm-2"}}]}"#
                .into(),
        );
    }
    if path.contains("/configmaps") {
        return ("200 OK", "application/json", r#"{"kind":"ConfigMapList","metadata":{"continue":"page2","resourceVersion":"7"},"items":[{"metadata":{"name":"cm-1"}}]}"#.into());
    }
    let path_only_pre = path.split('?').next().unwrap_or(path);
    if accept.contains("as=Table")
        && matches!(
            path_only_pre,
            "/api/v1/namespaces/default/pods" | "/api/v1/namespaces/default/pods/web-abc"
        )
    {
        return (
            "200 OK",
            "application/json",
            r#"{"kind":"Table","apiVersion":"meta.k8s.io/v1","metadata":{"resourceVersion":"7"},
                "columnDefinitions":[
                 {"name":"Name","type":"string","priority":0},
                 {"name":"Ready","type":"string","priority":0},
                 {"name":"Status","type":"string","priority":0},
                 {"name":"Restarts","type":"integer","priority":0},
                 {"name":"Age","type":"string","priority":0},
                 {"name":"IP","type":"string","priority":1},
                 {"name":"Node","type":"string","priority":1}],
                "rows":[{"cells":["web-abc","1/1","Running",0,"5m","10.0.0.1","node-1"],
                         "object":{"kind":"PartialObjectMetadata","apiVersion":"meta.k8s.io/v1",
                                   "metadata":{"name":"web-abc","namespace":"default",
                                               "labels":{"app":"web"}}}}]}"#
                .into(),
        );
    }
    if path_only_pre == "/api/v1/namespaces/default/secrets" {
        if accept.contains("as=Table") {
            return (
                "406 Not Acceptable",
                "application/json",
                r#"{"kind":"Status","apiVersion":"v1","status":"Failure","reason":"NotAcceptable","code":406,"message":"table not supported"}"#
                    .into(),
            );
        }
        return (
            "200 OK",
            "application/json",
            r#"{"apiVersion":"v1","kind":"SecretList","items":[{"metadata":{"name":"s-1","namespace":"default"}}]}"#
                .into(),
        );
    }
    if aggregated && path_only_pre == "/apis" && accept.contains("APIGroupDiscoveryList") {
        return (
            "200 OK",
            "application/json",
            r#"{"kind":"APIGroupDiscoveryList","apiVersion":"apidiscovery.k8s.io/v2","items":[
              {"metadata":{"name":""},"versions":[{"version":"v1","freshness":"Current","resources":[
                {"resource":"pods","responseKind":{"group":"","version":"v1","kind":"Pod"},"scope":"Namespaced","singularResource":"pod","verbs":["get","list","watch"],"shortNames":["po"]},
                {"resource":"pods/log","responseKind":{"group":"","version":"v1","kind":"Pod"},"scope":"Namespaced","verbs":["get"]},
                {"resource":"events","responseKind":{"group":"","version":"v1","kind":"Event"},"scope":"Namespaced","singularResource":"event","verbs":["get","list","watch","create"],"shortNames":["ev"]},
                {"resource":"bindings","responseKind":{"group":"","version":"v1","kind":"Binding"},"scope":"Namespaced","singularResource":"binding","verbs":["create"]}]}]},
              {"metadata":{"name":"authentication.k8s.io"},"versions":[{"version":"v1","freshness":"Current","resources":[
                {"resource":"tokenreviews","responseKind":{"group":"authentication.k8s.io","version":"v1","kind":"TokenReview"},"scope":"Cluster","singularResource":"tokenreview","verbs":["create"]}]}]},
              {"metadata":{"name":"example.com"},"versions":[{"version":"v1","freshness":"Current","resources":[
                {"resource":"widgets","responseKind":{"group":"example.com","version":"v1","kind":"Widget"},"scope":"Namespaced","singularResource":"widget","verbs":["get","list","watch"]}]}]}
            ]}"#
                .into(),
        );
    }
    let path_only = path.split('?').next().unwrap_or(path);
    match (method, path_only) {
        ("GET", "/version") => (
            "200 OK",
            "application/json",
            r#"{"gitVersion":"v1.34.0-mock"}"#.into(),
        ),
        ("GET", "/api/v1/namespaces/default/pods") => (
            "200 OK",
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
            ("200 OK", "text/plain", "hello from web-abc\n".into())
        }
        ("DELETE", "/api/v1/namespaces/default/pods/web-abc") => (
            "200 OK",
            "application/json",
            r#"{"kind":"Status","apiVersion":"v1","status":"Success"}"#.into(),
        ),
        ("PATCH", "/apis/apps/v1/namespaces/default/deployments/web") => (
            "200 OK",
            "application/json",
            r#"{"apiVersion":"apps/v1","kind":"Deployment",
                "metadata":{"name":"web","namespace":"default"},
                "spec":{"replicas":5}}"#
                .into(),
        ),
        ("GET", "/api/v1") => (
            "200 OK",
            "application/json",
            r#"{"kind":"APIResourceList","groupVersion":"v1","resources":[
                {"name":"pods","namespaced":true,"kind":"Pod",
                 "verbs":["get","list","watch","delete"]},
                {"name":"pods/log","namespaced":true,"kind":"Pod",
                 "verbs":["get"]},
                {"name":"events","namespaced":true,"kind":"Event",
                 "verbs":["get","list","watch","create"],"shortNames":["ev"]},
                {"name":"bindings","namespaced":true,"kind":"Binding",
                 "verbs":["create"]}
            ]}"#
            .into(),
        ),
        ("GET", "/apis") => (
            "200 OK",
            "application/json",
            r#"{"kind":"APIGroupList","groups":[
                {"name":"example.com",
                 "preferredVersion":{"groupVersion":"example.com/v1","version":"v1"},
                 "versions":[{"groupVersion":"example.com/v1","version":"v1"}]}
            ]}"#
            .into(),
        ),
        ("GET", "/apis/example.com/v1") => (
            "200 OK",
            "application/json",
            r#"{"kind":"APIResourceList","groupVersion":"example.com/v1","resources":[
                {"name":"widgets","namespaced":true,"kind":"Widget",
                 "verbs":["get","list","watch"]}
            ]}"#
            .into(),
        ),
        _ => (
            "200 OK",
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
        .pod_logs(
            "default",
            "web-abc",
            Some("web"),
            Some(100),
            false,
            Some(300),
        )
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
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");

    let stream = client
        .watch_stream(&pods, Some("default"), "41")
        .await
        .unwrap();
    let lines: Vec<String> = stream.map(|l| l.unwrap()).collect().await;
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("ADDED"));

    let stream = client
        .pod_logs_stream(
            "default",
            "web-abc",
            Some("web"),
            Some(100),
            false,
            None,
            crate::client::MAX_CLI_LOG_LINE_BYTES,
        )
        .await
        .unwrap();
    let lines: Vec<String> = stream.map(|l| l.unwrap()).collect().await;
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
            .any(|r| r.starts_with("POST /apis/batch/v1/namespaces/default/jobs")),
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

#[tokio::test]
async fn table_list_and_get_send_accept_and_parse_rows() {
    let (url, requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");
    let TableResult::Table(table) = client
        .list_table(&pods, Some("default"), Some("app=web"), None)
        .await
        .unwrap()
    else {
        panic!("expected server-side Table");
    };
    assert_eq!(table.columns[0].name, "Name");
    assert_eq!(table.columns[5].priority, 1);
    assert_eq!(table.rows.len(), 1);
    assert_eq!(
        table.rows[0].cells,
        vec!["web-abc", "1/1", "Running", "0", "5m", "10.0.0.1", "node-1"]
    );
    assert_eq!(table.rows[0].name, "web-abc");
    assert_eq!(table.rows[0].namespace, "default");
    assert_eq!(table.rows[0].labels, vec![("app".into(), "web".into())]);
    let TableResult::Table(single) = client
        .get_table(&pods, Some("default"), "web-abc")
        .await
        .unwrap()
    else {
        panic!("expected server-side Table for single get");
    };
    assert_eq!(single.rows[0].cells[0], "web-abc");
    let seen: Vec<String> = requests.try_iter().collect();
    assert!(
        seen.iter()
            .all(|r| r.contains("as=Table") && r.contains("g=meta.k8s.io") && r.contains("v=v1")),
        "every table request must send as=Table Accept: {seen:?}"
    );
    assert!(
        seen.iter().any(|r| r.contains("labelSelector=app%3Dweb")),
        "selector must go to the server: {seen:?}"
    );
}

#[tokio::test]
async fn table_falls_back_to_json_list() {
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    // Server ignores Accept and returns a plain list (with pagination).
    let cms = Gvr::new("", "v1", "configmaps");
    let TableResult::Objects(items) = client
        .list_table(&cms, Some("default"), None, None)
        .await
        .unwrap()
    else {
        panic!("expected JSON fallback objects");
    };
    let names: Vec<&str> = items
        .iter()
        .map(|i| i["metadata"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["cm-1", "cm-2"]);
    // Server rejects Table with 406: retry as plain JSON.
    let secrets = Gvr::new("", "v1", "secrets");
    let TableResult::Objects(items) = client
        .list_table(&secrets, Some("default"), None, None)
        .await
        .unwrap()
    else {
        panic!("expected JSON fallback objects after 406");
    };
    assert_eq!(items[0]["metadata"]["name"], "s-1");
}

#[tokio::test]
async fn aggregated_discovery_includes_non_listable_and_shortnames() {
    let (url, requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let resources = client.discover_resources().await.unwrap();
    let find = |name: &str| {
        resources
            .iter()
            .find(|r| r.gvr.resource == name)
            .unwrap_or_else(|| panic!("{name} missing from {resources:?}"))
    };
    assert_eq!(find("events").shortnames, vec!["ev".to_string()]);
    assert_eq!(find("events").gvr.group, "");
    assert_eq!(find("bindings").kind, "Binding");
    assert_eq!(find("tokenreviews").verbs, vec!["create".to_string()]);
    assert!(!find("tokenreviews").namespaced);
    assert!(resources.iter().all(|r| !r.gvr.resource.contains('/')));
    // One aggregated request, no per-group round trips.
    let seen: Vec<String> = requests.try_iter().collect();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].contains("APIGroupDiscoveryList"), "{seen:?}");
    // discover() stays listable-only for resolve/tree/TUI callers.
    let listable = client.discover().await.unwrap();
    assert!(listable.iter().any(|(g, _, _)| g.resource == "widgets"));
    assert!(
        listable
            .iter()
            .all(|(g, _, _)| g.resource != "bindings" && g.resource != "tokenreviews")
    );
}

#[tokio::test]
async fn legacy_discovery_fallback_includes_non_listable_and_ev() {
    let (url, _requests) = mock_apiserver_agg(false);
    let client = KubeClient::from_url(&url, "default").unwrap();
    let resources = client.discover_resources().await.unwrap();
    let events = resources
        .iter()
        .find(|r| r.gvr.resource == "events")
        .expect("core events via legacy discovery");
    assert_eq!(events.shortnames, vec!["ev".to_string()]);
    assert!(resources.iter().any(|r| r.gvr.resource == "bindings"));
    assert!(resources.iter().any(|r| r.gvr.resource == "widgets"));
}

#[tokio::test]
async fn discovery_disk_cache_avoids_second_fetch() {
    let dir = std::env::temp_dir().join(format!(
        "kube-oxide-discovery-cache-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: only this test reads KUBE_OXIDE_CACHE_DIR, and it
    // removes it before returning.
    unsafe { std::env::set_var("KUBE_OXIDE_CACHE_DIR", &dir) };
    let (url, requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let first = client.discover_resources_cached(true).await.unwrap();
    let fetched: Vec<String> = requests.try_iter().collect();
    assert_eq!(fetched.len(), 1, "{fetched:?}");
    let second = client.discover_resources_cached(true).await.unwrap();
    let refetched: Vec<String> = requests.try_iter().collect();
    assert!(
        refetched.is_empty(),
        "cache hit must not fetch: {refetched:?}"
    );
    assert_eq!(first.len(), second.len());
    assert!(second.iter().any(|r| r.gvr.resource == "tokenreviews"));
    // --cached=false bypasses the disk cache.
    let _ = client.discover_resources_cached(false).await.unwrap();
    assert_eq!(requests.try_iter().count(), 1);
    unsafe { std::env::remove_var("KUBE_OXIDE_CACHE_DIR") };
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn websocket_requests_carry_user_agent() {
    // exec/attach/port-forward upgrade requests are built
    // inside kube-rs; the UA must ride the config headers
    // layer (#37). The mock 404s every upgrade; we only
    // assert the request shape it received.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let tx = tx.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).to_string());
                let body = "{\"kind\":\"Status\",\"apiVersion\":\"v1\",\"status\":\"Failure\",\"reason\":\"NotFound\",\"message\":\"pods \\\"web\\\" not found\",\"code\":404}";
                let response = format!(
                    "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    let client = KubeClient::from_url(&format!("http://{addr}"), "default").unwrap();
    let _ = client
        .exec_command("default", "web", None, &["true".to_string()], false)
        .await;
    let _ = client.attach("default", "web", None).await;
    let _ = client.portforward("default", "web", 8080).await;
    let requests: Vec<String> = rx.try_iter().collect();
    assert_eq!(requests.len(), 3, "{requests:?}");
    for request in &requests {
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.contains("user-agent: kube-oxide/"),
            "missing UA: {request}"
        );
        assert_eq!(
            lower.matches("user-agent:").count(),
            1,
            "duplicate UA: {request}"
        );
    }
    assert!(requests[0].contains("/exec"), "{}", requests[0]);
    assert!(requests[1].contains("/attach"), "{}", requests[1]);
    assert!(requests[2].contains("/portforward"), "{}", requests[2]);
}

#[tokio::test]
async fn watch_until_sees_watch_event_and_times_out() {
    let (url, _requests) = mock_apiserver();
    let client = KubeClient::from_url(&url, "default").unwrap();
    let pods = Gvr::new("", "v1", "pods");
    // Initial list has web-abc only; new-pod arrives via watch.
    let met = client
        .watch_until(
            &pods,
            Some("default"),
            None,
            None,
            Some(std::time::Instant::now() + std::time::Duration::from_secs(5)),
            |items| items.iter().any(|i| i["metadata"]["name"] == "new-pod"),
        )
        .await
        .unwrap();
    assert!(met);
    let met = client
        .watch_until(
            &pods,
            Some("default"),
            None,
            None,
            Some(std::time::Instant::now() + std::time::Duration::from_millis(300)),
            |_| false,
        )
        .await
        .unwrap();
    assert!(!met);
}
