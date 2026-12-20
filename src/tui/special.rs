// SPDX-License-Identifier: Apache-2.0
//! Special views: pulses/metrics/rbac/helm/xray (split from tui.rs, #87).

use super::*;

pub(crate) async fn load_special(app: &mut App, runtime: &mut Runtime) {
    let ns = app.scope.as_option().map(|s| s.to_string());
    match app.special {
        Some(SpecialView::Pulses) => load_special_pulses(app, runtime, ns.as_deref()).await,
        Some(SpecialView::Cpu) | Some(SpecialView::Memory) => {
            load_special_metrics(app, runtime, ns.as_deref()).await
        }
        Some(SpecialView::Rbac) | Some(SpecialView::Users) | Some(SpecialView::Groups) => {
            load_special_rbac(app, runtime, ns.as_deref()).await
        }
        Some(SpecialView::Dirs) => {
            let mut rows = Vec::new();
            for (label, dirs) in [
                ("config", crate::config::config_dirs()),
                ("data", crate::config::data_dirs()),
            ] {
                for dir in dirs {
                    rows.push(vec![
                        label.to_string(),
                        dir.display().to_string(),
                        if tokio::fs::try_exists(&dir).await.unwrap_or(false) {
                            "exists".into()
                        } else {
                            "missing".into()
                        },
                    ]);
                }
            }
            app.synthetic = Some((vec!["TYPE".into(), "PATH".into(), "STATUS".into()], rows));
        }
        Some(SpecialView::ScreenDumps) => {
            let dir = screen_dump_dir(&runtime.cli);
            let mut rows = Vec::new();
            if let Ok(mut entries) = tokio::fs::read_dir(&dir).await {
                while rows.len() < 10_000
                    && let Ok(Some(entry)) = entries.next_entry().await
                {
                    rows.push(vec![
                        entry.file_name().to_string_lossy().into_owned(),
                        entry.path().display().to_string(),
                    ]);
                }
            }
            rows.sort();
            app.synthetic = Some((vec!["NAME".into(), "PATH".into()], rows));
        }
        Some(SpecialView::Helm) | Some(SpecialView::HelmHistory) => {
            load_helm(app, runtime, ns.as_deref()).await;
        }
        Some(SpecialView::Xrays) => {
            load_xray(app, runtime).await;
        }
        Some(SpecialView::Sanitizers) => load_special_sanitizers(app, runtime, ns.as_deref()).await,
        Some(SpecialView::FastForwards) => {
            let rows = runtime
                .fast_forwards
                .iter()
                .map(|f| {
                    vec![
                        f.namespace.clone(),
                        f.target.clone(),
                        f.local.to_string(),
                        f.remote.to_string(),
                    ]
                })
                .collect();
            app.synthetic = Some((
                vec![
                    "NAMESPACE".into(),
                    "TARGET".into(),
                    "LOCAL".into(),
                    "REMOTE".into(),
                ],
                rows,
            ));
            if runtime.fast_forwards.is_empty() {
                app.status =
                    "no fastforwards.yaml found (list of namespace/pod/local/remote)".into();
            }
        }
        Some(SpecialView::Benchmarks) => {
            app.synthetic = Some((
                vec!["BENCHMARK".into()],
                vec![vec![
                    "press b on a service to benchmark it (hey-style HTTP load)".into(),
                ]],
            ));
        }
        Some(SpecialView::References) => load_special_references(app, runtime).await,
        Some(SpecialView::Scans) => load_special_scans(app, runtime, ns.as_deref()).await,
        _ => {}
    }
}

pub(crate) fn collect_refs(value: &serde_json::Value, rows: &mut Vec<Vec<String>>) {
    if rows.len() >= 10_000 {
        return;
    }
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map {
                let kind = match key.as_str() {
                    "configMap" => Some("ConfigMap"),
                    "secret" => Some("Secret"),
                    "secretName" => Some("Secret"),
                    "serviceAccountName" => Some("ServiceAccount"),
                    "persistentVolumeClaim" => Some("PersistentVolumeClaim"),
                    "claimName" => Some("PersistentVolumeClaim"),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let name = val
                        .as_str()
                        .or_else(|| val.get("name").and_then(|v| v.as_str()))
                        .or_else(|| val.get("claimName").and_then(|v| v.as_str()));
                    if let Some(name) = name {
                        rows.push(vec!["references".into(), kind.into(), name.into()]);
                    }
                }
                collect_refs(val, rows);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_refs(item, rows);
            }
        }
        _ => {}
    }
}

