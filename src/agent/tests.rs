use super::*;

#[test]
fn embedded_secret_long_comma_line_no_stack_overflow() {
    // 100k flow separators in one string field used to recurse
    // per `, ` in yaml_entry_value and overflow the stack.
    let text = format!("{}kind: Secret, data: {{token: abc}}", "x, ".repeat(20_000));
    assert!(embeds_secret_manifest(&text));
    let benign = format!("data kind {}hello world", "x, ".repeat(20_000));
    assert!(!embeds_secret_manifest(&benign));
}

#[test]
fn embedded_secret_manifest_shapes() {
    for text in [
        "kind: Secret\ndata:\n  token: abc\n",
        // Lowercase kind, quoted keys/values, flow style:
        // same leak, different spelling.
        "kind: secret\ndata:\n  token: abc\n",
        "\"kind\": \"Secret\"\n\"stringData\":\n  token: abc\n",
        "'kind' : 'Secret'\ndata : {token: abc}\n",
        "{kind: Secret, data: {token: abc}}",
        "- kind: Secret\n  stringData:\n    token: abc\n",
        "{\"kind\":\"secret\",\"data\":{\"token\":\"abc\"}}",
        // Fully \u-escaped: no literal keyword survives.
        "{\"\\u006bind\":\"\\u0053ecret\",\"\\u0064ata\":{\"password\":\"hunter2\"}}",
        // #135: prefixed compact JSON (Event message shape) and
        // prefixed flow YAML; prefix must not skip the scan.
        "Failed applying {\"apiVersion\":\"v1\",\"kind\":\"Secret\",\"data\":{\"k\":\"c2VjcmV0\"}}",
        "error: {kind:Secret,data:{k:dmFs}}",
        "Failed applying [{\"kind\":\"Secret\",\"data\":{\"k\":\"c2VjcmV0\"}}] retrying",
    ] {
        assert!(embeds_secret_manifest(text), "{text:?}");
    }
    for text in [
        "kind: ConfigMap\ndata:\n  key: value\n",
        "kind: Secret\nmetadata:\n  name: x\n",
        "the secret sauce recipe",
        "kind: Deployment\nspec:\n  replicas: 1\n",
    ] {
        assert!(!embeds_secret_manifest(text), "{text:?}");
    }
    // End to end: a ConfigMap embedding a Secret manifest is
    // redacted as a whole string.
    let mut obj = json!({
        "kind": "ConfigMap",
        "data": {"manifest.yaml": "kind: secret\ndata:\n  token: abc\n"}
    });
    redact_secrets(&mut obj);
    assert_eq!(obj["data"]["manifest.yaml"], "<redacted embedded Secret>");
}

fn demo_agent() -> Agent {
    Agent {
        client: None,
        demo: true,
        write: false,
        readonly: false,
        aliases: Vec::new(),
        show_secrets: false,
        default_namespace: None,
        kubeconfig: None,
        context: None,
        cluster: None,
        user: None,
    }
}

#[tokio::test]
async fn demo_list_and_pulse() {
    let agent = demo_agent();
    let list = agent.list("po", None, None, false).await.unwrap();
    assert_eq!(list["resource"], "pods");
    assert!(list["count"].as_u64().unwrap() >= 3);
    assert!(list["items"][0]["columns"]["status"].is_string());
    let filtered = agent
        .list("pods", None, Some("name:web"), false)
        .await
        .unwrap();
    assert!(filtered["count"].as_u64().unwrap() >= 1);
    let pulse = agent.pulse(None).await.unwrap();
    assert!(pulse["pods"]["total"].as_u64().unwrap() >= 3);
}

#[test]
fn mcp_tool_annotations_explicit_for_all_tools() {
    // Every advertised tool carries all four MCP annotation
    // hints as explicit booleans (no spec-default guessing by
    // clients), matching handler behavior: `resources` is a
    // static catalog (closed world); everything else talks to
    // the cluster (open world).
    let expected: &[(&str, bool, bool, bool, bool)] = &[
        // name, readOnly, destructive, idempotent, openWorld
        ("resources", true, false, true, false),
        ("list", true, false, true, true),
        ("get", true, false, true, true),
        ("describe", true, false, true, true),
        ("logs", true, false, true, true),
        ("events", true, false, true, true),
        ("pulse", true, false, true, true),
        ("sanitize", true, false, true, true),
        ("scale", false, false, true, true),
        ("restart", false, false, false, true),
        ("delete", false, true, false, true),
        ("api_resources", true, false, true, true),
        ("top", true, false, true, true),
        ("explain", true, false, true, true),
        ("auth_can_i", true, false, true, true),
        ("auth_whoami", true, false, true, true),
        ("tree", true, false, true, true),
        ("capacity", true, false, true, true),
        ("rollout_status", true, false, true, true),
        ("rollout_history", true, false, true, true),
        ("conform", true, false, true, false),
        ("helm_list", true, false, true, true),
        ("helm_status", true, false, true, true),
        ("helm_history", true, false, true, true),
        ("helm_template", true, false, true, true),
        ("helm_lint", true, false, true, true),
        ("helm_search", true, false, true, true),
        ("krew_search", true, false, true, true),
        ("krew_info", true, false, true, true),
        ("krew_list", true, false, true, false),
        ("apply", false, false, true, true),
        ("patch", false, false, false, true),
        ("label", false, false, true, true),
        ("annotate", false, false, true, true),
        ("rollout", false, false, false, true),
        ("cordon", false, false, true, true),
        ("uncordon", false, false, true, true),
        ("drain", false, true, false, true),
        ("taint", false, false, true, true),
        ("helm_install", false, false, false, true),
        ("helm_upgrade", false, false, false, true),
        ("helm_uninstall", false, true, false, true),
        ("helm_rollback", false, false, false, true),
    ];
    let tools = mcp_tools(true);
    assert_eq!(tools.len(), expected.len());
    for (tool, &(name, read_only, destructive, idempotent, open_world)) in
        tools.iter().zip(expected)
    {
        assert_eq!(tool["name"], name);
        assert_eq!(
            tool["annotations"],
            json!({
                "readOnlyHint": read_only,
                "destructiveHint": destructive,
                "idempotentHint": idempotent,
                "openWorldHint": open_world,
            }),
            "{name} annotations"
        );
    }
    // Read-only servers advertise the same hints for the subset.
    let read_tools = mcp_tools(false);
    assert_eq!(read_tools.len(), 27);
    for tool in &read_tools {
        assert_eq!(
            tool["annotations"]["readOnlyHint"], true,
            "{}",
            tool["name"]
        );
        assert!(tool["annotations"]["openWorldHint"].is_boolean());
    }
}

