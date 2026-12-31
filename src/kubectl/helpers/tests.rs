use super::*;
#[test]
fn color_always_yaml_json_describe() {
    let strip = |s: &str| {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for c2 in chars.by_ref() {
                    if c2 == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    let yaml = "apiVersion: v1\nkind: Pod\nmetadata:\n  name: web\n  labels:\n    app: web\n---\nkind: Service\n";
    let colored = colorize_yaml(yaml, true);
    assert!(colored.contains("\x1b["), "{colored:?}");
    assert_eq!(strip(&colored), yaml);
    assert_eq!(colorize_yaml(yaml, false), yaml);
    let json = "{\n  \"kind\": \"Pod\",\n  \"replicas\": 3,\n  \"ready\": true,\n  \"note\": \"a: b \\\"q\\\"\"\n}";
    let colored = colorize_json(json, true);
    assert!(colored.contains("\x1b["), "{colored:?}");
    assert_eq!(strip(&colored), json);
    assert_eq!(colorize_json(json, false), json);
    let line = "Name:         web-abc";
    let colored = colorize_describe_line(line, true);
    assert!(colored.contains("\x1b["), "{colored:?}");
    assert_eq!(strip(&colored), line);
    assert_eq!(colorize_describe_line(line, false), line);
    assert!(colorize_describe_line("Events:", true).contains("\x1b["));
}

#[test]
fn kubectl_crd_columns_name_created_at() {
    let def = ResourceDef {
        gvr: Gvr::new("apiextensions.k8s.io", "v1", "customresourcedefinitions"),
        kind: "CustomResourceDefinition".into(),
        namespaced: false,
        aliases: &[],
    };
    assert_eq!(kubectl_table_columns(&def, false), ["NAME", "CREATED AT"]);
    // Shared k9s columns unchanged.
    assert!(columns_for(&def, false).contains(&"GROUP"));
}

#[test]
fn adversarial_jsonpath_selector_sort() {
    let obj = json!({"items": [
        {"metadata": {"name": "a", "labels": {"app": "web"}}, "spec": {"replicas": 2}},
        {"metadata": {"name": "b"}, "spec": {"replicas": 10}},
        {"metadata": {"name": "c"}, "spec": {"replicas": 1}}
    ], "metadata": {"annotations": {"a]b": "hit"}}});
    assert_eq!(jsonpath("{.items[0:2].metadata.name}", &obj), ["a", "b"]);
    assert_eq!(jsonpath("{.items[-1].metadata.name}", &obj), ["c"]);
    assert_eq!(jsonpath("{.items[0,2].metadata.name}", &obj), ["a", "c"]);
    assert_eq!(
        jsonpath("{.items[?(@.spec.replicas>1)].metadata.name}", &obj),
        ["a", "b"]
    );
    assert_eq!(
        jsonpath("{.items[?(@.spec.replicas<=2)].metadata.name}", &obj),
        ["a", "c"]
    );
    assert_eq!(
        jsonpath(
            r#"{.items[?(@.metadata.name=~"^[ab]$")].metadata.name}"#,
            &obj
        ),
        ["a", "b"]
    );
    assert_eq!(jsonpath("{..name}", &obj), ["a", "b", "c"]);
    assert_eq!(jsonpath("{.metadata.annotations['a]b']}", &obj), ["hit"]);
    // Field selector == and wider allowlist.
    let pod = json!({"metadata": {"name": "web", "namespace": "prod"},
        "status": {"phase": "Running"}, "spec": {"nodeName": "n1"}});
    assert!(field_matches("metadata.name==web", &pod));
    assert!(field_matches("status.phase!=Pending", &pod));
    assert!(!field_matches("metadata.name!=web", &pod));
    // Numeric sort-by.
    let mut objs = obj["items"].as_array().unwrap().clone();
    let opts = GlobalOpts {
        sort_by: Some(".spec.replicas".into()),
        ..Default::default()
    };
    sort_objects(&opts, &mut objs);
    let names: Vec<&str> = objs.iter().map(obj_name).collect();
    assert_eq!(names, ["c", "a", "b"]);
    // Label prefix must be lowercase DNS.
    let labels = json!({"Example.com/app": "web", "example.com/app": "web"});
    assert!(!selector_matches("Example.com/app=web", &labels));
    assert!(selector_matches("example.com/app=web", &labels));
}

#[test]
fn selectors() {
    let labels = serde_json::json!({"app":"web","tier":"fe"});
    assert!(selector_matches("app=web", &labels));
    assert!(selector_matches("app!=db,tier", &labels));
    assert!(!selector_matches("app=db", &labels));
    let obj = serde_json::json!({"metadata":{"name":"x"}});
    assert!(field_matches("metadata.name=x", &obj));
    assert!(!field_matches("metadata.name=y", &obj));
    // Malformed selectors match nothing (delete/prune safety).
    for bad in [
        "app in (web",
        "app in web)",
        "app in ()",
        "app in (web,,api)",
        "app=web,",
        "app=web=extra",
        "a/b/c=web",
        "app-=web",
        "app in (web))",
    ] {
        assert!(!selector_matches(bad, &labels), "{bad}");
    }
    assert!(selector_matches("app in (web,api)", &labels));
    assert!(selector_matches("app in(web,api)", &labels));
    assert!(selector_matches("app notin (api)", &labels));
    assert!(!selector_matches("app notin (web)", &labels));
    assert!(selector_matches(
        "example.com/app=web",
        &serde_json::json!({"example.com/app":"web"})
    ));
    assert!(field_matches("metadata.name!=", &obj));
    // Missing field: !=value matches, != (non-empty) does not.
    assert!(field_matches("spec.nodeName!=node-1", &obj));
    assert!(!field_matches("spec.nodeName!=", &obj));
    assert!(field_matches("spec.nodeName=", &obj));
    assert!(!field_matches("metadata.name=x=y", &obj));
}

#[test]
fn jsonpath_filter_not_equal_and_discovered_scope() {
    let doc = serde_json::json!({"items":[
        {"name":"a","port":80},
        {"name":"b","port":443},
        {"name":"c"}
    ]});
    assert_eq!(
        jsonpath("{.items[?(@.port!=80)].name}", &doc),
        ["b".to_string()]
    );
    assert_eq!(
        jsonpath("{.items[?(@.port==80)].name}", &doc),
        ["a".to_string()]
    );
    // Qualified plural.group resolves to the served version and
    // cluster scope, not the assumed v1/namespaced.
    let discovered = vec![(
        Gvr::new("example.com", "v2", "widgets"),
        false,
        "Widget".to_string(),
    )];
    let def = pick_discovered(
        "widgets.example.com",
        &Gvr::new("example.com", "v1", "widgets"),
        &discovered,
    )
    .unwrap();
    assert_eq!(def.gvr.version, "v2");
    assert!(!def.namespaced);
    assert_eq!(def.kind, "Widget");
    // Explicit GVR must match exactly.
    assert!(
        pick_discovered(
            "example.com/v1/widgets",
            &Gvr::new("example.com", "v1", "widgets"),
            &discovered
        )
        .is_none()
    );
}

#[tokio::test]
async fn scope_ns_uses_context_namespace() {
    // Context namespace=prod (client default), no -n: scope is
    // prod, not hardcoded "default". Explicit -n and -A win.
    let client = KubeClient::from_url("http://127.0.0.1:9", "prod").unwrap();
    let def = ResourceDef {
        gvr: Gvr::new("", "v1", "pods"),
        kind: "Pod".into(),
        namespaced: true,
        aliases: &[],
    };
    let opts = GlobalOpts::default();
    assert_eq!(scope_ns(&opts, &client, &def), Some("prod"));
    let opts = GlobalOpts {
        namespace: Some("staging".into()),
        ..Default::default()
    };
    assert_eq!(scope_ns(&opts, &client, &def), Some("staging"));
    let opts = GlobalOpts {
        all_namespaces: true,
        ..Default::default()
    };
    assert_eq!(scope_ns(&opts, &client, &def), None);
}

#[test]
fn mixed_objects_name_and_document() {
    let pod = ResourceDef {
        gvr: Gvr::new("", "v1", "pods"),
        kind: "Pod".into(),
        namespaced: true,
        aliases: &[],
    };
    let svc = ResourceDef {
        gvr: Gvr::new("", "v1", "services"),
        kind: "Service".into(),
        namespaced: true,
        aliases: &[],
    };
    let items = vec![
        (
            pod,
            json!({"kind": "Pod", "metadata": {"name": "web", "managedFields": [{}]}}),
        ),
        (svc, json!({"kind": "Service", "metadata": {"name": "web"}})),
    ];
    assert_eq!(mixed_name_lines(&items), ["pod/web", "service/web"]);
    // Borrowing json document (#137): List shape, managedFields
    // stripped by default, kept on request.
    let filled: Vec<FilledItem> = items
        .iter()
        .map(|(def, obj)| FilledItem::new(def, obj, true))
        .collect();
    let doc: Value = serde_json::from_str(&json_items_string(&filled, false).unwrap()).unwrap();
    assert_eq!(doc["kind"], "List");
    assert_eq!(doc["items"].as_array().unwrap().len(), 2);
    assert!(doc["items"][0]["metadata"].get("managedFields").is_none());
    let filled: Vec<FilledItem> = items[..1]
        .iter()
        .map(|(def, obj)| FilledItem::new(def, obj, false))
        .collect();
    let doc: Value = serde_json::from_str(&json_items_string(&filled, true).unwrap()).unwrap();
    assert_eq!(doc["kind"], "Pod");
    assert!(doc["metadata"].get("managedFields").is_some());
}

#[test]
fn qualified_name_and_jsonpath_as_json_values() {
    let def = ResourceDef {
        gvr: Gvr::new("apps", "v1", "deployments"),
        kind: "Deployment".into(),
        namespaced: true,
        aliases: &[],
    };
    assert_eq!(qualified_kind(&def), "deployment.apps");
    let core = ResourceDef {
        gvr: Gvr::new("", "v1", "pods"),
        kind: "Pod".into(),
        namespaced: true,
        aliases: &[],
    };
    assert_eq!(qualified_kind(&core), "pod");
    // Single object: {.data} is the data object, not [].
    let cm = json!({"kind": "ConfigMap", "data": {"k": "v"}});
    assert_eq!(jsonpath_values("{.data}", &cm), vec![json!({"k": "v"})]);
    // List: strings stay strings (no double encoding).
    let list = json!({"items": [{"metadata": {"name": "a"}}, {"metadata": {"name": "b"}}]});
    assert_eq!(
        jsonpath_values("{.items[*].metadata.name}", &list),
        vec![json!("a"), json!("b")]
    );
    // Range body separators are carried per item; print joins
    // range parts with "" so {" "} is not doubled.
    let pod = json!({"spec": {"containers": [{"name": "main"}, {"name": "sidecar"}]}});
    assert_eq!(
        jsonpath("{range .spec.containers[*]}{.name}{\" \"}{end}", &pod).join(""),
        "main sidecar "
    );
}

#[test]
fn find_discovered_shortname_and_singular() {
    // #17: `get wdg` must resolve from discovery shortNames
    // even when CRD objects cannot be listed.
    let discovered = vec![crate::client::DiscoveredResource {
        gvr: Gvr::new("example.com", "v1", "widgets"),
        namespaced: true,
        kind: "Widget".into(),
        shortnames: vec!["wdg".into()],
        verbs: vec!["get".into(), "list".into()],
        categories: vec![],
        singular_name: "widget".into(),
    }];
    for name in ["wdg", "widget", "widgets", "widgets.example.com", "Widget"] {
        let def = find_discovered(name, &discovered).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(def.gvr.resource, "widgets");
        assert_eq!(def.kind, "Widget");
    }
    assert!(find_discovered("nope", &discovered).is_none());
}

#[test]
fn json_items_borrowing_matches_list_value_137() {
    // #137: streamed borrowing output is byte-identical to the
    // old deep-clone list_value path, including kind/apiVersion
    // fill and managedFields stripping.
    let def = ResourceDef {
        gvr: Gvr::new("apps", "v1", "deployments"),
        kind: "Deployment".into(),
        namespaced: true,
        aliases: &[],
    };
    let objects = [
        json!({"metadata": {"name": "web", "managedFields": [{"manager": "x"}]},
               "spec": {"replicas": 2}}),
        json!({"apiVersion": "apps/v1", "kind": "Deployment",
               "metadata": {"name": "api"}, "spec": {"replicas": 1}}),
    ];
    let filled: Vec<FilledItem> = objects
        .iter()
        .map(|obj| FilledItem::new(&def, obj, true))
        .collect();
    let mut buf: Vec<u8> = Vec::new();
    write_json_items(&mut buf, &filled, false).unwrap();
    let expected_objects = [
        json!({"apiVersion": "apps/v1", "kind": "Deployment",
               "metadata": {"name": "web"}, "spec": {"replicas": 2}}),
        objects[1].clone(),
    ];
    let expected = format!(
        "{}\n",
        serde_json::to_string_pretty(&list_value(&expected_objects)).unwrap()
    );
    assert_eq!(String::from_utf8(buf).unwrap(), expected);
    // Single object and YAML borrow too.
    assert_eq!(
        json_items_string(&filled[..1], true).unwrap(),
        serde_json::to_string_pretty(&expected_objects[0]).unwrap()
    );
    let yaml = yaml_items_string(&filled, false).unwrap();
    assert!(yaml.contains("kind: List"), "{yaml}");
    assert!(!yaml.contains("managedFields"), "{yaml}");
    // Empty list still prints an empty List.
    let mut buf: Vec<u8> = Vec::new();
    write_json_items(&mut buf, &[], false).unwrap();
    assert!(String::from_utf8(buf).unwrap().contains("\"items\": []"));
}

#[test]
fn field_selector_generic_and_sort_by_braces_146() {
    let secret = json!({"metadata": {"name": "s"}, "type": "kubernetes.io/tls"});
    assert!(field_matches("type=kubernetes.io/tls", &secret));
    let event = json!({"type": "Warning"});
    assert!(field_matches("type=Warning", &event));
    let node = json!({"spec": {"unschedulable": true}});
    assert!(field_matches("spec.unschedulable=true", &node));
    let unscheduled = json!({"spec": {}});
    assert!(field_matches("spec.nodeName=", &unscheduled));
    let mut objs = vec![
        json!({"metadata": {"name": "b", "creationTimestamp": "2026-01-02T00:00:00Z"},
               "status": {"containerStatuses": [{"restartCount": 5}]}}),
        json!({"metadata": {"name": "a", "creationTimestamp": "2026-01-01T00:00:00Z"},
               "status": {"containerStatuses": [{"restartCount": 1}]}}),
    ];
    let opts = GlobalOpts {
        sort_by: Some("{.metadata.creationTimestamp}".into()),
        ..Default::default()
    };
    sort_objects(&opts, &mut objs);
    assert_eq!(obj_name(&objs[0]), "a");
    let opts = GlobalOpts {
        sort_by: Some(".status.containerStatuses[0].restartCount".into()),
        ..Default::default()
    };
    sort_objects(&opts, &mut objs);
    assert_eq!(obj_name(&objs[0]), "a");
}

#[test]
fn upstream_jsonpath_float_and_sort_non_scalar() {
    let obj = json!({"spec": {"replicas": 1000000.0}});
    assert_eq!(jsonpath("{.spec.replicas}", &obj), ["1000000"]);
    let mut objs = vec![
        json!({"metadata": {"name": "b"}, "spec": {"template": {"x": 2}}}),
        json!({"metadata": {"name": "a"}, "spec": {"template": {"x": 1}}}),
        json!({"metadata": {"name": "c"}, "spec": {"template": [1, 2]}}),
    ];
    let opts = GlobalOpts {
        sort_by: Some(".spec.template".into()),
        ..Default::default()
    };
    sort_objects(&opts, &mut objs); // must not panic
    assert_eq!(objs.len(), 3);
}
