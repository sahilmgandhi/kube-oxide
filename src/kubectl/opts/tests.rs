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
    assert!(validate_server_combo(&o).is_ok());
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
    assert!(validate_server_combo(&o).is_ok());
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