#[test]
fn mcp_tool_hints_are_literal_in_source() {
    // Static MCP directory scanners (e.g. M8ven) cannot follow
    // computed annotations, so each tool definition must spell
    // out all four hints as literal booleans between its name
    // and its inputSchema. Guard against factoring them back
    // into a helper or a name-keyed match.
    let source = include_str!("mcp_tools.rs");
    for tool in mcp_tools(true) {
        let name = tool["name"].as_str().unwrap();
        let needle = format!("\"name\": \"{name}\"");
        assert_eq!(source.matches(&needle).count(), 1, "{name} defined once");
        let start = source.find(&needle).unwrap();
        let rest = &source[start..];
        let head = &rest[..rest.find("\"inputSchema\"").unwrap()];
        for hint in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            let value = tool["annotations"][hint].as_bool().unwrap();
            assert!(
                head.contains(&format!("\"{hint}\": {value}")),
                "{name} must literally declare \"{hint}\": {value} next to its name"
            );
        }
    }
}

#[tokio::test]
async fn write_gated_without_write() {
    let agent = Agent {
        client: None,
        demo: false,
        write: false,
        readonly: false,
        aliases: Vec::new(),
        show_secrets: false,
        default_namespace: None,
        kubeconfig: None,
        context: None,
        cluster: None,
        user: None,
    };
    assert!(agent.scale("deploy", "default", "web", 2).await.is_err());
    assert!(mcp_tools(false).iter().all(|t| t["name"] != "delete"));
    assert!(mcp_tools(true).iter().any(|t| t["name"] == "delete"));
}

#[tokio::test]
async fn secrets_redacted_by_default() {
    let agent = demo_agent();
    let got = agent
        .get("secrets", Some("default"), "api-token")
        .await
        .unwrap();
    let token = got["data"]["token"].as_str().unwrap();
    assert!(token.starts_with("<redacted"), "got {token}");
    let mut agent = demo_agent();
    agent.show_secrets = true;
    let got = agent
        .get("secrets", Some("default"), "api-token")
        .await
        .unwrap();
    assert_eq!(got["data"]["token"], "ZGVtby10b2tlbg==");
}

#[test]
fn last_applied_stripped_whenever_secret_redacted() {
    // #65: kind=Secret with force_secret=false must still strip
    // the annotation embedding the full manifest.
    let mut obj = json!({
        "kind": "Secret",
        "metadata": {"annotations": {
            "kubectl.kubernetes.io/last-applied-configuration": "{\"data\":{\"token\":\"c2VjcmV0\"}}"
        }},
        "data": {"token": "c2VjcmV0"}
    });
    clean_with(&mut obj, false, false);
    assert!(
        obj["metadata"]["annotations"]
            .get("kubectl.kubernetes.io/last-applied-configuration")
            .is_none()
    );
    assert!(
        obj["data"]["token"]
            .as_str()
            .unwrap()
            .starts_with("<redacted")
    );
}

#[test]
fn immutable_configmap_not_redacted() {
    // ConfigMaps carry immutable too (#95).
    for immutable in [true, false] {
        let mut obj = json!({
            "kind": "ConfigMap", "immutable": immutable,
            "metadata": {"name": "cm", "annotations": {"a": "plain"}},
            "data": {"key": "value"}, "binaryData": {"bin": "AA=="}
        });
        clean_with(&mut obj, false, false);
        assert_eq!(obj["data"]["key"], "value");
        assert_eq!(obj["binaryData"]["bin"], "AA==");
        assert_eq!(obj["metadata"]["annotations"]["a"], "plain");
    }
    // Kind-less immutable+data still hints Secret.
    let mut obj = json!({"immutable": true, "data": {"token": "c2VjcmV0"}});
    clean_with(&mut obj, false, false);
    assert!(!obj.to_string().contains("c2VjcmV0"), "{obj}");
}

#[test]
fn list_item_immutable_configmap_not_redacted() {
    // #104 exact shape: list endpoints omit kind/apiVersion on
    // items; the caller knows the kind from the request.
    let mut obj = json!({
        "immutable": true,
        "metadata": {"name": "imm-cm-ann", "annotations": {"my-note": "keep-me-visible"}},
        "data": {"key": "plain-val"}, "binaryData": {"bin": "AA=="}
    });
    clean_with_known(&mut obj, false, Some("ConfigMap"));
    assert_eq!(obj["data"]["key"], "plain-val");
    assert_eq!(obj["binaryData"]["bin"], "AA==");
    assert_eq!(obj["metadata"]["annotations"]["my-note"], "keep-me-visible");
    // The same shape known to be a Secret still redacts.
    let mut obj = json!({
        "immutable": true,
        "metadata": {"name": "s", "annotations": {"a": "hunter2"}},
        "data": {"token": "c2VjcmV0"}
    });
    clean_with_known(&mut obj, false, Some("Secret"));
    assert!(!obj.to_string().contains("c2VjcmV0"), "{obj}");
    assert!(!obj.to_string().contains("hunter2"), "{obj}");
    // TUI read-only YAML path.
    let mut obj = json!({"immutable": true, "data": {"key": "plain-val"}});
    redact_secrets_known(&mut obj, Some("ConfigMap"));
    assert_eq!(obj["data"]["key"], "plain-val");
}

#[test]
fn embedded_secret_in_array_and_large_string_redacted() {
    // #110: manifest embedded as an array element string.
    let mut obj = json!({"kind": "ConfigMap", "data": {"plain": "ok"},
        "spec": {"args": ["kind: Secret\nstringData:\n  pw: hunter2\n", "fine"]}});
    clean_with(&mut obj, false, false);
    assert!(!obj.to_string().contains("hunter2"), "{obj}");
    assert!(obj.to_string().contains("fine"), "{obj}");
    // #110: >256 KiB anchor-spelled Secret (no literal kind:
    // Secret line for the old line scan to catch).
    let pad = "#".repeat(300 * 1024);
    let manifest = format!("{pad}\nx: &k Secret\nkind: *k\ndata:\n  pw: hunter2\n");
    assert!(embeds_secret_manifest(&manifest));
    let mut obj = json!({"kind": "ConfigMap", "data": {"m": manifest}});
    clean_with(&mut obj, false, false);
    assert!(
        !obj.to_string().contains("hunter2"),
        "large embedded secret leaked"
    );
}

#[tokio::test]
async fn events_messages_redacted() {
    // #110: Agent::events must redact like describe. Demo data
    // has no secret-bearing event, so exercise the same cleaning
    // the events path applies to a crafted event object.
    let mut event = json!({
        "metadata": {"name": "e1", "namespace": "default",
            "annotations": {"kubectl.kubernetes.io/last-applied-configuration":
                "{\"kind\":\"Secret\",\"stringData\":{\"pw\":\"hunter2\"}}"}},
        "type": "Warning", "reason": "Failed",
        "message": "kind: Secret\nstringData:\n  pw: hunter2\n",
        "involvedObject": {"kind": "Pod", "name": "web"}
    });
    clean_with_known(&mut event, false, Some("Event"));
    assert!(!event.to_string().contains("hunter2"), "{event}");
    // #135 exact shape: prefixed compact JSON in Event.message.
    let mut event = json!({
        "metadata": {"name": "e2", "namespace": "df-k9s"},
        "type": "Warning", "reason": "Failed",
        "message": "Failed applying {\"apiVersion\":\"v1\",\"kind\":\"Secret\",\"data\":{\"evKey\":\"c2VjcmV0LWluLWV2ZW50\"}}",
        "involvedObject": {"kind": "Secret", "name": "real-sec"}
    });
    clean_with_known(&mut event, false, Some("Event"));
    assert_eq!(event["message"], "<redacted embedded Secret>");
    let agent = demo_agent();
    let events = agent.events(None, false).await.unwrap();
    assert!(events["count"].as_u64().unwrap() >= 1);
}

