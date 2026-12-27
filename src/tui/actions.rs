// SPDX-License-Identifier: Apache-2.0
//! Action dispatch (split from tui.rs, #87).

use super::*;

/// Actions that mutate the cluster, exec into it, forward ports,
/// run local commands, or fire traffic at a target. Read-only
/// mode blocks all of them here, at dispatch, so a key/mouse/
/// plugin path that forgets its own check cannot bypass it.
/// (StopForward/Copy/ScreenDump/SaveLogs stay allowed: they only
/// tear down or copy what is already on screen.)
pub(crate) fn readonly_blocked(app: &App, action: &Action) -> Option<&'static str> {
    Some(match action {
        Action::DeleteSelected { .. } => "delete",
        Action::Shell { .. } => "shell",
        Action::Attach { .. } => "attach",
        Action::PortForward { .. } => "port-forward",
        Action::Mutate(_) => "mutation",
        // Only dangerous plugins are blocked read-only (#155).
        Action::RunPlugin { idx, .. } if app.plugins.get(*idx).is_some_and(|p| p.dangerous) => {
            "dangerous plugins"
        }
        Action::BulkDelete { .. } => "delete",
        Action::BulkKill => "kill",
        Action::NodeShell => "node shell",
        Action::Benchmark(_) => "benchmark",
        Action::HelmRollback => "helm rollback",
        // Local exec (trivy/grype) on a cluster-controlled image,
        // and Helm values decoded from a release Secret: both are
        // outside read-only's no-exec/no-secret-reveal contract.
        Action::ScanImage => "image scan",
        Action::HelmValues => "helm values (secret-derived)",
        Action::EditSelected => "edit",
        Action::ScaleSelected(_) => "scale",
        Action::WorkloadRestart { .. } => "restart",
        _ => return None,
    })
}

/// Returns true when the app should quit.
pub(crate) async fn handle_action(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    action: Action,
) -> Result<bool> {
    if app.readonly
        && let Some(what) = readonly_blocked(app, &action)
    {
        app.status = format!("read-only mode: {what} disabled");
        return Ok(false);
    }
    if let Some(r) = handle_action_a(terminal, app, runtime, action.clone()).await {
        return r;
    }
    if let Some(r) = handle_action_b(terminal, app, runtime, action.clone()).await {
        return r;
    }
    if let Some(r) = handle_action_c(terminal, app, runtime, action.clone()).await {
        return r;
    }
    if let Some(r) = handle_action_d(terminal, app, runtime, action).await {
        return r;
    }
    unreachable!("action dispatch")
}

