use super::*;

fn parse(cmd: &str, args: &[&str]) -> GlobalOpts {
    parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
}

#[test]
fn typed_get_delete_logs() {
    let o = parse("get", &["pods", "-A", "-l", "app=x", "--ignore-not-found"]);
    let TypedCommand::Get(g) = &o.typed else {
        panic!("{:?}", o.typed)
    };
    assert!(g.common.all_namespaces && g.common.ignore_not_found);
    assert_eq!(g.common.selector.as_deref(), Some("app=x"));
    assert_eq!(g.resources, ["pods"]);

    let o = parse(
        "delete",
        &["pod", "x", "--dry-run=client", "--all", "--force"],
    );
    let TypedCommand::Delete(d) = &o.typed else {
        panic!()
    };
    assert_eq!(d.common.dry_run.as_deref(), Some("client"));
    assert!(d.all && d.force);
    assert_eq!(d.resources, ["pod", "x"]);

    let o = parse("logs", &["mypod", "-c", "main", "--tail=50", "-f", "-p"]);
    let TypedCommand::Logs(l) = &o.typed else {
        panic!()
    };
    assert_eq!(l.pod.as_deref(), Some("mypod"));
    assert_eq!(l.tail.as_deref(), Some("50"));
    assert!(l.follow && l.previous);
    assert_eq!(l.container.as_deref(), Some("main"));

    // Bool last-wins semantics preserved from opts.has().
    let o = parse("logs", &["p", "--all-containers", "--all-containers=false"]);
    let TypedCommand::Logs(l) = &o.typed else {
        panic!()
    };
    assert!(!l.all_containers);
}

#[test]
fn typed_every_kubectl_command() {
    // Every dispatch command populates its typed variant.
    for (cmd, args) in [
        ("get", &["pods"][..]),
        ("describe", &["pod", "x"][..]),
        ("create", &["namespace", "x"][..]),
        ("apply", &["-f", "x.yaml"][..]),
        ("delete", &["pod", "x"][..]),
        ("edit", &["pod", "x"][..]),
        ("patch", &["pod", "x", "-p", "{}"][..]),
        ("replace", &["-f", "x.yaml"][..]),
        ("scale", &["deploy", "x", "--replicas=3"][..]),
        ("rollout", &["status", "deploy/x"][..]),
        ("set", &["image", "deploy/x", "app=nginx"][..]),
        ("expose", &["deploy", "x", "--port=80"][..]),
        ("run", &["x", "--image=nginx"][..]),
        ("autoscale", &["deploy", "x", "--max=5"][..]),
        ("wait", &["pod", "x", "--for=condition=Ready"][..]),
        ("diff", &["-f", "x.yaml"][..]),
        ("label", &["pod", "x", "a=b"][..]),
        ("annotate", &["pod", "x", "a=b"][..]),
        ("logs", &["x"][..]),
        ("exec", &["x", "--", "ls"][..]),
        ("attach", &["x"][..]),
        ("port-forward", &["pod/x", "8080:80"][..]),
        ("cp", &["x:/a", "/b"][..]),
        ("stern", &["app"][..]),
        ("tree", &["deploy", "x"][..]),
        ("capacity", &[][..]),
        ("ctx", &[][..]),
        ("ns", &[][..]),
        ("popeye", &[][..]),
        ("conform", &["x.yaml"][..]),
        ("validate", &["x.yaml"][..]),
        ("kubecm", &["merge", "a.yaml"][..]),
        ("debug", &["x"][..]),
        ("proxy", &[][..]),
        ("top", &["pods"][..]),
        ("events", &[][..]),
        ("explain", &["pod"][..]),
        ("api-resources", &[][..]),
        ("api-versions", &[][..]),
        ("cluster-info", &[][..]),
        ("version", &["--client"][..]),
        ("auth", &["can-i", "get", "pods"][..]),
        ("cordon", &["node1"][..]),
        ("uncordon", &["node1"][..]),
        ("drain", &["node1"][..]),
        ("taint", &["node1", "k=v:NoSchedule"][..]),
        ("certificate", &["approve", "csr1"][..]),
        ("config", &["view"][..]),
        ("completion", &["bash"][..]),
        ("kustomize", &["."][..]),
        ("helm", &["list"][..]),
        ("krew", &["list"][..]),
        ("plugin", &["list"][..]),
    ] {
        let o = parse(cmd, args);
        assert_ne!(o.typed.command_name(), "", "{cmd}");
        assert!(
            o.typed.command_name() == cmd
                || (cmd == "validate" && o.typed.command_name() == "conform"),
            "{cmd} -> {}",
            o.typed.command_name()
        );
    }
    // Unknown command: plugin forwarding, no typed struct.
    let o = parse("someplugin", &["--whatever", "x"]);
    assert!(matches!(o.typed, TypedCommand::Unknown));
}

