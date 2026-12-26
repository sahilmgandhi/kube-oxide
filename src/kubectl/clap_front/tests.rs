use super::*;

fn parse(cmd: &str, args: &[&str]) -> Result<GlobalOpts> {
    super::parse(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

#[test]
fn globals_anywhere_combined_and_equals() {
    let o = parse("get", &["-n", "prod", "pods", "-Aw", "-ojson"]).unwrap();
    assert_eq!(o.namespace.as_deref(), Some("prod"));
    assert!(o.all_namespaces && o.watch);
    assert_eq!(o.output.as_deref(), Some("json"));
    assert_eq!(o.rest, ["pods"]);
    // Globals before and after a subcommand word.
    let o = parse("auth", &["-n", "prod", "can-i", "get", "pods"]).unwrap();
    assert_eq!(o.namespace.as_deref(), Some("prod"));
    assert_eq!(o.rest, ["can-i", "get", "pods"]);
    let o = parse("helm", &["-n", "prod", "list", "-q"]).unwrap();
    assert_eq!(o.namespace.as_deref(), Some("prod"));
    assert_eq!(o.rest, ["list", "--short"]);
    // Last occurrence wins, bool =false forms included.
    let o = parse(
        "logs",
        &["pod", "--all-containers", "--all-containers=false", "-f"],
    )
    .unwrap();
    assert!(o.rest.contains(&"--all-containers=false".to_string()));
    assert!(o.rest.contains(&"--follow".to_string()));
}

#[test]
fn errors_keep_established_shape() {
    for (cmd, args, want) in [
        (
            "get",
            &["pods", "--bogus"][..],
            "unknown flag: --bogus for get",
        ),
        (
            "get",
            &["pods", "-Z"][..],
            "unknown shorthand flag: -Z for get",
        ),
        (
            "get",
            &["pods", "--namespace"][..],
            "flag --namespace needs a value",
        ),
        ("get", &["pods", "-n"][..], "flag -n needs a value"),
        (
            "get",
            &["pods", "--namespace", "--watch"][..],
            "flag --namespace needs a value",
        ),
        (
            "get",
            &["pods", "--watch=banana"][..],
            "invalid boolean value \"banana\" for --watch",
        ),
        (
            "ctx",
            &["-n", "prod"][..],
            "flag -n/--namespace is not supported for ctx",
        ),
        (
            "get",
            &["--dry-run", "pods"][..],
            "unknown flag: --dry-run for get",
        ),
        ("auth", &["bogus"][..], "unknown auth subcommand \"bogus\""),
        ("krew", &["bogus"][..], "unknown krew subcommand \"bogus\""),
        (
            "helm",
            &["repo", "bogus"][..],
            "unknown helm repo subcommand \"bogus\"",
        ),
        (
            "logs",
            &["deploy/web", "--filename", "/nonexistent"][..],
            "unknown flag: --filename for logs",
        ),
        (
            "logs",
            &["deploy/web", "-w"][..],
            "unknown flag: --watch for logs",
        ),
        (
            "exec",
            &["pod", "--filename", "/nonexistent", "--", "ls"][..],
            "unknown flag: --filename for exec",
        ),
    ] {
        let err = parse(cmd, args).unwrap_err().to_string();
        assert!(err.contains(want), "{cmd} {args:?}: {err}");
    }
}

#[test]
fn dashdash_plugin_and_helm_plugin_verbatim() {
    let o = parse("exec", &["pod", "-it", "--", "ls", "-la"]).unwrap();
    assert_eq!(o.after_dashdash, ["ls", "-la"]);
    assert_eq!(o.rest, ["pod", "--stdin", "--tty"]);
    // Unknown kubectl command: plugin args verbatim.
    let o = parse("someplugin", &["--whatever", "x", "--", "y"]).unwrap();
    assert_eq!(o.rest, ["--whatever", "x"]);
    assert_eq!(o.after_dashdash, ["y"]);
    // Helm plugin: globals before it are helm's, rest verbatim.
    let o = parse("helm", &["-n", "prod", "myplugin", "--flag", "-n", "other"]).unwrap();
    assert_eq!(o.namespace.as_deref(), Some("prod"));
    assert_eq!(o.rest, ["myplugin", "--flag", "-n", "other"]);
}

#[test]
fn dashdash_positionals_and_cli_parity_105() {
    // #105: helm args after `--` are positionals, even
    // hyphen-leading ones.
    for (args, want) in [
        (
            &["verify", "--", "-chart.tgz"][..],
            vec!["verify", "-chart.tgz"],
        ),
        (
            &["lint", "--", "-chart.tgz"][..],
            vec!["lint", "-chart.tgz"],
        ),
        (
            &["plugin", "install", "--", "-plug"][..],
            vec!["plugin", "install", "-plug"],
        ),
        (
            &["template", "rel", "--", "-chart.tgz"][..],
            vec!["template", "rel", "-chart.tgz"],
        ),
    ] {
        let o = parse("helm", args).unwrap();
        assert_eq!(positionals(&o.rest), want, "{args:?}");
        assert!(o.after_dashdash.is_empty());
    }
    // A flag-shaped token after `--` is not a flag.
    let o = parse("helm", &["template", "rel", "./c", "--", "--set=x"]).unwrap();
    assert!(!o.has("--set"));
    assert_eq!(positionals(&o.rest), ["template", "rel", "./c", "--set=x"]);
    // exec attached namespace, both positions (the leading
    // form is reordered after `exec` by cli_shared).
    let o = parse("exec", &["-nprod", "pod", "--", "echo", "ok"]).unwrap();
    assert_eq!(o.namespace.as_deref(), Some("prod"));
    assert_eq!(o.after_dashdash, ["echo", "ok"]);
    // set resources -c/--containers.
    let o = parse(
        "set",
        &["resources", "deploy/web", "-c", "busy", "--limits=cpu=200m"],
    )
    .unwrap();
    let super::typed::TypedCommand::Set(set) = &o.typed else {
        panic!("typed set");
    };
    assert_eq!(set.containers(), Some("busy"));
    assert_eq!(set.limits(), Some("cpu=200m"));
    // helm --debug before/after the subcommand.
    for args in [
        &["--debug", "template", "rel", "./c"][..],
        &["template", "--debug", "rel", "./c"][..],
        &["repo", "--debug", "list"][..],
    ] {
        let o = parse("helm", args).unwrap();
        assert!(o.debug, "{args:?}");
    }
    // kubectl has no --debug.
    assert!(parse("get", &["pods", "--debug"]).is_err());
}

#[test]
fn optional_value_and_single_dash_forms() {
    let o = parse("delete", &["pod", "x", "--cascade"]).unwrap();
    assert!(o.rest.contains(&"--cascade=background".to_string()));
    let o = parse("delete", &["pod", "x", "--cascade", "orphan"]).unwrap();
    assert!(o.rest.contains(&"--cascade=orphan".to_string()));
    let o = parse("apply", &["-f", "x.yaml", "--dry-run", "server"]).unwrap();
    assert_eq!(o.dry_run.as_deref(), Some("server"));
    let o = parse("get", &["pods", "--color", "always"]).unwrap();
    assert!(o.color);
    // --color does not swallow a positional.
    let o = parse("get", &["--color", "pods"]).unwrap();
    assert!(o.color);
    assert_eq!(o.rest, ["pods"]);
    let o = parse("conform", &["-summary", "-output", "json", "x.yaml"]).unwrap();
    assert_eq!(o.output.as_deref(), Some("json"));
    assert!(o.rest.contains(&"--summary".to_string()));
}

#[test]
fn helm_values_order_and_ctx_delete() {
    let o = parse(
        "helm",
        &[
            "template",
            "rel",
            "./chart",
            "--values",
            "v1.yaml",
            "-f",
            "f1.yaml",
            "--values=v2.yaml",
        ],
    )
    .unwrap();
    assert_eq!(o.ordered_values, ["v1.yaml", "f1.yaml", "v2.yaml"]);
    let o = parse("ctx", &["old1", "-d", "old2", "old3"]).unwrap();
    assert_eq!(o.rest, ["old1", "--delete", "old2", "old3"]);
    // Create source order is preserved in rest.
    let o = parse(
        "create",
        &[
            "configmap",
            "cm",
            "--from-literal=a=1",
            "--from-file=b.txt",
            "--from-literal=c=2",
        ],
    )
    .unwrap();
    assert_eq!(
        o.rest,
        [
            "configmap",
            "cm",
            "--from-literal=a=1",
            "--from-file=b.txt",
            "--from-literal=c=2"
        ]
    );
}
#[test]
fn connection_globals_126() {
    // #126: all 8 standard kubectl connection globals
    // populate GlobalOpts (and the typed common args).
    let o = parse(
        "get",
        &[
            "pods",
            "--request-timeout=10s",
            "-v",
            "6",
            "--certificate-authority",
            "ca.crt",
            "--client-certificate=cert.pem",
            "--client-key",
            "key.pem",
            "--as",
            "alice",
            "--as-uid=1234",
            "--cache-dir",
            "/tmp/cache",
            "--tls-server-name=localhost",
        ],
    )
    .unwrap();
    assert_eq!(o.request_timeout.as_deref(), Some("10s"));
    assert_eq!(o.verbosity.as_deref(), Some("6"));
    assert_eq!(o.certificate_authority.as_deref(), Some("ca.crt"));
    assert_eq!(o.client_certificate.as_deref(), Some("cert.pem"));
    assert_eq!(o.client_key.as_deref(), Some("key.pem"));
    assert_eq!(o.impersonate_uid.as_deref(), Some("1234"));
    assert_eq!(o.cache_dir.as_deref(), Some("/tmp/cache"));
    assert_eq!(o.tls_server_name.as_deref(), Some("localhost"));
    assert_eq!(o.rest, ["pods"]);
    let super::typed::TypedCommand::Get(g) = &o.typed else {
        panic!("typed get");
    };
    assert_eq!(g.common.request_timeout.as_deref(), Some("10s"));
    assert_eq!(g.common.verbosity.as_deref(), Some("6"));
    assert_eq!(g.common.impersonate_uid.as_deref(), Some("1234"));
    // Invalid values are usage errors, not silent no-ops.
    for args in [
        &["pods", "--request-timeout=abc"][..],
        &["pods", "--request-timeout=inf"][..],
        &["pods", "--request-timeout=-5s"][..],
        &["pods", "--request-timeout="][..],
        &["pods", "--v=abc"][..],
        &["pods", "--v=-1"][..],
        &["pods", "--v="][..],
        &["pods", "--cache-dir="][..],
    ] {
        assert!(parse("get", args).is_err(), "{args:?}");
    }
    // Surfaces that do not honor connection globals reject
    // them like --token/--server.
    assert!(parse("krew", &["list", "--request-timeout=10s"]).is_err());
    assert!(parse("ctx", &["--cache-dir=/tmp/cache"]).is_err());
    // Helm/stern/tool surfaces honor them like --as/--token.
    assert!(parse("helm", &["list", "--request-timeout=10s"]).is_ok());
    assert!(parse("stern", &["app", "-v", "0"]).is_ok());
}

#[test]
fn config_set_cluster_credentials_globals_126() {
    // #126: --certificate-authority/--tls-server-name are
    // globals now; config set-cluster must still write them
    // into the cluster entry (likewise client cert/key for
    // set-credentials).
    let dir = std::env::temp_dir().join(format!("kube-oxide-config-126-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let save = dir.join("config");
    let save = save.to_string_lossy().to_string();
    let o = parse(
        "config",
        &[
            "set-cluster",
            "test",
            "--server=https://localhost:6443",
            "--certificate-authority",
            "ca.crt",
            "--tls-server-name",
            "sni",
        ],
    )
    .unwrap();
    let mut config = serde_json::json!({"clusters": [], "contexts": [], "users": []});
    config_cmd_set_cluster(&o, &mut config, &save, &save).unwrap();
    let cluster = &config["clusters"][0]["cluster"];
    assert_eq!(cluster["server"], "https://localhost:6443");
    assert_eq!(cluster["certificate-authority"], "ca.crt");
    assert_eq!(cluster["tls-server-name"], "sni");

    let o = parse(
        "config",
        &[
            "set-credentials",
            "alice",
            "--client-certificate=cert.pem",
            "--client-key",
            "key.pem",
        ],
    )
    .unwrap();
    config_cmd_set_credentials(&o, &mut config, &save, &save).unwrap();
    let user = &config["users"][0]["user"];
    assert_eq!(user["client-certificate"], "cert.pem");
    assert_eq!(user["client-key"], "key.pem");
    let _ = std::fs::remove_dir_all(&dir);
}
