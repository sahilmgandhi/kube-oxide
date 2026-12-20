use super::*;
use serde_json::json;

#[test]
fn typed_projections() {
    let ev = json!({"note":"hi","regarding":{"kind":"Pod","name":"p"},
        "deprecatedCount":null,"deprecatedLastTimestamp":null,
        "series":{"count":3,"lastObservedTime":"2026-01-02T00:00:00Z"}});
    let e = Event::parse(&ev).unwrap();
    assert_eq!(e.message(), Some("hi"));
    assert_eq!(e.object(), (Some("Pod"), Some("p")));
    assert_eq!(e.count(), 3);
    assert_eq!(e.last_seen(), Some("2026-01-02T00:00:00Z"));

    let pod = json!({"metadata":{"name":"p","namespace":"ns"},
        "spec":{"nodeName":"n1","containers":[{"name":"c","image":"nginx"}]},
        "status":{"phase":"Running","containerStatuses":[{"name":"c","ready":true,"restartCount":2}]}});
    let p: Pod = Pod::deserialize(&pod).unwrap();
    assert_eq!(p.metadata.name, Some("p"));
    assert_eq!(p.spec.containers.as_ref().unwrap()[0].image, Some("nginx"));
    assert_eq!(p.status.container_statuses[0].restart_count, Some(2));

    let dep = json!({"spec":{"replicas":3},"status":{"readyReplicas":2}});
    let d: Deployment = Deployment::deserialize(&dep).unwrap();
    assert_eq!(d.spec.replicas, Some(3));
    assert_eq!(d.status.ready_replicas, Some(2));
}

#[test]
fn core_projections_tolerate_wrong_types() {
    // Wrong-typed leaves read as absent, like the old
    // pointer chains; one bad list entry does not sink it.
    let svc = json!({"metadata":{"name":"s","labels":{"app":"web","n":3}},
        "spec":{"type":"ClusterIP","clusterIP":"10.0.0.1",
                "ports":[{"port":80},{"port":"bad","protocol":7},"junk"]},
        "status":{"loadBalancer":{"ingress":[{"hostname":"lb.example"}]}}});
    let s = Service::parse(&svc);
    assert_eq!(s.metadata.label("app"), Some("web"));
    assert_eq!(s.metadata.label("n"), None);
    assert_eq!(s.spec.ports.as_ref().unwrap().len(), 3);
    assert_eq!(s.spec.ports.as_ref().unwrap()[0].port, Some(80));
    assert_eq!(s.spec.ports.as_ref().unwrap()[1].port, None);
    assert_eq!(s.status.load_balancer.ingress[0].display(), "lb.example");

    let cj = json!({"spec":{"schedule":"*/5 * * * *","suspend":true},
        "status":{"active":[{},{}],"lastScheduleTime":"2026-01-02T00:00:00Z"}});
    let c = CronJob::parse(&cj);
    assert_eq!(c.spec.schedule, Some("*/5 * * * *"));
    assert!(c.spec.suspend);
    assert_eq!(c.status.active.len(), 2);

    let ing = json!({"spec":{"ingressClassName":"nginx",
        "rules":[{"host":"a.example"},{}]}});
    let i = Ingress::parse(&ing);
    assert_eq!(i.spec.rules.as_ref().unwrap()[0].host, Some("a.example"));
    assert_eq!(i.spec.rules.as_ref().unwrap()[1].host, None);

    let cm = json!({"data":{"a":"1","b":2}});
    assert_eq!(ConfigMap::parse(&cm).data.unwrap().len(), 2);
    let job = json!({"status":{"succeeded":1,
        "conditions":[{"type":"Complete","status":"True"}]}});
    assert_eq!(Job::parse(&job).status.outcome(), Some(true));
}