#[test]
fn nested_secrets_redacted() {
    // Secret inside a List / embedded in another object: the
    // top-level kind is not Secret, values must still redact.
    let mut obj = json!({
        "kind": "List",
        "items": [{
            "kind": "Secret",
            "metadata": {"name": "s", "annotations": {
                "kubectl.kubernetes.io/last-applied-configuration": "{\"data\":{\"token\":\"c2VjcmV0\"}}"
            }},
            "data": {"token": "c2VjcmV0"},
            "stringData": {"pw": "hunter2"}
        }],
        "spec": {"template": {"kind": "Secret", "data": {"k": "dmFsdWU="}}}
    });
    clean_with(&mut obj, false, false);
    let text = obj.to_string();
    assert!(!text.contains("c2VjcmV0"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(!text.contains("dmFsdWU="), "{text}");
    assert!(text.contains("<redacted"), "{text}");
    // Opt-in still reveals.
    let mut obj = json!({"kind": "List", "items": [
        {"kind": "Secret", "data": {"token": "c2VjcmV0"}}]});
    clean_with(&mut obj, true, false);
    assert_eq!(obj["items"][0]["data"]["token"], "c2VjcmV0");
}

#[test]
fn redaction_annotation_and_embedded_bypasses() {
    // Annotations on a Secret, last-applied on a non-Secret,
    // stringData without kind, malformed data shape, a Secret
    // manifest embedded as JSON/YAML text, and a kind-less
    // helm release secret must all redact.
    let mut obj = json!({
        "kind": "ConfigMap",
        "metadata": {"annotations": {
            "kubectl.kubernetes.io/last-applied-configuration":
                "{\"kind\":\"Secret\",\"stringData\":{\"pw\":\"hunter2\"}}",
            "example.com/manifest":
                "apiVersion: v1\nkind: Secret\nstringData:\n  pw: hunter2\n"
        }},
        "data": {
            "manifest.json": "{\"kind\":\"Secret\",\"data\":{\"token\":\"c2VjcmV0\"}}",
            "plain": "not a secret"
        },
        "spec": {
            "embedded": {"stringData": {"pw": "hunter2"}},
            "malformed": {"kind": "Secret", "data": "c2VjcmV0"},
            "helm": {"type": "helm.sh/release.v1", "data": {"release": "c2VjcmV0"}}
        }
    });
    clean_with(&mut obj, false, false);
    let text = obj.to_string();
    assert!(!text.contains("hunter2"), "{text}");
    assert!(!text.contains("c2VjcmV0"), "{text}");
    assert!(text.contains("not a secret"), "{text}");

    let mut secret = json!({
        "kind": "Secret",
        "metadata": {"annotations": {"cert-manager.io/private-key": "hunter2"}},
        "data": {"token": "c2VjcmV0"}
    });
    clean_with(&mut secret, false, false);
    assert!(!secret.to_string().contains("hunter2"), "{secret}");
    // Opt-in still reveals everything.
    let mut secret = json!({
        "kind": "Secret",
        "metadata": {"annotations": {"a": "hunter2"}},
        "data": {"token": "c2VjcmV0"}
    });
    clean_with(&mut secret, true, false);
    assert_eq!(secret["metadata"]["annotations"]["a"], "hunter2");
}

#[test]
fn embedded_secret_yaml_spellings_redacted() {
    // Anchors, tags, block scalars, \u escapes, merge keys,
    // and a second YAML document all spell the same Secret
    // manifest without a literal `kind: Secret` line.
    for manifest in [
        "x: &k Secret\nkind: *k\ndata:\n  pw: hunter2\n",
        "kind: !!str Secret\ndata: {pw: hunter2}\n",
        "kind: >\n  Secret\ndata:\n  pw: hunter2\n",
        "kind: \"Sec\\u0072et\"\ndata:\n  pw: hunter2\n",
        "\"ki\\u006ed\": Secret\ndata:\n  pw: hunter2\n",
        "base: &b {kind: Secret, data: {pw: hunter2}}\n<<: *b\n",
        "kind: ConfigMap\ndata: {a: b}\n---\nx: &k Secret\nkind: *k\ndata: {pw: hunter2}\n",
        "type: Opaque\ndata: {pw: hunter2}\n",
    ] {
        let mut obj = json!({"kind": "ConfigMap", "data": {"m": manifest}});
        clean_with(&mut obj, false, false);
        assert!(
            !obj.to_string().contains("hunter2"),
            "leaked via {manifest:?}: {obj}"
        );
    }
    // A ConfigMap manifest mentioning secrets stays visible.
    let mut obj = json!({"kind": "ConfigMap", "data": {
        "m": "kind: ConfigMap\ndata:\n  recipe: secret-sauce\n"}});
    clean_with(&mut obj, false, false);
    assert!(obj.to_string().contains("secret-sauce"), "{obj}");
}

#[tokio::test]
async fn invalid_names_and_write_targets_rejected() {
    // Empty name/namespace would build collection paths
    // (DELETE .../pods/ is delete-collection); selector
    // injection via commas must not reach the API either.
    let mut agent = demo_agent();
    agent.write = true;
    for result in [
        agent.delete("pods", Some("default"), "").await,
        agent.delete("pods", Some(""), "web").await,
        agent.delete("pods", None, "web").await,
        agent.delete("pods", Some("default"), "a,b=c").await,
        agent.scale("secrets", "default", "api-token", 2).await,
        agent.scale("deploy", "default", "web", u64::MAX).await,
        agent.restart("pods", "default", "web").await,
        agent.get("secrets", Some("default"), "").await,
        agent.logs("", "web", None, 10, false, None).await,
        agent
            .logs("default", "web", None, 100_001, false, None)
            .await,
    ] {
        let e = result.unwrap_err();
        assert!(e.downcast_ref::<InvalidParams>().is_some(), "{e:#}");
    }
    // Unknown MCP arguments are invalid params, not ignored.
    for (name, args) in [
        (
            "describe",
            json!({"resource": "secrets", "name": "x", "show_secrets": true}),
        ),
        ("list", json!({"resource": "pods", "namespce": "prod"})),
        (
            "logs",
            json!({"namespace": "default", "pod": "web", "tail": 100001}),
        ),
    ] {
        let e = agent.call_tool(name, &args).await.unwrap_err();
        assert!(e.downcast_ref::<InvalidParams>().is_some(), "{name}: {e:#}");
    }
    // Legit write targets still work in demo.
    assert!(agent.scale("deploy", "default", "web", 2).await.is_ok());
    assert!(agent.delete("pods", Some("default"), "web").await.is_ok());
    assert!(agent.delete("namespaces", None, "prod").await.is_ok());
}

#[tokio::test]
async fn readonly_demo_blocks_write_tools() {
    // #45: mcp --demo --readonly must not expose/execute writes.
    let mut agent = demo_agent();
    agent.readonly = true;
    assert!(
        agent
            .delete("pods", Some("default"), "api-1")
            .await
            .is_err()
    );
    assert!(agent.scale("deploy", "default", "web", 2).await.is_err());
    assert!(agent.restart("deploy", "default", "web").await.is_err());
    // tools/list gate mirrors require_write.
    assert!(
        mcp_tools(!agent.readonly && agent.write)
            .iter()
            .all(|t| t["name"] != "delete")
    );
}

#[tokio::test]
async fn demo_without_write_blocks_write_tools_and_sanitize_matches_tui() {
    // #124: --demo alone must not enable writes.
    let agent = demo_agent();
    assert!(!agent.write);
    assert!(agent.delete("pods", Some("default"), "web").await.is_err());
    assert!(agent.scale("deploy", "default", "web", 2).await.is_err());
    assert!(agent.restart("deploy", "default", "web").await.is_err());
    // Sanitize uses the TUI rule set: findings carry resource/level
    // and cover more than pods.
    let out = agent.sanitize(None).await.unwrap();
    assert!(out["count"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        out["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["resource"].is_string() && f["level"].is_string()),
        "{out}"
    );
    // MCP default namespace from startup config (#124).
    let mut agent = demo_agent();
    agent.default_namespace = Some("kube-system".into());
    let out = agent
        .call_tool("list", &json!({"resource": "pods"}))
        .await
        .unwrap();
    assert_eq!(out["namespace"], "kube-system");
}

#[tokio::test]
async fn invalid_params_are_marked() {
    // #52: unknown tool / missing / mistyped args -> -32602.
    let agent = demo_agent();
    for (name, args) in [
        ("nope", json!({})),
        ("list", json!({})),
        ("list", json!({"resource": 42})),
        ("list", json!({"resource": "pods", "raw": "yes"})),
        ("get", json!({"resource": "pods"})),
        (
            "scale",
            json!({"resource": "deploy", "namespace": "default", "name": "web"}),
        ),
        ("list", json!("pods")),
    ] {
        let e = agent.call_tool(name, &args).await.unwrap_err();
        assert!(
            e.downcast_ref::<InvalidParams>().is_some(),
            "{name} {args}: {e:#}"
        );
    }
}

#[tokio::test]
async fn bounded_line_reader_discards_oversized() {
    // #52: oversized line is rejected without buffering it all,
    // and the following line still parses.
    let input = format!("{}\n{{\"ok\":true}}\nlast", "x".repeat(5000));
    let mut reader = std::io::Cursor::new(input.into_bytes());
    assert_eq!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Err(LineError::TooLarge))
    );
    assert_eq!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Ok("{\"ok\":true}".to_string()))
    );
    assert_eq!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Ok("last".to_string()))
    );
    assert_eq!(read_bounded_line(&mut reader, 100).await.unwrap(), None);
    // Exactly at limit is accepted; limit+1 rejected.
    let input = format!("{}\n{}\n", "a".repeat(100), "b".repeat(101));
    let mut reader = std::io::Cursor::new(input.into_bytes());
    assert!(matches!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Ok(_))
    ));
    assert_eq!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Err(LineError::TooLarge))
    );
}

