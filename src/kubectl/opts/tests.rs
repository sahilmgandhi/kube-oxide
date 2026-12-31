use super::*;
#[test]
fn bool_and_parse() {
    assert!(parse_bool("--x", None).unwrap());
    assert!(!parse_bool("--x", Some("false")).unwrap());
    assert!(parse_bool("--x", Some("banana")).is_err());
    let o = parse_args_for("", &["-n".into(), "prod".into(), "pods".into()]).unwrap();
    assert_eq!(o.namespace.as_deref(), Some("prod"));
}

#[test]
fn attached_short_values_keep_equals_and_bool_forms() {
    let o = parse_args_for("get", &["pods".into(), "-lapp=web".into()]).unwrap();
    assert_eq!(o.selector.as_deref(), Some("app=web"));
    let o = parse_args_for("get", &["pods".into(), "-l=app=web".into()]).unwrap();
    assert_eq!(o.selector.as_deref(), Some("app=web"));
    let o = parse_args_for("get", &["pods".into(), "--watch=t".into()]).unwrap();
    assert!(o.watch);
    let o = parse_args_for("get", &["pods".into(), "--watch=False".into()]).unwrap();
    assert!(!o.watch);
    // helm global flags before the subcommand: -s is still
    // --show-only, not --server.
    let o = parse_args_for(
        "helm",
        &[
            "-n".into(),
            "ns".into(),
            "template".into(),
            "rel".into(),
            "chart".into(),
            "-s".into(),
            "templates/cm.yaml".into(),
        ],
    )
    .unwrap();
    assert!(o.server.is_none());
    assert!(
        o.rest.iter().any(|a| a.starts_with("--show-only=")),
        "{:?}",
        o.rest
    );
}