#[test]
fn typed_subcommands_and_fields() {
    let o = parse(
        "rollout",
        &["undo", "deploy/x", "--to-revision=2", "--timeout=1m"],
    );
    let TypedCommand::Rollout(r) = &o.typed else {
        panic!()
    };
    assert_eq!(r.subcommand(), "undo");
    assert_eq!(o.typed.timeout(), Some("1m"));
    assert_eq!(r.args(), ["deploy/x"]);

    let o = parse("set", &["resources", "deploy/x", "--limits=cpu=1"]);
    let TypedCommand::Set(s) = &o.typed else {
        panic!()
    };
    assert_eq!(s.subcommand(), "resources");
    assert_eq!(s.limits(), Some("cpu=1"));

    let o = parse("auth", &["can-i", "--list"]);
    let TypedCommand::Auth(AuthCommand::CanI(a)) = &o.typed else {
        panic!()
    };
    assert!(a.list);

    let o = parse(
        "config",
        &["set-cluster", "c1", "--server=https://x", "--embed-certs"],
    );
    let TypedCommand::Config(ConfigCommand::SetCluster(c)) = &o.typed else {
        panic!()
    };
    assert_eq!(c.server_url.as_deref(), Some("https://x"));
    assert!(c.embed_certs);
    assert_eq!(c.args, ["c1"]);

    let o = parse("exec", &["pod", "-it", "-c", "main", "--", "ls", "-la"]);
    let TypedCommand::Exec(e) = &o.typed else {
        panic!()
    };
    assert!(e.stdin && e.tty);
    assert_eq!(e.command_args, ["ls", "-la"]);

    let o = parse("stern", &["app", "-ft", "--tail=5", "--include=x"]);
    let TypedCommand::Stern(s) = &o.typed else {
        panic!()
    };
    assert!(s.timestamps && s.follow);
    assert_eq!(s.include, ["x"]);

    let o = parse("ctx", &["-d", "old1", "old2"]);
    let TypedCommand::Ctx(c) = &o.typed else {
        panic!()
    };
    assert_eq!(c.delete, ["old1", "old2"]);
    let o = parse("ctx", &["--unset=false"]);
    let TypedCommand::Ctx(c) = &o.typed else {
        panic!()
    };
    assert_eq!(c.invalid_flag.as_deref(), Some("--unset=false"));

    // -k and -f together is a usage error; parse separately.
    let o = parse("apply", &["-R", "--server-side", "-k", "dir"]);
    let TypedCommand::Apply(a) = &o.typed else {
        panic!()
    };
    assert!(a.recursive && a.server_side);
    assert_eq!(a.kustomize.as_deref(), Some("dir"));
    assert!(o.typed.recursive());

    let o = parse("api-resources", &["--cached=false"]);
    let TypedCommand::ApiResources(a) = &o.typed else {
        panic!()
    };
    assert!(!a.cached);
}