#[tokio::test]
async fn get_defaults_to_default_namespace_and_image_pinning() {
    let agent = demo_agent();
    // Omitted namespace means the default namespace, not any
    // namespace (demo pods live in default).
    let got = agent
        .get("pods", None, "web-7d9c4b6f8-abc12")
        .await
        .unwrap();
    assert_eq!(got["metadata"]["namespace"], "default");
    assert!(
        agent
            .get("pods", Some("prod"), "web-7d9c4b6f8-abc12")
            .await
            .is_err()
    );
    assert!(image_pinned("nginx:1.25"));
    assert!(image_pinned("repo/app@sha256:abc"));
    assert!(!image_pinned("localhost:5000/app"));
    assert!(image_pinned("localhost:5000/app:1.0"));
    assert!(!image_pinned("nginx:latest"));
    assert!(!image_pinned("nginx"));
    // A bad regex filter is invalid params, not a tool error.
    let err = agent
        .call_tool("list", &json!({"resource": "pods", "filter": "re:["}))
        .await
        .unwrap_err();
    assert!(err.downcast_ref::<InvalidParams>().is_some(), "{err:#}");
}

#[tokio::test]
async fn bounded_line_reader_rejects_invalid_utf8_without_dying() {
    let mut input = vec![0xff, 0xfe, b'\n'];
    input.extend_from_slice(b"{\"ok\":true}\n");
    let mut reader = std::io::Cursor::new(input);
    assert_eq!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Err(LineError::InvalidUtf8))
    );
    assert_eq!(
        read_bounded_line(&mut reader, 100).await.unwrap(),
        Some(Ok("{\"ok\":true}".to_string()))
    );
}

#[test]
fn protocol_negotiation_never_echoes_unsupported() {
    assert_eq!(negotiate_protocol(Some("2024-11-05")), "2024-11-05");
    assert_eq!(negotiate_protocol(Some("2025-06-18")), "2025-06-18");
    assert_eq!(negotiate_protocol(Some("9999-99-99")), "2025-06-18");
    assert_eq!(negotiate_protocol(Some("2025-06-18junk")), "2025-06-18");
    assert_eq!(negotiate_protocol(None), "2025-06-18");
}

// --- MCP lifecycle / JSON-RPC strictness ---

fn init_req(id: Value, version: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": {
        "protocolVersion": version,
        "capabilities": {},
        "clientInfo": {"name": "test-client", "version": "0.0.1"},
    }})
}

