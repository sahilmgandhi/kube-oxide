use super::*;
use serde_json::json;

#[test]
fn filter_label_selector_forms() {
    let obj = json!({"metadata": {"name": "web-1", "namespace": "default",
        "labels": {"app": "web", "tier": "front"}}});
    assert!(matches_filter(&obj, "app=web"));
    assert!(matches_filter(&obj, "app!=db"));
    assert!(!matches_filter(&obj, "app!=web"));
    assert!(matches_filter(&obj, "app in (web,api)"));
    assert!(matches_filter(&obj, "app notin (api)"));
    assert!(matches_filter(&obj, "app=web,tier=front"));
    assert!(!matches_filter(&obj, "app=web,tier=back"));
    assert!(matches_filter(&obj, "-l app=web"));
    assert!(matches_filter(&obj, "web"));
    assert!(!matches_filter(&obj, "!app=web"));
}

#[test]
fn encode_segment_blocks_path_and_query_injection() {
    assert_eq!(encode_segment(".."), "%2E%2E");
    assert_eq!(encode_segment("../secrets/x"), "..%2Fsecrets%2Fx");
    assert_eq!(
        encode_segment("a?watch=true&x=1"),
        "a%3Fwatch%3Dtrue%26x%3D1"
    );
    assert_eq!(encode_segment("web-1"), "web-1");
    let gvr = Gvr::new("", "v1", "pods");
    assert_eq!(
        gvr.object_path(Some("default"), "../secrets/api-token"),
        "/api/v1/namespaces/default/pods/..%2Fsecrets%2Fapi-token"
    );
}

#[test]
fn resolves_aliases_and_gvr() {
    assert!(matches!(resolve("po", &[]), Some(Resolved::Resource(d)) if d.gvr.resource == "pods"));
    assert!(matches!(resolve("deploy", &[]), Some(Resolved::Resource(d)) if d.gvr.group == "apps"));
    assert!(
        matches!(resolve("apps/v1/deployments", &[]), Some(Resolved::Resource(d)) if d.kind == "Deployment")
    );
    assert!(matches!(resolve("v1/pods", &[]), Some(Resolved::Resource(d)) if d.kind == "Pod"));
    assert!(matches!(
        resolve("pulse", &[]),
        Some(Resolved::Special(SpecialView::Pulses))
    ));
    assert!(
        resolve("nonsense-xyz", &[]).is_none()
            || matches!(resolve("nonsense-xyz", &[]), Some(Resolved::Dynamic(_)))
    );
}

#[test]
fn renderer_fixtures() {
    // Table-driven renderer checks (k9s fixture style).
    let now = parse_rfc3339_unix("2026-12-14T04:00:00Z").unwrap();
    let cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "pods",
            json!({"metadata": {"name": "web-1", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"containers": [{"name": "web"}]},
                   "status": {"phase": "Running",
                              "containerStatuses": [{"ready": true, "restartCount": 2}]}}),
            "STATUS",
            "Running",
        ),
        (
            "deployments",
            json!({"metadata": {"name": "web", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"replicas": 3},
                   "status": {"readyReplicas": 2, "availableReplicas": 2}}),
            "READY",
            "2/3",
        ),
        (
            "services",
            json!({"metadata": {"name": "web", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"type": "ClusterIP", "clusterIP": "10.0.0.1",
                            "ports": [{"port": 80}]}}),
            "CLUSTER-IP",
            "10.0.0.1",
        ),
        (
            "namespaces",
            json!({"metadata": {"name": "prod",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "status": {"phase": "Active"}}),
            "STATUS",
            "Active",
        ),
        (
            "statefulsets",
            json!({"metadata": {"name": "db", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"replicas": 3},
                   "status": {"readyReplicas": 3, "updatedReplicas": 3,
                              "availableReplicas": 3}}),
            "READY",
            "3/3",
        ),
        (
            "daemonsets",
            json!({"metadata": {"name": "agent", "namespace": "kube-system",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "status": {"desiredNumberScheduled": 5,
                              "currentNumberScheduled": 5, "numberReady": 4}}),
            "READY",
            "4",
        ),
        (
            "cronjobs",
            json!({"metadata": {"name": "backup", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"schedule": "0 2 * * *", "suspend": false},
                   "status": {"active": []}}),
            "SCHEDULE",
            "0 2 * * *",
        ),
    ];
    check_renderer_cases(cases, now);
}

