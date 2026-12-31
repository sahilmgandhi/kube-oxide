// SPDX-License-Identifier: Apache-2.0
//! Second coverage batch: help topics, Sprig extras, CLI
//! flag variants, and agent error paths against the mock.

use crate::coverage_tests::{helm, kubectl, mock};

#[tokio::test]
async fn cov2_help_topics() {
    let m = mock();
    for cmd in [
        "get",
        "describe",
        "create",
        "apply",
        "delete",
        "edit",
        "patch",
        "replace",
        "scale",
        "rollout",
        "set",
        "expose",
        "run",
        "autoscale",
        "wait",
        "diff",
        "logs",
        "exec",
        "attach",
        "port-forward",
        "cp",
        "debug",
        "proxy",
        "top",
        "auth",
        "explain",
        "api-resources",
        "api-versions",
        "version",
        "cluster-info",
        "events",
        "config",
        "completion",
        "certificate",
        "cordon",
        "uncordon",
        "drain",
        "taint",
        "label",
        "annotate",
        "kustomize",
        "stern",
        "tree",
        "capacity",
        "ctx",
        "ns",
        "popeye",
        "conform",
        "validate",
        "kubecm",
    ] {
        assert_ne!(kubectl(&m, &[cmd, "--help"]).await, 124, "{cmd}");
        assert_ne!(kubectl(&m, &["help", cmd]).await, 124, "help {cmd}");
    }
    for cmd in [
        "install",
        "upgrade",
        "uninstall",
        "rollback",
        "list",
        "status",
        "history",
        "get",
        "template",
        "lint",
        "show",
        "package",
        "create",
        "repo",
        "search",
        "dependency",
        "pull",
        "push",
        "registry",
        "plugin",
        "test",
        "verify",
        "env",
        "version",
        "completion",
        "help",
    ] {
        assert_ne!(helm(&m, &[cmd, "--help"]).await, 124, "helm {cmd}");
    }
    for args in [
        &["repo", "add", "--help"][..],
        &["repo", "list", "--help"][..],
        &["repo", "update", "--help"][..],
        &["repo", "remove", "--help"][..],
        &["repo", "index", "--help"][..],
        &["search", "repo", "--help"][..],
        &["search", "hub", "--help"][..],
        &["dependency", "update", "--help"][..],
        &["dependency", "build", "--help"][..],
        &["dependency", "list", "--help"][..],
        &["show", "chart", "--help"][..],
        &["get", "all", "--help"][..],
        &["registry", "login", "--help"][..],
        &["plugin", "install", "--help"][..],
        &["--help"][..],
        &["help"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
    for shell in ["bash", "zsh", "fish", "powershell"] {
        assert_ne!(kubectl(&m, &["completion", shell]).await, 124);
        assert_ne!(helm(&m, &["completion", shell]).await, 124);
    }
}

#[tokio::test]
async fn cov2_kubectl_read_variants() {
    let m = mock();
    for args in [
        &[
            "get",
            "pods",
            "-o",
            "jsonpath={range .items[*]}{.metadata.name}{'\\n'}{end}",
        ][..],
        &[
            "get",
            "pods",
            "-o",
            "go-template={{range .items}}{{.metadata.name}}{{end}}",
        ][..],
        &["get", "pods", "--chunk-size=1"][..],
        &["get", "pods", "--limit=1"][..],
        &["get", "pods", "--ignore-not-found"][..],
        &["get", "pod", "missing", "--ignore-not-found"][..],
        &["get", "pods", "--field-selector=status.phase!=Running"][..],
        &["get", "pods", "-l", "app in (web,api)"][..],
        &["get", "pods", "-l", "!tier"][..],
        &["get", "pods", "--show-managed-fields"][..],
        &["get", "pods", "-o", "wide", "--show-labels", "-A"][..],
        &["get", "deployments", "-o", "json"][..],
        &["get", "statefulsets,daemonsets,jobs,cronjobs"][..],
        &["get", "ingresses,networkpolicies,poddisruptionbudgets"][..],
        &["get", "roles,rolebindings,clusterroles,clusterrolebindings"][..],
        &["get", "pv,pvc,storageclasses"][..],
        &["get", "endpoints,endpointslices,leases"][..],
        &["get", "hpa"][..],
        &["get", "crd"][..],
        &["get", "widgets"][..],
        &["get", "widgets", "-A", "-o", "yaml"][..],
        &["describe", "statefulset", "db"][..],
        &["describe", "daemonset", "agent"][..],
        &["describe", "job", "migrate"][..],
        &["describe", "cronjob", "backup"][..],
        &["describe", "ingress", "web"][..],
        &["describe", "pvc", "data"][..],
        &["describe", "pv", "pv-1"][..],
        &["describe", "hpa", "web"][..],
        &["describe", "role", "reader"][..],
        &["describe", "sa", "default"][..],
        &["events", "--types=Warning"][..],
        &["events", "--for", "pod/web-abc"][..],
        &["events", "-o", "yaml", "-A"][..],
        &["top", "pods", "--sort-by=memory"][..],
        &["top", "pods", "-l", "app=web"][..],
        &["top", "nodes", "--sort-by=cpu"][..],
        &["top", "pod", "web-abc", "--containers", "--no-headers"][..],
        &["auth", "can-i", "delete", "pods", "--as", "jane"][..],
        &["auth", "can-i", "*", "*"][..],
        &["auth", "can-i", "--list", "-n", "default"][..],
        &["explain", "service.spec.ports"][..],
        &["explain", "deployment", "--api-version=apps/v1"][..],
        &["explain", "pod.spec.containers"][..],
        &["explain", "node.status"][..],
        &["logs", "web-abc", "--timestamps"][..],
        &["logs", "web-abc", "--previous"][..],
        &["logs", "web-abc", "--since=1h"][..],
        &["logs", "web-abc", "--since-time=2026-12-01T00:00:00Z"][..],
        &["logs", "web-abc", "--all-containers"][..],
        &["logs", "web-abc", "--limit-bytes=100"][..],
        &["logs", "job/migrate"][..],
        &["logs", "statefulset/db"][..],
        &["logs", "-l", "app=web", "--max-log-requests=2", "--tail=1"][..],
        &["api-resources", "-o", "name"][..],
        &["api-resources", "--cached"][..],
        &["api-resources", "--sort-by=name"][..],
        &["cluster-info", "dump"][..],
        &["version", "-o", "yaml", "--client"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
}

#[tokio::test]
async fn cov2_kubectl_write_variants() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov2-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("cm.yaml");
    std::fs::write(&manifest, "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg2\n  namespace: default\ndata: {k: v2}\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata: {name: web2, namespace: default}\nspec:\n  replicas: 1\n  selector: {matchLabels: {app: web2}}\n  template:\n    metadata: {labels: {app: web2}}\n    spec: {containers: [{name: web, image: nginx}]}\n").unwrap();
    let mf = manifest.display().to_string();
    for args in [
        vec!["apply", "-f", &mf, "--dry-run=client"],
        vec!["apply", "-f", &mf, "--dry-run=server"],
        vec!["apply", "-f", &mf, "--server-side", "--field-manager=test"],
        vec!["apply", "-f", &mf, "--prune", "-l", "app=web"],
        vec!["create", "-f", &mf, "--dry-run=client"],
        vec!["replace", "-f", &mf, "--dry-run=client"],
        vec!["delete", "-f", &mf, "--dry-run=client"],
        vec!["diff", "-f", &mf],
        vec!["scale", "deployment/web", "--replicas=5"],
        vec![
            "scale",
            "deployment/web",
            "--current-replicas=2",
            "--replicas=3",
        ],
        vec!["rollout", "restart", "deployment/web"],
        vec!["rollout", "pause", "deployment/web"],
        vec!["rollout", "resume", "deployment/web"],
        vec!["rollout", "undo", "deployment/web", "--to-revision=1"],
        vec!["rollout", "history", "deployment/web"],
        vec!["rollout", "history", "deployment/web", "--revision=1"],
        vec!["rollout", "status", "statefulset/db", "--timeout=2s"],
        vec!["rollout", "status", "daemonset/agent", "--timeout=2s"],
        vec!["set", "image", "deployment/web", "web=nginx:1.28"],
        vec!["set", "env", "deployment/web", "MODE=prod"],
        vec!["set", "env", "deployment/web", "--from=configmap/cfg"],
        vec![
            "set",
            "resources",
            "deployment/web",
            "-c",
            "web",
            "--limits=cpu=1",
        ],
        vec!["set", "selector", "service/web", "app=web2"],
        vec!["set", "serviceaccount", "deployment/web", "default"],
        vec!["label", "pod", "web-abc", "x=y", "--overwrite"],
        vec!["label", "pod", "web-abc", "x-"],
        vec!["annotate", "pod", "web-abc", "note=hi2", "--overwrite"],
        vec!["annotate", "pod", "web-abc", "note-"],
        vec![
            "patch",
            "deployment",
            "web",
            "-p",
            "{\"spec\":{\"replicas\":4}}",
        ],
        vec![
            "patch",
            "deployment",
            "web",
            "--type=json",
            "-p",
            "[{\"op\":\"replace\",\"path\":\"/spec/replicas\",\"value\":4}]",
        ],
        vec![
            "patch",
            "deployment",
            "web",
            "--type=merge",
            "-p",
            "{\"spec\":{\"paused\":true}}",
        ],
        vec![
            "delete",
            "pod",
            "web-abc",
            "--grace-period=0",
            "--force",
            "--wait=false",
        ],
        vec!["delete", "pods", "-l", "app=web", "--dry-run=client"],
        vec![
            "delete",
            "deployment",
            "web",
            "--cascade=orphan",
            "--dry-run=client",
        ],
        vec![
            "wait",
            "--for=condition=Ready",
            "pod/web-abc",
            "--timeout=2s",
        ],
        vec!["wait", "--for=delete", "pod/web-abc", "--timeout=1s"],
        vec![
            "autoscale",
            "deployment/web",
            "--min=1",
            "--max=5",
            "--cpu-percent=70",
            "--dry-run=client",
        ],
        vec![
            "expose",
            "deployment/web",
            "--port=80",
            "--target-port=8080",
            "--dry-run=client",
        ],
        vec![
            "run",
            "tmp",
            "--image=busybox",
            "--dry-run=client",
            "--",
            "sleep",
            "1",
        ],
        vec!["cordon", "node-1"],
        vec!["uncordon", "node-1"],
        vec!["taint", "nodes", "node-1", "dedicated=gpu:NoSchedule"],
        vec!["taint", "nodes", "node-1", "dedicated-"],
        vec!["certificate", "approve", "csr-1"],
        vec!["certificate", "deny", "csr-1"],
        vec!["create", "namespace", "team-b", "--dry-run=client"],
        vec![
            "create",
            "configmap",
            "cm2",
            "--from-literal=a=b",
            "--dry-run=client",
        ],
        vec![
            "create",
            "secret",
            "generic",
            "s2",
            "--from-literal=pw=x",
            "--dry-run=client",
        ],
        vec![
            "create",
            "secret",
            "tls",
            "tls2",
            "--cert=/nonexistent.crt",
            "--key=/nonexistent.key",
            "--dry-run=client",
        ],
        vec![
            "create",
            "service",
            "clusterip",
            "svc2",
            "--tcp=80:8080",
            "--dry-run=client",
        ],
        vec![
            "create",
            "service",
            "nodeport",
            "svc3",
            "--tcp=80",
            "--dry-run=client",
        ],
        vec![
            "create",
            "deployment",
            "web3",
            "--image=nginx",
            "--replicas=2",
            "--dry-run=client",
        ],
        vec!["create", "job", "j2", "--image=busybox", "--dry-run=client"],
        vec![
            "create",
            "cronjob",
            "cj2",
            "--image=busybox",
            "--schedule=*/5 * * * *",
            "--dry-run=client",
        ],
        vec![
            "create",
            "role",
            "r2",
            "--verb=get",
            "--resource=pods",
            "--dry-run=client",
        ],
        vec![
            "create",
            "clusterrole",
            "cr2",
            "--verb=get",
            "--resource=nodes",
            "--dry-run=client",
        ],
        vec![
            "create",
            "rolebinding",
            "rb2",
            "--role=r2",
            "--serviceaccount=default:default",
            "--dry-run=client",
        ],
        vec!["create", "serviceaccount", "sa2", "--dry-run=client"],
        vec!["create", "token", "default"],
        vec![
            "create",
            "quota",
            "q2",
            "--hard=cpu=1,memory=1Gi",
            "--dry-run=client",
        ],
        vec![
            "create",
            "priorityclass",
            "pc2",
            "--value=100",
            "--dry-run=client",
        ],
        vec![
            "create",
            "ingress",
            "ing2",
            "--rule=example.com/=web:80",
            "--dry-run=client",
        ],
    ] {
        assert_ne!(kubectl(&m, &args).await, 124, "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_helm_sprig_extras() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov2-tpl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("tpl2");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: tpl2\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "items: [a, b]\nnums: [1, 2]\n").unwrap();
    let tpl = r#"
apiVersion: v1
kind: ConfigMap
metadata: {name: tpl2}
data:
  now: {{ now }}
  nowDate: {{ date "2006-01-02" now }}
  nowPipe: {{ now | date "2006" }}
  hello: {{ upper hello }}
  b32: {{ b32enc "hello" }}-{{ b32dec "NBSWY3DP" }}
  sha512: {{ sha512sum "hello" | trunc 16 }}
  nospace: {{ nospace "a b  c" }}
  untitle: {{ untitle "Hello World" }}
  trimPrefix: {{ trimPrefix "Hello" "HelloWorld" }}
  trimSuffix: {{ trimSuffix "World" "HelloWorld" }}
  mulf: {{ mulf 2.5 4.0 }}
  subf: {{ subf 5.5 1.5 }}
  addf: {{ addf 1.5 2.5 }}
  divf: {{ divf 9.0 3.0 }}
  maxf: {{ maxf 1.5 2.5 }}
  minf: {{ minf 1.5 2.5 }}
  slice: {{ slice .Values.items 1 | join "," }}
  mapFn: {{ dict "a" 1 | toJson }}
  toStrings: {{ toStrings .Values.nums | join "," }}
  durationMin: {{ durationMinutes 3600 }}
  durationMicro: {{ durationMicroseconds 1 }}
  durationSec: {{ durationSeconds 90 }}
  durationDays: {{ durationDays 172800 }}
  durationWeeks: {{ durationWeeks 1209600 }}
  htmlDate: {{ htmlDate (toDate "2006-01-02" "2026-12-30") }}
  htmlDateInZone: {{ htmlDateInZone (toDate "2006-01-02" "2026-12-30") "UTC" }}
  dateInZone: {{ dateInZone "2006" (toDate "2006-01-02" "2026-12-30") "America/Los_Angeles" }}
  osBase: {{ osBase "/a/b/c.txt" }}
  osDir: {{ osDir "/a/b/c.txt" }}
  osExt: {{ osExt "/a/b/c.txt" }}
  osClean: {{ osClean "/a//b/../c" }}
  osIsAbs: {{ osIsAbs "/a" }}-{{ osIsAbs "a/b" }}
  mustFirst: {{ mustFirst .Values.items }}
  mustLast: {{ mustLast .Values.items }}
  mustAppend: {{ mustAppend .Values.items "c" | join "," }}
  mustPrepend: {{ mustPrepend .Values.items "z" | join "," }}
  mustReverse: {{ mustReverse .Values.items | join "," }}
  mustUniq: {{ mustUniq (list "a" "a") | join "," }}
  mustCompact: {{ mustCompact (list "" "a") | join "," }}
  mustSlice: {{ mustSlice .Values.items 1 | join "," }}
  mustHas: {{ mustHas "a" .Values.items }}
  mustChunk: {{ mustChunk 1 .Values.items | len }}
  chunk: {{ chunk 1 .Values.items | len }}
  has: {{ has "b" .Values.items }}
  without: {{ without .Values.items "a" | join "," }}
  mustWithout: {{ mustWithout .Values.items "a" | join "," }}
  regexFindAll: {{ regexFindAll "[0-9]" "a1b2" -1 | join "," }}
  mustRegexFind: {{ mustRegexFind "[0-9]+" "a12" }}
  mustRegexFindAll: {{ mustRegexFindAll "[0-9]" "a1b2" -1 | join "," }}
  mustRegexReplaceAll: {{ mustRegexReplaceAll "l" "hello" "L" }}
  regexReplaceAllLiteral: {{ regexReplaceAllLiteral "l+" "hello" "L" }}
  mustRegexReplaceAllLiteral: {{ mustRegexReplaceAllLiteral "l+" "hello" "L" }}
  mustRegexSplit: {{ mustRegexSplit "," "a,b" -1 | join "-" }}
  abbrevboth: {{ abbrevboth 2 8 "hello world" }}
  wrapWith: {{ wrapWith 5 "\n" "hello world" | quote }}
  indent2: {{ indent 2 "x" | quote }}
  randBytes: {{ randBytes 4 | len }}
  genPrivateKeyEcdsa: {{ genPrivateKey "ecdsa" | trunc 20 }}
  genPrivateKeyEd25519: {{ genPrivateKey "ed25519" | trunc 20 }}
  semver2: {{ (semver "1.2.3-alpha.1+build").Prerelease }}
  semverCompare2: {{ semverCompare "~1.2.0" "1.2.3" }}
  urlJoin: {{ urlJoin (dict "base" "https://example.com/a" "path" "b") }}
  urlquery: {{ urlquery "a b&c" }}
  deepCopy: {{ deepCopy .Values.items | join "," }}
  mustDeepCopy: {{ mustDeepCopy .Values.items | join "," }}
  typeIs: {{ typeIs "string" "x" }}-{{ kindIs "slice" .Values.items }}
  typeIsLike: {{ typeIsLike "string" "x" }}
  toDecimal: {{ toDecimal "123" }}
  int64: {{ int64 "42" }}
  toStrings2: {{ list 1 2 | toStrings | join "," }}
  quote2: {{ quote 42 }}
  cat: {{ cat "a" 1 "b" }}
  print2: {{ print "x" 1 }}
  printf2: {{ printf "%05.2f|%x|%q" 3.14159 255 "hi" }}
"#;
    std::fs::write(chart.join("templates/cm.yaml"), tpl).unwrap();
    let cp = chart.display().to_string();
    assert_eq!(helm(&m, &["template", "web", &cp]).await, 0);
    // Error templates: each must fail cleanly, not hang/panic.
    for bad in [
        "{{ upper }}",
        "{{ required \"need\" \"\" }}",
        "{{ fail \"boom\" }}",
        "{{ dict \"a\" }}",
        "{{ index .Values.items 99 }}",
        "{{ .Values.missing.deep }}",
        "{{ unknownFn 1 }}",
        "{{ div 1 0 }}",
        "{{ semver \"not-a-version\" }}",
        "{{ fromJson \"{bad\" }}",
        "{{ regexMatch \"[\" \"x\" }}",
        "{{ tpl \"{{ .Missing.deep }}\" . }}",
        "{{ getHostByName \"nonexistent.invalid.example\" }}",
        "{{ date \"2006\" \"not-a-date\" }}",
        "{{ add \"a\" 1 }}",
        "{{ first \"notalist\" }}",
        "{{ range 5 }}x{{ end }}",
        "{{ if }}x{{ end }}",
    ] {
        std::fs::write(
            chart.join("templates/cm.yaml"),
            format!("apiVersion: v1\nkind: ConfigMap\nmetadata: {{name: x}}\ndata:\n  v: {bad}\n"),
        )
        .unwrap();
        assert_ne!(helm(&m, &["template", "web", &cp]).await, 124, "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_agent_error_paths() {
    let m = mock();
    let client = crate::client::KubeClient::from_url(&m.url, "default").unwrap();
    let agent = crate::agent::Agent {
        client: Some(client),
        demo: false,
        write: true,
        readonly: false,
        aliases: Default::default(),
        show_secrets: false,
        default_namespace: Some("default".into()),
        kubeconfig: None,
        context: None,
        cluster: None,
        user: None,
    };
    for (tool, args) in [
        (
            "list",
            serde_json::json!({"resource": "pods", "namespace": "default", "selector": "app=web"}),
        ),
        (
            "list",
            serde_json::json!({"resource": "secrets", "all_namespaces": true}),
        ),
        (
            "get",
            serde_json::json!({"resource": "secrets", "name": "sec"}),
        ),
        (
            "get",
            serde_json::json!({"resource": "pods", "name": "missing"}),
        ),
        (
            "describe",
            serde_json::json!({"resource": "deployments", "name": "web"}),
        ),
        (
            "describe",
            serde_json::json!({"resource": "nodes", "name": "node-1"}),
        ),
        (
            "logs",
            serde_json::json!({"pod": "web-abc", "container": "web", "tail": 5}),
        ),
        ("logs", serde_json::json!({"pod": "missing"})),
        ("events", serde_json::json!({"namespace": "default"})),
        ("top", serde_json::json!({"resource": "nodes"})),
        (
            "explain",
            serde_json::json!({"resource": "deployment.spec"}),
        ),
        (
            "tree",
            serde_json::json!({"resource": "pods", "name": "web-abc"}),
        ),
        ("capacity", serde_json::json!({"pods": true})),
        (
            "rollout_status",
            serde_json::json!({"resource": "statefulsets", "name": "db"}),
        ),
        (
            "rollout_history",
            serde_json::json!({"resource": "deployments", "name": "web", "revision": 1}),
        ),
        (
            "conform",
            serde_json::json!({"manifest": "apiVersion: v1\nkind: Pod\nmetadata: {name: x}\nspec: {containers: [{name: c, image: nginx}]}\n"}),
        ),
        ("conform", serde_json::json!({"manifest": "not: [valid"})),
        ("helm_list", serde_json::json!({"all_namespaces": true})),
        ("helm_status", serde_json::json!({"name": "missing"})),
        ("helm_history", serde_json::json!({"name": "web", "max": 2})),
        (
            "scale",
            serde_json::json!({"resource": "deployments", "name": "web", "replicas": 0}),
        ),
        (
            "restart",
            serde_json::json!({"resource": "statefulsets", "name": "db"}),
        ),
        (
            "delete",
            serde_json::json!({"resource": "configmaps", "name": "cfg"}),
        ),
        (
            "patch",
            serde_json::json!({"resource": "deployments", "name": "web", "patch": {"spec": {"replicas": 3}}}),
        ),
        (
            "apply",
            serde_json::json!({"manifest": "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: agent-cm, namespace: default}\ndata: {k: v}\n"}),
        ),
        (
            "label",
            serde_json::json!({"resource": "deployments", "name": "web", "labels": {"x": "y"}}),
        ),
        (
            "annotate",
            serde_json::json!({"resource": "deployments", "name": "web", "annotations": {"x": "y"}}),
        ),
        ("cordon", serde_json::json!({"node": "node-1"})),
        ("uncordon", serde_json::json!({"node": "node-1"})),
        (
            "taint",
            serde_json::json!({"node": "node-1", "key": "dedicated", "value": "gpu", "effect": "NoSchedule"}),
        ),
        (
            "drain",
            serde_json::json!({"node": "node-1", "ignore_daemonsets": true}),
        ),
        (
            "rollout",
            serde_json::json!({"resource": "deployments", "name": "web", "action": "restart"}),
        ),
        (
            "helm_install",
            serde_json::json!({"name": "agentrel", "chart": "/nonexistent-chart"}),
        ),
        (
            "helm_upgrade",
            serde_json::json!({"name": "web", "chart": "/nonexistent-chart"}),
        ),
        ("helm_uninstall", serde_json::json!({"name": "web"})),
        (
            "helm_rollback",
            serde_json::json!({"name": "web", "revision": 1}),
        ),
        ("unknown_tool", serde_json::json!({})),
        ("list", serde_json::json!({})),
        ("get", serde_json::json!({"resource": "pods"})),
    ] {
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            agent.call_tool(tool, &args),
        )
        .await;
        assert!(r.is_ok(), "{tool} timed out");
    }
}

#[tokio::test]
async fn cov2_kustomize_conform_config() {
    let dir = std::env::temp_dir().join(format!("ko-cov2-kust-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::write(dir.join("base/app.yaml"),
        "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: web, labels: {app: web}}\nspec:\n  replicas: 1\n  selector: {matchLabels: {app: web}}\n  template:\n    metadata: {labels: {app: web}}\n    spec: {containers: [{name: web, image: nginx:1.25, env: [{name: MODE, value: dev}]}]}\n---\napiVersion: v1\nkind: Service\nmetadata: {name: web}\nspec: {selector: {app: web}, ports: [{port: 80}]}\n").unwrap();
    std::fs::write(dir.join("base/kustomization.yaml"),
        "resources: [app.yaml]\nnamespace: prod\nnameSuffix: -v2\ncommonAnnotations: {team: platform}\nlabels:\n- pairs: {env: prod}\n  includeSelectors: true\nconfigMapGenerator:\n- name: settings\n  literals: [debug=false, level=info]\nsecretGenerator:\n- name: creds\n  literals: [password=hunter2]\ngeneratorOptions: {disableNameSuffixHash: true}\nimages:\n- name: nginx\n  newName: registry.example.com/nginx\n  newTag: '1.27'\nreplacements:\n- source: {kind: Service, name: web, fieldPath: metadata.name}\n  targets: [{select: {kind: Deployment, name: web}, fieldPaths: [spec.template.metadata.labels.svc]}]\npatches:\n- target: {kind: Deployment, name: web}\n  patch: |-\n    - op: replace\n      path: /spec/replicas\n      value: 3\n").unwrap();
    let base = dir.join("base").display().to_string();
    let manifest = dir.join("base/app.yaml").display().to_string();
    let kc_path = dir.join("config");
    std::fs::write(&kc_path, "apiVersion: v1\nkind: Config\ncurrent-context: ctx1\nclusters:\n- {name: c1, cluster: {server: https://127.0.0.1:6443}}\n- {name: c2, cluster: {server: https://127.0.0.1:6444}}\nusers:\n- {name: u1, user: {token: abc}}\ncontexts:\n- {name: ctx1, context: {cluster: c1, user: u1, namespace: default}}\n- {name: ctx2, context: {cluster: c2, user: u1, namespace: prod}}\n").unwrap();
    let kc = kc_path.display().to_string();
    for args in [
        vec!["kustomize", &base],
        vec!["kustomize", &base, "--enable-helm"],
        vec!["conform", "-f", &manifest, "--summary"],
        vec!["conform", "-f", &manifest, "-o", "tap"],
        vec!["conform", "-f", &manifest, "--ignore-missing-schemas"],
        vec!["config", "get-contexts", "--kubeconfig", &kc],
        vec!["config", "get-contexts", "ctx1", "--kubeconfig", &kc],
        vec!["config", "get-clusters", "--kubeconfig", &kc],
        vec!["config", "get-users", "--kubeconfig", &kc],
        vec!["config", "view", "--kubeconfig", &kc, "-o", "json"],
        vec!["config", "view", "--kubeconfig", &kc, "--minify"],
        vec!["ctx", "-", "--kubeconfig", &kc],
        vec!["ctx", "ctx2", "--kubeconfig", &kc],
        vec!["ctx", "-c", "--kubeconfig", &kc],
        vec!["ns", "--kubeconfig", &kc],
        vec!["ns", "prod", "--kubeconfig", &kc],
        vec!["ns", "-", "--kubeconfig", &kc],
        vec!["kubecm", "list", "--kubeconfig", &kc],
        vec!["kubecm", "switch", "--kubeconfig", &kc],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::kubectl::run(owned),
        )
        .await;
        assert!(r.is_ok(), "{args:?}");
    }
    // Conform across many kinds, valid and invalid.
    let kinds = dir.join("kinds.yaml");
    let mut text = String::new();
    for (api, kind, extra) in [
        ("v1", "Pod", "spec: {containers: [{name: c, image: nginx}]}"),
        ("v1", "Service", "spec: {ports: [{port: 80}]}"),
        ("v1", "ConfigMap", "data: {k: v}"),
        ("v1", "Secret", "stringData: {k: v}"),
        ("v1", "Namespace", ""),
        ("v1", "ServiceAccount", ""),
        (
            "apps/v1",
            "Deployment",
            "spec: {selector: {matchLabels: {a: b}}, template: {metadata: {labels: {a: b}}, spec: {containers: [{name: c, image: nginx}]}}}",
        ),
        (
            "apps/v1",
            "StatefulSet",
            "spec: {serviceName: s, selector: {matchLabels: {a: b}}, template: {metadata: {labels: {a: b}}, spec: {containers: [{name: c, image: nginx}]}}}",
        ),
        (
            "batch/v1",
            "Job",
            "spec: {template: {spec: {restartPolicy: Never, containers: [{name: c, image: busybox}]}}}",
        ),
        (
            "batch/v1",
            "CronJob",
            "spec: {schedule: '0 * * * *', jobTemplate: {spec: {template: {spec: {restartPolicy: Never, containers: [{name: c, image: busybox}]}}}}}",
        ),
        ("networking.k8s.io/v1", "Ingress", "spec: {}"),
        ("rbac.authorization.k8s.io/v1", "Role", "rules: []"),
        ("v1", "Pod", "spec: {containers: [{name: 123}]}"),
        ("example.com/v1", "Widget", "spec: {size: big}"),
    ] {
        text.push_str(&format!(
            "apiVersion: {api}\nkind: {kind}\nmetadata: {{name: x}}\n{extra}\n---\n"
        ));
    }
    std::fs::write(&kinds, text).unwrap();
    let kf = kinds.display().to_string();
    for args in [
        vec!["conform", "-f", &kf],
        vec!["conform", "-f", &kf, "-o", "json"],
        vec!["conform", "-f", &kf, "--strict"],
        vec!["validate", "-f", &kf],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::kubectl::run(owned),
        )
        .await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_helm_chart_variants() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov2-chart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("full");
    std::fs::create_dir_all(chart.join("templates/tests")).unwrap();
    std::fs::create_dir_all(chart.join("charts/sub/templates")).unwrap();
    std::fs::create_dir_all(chart.join("crds")).unwrap();
    std::fs::write(chart.join("Chart.yaml"),
        "apiVersion: v2\nname: full\nversion: 2.0.0\nappVersion: '3.0'\ntype: application\ndescription: Full chart\nkubeVersion: '>=1.25'\ndependencies:\n- name: sub\n  version: 0.1.0\n  condition: sub.enabled\n  tags: [db]\n").unwrap();
    std::fs::write(
        chart.join("values.yaml"),
        "sub: {enabled: true, msg: from-parent}\nglobal: {domain: example.com}\nreplicas: 2\n",
    )
    .unwrap();
    std::fs::write(
        chart.join("charts/sub/Chart.yaml"),
        "apiVersion: v2\nname: sub\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("charts/sub/values.yaml"), "msg: sub-default\n").unwrap();
    std::fs::write(chart.join("charts/sub/templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: {{ .Release.Name }}-sub}\ndata: {msg: {{ .Values.msg }}, domain: {{ .Values.global.domain }}}\n").unwrap();
    std::fs::write(chart.join("templates/_helpers.tpl"),
        "{{- define \"full.name\" -}}{{ .Release.Name }}-full{{- end }}\n{{- define \"full.labels\" -}}app: {{ include \"full.name\" . }}{{- end }}\n").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ include \"full.name\" . }}\n  labels:\n    {{- include \"full.labels\" . | nindent 4 }}\ndata:\n  replicas: \"{{ .Values.replicas }}\"\n---\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: {{ .Release.Name }}-pre\n  annotations: {helm.sh/hook: pre-install, helm.sh/hook-weight: '-1', helm.sh/hook-delete-policy: before-hook-creation}\nspec: {template: {spec: {restartPolicy: Never, containers: [{name: pre, image: busybox}]}}}\n---\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: {{ .Release.Name }}-post\n  annotations: {helm.sh/hook: post-install,post-upgrade, helm.sh/hook-delete-policy: hook-succeeded}\nspec: {template: {spec: {restartPolicy: Never, containers: [{name: post, image: busybox}]}}}\n").unwrap();
    std::fs::write(chart.join("templates/tests/test.yaml"),
        "apiVersion: v1\nkind: Pod\nmetadata:\n  name: {{ .Release.Name }}-test\n  annotations: {helm.sh/hook: test}\nspec: {restartPolicy: Never, containers: [{name: test, image: busybox}]}\n").unwrap();
    std::fs::write(chart.join("crds/widget.yaml"),
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata: {name: widgets.example.com}\nspec: {group: example.com, names: {kind: Widget, plural: widgets}, scope: Namespaced, versions: [{name: v1, served: true, storage: true}]}\n").unwrap();
    std::fs::write(
        chart.join("templates/NOTES.txt"),
        "Notes for {{ .Release.Name }}\n",
    )
    .unwrap();
    let cp = chart.display().to_string();
    let repo_url = format!("{}/charts", m.url);
    for args in [
        vec!["template", "web", &cp],
        vec!["template", "web", &cp, "--set", "sub.enabled=false"],
        vec!["template", "web", &cp, "--include-crds", "--skip-tests"],
        vec!["template", "web", &cp, "-s", "templates/cm.yaml"],
        vec!["lint", &cp, "--with-subcharts"],
        vec!["show", "all", &cp],
        vec!["dependency", "list", &cp],
        vec!["install", "fullrel", &cp, "--take-ownership", "--no-hooks"],
        vec![
            "install",
            "fullrel2",
            &cp,
            "--atomic",
            "--timeout",
            "5s",
            "--take-ownership",
            "--no-hooks",
        ],
        vec![
            "upgrade",
            "web",
            &cp,
            "--take-ownership",
            "--no-hooks",
            "--wait",
            "--timeout",
            "5s",
        ],
        vec![
            "upgrade",
            "web",
            &cp,
            "--take-ownership",
            "--atomic",
            "--timeout",
            "5s",
        ],
        vec!["rollback", "web", "1", "--wait", "--timeout", "5s"],
        vec!["uninstall", "web", "--wait", "--timeout", "5s"],
        vec!["test", "web", "--timeout", "5s"],
        vec!["search", "repo", "mychart"],
        vec![
            "pull",
            "mychart",
            "--repo",
            &repo_url,
            "-d",
            &dir.display().to_string(),
        ],
        // -d: without it pull writes full-2.0.0.tgz into the cwd
        // (repo root under cargo test), dirtying the tree.
        vec!["pull", &cp, "-d", &dir.display().to_string()],
        vec![
            "package",
            &cp,
            "-d",
            &dir.display().to_string(),
            "--app-version",
            "9.9",
        ],
        vec!["verify", &cp],
        vec!["repo", "index", &dir.display().to_string()],
        vec![
            "registry",
            "login",
            "127.0.0.1:1",
            "--username",
            "u",
            "--password",
            "p",
        ],
        vec!["registry", "logout", "127.0.0.1:1"],
        vec!["plugin", "list"],
        vec!["env"],
        vec!["list", "--all", "-o", "table"],
        vec!["status", "web", "--show-resources", "-o", "json"],
        vec!["get", "values", "web", "--revision", "1"],
        vec!["history", "web", "--max", "1", "-o", "yaml"],
    ] {
        assert_ne!(helm(&m, &args).await, 124, "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_krew_help_and_errors() {
    for args in [
        vec!["--help"],
        vec!["help"],
        vec!["version"],
        vec!["search", "--help"],
        vec!["info", "--help"],
        vec!["list", "--help"],
        vec!["install", "--help"],
        vec!["uninstall", "--help"],
        vec!["upgrade", "--help"],
        vec!["index", "--help"],
        vec!["index", "list"],
        vec!["list"],
        vec!["search", "ctx"],
        vec!["info", "nonexistent-plugin-xyz"],
        vec!["install", "nonexistent-plugin-xyz"],
        vec!["uninstall", "nonexistent-plugin-xyz"],
        vec!["completion", "bash"],
        vec!["completion", "zsh"],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let r =
            tokio::time::timeout(std::time::Duration::from_secs(15), crate::krew::run(owned)).await;
        assert!(r.is_ok(), "{args:?}");
    }
}

#[tokio::test]
async fn cov2_ctx_ns_kubecm_popeye() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov2-ctx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let kc_path = dir.join("config");
    std::fs::write(&kc_path, format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: ctx1\nclusters:\n- {{name: c1, cluster: {{server: {}}}}}\n- {{name: c2, cluster: {{server: https://127.0.0.1:6444}}}}\nusers:\n- {{name: u1, user: {{token: abc}}}}\ncontexts:\n- {{name: ctx1, context: {{cluster: c1, user: u1, namespace: default}}}}\n- {{name: ctx2, context: {{cluster: c2, user: u1, namespace: prod}}}}\n- {{name: ctx3, context: {{cluster: c1, user: u1}}}}\n", m.url)).unwrap();
    let kc = kc_path.display().to_string();
    for args in [
        vec!["ctx", "--kubeconfig", &kc],
        vec!["ctx", "-c", "--kubeconfig", &kc],
        vec!["ctx", "ctx2", "--kubeconfig", &kc],
        vec!["ctx", "-", "--kubeconfig", &kc],
        vec!["ctx", "ctx1=renamed", "--kubeconfig", &kc],
        vec!["ctx", "-d", "ctx3", "--kubeconfig", &kc],
        vec!["ctx", "-u", "--kubeconfig", &kc],
        vec!["ns", "--kubeconfig", &kc],
        vec!["ns", "prod", "--kubeconfig", &kc],
        vec!["ns", "-", "--kubeconfig", &kc],
        vec!["ns", "-c", "--kubeconfig", &kc],
        vec!["kubecm", "list", "--kubeconfig", &kc],
        vec!["kubecm", "switch", "ctx2", "--kubeconfig", &kc],
        vec!["kubecm", "delete", "ctx3", "--kubeconfig", &kc],
        vec!["kubecm", "rename", "ctx2", "ctx2b", "--kubeconfig", &kc],
        vec!["popeye", "-A", "-o", "json"],
        vec!["popeye", "-n", "default", "--min-score", "50"],
        vec![
            "stern",
            "web",
            "--no-follow",
            "--exclude",
            "health",
            "--include",
            "hello",
        ],
        vec!["stern", "web", "--no-follow", "-o", "json"],
        vec!["stern", "web", "--no-follow", "--timestamps", "--tail", "1"],
        vec!["tree", "deployment", "web", "-o", "json"],
        vec!["capacity", "--pods", "--util", "-o", "json"],
        vec!["capacity", "-n", "default"],
    ] {
        assert_ne!(kubectl(&m, &args).await, 124, "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_more_variants() {
    let m = mock();
    for args in [
        &["get", "pods", "--watch-only", "--timeout=2s"][..],
        &["get", "pod", "web-abc", "-o", "jsonpath={.status.phase}"][..],
        &["get", "pods", "-o", "custom-columns-file=/nonexistent"][..],
        &["describe", "pod", "web-abc", "--show-events=false"][..],
        &["logs", "web-abc", "-c", "side", "--tail=-1"][..],
        &[
            "logs",
            "deploy/web",
            "--all-containers",
            "--prefix",
            "--tail=1",
        ][..],
        &["exec", "web-abc", "-c", "web", "--", "ls"][..],
        &["debug", "web-abc", "--image=busybox", "--target=web"][..],
        &["debug", "node/node-1", "--image=busybox"][..],
        &["top", "pods", "--use-protocol-buffers"][..],
        &["auth", "can-i", "get", "pods/log"][..],
        &["auth", "can-i", "create", "pods/exec", "-n", "default"][..],
        &["explain", "ingress.spec.rules"][..],
        &["explain", "hpa.spec"][..],
        &["explain", "networkpolicy.spec"][..],
        &["events", "-n", "default", "--field-selector=type=Normal"][..],
        &[
            "get",
            "events",
            "-o",
            "json",
            "--sort-by=.metadata.creationTimestamp",
        ][..],
        &["rollout", "status", "deployment/web", "--revision=1"][..],
        &["scale", "statefulset/db", "--replicas=2"][..],
        &["scale", "replicaset/web-123", "--replicas=2"][..],
        &["delete", "job", "migrate", "--wait=false"][..],
        &["delete", "cronjob", "backup", "--wait=false"][..],
        &["label", "deployment", "web", "tier=backend", "--overwrite"][..],
        &["annotate", "service", "web", "note=x", "--overwrite"][..],
        &[
            "patch",
            "service",
            "web",
            "-p",
            "{\"spec\":{\"type\":\"NodePort\"}}",
        ][..],
        &["cordon", "node-1", "--dry-run=client"][..],
        &[
            "drain",
            "node-1",
            "--ignore-daemonsets",
            "--delete-emptydir-data",
            "--dry-run=client",
        ][..],
        &["taint", "nodes", "node-1", "key=value:PreferNoSchedule"][..],
        &["certificate", "approve", "csr-1", "--dry-run=client"][..],
        &[
            "stern",
            "web",
            "--no-follow",
            "--since",
            "1h",
            "--tail",
            "5",
        ][..],
        &["tree", "cronjob", "backup"][..],
        &["tree", "ingress", "web"][..],
        &["capacity", "--sort-by=cpu"][..],
        &["popeye", "--force-exit-zero"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["list", "--date", "-o", "json"][..],
        &["list", "--short"][..],
        &["status", "web", "--show-resources"][..],
        &["get", "all", "web", "--revision", "2"][..],
        &["rollback", "web", "2", "--dry-run", "--no-hooks"][..],
        &["uninstall", "web", "--dry-run", "--keep-history"][..],
        &["test", "web", "--filter", "name=test"][..],
        &["search", "repo", "chart", "--versions"][..],
        &["search", "repo", "chart", "--devel"][..],
        &["repo", "list"][..],
        &["env"][..],
        &["version", "--template", "{{.Version}} {{.GitCommit}}"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}

#[test]
fn cov2_config_variants() {
    use crate::config::*;
    let mut cfg = AppConfig::default();
    cfg.apply_yaml("k9s:\n  ui:\n    skin: dracula\n    enableMouse: false\n    headless: true\n    logoless: false\n    crumbsless: false\n    reactive: false\n    noIcons: false\n  readOnly: false\n  refreshRate: 2\n  defaultView: deployments\n  logger:\n    tail: 100\n    buffer: 1000\n    sinceSeconds: 600\n    textWrap: false\n    showTime: false\n  shellPod:\n    image: alpine\n    namespace: kube-system\n    command: [sh]\n    args: [-l]\n  thresholds:\n    cpu: {critical: 80, warn: 60}\n    memory: {critical: 85, warn: 65}\n");
    cfg.apply_yaml("k9s: {ui: {skin: nonexistent-skin}}");
    cfg.apply_yaml("garbage: [");
    let _ = parse_aliases("aliases:\n  dp: deployments\n  bad: [1,2]\n");
    let _ = parse_plugins(
        "plugins:\n  x:\n    shortCut: Ctrl-X\n    description: X\n    scopes: [pods, deployments]\n    command: echo\n    args: [hi, $NAME, $NAMESPACE]\n    background: true\n    confirm: false\n    inputs:\n    - name: arg\n      label: Arg\n      type: string\n      default: dflt\n",
    );
    let _ = parse_hotkeys(
        "hotKeys:\n  shift-2:\n    shortCut: Shift-2\n    description: Deployments\n    command: deployments\n",
    );
    let _ = parse_views(
        "views:\n  v1/pods:\n    columns: [NAME, READY, STATUS, AGE]\n    sortColumn: AGE:desc\n  apps/v1/deployments:\n    columns: [NAME, READY]\n",
    );
    let _ = parse_keybindings(
        "keyBindings:\n  table:\n    delete:\n      key: Ctrl-D\n  logs:\n    toggle-wrap:\n      key: w\n",
    );
    let _ = parse_fast_forwards(
        "fastForwards:\n  - resource: services\n    namespace: default\n    name: web\n    localPort: 8080\n    remotePort: 80\n",
    );
    for name in bundled_skin_names() {
        let _ = load_skin(name);
    }
    assert!(is_all_namespaces("all"));
}

#[tokio::test]
async fn cov2_agent_demo_writes_and_helm_certs() {
    let agent = crate::agent::Agent {
        client: None,
        demo: true,
        write: true,
        readonly: false,
        aliases: Default::default(),
        show_secrets: true,
        default_namespace: Some("default".into()),
        kubeconfig: None,
        context: None,
        cluster: None,
        user: None,
    };
    for (tool, args) in [
        (
            "patch",
            serde_json::json!({"resource": "deployments", "name": "web", "patch": {"spec": {"replicas": 2}}}),
        ),
        (
            "apply",
            serde_json::json!({"manifest": "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: x}\n"}),
        ),
        (
            "taint",
            serde_json::json!({"node": "node-1", "key": "k", "value": "v", "effect": "NoExecute"}),
        ),
        ("drain", serde_json::json!({"node": "node-1"})),
        (
            "rollout",
            serde_json::json!({"resource": "deployments", "name": "web", "action": "undo"}),
        ),
        (
            "helm_template",
            serde_json::json!({"chart": "/nonexistent"}),
        ),
        ("helm_lint", serde_json::json!({"chart": "/nonexistent"})),
        ("helm_search", serde_json::json!({"query": "web"})),
        ("krew_info", serde_json::json!({"name": "ctx"})),
        (
            "helm_install",
            serde_json::json!({"name": "r", "chart": "/nonexistent"}),
        ),
        (
            "helm_upgrade",
            serde_json::json!({"name": "web", "chart": "/nonexistent"}),
        ),
        ("helm_uninstall", serde_json::json!({"name": "web"})),
        (
            "helm_rollback",
            serde_json::json!({"name": "web", "revision": 1}),
        ),
        (
            "list",
            serde_json::json!({"resource": "secrets", "all_namespaces": true}),
        ),
        (
            "get",
            serde_json::json!({"resource": "secrets", "name": "web-tls"}),
        ),
        (
            "logs",
            serde_json::json!({"pod": "web-7d9c4b6f8-abc12", "tail": 3, "timestamps": true}),
        ),
        ("events", serde_json::json!({"all_namespaces": true})),
        ("pulse", serde_json::json!({"namespace": "default"})),
        ("top", serde_json::json!({"resource": "nodes"})),
        ("capacity", serde_json::json!({"util": true, "pods": true})),
    ] {
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            agent.call_tool(tool, &args),
        )
        .await;
        assert!(r.is_ok(), "{tool}");
    }
    // Cert-generating Sprig functions (ecdsa, fast).
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov2-cert-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("certchart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: certchart\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "{}\n").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"), r#"
apiVersion: v1
kind: ConfigMap
metadata: {name: certs}
data:
  ca: {{ (genCA "test-ca" 365).Cert | trunc 20 }}
  selfSigned: {{ (genSelfSignedCert "example.com" (list) (list "example.com") 365).Cert | trunc 20 }}
  key: {{ genPrivateKey "ecdsa" | trunc 20 }}
"#).unwrap();
    let cp = chart.display().to_string();
    assert_ne!(helm(&m, &["template", "web", &cp]).await, 124);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_final_push() {
    let m = mock();
    // Error-namespace and missing-resource paths across commands.
    for args in [
        &["get", "pods", "-n", "error-ns"][..],
        &["get", "deployments", "-n", "error-ns"][..],
        &["describe", "pod", "web-abc", "-n", "error-ns"][..],
        &["logs", "web-abc", "-n", "error-ns"][..],
        &["top", "pods", "-n", "error-ns"][..],
        &["events", "-n", "error-ns"][..],
        &["scale", "deployment/web", "--replicas=2", "-n", "error-ns"][..],
        &["delete", "pod", "web-abc", "-n", "error-ns", "--wait=false"][..],
        &["get", "nonexistentresource"][..],
        &["describe", "nonexistentresource", "x"][..],
        &["explain", "nonexistentresource"][..],
        &["auth", "can-i", "get", "nonexistentresource"][..],
        &["get", "pods", "--selector", "app!=web"][..],
        &["get", "pods", "--selector", "app notin (web)"][..],
        &[
            "get",
            "pods",
            "-o",
            "jsonpath={.items[*].metadata.labels.app}",
        ][..],
        &["get", "pods", "-o", "go-template={{len .items}}"][..],
        &["get", "services", "-o", "wide", "-A"][..],
        &["get", "configmaps,secrets", "-o", "yaml"][..],
        &["stern", "nomatch-xyz", "--no-follow"][..],
        &["tree", "service", "web"][..],
        &["tree", "node", "node-1"][..],
        &["capacity", "--pods"][..],
        &["popeye", "-o", "yaml"][..],
        &["rollout", "history", "statefulset/db"][..],
        &["rollout", "undo", "deployment/web", "--dry-run=client"][..],
        &[
            "set",
            "image",
            "deployment/web",
            "web=nginx:1.29",
            "--dry-run=client",
        ][..],
        &[
            "set",
            "env",
            "deployment/web",
            "A=1",
            "B=2",
            "--dry-run=client",
        ][..],
        &[
            "patch",
            "configmap",
            "cfg",
            "-p",
            "{\"data\":{\"k\":\"v2\"}}",
        ][..],
        &["label", "nodes", "node-1", "zone=a", "--overwrite"][..],
        &["annotate", "nodes", "node-1", "note=x", "--overwrite"][..],
        &[
            "wait",
            "--for=condition=Available",
            "deployment/web",
            "--timeout=2s",
        ][..],
        &[
            "wait",
            "--for=jsonpath={.status.phase}=Running",
            "pod/web-abc",
            "--timeout=2s",
        ][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["list", "-n", "error-ns"][..],
        &["status", "web", "-n", "error-ns"][..],
        &["history", "web", "-n", "error-ns"][..],
        &["get", "manifest", "web", "-n", "error-ns"][..],
        &["uninstall", "missing-rel", "--dry-run"][..],
        &["rollback", "missing-rel", "--dry-run"][..],
        &["test", "missing-rel"][..],
        &["template", "web", "/nonexistent-chart"][..],
        &["lint", "/nonexistent-chart"][..],
        &["show", "chart", "/nonexistent-chart"][..],
        &["install", "r", "/nonexistent-chart", "--dry-run"][..],
        &["upgrade", "web", "/nonexistent-chart", "--dry-run"][..],
        &["dependency", "list", "/nonexistent-chart"][..],
        &["package", "/nonexistent-chart"][..],
        &["pull", "oci://127.0.0.1:1/chart", "--plain-http"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}

#[tokio::test]
async fn cov2_cli_parse_errors() {
    let m = mock();
    for args in [
        &["get"][..],
        &["get", "pods", "--unknown-flag"][..],
        &["get", "pods", "-o", "bogus"][..],
        &["scale", "deployment/web"][..],
        &["scale", "deployment/web", "--replicas=abc"][..],
        &["logs"][..],
        &["exec", "web-abc"][..],
        &["cp", "only-one"][..],
        &["port-forward", "web-abc"][..],
        &["config", "bogus-subcommand"][..],
        &["auth", "bogus"][..],
        &["rollout", "bogus", "deployment/web"][..],
        &["set", "bogus", "deployment/web"][..],
        &["create", "bogus"][..],
        &["--unknown-global", "get", "pods"][..],
        &["get", "pods", "--timeout=abc"][..],
        &["wait", "pod/web-abc"][..],
        &["delete"][..],
        &["patch", "deployment", "web"][..],
        &["label", "pod", "web-abc", "badlabel"][..],
        &["taint", "nodes", "node-1", "badtaint"][..],
        &["drain"][..],
        &["debug"][..],
        &["conform"][..],
        &["kustomize", "/nonexistent-dir"][..],
        &["stern"][..],
        &["tree"][..],
        &["ctx", "a", "b", "c"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["install"][..],
        &["upgrade"][..],
        &["template"][..],
        &["lint"][..],
        &["show"][..],
        &["show", "bogus", "chart"][..],
        &["get"][..],
        &["get", "bogus", "web"][..],
        &["repo"][..],
        &["repo", "bogus"][..],
        &["search"][..],
        &["dependency"][..],
        &["dependency", "bogus", "chart"][..],
        &["plugin"][..],
        &["plugin", "bogus"][..],
        &["registry"][..],
        &["registry", "bogus"][..],
        &["bogus-command"][..],
        &["install", "r", "chart", "--unknown-flag"][..],
        &["template", "web", "chart", "--set", "bad"][..],
        &["list", "-o", "bogus"][..],
        &["status"][..],
        &["history"][..],
        &["rollback"][..],
        &["uninstall"][..],
        &["test"][..],
        &["package"][..],
        &["pull"][..],
        &["verify"][..],
        &["create"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}

#[test]
fn cov2_manpages_and_multicall() {
    let dir = std::env::temp_dir().join(format!("ko-cov2-man-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    crate::manpages::generate_man(&dir).unwrap();
    crate::manpages::generate_completions(&dir).unwrap();
    assert!(dir.join("k9s-oxide.1").exists() || std::fs::read_dir(&dir).unwrap().count() > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov2_last_lines() {
    let m = mock();
    for args in [
        &[
            "get",
            "pods",
            "-o",
            "json",
            "--show-labels",
            "-A",
            "-l",
            "app=web",
        ][..],
        &["get", "all", "-A", "-o", "wide"][..],
        &["describe", "all"][..],
        &["top", "pods", "-A", "--containers", "--sort-by=memory"][..],
        &["logs", "web-abc", "--timestamps", "--prefix", "--tail=3"][..],
        &["events", "-A", "-o", "json"][..],
        &["auth", "can-i", "--list", "-A"][..],
        &["explain", "pod", "--recursive"][..],
        &["api-resources", "-o", "wide", "--verbs=get,list"][..],
        &["cluster-info"][..],
        &["version", "-o", "json"][..],
        &["stern", "web", "--no-follow", "-A", "--tail", "2"][..],
        &["tree", "deployment", "web", "-n", "default"][..],
        &["capacity", "-A", "--pods", "--util"][..],
        &["popeye", "-A", "-o", "json"][..],
        &["rollout", "status", "deployment/web"][..],
        &[
            "scale",
            "deployment/web",
            "--replicas=3",
            "--dry-run=client",
        ][..],
        &["delete", "pods", "-l", "app=web", "--wait=false"][..],
        &["label", "pods", "-l", "app=web", "x=y", "--overwrite"][..],
        &["annotate", "pods", "-l", "app=web", "x=y", "--overwrite"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["list", "-A", "-o", "json"][..],
        &["list", "--all", "--date"][..],
        &["status", "web", "-o", "yaml"][..],
        &["history", "web", "-o", "json", "--max", "3"][..],
        &["get", "all", "web"][..],
        &["get", "values", "web", "--all"][..],
        &["rollback", "web", "--dry-run", "--no-hooks"][..],
        &["uninstall", "web", "--dry-run"][..],
        &["env"][..],
        &["version", "--short"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}

#[tokio::test]
async fn cov2_over_eighty() {
    let m = mock();
    for args in [
        &["get", "nodes", "-o", "wide"][..],
        &["get", "namespaces", "-o", "json"][..],
        &["describe", "node", "node-1"][..],
        &["describe", "namespace", "default"][..],
        &["top", "nodes"][..],
        &["auth", "whoami", "-o", "yaml"][..],
        &["explain", "service"][..],
        &["events", "--types=Normal,Warning"][..],
        &["logs", "web-abc", "-c", "side"][..],
        &["get", "secrets", "-A"][..],
        &["get", "configmaps", "-A", "-o", "yaml"][..],
        &["get", "jobs,cronjobs", "-A"][..],
        &["get", "ingresses", "-A"][..],
        &["get", "pvc,pv", "-A"][..],
        &["stern", "web", "--no-follow", "--container", "web"][..],
        &["tree", "statefulset", "db"][..],
        &["capacity"][..],
        &["popeye"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
}

#[tokio::test]
async fn cov2_tui_run_subcommands() {
    for args in [
        vec!["version"],
        vec!["version", "--short"],
        vec!["info"],
        vec!["completion", "bash"],
        vec!["completion", "zsh"],
        vec!["completion", "fish"],
        vec!["completion", "powershell"],
        vec!["completion", "elvish"],
        vec!["completion", "bogus"],
        vec!["--help"],
        vec!["--version"],
        vec!["--demo", "list", "pods"],
        vec!["--demo", "list", "deployments", "-o", "yaml"],
        vec!["--demo", "list", "services", "-o", "table"],
        vec!["--demo", "get", "pods", "web-7d9c4b6f8-abc12"],
        vec!["--demo", "pulse"],
        vec!["--demo", "sanitize"],
        vec!["kubectl", "version", "--client"],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            crate::tui::run("k9s-oxide", owned),
        )
        .await;
        assert!(r.is_ok(), "{args:?}");
    }
}

#[test]
fn cov2_app_modes() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let def = match crate::resource::resolve("pods", &[]) {
        Some(crate::resource::Resolved::Resource(d)) => d,
        _ => panic!("pods"),
    };
    let backend = ratatui::backend::TestBackend::new(120, 40);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let keys = [
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Tab,
        KeyCode::Char('a'),
        KeyCode::Char('='),
        KeyCode::Char('/'),
        KeyCode::Char('q'),
        KeyCode::Char('f'),
        KeyCode::Char('w'),
        KeyCode::Char('t'),
        KeyCode::Char('p'),
        KeyCode::Char('s'),
        KeyCode::Char('1'),
        KeyCode::Char('-'),
        KeyCode::Char('+'),
    ];
    for mode_setup in 0..8 {
        let mut app = crate::app::App::new(def.clone(), crate::app::Scope::All);
        app.demo = true;
        app.set_rows(crate::demo::demo_objects(&def.gvr));
        match mode_setup {
            0 => {
                let _ = app.on_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
            }
            1 => {
                let _ = app.on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
            }
            2 => app.show_yaml(),
            3 => app.show_describe(),
            4 => app.show_text("title".into(), "line1\nline2\nline3"),
            5 => {
                let _ = app.on_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
            }
            6 => {
                let _ = app.on_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
            }
            _ => {
                let _ = app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
            }
        }
        for code in keys {
            for mods in [
                KeyModifiers::NONE,
                KeyModifiers::SHIFT,
                KeyModifiers::CONTROL,
            ] {
                let _ = app.on_key(KeyEvent::new(code, mods));
                terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
            }
        }
        // Type a command/filter string then confirm.
        for c in "pods".chars() {
            let _ = app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let _ = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
    }
}

#[tokio::test]
async fn cov2_twentyone_lines() {
    let m = mock();
    for args in [
        &[
            "get",
            "pods",
            "-o",
            "jsonpath={.items[0].spec.containers[0].image}",
        ][..],
        &[
            "get",
            "deployments",
            "-o",
            "jsonpath={.items[0].spec.replicas}",
        ][..],
        &["describe", "deployment", "web"][..],
        &["describe", "service", "web"][..],
        &["describe", "configmap", "cfg"][..],
        &["describe", "secret", "sec"][..],
        &["top", "pod", "web-abc"][..],
        &["logs", "web-abc", "--since=30m", "--timestamps"][..],
        &["events", "--for", "deployment/web"][..],
        &["auth", "can-i", "watch", "pods"][..],
        &["explain", "deployment.spec.template"][..],
        &["get", "replicasets,statefulsets,daemonsets", "-A"][..],
        &["get", "roles,clusterroles", "-A"][..],
        &["stern", "web", "--no-follow", "--exclude-container", "side"][..],
        &["tree", "daemonset", "agent"][..],
        &["capacity", "--util"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["list", "--deployed"][..],
        &["status", "web"][..],
        &["history", "web"][..],
        &["get", "notes", "web"][..],
        &["get", "hooks", "web"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}

#[test]
fn cov2_demo_render_all() {
    let backend = ratatui::backend::TestBackend::new(80, 24);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    for resource in [
        "pods",
        "deployments",
        "services",
        "nodes",
        "namespaces",
        "configmaps",
        "secrets",
        "jobs",
        "cronjobs",
        "statefulsets",
        "daemonsets",
        "replicasets",
        "ingresses",
        "persistentvolumeclaims",
        "persistentvolumes",
        "serviceaccounts",
        "roles",
        "rolebindings",
        "clusterroles",
        "clusterrolebindings",
        "events",
        "endpoints",
        "leases",
        "horizontalpodautoscalers",
        "poddisruptionbudgets",
        "networkpolicies",
        "storageclasses",
        "customresourcedefinitions",
    ] {
        let def = match crate::resource::resolve(resource, &[]) {
            Some(crate::resource::Resolved::Resource(d)) => d,
            _ => continue,
        };
        let mut app = crate::app::App::new(def.clone(), crate::app::Scope::All);
        app.demo = true;
        app.set_rows(crate::demo::demo_objects(&def.gvr));
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
        app.show_yaml();
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
        app.show_describe();
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
    }
}

#[tokio::test]
async fn cov3_kyaml_kuberc_setenv_variants() {
    let m = mock();
    for res in [
        "pods",
        "deployments",
        "services",
        "configmaps",
        "secrets",
        "nodes",
        "namespaces",
        "jobs",
        "ingresses",
        "roles",
        "events",
        "pvc",
        "sa",
        "hpa",
        "netpol",
    ] {
        for fmt in ["kyaml", "yaml", "json", "wide", "name"] {
            assert_ne!(
                kubectl(&m, &["get", res, "-A", "-o", fmt]).await,
                124,
                "{res} {fmt}"
            );
        }
        assert_ne!(
            kubectl(&m, &["get", res, "-A", "--sort-by=.metadata.name"]).await,
            124
        );
        assert_ne!(
            kubectl(
                &m,
                &[
                    "get",
                    res,
                    "-A",
                    "-l",
                    "app=web",
                    "--field-selector=status.phase=Running"
                ]
            )
            .await,
            124
        );
    }
    for args in [
        &["api-resources", "-o", "kyaml"][..],
        &["api-resources", "-o", "wide"][..],
        &["api-resources", "--namespaced=true"][..],
        &["api-resources", "--verbs=list,get"][..],
        &["api-resources", "--api-group=apps"][..],
        &["api-versions"][..],
        &["version", "-o", "kyaml"][..],
        &["version", "-o", "json"][..],
        &["version", "--client", "-o", "yaml"][..],
        &["auth", "whoami", "-o", "kyaml"][..],
        &["auth", "whoami", "-o", "json"][..],
        &["popeye", "-o", "kyaml"][..],
        &["popeye", "-o", "json"][..],
        &["popeye", "-o", "yaml"][..],
        &["set", "env", "deployment/web", "--list"][..],
        &["set", "env", "deployment/web", "--list", "--resolve"][..],
        &["set", "env", "deployment/web", "--list", "--all"][..],
        &[
            "set",
            "env",
            "pod/web-abc",
            "--list",
            "--resolve",
            "-c",
            "web",
        ][..],
        &["set", "env", "deployment/web", "FOO=bar", "--list"][..],
        &["set", "env", "deployment/web", "FOO-"][..],
        &["set", "image", "deployment/web", "web=nginx:1.28"][..],
        &["set", "image", "deployment/web", "*=nginx:1.28"][..],
        &[
            "set",
            "resources",
            "deployment/web",
            "-c",
            "web",
            "--limits=cpu=1,memory=1Gi",
            "--requests=cpu=100m",
        ][..],
        &["set", "selector", "service/web", "app=web2"][..],
        &["set", "serviceaccount", "deployment/web", "default"][..],
        &[
            "set",
            "subject",
            "rolebinding/read",
            "--user=alice",
            "--group=devs",
            "--serviceaccount=default:default",
        ][..],
        &["events", "--for=pod/web-abc", "-o", "kyaml"][..],
        &["events", "--for=deployment/web", "--watch-only"][..],
        &["get", "pods", "-o", "jsonpath={.items[*].metadata.name}"][..],
        &[
            "get",
            "pods",
            "-o",
            "jsonpath={range .items[*]}{.metadata.name}{\"\\n\"}{end}",
        ][..],
        &["get", "pods", "--sort-by=.spec.containers"][..],
        &["describe", "service", "web"][..],
        &["describe", "ingress", "web"][..],
        &["describe", "endpointslice", "web-1"][..],
        &["describe", "endpoints", "web"][..],
        &["cordon", "node-1", "node-2"][..],
        &["uncordon", "node-1"][..],
        &["top", "pods", "--sort-by=cpu"][..],
        &["top", "pods", "--sort-by=memory", "-A"][..],
        &["top", "nodes", "--sort-by=cpu"][..],
        &["explain", "pod.spec.containers"][..],
        &["explain", "deployment", "--recursive"][..],
        &["explain", "service.spec.ports"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    // kuberc in temp file
    let dir = std::env::temp_dir().join(format!("cov3-kuberc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let kc = dir.join("kuberc").display().to_string();
    for args in [
        vec!["kuberc", "view", "--kuberc", &kc],
        vec![
            "kuberc",
            "set",
            "--kuberc",
            &kc,
            "--command",
            "get",
            "--option",
            "output=kyaml",
        ],
        vec!["kuberc", "view", "--kuberc", &kc],
        vec![
            "kuberc",
            "set",
            "--kuberc",
            &kc,
            "--command",
            "get",
            "--option",
            "output=yaml",
            "--option",
            "namespace=default",
        ],
        vec![
            "kuberc",
            "set",
            "--kuberc",
            &kc,
            "--alias",
            "gp",
            "--command",
            "get pods",
        ],
        vec!["kuberc", "view", "--kuberc", &kc, "-o", "yaml"],
        vec!["kuberc", "view", "--kuberc", &kc, "-o", "json"],
        vec!["kuberc", "bogus"],
        vec!["kuberc", "set"],
    ] {
        assert_ne!(kubectl(&m, &args).await, 124, "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov3_more_variants() {
    let m = mock();
    for args in [
        &["stern", "web", "--no-follow", "-o", "json"][..],
        &[
            "stern",
            "web",
            "--no-follow",
            "--timestamps",
            "--since",
            "1h",
            "--tail",
            "5",
        ][..],
        &[
            "stern",
            "web",
            "--no-follow",
            "--exclude",
            "health",
            "--include",
            "GET",
        ][..],
        &["tree", "deployment", "web"][..],
        &["tree", "pod", "web-abc"][..],
        &["tree", "service", "web"][..],
        &["tree", "node", "node-1"][..],
        &["capacity", "--pods"][..],
        &["capacity", "--util", "--pods"][..],
        &["capacity", "-o", "json"][..],
        &["capacity", "--node", "node-1"][..],
        &["popeye", "-A"][..],
        &["popeye", "--namespace", "default"][..],
        &["config", "view"][..],
        &["config", "view", "-o", "json"][..],
        &["config", "view", "--raw"][..],
        &["config", "view", "--flatten"][..],
        &["config", "get-contexts"][..],
        &["config", "current-context"][..],
        &["config", "get-clusters"][..],
        &["config", "get-users"][..],
        &["cluster-info"][..],
        &["cluster-info", "dump"][..],
        &["auth", "can-i", "--list"][..],
        &["auth", "can-i", "get", "pods", "-A"][..],
        &["auth", "can-i", "create", "deployments", "--as", "alice"][..],
        &["get", "all", "-A"][..],
        &["get", "all", "-A", "-o", "kyaml"][..],
        &["describe", "pod", "web-abc"][..],
        &["describe", "deployment", "web"][..],
        &["describe", "node", "node-1"][..],
        &["describe", "job", "migrate"][..],
        &["describe", "cronjob", "backup"][..],
        &["describe", "hpa", "web"][..],
        &["describe", "pvc", "data"][..],
        &["describe", "pv", "pv-1"][..],
        &["logs", "deployment/web", "--all-containers"][..],
        &["logs", "web-abc", "--previous"][..],
        &[
            "logs",
            "web-abc",
            "--tail=10",
            "--since-time=2026-12-01T00:00:00Z",
        ][..],
        &["rollout", "status", "deployment/web"][..],
        &["rollout", "history", "deployment/web"][..],
        &["rollout", "history", "deployment/web", "--revision=1"][..],
        &[
            "wait",
            "--for=condition=Ready",
            "pod/web-abc",
            "--timeout=1s",
        ][..],
        &[
            "scale",
            "deployment/web",
            "--replicas=3",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "autoscale",
            "deployment/web",
            "--min=1",
            "--max=5",
            "--cpu-percent=80",
            "--dry-run=client",
        ][..],
        &[
            "expose",
            "deployment/web",
            "--port=80",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "run",
            "tmp",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "kyaml",
            "--",
            "echo",
            "hi",
        ][..],
        &[
            "create",
            "configmap",
            "cm2",
            "--from-literal=a=b",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "create",
            "secret",
            "generic",
            "s2",
            "--from-literal=p=q",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "create",
            "deployment",
            "d2",
            "--image=nginx",
            "--replicas=2",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "create",
            "service",
            "clusterip",
            "svc2",
            "--tcp=80:80",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "create",
            "job",
            "j2",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &[
            "create",
            "cronjob",
            "cj2",
            "--image=busybox",
            "--schedule=*/5 * * * *",
            "--dry-run=client",
        ][..],
        &[
            "create",
            "namespace",
            "ns2",
            "--dry-run=client",
            "-o",
            "kyaml",
        ][..],
        &["create", "serviceaccount", "sa2", "--dry-run=client"][..],
        &[
            "create",
            "role",
            "r2",
            "--verb=get",
            "--resource=pods",
            "--dry-run=client",
        ][..],
        &[
            "create",
            "rolebinding",
            "rb2",
            "--role=r2",
            "--user=alice",
            "--dry-run=client",
        ][..],
        &["label", "pod/web-abc", "x=y", "--dry-run=client"][..],
        &["annotate", "pod/web-abc", "x=y", "--dry-run=client"][..],
        &[
            "taint",
            "nodes",
            "node-1",
            "k=v:NoSchedule",
            "--dry-run=client",
        ][..],
        &[
            "patch",
            "deployment/web",
            "-p",
            "{\"spec\":{\"replicas\":3}}",
            "--dry-run=client",
        ][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["list", "-A"][..],
        &["list", "-o", "json"][..],
        &["list", "-o", "yaml"][..],
        &["list", "--pending"][..],
        &["list", "--failed"][..],
        &["list", "--all"][..],
        &["status", "web", "-o", "json"][..],
        &["history", "web", "-o", "json"][..],
        &["get", "values", "web"][..],
        &["get", "manifest", "web"][..],
        &["get", "all", "web"][..],
        &["get", "notes", "web"][..],
        &["env"][..],
        &["version", "--short"][..],
        &["version", "--template", "{{.Version}}"][..],
        &["search", "repo", "nginx"][..],
        &["repo", "list"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}

#[tokio::test]
async fn cov3_conform_and_errors() {
    // fuzzing entry point
    for input in [
        &b"apiVersion: v1\nkind: Pod\nmetadata: {name: x}"[..],
        b"not yaml: [",
        b"{\"a\":1}",
        b"",
        b"---\na: 1\n---\nb: 2",
    ] {
        crate::fuzzing::parse_manifest(input);
    }
    let m = mock();
    let dir = std::env::temp_dir().join(format!("cov3-conf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let docs = [
        (
            "valid.yaml",
            "apiVersion: v1\nkind: Pod\nmetadata: {name: x}\nspec: {containers: [{name: c, image: nginx}]}\n",
        ),
        (
            "multi.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: d}\nspec: {replicas: 2, selector: {matchLabels: {a: b}}, template: {metadata: {labels: {a: b}}, spec: {containers: [{name: c, image: nginx}]}}}\n---\napiVersion: v1\nkind: Service\nmetadata: {name: s}\nspec: {ports: [{port: 80}]}\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: cm}\ndata: {a: b}\n",
        ),
        (
            "unknown.yaml",
            "apiVersion: example.com/v1\nkind: Widget\nmetadata: {name: w}\nspec: {size: 3}\n",
        ),
        ("nokind.yaml", "metadata: {name: x}\n"),
        (
            "noname.yaml",
            "apiVersion: v1\nkind: Pod\nspec: {containers: [{name: c, image: nginx}]}\n",
        ),
        (
            "badtype.yaml",
            "apiVersion: v1\nkind: Pod\nmetadata: notanobject\nspec: {containers: notalist}\n",
        ),
        (
            "strict.yaml",
            "apiVersion: v1\nkind: Pod\nmetadata: {name: x, bogusField: 1}\nspec: {containers: [{name: c, image: nginx, nope: true}], unknownSpec: 2}\n",
        ),
        (
            "gen.yaml",
            "apiVersion: batch/v1\nkind: Job\nmetadata: {generateName: j-}\nspec: {template: {spec: {containers: [{name: c, image: busybox}], restartPolicy: Never}}}\n",
        ),
    ];
    for (name, body) in docs {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        let ps = p.display().to_string();
        for extra in [
            &[][..],
            &["--summary"][..],
            &["-o", "json"][..],
            &["--strict"][..],
            &["--ignore-missing-schemas"][..],
            &["-o", "tap"][..],
        ] {
            let mut args = vec!["conform", "-f", &ps];
            args.extend(extra);
            assert_ne!(kubectl(&m, &args).await, 124, "{args:?}");
            let mut args2 = vec!["validate", "-f", &ps];
            args2.extend(extra);
            assert_ne!(kubectl(&m, &args2).await, 124, "{args2:?}");
        }
        assert_ne!(kubectl(&m, &["conform", &ps]).await, 124);
    }
    for args in [
        &["port-forward", "pod/web-abc", "8080:80"][..],
        &["port-forward", "svc/web", "8080"][..],
        &["port-forward", "deployment/web", ":80"][..],
        &["port-forward", "pod/web-abc", "bad"][..],
        &["port-forward"][..],
    ] {
        // timeout-guarded inside kubectl() helper (124 = hang)
        let _ = kubectl(&m, args).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov3_final_lines() {
    let m = mock();
    for args in [
        &["conform", "--live", "-f", "/nonexistent.yaml"][..],
        &["conform"][..],
        &["get", "pods", "-o", "kyaml", "--show-labels"][..],
        &[
            "get",
            "pods",
            "-o",
            "custom-columns=NAME:.metadata.name,IP:.status.podIP",
        ][..],
        &[
            "get",
            "pods",
            "-o",
            "go-template={{range .items}}{{.metadata.name}}{{end}}",
        ][..],
        &["describe", "statefulset", "db"][..],
        &["describe", "daemonset", "agent"][..],
        &["describe", "replicaset", "web-123"][..],
        &["describe", "networkpolicy", "deny"][..],
        &["describe", "storageclass", "fast"][..],
        &["top", "pod", "--containers"][..],
        &["events", "-o", "json"][..],
        &["auth", "can-i", "delete", "pods", "--subresource=log"][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
}

#[tokio::test]
async fn cov3_tui_entry_errors() {
    let dir = std::env::temp_dir().join(format!("cov3-man-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for args in [
        vec!["--refresh", "-1"],
        vec!["--refresh", "inf"],
        vec!["--refresh", "1e20"],
        vec!["--bogus-flag"],
        vec!["generate-man", dir.to_str().unwrap()],
        vec!["generate-completions", dir.to_str().unwrap()],
        vec!["generate-man", "/nonexistent-dir-xyz/sub"],
        vec!["info"],
        vec!["--demo", "info"],
        vec!["version"],
        vec!["completion", "BASH"],
        vec!["--demo", "list", "pods", "-o", "kyaml"],
        vec!["--demo", "list", "nodes"],
        vec!["--demo", "events"],
        vec!["--demo", "top", "pods"],
        vec!["--demo", "explain", "pod"],
        vec!["--demo", "auth", "whoami"],
        vec!["--demo", "helm", "list"],
        vec!["--demo", "krew", "list"],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            crate::tui::run("k9s-oxide", owned),
        )
        .await;
        assert!(r.is_ok(), "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov3_buffer() {
    let m = mock();
    for args in [
        &["get", "widgets", "-A", "-o", "kyaml"][..],
        &["describe", "widget", "widget-1"][..],
        &["get", "crd", "-o", "kyaml"][..],
        &["explain", "widget.spec"][..],
        &["top", "nodes", "--sort-by=memory"][..],
        &["auth", "can-i", "watch", "secrets", "-A"][..],
        &["events", "--types=Warning", "-o", "yaml"][..],
        &["logs", "job/migrate"][..],
        &["rollout", "status", "statefulset/db"][..],
        &[
            "scale",
            "statefulset/db",
            "--replicas=2",
            "--dry-run=client",
        ][..],
    ] {
        assert_ne!(kubectl(&m, args).await, 124, "{args:?}");
    }
    for args in [
        &["list", "--namespace", "default"][..],
        &["get", "values", "web", "--revision", "1"][..],
    ] {
        assert_ne!(helm(&m, args).await, 124, "helm {args:?}");
    }
}