#[test]
fn k9s_files_typed_and_tolerant() {
    let cfg: K9sConfigFile = crate::yaml::from_str_strict(
        "k9s:\n  refreshRate: 5\n  readOnly: true\n  ui: {skin: dracula, enableMouse: false}\n  thresholds: {cpu: {warn: 70}}\n",
    )
    .unwrap();
    let cfg = cfg.into_config();
    assert_eq!(cfg.refresh_rate, Some(5.0));
    assert_eq!(cfg.read_only, Some(true));
    assert_eq!(cfg.ui.unwrap().skin.as_deref(), Some("dracula"));
    assert!(cfg.extra.contains_key("thresholds"));

    // Bare root form, null/wrong-typed leaves ignored.
    let cfg: K9sConfigFile =
        crate::yaml::from_str_strict("refreshRate: fast\ndefaultView: pods\nui:\n  skin:\n")
            .unwrap();
    let cfg = cfg.into_config();
    assert_eq!(cfg.refresh_rate, None);
    assert_eq!(cfg.default_view.as_deref(), Some("pods"));
    assert_eq!(cfg.ui.unwrap().skin, None);

    // Present-but-null k9s: root is not consulted.
    let cfg: K9sConfigFile = crate::yaml::from_str_strict("k9s:\ndefaultView: pods\n").unwrap();
    assert_eq!(cfg.into_config().default_view, None);

    let plugins: K9sPluginsFile = crate::yaml::from_str_strict(
        "plugins:\n  dive:\n    shortCut: Shift-L\n    scopes: [containers]\n    args: [$IMAGE, 3]\n    background: true\n  empty:\n",
    )
    .unwrap();
    let entries = plugins.into_entries();
    assert_eq!(entries.len(), 2);
    let dive = &entries.iter().find(|(n, _)| n == "dive").unwrap().1;
    assert_eq!(dive.short_cut, "Shift-L");
    assert_eq!(dive.args, vec!["$IMAGE"]);
    assert!(dive.background);

    let views: K9sViewsFile = crate::yaml::from_str_strict(
        "views:\n  v1/pods:\n    columns: [NAME, AGE]\n    jumps: {shift-p: {resource: deployments}, shift-s: services}\n",
    )
    .unwrap();
    let entries = views.into_entries();
    assert_eq!(entries[0].1.columns, vec!["NAME", "AGE"]);
    let jumps = entries[0].1.jumps.as_ref().unwrap();
    assert_eq!(jumps[0].1.target(), Some("deployments"), "{jumps:?}");
    assert_eq!(jumps[1].1.target(), Some("services"));

    let hotkeys: K9sHotkeysFile = crate::yaml::from_str_strict(
        "hotKeys:\n  view-secrets: {shortCut: Shift-Y, command: secrets}\n",
    )
    .unwrap();
    assert_eq!(
        hotkeys.into_entries()[0].1.short_cut.as_deref(),
        Some("Shift-Y")
    );

    let aliases: K9sAliasesFile =
        crate::yaml::from_str_strict("aliases:\n  dp: deployments\n  bad: 3\n").unwrap();
    let entries = aliases.into_entries();
    let get = |k: &str| entries.iter().find(|(n, _)| n == k).unwrap().1.as_deref();
    assert_eq!(get("dp"), Some("deployments"));
    assert_eq!(get("bad"), None);

    let ff: K9sFastForwardsFile =
        crate::yaml::from_str_strict("- {pod: web, local: 8080, remote: 80}\n").unwrap();
    assert_eq!(ff.into_specs()[0].local, Some(8080));
    let ff: K9sFastForwardsFile = crate::yaml::from_str_strict(
        "fastForwards:\n  - {service: api, local: 9000, remote: 90}\n",
    )
    .unwrap();
    assert_eq!(ff.into_specs()[0].service.as_deref(), Some("api"));

    let kb: K9sKeybindingsFile = crate::yaml::from_str_strict(
        "views:\n  all:\n    keyBindings:\n      quit: {key: ctrl-q}\n",
    )
    .unwrap();
    assert_eq!(
        kb.views.unwrap()[0].1.key_bindings.as_ref().unwrap()[0]
            .1
            .key(),
        Some("ctrl-q")
    );

    let skin: K9sSkinFile = crate::yaml::from_str_strict(
        "k9s:\n  body: {fgColor: '#fff', bgColor: '#000'}\n  frame: {status: {errorColor: '#f00'}}\n",
    )
    .unwrap()
    ;
    let skin = skin.into_skin();
    assert_eq!(skin.body.unwrap().bg_color.as_deref(), Some("#000"));
    assert_eq!(
        skin.frame.unwrap().status.unwrap().error_color.as_deref(),
        Some("#f00")
    );
}