#[test]
fn renderer_fixtures_more() {
    let now = parse_rfc3339_unix("2026-12-14T04:00:00Z").unwrap();
    let cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "jobs",
            json!({"metadata": {"name": "migrate", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"completions": 4},
                   "status": {"succeeded": 4}}),
            "COMPLETIONS",
            "4/4",
        ),
        (
            "configmaps",
            json!({"metadata": {"name": "cfg", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "data": {"a": "1", "b": "2"}}),
            "DATA",
            "2",
        ),
        (
            "secrets",
            json!({"metadata": {"name": "tok", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "data": {"token": "aHVudGVyMg=="}}),
            "DATA",
            "1",
        ),
        (
            "ingresses",
            json!({"metadata": {"name": "web", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"ingressClassName": "nginx",
                            "rules": [{"host": "web.example.com"}]}}),
            "HOSTS",
            "web.example.com",
        ),
        (
            "persistentvolumeclaims",
            json!({"metadata": {"name": "data", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "spec": {"storageClassName": "fast",
                            "accessModes": ["ReadWriteOnce"]},
                   "status": {"phase": "Bound", "capacity": {"storage": "10Gi"}}}),
            "STATUS",
            "Bound",
        ),
        (
            "rolebindings",
            json!({"metadata": {"name": "read-pods", "namespace": "default",
                    "creationTimestamp": "2026-12-14T03:00:00Z"},
                   "roleRef": {"kind": "Role", "name": "pod-reader"}}),
            "ROLE",
            "Role/pod-reader",
        ),
        (
            "nodes",
            json!({"metadata": {"name": "node-1",
                    "creationTimestamp": "2026-12-14T03:00:00Z",
                    "labels": {"node-role.kubernetes.io/control-plane": ""}},
                   "status": {"conditions": [{"type": "Ready", "status": "True"}],
                              "nodeInfo": {"kubeletVersion": "v1.34.0"}}}),
            "STATUS",
            "Ready",
        ),
    ];
    check_renderer_cases(cases, now);
}

fn check_renderer_cases(cases: Vec<(&str, Value, &str, &str)>, now: i64) {
    for (resource, obj, column, expected) in cases {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == resource)
            .unwrap();
        let cols = columns_for(&def, true);
        let idx = cols.iter().position(|c| *c == column).unwrap();
        let row = row_for(&def, &obj, true, now);
        assert_eq!(row[idx], expected, "{resource} {column}");
    }
}

#[test]
fn cyclic_user_alias_and_malformed_inputs_do_not_panic() {
    let aliases = vec![
        ("a".to_string(), "b".to_string()),
        ("b".to_string(), "a".to_string()),
        ("self".to_string(), "self".to_string()),
    ];
    assert!(resolve("a", &aliases).is_none());
    assert!(resolve("self", &aliases).is_none());
    // Alias chains still resolve.
    let aliases = vec![
        ("a".to_string(), "b".to_string()),
        ("b".to_string(), "services".to_string()),
    ];
    assert!(
        matches!(resolve("a", &aliases), Some(Resolved::Resource(d)) if d.gvr.resource == "services")
    );
    let obj = json!({"metadata": {"name": "web-1"}});
    assert!(matches_filter(&obj, &"!".repeat(10_000)));
    assert!(matches_filter(&obj, &format!("{}web", "!".repeat(10_000))));
    // Out-of-range / overflowing timestamps are rejected, and
    // numeric offsets are applied rather than ignored.
    assert_eq!(parse_rfc3339_unix("2026-13-40T99:99:99Z"), None);
    assert_eq!(parse_rfc3339_unix("999999999999-01-01T00:00:00Z"), None);
    assert_eq!(parse_rfc3339_unix("2026-02-29T00:00:00Z"), None);
    assert_eq!(
        parse_rfc3339_unix("2026-01-01T09:00:00+09:00"),
        parse_rfc3339_unix("2026-01-01T00:00:00Z")
    );
}

#[test]
fn user_alias_wins() {
    let aliases = vec![("po".to_string(), "services".to_string())];
    assert!(
        matches!(resolve("po", &aliases), Some(Resolved::Resource(d)) if d.gvr.resource == "services")
    );
}

#[test]
fn age_math() {
    let ts = parse_rfc3339_unix("2026-12-14T03:18:20Z").unwrap();
    assert_eq!(format_age(30), "30s");
    assert_eq!(format_age(3600), "1h");
    assert_eq!(format_age(86_400 * 3), "3d");
    // Round-trip sanity: one day later is +86400.
    let ts2 = parse_rfc3339_unix("2026-12-15T03:18:20Z").unwrap();
    assert_eq!(ts2 - ts, 86_400);
}