#[test]
fn typed_helm_and_krew() {
    let o = parse(
        "helm",
        &[
            "template",
            "rel",
            "./chart",
            "--set",
            "a=1",
            "-s",
            "templates/a.yaml",
            "--skip-tests",
            "--skip-schema-validation",
        ],
    );
    let TypedCommand::Helm(HelmCommand::Template(t)) = &o.typed else {
        panic!("{:?}", o.typed)
    };
    assert_eq!(t.release.as_deref(), Some("rel"));
    assert_eq!(t.chart_name.as_deref(), Some("./chart"));
    assert_eq!(t.chart.set, ["a=1"]);
    assert_eq!(t.show_only, ["templates/a.yaml"]);
    assert!(t.skip_tests);
    assert!(t.chart.skip_schema_validation);

    let o = parse(
        "helm",
        &[
            "install",
            "rel",
            "./chart",
            "--wait",
            "--timeout=60s",
            "-f",
            "v.yaml",
        ],
    );
    let TypedCommand::Helm(h) = &o.typed else {
        panic!()
    };
    assert_eq!(h.subcommand(), "install");
    assert_eq!(h.timeout(), Some("60s"));
    assert_eq!(h.chart().unwrap().values, ["v.yaml"]);

    let o = parse(
        "helm",
        &["repo", "add", "stable", "https://x", "--force-update"],
    );
    let TypedCommand::Helm(HelmCommand::Repo(r)) = &o.typed else {
        panic!()
    };
    assert_eq!(r.subcommand(), "add");
    assert!(r.force_update());
    assert_eq!(r.args(), ["stable", "https://x"]);

    for sub in [
        "lint",
        "show",
        "upgrade",
        "uninstall",
        "list",
        "history",
        "status",
        "rollback",
        "package",
        "pull",
        "create",
        "env",
        "test",
        "version",
        "completion",
    ] {
        let args: &[&str] = match sub {
            "show" => &["show", "chart", "./c"],
            "upgrade" => &["upgrade", "rel", "./c"],
            "lint" | "package" | "pull" | "create" => &[sub, "./c"],
            "uninstall" | "history" | "status" | "rollback" | "test" => &[sub, "rel"],
            _ => &[sub],
        };
        let o = parse("helm", args);
        assert_eq!(o.typed.helm().subcommand(), sub, "{sub}");
    }
    let o = parse("helm", &["get", "values", "rel", "--all"]);
    let TypedCommand::Helm(HelmCommand::Get(g)) = &o.typed else {
        panic!()
    };
    assert!(g.all && g.what.as_deref() == Some("values"));
    let o = parse("helm", &["search", "repo", "nginx"]);
    assert_eq!(o.typed.helm().subcommand(), "search");
    let o = parse("helm", &["dependency", "list", "./c"]);
    assert_eq!(o.typed.helm().subcommand(), "dependency");
    let o = parse("helm", &["registry", "login"]);
    assert_eq!(o.typed.helm().subcommand(), "registry");

    let o = parse("krew", &["install", "tree", "ns"]);
    let TypedCommand::Krew(KrewCommand::Install(k)) = &o.typed else {
        panic!()
    };
    assert_eq!(k.plugins, ["tree", "ns"]);
    let o = parse("krew", &["index", "add", "mine", "https://x"]);
    let TypedCommand::Krew(KrewCommand::Index(i)) = &o.typed else {
        panic!()
    };
    assert_eq!(i.subcommand(), "add");
    assert_eq!(i.args(), ["mine", "https://x"]);
    for sub in [
        "update",
        "search",
        "info",
        "list",
        "uninstall",
        "upgrade",
        "version",
    ] {
        let o = parse("krew", &[sub]);
        let TypedCommand::Krew(k) = &o.typed else {
            panic!()
        };
        assert_eq!(k.subcommand(), sub);
    }
}

#[test]
fn typed_clap_parse() {
    // Clap derive actually parses argv for these structs, and
    // rejects unknown flags (no duplicate-short panics).
    let g = GetArgs::try_parse_from(["get", "pods", "-A", "-l", "app=x"]).unwrap();
    assert!(g.common.all_namespaces);
    assert_eq!(g.resources, ["pods"]);
    assert!(GetArgs::try_parse_from(["get", "--bogus"]).is_err());
    let l = LogsArgs::try_parse_from(["logs", "pod", "-c", "main", "--follow"]).unwrap();
    assert!(l.follow);
    // #144 flags parse.
    let l = LogsArgs::try_parse_from([
        "logs",
        "-l",
        "app=web",
        "--ignore-errors",
        "--max-log-requests=3",
    ])
    .unwrap();
    assert!(l.ignore_errors);
    assert_eq!(l.max_log_requests.as_deref(), Some("3"));
    let d = DebugArgs::try_parse_from([
        "debug",
        "pod/app",
        "-c",
        "dbg",
        "--target=app",
        "--profile=sysadmin",
        "--same-node",
        "--copy-to=copy",
    ])
    .unwrap();
    assert_eq!(d.container.as_deref(), Some("dbg"));
    assert_eq!(d.target.as_deref(), Some("app"));
    assert_eq!(d.profile.as_deref(), Some("sysadmin"));
    assert!(d.same_node);
    let e = ExecArgs::try_parse_from(["exec", "pod", "-it", "--", "ls"]).unwrap();
    assert!(e.stdin && e.tty);
    assert_eq!(e.command_args, ["ls"]);
    let a = ApplyArgs::try_parse_from(["apply", "-R", "--server-side", "-k", "dir"]).unwrap();
    assert!(a.recursive && a.server_side);
    let s = SternArgs::try_parse_from(["stern", "app", "-t", "--no-follow"]).unwrap();
    assert!(s.timestamps && s.no_follow);
    let t = HelmTemplateArgs::try_parse_from([
        "template",
        "rel",
        "chart",
        "--set",
        "a=1",
        "-s",
        "templates/a.yaml",
    ])
    .unwrap();
    assert_eq!(t.chart.set, ["a=1"]);
    assert_eq!(t.show_only, ["templates/a.yaml"]);
    let i = HelmInstallArgs::try_parse_from(["install", "rel", "chart", "--wait"]).unwrap();
    assert!(i.wait);
    // #147: --take-ownership on install and upgrade.
    assert!(
        HelmInstallArgs::try_parse_from(["install", "rel", "chart", "--take-ownership"])
            .unwrap()
            .take_ownership
    );
    assert!(
        HelmUpgradeArgs::try_parse_from(["upgrade", "rel", "chart", "--take-ownership"])
            .unwrap()
            .take_ownership
    );
    let k = KrewInstallArgs::try_parse_from(["install", "tree"]).unwrap();
    assert_eq!(k.plugins, ["tree"]);
    assert!(HelmListArgs::try_parse_from(["list", "-q"]).unwrap().short);
    assert!(CtxArgs::try_parse_from(["ctx", "-c"]).unwrap().current);
    assert!(
        ConfigViewArgs::try_parse_from(["view", "--minify"])
            .unwrap()
            .minify
    );
}
macro_rules! parses {
    ($($t:ty),* $(,)?) => {{
        $(assert!(
            <$t>::try_parse_from(["x"]).is_ok(),
            "{}",
            stringify!($t)
        );)*
    }};
}