async fn handle_action_a(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    action: Action,
) -> Option<Result<bool>> {
    if !matches!(
        action,
        Action::None
            | Action::Quit
            | Action::Load
            | Action::DeleteSelected { .. }
            | Action::ShowLogs { .. }
            | Action::Shell { .. }
            | Action::Attach { .. }
            | Action::PortForward { .. }
            | Action::StopForward
            | Action::Mutate(_)
            | Action::Copy(_)
            | Action::ScreenDump
            | Action::DescribeEvents
            | Action::RunPlugin { .. }
    ) {
        return None;
    }
    let result: Result<bool> = async {
        match action {
            Action::None => Ok(false),
            Action::Quit => Ok(true),
            Action::Load => {
                load(app, runtime).await;
                Ok(false)
            }
            Action::DeleteSelected { propagation, force } => {
                action_delete_selected(app, runtime, propagation, force).await
            }
            Action::ShowLogs {
                previous,
                container,
            } => action_show_logs(app, runtime, previous, container).await,
            Action::Shell { container } => {
                // A shell failure flashes in the TUI; it never
                // terminates the session (#154).
                if let Err(e) = shell_or_attach(terminal, app, runtime, container, false).await
                    && app.error.is_none()
                {
                    app.error = Some(e.to_string());
                }
                Ok(false)
            }
            Action::Attach { container } => {
                if let Err(e) = shell_or_attach(terminal, app, runtime, container, true).await
                    && app.error.is_none()
                {
                    app.error = Some(e.to_string());
                }
                Ok(false)
            }
            Action::PortForward { local, remote } => {
                start_forward(app, runtime, local, remote).await;
                Ok(false)
            }
            Action::StopForward => {
                if let Some(row) = app.selected_synthetic() {
                    // Row: NAMESPACE POD LOCAL REMOTE
                    if let (Some(ns), Some(pod), Some(local)) =
                        (row.first(), row.get(1), row.get(2))
                    {
                        let local: u16 = local.parse().unwrap_or(0);
                        if let Some(pos) = runtime
                            .forwards
                            .iter()
                            .position(|f| &f.namespace == ns && &f.pod == pod && f.local == local)
                        {
                            let forward = runtime.forwards.remove(pos);
                            forward.task.abort();
                            app.status = format!("stopped forward {ns}/{pod} :{}", forward.local);
                        }
                    }
                }
                load(app, runtime).await;
                Ok(false)
            }
            Action::Mutate(mutation) => {
                apply_mutation(app, runtime, mutation).await;
                Ok(false)
            }
            Action::Copy(text) => {
                copy_osc52(&text);
                Ok(false)
            }
            Action::ScreenDump => {
                match screen_dump(terminal, &runtime.cli, runtime.screen_dump_dir.as_deref()).await
                {
                    Ok(path) => app.status = format!("screen dump: {}", path.display()),
                    Err(e) => app.error = Some(format!("screen dump: {e}")),
                }
                Ok(false)
            }
            Action::DescribeEvents => {
                describe_with_events(app, runtime).await;
                Ok(false)
            }
            Action::RunPlugin { idx, inputs } => {
                run_plugin(terminal, app, runtime, idx, &inputs).await?;
                Ok(false)
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn handle_action_b(
    _terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    action: Action,
) -> Option<Result<bool>> {
    if !matches!(
        action,
        Action::BulkDelete { .. }
            | Action::BulkKill
            | Action::PickNamespace
            | Action::AllNamespaces
            | Action::ReloadLogs { .. }
    ) {
        return None;
    }
    let result: Result<bool> = async {
        match action {
            Action::BulkDelete { propagation, force } => {
                bulk_delete(app, runtime, propagation, force).await;
                Ok(false)
            }
            Action::BulkKill => {
                bulk_kill(app, runtime).await;
                Ok(false)
            }
            Action::AllNamespaces => {
                // RBAC gate (#153): only flip to cluster-wide
                // scope when listing namespaces is allowed.
                let allowed = if runtime.demo {
                    true
                } else if let Some(client) = &runtime.client {
                    client
                        .can_i("list", "", "namespaces", "")
                        .await
                        .unwrap_or(false)
                } else {
                    false
                };
                if allowed {
                    app.scope = Scope::All;
                    app.status = "all namespaces".into();
                    load(app, runtime).await;
                } else {
                    app.status =
                        "all namespaces denied (RBAC): staying in current namespace".into();
                }
                Ok(false)
            }
            Action::PickNamespace => {
                // Namespace-scoped users cannot list namespaces;
                // fall back to configured favorites (#153).
                let listed = if runtime.demo {
                    Some(list_or_demo(runtime, "", "v1", "namespaces", None).await)
                } else if let Some(client) = &runtime.client {
                    let gvr = crate::resource::Gvr::new("", "v1", "namespaces");
                    client.list(&gvr, None).await.ok()
                } else {
                    None
                };
                let items = match listed {
                    Some(namespaces) => {
                        let mut items = vec!["all".to_string()];
                        items.extend(
                            namespaces
                                .iter()
                                .map(|n| obj_name(n).to_string())
                                .collect::<Vec<_>>(),
                        );
                        items
                    }
                    None => app
                        .favorite_namespaces
                        .iter()
                        .filter(|ns| !crate::config::is_all_namespaces(ns))
                        .cloned()
                        .collect::<Vec<_>>(),
                };
                if items.is_empty() {
                    app.status =
                        "cannot list namespaces (RBAC) and no favoriteNamespaces configured".into();
                } else {
                    app.mode = Mode::Picker {
                        title: "Select namespace".into(),
                        items,
                        selected: 0,
                        purpose: crate::app::PickerPurpose::Namespace,
                        target: None,
                    };
                }
                Ok(false)
            }
            Action::ReloadLogs {
                all_containers,
                timestamps,
                since_seconds,
                previous,
            } => {
                reload_logs(
                    app,
                    runtime,
                    all_containers,
                    timestamps,
                    since_seconds,
                    previous,
                )
                .await;
                Ok(false)
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn handle_action_c(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    action: Action,
) -> Option<Result<bool>> {
    if !matches!(
        action,
        Action::SaveLogs
            | Action::NodeShell
            | Action::Benchmark(_)
            | Action::HelmValues
            | Action::HelmRollback
            | Action::RbacPolicy
            | Action::ScanImage
    ) {
        return None;
    }
    let result: Result<bool> = async {
        match action {
            Action::SaveLogs => {
                let saved = if let Mode::Logs { title, lines, .. } = &app.mode {
                    Some((title.clone(), lines.join("\n")))
                } else {
                    None
                };
                if let Some((title, text)) = saved {
                    // Private dir under the per-user data dir, not a
                    // predictable /tmp path another user can pre-create
                    // to DoS the feature (#76); 0o600 create_new file.
                    let dir = crate::config::data_dirs()
                        .into_iter()
                        .next()
                        .unwrap_or_else(std::env::temp_dir)
                        .join("logs");
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let path = dir.join(format!("logs-{stamp}.log"));
                    let write_path = path.clone();
                    let written = tokio::task::spawn_blocking(move || {
                        crate::fsutil::ensure_private_dir(&dir).and_then(|()| {
                            crate::fsutil::write_private_file(&write_path, text.as_bytes())
                        })
                    })
                    .await
                    .map_err(|e| anyhow::anyhow!("save logs task: {e}"))
                    .and_then(|r| r);
                    match written {
                        Ok(()) => app.status = format!("saved {title} to {}", path.display()),
                        Err(e) => app.error = Some(format!("save logs: {e}")),
                    }
                }
                Ok(false)
            }
            Action::NodeShell => {
                if let Err(e) = node_shell(terminal, app, runtime).await
                    && app.error.is_none()
                {
                    app.error = Some(e.to_string());
                }
                Ok(false)
            }
            Action::Benchmark(url) => {
                benchmark(app, &url).await;
                Ok(false)
            }
            Action::HelmValues => {
                helm_values(app, runtime).await;
                Ok(false)
            }
            Action::HelmRollback => {
                helm_rollback(app, runtime).await;
                Ok(false)
            }
            Action::RbacPolicy => {
                rbac_policy(app, runtime).await;
                Ok(false)
            }
            Action::ScanImage => {
                scan_image(app).await;
                Ok(false)
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn handle_action_d(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    action: Action,
) -> Option<Result<bool>> {
    if !matches!(
        action,
        Action::EditSelected
            | Action::WorkloadRestart { .. }
            | Action::ScaleSelected(_)
            | Action::CycleContext(_)
            | Action::SwitchContext(_)
    ) {
        return None;
    }
    let result: Result<bool> = async {
        match action {
            Action::EditSelected => {
                // Edit errors flash in the TUI; they never
                // terminate the session (#154).
                if let Err(e) = edit_selected(terminal, app, runtime).await
                    && app.error.is_none()
                {
                    app.error = Some(e.to_string());
                }
                Ok(false)
            }
            Action::WorkloadRestart {
                resource,
                namespace,
                name,
            } => action_workload_restart(app, runtime, resource, namespace, name).await,
            Action::ScaleSelected(replicas) => action_scale_selected(app, runtime, replicas).await,
            Action::CycleContext(dir) => {
                // Ctrl-Left/Right cycles kubeconfig contexts (k9s #4463).
                let contexts = list_contexts(&runtime.cli);
                if contexts.len() > 1 {
                    let cur = contexts
                        .iter()
                        .position(|c| c.name == app.context_name)
                        .unwrap_or(0) as i32;
                    let next = (cur + dir).rem_euclid(contexts.len() as i32) as usize;
                    let name = contexts[next].name.clone();
                    return Box::pin(handle_action(
                        terminal,
                        app,
                        runtime,
                        Action::SwitchContext(name),
                    ))
                    .await;
                }
                app.status = "only one context".into();
                Ok(false)
            }
            Action::SwitchContext(name) => {
                if runtime.demo {
                    app.status = "context switching needs a real kubeconfig".into();
                    return Ok(false);
                }
                let mut cli = runtime.cli.clone();
                cli.context = Some(name.clone());
                match KubeClient::connect(&cli).await {
                    Ok(client) => {
                        // Kill the old cluster's watch/logs before
                        // swapping clients (#123 cross-cluster leak).
                        runtime.stop_watch();
                        runtime.stop_logs();
                        runtime.watch_failures = 0;
                        runtime.watch_retry_at = None;
                        app.context_name = client.context_name.clone();
                        app.cluster_url = client.cluster_url.clone();
                        app.cluster_name = client.cluster_name.clone();
                        app.user_name = client.user_name.clone();
                        app.groups = client.groups.clone();
                        app.kubeconfig_path = client.kubeconfig_path.clone();
                        if let Ok(version) = client.server_version().await {
                            app.server_version = version;
                        }
                        runtime.client = Some(client);
                        runtime.cli = cli;
                        // Per-context config for the new context
                        // (readOnly lockdown must follow the switch).
                        let cfg = load_config_async(&runtime.cli).await;
                        app.readonly = if runtime.cli.write {
                            false
                        } else if runtime.cli.readonly {
                            true
                        } else {
                            cfg.read_only
                        };
                        app.node_shell = cfg.node_shell;
                        app.shell_pod = cfg.shell_pod.clone();
                        app.plugins = cfg.plugins.clone();
                        app.hotkeys = cfg.hotkeys.clone();
                        app.views = cfg.views.clone();
                        app.keybindings = cfg.keybindings.clone();
                        app.user_aliases = cfg.aliases.clone();
                        app.favorite_namespaces = cfg.favorite_namespaces.clone();
                        app.workload_resources = cfg.workload_resources.clone();
                        runtime.fast_forwards = cfg.fast_forwards.clone();
                        runtime.port_forward_address = cfg.port_forward_address.clone();
                        runtime.screen_dump_dir = cfg.screen_dump_dir.clone();
                        // Per-context skin, namespace scope, and a
                        // clean navigation stack for the new
                        // context (#152): no stale dev skin/ns or
                        // `[` back into the old cluster's state.
                        app.palette = if runtime.cli.invert {
                            cfg.palette.inverted()
                        } else {
                            cfg.palette
                        };
                        app.scope = if runtime.cli.all_namespaces {
                            Scope::All
                        } else if let Some(ns) = runtime
                            .cli
                            .namespace
                            .clone()
                            .or_else(|| cfg.default_namespace.clone())
                        {
                            Scope::from_namespace(ns)
                        } else {
                            let ns = runtime
                                .client
                                .as_ref()
                                .map(|c| c.default_namespace.clone())
                                .unwrap_or_default();
                            Scope::from_namespace(ns)
                        };
                        app.history.clear();
                        app.forward_history.clear();
                        app.marked.clear();
                        app.selected = 0;
                        app.mode = Mode::Table;
                        app.rows.clear();
                        app.special = None;
                        app.synthetic = None;
                        app.synthetic_context = None;
                        app.status = format!("context: {name}");
                        load(app, runtime).await;
                    }
                    Err(e) => app.error = Some(format!("switch context {name}: {e}")),
                }
                Ok(false)
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn action_delete_selected(
    app: &mut App,
    runtime: &mut Runtime,
    propagation: Propagation,
    force: bool,
) -> Result<bool> {
    if let Some(obj) = app.selected_obj().cloned() {
        let ns = obj_namespace(&obj).to_string();
        let name = obj_name(&obj).to_string();
        if runtime.demo {
            app.rows
                .retain(|o| !(obj_name(o) == name && obj_namespace(o) == ns));
            app.set_toast(format!("deleted {name} (demo)"));
        } else if let Some(client) = &runtime.client {
            let ns_opt = if app.def.namespaced {
                Some(ns.as_str())
            } else {
                None
            };
            match client
                .delete_with_options(&app.def.gvr, ns_opt, &name, propagation.as_option(), force)
                .await
            {
                Ok(()) => app.set_toast(format!("deleted {name}")),
                Err(e) => app.error = Some(format!("delete {name}: {e}")),
            }
        }
        load(app, runtime).await;
    }
    Ok(false)
}

pub(crate) async fn action_show_logs(
    app: &mut App,
    runtime: &mut Runtime,
    previous: bool,
    container: Option<String>,
) -> Result<bool> {
    if let Some(obj) = app.target_obj() {
        let ns = obj_namespace(&obj).to_string();
        let name = obj_name(&obj).to_string();
        let container = container.or_else(|| {
            crate::types::Pod::parse(&obj)
                .spec
                .containers
                .iter()
                .flatten()
                .next()
                .and_then(|c| c.name)
                .map(|s| s.to_string())
        });
        runtime.stop_logs();
        runtime.log_target = Some((
            ns.clone(),
            name.clone(),
            container.clone().into_iter().collect(),
        ));
        if runtime.demo {
            app.show_logs(format!("Logs {ns}/{name}"), &demo::demo_logs(&name));
            if let Mode::Logs { previous: p, .. } = &mut app.mode {
                *p = previous;
            }
        } else if previous {
            if let Some(client) = &runtime.client {
                let body = match client
                    .pod_logs(&ns, &name, container.as_deref(), Some(500), true, None)
                    .await
                {
                    Ok(text) => text,
                    Err(e) => format!("logs failed: {e}"),
                };
                app.show_logs(format!("Logs {ns}/{name} (previous)"), &body);
                if let Mode::Logs { previous: p, .. } = &mut app.mode {
                    *p = true;
                }
            }
        } else if let Some(client) = &runtime.client {
            match client
                .pod_logs_stream(
                    &ns,
                    &name,
                    container.as_deref(),
                    Some(500),
                    false,
                    None,
                    crate::client::MAX_LOG_LINE_BYTES,
                )
                .await
            {
                Ok(stream) => {
                    app.show_logs(format!("Logs {ns}/{name}"), "");
                    let (tx, rx) = tokio::sync::mpsc::channel::<String>(1024);
                    runtime.log_rx = Some(rx);
                    runtime.log_task = Some(tokio::spawn(async move {
                        use futures::StreamExt;
                        let mut lines = stream;
                        while let Some(Ok(line)) = lines.next().await {
                            if tx.send(line).await.is_err() {
                                break;
                            }
                        }
                    }));
                }
                Err(e) => {
                    app.show_logs(format!("Logs {ns}/{name}"), &format!("logs failed: {e}"));
                }
            }
        }
    }
    Ok(false)
}

pub(crate) async fn action_workload_restart(
    app: &mut App,
    runtime: &mut Runtime,
    resource: String,
    namespace: String,
    name: String,
) -> Result<bool> {
    if runtime.demo {
        app.status = format!("restarted {namespace}/{name} (demo)");
    } else if let Some(client) = &runtime.client {
        let gvr = match resolve(&resource, &app.user_aliases) {
            Some(Resolved::Resource(def)) => def.gvr,
            // Never fall back to patching a same-named Deployment
            // when the workload kind does not resolve.
            _ => {
                app.error = Some(format!("restart: unknown workload resource {resource}"));
                return Ok(false);
            }
        };
        let patch = restart_patch();
        match client
            .merge_patch(&gvr, Some(&namespace), &name, patch)
            .await
        {
            Ok(_) => app.status = format!("restarted {namespace}/{name}"),
            Err(e) => app.error = Some(format!("restart {name}: {e}")),
        }
    }
    load(app, runtime).await;
    Ok(false)
}

pub(crate) async fn action_scale_selected(
    app: &mut App,
    runtime: &mut Runtime,
    replicas: i64,
) -> Result<bool> {
    // Scale from :workloads row (synthetic context target).
    if let Some(target) = app
        .synthetic_context
        .as_ref()
        .and_then(|c| crate::types::WorkloadContext::parse(c).workload)
    {
        let resource = target.resource.unwrap_or("deployments").to_string();
        let ns = target.namespace.unwrap_or("default").to_string();
        let name = target.name.unwrap_or("").to_string();
        let resource = resource.as_str();
        app.synthetic_context = None;
        if runtime.demo {
            app.status = format!("scaled {name} to {replicas} (demo)");
        } else if let Some(client) = &runtime.client {
            let gvr = match resolve(resource, &app.user_aliases) {
                Some(Resolved::Resource(def)) => def.gvr,
                _ => {
                    app.error = Some(format!("scale: unknown workload resource {resource}"));
                    return Ok(false);
                }
            };
            let patch = serde_json::json!({"spec": {"replicas": replicas}});
            match client.merge_patch(&gvr, Some(&ns), &name, patch).await {
                Ok(_) => app.status = format!("scaled {name} to {replicas}"),
                Err(e) => app.error = Some(format!("scale {name}: {e}")),
            }
        }
        load(app, runtime).await;
        return Ok(false);
    }
    if let Some(obj) = app.selected_obj().cloned() {
        let ns = obj_namespace(&obj).to_string();
        let name = obj_name(&obj).to_string();
        if runtime.demo {
            app.status = format!("scaled {name} to {replicas} (demo)");
        } else if let Some(client) = &runtime.client {
            let patch = serde_json::json!({"spec": {"replicas": replicas}});
            match client
                .merge_patch(&app.def.gvr, Some(&ns), &name, patch)
                .await
            {
                Ok(_) => app.status = format!("scaled {name} to {replicas}"),
                Err(e) => app.error = Some(format!("scale {name}: {e}")),
            }
        }
        load(app, runtime).await;
    }
    Ok(false)
}

#[cfg(test)]
mod readonly_tests {
    use super::*;

    #[test]
    fn readonly_gate_covers_mutating_actions() {
        let def = crate::resource::registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  bad:\n    shortCut: Shift-Z\n    command: echo\n    dangerous: true\n  safe:\n    shortCut: Shift-X\n    command: echo\n",
        );
        // parse_plugins sorts by name: bad=0, safe=1.
        assert!(
            readonly_blocked(
                &app,
                &Action::RunPlugin {
                    idx: 1,
                    inputs: vec![]
                }
            )
            .is_none()
        );
        for action in [
            Action::DeleteSelected {
                propagation: Propagation::Background,
                force: false,
            },
            Action::Shell { container: None },
            Action::Attach { container: None },
            Action::PortForward {
                local: 8080,
                remote: 80,
            },
            Action::RunPlugin {
                idx: 0,
                inputs: vec![],
            },
            Action::BulkDelete {
                propagation: Propagation::Background,
                force: false,
            },
            Action::BulkKill,
            Action::NodeShell,
            Action::Benchmark("http://svc/".into()),
            Action::HelmRollback,
            Action::ScanImage,
            Action::HelmValues,
            Action::EditSelected,
            Action::ScaleSelected(2),
            Action::WorkloadRestart {
                resource: "deployments".into(),
                namespace: "default".into(),
                name: "web".into(),
            },
        ] {
            assert!(readonly_blocked(&app, &action).is_some(), "{action:?}");
        }
        for action in [
            Action::Load,
            Action::StopForward,
            Action::Copy("x".into()),
            Action::ScreenDump,
            Action::SaveLogs,
            Action::Quit,
        ] {
            assert!(readonly_blocked(&app, &action).is_none(), "{action:?}");
        }
    }
}
