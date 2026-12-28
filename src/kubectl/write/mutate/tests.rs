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

#[test]
fn set_subject_appends_and_selector_flat_143() {
    // Existing cluster-admins survive adding bob.
    let opts = parse_args_for(
        "set",
        &[
            "subject".into(),
            "clusterrolebinding".into(),
            "cluster-admin".into(),
            "--user=bob".into(),
        ],
    )
    .unwrap();
    let super::typed::TypedCommand::Set(args) = &opts.typed else {
        panic!("typed")
    };
    let obj = json!({"subjects": [
        {"kind": "User", "name": "admin", "apiGroup": "rbac.authorization.k8s.io"},
        {"kind": "User", "name": "bob", "apiGroup": "rbac.authorization.k8s.io"}]});
    let patch = set_subject_patch(&opts, args, &None, &obj).unwrap();
    let names: Vec<&str> = patch["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert_eq!(names, vec!["admin", "bob"]);
    // Service selector is flat; non-Service errors.
    let svc = ResourceDef {
        gvr: Gvr::new("", "v1", "services"),
        kind: "Service".into(),
        namespaced: true,
        aliases: &[],
    };
    assert_eq!(
        set_selector_patch(
            &svc,
            &["app=v2".into()],
            &json!({"spec": {"selector": {"app": "v1", "tier": "fe"}}})
        )
        .unwrap(),
        json!({"spec": {"selector": {"app": "v2", "tier": null}}})
    );
    let deploy = ResourceDef {
        gvr: Gvr::new("apps", "v1", "deployments"),
        kind: "Deployment".into(),
        namespaced: true,
        aliases: &[],
    };
    assert!(set_selector_patch(&deploy, &["app=v2".into()], &json!({})).is_err());
}

#[test]
fn rollout_status_143() {
    // ProgressDeadlineExceeded is terminal.
    let obj = json!({"metadata": {"generation": 2}, "spec": {"replicas": 1},
        "status": {"observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
                   "readyReplicas": 0, "availableReplicas": 0,
                   "conditions": [{"type": "Progressing", "status": "False",
                                   "reason": "ProgressDeadlineExceeded",
                                   "message": "ReplicaSet has timed out"}]}});
    assert!(
        rollout_status_error("Deployment", &obj)
            .unwrap()
            .contains("progress deadline")
    );
    // StatefulSet revision mismatch waits; partition complete and
    // OnDelete do not hang.
    let sts = json!({"metadata": {"generation": 1}, "spec": {"replicas": 3},
        "status": {"observedGeneration": 1, "replicas": 3, "updatedReplicas": 1,
                   "readyReplicas": 3, "currentRevision": "a", "updateRevision": "b"}});
    assert!(rollout_waiting_reason("StatefulSet", &sts).is_some());
    let mut partitioned = sts.clone();
    partitioned["spec"]["updateStrategy"] =
        json!({"type": "RollingUpdate", "rollingUpdate": {"partition": 2}});
    assert_eq!(rollout_waiting_reason("StatefulSet", &partitioned), None);
    let mut on_delete = sts.clone();
    on_delete["spec"]["updateStrategy"] = json!({"type": "OnDelete"});
    assert_eq!(rollout_waiting_reason("StatefulSet", &on_delete), None);
    let ds = json!({"metadata": {"generation": 1},
        "spec": {"updateStrategy": {"type": "OnDelete"}},
        "status": {"observedGeneration": 1, "desiredNumberScheduled": 2,
                   "currentNumberScheduled": 2, "updatedNumberScheduled": 0,
                   "numberReady": 2, "numberAvailable": 2}});
    assert_eq!(rollout_waiting_reason("DaemonSet", &ds), None);
}

#[test]
fn patch_yaml_and_scale_expose_143() {
    // YAML patch converts to JSON (exact repro from #143).
    let v: Value = crate::yaml::from_str("spec:\n  replicas: 3\n").unwrap();
    assert_eq!(v, json!({"spec": {"replicas": 3}}));
    // Merge vs strategic vs json dispatch differ on null/array.
    let mut obj = json!({"spec": {"replicas": 1, "paused": true}});
    super::super::apply_merge_patch(&mut obj, &json!({"spec": {"paused": null}}));
    assert_eq!(obj, json!({"spec": {"replicas": 1}}));
    // Scale preconditions read status.replicas + resourceVersion.
    let def = ResourceDef {
        gvr: Gvr::new("apps", "v1", "deployments"),
        kind: "Deployment".into(),
        namespaced: true,
        aliases: &[],
    };
    let scale = json!({"metadata": {"name": "web", "resourceVersion": "42"},
                       "spec": {"replicas": 2}, "status": {"replicas": 2}});
    assert!(check_scale_preconditions(&scale, Some(2), Some("42"), &def, "web").is_ok());
    assert!(check_scale_preconditions(&scale, Some(3), None, &def, "web").is_err());
    assert!(check_scale_preconditions(&scale, None, Some("41"), &def, "web").is_err());
    // Expose a Service: selector from spec.selector, ports introspected.
    let svc = json!({"metadata": {"name": "backend", "labels": {"app": "wrong"}},
        "spec": {"selector": {"app": "backend"},
                 "ports": [{"port": 80, "targetPort": 8080}]}});
    let (selector, ports) = expose_selector_ports(&svc, "Service", None, None, None).unwrap();
    assert_eq!(selector, json!({"app": "backend"}));
    assert_eq!(ports[0]["port"], 80);
    assert_eq!(ports[0]["targetPort"], 8080);
    // Expose a Deployment without --port: container ports.
    let deploy = json!({"spec": {"template": {"metadata": {"labels": {"app": "web"}},
        "spec": {"containers": [{"name": "web", "ports": [{"containerPort": 8080, "name": "http"}]}]}}}});
    let (selector, ports) = expose_selector_ports(&deploy, "Deployment", None, None, None).unwrap();
    assert_eq!(selector, json!({"app": "web"}));
    assert_eq!(ports[0]["port"], 8080);
    assert!(expose_selector_ports(&json!({}), "Deployment", None, None, None).is_err());
}

#[test]
fn wait_condition_case_observed_gen_and_jsonpath_split_146() {
    let pod = json!({"metadata": {"generation": 2},
        "status": {"conditions": [{"type": "Ready", "status": "False", "observedGeneration": 2}]}});
    assert!(wait_condition_met(&pod, "Ready", "false"));
    assert!(wait_condition_met(&pod, "ready", "FALSE"));
    let stale = json!({"metadata": {"generation": 3},
        "status": {"conditions": [{"type": "Ready", "status": "True", "observedGeneration": 2}]}});
    assert!(!wait_condition_met(&stale, "Ready", "True"));
    let stale_status = json!({"metadata": {"generation": 3},
        "status": {"observedGeneration": 2,
                   "conditions": [{"type": "Ready", "status": "True"}]}});
    assert!(!wait_condition_met(&stale_status, "Ready", "True"));
    assert_eq!(
        split_jsonpath_wait(r#"{.status.conditions[?(@.type=="Ready")].status}"#),
        (r#"{.status.conditions[?(@.type=="Ready")].status}"#, None)
    );
    assert_eq!(
        split_jsonpath_wait("{.status.phase}=Running"),
        ("{.status.phase}", Some("Running"))
    );
    assert!(validate_wait_for("banana").is_err());
    assert!(validate_wait_for("condition=Ready").is_ok());
}

#[test]
fn set_cronjob_pod_spec_pointer() {
    assert_eq!(
        pod_spec_pointer("cronjobs"),
        "/spec/jobTemplate/spec/template/spec"
    );
}