#[test]
fn chart_meta_and_release_round_trip() {
    let meta = ChartMeta::from_yaml(
        "apiVersion: v2\nname: app\nversion: 1.0\nappVersion: 16\nannotations: {fips: \"true\", n: 3}\ndependencies:\n  - {name: sub, version: 2.0, condition: sub.enabled, tags: [db]}\ncustom: kept\n",
    )
    .unwrap();
    assert_eq!(meta.name(), "app");
    assert_eq!(meta.version(), "1.0");
    assert_eq!(meta.app_version(), "16");
    assert_eq!(meta.annotations.get("n").map(String::as_str), Some("3"));
    assert_eq!(meta.dependencies[0].version.as_deref(), Some("2.0"));
    assert_eq!(meta.dependencies[0].tags, vec!["db"]);
    assert!(meta.extra.contains_key("custom"));
    // Non-map document: empty metadata, not an error.
    assert_eq!(
        ChartMeta::from_yaml("- just\n- a list\n").unwrap().name(),
        ""
    );
    assert!(ChartMeta::from_yaml("name: [unclosed\n").is_err());

    let stored = json!({"name":"rel","namespace":"ns","version":2,
        "info":{"status":"deployed","last_deployed":"2026-01-02T00:00:00Z","notes":"hi"},
        "chart":{"metadata":{"name":"app","version":"1.0"},"values":{"a":1},"templates":[]},
        "config":{"b":2},"manifest":"---\n","hooks":[{"name":"h","kind":"Job","path":"templates/h.yaml","manifest":"x","events":["pre-delete"],"weight":-5}]});
    let mut release = HelmRelease::parse(&stored);
    assert_eq!(release.name(), "rel");
    assert_eq!(release.version(), 2);
    assert_eq!(release.status(), "deployed");
    assert_eq!(release.hooks()[0].events, vec!["pre-delete"]);
    assert_eq!(release.chart_metadata().unwrap().name(), "app");
    release.set_status("superseded");
    let back = serde_json::to_value(&release).unwrap();
    assert_eq!(back["info"]["status"], "superseded");
    // Upstream-format read: notes from info.notes,
    // templates typed with base64 data.
    assert_eq!(release.notes(), "hi");
    let upstream = json!({"name":"rel","namespace":"ns","version":1,
        "info":{"status":"deployed","notes":"upstream notes"},
        "chart":{"metadata":{"name":"app","version":"1.0"},
                 "templates":[{"name":"templates/cm.yaml","data":"a2luZDogQ29uZmlnTWFw"}]},
        "manifest":"kind: ConfigMap\n"});
    let release = HelmRelease::parse(&upstream);
    assert_eq!(release.notes(), "upstream notes");
    assert_eq!(release.manifest(), "kind: ConfigMap\n");
    let templates = release.chart.as_ref().unwrap().templates.as_ref().unwrap();
    assert_eq!(templates[0].name.as_deref(), Some("templates/cm.yaml"));
    assert_eq!(
        String::from_utf8(crate::helm::b64_decode(
            templates[0].data.as_deref().unwrap()
        ))
        .unwrap(),
        "kind: ConfigMap"
    );
    let back = serde_json::to_value(&release).unwrap();
    assert_eq!(back["chart"]["templates"][0]["name"], "templates/cm.yaml");
    assert_eq!(back["info"]["notes"], "upstream notes");
    // Unknown real-Helm fields survive the round-trip.
    let release = HelmRelease::parse(&stored);
    let back = serde_json::to_value(&release).unwrap();
    assert_eq!(back["info"]["notes"], "hi");
    assert_eq!(back["chart"]["templates"], json!([]));
    assert_eq!(back["config"], json!({"b": 2}));
    assert_eq!(back["hooks"][0]["weight"], -5);
}