pub(crate) async fn load_helm(app: &mut App, runtime: &mut Runtime, ns: Option<&str>) {
    let secrets = list_or_demo(runtime, "", "v1", "secrets", ns).await;
    let mut rows = Vec::new();
    for secret in &secrets {
        if secret.get("type").and_then(|v| v.as_str()) != Some("helm.sh/release.v1") {
            continue;
        }
        let release = secret
            .pointer("/data/release")
            .and_then(|v| v.as_str())
            .and_then(decode_helm_release);
        let (name, chart, version, status) = match &release {
            Some(r) => (
                r.get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                r.pointer("/chart/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                r.get("version")
                    .and_then(|v| v.as_u64())
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                r.pointer("/info/status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            ),
            None => (
                obj_name(secret).to_string(),
                String::new(),
                String::new(),
                "undecoded".into(),
            ),
        };
        if app.special == Some(SpecialView::HelmHistory)
            && let Some(ctx) = &app.synthetic_context
            && (obj_name(ctx) != name || obj_namespace(ctx) != obj_namespace(secret))
        {
            continue;
        }
        rows.push(vec![
            obj_namespace(secret).to_string(),
            name,
            chart,
            version,
            status,
        ]);
    }
    rows.sort();
    if app.special == Some(SpecialView::Helm) {
        // Latest revision per release only (k9s #4375); history
        // view keeps every revision.
        let mut latest: std::collections::HashMap<(String, String), Vec<String>> =
            std::collections::HashMap::new();
        for row in rows {
            let key = (row[0].clone(), row[1].clone());
            let rev: u64 = row[3].parse().unwrap_or(0);
            match latest.get(&key) {
                Some(existing) if existing[3].parse::<u64>().unwrap_or(0) >= rev => {}
                _ => {
                    latest.insert(key, row);
                }
            }
        }
        rows = latest.into_values().collect();
        rows.sort();
    }
    app.synthetic = Some((
        vec![
            "NAMESPACE".into(),
            "NAME".into(),
            "CHART".into(),
            "REVISION".into(),
            "STATUS".into(),
        ],
        rows,
    ));
}

/// Helm release secret: base64(gzip(base64(json))).
pub(crate) fn decode_helm_release(encoded: &str) -> Option<serde_json::Value> {
    use std::io::Read;
    let gz = crate::util::base64_decode(encoded)?;
    let decoder = flate2::read::GzDecoder::new(&gz[..]);
    // Cap decompression: a crafted helm secret must not gzip-bomb us.
    let mut inner = String::new();
    decoder
        .take(16 * 1024 * 1024)
        .read_to_string(&mut inner)
        .ok()?;
    let json_bytes = crate::util::base64_decode(inner.trim())?;
    serde_json::from_slice(&json_bytes).ok()
}

pub(crate) async fn load_xray(app: &mut App, runtime: &mut Runtime) {
    let Some(root) = app.target_obj() else {
        app.synthetic = Some((
            vec!["RESOURCE".into()],
            vec![vec!["select a resource first, then :xray".into()]],
        ));
        return;
    };
    let ns = obj_namespace(&root).to_string();
    let name = obj_name(&root).to_string();
    let kind = root
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or(&app.def.kind)
        .to_string();
    let mut lines = vec![format!("{kind} {ns}/{name}")];
    // Children: pods/replicasets owned by or labeled for the root.
    for (group, version, resource, child_kind) in [
        ("apps", "v1", "replicasets", "ReplicaSet"),
        ("", "v1", "pods", "Pod"),
        ("batch", "v1", "jobs", "Job"),
    ] {
        let items = list_or_demo(
            runtime,
            group,
            version,
            resource,
            if ns.is_empty() { None } else { Some(&ns) },
        )
        .await;
        for item in items {
            let owned = item
                .pointer("/metadata/ownerReferences")
                .and_then(|v| v.as_array())
                .map(|owners| {
                    owners.iter().any(|o| {
                        o.get("name").and_then(|v| v.as_str()) == Some(&name)
                            && o.get("kind")
                                .and_then(|v| v.as_str())
                                .is_none_or(|k| k == kind)
                    })
                })
                .unwrap_or(false);
            let labeled = !name.is_empty() && obj_name(&item).starts_with(&name);
            if owned || labeled {
                lines.push(format!(
                    "  └─ {child_kind} {}/{}",
                    obj_namespace(&item),
                    obj_name(&item)
                ));
                if child_kind == "Pod"
                    && let Some(containers) =
                        item.pointer("/spec/containers").and_then(|v| v.as_array())
                {
                    for container in containers {
                        lines.push(format!(
                            "       └─ Container {} ({})",
                            container.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                            container
                                .get("image")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                        ));
                    }
                }
            }
        }
    }
    // Service -> pods via selector; Ingress -> backend services;
    // Pod -> node/serviceaccount.
    if kind == "Service"
        && let Some(selector) = root.pointer("/spec/selector").and_then(|v| v.as_object())
    {
        let pods = list_or_demo(runtime, "", "v1", "pods", Some(&ns)).await;
        for pod in pods {
            let labels = pod.pointer("/metadata/labels").and_then(|v| v.as_object());
            let matches = labels.is_some_and(|labels| {
                selector
                    .iter()
                    .all(|(k, v)| labels.get(k).and_then(|x| x.as_str()) == v.as_str())
            });
            if matches {
                lines.push(format!(
                    "  └─ Pod {}/{}",
                    obj_namespace(&pod),
                    obj_name(&pod)
                ));
            }
        }
    }
    if kind == "Ingress"
        && let Some(rules) = root.pointer("/spec/rules").and_then(|v| v.as_array())
    {
        for rule in rules {
            if let Some(paths) = rule.pointer("/http/paths").and_then(|v| v.as_array()) {
                for path in paths {
                    if let Some(svc) = path
                        .pointer("/backend/service/name")
                        .and_then(|v| v.as_str())
                    {
                        lines.push(format!("  └─ Service {ns}/{svc}"));
                    }
                }
            }
        }
    }
    if kind == "Pod" {
        if let Some(node) = root.pointer("/spec/nodeName").and_then(|v| v.as_str()) {
            lines.push(format!("  └─ Node {node}"));
        }
        if let Some(sa) = root
            .pointer("/spec/serviceAccountName")
            .and_then(|v| v.as_str())
        {
            lines.push(format!("  └─ ServiceAccount {ns}/{sa}"));
        }
    }
    if lines.len() == 1 {
        lines.push("  (no children found)".into());
    }
    app.synthetic = Some((
        vec!["XRAY".into()],
        lines.into_iter().map(|l| vec![l]).collect(),
    ));
}

pub(crate) async fn load_special_pulses(app: &mut App, runtime: &mut Runtime, ns: Option<&str>) {
    let pods = list_or_demo(runtime, "", "v1", "pods", ns).await;
    let nodes = list_or_demo(runtime, "", "v1", "nodes", None).await;
    let namespaces = list_or_demo(runtime, "", "v1", "namespaces", None).await;
    let deployments = list_or_demo(runtime, "apps", "v1", "deployments", ns).await;
    let events = list_or_demo(runtime, "", "v1", "events", ns).await;
    let running = pods
        .iter()
        .filter(|p| {
            if p.pointer("/status/phase").and_then(|v| v.as_str()) != Some("Running") {
                return false;
            }
            match p
                .pointer("/status/containerStatuses")
                .and_then(|v| v.as_array())
            {
                Some(s) if !s.is_empty() => s
                    .iter()
                    .all(|c| c.get("ready").and_then(|v| v.as_bool()) == Some(true)),
                _ => true,
            }
        })
        .count();
    let warnings = events
        .iter()
        .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("Warning"))
        .count();
    let mut rows = vec![
        vec!["Pods".into(), format!("{running}/{} running", pods.len())],
        vec!["Nodes".into(), format!("{}", nodes.len())],
        vec!["Namespaces".into(), format!("{}", namespaces.len())],
        vec!["Deployments".into(), format!("{}", deployments.len())],
        vec!["Warning events".into(), format!("{warnings}")],
    ];
    // Gateway API alongside Ingress (k9s #4271); absent CRDs
    // list empty and are omitted.
    let gateways = list_or_demo(runtime, "gateway.networking.k8s.io", "v1", "gateways", ns).await;
    if !gateways.is_empty() {
        rows.push(vec!["Gateways".into(), format!("{}", gateways.len())]);
    }
    let routes = list_or_demo(runtime, "gateway.networking.k8s.io", "v1", "httproutes", ns).await;
    if !routes.is_empty() {
        rows.push(vec!["HTTPRoutes".into(), format!("{}", routes.len())]);
    }
    let ingresses = list_or_demo(runtime, "networking.k8s.io", "v1", "ingresses", ns).await;
    if !ingresses.is_empty() {
        rows.push(vec!["Ingresses".into(), format!("{}", ingresses.len())]);
    }
    app.synthetic = Some((vec!["RESOURCE".into(), "STATUS".into()], rows));
}

pub(crate) async fn load_special_metrics(app: &mut App, runtime: &mut Runtime, ns: Option<&str>) {
    let by_cpu = app.special == Some(SpecialView::Cpu);
    let pods = list_or_demo(runtime, "", "v1", "pods", ns).await;
    if let Some(client) = &runtime.client {
        app.metrics = client.metrics("pods", ns).await;
    }
    let mut rows: Vec<Vec<String>> = pods
        .iter()
        .map(|pod| {
            let key = format!("{}/{}", obj_namespace(pod), obj_name(pod));
            let (cpu, mem) = app
                .metrics
                .get(&key)
                .cloned()
                .unwrap_or_else(|| ("n/a".into(), "n/a".into()));
            vec![
                obj_namespace(pod).to_string(),
                obj_name(pod).to_string(),
                cpu,
                mem,
            ]
        })
        .collect();
    rows.sort_by(|a, b| {
        let idx = if by_cpu { 2 } else { 3 };
        let value = |row: &Vec<String>| {
            if row[idx] == "n/a" {
                None
            } else if by_cpu {
                Some(crate::util::parse_cpu_millis(&row[idx]))
            } else {
                Some(crate::util::parse_memory_bytes(&row[idx]))
            }
        };
        match (value(a), value(b)) {
            (Some(x), Some(y)) => y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a[1].cmp(&b[1]),
        }
    });
    app.synthetic = Some((
        vec![
            "NAMESPACE".into(),
            "NAME".into(),
            "CPU".into(),
            "MEM".into(),
        ],
        rows,
    ));
}

pub(crate) async fn load_special_rbac(app: &mut App, runtime: &mut Runtime, ns: Option<&str>) {
    let bindings = list_or_demo(
        runtime,
        "rbac.authorization.k8s.io",
        "v1",
        "rolebindings",
        ns,
    )
    .await;
    let cluster_bindings = list_or_demo(
        runtime,
        "rbac.authorization.k8s.io",
        "v1",
        "clusterrolebindings",
        None,
    )
    .await;
    let mut rows = Vec::new();
    for binding in bindings.iter().chain(cluster_bindings.iter()) {
        let role = binding
            .pointer("/roleRef/name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(subjects) = binding.get("subjects").and_then(|v| v.as_array()) {
            for subject in subjects {
                let kind = subject.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                let subject_name = subject.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let include = match app.special {
                    Some(SpecialView::Users) => kind == "User",
                    Some(SpecialView::Groups) => kind == "Group",
                    _ => true,
                };
                if include {
                    rows.push(vec![
                        kind.to_string(),
                        subject_name.to_string(),
                        role.to_string(),
                        obj_namespace(binding).to_string(),
                        obj_name(binding).to_string(),
                    ]);
                }
            }
        }
    }
    rows.sort();
    rows.dedup();
    app.synthetic = Some((
        vec![
            "KIND".into(),
            "SUBJECT".into(),
            "ROLE".into(),
            "NAMESPACE".into(),
            "BINDING".into(),
        ],
        rows,
    ));
}

pub(crate) async fn load_special_sanitizers(
    app: &mut App,
    runtime: &mut Runtime,
    ns: Option<&str>,
) {
    let mut rows = Vec::new();
    for (group, version, resource) in [
        ("", "v1", "pods"),
        ("", "v1", "services"),
        ("apps", "v1", "deployments"),
        ("apps", "v1", "statefulsets"),
        ("", "v1", "namespaces"),
    ] {
        // Namespaces are cluster-scoped: listing them inside a
        // namespace scope always errors/empties.
        let scope = if resource == "namespaces" { None } else { ns };
        let objects = list_or_demo(runtime, group, version, resource, scope).await;
        let def = crate::resource::registry()
            .into_iter()
            .find(|d| d.gvr.resource == resource)
            .unwrap();
        for mut issue in crate::app::sanitize(&def, &objects) {
            issue.insert(0, resource.to_string());
            rows.push(issue);
        }
    }
    rows.sort_by(|a, b| {
        let rank = |row: &Vec<String>| match row.get(1).map(|s| s.as_str()) {
            Some("WARN") => 0,
            Some("INFO") => 1,
            _ => 2,
        };
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
    if rows.is_empty() {
        rows.push(vec![
            "-".into(),
            "OK".into(),
            "".into(),
            "".into(),
            "no issues found".into(),
        ]);
    }
    app.synthetic = Some((
        vec![
            "RESOURCE".into(),
            "LEVEL".into(),
            "NAMESPACE".into(),
            "NAME".into(),
            "ISSUE".into(),
        ],
        rows,
    ));
}

pub(crate) async fn load_special_references(app: &mut App, _runtime: &mut Runtime) {
    let mut rows = Vec::new();
    if let Some(root) = app.target_obj() {
        if let Some(owners) = root
            .pointer("/metadata/ownerReferences")
            .and_then(|v| v.as_array())
        {
            for owner in owners {
                rows.push(vec![
                    "owner".into(),
                    owner
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    owner
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ]);
            }
        }
        collect_refs(&root, &mut rows);
    }
    if rows.is_empty() {
        rows.push(vec![
            "-".into(),
            "-".into(),
            "select a resource first".into(),
        ]);
    }
    rows.sort();
    rows.dedup();
    app.synthetic = Some((vec!["RELATION".into(), "KIND".into(), "NAME".into()], rows));
}

pub(crate) async fn load_special_scans(app: &mut App, runtime: &mut Runtime, ns: Option<&str>) {
    let pods = list_or_demo(runtime, "", "v1", "pods", ns).await;
    let mut rows = Vec::new();
    for pod in &pods {
        if let Some(containers) = pod.pointer("/spec/containers").and_then(|v| v.as_array()) {
            for container in containers {
                rows.push(vec![
                    obj_namespace(pod).to_string(),
                    obj_name(pod).to_string(),
                    container
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    container
                        .get("image")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                ]);
            }
        }
    }
    rows.sort();
    rows.dedup();
    app.synthetic = Some((
        vec![
            "NAMESPACE".into(),
            "POD".into(),
            "CONTAINER".into(),
            "IMAGE".into(),
        ],
        rows,
    ));
    app.status = "enter scans image with trivy/grype if installed".into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collect_refs_finds_workload_references() {
        let obj = json!({"spec": {"template": {"spec": {
            "serviceAccountName": "web-sa",
            "containers": [{"envFrom": [{"configMap": {"name": "cfg"}}, {"secret": {"name": "sec"}}],
                            "volumeMounts": []}],
            "volumes": [{"persistentVolumeClaim": {"claimName": "data"}}]
        }}}});
        let mut rows = Vec::new();
        collect_refs(&obj, &mut rows);
        let flat: Vec<String> = rows.iter().map(|r| r.join("/")).collect();
        assert!(flat.iter().any(|r| r.contains("ConfigMap/cfg")), "{flat:?}");
        assert!(flat.iter().any(|r| r.contains("Secret/sec")), "{flat:?}");
        assert!(
            flat.iter().any(|r| r.contains("ServiceAccount/web-sa")),
            "{flat:?}"
        );
        assert!(
            flat.iter()
                .any(|r| r.contains("PersistentVolumeClaim/data")),
            "{flat:?}"
        );
    }

    #[test]
    fn decode_helm_release_rejects_garbage() {
        assert!(decode_helm_release("not-base64!!").is_none());
        assert!(decode_helm_release("aGVsbG8=").is_none()); // "hello", not gzip
    }
}
