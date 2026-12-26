use super::*;

#[test]
fn timeout_flag_defaults() {
    let opts = GlobalOpts::default();
    assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
    assert_eq!(
        parse_timeout_flag(&opts, Some(5.0)).unwrap(),
        Some(std::time::Duration::from_secs(5))
    );
    // Non-positive default means "no timeout", not an error.
    assert_eq!(parse_timeout_flag(&opts, Some(0.0)).unwrap(), None);
}

#[test]
fn set_image_missing_container_errors_137() {
    let mut obj = json!({"spec": {"template": {"spec": {
        "containers": [{"name": "web", "image": "busybox:1"}],
        "initContainers": [{"name": "init", "image": "busybox:1"}]
    }}}});
    // Missing container: error, not silent rc=0 (#137).
    let err = set_image(
        &mut obj,
        "/spec/template/spec",
        &["nosuchcontainer=busybox:1.36".into()],
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("unable to find container named \"nosuchcontainer\""),
        "{err}"
    );
    // initContainers count as a match; `*` updates both lists.
    set_image(&mut obj, "/spec/template/spec", &["init=busybox:2".into()]).unwrap();
    assert_eq!(
        obj.pointer("/spec/template/spec/initContainers/0/image")
            .unwrap(),
        "busybox:2"
    );
    set_image(&mut obj, "/spec/template/spec", &["*=busybox:3".into()]).unwrap();
    assert_eq!(
        obj.pointer("/spec/template/spec/containers/0/image")
            .unwrap(),
        "busybox:3"
    );
    assert_eq!(
        obj.pointer("/spec/template/spec/initContainers/0/image")
            .unwrap(),
        "busybox:3"
    );
}

#[test]
fn unified_diff_duplicate_lines_and_hunks_142() {
    // Exact #142 repro: removing one of two identical
    // `protocol: TCP` lines must show, with hunk headers.
    let live = "ports:\n- port: 80\n  protocol: TCP\n- port: 443\n  protocol: TCP\n";
    let merged = "ports:\n- port: 80\n- port: 443\n  protocol: TCP\n";
    let diff = unified_diff(live, merged);
    assert!(diff.starts_with("@@ -1,5 +1,4 @@\n"), "{diff}");
    assert!(diff.contains("-  protocol: TCP\n"), "{diff}");
    assert_eq!(diff.matches("protocol: TCP").count(), 2, "{diff}");
    // Identical inputs diff empty; a change far from another
    // splits into two hunks with context.
    assert_eq!(unified_diff(live, live), "");
    let live: String = (0..30).map(|i| format!("line{i}\n")).collect();
    let merged = live
        .replace("line2\n", "changed2\n")
        .replace("line27\n", "changed27\n");
    let diff = unified_diff(&live, &merged);
    assert_eq!(diff.matches("@@").count(), 4, "{diff}");
    assert!(diff.contains("-line2\n+changed2\n"), "{diff}");
    assert!(diff.contains(" line25\n"), "{diff}");
}

#[test]
fn normalize_diff_obj_strips_managed_fields_142() {
    let obj = json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"name": "web", "uid": "u1", "resourceVersion": "9",
                     "managedFields": [{"manager": "kubectl"}],
                     "annotations": {
                         "kubectl.kubernetes.io/last-applied-configuration": "{}"}},
        "spec": {"replicas": 1},
        "status": {"readyReplicas": 1}
    });
    let clean = normalize_diff_obj(&obj);
    assert!(clean.pointer("/metadata/managedFields").is_none());
    assert!(clean.pointer("/metadata/annotations").is_none());
    assert!(clean.get("status").is_none());
    assert_eq!(clean["spec"]["replicas"], 1);
}