fn err_code(resp: &Value) -> i64 {
    resp["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("expected error response, got {resp}"))
}

async fn mcp(agent: &mut Agent, session: &mut McpSession, req: Value) -> Value {
    handle_mcp_message(agent, session, req)
        .await
        .expect("expected a response")
}

async fn mcp_ready(agent: &mut Agent, version: &str) -> McpSession {
    let mut session = McpSession::new();
    let resp = mcp(agent, &mut session, init_req(json!(1), version)).await;
    assert_eq!(resp["result"]["protocolVersion"], version, "{resp}");
    let none = handle_mcp_message(
        agent,
        &mut session,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert!(none.is_none());
    assert_eq!(session.phase, McpPhase::Ready);
    session
}

#[tokio::test]
async fn mcp_lifecycle_gates_until_initialized() {
    let mut agent = demo_agent();
    // Write tools need --write even in demo (#124); this test
    // asserts their annotations.
    agent.write = true;
    let mut session = McpSession::new();
    // Ping is allowed before initialize; nothing else is.
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
    )
    .await;
    assert_eq!(resp["result"], json!({}));
    for method in ["tools/list", "tools/call", "resources/list", "nope"] {
        let resp = mcp(
            &mut agent,
            &mut session,
            json!({"jsonrpc": "2.0", "id": 2, "method": method,
                   "params": {"name": "delete",
                              "arguments": {"resource": "pods", "namespace": "default", "name": "web"}}}),
        )
        .await;
        assert_eq!(err_code(&resp), -32002, "{method}: {resp}");
        assert_eq!(resp["id"], 2);
    }
    // notifications/initialized before initialize: no reply,
    // no state change. Same for initialize as a notification.
    for note in [
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "x", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
               "params": {"requestId": 1, "reason": "x"}}),
    ] {
        assert!(
            handle_mcp_message(&mut agent, &mut session, note)
                .await
                .is_none()
        );
    }
    assert_eq!(session.phase, McpPhase::Uninitialized);
    // Initialize succeeds, but tools stay gated until the
    // initialized notification; ping still works.
    let resp = mcp(&mut agent, &mut session, init_req(json!(3), "2025-06-18")).await;
    assert_eq!(resp["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(session.phase, McpPhase::AwaitingInitialized);
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
    )
    .await;
    assert_eq!(err_code(&resp), -32002, "{resp}");
    // Duplicate initialize (even with another version) is
    // rejected and does not renegotiate or reset state.
    let resp = mcp(&mut agent, &mut session, init_req(json!(5), "2024-11-05")).await;
    assert_eq!(err_code(&resp), -32600, "{resp}");
    assert_eq!(session.protocol, Some("2025-06-18"));
    assert_eq!(session.phase, McpPhase::AwaitingInitialized);
    // A malformed initialized notification does not advance.
    assert!(
        handle_mcp_message(
            &mut agent,
            &mut session,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized",
                   "params": []}),
        )
        .await
        .is_none()
    );
    assert_eq!(session.phase, McpPhase::AwaitingInitialized);
    // The real one does; a second one is ignored.
    for _ in 0..2 {
        assert!(
            handle_mcp_message(
                &mut agent,
                &mut session,
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            )
            .await
            .is_none()
        );
    }
    assert_eq!(session.phase, McpPhase::Ready);
}

#[tokio::test]
async fn mcp_lifecycle_ready_tools_and_unknown_methods() {
    let mut agent = demo_agent();
    agent.write = true;
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list"}),
    )
    .await;
    assert!(resp["result"]["tools"].is_array(), "{resp}");
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .all(|t| t["inputSchema"]["additionalProperties"] == false),
        "{resp}"
    );
    let delete = tools.iter().find(|t| t["name"] == "delete").unwrap();
    assert_eq!(delete["annotations"]["destructiveHint"], true);
    assert_eq!(delete["annotations"]["readOnlyHint"], false);
    let list = tools.iter().find(|t| t["name"] == "list").unwrap();
    assert_eq!(list["annotations"]["readOnlyHint"], true);
    // Duplicate initialize after ready: still -32600, and the
    // session keeps working on the original version.
    let resp = mcp(&mut agent, &mut session, init_req(json!(7), "2025-03-26")).await;
    assert_eq!(err_code(&resp), -32600, "{resp}");
    assert_eq!(session.protocol, Some("2025-06-18"));
    // Unknown methods and unadvertised capabilities: -32601.
    for method in ["resources/list", "prompts/list", "nope"] {
        let resp = mcp(
            &mut agent,
            &mut session,
            json!({"jsonrpc": "2.0", "id": 8, "method": method}),
        )
        .await;
        assert_eq!(err_code(&resp), -32601, "{method}: {resp}");
    }
    // A notification method with an id is invalid, and a
    // request method without an id is never executed/answered.
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 9, "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(err_code(&resp), -32600, "{resp}");
    assert!(
        handle_mcp_message(
            &mut agent,
            &mut session,
            json!({"jsonrpc": "2.0", "method": "tools/call", "params": {
                "name": "delete",
                "arguments": {"resource": "pods", "namespace": "default", "name": "web"}}}),
        )
        .await
        .is_none()
    );
}

#[tokio::test]
async fn mcp_initialize_params_validated_and_retryable() {
    let mut agent = demo_agent();
    let mut session = McpSession::new();
    let good = json!({"protocolVersion": "2025-06-18", "capabilities": {},
                      "clientInfo": {"name": "x", "version": "1"}});
    let mut bad_params = vec![
        json!({}),
        json!({"capabilities": {}, "clientInfo": {"name": "x", "version": "1"}}),
        json!({"protocolVersion": 20250618, "capabilities": {},
               "clientInfo": {"name": "x", "version": "1"}}),
        json!({"protocolVersion": "", "capabilities": {},
               "clientInfo": {"name": "x", "version": "1"}}),
        json!({"protocolVersion": "2025-06-18",
               "clientInfo": {"name": "x", "version": "1"}}),
        json!({"protocolVersion": "2025-06-18", "capabilities": [],
               "clientInfo": {"name": "x", "version": "1"}}),
        json!({"protocolVersion": "2025-06-18",
               "capabilities": {"roots": true},
               "clientInfo": {"name": "x", "version": "1"}}),
        json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "x"}}),
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "", "version": "1"}}),
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "x", "version": "1"}, "extra": true}),
    ];
    bad_params.push(json!("2025-06-18"));
    for params in bad_params {
        let resp = mcp(
            &mut agent,
            &mut session,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": params}),
        )
        .await;
        assert_eq!(err_code(&resp), -32602, "{params}: {resp}");
        assert_eq!(session.phase, McpPhase::Uninitialized);
        assert_eq!(session.protocol, None);
    }
    // Params absent entirely is also -32602.
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
    )
    .await;
    assert_eq!(err_code(&resp), -32602, "{resp}");
    // A correct retry then succeeds.
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": good}),
    )
    .await;
    assert_eq!(resp["result"]["protocolVersion"], "2025-06-18", "{resp}");
    // Unsupported version: answered with our latest, never
    // echoed, and structuredContent follows the negotiated
    // version.
    let mut agent = demo_agent();
    let mut session = McpSession::new();
    let resp = mcp(&mut agent, &mut session, init_req(json!(1), "9999-01-01")).await;
    assert_eq!(resp["result"]["protocolVersion"], "2025-06-18", "{resp}");
    assert!(session.structured_ok());
    // Supported older version: negotiated as-is, no
    // structuredContent on tool results.
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2024-11-05").await;
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "pulse", "arguments": {}}}),
    )
    .await;
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    assert!(resp["result"].get("structuredContent").is_none(), "{resp}");
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "pulse", "arguments": {}}}),
    )
    .await;
    assert!(resp["result"]["structuredContent"].is_object(), "{resp}");
}