#[test]
fn port_forward_zero_and_attached_p_and_helm_s() {
    let parse = |cmd: &str, args: &[&str]| {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    assert!(parse("port-forward", &["pod/worker", "0:8080"]).is_ok());
    assert!(parse("port-forward", &["pod/worker", "8080:0"]).is_err());
    assert!(parse("port-forward", &["pod/worker", ":8080"]).is_ok());
    // Attached -p value is not a global -A/-w/-i/-p/-t cluster.
    let o = parse(
        "helm",
        &["registry", "login", "myreg.example", "-u", "alice", "-pwit"],
    )
    .unwrap();
    assert!(
        o.rest.contains(&"--password=wit".to_string()),
        "{:?}",
        o.rest
    );
    assert!(!o.watch);
    // helm -s before template is --show-only.
    let o = parse(
        "helm",
        &["-s", "templates/a.yaml", "template", "rel", "./chart"],
    )
    .unwrap();
    assert!(o.server.is_none());
    assert!(
        o.rest.iter().any(|a| a.starts_with("--show-only=")),
        "{:?}",
        o.rest
    );
    let o = parse(
        "helm",
        &["-stemplates/a.yaml", "template", "rel", "./chart"],
    )
    .unwrap();
    assert!(o.server.is_none());
    assert!(
        o.rest.iter().any(|a| a.starts_with("--show-only=")),
        "{:?}",
        o.rest
    );
    // helm test flags parse.
    assert!(parse("helm", &["test", "rel", "--timeout", "60s", "--logs"]).is_ok());
}

#[test]
fn empty_identity_values_and_server_combo_rejected() {
    for args in [
        vec!["pods", "--context", ""],
        vec!["pods", "-n", ""],
        vec!["pods", "--token", ""],
        vec!["pods", "--kubeconfig", ""],
        vec!["pods", "--as", ""],
        vec!["pods", "--server", ""],
    ] {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        assert!(parse_args_for("get", &args).is_err(), "{args:?}");
    }
    // --server + --token is kubeconfig-less auth (#121): allowed
    // and honored, not rejected.
    let o = parse_args_for(
        "get",
        &[
            "pods".into(),
            "--server".into(),
            "https://example.com:6443".into(),
            "--token".into(),
            "secret".into(),
        ],
    )
    .unwrap();
    assert!(o.server.is_some());
    let o = parse_args_for(
        "get",
        &[
            "pods".into(),
            "--server".into(),
            "https://example.com:6443".into(),
            "--insecure-skip-tls-verify".into(),
            "-n".into(),
            "prod".into(),
        ],
    )
    .unwrap();
    assert!(o.server.is_some());
    // Helm rollback/test ignore --dry-run in their
    // implementations; reject rather than mutate.
    for sub in ["rollback", "test"] {
        assert!(
            parse_args_for("helm", &[sub.into(), "rel".into(), "--dry-run".into()]).is_err(),
            "{sub}"
        );
    }
    assert!(
        parse_args_for(
            "helm",
            &["uninstall".into(), "rel".into(), "--dry-run".into()]
        )
        .is_ok()
    );
}

#[test]
fn extra_positionals_and_invalid_values_rejected_before_connect() {
    let parse = |cmd: &str, args: &[&str]| {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    // Extra positionals are usage errors, never ignored.
    for (cmd, args) in [
        ("version", &["--client", "extra"][..]),
        ("api-versions", &["extra"][..]),
        ("cluster-info", &["extra"][..]),
        ("events", &["extra"][..]),
        ("completion", &["bash", "extra"][..]),
        ("explain", &["pod", "extra"][..]),
        ("attach", &["pod", "extra"][..]),
        ("cp", &["a", "b", "c"][..]),
        ("logs", &["pod", "extra"][..]),
        ("edit", &["pod/a", "b"][..]),
        ("apply", &["extra", "-f", "/tmp/cm.yaml"][..]),
        ("create", &["configmap", "cm", "extra"][..]),
        ("create", &["namespace", "ns1", "extra"][..]),
        ("config", &["view", "extra"][..]),
        ("config", &["use-context", "a", "b"][..]),
        ("auth", &["whoami", "extra"][..]),
        ("auth", &["can-i", "get", "pods", "name", "extra"][..]),
        ("top", &["pods", "a", "b"][..]),
        ("plugin", &["list", "extra"][..]),
        ("exec", &["pod", "extra", "--", "ls"][..]),
    ] {
        assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
    }
    // Missing positionals / required flags.
    for (cmd, args) in [
        ("get", &[][..]),
        ("describe", &[][..]),
        ("completion", &[][..]),
        ("scale", &["deploy/web"][..]),
        ("patch", &["pod/web"][..]),
        ("expose", &["deploy/web"][..]),
        ("run", &["web"][..]),
        ("autoscale", &["deploy/web"][..]),
        ("apply", &[][..]),
        ("create", &[][..]),
        ("create", &["bogus-kind", "x"][..]),
        ("label", &["pod/web"][..]),
        ("taint", &["node1"][..]),
        ("wait", &["pod"][..]),
    ] {
        assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
    }
    // Invalid -o values, per command.
    for (cmd, args) in [
        ("version", &["--client", "-o", "bogus"][..]),
        ("version", &["--client", "-o", "wide"][..]),
        ("get", &["pods", "-o", "bogus"][..]),
        ("get", &["pods", "-o", "jsonpath="][..]),
        ("describe", &["pod", "-o", "json"][..]),
        ("config", &["view", "-o", "wide"][..]),
        ("config", &["get-contexts", "-o", "json"][..]),
        ("delete", &["pod/web", "-o", "wide"][..]),
        ("delete", &["pod/web", "-o", "bogus"][..]),
        ("capacity", &["-o", "yaml"][..]),
    ] {
        assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
    }
    // Invalid flag values.
    for (cmd, args) in [
        ("scale", &["deploy/web", "--replicas=banana"][..]),
        ("scale", &["deploy/web", "--replicas=-1"][..]),
        ("expose", &["deploy/web", "--port=70000"][..]),
        ("run", &["web", "--image=nginx", "--restart=Sometimes"][..]),
        ("patch", &["pod/web", "-p", "{}", "--type=bogus"][..]),
        ("patch", &["pod/web", "-p", "not-json"][..]),
        ("logs", &["pod", "--tail=banana"][..]),
        ("logs", &["pod", "--since=banana"][..]),
        ("get", &["pods", "-l", "app in (web"][..]),
        ("get", &["pods", "--field-selector", "bogus"][..]),
        ("autoscale", &["deploy/web", "--min=5", "--max=2"][..]),
        ("taint", &["node1", "k=v:BogusEffect"][..]),
        ("wait", &["pod/web", "--for=bogus"][..]),
        ("top", &["bogus"][..]),
        ("completion", &["tcsh"][..]),
        ("create", &["deployment", "web"][..]),
        (
            "create",
            &["configmap", "cm", "--from-literal=noequals"][..],
        ),
    ] {
        assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
    }
    // Valid forms still parse (multi-name, slash forms,
    // assignments, command after --, output formats).
    for (cmd, args) in [
        ("version", &["--client", "-o", "json"][..]),
        ("version", &["--client", "--output=yaml"][..]),
        (
            "get",
            &["pods", "a", "b", "-o", "go-template={{.items}}"][..],
        ),
        ("get", &["pod/a", "svc/b"][..]),
        ("describe", &["pod", "a", "b"][..]),
        ("scale", &["deploy", "a", "b", "--replicas=2"][..]),
        ("label", &["pod/web", "app=web", "old-"][..]),
        ("set", &["image", "deploy/web", "app=nginx:1"][..]),
        ("exec", &["pod", "--", "ls", "-la"][..]),
        ("run", &["web", "--image=nginx", "--", "sleep", "1"][..]),
        ("config", &["view", "--minify", "-o", "json"][..]),
        ("config", &["get-contexts", "-o", "name"][..]),
        ("taint", &["nodes", "node1", "k=v:NoSchedule"][..]),
        ("delete", &["pod/web", "-o", "name"][..]),
        ("top", &["pods", "web-abc"][..]),
    ] {
        assert!(parse(cmd, args).is_ok(), "{cmd} {args:?}");
    }
}

#[test]
fn get_filename_delete_output_and_api_resources_flags_parse() {
    let parse = |cmd: &str, args: &[&str]| {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    // get -f: file, stdin, directory+recursive, URL; no
    // positional type mixed in (upstream: -f | TYPE).
    for args in [
        &["-f", "pod.yaml"][..],
        &["-f", "-"][..],
        &["-f", "dir/", "-R"][..],
        &["--filename=https://example.com/pod.yaml", "-o", "json"][..],
        &["-f", "a.yaml", "-f", "b.yaml", "-n", "prod"][..],
    ] {
        assert!(parse("get", args).is_ok(), "get {args:?}");
    }
    assert!(parse("get", &["pods", "-f", "pod.yaml"]).is_err());
    // get -f/-k --watch (and --watch-only) watches the named
    // objects upstream; -k excludes -f/-R/positionals.
    for args in [
        &["-f", "pod.yaml", "-w"][..],
        &["-f", "pod.yaml", "--watch-only"][..],
        &["-k", "dir/"][..],
        &["--kustomize=dir/", "-w", "-o", "json"][..],
    ] {
        assert!(parse("get", args).is_ok(), "get {args:?}");
    }
    for args in [
        &["pods", "-k", "dir/"][..],
        &["-k", "dir/", "-f", "pod.yaml"][..],
        &["-k", "dir/", "-R"][..],
    ] {
        assert!(parse("get", args).is_err(), "get {args:?}");
    }
    // describe -f/-k/-R: filename options, no TYPE mixed in.
    for args in [
        &["-f", "pod.yaml"][..],
        &["-f", "dir/", "-R"][..],
        &["-k", "dir/"][..],
    ] {
        assert!(parse("describe", args).is_ok(), "describe {args:?}");
    }
    for args in [
        &["pod", "-f", "pod.yaml"][..],
        &["-k", "dir/", "-f", "pod.yaml"][..],
        &["-k", "dir/", "-R"][..],
    ] {
        assert!(parse("describe", args).is_err(), "describe {args:?}");
    }
    // delete -k and --cascade/--wait/--timeout.
    for args in [
        &["-k", "dir/"][..],
        &["pod/web", "--cascade=orphan"][..],
        &["pod/web", "--cascade", "foreground"][..],
        &["pod/web", "--cascade"][..],
        &["pod/web", "--wait=false", "--timeout=5s"][..],
        &["pod/web", "--wait", "--timeout=0"][..],
        &["-f", "*.yaml", "--cascade=background"][..],
    ] {
        assert!(parse("delete", args).is_ok(), "delete {args:?}");
    }
    for args in [
        &["pod/web", "-k", "dir/"][..],
        &["-k", "dir/", "-f", "pod.yaml"][..],
        &["-k", "dir/", "-R"][..],
        &["-k", "dir/", "--all"][..],
        &["pod/web", "--cascade=bogus"][..],
        &["pod/web", "--cascade=true"][..],
        &["pod/web", "--wait=banana"][..],
        &["pod/web", "--timeout=banana"][..],
        &["pod/web", "--timeout=-5s"][..],
    ] {
        assert!(parse("delete", args).is_err(), "delete {args:?}");
    }
}

#[test]
fn delete_output_and_api_resources_flags_parse() {
    let parse = |cmd: &str, args: &[&str]| {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    // delete -o: object formats, but not wide (upstream).
    for fmt in [
        "name",
        "json",
        "yaml",
        "jsonpath={.metadata.name}",
        "go-template={{.metadata.name}}",
        "custom-columns=NAME:.metadata.name",
    ] {
        assert!(
            parse("delete", &["pod/web", "-o", fmt]).is_ok(),
            "delete -o {fmt}"
        );
        assert!(
            parse("delete", &["-f", "pod.yaml", "-o", fmt, "-R"]).is_ok(),
            "delete -f -o {fmt}"
        );
    }
    assert!(parse("delete", &["pod/web", "-o", "wide"]).is_err());
    // api-resources filters.
    for args in [
        &["-o", "wide"][..],
        &["-o", "name", "--namespaced=false"][..],
        &["--namespaced"][..],
        &["--api-group=apps"][..],
        &["--api-group", "apps", "--verbs=list,get"][..],
        &["--verbs", "list", "--verbs=get", "--sort-by=kind"][..],
        &["--sort-by=name", "--cached=false"][..],
        &["--categories=all"][..],
        &["--categories", "all,apps", "-o", "json"][..],
        &["-o", "yaml", "--categories=all", "--categories=apps"][..],
    ] {
        assert!(
            parse("api-resources", args).is_ok(),
            "api-resources {args:?}"
        );
    }
    for args in [
        &["--sort-by=banana"][..],
        &["--verbs="][..],
        &["--verbs=list,,get"][..],
        &["--api-group="][..],
        &["--namespaced=banana"][..],
        &["--categories="][..],
        &["--categories=all,,apps"][..],
        &["extra"][..],
    ] {
        assert!(
            parse("api-resources", args).is_err(),
            "api-resources {args:?}"
        );
    }
}

#[test]
fn issue120_121_validation_repros_parse() {
    let parse = |cmd: &str, args: &[&str]| {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    // #121: create deployment container command after `--` is
    // the command, not extra positionals.
    let o = parse(
        "create",
        &[
            "deployment",
            "web",
            "--image=nginx",
            "--dry-run=client",
            "-o",
            "yaml",
            "--",
            "/bin/sh",
            "-c",
            "echo hi",
        ],
    )
    .unwrap();
    assert_eq!(o.after_dashdash, ["/bin/sh", "-c", "echo hi"]);
    // #121: wait --for=create and wait by selector.
    assert!(parse("wait", &["pod/web", "--for=create"]).is_ok());
    assert!(parse("wait", &["pod", "-l", "app=web", "--for=condition=Ready"]).is_ok());
    assert!(parse("wait", &["pod", "--for=create", "-lapp=web"]).is_ok());
    // Selector-less type-only wait is still a usage error.
    assert!(parse("wait", &["pod", "--for=create"]).is_err());
    assert!(parse("wait", &["pod/web", "--for=bogus"]).is_err());
    // #121: diff -k (and -f still, neither is an error, both too).
    assert!(parse("diff", &["-k", "dir/"]).is_ok());
    assert!(parse("diff", &["--kustomize=dir/"]).is_ok());
    assert!(parse("diff", &["-f", "pod.yaml"]).is_ok());
    assert!(parse("diff", &[]).is_err());
    assert!(parse("diff", &["-k", "dir/", "-f", "pod.yaml"]).is_err());
    assert!(parse("diff", &["-k", "dir/", "-R"]).is_err());
    // #121: --token-file is a global, anywhere kubectl allows it.
    let o = parse("get", &["pods", "--token-file", "/tmp/token"]).unwrap();
    assert_eq!(o.token_file.as_deref(), Some("/tmp/token"));
    let o = parse("get", &["--token-file=/tmp/token", "pods"]).unwrap();
    assert_eq!(o.token_file.as_deref(), Some("/tmp/token"));
    assert!(parse("get", &["pods", "--token-file="]).is_err());
    assert!(parse("get", &["pods", "--token-file", ""]).is_err());
    // #120: events -o json|yaml; other formats still rejected.
    assert!(parse("events", &["-o", "json"]).is_ok());
    assert!(parse("events", &["-o", "yaml"]).is_ok());
    assert!(parse("events", &["-o", "wide"]).is_err());
    assert!(parse("events", &["-o", "bogus"]).is_err());
}

#[test]
fn issue122_forms_parse() {
    let parse = |cmd: &str, args: &[&str]| {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    let dir = std::env::temp_dir().join(format!("kube-oxide-122-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let jsonpath_file = dir.join("expr.txt");
    std::fs::write(&jsonpath_file, "{.metadata.name}").unwrap();
    let patch_file = dir.join("patch.json");
    std::fs::write(&patch_file, "{\"spec\":{\"replicas\":2}}").unwrap();
    let jp = format!("jsonpath-file={}", jsonpath_file.display());
    let pf = patch_file.to_string_lossy().to_string();

    // Valid #122 forms: previously rejected by validation even
    // though the implementations existed.
    for (cmd, args) in [
        ("get", vec!["--raw=/healthz"]),
        ("get", vec!["--raw", "/api/v1/namespaces"]),
        ("get", vec!["pods", "-o", jp.as_str()]),
        ("delete", vec!["pod/web", "-o", jp.as_str()]),
        ("patch", vec!["deploy/web", "--patch-file", pf.as_str()]),
        (
            "patch",
            vec!["deploy/web", "--subresource=status", "-p", "{}"],
        ),
        (
            "patch",
            vec![
                "deploy/web",
                "--subresource",
                "status",
                "--patch-file",
                pf.as_str(),
            ],
        ),
        ("label", vec!["pods", "-l", "app=web", "tier=fe"]),
        ("label", vec!["pods", "--all", "tier=fe"]),
        ("annotate", vec!["pods", "-lapp=web", "note=hi"]),
        ("annotate", vec!["deploy", "--all", "note=hi"]),
        (
            "set",
            vec!["env", "deploy/web", "--from=configmap/app-config"],
        ),
        ("set", vec!["env", "deploy/web", "--from=secret/app-secret"]),
        (
            "set",
            vec!["env", "deploy/web", "--from=configmap/c", "EXTRA=1"],
        ),
        ("set", vec!["subject", "rolebinding/admins", "--user=alice"]),
        (
            "set",
            vec!["subject", "rolebinding", "admins", "--group=devs"],
        ),
        (
            "set",
            vec![
                "subject",
                "clusterrolebinding/admins",
                "--serviceaccount=default:builder",
            ],
        ),
        ("set", vec!["serviceaccount", "deploy/web", "builder"]),
        ("set", vec!["serviceaccount", "deploy", "web", "builder"]),
        ("auth", vec!["reconcile", "-f", "rbac.yaml"]),
        (
            "auth",
            vec![
                "reconcile",
                "--filename=rbac.yaml",
                "--remove-extra-subjects",
            ],
        ),
    ] {
        assert!(parse(cmd, &args).is_ok(), "{cmd} {args:?}");
    }

    // Invalid neighbours still rejected before connecting.
    for (cmd, args) in [
        ("get", vec!["--raw=healthz"]),
        ("get", vec!["--raw=/healthz", "pods"]),
        (
            "get",
            vec!["pods", "-o", "jsonpath-file=/nonexistent/expr.txt"],
        ),
        ("patch", vec!["deploy/web", "--subresource=status"]),
        (
            "patch",
            vec!["deploy/web", "-p", "{}", "--patch-file", pf.as_str()],
        ),
        ("patch", vec!["deploy/web", "-p", "{}", "--subresource="]),
        ("label", vec!["pods", "tier=fe"]),
        ("label", vec!["pods", "-l", "app=web"]),
        ("annotate", vec!["pods", "--all=false", "note=hi"]),
        ("set", vec!["env", "deploy/web", "--from=deployment/web"]),
        ("set", vec!["env", "deploy/web"]),
        ("set", vec!["subject", "rolebinding/admins"]),
        ("set", vec!["serviceaccount", "deploy/web"]),
        ("set", vec!["serviceaccount", "deploy/web", "sa", "extra"]),
        ("auth", vec!["reconcile"]),
        ("auth", vec!["can-i", "get", "pods", "-f", "rbac.yaml"]),
        ("auth", vec!["whoami", "-f", "rbac.yaml"]),
    ] {
        assert!(parse(cmd, &args).is_err(), "{cmd} {args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auth_whoami_output_and_server_combo_136() {
    // #136: whoami -o json|yaml is upstream; can-i stays rejected.
    for output in ["json", "yaml"] {
        let o = parse_args_for("auth", &["whoami".into(), "-o".into(), output.into()]).unwrap();
        assert_eq!(o.output.as_deref(), Some(output));
    }
    assert!(
        parse_args_for(
            "auth",
            &[
                "can-i".into(),
                "get".into(),
                "pods".into(),
                "-o".into(),
                "json".into()
            ]
        )
        .is_err()
    );
    // --server combines with kubeconfig/context/cluster/user:
    // it overrides only the cluster URL.
    let o = parse_args_for(
        "get",
        &[
            "pods".into(),
            "--server".into(),
            "https://127.0.0.1:6443".into(),
            "--kubeconfig".into(),
            "k3s.yaml".into(),
            "--context".into(),
            "ctx".into(),
        ],
    )
    .unwrap();
    assert_eq!(o.server.as_deref(), Some("https://127.0.0.1:6443"));
    assert_eq!(
        make_cli(&o).server.as_deref(),
        Some("https://127.0.0.1:6443")
    );
    // --as-uid/--as-group without --as: client error even for
    // cached api-resources (checked post-parse in kubectl::run).
    for (command, args) in [
        ("api-resources", vec!["--as-uid", "1234"]),
        ("get", vec!["pods", "--as-group", "system:masters"]),
    ] {
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        let o = parse_args_for(command, &args).unwrap();
        let err = validate_impersonation(&o).unwrap_err();
        assert!(err.to_string().contains("require --as"), "{command}: {err}");
    }
    let o = parse_args_for(
        "get",
        &[
            "pods".into(),
            "--as".into(),
            "testuser".into(),
            "--as-uid".into(),
            "1234".into(),
        ],
    )
    .unwrap();
    assert!(validate_impersonation(&o).is_ok());
}

#[test]
fn captured_emit_is_capped() {
    let sink = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let opts = GlobalOpts {
        capture: Some(sink.clone()),
        ..Default::default()
    };
    let big = "x".repeat(1024 * 1024);
    for _ in 0..16 {
        opts.emit(&big);
    }
    let buf = sink.lock().unwrap();
    assert!(buf.len() <= 8 * 1024 * 1024 + 64, "{}", buf.len());
    assert!(buf.ends_with("... [captured output truncated]\n"));
}

#[test]
fn upstream_raw_dry_run_and_set_env_list_parse() {
    // --raw on mutating commands is rejected, so --dry-run
    // can never be silently ignored (kubectl#1932).
    for cmd in ["create", "replace", "delete"] {
        assert!(
            parse_args_for(
                cmd,
                &[
                    "--raw".into(),
                    "/api/v1/namespaces/default/configmaps/foo".into(),
                    "--dry-run=server".into(),
                ],
            )
            .is_err(),
            "{cmd} --raw"
        );
    }
    assert!(
        parse_args_for(
            "set",
            &[
                "env".into(),
                "deploy/web".into(),
                "--list".into(),
                "--resolve".into()
            ],
        )
        .is_ok()
    );
    assert!(
        parse_args_for("events", &["--for=pod/".into()]).is_err()
            || parse_args_for("events", &["--for".into(), "pod/".into()]).is_err()
    );
}