#[test]
fn typed_clap_parse_all_structs() {
    // Every typed struct is a valid clap Parser (no duplicate
    // short/long flags) and parses empty argv.
    parses!(
        AnnotateArgs,
        ApiResourcesArgs,
        ApiVersionsArgs,
        ApplyArgs,
        AttachArgs,
        AuthCanIArgs,
        AuthWhoamiArgs,
        AutoscaleArgs,
        CapacityArgs,
        CertificateApproveArgs,
        CertificateDenyArgs,
        ClusterInfoArgs,
        CompletionArgs,
        ConfigCurrentContextArgs,
        ConfigDeleteContextArgs,
        ConfigGetContextsArgs,
        ConfigRenameContextArgs,
        ConfigSetClusterArgs,
        ConfigSetContextArgs,
        ConfigSetCredentialsArgs,
        ConfigUnsetArgs,
        ConfigUseContextArgs,
        ConfigViewArgs,
        ConformArgs,
        CordonArgs,
        CpArgs,
        CreateArgs,
        CtxArgs,
        DebugArgs,
        DeleteArgs,
        DescribeArgs,
        DiffArgs,
        DrainArgs,
        EditArgs,
        EventsArgs,
        ExecArgs,
        ExplainArgs,
        ExposeArgs,
        GetArgs,
    );
}

#[test]
fn typed_clap_parse_helm_krew_structs() {
    parses!(
        HelmCompletionArgs,
        HelmCreateArgs,
        HelmDependencyBuildArgs,
        HelmDependencyListArgs,
        HelmDependencyUpdateArgs,
        HelmEnvArgs,
        HelmGetArgs,
        HelmHelpArgs,
        HelmHistoryArgs,
        HelmInstallArgs,
        HelmLintArgs,
        HelmListArgs,
        HelmPackageArgs,
        HelmPullArgs,
        HelmRepoAddArgs,
        HelmRepoListArgs,
        HelmRepoRemoveArgs,
        HelmRepoUpdateArgs,
        HelmRollbackArgs,
        HelmSearchRepoArgs,
        HelmShowArgs,
        HelmStatusArgs,
        HelmTemplateArgs,
        HelmTestArgs,
        HelmUninstallArgs,
        HelmUnsupportedArgs,
        HelmUpgradeArgs,
        HelmVersionArgs,
        KrewHelpArgs,
        KrewIndexAddArgs,
        KrewIndexListArgs,
        KrewIndexRemoveArgs,
        KrewInfoArgs,
        KrewInstallArgs,
        KrewListArgs,
        KrewSearchArgs,
        KrewUninstallArgs,
        KrewUpdateArgs,
        KrewUpgradeArgs,
        KrewVersionArgs,
        KubecmMergeArgs,
        KustomizeArgs,
        LabelArgs,
        LogsArgs,
        NsArgs,
        PatchArgs,
        PluginArgs,
        PopeyeArgs,
        PortForwardArgs,
        ProxyArgs,
        ReplaceArgs,
        RolloutHistoryArgs,
        RolloutPauseArgs,
        RolloutRestartArgs,
        RolloutResumeArgs,
        RolloutStatusArgs,
        RolloutUndoArgs,
        RunArgs,
        ScaleArgs,
        SetEnvArgs,
        SetImageArgs,
        SetResourcesArgs,
        SternArgs,
        TaintArgs,
        TopArgs,
        TreeArgs,
        UncordonArgs,
        VersionArgs,
        WaitArgs
    );
}