#[tokio::test]
async fn mcp_envelope_id_and_parse_errors() {
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    // Parse errors and non-object scalars.
    for line in [
        "{not json",
        "{} {}",
        "{\"jsonrpc\":",
        "42",
        "\"ping\"",
        "null",
        "true",
    ] {
        let resp = handle_mcp_line(&mut agent, &mut session, line)
            .await
            .expect("response");
        let want = if line.starts_with('{') {
            -32700
        } else {
            -32600
        };
        assert_eq!(err_code(&resp), want, "{line}: {resp}");
        assert_eq!(resp["id"], Value::Null, "{line}: {resp}");
    }
    assert!(
        handle_mcp_line(&mut agent, &mut session, "   ")
            .await
            .is_none()
    );
    // Deeply nested JSON hits the parser recursion limit as
    // a parse error, not a stack overflow.
    let deep = "[".repeat(500);
    let resp = handle_mcp_line(&mut agent, &mut session, &deep)
        .await
        .expect("response");
    assert_eq!(err_code(&resp), -32700, "{resp}");
    // Duplicate keys: last wins, consistently (no second
    // parser to disagree with).
    let resp = handle_mcp_line(
        &mut agent,
        &mut session,
        r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#,
    )
    .await
    .expect("response");
    assert_eq!(resp["id"], 2, "{resp}");
    // Id types: string/number/null echoed exactly (incl.
    // negative and >i64::MAX); fractional/bool/container ids
    // are -32600 with id null.
    for id in [
        json!("abc"),
        json!(0),
        json!(-7),
        json!(u64::MAX),
        Value::Null,
    ] {
        let resp = mcp(
            &mut agent,
            &mut session,
            json!({"jsonrpc": "2.0", "id": id, "method": "ping"}),
        )
        .await;
        assert_eq!(resp["id"], id, "{resp}");
        assert_eq!(resp["result"], json!({}));
    }
    for line in [
        r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1.0,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#,
    ] {
        let resp = handle_mcp_line(&mut agent, &mut session, line)
            .await
            .expect("response");
        assert_eq!(err_code(&resp), -32600, "{line}: {resp}");
        assert_eq!(resp["id"], Value::Null, "{line}: {resp}");
    }
}

#[tokio::test]
async fn mcp_envelope_shape_and_params_errors() {
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    // Envelope shape: wrong/missing jsonrpc, missing or
    // non-string method, unknown envelope field. A valid id
    // is echoed on the error.
    for req in [
        json!({"id": 1, "method": "ping"}),
        json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 1}),
        json!({"jsonrpc": "2.0", "id": 1, "method": 42}),
        json!({"jsonrpc": "2.0", "id": 1, "method": ""}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "result": {}}),
    ] {
        let resp = mcp(&mut agent, &mut session, req.clone()).await;
        assert_eq!(err_code(&resp), -32600, "{req}: {resp}");
        assert_eq!(resp["id"], 1, "{req}: {resp}");
    }
    // Params shape: non-object params and non-object _meta
    // are -32602; unknown ping/tools-list fields too.
    for req in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": []}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": null}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping",
               "params": {"_meta": "x"}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping",
               "params": {"verbose": true}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
               "params": {"cursor": "abc"}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
               "params": {"cursor": 3}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
               "params": {"limit": 5}}),
    ] {
        let resp = mcp(&mut agent, &mut session, req.clone()).await;
        assert_eq!(err_code(&resp), -32602, "{req}: {resp}");
    }
    // _meta itself is fine.
    let resp = mcp(
        &mut agent,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping",
               "params": {"_meta": {"progressToken": "t"}}}),
    )
    .await;
    assert_eq!(resp["result"], json!({}));
}

