use super::*;
#[test]
fn schema_validation() {
    let schema = serde_json::json!({"type":"object","required":["name"],
        "properties":{"name":{"type":"string"}}});
    let defs = serde_json::Map::new();
    assert!(validate_schema(&serde_json::json!({"name":"x"}), &schema, &defs, "").is_empty());
    assert!(!validate_schema(&serde_json::json!({}), &schema, &defs, "").is_empty());
    assert!(!validate_schema(&serde_json::json!({"name":1}), &schema, &defs, "").is_empty());
}

#[test]
fn schema_combinators_depth_and_error_cap() {
    let defs = serde_json::Map::new();
    // anyOf/oneOf/allOf must actually validate, not pass.
    let any = serde_json::json!({"anyOf":[{"type":"string"},{"type":"integer"}]});
    assert!(validate_schema(&serde_json::json!(3), &any, &defs, "").is_empty());
    assert!(!validate_schema(&serde_json::json!(true), &any, &defs, "").is_empty());
    let one = serde_json::json!({"oneOf":[{"type":"number"},{"type":"integer"}]});
    assert!(!validate_schema(&serde_json::json!(3), &one, &defs, "").is_empty());
    let all = serde_json::json!({"allOf":[{"type":"object","required":["a"]},
        {"type":"object","required":["b"]}]});
    assert!(!validate_schema(&serde_json::json!({"a":1}), &all, &defs, "").is_empty());
    // additionalProperties as a schema validates extra fields.
    let addl = serde_json::json!({"type":"object","properties":{},
        "additionalProperties":{"type":"string"}});
    assert!(!validate_schema(&serde_json::json!({"x":1}), &addl, &defs, "").is_empty());
    assert!(validate_schema(&serde_json::json!({"x":"y"}), &addl, &defs, "").is_empty());
    // Self-branching $ref schema must terminate via budget,
    // not hang or pass.
    let mut defs2 = serde_json::Map::new();
    defs2.insert(
        "Node".into(),
        serde_json::json!({"allOf":[
        {"$ref":"#/definitions/Node"},{"$ref":"#/definitions/Node"}]}),
    );
    let errs = validate_schema(
        &serde_json::json!(1),
        &serde_json::json!({"$ref":"#/definitions/Node"}),
        &defs2,
        "",
    );
    assert!(!errs.is_empty());
    // Error list is capped on a huge invalid object.
    let big: serde_json::Map<String, Value> = (0..5000)
        .map(|i| (format!("k{i}"), serde_json::json!(1)))
        .collect();
    let errs = validate_schema(&Value::Object(big), &addl, &defs, "");
    assert!(errs.len() <= 101, "{}", errs.len());
    // Scalar constraints: pattern/length/bounds/items.
    let pat = serde_json::json!({"type":"string","pattern":"^[a-z]+$","maxLength":3});
    assert!(!validate_schema(&serde_json::json!("ABC"), &pat, &defs, "").is_empty());
    assert!(!validate_schema(&serde_json::json!("abcd"), &pat, &defs, "").is_empty());
    assert!(validate_schema(&serde_json::json!("abc"), &pat, &defs, "").is_empty());
    let num = serde_json::json!({"type":"integer","minimum":1,"maximum":5});
    assert!(!validate_schema(&serde_json::json!(9), &num, &defs, "").is_empty());
    let arr = serde_json::json!({"type":"array","minItems":1});
    assert!(!validate_schema(&serde_json::json!([]), &arr, &defs, "").is_empty());
}

