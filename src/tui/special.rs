// SPDX-License-Identifier: Apache-2.0
//! Special views: pulses/metrics/rbac/helm/xray (split from tui.rs, #87).

use super::*;
use crate::types as t;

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
            if let Some(path) = app.dir_path.clone() {
                // `:dir <path>` browses manifests there (#156).
                let mut rows = Vec::new();
                let mut stack = vec![std::path::PathBuf::from(&path)];
                while let Some(dir) = stack.pop() {
                    if rows.len() >= 10_000 {
                        break;
                    }
                    if let Ok(mut entries) = tokio::fs::read_dir(&dir).await {
                        while let Ok(Some(entry)) = entries.next_entry().await {
                            let entry_path = entry.path();
                            let is_dir =
                                entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
                            if is_dir {
                                stack.push(entry_path);
                            } else if entry_path
                                .extension()
                                .is_some_and(|e| e == "yaml" || e == "yml" || e == "json")
                            {
                                rows.push(vec![
                                    entry.file_name().to_string_lossy().into_owned(),
                                    entry_path.display().to_string(),
                                    "manifest".into(),
                                ]);
                            }
                        }
                    }
                }
                rows.sort();
                if rows.is_empty() {
                    app.status = format!("no manifests (.yaml/.yml/.json) under {path}");
                }
                app.synthetic = Some((vec!["NAME".into(), "PATH".into(), "TYPE".into()], rows));
            } else {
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
        }
        Some(SpecialView::ScreenDumps) => {
            let dir = screen_dump_dir(&runtime.cli, runtime.screen_dump_dir.as_deref());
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
                    let reference = crate::types::ObjectRef::parse(val);
                    let name = val.as_str().or(reference.name).or(reference.claim_name);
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
    // Metadata-only list + decoded-row cache keyed by
    // resourceVersion: a refresh must not re-download and
    // re-decode every release payload (k9s #4526). Demo and
    // metadata-list failures fall back to the full list.
    let gvr = crate::resource::Gvr::new("", "v1", "secrets");
    let mut secrets: Vec<serde_json::Value> = Vec::new();
    if !runtime.demo
        && let Some(client) = runtime.client.clone()
        && let Ok(metas) = client
            .list_metadata_selector(&gvr, ns, Some("owner=helm"))
            .await
    {
        let mut seen = std::collections::HashSet::new();
        for meta in &metas {
            let key = format!(
                "{}/{}",
                obj_namespace(meta),
                meta.pointer("/metadata/uid")
                    .and_then(|v| v.as_str())
                    .unwrap_or_else(|| obj_name(meta))
            );
            seen.insert(key.clone());
            let rv = meta
                .pointer("/metadata/resourceVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if runtime
                .helm_cache
                .get(&key)
                .is_some_and(|(cached_rv, _)| *cached_rv == rv && !rv.is_empty())
            {
                continue;
            }
            if let Ok(secret) = client
                .get(&gvr, Some(obj_namespace(meta)), obj_name(meta))
                .await
            {
                secrets.push(secret);
            }
        }
        runtime.helm_cache.retain(|k, _| seen.contains(k));
        // Rows come from cache below; freshly fetched secrets
        // update it. Encode cached rows as synthetic secrets
        // is avoided by handling rows directly.
        let mut rows: Vec<Vec<String>> = runtime
            .helm_cache
            .values()
            .map(|(_, row)| row.clone())
            .collect();
        for secret in &secrets {
            if let Some(row) = helm_row(app, secret) {
                let key = format!(
                    "{}/{}",
                    obj_namespace(secret),
                    secret
                        .pointer("/metadata/uid")
                        .and_then(|v| v.as_str())
                        .unwrap_or_else(|| obj_name(secret))
                );
                let rv = secret
                    .pointer("/metadata/resourceVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                runtime.helm_cache.insert(key, (rv, row.clone()));
                rows.push(row);
            }
        }
        finish_helm_rows(app, rows);
        return;
    }
    let secrets = list_or_demo_selector(runtime, "", "v1", "secrets", ns, "owner=helm").await;
    let rows = secrets.iter().filter_map(|s| helm_row(app, s)).collect();
    finish_helm_rows(app, rows);
}

fn helm_row(app: &App, secret: &serde_json::Value) -> Option<Vec<String>> {
    let secret_typed = t::Secret::parse(secret);
    if secret_typed.type_ != Some("helm.sh/release.v1") {
        return None;
    }
    let release = secret_typed
        .data_value("release")
        .and_then(decode_helm_release)
        .map(|r| t::HelmRelease::parse(&r));
    let (name, chart, version, status) = match &release {
        Some(r) => (
            r.name().to_string(),
            r.chart_metadata()
                .map(|m| m.name().to_string())
                .unwrap_or_default(),
            r.version.map(|v| v.to_string()).unwrap_or_default(),
            r.status().to_string(),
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
        return None;
    }
    Some(vec![
        obj_namespace(secret).to_string(),
        name,
        chart,
        version,
        status,
    ])
}

fn finish_helm_rows(app: &mut App, mut rows: Vec<Vec<String>>) {
    rows.sort();
    rows.dedup();
    if app.special == Some(SpecialView::Helm) {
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

/// Helm release secret `data.release` as served by the API:
/// base64(base64(gzip(json))) — the outer layer is the Secret's
/// own base64, the inner payload is Helm's. Reuse the helm
/// decoder for the inner payload (#123); fall back to treating
/// the value itself as the payload for demo/legacy fixtures
/// stored as base64(gzip(json)).
pub(crate) fn decode_helm_release(encoded: &str) -> Option<serde_json::Value> {
    if let Some(payload) = crate::util::base64_decode(encoded.trim())
        && let Ok(payload) = String::from_utf8(payload)
        && let Some(release) = crate::helm::decode_release_payload(payload.trim())
    {
        return Some(release);
    }
    crate::helm::decode_release_payload(encoded.trim())
}

pub(crate) async fn load_xray(app: &mut App, runtime: &mut Runtime) {
    let Some(root) = app.target_obj() else {
        // `:xray <resource>` (#140): tree every object of that
        // resource type in the current scope.
        let gvr = app.def.gvr.clone();
        let kind = app.def.kind.clone();
        let scope_ns = app.scope.as_option().map(|s| s.to_string());
        let roots = list_or_demo(
            runtime,
            &gvr.group,
            &gvr.version,
            &gvr.resource,
            scope_ns.as_deref(),
        )
        .await;
        let mut lines = Vec::new();
        // Child lists fetched once per namespace, shared by
        // every root (was 3-4 full LISTs per root x 100).
        let mut cache: std::collections::HashMap<String, XrayLists> = Default::default();
        for root in roots.iter().take(100) {
            let ns = obj_namespace(root).to_string();
            let name = obj_name(root).to_string();
            lines.push(format!("{kind} {ns}/{name}"));
            if !cache.contains_key(&ns) {
                let lists = xray_lists(runtime, &ns).await;
                cache.insert(ns.clone(), lists);
            }
            let lists = &cache[&ns];
            xray_children(lists, &ns, &name, &kind, &mut lines);
            xray_related(lists, root, &ns, &kind, &mut lines);
        }
        if lines.is_empty() {
            lines.push(format!("no {} found in scope", gvr.resource));
        }
        app.synthetic = Some((
            vec!["XRAY".into()],
            lines.into_iter().map(|l| vec![l]).collect(),
        ));
        return;
    };
    // ensure namespace doesn't corrupt scope (e.g. "all" literal) (#140)
    let ns = match obj_namespace(&root) {
        "all" => "default".to_string(),
        other => other.to_string(),
    };
    let name = obj_name(&root).to_string();
    let kind = t::KubeObject::parse(&root)
        .kind
        .unwrap_or(&app.def.kind)
        .to_string();
    let mut lines = vec![format!("{kind} {ns}/{name}")];
    let lists = xray_lists(runtime, &ns).await;
    xray_children(&lists, &ns, &name, &kind, &mut lines);
    xray_related(&lists, &root, &ns, &kind, &mut lines);
    if lines.len() == 1 {
        lines.push("  (no children found)".into());
    }
    app.synthetic = Some((
        vec!["XRAY".into()],
        lines.into_iter().map(|l| vec![l]).collect(),
    ));
}

struct XrayLists {
    replicasets: Vec<serde_json::Value>,
    pods: Vec<serde_json::Value>,
    jobs: Vec<serde_json::Value>,
}

async fn xray_lists(runtime: &Runtime, ns: &str) -> XrayLists {
    let scope = if ns.is_empty() { None } else { Some(ns) };
    XrayLists {
        replicasets: list_or_demo(runtime, "apps", "v1", "replicasets", scope).await,
        pods: list_or_demo(runtime, "", "v1", "pods", scope).await,
        jobs: list_or_demo(runtime, "batch", "v1", "jobs", scope).await,
    }
}

fn xray_children(lists: &XrayLists, ns: &str, name: &str, kind: &str, lines: &mut Vec<String>) {
    // Children: pods/replicasets owned by or labeled for the root.
    for (items, child_kind) in [
        (&lists.replicasets, "ReplicaSet"),
        (&lists.pods, "Pod"),
        (&lists.jobs, "Job"),
    ] {
        for item in items {
            let owned = t::KubeObject::parse(item)
                .metadata
                .owner_references
                .map(|owners| {
                    owners
                        .iter()
                        .any(|o| o.name == Some(name) && o.kind.is_none_or(|k| k == kind))
                })
                .unwrap_or(false);
            let labeled = !name.is_empty() && obj_name(item).starts_with(name);
            // The root itself matches the prefix test (a Pod is
            // not its own child, #124).
            let is_root = child_kind == kind && obj_name(item) == name && obj_namespace(item) == ns;
            if (owned || labeled) && !is_root {
                lines.push(format!(
                    "  └─ {child_kind} {}/{}",
                    obj_namespace(item),
                    obj_name(item)
                ));
                if child_kind == "Pod"
                    && let Some(containers) = t::Pod::parse(item).spec.containers
                {
                    for container in &containers {
                        lines.push(format!(
                            "       └─ Container {} ({})",
                            container.name.unwrap_or(""),
                            container.image.unwrap_or("")
                        ));
                    }
                }
            }
        }
    }
}

fn xray_related(
    lists: &XrayLists,
    root: &serde_json::Value,
    ns: &str,
    kind: &str,
    lines: &mut Vec<String>,
) {
    // Service -> pods via selector; Ingress -> backend services;
    // Pod -> node/serviceaccount.
    if kind == "Service"
        && let Some(Some(selector)) = t::Service::parse(root).spec.selector
    {
        for pod in &lists.pods {
            let labels = t::KubeObject::parse(pod).metadata.labels;
            let matches = labels.as_ref().is_some_and(|labels| {
                selector
                    .iter()
                    .all(|(k, v)| labels.get(k).copied().flatten() == *v)
            });
            if matches {
                lines.push(format!("  └─ Pod {}/{}", obj_namespace(pod), obj_name(pod)));
            }
        }
    }
    if kind == "Ingress"
        && let Some(rules) = t::Ingress::parse(root).spec.rules
    {
        for rule in &rules {
            if let Some(paths) = rule.http.as_ref().and_then(|h| h.paths.as_ref()) {
                for path in paths {
                    if let Some(svc) = path
                        .backend
                        .as_ref()
                        .and_then(|b| b.service.as_ref())
                        .and_then(|s| s.name)
                    {
                        lines.push(format!("  └─ Service {ns}/{svc}"));
                    }
                }
            }
        }
    }
    if kind == "Pod" {
        let pod = t::Pod::parse(root);
        if let Some(node) = pod.spec.node_name {
            lines.push(format!("  └─ Node {node}"));
        }
        if let Some(sa) = pod.spec.service_account_name {
            lines.push(format!("  └─ ServiceAccount {ns}/{sa}"));
        }
    }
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
            let pod = t::Pod::parse(p);
            if pod.status.phase != Some("Running") {
                return false;
            }
            // containerStatuses absent/wrong-typed reads as
            // the empty vec here; both took the `_ => true`
            // arm in the old pointer walk.
            let statuses = &pod.status.container_statuses;
            statuses.is_empty() || statuses.iter().all(|c| c.ready)
        })
        .count();
    let warnings = events
        .iter()
        .filter(|e| t::Event::parse(e).and_then(|ev| ev.type_) == Some("Warning"))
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
        let binding_typed = t::RoleBinding::parse(binding);
        let role = binding_typed
            .role_ref
            .as_ref()
            .and_then(|r| r.name)
            .unwrap_or("");
        if let Some(subjects) = &binding_typed.subjects {
            for subject in subjects {
                let kind = subject.kind.unwrap_or("");
                let subject_name = subject.name.unwrap_or("");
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
        if let Some(owners) = t::KubeObject::parse(&root).metadata.owner_references {
            for owner in &owners {
                rows.push(vec![
                    "owner".into(),
                    owner.kind.unwrap_or("").into(),
                    owner.name.unwrap_or("").into(),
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
        if let Some(containers) = t::Pod::parse(pod).spec.containers {
            for container in &containers {
                rows.push(vec![
                    obj_namespace(pod).to_string(),
                    obj_name(pod).to_string(),
                    container.name.unwrap_or("").to_string(),
                    container.image.unwrap_or("").to_string(),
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
    fn decode_helm_release_real_helm_v3_secret() {
        // base64(base64(gzip(json))) as a real Helm v3 Secret
        // serves it (#123); the demo fixture is the same shape.
        let encoded = "SDRzSUFBQUFBQUFDQTFXTlFRNUFNQlJFcnlLelJrSjNidlBwRnhMYXB2MklTTyt1YXNOeTNudkpYREMwTXJvQ0IvY29DK3pzdzJ4TklpcXRSd1pIUXk0MGo3UXQ4bFN6R1cxQ0Y0S1FiT0cxYnJFbmE4VGtoNG04NUdCbElVMUNlWHkrcWpmNVBhS3AyMW9oeG5nRExZMjZiSmNBQUFBPQ==";
        let release = decode_helm_release(encoded).expect("real helm payload decodes");
        assert_eq!(release["name"], "web");
        assert_eq!(release["version"], 3);
        assert_eq!(release["info"]["status"], "deployed");
        assert_eq!(release["chart"]["metadata"]["name"], "web-chart");
    }

    #[test]
    fn decode_helm_release_rejects_garbage() {
        assert!(decode_helm_release("not-base64!!").is_none());
        assert!(decode_helm_release("aGVsbG8=").is_none()); // "hello", not gzip
    }
}