#[test]
fn pod_row() {
    let def = registry()
        .into_iter()
        .find(|d| d.gvr.resource == "pods")
        .unwrap();
    let pod = json!({
        "metadata": {"name": "web-abc", "namespace": "prod",
                     "creationTimestamp": "2026-12-14T00:00:00Z"},
        "status": {"phase": "Running", "containerStatuses": [
            {"name": "web", "ready": true, "restartCount": 2},
            {"name": "sidecar", "ready": false, "restartCount": 1,
             "state": {"waiting": {"reason": "CrashLoopBackOff"}}}
        ]}
    });
    let now = parse_rfc3339_unix("2026-12-14T02:00:00Z").unwrap();
    let row = row_for(&def, &pod, true, now);
    assert_eq!(
        row,
        vec![
            "prod",
            "web-abc",
            "1/2",
            "CrashLoopBackOff",
            "3",
            "n/a",
            "n/a",
            "2h"
        ]
    );
    assert_eq!(row_health(&def, &pod), 2);
    // Native sidecars count in READY; Succeeded shows as
    // Completed (kubectl/k9s list parity).
    let pod = json!({
        "metadata": {"name": "job-1", "namespace": "prod",
                     "creationTimestamp": "2026-12-14T00:00:00Z"},
        "spec": {
            "containers": [{"name": "main"}],
            "initContainers": [
                {"name": "side", "restartPolicy": "Always"},
                {"name": "init", "restartPolicy": "Never"}
            ]
        },
        "status": {"phase": "Succeeded",
            "containerStatuses": [{"name": "main", "ready": true, "restartCount": 0}],
            "initContainerStatuses": [
                {"name": "side", "ready": true, "restartCount": 0},
                {"name": "init", "ready": false, "restartCount": 0}
            ]}
    });
    let row = row_for(&def, &pod, true, now);
    assert_eq!(row[2], "2/2", "{row:?}");
    assert_eq!(row[3], "Completed", "{row:?}");
}

#[test]
fn filter_label_and_substring() {
    let obj = json!({"metadata": {"name": "web-1", "namespace": "prod",
                                  "labels": {"app": "web"}}});
    assert!(matches_filter(&obj, "web"));
    assert!(matches_filter(&obj, "app=web"));
    assert!(matches_filter(&obj, "-l app=web"));
    assert!(!matches_filter(&obj, "app=api"));
    assert!(!matches_filter(&obj, "zzz"));
    assert!(matches_filter(&obj, "!api"));
    assert!(!matches_filter(&obj, "!web"));
    assert!(matches_filter(&obj, "re:^web-.*"));
    assert!(!matches_filter(&obj, "re:^api-"));
    assert!(matches_filter(&obj, "fz:wb1"));
    assert!(matches_filter(&obj, "name:web"));
    assert!(!matches_filter(&obj, "name:prod"));
    assert!(!matches_filter(&obj, "fz:xyz"));
}
#[test]
fn events_k8s_io_fields() {
    let e = json!({"type":"Warning","reason":"Failed","note":"boom",
        "regarding":{"kind":"Pod","name":"web-1"},
        "deprecatedCount":3,"deprecatedLastTimestamp":"2026-01-01T00:00:00Z"});
    assert_eq!(event_message(&e), Some("boom"));
    assert_eq!(event_object(&e), (Some("Pod"), Some("web-1")));
    assert_eq!(event_count(&e), Some(3));
    assert_eq!(event_last_seen(&e), Some("2026-01-01T00:00:00Z"));
    // #52: pure events.k8s.io/v1 serializes deprecated* as null;
    // that must not short-circuit series/eventTime fallbacks.
    let e = json!({"note":"Scheduled","regarding":{"kind":"Pod","name":"web-1"},
        "deprecatedCount":null,"deprecatedLastTimestamp":null,
        "series":{"count":4,"lastObservedTime":"2026-01-02T00:00:00Z"},
        "eventTime":"2026-01-01T12:00:00Z"});
    assert_eq!(event_count(&e), Some(4));
    assert_eq!(event_last_seen(&e), Some("2026-01-02T00:00:00Z"));
    // Single occurrence: no series/deprecatedCount -> count 1,
    // last_seen from eventTime.
    let e = json!({"note":"Started","deprecatedCount":null,
        "deprecatedLastTimestamp":null,"eventTime":"2026-01-03T00:00:00Z"});
    assert_eq!(event_count(&e), Some(1));
    assert_eq!(event_last_seen(&e), Some("2026-01-03T00:00:00Z"));
    assert!(validate_filter("re:[unclosed").is_err());
    assert!(validate_filter("re:^web").is_ok());
    // Custom alias to GVR keeps registry kind/title (not "podses").
    match resolve("mypods", &[("mypods".into(), "v1/pods".into())]) {
        Some(Resolved::Resource(d)) => assert_eq!(d.title(), "Pods"),
        _ => panic!("expected resource"),
    }
}

#[test]
fn issue_156_filter_regex_fuzzy_and_cells() {
    let obj = json!({"metadata": {"name": "web-1", "namespace": "default",
        "labels": {"app": "web"}}, "status": {"phase": "Running"}});
    assert!(matches_filter(&obj, "CrashLoop|web"));
    assert!(matches_filter(&obj, "-f wb1"));
    assert!(matches_filter_with_cells(
        &obj,
        "Running",
        &["web-1".into(), "Running".into()]
    ));
    assert!(matches_filter_with_cells(
        &obj,
        "CrashLoop|Error",
        &["CrashLoopBackOff".into()]
    ));
    // Invalid regex falls back to literal substring, not match-nothing.
    let obj2 = json!({"metadata": {"name": "a[b", "namespace": "default"}});
    assert!(matches_filter(&obj2, "a[b"));
}