#[test]
fn builtin_schema_audit_manifests() {
    // #26/#41/#51 exact audit shapes.
    let pod =
        |spec: Value| json!({"apiVersion":"v1","kind":"Pod","metadata":{"name":"p"},"spec":spec});
    let bad_image = pod(json!({"containers":[{"name":"c","image":123}]}));
    assert!(
        !validate_builtin(&bad_image, "Pod", false)
            .unwrap()
            .is_empty()
    );
    let bad_port = pod(json!({"containers":[{"name":"c","image":"nginx",
        "ports":[{"containerPort":"http"}]}]}));
    assert!(
        !validate_builtin(&bad_port, "Pod", false)
            .unwrap()
            .is_empty()
    );
    let svc = json!({"apiVersion":"v1","kind":"Service","metadata":{"name":"s"},
        "spec":{"ports":[{"port":"80"}]}});
    assert!(!validate_builtin(&svc, "Service", false).unwrap().is_empty());
    let deploy = |spec: Value| {
        json!({"apiVersion":"apps/v1","kind":"Deployment",
            "metadata":{"name":"d"},"spec":spec})
    };
    let good_spec = json!({"replicas":2,"selector":{"matchLabels":{"app":"x"}},
        "template":{"metadata":{"labels":{"app":"x"}},
            "spec":{"containers":[{"name":"c","image":"nginx",
                "ports":[{"containerPort":80}]}]}}});
    assert!(
        validate_builtin(&deploy(good_spec.clone()), "Deployment", true)
            .unwrap()
            .is_empty()
    );
    // Nested unknown: allowed default, rejected strict.
    let mut bogus = good_spec.clone();
    bogus["bogusSpecField"] = json!(1);
    assert!(
        validate_builtin(&deploy(bogus.clone()), "Deployment", false)
            .unwrap()
            .is_empty()
    );
    assert!(
        !validate_builtin(&deploy(bogus), "Deployment", true)
            .unwrap()
            .is_empty()
    );
    let bogus_container = pod(json!({"containers":[{"name":"c","image":"nginx",
        "bogusContainer":true}]}));
    assert!(
        !validate_builtin(&bogus_container, "Pod", true)
            .unwrap()
            .is_empty()
    );
    let mut bogus_meta = pod(json!({"containers":[{"name":"c","image":"nginx"}]}));
    bogus_meta["metadata"]["bogus"] = json!(1);
    assert!(
        !validate_builtin(&bogus_meta, "Pod", true)
            .unwrap()
            .is_empty()
    );
    // Type-invalid replicas, missing required template/containers.
    let mut bad_replicas = good_spec.clone();
    bad_replicas["replicas"] = json!("two");
    assert!(
        !validate_builtin(&deploy(bad_replicas), "Deployment", false)
            .unwrap()
            .is_empty()
    );
    assert!(
        !validate_builtin(&pod(json!({})), "Pod", false)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn builtin_schema_audit_valid_manifests() {
    let pod =
        |spec: Value| json!({"apiVersion":"v1","kind":"Pod","metadata":{"name":"p"},"spec":spec});
    // Valid manifests for every bundled kind pass strict.
    let valid: Vec<(Value, &str)> = vec![
        (
            pod(json!({"containers":[{"name":"c","image":"nginx"}]})),
            "Pod",
        ),
        (
            json!({"apiVersion":"v1","kind":"Service","metadata":{"name":"s"},
            "spec":{"selector":{"app":"x"},"ports":[{"port":80,"targetPort":"http"}]}}),
            "Service",
        ),
        (
            json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":"c"},
            "data":{"k":"v"}}),
            "ConfigMap",
        ),
        (
            json!({"apiVersion":"v1","kind":"Secret","metadata":{"name":"s"},
            "type":"Opaque","stringData":{"k":"v"}}),
            "Secret",
        ),
        (
            json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":"n"}}),
            "Namespace",
        ),
        (
            json!({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":"j"},
            "spec":{"template":{"spec":{"restartPolicy":"Never",
                "containers":[{"name":"c","image":"busybox"}]}}}}),
            "Job",
        ),
        (
            json!({"apiVersion":"batch/v1","kind":"CronJob","metadata":{"name":"j"},
            "spec":{"schedule":"0 * * * *","jobTemplate":{"spec":{"template":
                {"spec":{"restartPolicy":"Never",
                    "containers":[{"name":"c","image":"busybox"}]}}}}}}),
            "CronJob",
        ),
        (
            json!({"apiVersion":"v1","kind":"ServiceAccount","metadata":{"name":"sa"}}),
            "ServiceAccount",
        ),
        (
            json!({"apiVersion":"rbac.authorization.k8s.io/v1","kind":"Role",
            "metadata":{"name":"r"},"rules":[{"apiGroups":[""],"resources":["pods"],
                "verbs":["get"]}]}),
            "Role",
        ),
        (
            json!({"apiVersion":"rbac.authorization.k8s.io/v1","kind":"ClusterRoleBinding",
            "metadata":{"name":"b"},"subjects":[{"kind":"ServiceAccount","name":"sa",
                "namespace":"default"}],
            "roleRef":{"apiGroup":"rbac.authorization.k8s.io","kind":"ClusterRole",
                "name":"view"}}),
            "ClusterRoleBinding",
        ),
        (
            json!({"apiVersion":"v1","kind":"PersistentVolumeClaim","metadata":{"name":"p"},
            "spec":{"accessModes":["ReadWriteOnce"],
                "resources":{"requests":{"storage":"1Gi"}}}}),
            "PersistentVolumeClaim",
        ),
        (
            json!({"apiVersion":"storage.k8s.io/v1","kind":"StorageClass",
            "metadata":{"name":"sc"},"provisioner":"example.com/driver"}),
            "StorageClass",
        ),
        (
            json!({"apiVersion":"autoscaling/v2","kind":"HorizontalPodAutoscaler",
            "metadata":{"name":"h"},"spec":{"scaleTargetRef":{"apiVersion":"apps/v1",
                "kind":"Deployment","name":"d"},"minReplicas":1,"maxReplicas":5}}),
            "HorizontalPodAutoscaler",
        ),
        (
            json!({"apiVersion":"networking.k8s.io/v1","kind":"NetworkPolicy",
            "metadata":{"name":"np"},"spec":{"podSelector":{}}}),
            "NetworkPolicy",
        ),
        (
            json!({"apiVersion":"policy/v1","kind":"PodDisruptionBudget",
            "metadata":{"name":"pdb"},"spec":{"minAvailable":1,
                "selector":{"matchLabels":{"app":"x"}}}}),
            "PodDisruptionBudget",
        ),
        (
            json!({"apiVersion":"networking.k8s.io/v1","kind":"Ingress",
            "metadata":{"name":"i"},"spec":{"rules":[{"host":"example.com",
                "http":{"paths":[{"path":"/","pathType":"Prefix","backend":
                    {"service":{"name":"s","port":{"number":80}}}}]}}]}}),
            "Ingress",
        ),
    ];
    for (manifest, kind) in valid {
        let errors = validate_builtin(&manifest, kind, true).unwrap();
        assert!(errors.is_empty(), "{kind}: {errors:?}");
    }
    assert!(validate_builtin(&json!({}), "Widget", true).is_none());
}

