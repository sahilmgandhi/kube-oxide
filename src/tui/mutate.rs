// SPDX-License-Identifier: Apache-2.0
//! Mutations, bulk delete, plugins (split from tui.rs, #87).

use super::*;

pub(crate) async fn apply_mutation(app: &mut App, runtime: &mut Runtime, mutation: Mutation) {
    // Cronjob trigger/suspend honor marked rows (k9s #4254).
    if matches!(
        mutation,
        Mutation::TriggerCronJob | Mutation::ToggleSuspendCronJob
    ) && !app.marked.is_empty()
    {
        let objects = app.marked_objects();
        let count = objects.len();
        for obj in objects {
            apply_mutation_to(app, runtime, mutation.clone(), obj, false).await;
        }
        app.marked.clear();
        app.status = format!("{} {count} marked cronjobs", mutation.label());
        load(app, runtime).await;
        return;
    }
    let Some(obj) = app.target_obj() else {
        return;
    };
    apply_mutation_to(app, runtime, mutation, obj, true).await;
}

pub(crate) async fn apply_mutation_to(
    app: &mut App,
    runtime: &mut Runtime,
    mutation: Mutation,
    obj: serde_json::Value,
    reload: bool,
) {
    let ns = obj_namespace(&obj).to_string();
    let name = obj_name(&obj).to_string();
    let label = mutation.label();
    if runtime.demo {
        app.status = format!("{label} {ns}/{name} (demo)");
        return;
    }
    let Some(client) = runtime.client.clone() else {
        return;
    };
    let ns_opt = if app.def.namespaced {
        Some(ns.as_str())
    } else {
        None
    };
    let result: Result<String> = async {
        if let Some(r) = mutation_a(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_b(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_c(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_d(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_e(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        unreachable!("mutation dispatch")
    }
    .await;
    match result {
        Ok(message) => app.status = message,
        Err(e) => app.error = Some(format!("{label} {name}: {e}")),
    }
    if reload {
        load(app, runtime).await;
    }
}

async fn mutation_a(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    _ns: &str,
    name: &str,
    _obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(
        mutation,
        Mutation::Restart | Mutation::Cordon(_) | Mutation::Drain | Mutation::Kill
    ) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::Restart => {
                let patch = restart_patch();
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!("restarting {name}"))
            }
            Mutation::Cordon(on) => {
                let patch = serde_json::json!({"spec": {"unschedulable": on}});
                client.merge_patch(&app.def.gvr, None, name, patch).await?;
                Ok(format!(
                    "{} {name}",
                    if *on { "cordoned" } else { "uncordoned" }
                ))
            }
            Mutation::Drain => {
                // Field-selector values cannot be escaped; a node
                // name carrying selector syntax must not widen
                // the eviction set.
                if name.is_empty()
                    || name
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace() || ",=()!".contains(c))
                {
                    anyhow::bail!("invalid node name for drain: {name:?}");
                }
                let patch = serde_json::json!({"spec": {"unschedulable": true}});
                client.merge_patch(&app.def.gvr, None, name, patch).await?;
                let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
                let pods = client
                    .list_field_selector(&pods_gvr, None, &format!("spec.nodeName={name}"))
                    .await?;
                let mut evicted = 0;
                let mut skipped = 0;
                for pod in &pods {
                    let pod_ns = obj_namespace(pod);
                    let pod_name = obj_name(pod);
                    let meta = crate::types::KubeObject::parse(pod).metadata;
                    let daemonset_owned = meta
                        .owner_references
                        .as_ref()
                        .map(|owners| owners.iter().any(|o| o.kind == Some("DaemonSet")))
                        .unwrap_or(false);
                    let mirror = meta.annotations.contains_key("kubernetes.io/config.mirror");
                    if daemonset_owned || mirror {
                        skipped += 1;
                        continue;
                    }
                    match client.evict_pod(pod_ns, pod_name).await {
                        Ok(()) => evicted += 1,
                        Err(_) => skipped += 1,
                    }
                }
                Ok(format!(
                    "draining {name}: evicted {evicted}, skipped {skipped}"
                ))
            }
            Mutation::Kill => {
                client.kill(&app.def.gvr, ns_opt, name).await?;
                Ok(format!("killed {name}"))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_b(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    ns: &str,
    name: &str,
    obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(
        mutation,
        Mutation::TriggerCronJob | Mutation::ToggleSuspendCronJob
    ) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::TriggerCronJob => {
                let template = obj
                    .pointer("/spec/jobTemplate")
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("cronjob has no jobTemplate"))?;
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let mut job = template;
                job["apiVersion"] = serde_json::json!("batch/v1");
                job["kind"] = serde_json::json!("Job");
                job["metadata"]["name"] =
                    serde_json::json!(crate::app::suffixed_name(name, &format!("-manual-{stamp}")));
                job["metadata"]["namespace"] = serde_json::json!(ns);
                if let Some(meta) = job.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("creationTimestamp");
                }
                let jobs_gvr = crate::resource::Gvr::new("batch", "v1", "jobs");
                let created = client.create(&jobs_gvr, Some(ns), job).await?;
                Ok(format!("triggered job {}", obj_name(&created)))
            }
            Mutation::ToggleSuspendCronJob => {
                let suspended = crate::types::CronJob::parse(obj).spec.suspend;
                let patch = serde_json::json!({"spec": {"suspend": !suspended}});
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!(
                    "{} {name}",
                    if suspended { "resumed" } else { "suspended" }
                ))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_c(
    _app: &App,
    client: &KubeClient,
    _ns_opt: Option<&str>,
    ns: &str,
    name: &str,
    obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(mutation, Mutation::RerunJob) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::RerunJob => {
                let mut job = obj.clone();
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if let Some(meta) = job.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.insert(
                        "name".into(),
                        serde_json::json!(crate::app::suffixed_name(
                            name,
                            &format!("-rerun-{stamp}"),
                        )),
                    );
                    for key in [
                        "uid",
                        "resourceVersion",
                        "creationTimestamp",
                        "managedFields",
                        "generation",
                    ] {
                        meta.remove(key);
                    }
                }
                if let Some(spec) = job.get_mut("spec").and_then(|s| s.as_object_mut()) {
                    spec.remove("selector");
                    if let Some(template_meta) = spec
                        .get_mut("template")
                        .and_then(|t| t.get_mut("metadata"))
                        .and_then(|m| m.as_object_mut())
                        && let Some(labels) = template_meta
                            .get_mut("labels")
                            .and_then(|l| l.as_object_mut())
                    {
                        labels.remove("controller-uid");
                        labels.remove("job-name");
                    }
                }
                if let Some(obj_map) = job.as_object_mut() {
                    obj_map.remove("status");
                }
                let jobs_gvr = crate::resource::Gvr::new("batch", "v1", "jobs");
                let created = client.create(&jobs_gvr, Some(ns), job).await?;
                Ok(format!("rerun as {}", obj_name(&created)))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_d(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    ns: &str,
    name: &str,
    _obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(mutation, Mutation::Rollback | Mutation::Label { .. }) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::Rollback => {
                // Find previous ReplicaSet for this deployment and restore
                // its pod template.
                let rs_gvr = crate::resource::Gvr::new("apps", "v1", "replicasets");
                let replicasets = client.list(&rs_gvr, Some(ns)).await?;
                let mut owned: Vec<&serde_json::Value> = replicasets
                    .iter()
                    .filter(|rs| {
                        crate::types::KubeObject::parse(rs)
                            .metadata
                            .owner_references
                            .map(|owners| {
                                owners
                                    .iter()
                                    .any(|o| o.kind == Some("Deployment") && o.name == Some(name))
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                owned.sort_by_key(|rs| {
                    crate::types::KubeObject::parse(rs)
                        .metadata
                        .annotation("deployment.kubernetes.io/revision")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0)
                });
                let previous = owned
                    .iter()
                    .rev()
                    .nth(1)
                    .ok_or_else(|| anyhow::anyhow!("no previous revision found"))?;
                let template = previous
                    .pointer("/spec/template")
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("previous RS has no template"))?;
                let patch = serde_json::json!({"spec": {"template": template}});
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!("rolled back {name}"))
            }
            Mutation::Label {
                key,
                value,
                annotate,
            } => {
                let field = if *annotate { "annotations" } else { "labels" };
                let patch = serde_json::json!({
                    "metadata": {field: {key.clone(): value.clone()}}
                });
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!(
                    "{} {name}: {key}={value}",
                    if *annotate { "annotated" } else { "labeled" }
                ))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_e(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    _ns: &str,
    name: &str,
    obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(mutation, Mutation::SetImage(_)) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::SetImage(spec) => {
                let (container, image) = spec
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("enter container=image"))?;
                let containers = obj
                    .pointer("/spec/template/spec/containers")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mut updated = containers.clone();
                let mut found = false;
                for c in updated.iter_mut() {
                    if crate::types::ObjectRef::parse(c).name == Some(container.trim()) {
                        c["image"] = serde_json::json!(image.trim());
                        found = true;
                    }
                }
                if !found {
                    anyhow::bail!("container {container} not found");
                }
                let patch = serde_json::json!({
                    "spec": {"template": {"spec": {"containers": updated}}}
                });
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!("set {name} {container}={image}"))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn bulk_delete(app: &mut App, runtime: &mut Runtime) {
    let objects = app.marked_objects();
    let count = objects.len();
    if runtime.demo {
        let keys: Vec<String> = objects
            .iter()
            .map(|o| format!("{}/{}", obj_namespace(o), obj_name(o)))
            .collect();
        app.rows
            .retain(|o| !keys.contains(&format!("{}/{}", obj_namespace(o), obj_name(o))));
        app.marked.clear();
        app.status = format!("deleted {count} marked (demo)");
        return;
    }
    if let Some(client) = &runtime.client {
        let mut deleted = 0;
        for obj in &objects {
            let ns = obj_namespace(obj).to_string();
            let ns_opt = if app.def.namespaced {
                Some(ns.as_str())
            } else {
                None
            };
            if client
                .delete(&app.def.gvr, ns_opt, obj_name(obj))
                .await
                .is_ok()
            {
                deleted += 1;
            }
        }
        app.status = format!("deleted {deleted}/{count} marked");
    }
    app.marked.clear();
    load(app, runtime).await;
}

pub(crate) async fn run_plugin(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    idx: usize,
) -> Result<()> {
    let Some(plugin) = app.plugins.get(idx).cloned() else {
        return Ok(());
    };
    if app.readonly {
        app.status = "read-only mode: plugins disabled (they can mutate)".into();
        return Ok(());
    }
    let obj = app.target_obj();
    let name = obj
        .as_ref()
        .map(|o| obj_name(o).to_string())
        .unwrap_or_default();
    let namespace = obj
        .as_ref()
        .map(|o| obj_namespace(o).to_string())
        .unwrap_or_default();
    let image = obj
        .as_ref()
        .and_then(|o| {
            crate::types::Pod::parse(o)
                .spec
                .containers
                .as_ref()
                .and_then(|cs| cs.first())
                .and_then(|c| c.image)
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    // $POD/$CONTAINER/$CLUSTER/$COL-<column> (#124).
    let pod = if app.def.gvr.resource == "pods" || app.synthetic_context.is_some() {
        name.clone()
    } else {
        String::new()
    };
    let container = app
        .selected_synthetic()
        .filter(|_| app.special == Some(SpecialView::Containers))
        .and_then(|row| row.first().cloned())
        .or_else(|| {
            obj.as_ref().and_then(|o| {
                crate::types::Pod::parse(o)
                    .spec
                    .containers
                    .as_ref()
                    .and_then(|cs| cs.first())
                    .and_then(|c| c.name)
                    .map(str::to_string)
            })
        })
        .unwrap_or_default();
    let mut owned_vars: Vec<(String, String)> = vec![
        ("$RESOURCE_NAME".into(), app.def.gvr.resource.clone()),
        ("$NAMESPACE".into(), namespace.clone()),
        ("$CONTEXT".into(), app.context_name.clone()),
        ("$CLUSTER".into(), app.cluster_url.clone()),
        ("$FILTER".into(), app.filter.clone()),
        ("$IMAGE".into(), image.clone()),
        ("$POD".into(), pod.clone()),
        ("$CONTAINER".into(), container.clone()),
        ("$NAME".into(), name.clone()),
    ];
    // $COL-NAME etc: displayed column values for the row.
    let displayed = app.columns();
    let cells: Vec<String> = if let Some(row) = app.selected_synthetic() {
        row
    } else if let Some(obj) = &obj {
        let full = crate::resource::columns_for(&app.def, app.all_namespaces());
        let mut row = crate::resource::row_for(
            &app.def,
            obj,
            app.all_namespaces(),
            crate::resource::now_unix(),
        );
        if let Some((cpu, mem)) = app.metrics.get(&format!("{namespace}/{name}")) {
            for (col, val) in [("CPU", cpu), ("MEM", mem)] {
                if let Some(i) = full.iter().position(|c| *c == col)
                    && let Some(cell) = row.get_mut(i)
                {
                    *cell = val.clone();
                }
            }
        }
        displayed
            .iter()
            .map(|col| {
                full.iter()
                    .position(|c| c == col)
                    .and_then(|i| row.get(i).cloned())
                    .unwrap_or_default()
            })
            .collect()
    } else {
        Vec::new()
    };
    for (col, cell) in displayed.iter().zip(cells.iter()) {
        owned_vars.push((format!("$COL-{col}"), cell.clone()));
    }
    let vars: Vec<(&str, &str)> = owned_vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let substitute = |text: &str| substitute_plugin_vars(text, &vars);
    let command = substitute(&plugin.command);
    // `command: sh, args: [-c, "... $IMAGE ..."]` is the standard
    // k9s plugin shape: cluster-controlled values substituted
    // into the shell string must be quoted, or a crafted image
    // name is shell injection (#110). Direct-exec args keep the
    // verbatim value.
    let shell = plugin_is_shell(&plugin.command, &plugin.args);
    let args: Vec<String> = plugin
        .args
        .iter()
        .map(|a| substitute_plugin_vars_shell(a, &vars, shell))
        .collect();
    if plugin.background {
        let mut cmd = tokio::process::Command::new(&command);
        cmd.args(&args)
            .env_remove("KUBE_OXIDE_TOKEN")
            .env("NAME", &name)
            .env("NAMESPACE", &namespace)
            .env("CONTEXT", &app.context_name)
            .env("CLUSTER", &app.cluster_url)
            .env("POD", &pod)
            .env("CONTAINER", &container)
            .env("FILTER", &app.filter);
        match run_capped(cmd, Duration::from_secs(300)).await {
            Ok((_status, body)) => {
                app.show_text(format!("Plugin {}", plugin.name), &body);
            }
            Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
        }
        return Ok(());
    }
    // Foreground: suspend TUI, run attached, resume.
    disable_raw_mode()?;
    leave_screen(terminal)?;
    let status = tokio::process::Command::new(&command)
        .args(&args)
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("NAME", &name)
        .env("NAMESPACE", &namespace)
        .env("CONTEXT", &app.context_name)
        .env("CLUSTER", &app.cluster_url)
        .env("POD", &pod)
        .env("CONTAINER", &container)
        .env("FILTER", &app.filter)
        .status()
        .await;
    resume_terminal(terminal, app.mouse, true)?;
    match status {
        Ok(s) => app.status = format!("plugin {} exited {s}", plugin.name),
        Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
    }
    load(app, runtime).await;
    Ok(())
}

pub(crate) async fn list_or_demo(
    runtime: &Runtime,
    group: &str,
    version: &str,
    resource: &str,
    ns: Option<&str>,
) -> Vec<serde_json::Value> {
    let gvr = crate::resource::Gvr::new(group, version, resource);
    if runtime.demo {
        let mut items = demo::demo_objects(&gvr);
        if let Some(ns) = ns {
            items.retain(|o| obj_namespace(o) == ns);
        }
        return items;
    }
    match &runtime.client {
        Some(client) => client.list(&gvr, ns).await.unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Single-pass plugin variable substitution: inserted values are
/// never rescanned, so a cluster-controlled image/filter/context
/// containing `$NAME`/`$IMAGE` cannot trigger a second round of
/// substitution (chained `.replace()` calls could).
fn plugin_is_shell(command: &str, args: &[String]) -> bool {
    let base = command.rsplit('/').next().unwrap_or(command);
    matches!(base, "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash")
        && args.iter().any(|a| {
            a == "-c" || (a.starts_with('-') && !a.starts_with("--") && a[1..].contains('c'))
        })
}

/// POSIX single-quote a value for embedding in a shell string.
/// Values made only of shell-safe characters pass through
/// unchanged, so `"$IMAGE"` / `$IMAGE` with a normal image ref
/// render exactly as before.
fn shell_quote_value(value: &str) -> String {
    if !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
        })
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn substitute_plugin_vars(text: &str, vars: &[(&str, &str)]) -> String {
    substitute_plugin_vars_shell(text, vars, false)
}

fn substitute_plugin_vars_shell(text: &str, vars: &[(&str, &str)], shell: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('$') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        // Longest token first: $NAME is a prefix of $NAMESPACE.
        match vars
            .iter()
            .filter(|(token, _)| tail.starts_with(token))
            .max_by_key(|(token, _)| token.len())
        {
            Some((token, value)) => {
                if shell {
                    out.push_str(&shell_quote_value(value));
                } else {
                    out.push_str(value);
                }
                rest = &tail[token.len()..];
            }
            None => {
                out.push('$');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod plugin_substitute_tests {
    use super::{plugin_is_shell, substitute_plugin_vars, substitute_plugin_vars_shell};

    #[test]
    fn substitution_is_single_pass() {
        let vars = [
            ("$NAMESPACE", "prod"),
            ("$NAME", "web"),
            ("$IMAGE", "$NAME/evil"),
            ("$FILTER", "$IMAGE"),
        ];
        assert_eq!(
            substitute_plugin_vars("$NAMESPACE/$NAME $IMAGE $FILTER $UNKNOWN", &vars),
            "prod/web $NAME/evil $IMAGE $UNKNOWN"
        );
    }

    #[test]
    fn shell_substitution_quotes_cluster_values() {
        // #110: a crafted image must not break out of the
        // plugin's `sh -c` string; normal refs pass through.
        let vars = [
            ("$IMAGE", "repo/app:1.2.3"),
            ("$NAME", "x; rm -rf / #"),
            ("$FILTER", "$(id)"),
            ("$NAMESPACE", "a'b"),
        ];
        assert_eq!(
            substitute_plugin_vars_shell("run $IMAGE $NAME $FILTER $NAMESPACE", &vars, true),
            "run repo/app:1.2.3 'x; rm -rf / #' '$(id)' 'a'\\''b'"
        );
        // Direct-exec args stay verbatim.
        assert_eq!(
            substitute_plugin_vars_shell("run $NAME", &vars, false),
            "run x; rm -rf / #"
        );
        assert!(plugin_is_shell("sh", &["-c".into(), "echo $IMAGE".into()]));
        assert!(plugin_is_shell("/bin/bash", &["-ec".into(), "echo".into()]));
        assert!(!plugin_is_shell("dive", &["$IMAGE".into()]));
        assert!(!plugin_is_shell("sh", &["script.sh".into()]));
    }
}