#[tokio::test]
async fn mcp_batch_only_under_2025_03_26() {
    let batch = json!([
        {"jsonrpc": "2.0", "id": 1, "method": "ping"},
        {"jsonrpc": "2.0", "method": "notifications/cancelled",
         "params": {"requestId": 99}},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        42,
    ]);
    // Before initialize (no version negotiated) and under
    // 2024-11-05 / 2025-06-18: one -32600, nothing executes.
    let mut agent = demo_agent();
    let mut session = McpSession::new();
    let resp = mcp(&mut agent, &mut session, batch.clone()).await;
    assert_eq!(err_code(&resp), -32600, "{resp}");
    for version in ["2024-11-05", "2025-06-18"] {
        let mut agent = demo_agent();
        let mut session = mcp_ready(&mut agent, version).await;
        let resp = mcp(&mut agent, &mut session, batch.clone()).await;
        assert_eq!(err_code(&resp), -32600, "{version}: {resp}");
        assert!(resp.is_object(), "{version}: {resp}");
    }
    // Empty batch: single -32600 even where batching works.
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2025-03-26").await;
    let resp = mcp(&mut agent, &mut session, json!([])).await;
    assert_eq!(err_code(&resp), -32600, "{resp}");
    // Under 2025-03-26: responses in order, notifications
    // omitted, invalid entries answered in place.
    let resp = mcp(&mut agent, &mut session, batch).await;
    let entries = resp.as_array().expect("batch response array");
    assert_eq!(entries.len(), 3, "{resp}");
    assert_eq!(entries[0]["id"], 1);
    assert_eq!(entries[0]["result"], json!({}));
    assert_eq!(entries[1]["id"], 2);
    assert!(entries[1]["result"]["tools"].is_array());
    assert_eq!(err_code(&entries[2]), -32600);
    assert_eq!(entries[2]["id"], Value::Null);
    // All-notification batch: no response at all.
    assert!(
        handle_mcp_message(
            &mut agent,
            &mut session,
            json!([{"jsonrpc": "2.0", "method": "notifications/cancelled",
                    "params": {"requestId": 1}}]),
        )
        .await
        .is_none()
    );
    // Oversized batch: rejected whole.
    let big = Value::Array(
        (0..=MCP_MAX_BATCH)
            .map(|i| json!({"jsonrpc": "2.0", "id": i, "method": "ping"}))
            .collect(),
    );
    let resp = mcp(&mut agent, &mut session, big).await;
    assert_eq!(err_code(&resp), -32600, "{resp}");
    // Lifecycle inside a batch is sequential: initialized
    // then tools/list in one frame works under 2025-03-26.
    let mut agent = demo_agent();
    let mut session = McpSession::new();
    let resp = mcp(&mut agent, &mut session, init_req(json!(1), "2025-03-26")).await;
    assert_eq!(resp["result"]["protocolVersion"], "2025-03-26");
    let resp = mcp(
        &mut agent,
        &mut session,
        json!([
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
            {"jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "x", "version": "1"}}},
        ]),
    )
    .await;
    let entries = resp.as_array().expect("batch response array");
    assert_eq!(entries.len(), 2, "{resp}");
    assert!(entries[0]["result"]["tools"].is_array(), "{resp}");
    assert_eq!(err_code(&entries[1]), -32600, "{resp}");
    assert_eq!(session.protocol, Some("2025-03-26"));
}

#[tokio::test]
async fn mcp_tools_call_validation_and_write_gating() {
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    let call = |params: Value| json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
    for params in [
        json!({}),
        json!({"name": 42, "arguments": {}}),
        json!({"name": "list", "arguments": null}),
        json!({"name": "list", "arguments": "pods"}),
        json!({"name": "list", "arguments": []}),
        // show_secrets beside arguments, not inside them.
        json!({"name": "get", "show_secrets": true,
               "arguments": {"resource": "secrets", "name": "api-token"}}),
        json!({"name": "nope", "arguments": {}}),
        json!({"name": "list", "arguments": {}}),
        json!({"name": "list", "arguments": {"resource": 42}}),
        json!({"name": "list", "arguments": {"resource": ""}}),
        json!({"name": "list", "arguments": {"resource": "pods", "namespace": null}}),
        json!({"name": "list", "arguments": {"resource": "pods", "raw": null}}),
        json!({"name": "list", "arguments": {"resource": "nope-resource"}}),
        json!({"name": "get", "arguments": {"resource": "pods"}}),
        json!({"name": "logs", "arguments": {"namespace": "default", "pod": "web",
                                              "tail": 1.5}}),
        json!({"name": "logs", "arguments": {"namespace": "default", "pod": "web",
                                              "tail": -1}}),
        json!({"name": "scale", "arguments": {"resource": "deploy",
                                               "namespace": "default", "name": "web",
                                               "replicas": "3"}}),
        json!({"name": "describe", "arguments": {"resource": "secrets",
                                                  "name": "api-token",
                                                  "show_secrets": true}}),
    ] {
        let resp = mcp(&mut agent, &mut session, call(params.clone())).await;
        assert_eq!(err_code(&resp), -32602, "{params}: {resp}");
    }
    // Arguments may be omitted for a no-arg tool.
    let resp = mcp(&mut agent, &mut session, call(json!({"name": "resources"}))).await;
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    // Execution failure (not found) stays an isError result.
    let resp = mcp(
        &mut agent,
        &mut session,
        call(json!({"name": "get", "arguments": {"resource": "pods",
                                                 "name": "no-such-pod"}})),
    )
    .await;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    // Write tools not advertised => -32602 on direct call,
    // readonly demo and plain non-write alike.
    for mut gated in [
        {
            let mut a = demo_agent();
            a.readonly = true;
            a
        },
        Agent {
            client: None,
            demo: false,
            write: false,
            readonly: false,
            aliases: Vec::new(),
            show_secrets: false,
            default_namespace: None,
            kubeconfig: None,
            context: None,
            cluster: None,
            user: None,
        },
    ] {
        let mut session = mcp_ready(&mut gated, "2025-06-18").await;
        let resp = mcp(
            &mut gated,
            &mut session,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
        assert!(
            resp["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|t| t["name"] != "delete"),
            "{resp}"
        );
        for name in ["scale", "restart", "delete"] {
            let resp = mcp(
                &mut gated,
                &mut session,
                call(json!({"name": name, "arguments": {
                    "resource": "deployments", "namespace": "default",
                    "name": "web", "replicas": 1}})),
            )
            .await;
            assert_eq!(err_code(&resp), -32602, "{name}: {resp}");
        }
    }
}

#[tokio::test]
async fn mcp_secret_reveal_is_per_call_only() {
    // Demo secret value (base64 "demo-token").
    const TOKEN: &str = "ZGVtby10b2tlbg==";
    let get_secret = |extra: Value| {
        let mut arguments = json!({"resource": "secrets", "namespace": "default",
                                   "name": "api-token"});
        if let (Some(map), Some(extra)) = (arguments.as_object_mut(), extra.as_object()) {
            map.extend(extra.clone());
        }
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": "get", "arguments": arguments}})
    };
    // Default and show_secrets without --write: redacted.
    let mut agent = demo_agent();
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    for req in [
        get_secret(json!({})),
        get_secret(json!({"show_secrets": true})),
    ] {
        let resp = mcp(&mut agent, &mut session, req).await;
        assert!(!resp.to_string().contains(TOKEN), "{resp}");
        assert!(resp.to_string().contains("<redacted"), "{resp}");
    }
    // --write + per-call opt-in: revealed. Startup
    // --show-secrets alone (no per-call opt-in): redacted,
    // including through describe, whose schema has no
    // show_secrets argument.
    let mut agent = demo_agent();
    agent.write = true;
    agent.show_secrets = true;
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    let resp = mcp(
        &mut agent,
        &mut session,
        get_secret(json!({"show_secrets": true})),
    )
    .await;
    assert!(resp.to_string().contains(TOKEN), "{resp}");
    for req in [
        get_secret(json!({})),
        get_secret(json!({"show_secrets": false})),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "describe", "arguments": {
                   "resource": "secrets", "namespace": "default",
                   "name": "api-token"}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
               "params": {"name": "list", "arguments": {
                   "resource": "secrets", "raw": true}}}),
    ] {
        let resp = mcp(&mut agent, &mut session, req).await;
        assert!(!resp.to_string().contains(TOKEN), "{resp}");
    }
    // Readonly beats --write + opt-in.
    let mut agent = demo_agent();
    agent.write = true;
    agent.readonly = true;
    let mut session = mcp_ready(&mut agent, "2025-06-18").await;
    let resp = mcp(
        &mut agent,
        &mut session,
        get_secret(json!({"show_secrets": true})),
    )
    .await;
    assert!(!resp.to_string().contains(TOKEN), "{resp}");
}

#[test]
fn mcp_result_and_error_caps() {
    let big = json!({"blob": "x".repeat(MCP_MAX_RESULT_BYTES)});
    let result = tool_result(big, true);
    assert_eq!(result["isError"], true);
    assert!(result.get("structuredContent").is_none());
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("result too large")
    );
    let small = tool_result(json!({"ok": true}), true);
    assert_eq!(small["isError"], false);
    assert_eq!(small["structuredContent"]["ok"], true);
    // Text copy is compact JSON when structuredContent carries the value.
    assert_eq!(small["content"][0]["text"], "{\"ok\":true}");
    assert_eq!(capped_error_text("short".into()), "short");
    let capped = capped_error_text("x".repeat(100_000));
    assert!(capped.len() < 4200, "{}", capped.len());
    assert!(capped.ends_with("[truncated]"));
}

#[tokio::test]
async fn tool_dispatch() {
    let agent = demo_agent();
    let out = agent
        .call_tool("list", &json!({"resource": "deployments"}))
        .await
        .unwrap();
    assert_eq!(out["resource"], "deployments");
    assert!(agent.call_tool("nope", &json!({})).await.is_err());
    assert!(agent.call_tool("list", &json!({})).await.is_err());
}