#[test]
fn krew_and_repo_files() {
    let plugin: KrewPlugin = crate::yaml::from_str(
        "apiVersion: krew.googlecontainertools.github.com/v1alpha2\nkind: Plugin\nmetadata: {name: ctx}\nspec:\n  version: v1.0.0\n  shortDescription: switch contexts\n  platforms:\n    - uri: https://example.com/ctx.tar.gz\n      sha256: abc\n      bin: kubectl-ctx\n      selector: {matchLabels: {os: linux, arch: amd64}}\n",
    )
    .unwrap();
    assert_eq!(plugin.name(), "ctx");
    assert_eq!(plugin.version(), "v1.0.0");
    assert_eq!(
        plugin.spec.platforms[0]
            .selector
            .as_ref()
            .unwrap()
            .match_labels
            .get("os")
            .and_then(|v| v.as_deref()),
        Some("linux")
    );
    let mut receipt: KrewReceipt = plugin;
    receipt.set_source_index("default");
    let text = crate::yaml::to_string(&receipt).unwrap();
    let back: KrewReceipt = crate::yaml::from_str(&text).unwrap();
    assert_eq!(back.source_index(), Some("default"));
    assert_eq!(back.spec.platforms[0].bin.as_deref(), Some("kubectl-ctx"));

    let repos: HelmRepositoriesFile =
        crate::yaml::from_str("apiVersion: \"\"\nrepositories: null\n").unwrap();
    assert!(repos.repositories.is_empty());
    let index: HelmIndex = crate::yaml::from_str(
        "entries:\n  app:\n    - {name: app, version: 1.0.0, appVersion: 16, urls: [https://example.com/app.tgz], digest: abc}\n",
    )
    .unwrap();
    let entry = &index.entries["app"][0];
    assert_eq!(entry.version.as_deref(), Some("1.0.0"));
    assert_eq!(entry.app_version.as_deref(), Some("16"));
    assert_eq!(entry.urls, vec!["https://example.com/app.tgz"]);
}