#[test]
fn kubecm_input_is_capped() {
    let dir = crate::fsutil::private_temp_dir("kube-oxide-kubecm-test").unwrap();
    let path = dir.path().join("big.yaml");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(17 * 1024 * 1024).unwrap();
    drop(file);
    assert!(read_kubecm_input(path.to_str().unwrap()).is_err());
    std::fs::write(&path, "apiVersion: v1\n").unwrap();
    assert!(read_kubecm_input(path.to_str().unwrap()).is_ok());
    assert!(read_kubecm_input("/nonexistent/kubeconfig").is_err());
}

#[test]
fn schema_defs_ref_null_and_keywords_150() {
    // #150 exact repro: $defs + $ref must actually validate.
    let schema = serde_json::json!({
        "$defs": {"port": {"type": "integer"}},
        "type": "object",
        "properties": {"p": {"$ref": "#/$defs/port"}}
    });
    assert!(
        !validate_schema_root(&serde_json::json!({"p": "notanint"}), &schema, "values").is_empty()
    );
    assert!(validate_schema_root(&serde_json::json!({"p": 80}), &schema, "values").is_empty());
    // null against a non-nullable type fails, incl. array items.
    let items = serde_json::json!({"type": "array", "items": {"type": "string"}});
    assert!(!validate_schema_root(&serde_json::json!([null]), &items, "values").is_empty());
    let nullable = serde_json::json!({"type": ["string", "null"]});
    assert!(validate_schema_root(&Value::Null, &nullable, "values").is_empty());
    // Keywords listed in #150.
    let cases: Vec<(Value, Value)> = vec![
        (
            serde_json::json!({"not": {"type": "string"}}),
            serde_json::json!("x"),
        ),
        (
            serde_json::json!({"if": {"properties": {"a": {"const": 1}}, "required": ["a"]},
                            "then": {"required": ["b"]}}),
            serde_json::json!({"a": 1}),
        ),
        (
            serde_json::json!({"const": "fixed"}),
            serde_json::json!("other"),
        ),
        (
            serde_json::json!({"type": "number", "exclusiveMinimum": 5}),
            serde_json::json!(5),
        ),
        (
            serde_json::json!({"type": "number", "exclusiveMaximum": 5}),
            serde_json::json!(5),
        ),
        (
            serde_json::json!({"type": "number", "multipleOf": 3}),
            serde_json::json!(7),
        ),
        (
            serde_json::json!({"type": "object", "patternProperties": {"^x-": {"type": "integer"}},
                            "additionalProperties": false}),
            serde_json::json!({"x-a": "s"}),
        ),
        (
            serde_json::json!({"type": "object", "dependentRequired": {"a": ["b"]}}),
            serde_json::json!({"a": 1}),
        ),
        (
            serde_json::json!({"type": "array", "uniqueItems": true}),
            serde_json::json!([1, 1]),
        ),
        (
            serde_json::json!({"type": "object", "minProperties": 2}),
            serde_json::json!({"a": 1}),
        ),
        (
            serde_json::json!({"type": "object", "maxProperties": 1}),
            serde_json::json!({"a": 1, "b": 2}),
        ),
    ];
    for (schema, value) in &cases {
        assert!(
            !validate_schema_root(value, schema, "values").is_empty(),
            "{schema} should reject {value}"
        );
    }
    // patternProperties match is not an additional property.
    let pat = serde_json::json!({"type": "object",
        "patternProperties": {"^x-": {"type": "integer"}}, "additionalProperties": false});
    assert!(validate_schema_root(&serde_json::json!({"x-a": 1}), &pat, "values").is_empty());
}