#[tokio::test]
async fn expanded_tools_write_gating_and_validation() {
    // Read-only agent: expanded mutations are refused before
    // any subprocess runs; unknown/extra args are invalid.
    let agent = demo_agent();
    for (name, args) in [
        (
            "apply",
            json!({"manifest": "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: x}\n"}),
        ),
        (
            "helm_install",
            json!({"release": "r", "chart": "repo/chart"}),
        ),
        ("drain", json!({"node": "n1"})),
        (
            "label",
            json!({"resource": "pods", "name": "p", "labels": {"a": "b"}}),
        ),
    ] {
        let err = agent.call_tool(name, &args).await.unwrap_err();
        assert!(format!("{err}").contains("read-only"), "{name}: {err}");
    }
    // Flag injection via positional is rejected.
    let mut agent = demo_agent();
    agent.write = true;
    let err = agent
        .call_tool("cordon", &json!({"node": "--force"}))
        .await
        .unwrap_err();
    assert!(format!("{err}").contains("invalid"), "{err}");
    // Extra argument rejected by schema-driven validation.
    assert!(
        agent
            .call_tool("krew_list", &json!({"bogus": 1}))
            .await
            .is_err()
    );
    // Enum validated.
    assert!(
        agent
            .call_tool("top", &json!({"kind": "secrets"}))
            .await
            .is_err()
    );
    // Cluster tools refuse in demo even with --write.
    let err = agent.call_tool("helm_list", &json!({})).await.unwrap_err();
    assert!(format!("{err}").contains("--demo"), "{err}");
}

#[tokio::test]
async fn expanded_offline_tools_in_process() {
    // conform + apply --dry-run=client (captured-output core)
    // + krew_list + helm_search run in-process, no subprocess.
    let mut agent = demo_agent();
    agent.write = true;
    let manifest = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\ndata:\n  k: v\n";
    let out = agent
        .call_tool("conform", &json!({"manifest": manifest}))
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    assert_eq!(out["output"][0]["status"], "valid", "{out}");
    let out = agent
        .call_tool("apply", &json!({"manifest": manifest, "dry_run": "client"}))
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    assert!(out["stdout"].as_str().unwrap().contains("dry run"), "{out}");
    let out = agent.call_tool("krew_list", &json!({})).await.unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    let out = agent
        .call_tool("helm_search", &json!({"keyword": "zzz-no-such-chart"}))
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    // Cluster reads/writes refuse in demo, in-process.
    for (name, args) in [
        ("explain", json!({"resource": "pods"})),
        ("tree", json!({"resource": "deployments", "name": "web"})),
        ("capacity", json!({})),
        (
            "rollout_status",
            json!({"resource": "deployments", "name": "web"}),
        ),
        (
            "rollout_history",
            json!({"resource": "deployments", "name": "web"}),
        ),
        (
            "patch",
            json!({"resource": "pods", "name": "p", "patch": {"metadata": {"labels": {"a": "b"}}}}),
        ),
        ("apply", json!({"manifest": manifest})),
        ("drain", json!({"node": "node1"})),
        ("helm_uninstall", json!({"release": "rel"})),
    ] {
        let err = agent.call_tool(name, &args).await.unwrap_err();
        assert!(format!("{err}").contains("--demo"), "{name}: {err}");
    }
}

#[test]
fn audit_redaction_bypasses() {
    // Dynamic GVR kind is the plural resource name.
    let mut obj =
        json!({"metadata":{"name":"s"},"type":"example.com/custom","data":{"token":"c2VjcmV0"}});
    clean_with_known(&mut obj, false, Some("secrets"));
    assert!(!obj.to_string().contains("c2VjcmV0"), "{obj}");
    // >64 filler braces before the manifest, and a >256-byte
    // prefix before kind/data on one line.
    let filler = "{".repeat(80);
    assert!(embeds_secret_manifest(&format!(
        "{filler} {{\"kind\":\"Secret\",\"data\":{{\"pw\":\"hunter2\"}}}}"
    )));
    let prefix = "x".repeat(300);
    assert!(embeds_secret_manifest(&format!(
        "{prefix} kind: Secret data: pw=hunter2"
    )));
}

#[tokio::test]
async fn helm_template_and_lint_in_process() {
    let dir = crate::fsutil::private_temp_dir("kube-oxide-mcp-chart").unwrap();
    let chart = dir.path().join("demo");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: demo\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "msg: hello\n").unwrap();
    std::fs::write(
        chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\ndata:\n  msg: {{ .Values.msg }}\n---\napiVersion: v1\nkind: Secret\nmetadata:\n  name: s\nstringData:\n  pw: hunter2\n",
    )
    .unwrap();
    let agent = demo_agent();
    let out = agent
        .call_tool(
            "helm_template",
            &json!({"chart": chart.to_string_lossy(), "set": ["msg=world"]}),
        )
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    assert_eq!(out["manifests"][0]["data"]["msg"], "world", "{out}");
    assert!(!out.to_string().contains("hunter2"), "{out}");
    let out = agent
        .call_tool("helm_lint", &json!({"chart": chart.to_string_lossy()}))
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    assert_eq!(out["output"]["failed"], 0, "{out}");
    // krew reads are in-process local-index reads.
    let out = agent.call_tool("krew_list", &json!({})).await.unwrap();
    assert_eq!(out["exit_code"], 0, "{out}");
    assert!(out["output"].is_array(), "{out}");
}

#[tokio::test]
async fn expanded_names_validated_and_ignored_args_rejected() {
    let mut agent = demo_agent();
    agent.write = true;
    // Selector/path injection through name-shaped arguments
    // is invalid params, not a widened query.
    for (name, args) in [
        ("drain", json!({"node": "x,metadata.namespace=kube-system"})),
        ("cordon", json!({"node": "../secrets/x"})),
        ("helm_uninstall", json!({"release": "a/b"})),
        ("helm_rollback", json!({"release": "a=b"})),
    ] {
        let err = agent.call_tool(name, &args).await.unwrap_err();
        assert!(format!("{err}").contains("invalid"), "{name}: {err}");
    }
    // kubernetes_version was advertised but never wired;
    // it is now rejected instead of silently ignored.
    let err = agent
        .call_tool(
            "conform",
            &json!({"manifest": "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\n",
                    "kubernetes_version": "1.32.0"}),
        )
        .await
        .unwrap_err();
    assert!(format!("{err}").contains("unknown argument"), "{err}");
    // MCP error text is Secret-redacted like output.
    let text = mcp_error_text(
        "error: kind: Secret\ndata:\n  pw: hunter2\n".to_string(),
        false,
    );
    assert_eq!(text, "<redacted embedded Secret>");
    assert!(mcp_error_text("error: boom".to_string(), false).contains("boom"));
}

#[tokio::test]
async fn helm_lint_strict_promotes_directory_warning() {
    let dir = crate::fsutil::private_temp_dir("kube-oxide-mcp-lint").unwrap();
    let chart = dir.path().join("demo");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: other\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "{}\n").unwrap();
    std::fs::write(
        chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\n",
    )
    .unwrap();
    let agent = demo_agent();
    let out = agent
        .call_tool("helm_lint", &json!({"chart": chart.to_string_lossy()}))
        .await
        .unwrap();
    assert_eq!(out["output"]["failed"], 0, "{out}");
    assert_eq!(
        out["output"]["warnings"].as_array().unwrap().len(),
        1,
        "{out}"
    );
    let out = agent
        .call_tool(
            "helm_lint",
            &json!({"chart": chart.to_string_lossy(), "strict": true}),
        )
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 1, "{out}");
    assert_eq!(out["output"]["failed"], 1, "{out}");
}