#[test]
fn batch3_typed_envelopes_and_presence() {
    // OCI token: present non-string token must not fall
    // through to access_token (old get().or_else() chain).
    let tok = OciTokenResponse::parse(&json!({"token": 7, "access_token": "abc"}));
    assert_eq!(tok.bearer(), None);
    assert!(tok.has_any());
    let tok = OciTokenResponse::parse(&json!({"access_token": "abc"}));
    assert_eq!(tok.bearer(), Some("abc"));

    // Agent args + MCP envelope keep verbatim presence.
    let args_doc = json!({"raw": true, "tail": 5, "replicas": null});
    let args = AgentToolArgs::parse(&args_doc);
    assert_eq!(args.raw, Some(true));
    assert_eq!(args.tail, Some(5));
    assert_eq!(args.replicas, Some(Value::Null));
    let req_doc = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let req = McpRequest::parse(&req_doc);
    assert_eq!(req.method.as_ref().and_then(Value::as_str), Some("ping"));
    assert!(req.params.is_none());

    // Kubeconfig sections + entry names.
    let kc = Kubeconfig::parse(&json!({
        "current-context": "prod",
        "contexts": [{"name": "prod", "context": {"cluster": "c", "user": "u", "namespace": "ns"}}],
        "clusters": [{"name": "c"}], "users": [{"name": "u"}],
        "preferences": {"colors": true}
    }));
    assert_eq!(kc.current_context.as_deref(), Some("prod"));
    assert_eq!(kc.entry_names("contexts"), vec![Some("prod")]);
    assert_eq!(
        kc.contexts[0]
            .context
            .as_ref()
            .unwrap()
            .namespace
            .as_deref(),
        Some("ns")
    );
    assert!(kc.preferences.is_some());

    // Docker auths keep unknown fields (entries key-sorted;
    // scheme-keyed priority is resolved by the caller).
    let docker = DockerConfig::parse(&json!({"auths": {
        "https://b.example.com": {"auth": "Yg==", "email": "x@y"},
        "a.example.com": {"auth": "YQ=="}
    }}));
    let auths = docker.auths.unwrap();
    assert_eq!(auths.len(), 2);
    let scheme = auths
        .iter()
        .find(|(k, _)| k.starts_with("https://"))
        .unwrap();
    assert_eq!(scheme.1.auth.as_deref(), Some("Yg=="));
    assert!(scheme.1.extra.contains_key("email"));

    // Pod volumes/owners/qos for drain + field selectors.
    let pod_doc = json!({
        "metadata": {"ownerReferences": [{"kind": "DaemonSet", "controller": true}],
                     "annotations": {"kubernetes.io/config.mirror": "x"}},
        "spec": {"restartPolicy": "Always", "volumes": [{"name": "v", "emptyDir": {}}]},
        "status": {"phase": "Running", "qosClass": "Burstable"}
    });
    let pod = Pod::parse(&pod_doc);
    assert_eq!(pod.spec.restart_policy, Some("Always"));
    assert!(pod.spec.volumes.as_ref().unwrap()[0].empty_dir.is_some());
    assert!(pod.metadata.owner_references.as_ref().unwrap()[0].controller);
    assert_eq!(pod.status.qos_class, Some("Burstable"));

    // Service selector double-presence: absent vs null vs map.
    assert!(Service::parse(&json!({"spec": {}})).spec.selector.is_none());
    assert_eq!(
        Service::parse(&json!({"spec": {"selector": null}}))
            .spec
            .selector,
        Some(None)
    );
    let svc_doc = json!({"spec": {"selector": {"app": "web", "n": 3}}});
    let svc = Service::parse(&svc_doc);
    let map = svc.spec.selector.unwrap().unwrap();
    assert_eq!(map.get("app"), Some(&Some("web")));
    assert_eq!(map.get("n"), Some(&None));

    // Chart.lock / plugin.yaml / Artifact Hub / OCI manifest.
    let lock: ChartLock = from_yaml_lenient(
        "dependencies:\n  - {name: redis, version: 1.2.3, repository: https://charts.example.com}\ndigest: sha256:abc\n",
    )
    .unwrap();
    assert_eq!(lock.digest.as_deref(), Some("sha256:abc"));
    assert_eq!(
        lock.dependencies.unwrap()[0].version.as_deref(),
        Some("1.2.3")
    );
    let plugin: HelmPluginYaml = from_yaml_lenient(
        "name: diff\nversion: 1.0\ncommand: diff.sh\nhooks: {install: install.sh}\nplatformCommand:\n  - {os: linux, arch: amd64, command: diff-linux}\n",
    )
    .unwrap();
    assert_eq!(plugin.name, "diff");
    assert_eq!(plugin.hooks.unwrap().install.as_deref(), Some("install.sh"));
    assert_eq!(plugin.platform_command.unwrap()[0].os, "linux");
    let hub = ArtifactHubSearch::parse(&json!({"packages": [
        {"name": "app", "version": "1.0", "repository": {"name": "repo"}}
    ]}));
    assert_eq!(hub.packages.unwrap()[0].name.as_deref(), Some("app"));
    let manifest = OciManifest::parse(&json!({"layers": [
        {"mediaType": "application/vnd.cncf.helm.chart.content.v1.tar+gzip",
         "digest": "sha256:abc", "size": 42}
    ]}));
    assert_eq!(manifest.layers.unwrap()[0].size, Some(42));
}
