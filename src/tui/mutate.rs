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
        match &mutation {
            Mutation::Restart => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let patch = serde_json::json!({
                    "spec": {"template": {"metadata": {"annotations": {
                        "kubectl.kubernetes.io/restartedAt": stamp.to_string()
                    }}}}
                });
                client
                    .merge_patch(&app.def.gvr, ns_opt, &name, patch)
                    .await?;
                Ok(format!("restarting {name}"))
            }
            Mutation::Cordon(on) => {
                let patch = serde_json::json!({"spec": {"unschedulable": on}});
                client.merge_patch(&app.def.gvr, None, &name, patch).await?;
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
                client.merge_patch(&app.def.gvr, None, &name, patch).await?;
                let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
                let pods = client
                    .list_field_selector(&pods_gvr, None, &format!("spec.nodeName={name}"))
                    .await?;
                let mut evicted = 0;
                let mut skipped = 0;
                for pod in &pods {
                    let pod_ns = obj_namespace(pod);
                    let pod_name = obj_name(pod);
                    let daemonset_owned = pod
                        .pointer("/metadata/ownerReferences")
                        .and_then(|v| v.as_array())
                        .map(|owners| {
                            owners.iter().any(|o| {
                                o.get("kind").and_then(|v| v.as_str()) == Some("DaemonSet")
                            })
                        })
                        .unwrap_or(false);
                    let mirror = pod
                        .pointer("/metadata/annotations")
                        .and_then(|a| a.get("kubernetes.io/config.mirror"))
                        .is_some();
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
                client.kill(&app.def.gvr, ns_opt, &name).await?;
                Ok(format!("killed {name}"))
            }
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
                job["metadata"]["name"] = serde_json::json!(crate::app::suffixed_name(
                    &name,
                    &format!("-manual-{stamp}")
                ));
                job["metadata"]["namespace"] = serde_json::json!(ns);
                if let Some(meta) = job.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("creationTimestamp");
                }
                let jobs_gvr = crate::resource::Gvr::new("batch", "v1", "jobs");
                let created = client.create(&jobs_gvr, Some(&ns), job).await?;
                Ok(format!("triggered job {}", obj_name(&created)))
            }
            Mutation::ToggleSuspendCronJob => {
                let suspended = obj
                    .pointer("/spec/suspend")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let patch = serde_json::json!({"spec": {"suspend": !suspended}});
                client
                    .merge_patch(&app.def.gvr, ns_opt, &name, patch)
                    .await?;
                Ok(format!(
                    "{} {name}",
                    if suspended { "resumed" } else { "suspended" }
                ))
            }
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
                            &name,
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
                let created = client.create(&jobs_gvr, Some(&ns), job).await?;
                Ok(format!("rerun as {}", obj_name(&created)))
            }
            Mutation::Rollback => {
                // Find previous ReplicaSet for this deployment and restore
                // its pod template.
                let rs_gvr = crate::resource::Gvr::new("apps", "v1", "replicasets");
                let replicasets = client.list(&rs_gvr, Some(&ns)).await?;
                let mut owned: Vec<&serde_json::Value> = replicasets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("kind").and_then(|v| v.as_str()) == Some("Deployment")
                                        && o.get("name").and_then(|v| v.as_str())
                                            == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                owned.sort_by_key(|rs| {
                    rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                        .and_then(|v| v.as_str())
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
                    .merge_patch(&app.def.gvr, ns_opt, &name, patch)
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
                    .merge_patch(&app.def.gvr, ns_opt, &name, patch)
                    .await?;
                Ok(format!(
                    "{} {name}: {key}={value}",
                    if *annotate { "annotated" } else { "labeled" }
                ))
            }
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
                    if c.get("name").and_then(|v| v.as_str()) == Some(container.trim()) {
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
                    .merge_patch(&app.def.gvr, ns_opt, &name, patch)
                    .await?;
                Ok(format!("set {name} {container}={image}"))
            }
        }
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
        .and_then(|o| o.pointer("/spec/containers/0/image"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let substitute = |text: &str| {
        substitute_plugin_vars(
            text,
            &[
                ("$RESOURCE_NAME", &app.def.gvr.resource),
                ("$NAMESPACE", &namespace),
                ("$CONTEXT", &app.context_name),
                ("$FILTER", &app.filter),
                ("$IMAGE", &image),
                ("$NAME", &name),
            ],
        )
    };
    let command = substitute(&plugin.command);
    let args: Vec<String> = plugin.args.iter().map(|a| substitute(a)).collect();
    if plugin.background {
        let mut cmd = tokio::process::Command::new(&command);
        cmd.args(&args)
            .env_remove("KUBE_OXIDE_TOKEN")
            .env("NAME", &name)
            .env("NAMESPACE", &namespace)
            .env("CONTEXT", &app.context_name)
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
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableMouseCapture
    );
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    let status = tokio::process::Command::new(&command)
        .args(&args)
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("NAME", &name)
        .env("NAMESPACE", &namespace)
        .env("CONTEXT", &app.context_name)
        .env("FILTER", &app.filter)
        .status()
        .await;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::EnableBracketedPaste
    );
    if app.mouse {
        let _ = execute!(terminal.backend_mut(), crossterm::event::EnableMouseCapture);
    }
    enable_raw_mode()?;
    terminal.clear()?;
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
fn substitute_plugin_vars(text: &str, vars: &[(&str, &str)]) -> String {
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
                out.push_str(value);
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
    use super::substitute_plugin_vars;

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
}
