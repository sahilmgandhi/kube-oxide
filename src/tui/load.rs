// SPDX-License-Identifier: Apache-2.0
//! Resource loading, edit/watch/shell/forward (split from tui.rs, #87).

use super::*;

pub(crate) async fn load(app: &mut App, runtime: &mut Runtime) {
    app.loading = true;
    app.error = None;
    if load_special_a(app, runtime).await
        || load_special_b(app, runtime).await
        || load_special_c(app, runtime).await
        || load_special_d(app, runtime).await
    {
        return;
    }

    if runtime.demo {
        load_demo(app, runtime);
        return;
    }

    let Some(client) = runtime.client.clone() else {
        app.loading = false;
        return;
    };
    let ns = if app.def.namespaced {
        app.scope.as_option().map(|s| s.to_string())
    } else {
        None
    };
    load_list(app, runtime, &client, ns.as_deref()).await;
    app.loading = false;
}

async fn load_special_a(app: &mut App, runtime: &mut Runtime) -> bool {
    match app.special {
        Some(SpecialView::PortForwards) => {
            runtime.stop_watch();
            let rows = runtime
                .forwards
                .iter()
                .map(|f| {
                    vec![
                        f.namespace.clone(),
                        f.pod.clone(),
                        f.local.to_string(),
                        f.remote.to_string(),
                    ]
                })
                .collect();
            app.synthetic = Some((
                vec![
                    "NAMESPACE".into(),
                    "POD".into(),
                    "LOCAL".into(),
                    "REMOTE".into(),
                ],
                rows,
            ));
            app.loading = false;
            true
        }
        _ => false,
    }
}

async fn load_special_b(app: &mut App, runtime: &mut Runtime) -> bool {
    match app.special {
        Some(SpecialView::Contexts) => {
            runtime.stop_watch();
            let contexts = list_contexts(&runtime.cli);
            let mut rows: Vec<Vec<String>> = contexts
                .iter()
                .map(|c| {
                    vec![
                        c.name.clone(),
                        c.cluster.clone(),
                        c.user.clone(),
                        if c.namespace.is_empty() {
                            "default".into()
                        } else {
                            c.namespace.clone()
                        },
                        if c.current { "*" } else { "" }.to_string(),
                    ]
                })
                .collect();
            if rows.is_empty() && runtime.demo {
                rows.push(vec![
                    "demo".into(),
                    "demo".into(),
                    "demo".into(),
                    "default".into(),
                    "*".into(),
                ]);
            }
            app.synthetic = Some((
                vec![
                    "NAME".into(),
                    "CLUSTER".into(),
                    "USER".into(),
                    "NAMESPACE".into(),
                    "CURRENT".into(),
                ],
                rows,
            ));
            app.loading = false;
            true
        }
        _ => false,
    }
}

async fn load_special_c(app: &mut App, runtime: &mut Runtime) -> bool {
    match app.special {
        Some(SpecialView::Containers) => {
            runtime.stop_watch();
            if app.synthetic_context.is_none() {
                app.synthetic_context = app.selected_obj().cloned();
            }
            match &app.synthetic_context {
                Some(pod) => {
                    let rows = container_rows(pod);
                    app.synthetic = Some((
                        vec![
                            "NAME".into(),
                            "IMAGE".into(),
                            "READY".into(),
                            "RESTARTS".into(),
                            "STATE".into(),
                        ],
                        rows,
                    ));
                }
                None => {
                    app.status = "containers: select a pod first (enter on a pod)".into();
                    app.synthetic = Some((vec!["NAME".into()], Vec::new()));
                }
            }
            app.loading = false;
            true
        }
        Some(SpecialView::Workloads) => {
            runtime.stop_watch();
            load_workloads(app, runtime).await;
            app.loading = false;
            true
        }
        Some(
            SpecialView::Pulses
            | SpecialView::Xrays
            | SpecialView::Rbac
            | SpecialView::Users
            | SpecialView::Groups
            | SpecialView::Dirs
            | SpecialView::ScreenDumps
            | SpecialView::Cpu
            | SpecialView::Memory
            | SpecialView::Helm
            | SpecialView::HelmHistory
            | SpecialView::Sanitizers
            | SpecialView::FastForwards
            | SpecialView::Benchmarks
            | SpecialView::References
            | SpecialView::Scans,
        ) => {
            runtime.stop_watch();
            load_special(app, runtime).await;
            app.loading = false;
            true
        }
        _ => false,
    }
}

async fn load_special_d(app: &mut App, runtime: &mut Runtime) -> bool {
    if app.special.is_some() {
        runtime.stop_watch();
        app.loading = false;
        return true;
    }
    false
}

fn load_demo(app: &mut App, runtime: &Runtime) {
    if runtime.demo {
        let known = crate::resource::registry()
            .iter()
            .any(|d| d.gvr.resource == app.def.gvr.resource);
        if !known {
            app.error = Some(format!("unknown resource: {}", app.def.gvr.resource));
        }
        let mut rows = demo::demo_objects(&app.def.gvr);
        if let Scope::Namespace(ns) = &app.scope
            && app.def.namespaced
        {
            rows.retain(|o| obj_namespace(o) == ns);
        }
        if let Some(sel) = &app.label_selector {
            rows.retain(|o| {
                let labels =
                    crate::kubectl::labels_value(&crate::types::KubeObject::parse(o).metadata);
                crate::kubectl::selector_matches(sel, &labels)
            });
        }
        if let Some(sel) = &app.field_selector
            && let Some(node) = sel.strip_prefix("spec.nodeName=")
        {
            rows.retain(|o| o.pointer("/spec/nodeName").and_then(|v| v.as_str()) == Some(node));
        }
        app.set_rows(rows);
        if app.def.gvr.resource == "pods" {
            app.metrics = [
                (
                    "default/web-7d9c4b6f8-abc12".into(),
                    ("12m".into(), "48Mi".into()),
                ),
                (
                    "default/api-5b8f7c9d6-ghi56".into(),
                    ("3m".into(), "22Mi".into()),
                ),
            ]
            .into_iter()
            .collect();
        }
        app.loading = false;
    }
}

/// Refresh pod/node metrics + header gauges (#156: also on a
/// timer while a watch stream is open, not just on list).
pub(crate) async fn refresh_metrics(app: &mut App, client: &KubeClient) {
    if matches!(app.def.gvr.resource.as_str(), "pods" | "nodes") {
        let ns = if app.def.namespaced {
            app.scope.as_option()
        } else {
            None
        };
        app.metrics = client.metrics(&app.def.gvr.resource, ns).await;
        if app.def.gvr.resource == "nodes" && !app.metrics.is_empty() {
            let (mut cpu_used, mut cpu_total, mut mem_used, mut mem_total) = (0.0, 0.0, 0.0, 0.0);
            for node in &app.rows {
                if let Some((cpu, mem)) = app.metrics.get(obj_name(node)) {
                    cpu_used += crate::util::parse_cpu_millis(cpu);
                    mem_used += crate::util::parse_memory_bytes(mem);
                }
                let allocatable = crate::types::Node::parse(node).status.allocatable;
                let alloc = |name: &str| {
                    allocatable
                        .as_ref()
                        .and_then(|m| m.get(name))
                        .and_then(|v| v.as_str())
                        .unwrap_or("0")
                };
                cpu_total += crate::util::parse_cpu_millis(alloc("cpu"));
                mem_total += crate::util::parse_memory_bytes(alloc("memory"));
            }
            let pct = |used: f64, total: f64| {
                if total > 0.0 {
                    used / total * 100.0
                } else {
                    0.0
                }
            };
            app.gauges = format!(
                "CPU {:.0}%  MEM {:.0}%",
                pct(cpu_used, cpu_total),
                pct(mem_used, mem_total)
            );
        }
    }
}

async fn load_list(app: &mut App, runtime: &mut Runtime, client: &KubeClient, ns: Option<&str>) {
    // Drop the old watch before relisting: buffered events
    // older than the list RV would otherwise overwrite fresh
    // rows / resurrect deleted objects after set_rows.
    runtime.stop_watch();
    match client
        .list_with_rv_selectors(
            &app.def.gvr,
            ns,
            app.label_selector.as_deref(),
            app.field_selector.as_deref(),
        )
        .await
    {
        Ok((rows, rv)) => {
            app.set_rows(rows);
            if app.def.gvr.resource != "nodes" {
                app.gauges.clear();
            }
            if !matches!(app.def.gvr.resource.as_str(), "pods" | "nodes") {
                app.metrics.clear();
            }
            refresh_metrics(app, client).await;
            start_watch(app, runtime, rv).await;
        }
        Err(first_err) => {
            // The old view's watch must not keep feeding events
            // into this view's rows.
            runtime.stop_watch();
            // Dynamic/CRD guess may have wrong scope or version: discover
            // and retry once with the real GVR.
            let mut recovered = false;
            if let Ok(discovered) = client.discover().await
                && let Some((gvr, namespaced, kind)) = discovered.into_iter().find(|(g, _, _)| {
                    g.resource == app.def.gvr.resource
                        && (app.def.gvr.group.is_empty() || g.group == app.def.gvr.group)
                })
            {
                app.def.gvr = gvr;
                app.def.namespaced = namespaced;
                if !kind.is_empty() {
                    app.def.kind = kind;
                }
                let ns = if app.def.namespaced {
                    app.scope.as_option()
                } else {
                    None
                };
                match client.list(&app.def.gvr, ns).await {
                    Ok(rows) => {
                        app.set_rows(rows);
                        recovered = true;
                    }
                    Err(e) => app.error = Some(e.to_string()),
                }
            }
            if !recovered {
                if app.error.is_none() {
                    app.error = Some(first_err.to_string());
                }
                app.set_rows(Vec::new());
            }
        }
    }
}

/// What to do with the document the editor just saved (#154).
#[derive(Debug)]
enum EditStep {
    /// Identical to the original: nothing to apply.
    NoChanges,
    /// User exited the error-retry editor without changing
    /// anything: abort instead of reopening forever.
    AbortUnchanged,
    /// Parse/identity/API error: reopen with `commented`
    /// (error header + the user's edits, preserved).
    Retry { msg: String, commented: String },
    /// Valid edit of the same object, ready to replace.
    Ready(serde_json::Value),
}

const EDIT_ERROR_HEADER: &str =
    "# kube-oxide: edit failed; fix and save, or exit unchanged to abort\n";

fn prepend_edit_error(edited: &str, msg: &str) -> String {
    format!(
        "{EDIT_ERROR_HEADER}# {}\n#\n{}",
        msg.replace('\n', "\n# "),
        strip_edit_error_header(edited)
    )
}

fn strip_edit_error_header(text: &str) -> &str {
    let Some(rest) = text.strip_prefix(EDIT_ERROR_HEADER) else {
        return text;
    };
    // Header is `# ...` comment lines terminated by a bare `#`.
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line == "#\n" || line == "#" {
            return &rest[offset..];
        }
        if !line.starts_with('#') {
            return text;
        }
    }
    text
}

fn classify_edit(
    edited: &str,
    original: &str,
    presented: &str,
    name: &str,
    ns: &str,
    namespaced: bool,
    kind: &str,
) -> EditStep {
    let stripped = strip_edit_error_header(edited);
    if stripped == original {
        return EditStep::NoChanges;
    }
    if edited == presented && presented != original {
        return EditStep::AbortUnchanged;
    }
    let value: serde_json::Value = match crate::yaml::from_str(stripped) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("error parsing edited YAML: {e}");
            return EditStep::Retry {
                commented: prepend_edit_error(stripped, &msg),
                msg,
            };
        }
    };
    // The edited document must still be the same object; a
    // renamed/re-kinded document is not applied to the original.
    if !value.is_object()
        || obj_name(&value) != name
        || (namespaced && obj_namespace(&value) != ns)
        || crate::types::KubeObject::parse(&value)
            .kind
            .is_some_and(|k| k != kind && !kind.is_empty())
    {
        let msg = "edited YAML changed name/namespace/kind; no changes applied".to_string();
        return EditStep::Retry {
            commented: prepend_edit_error(stripped, &msg),
            msg,
        };
    }
    EditStep::Ready(value)
}

/// Editor precedence (#154): K9S_EDITOR -> KUBE_EDITOR ->
/// VISUAL -> EDITOR -> vi; blank values are skipped.
fn editor_from_vars(get: impl Fn(&str) -> Option<String>) -> String {
    ["K9S_EDITOR", "KUBE_EDITOR", "VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|k| get(k).filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "vi".into())
}

/// Why shell/attach must not be attempted, if any (#154):
/// upstream checks the pod is Running and flashes an error
/// instead of exec-ing into a Pending/Completed pod. A
/// synthetic object without a phase (node shell) is allowed.
fn shell_blocked_reason(obj: &serde_json::Value) -> Option<String> {
    let pod = crate::types::Pod::parse(obj);
    if pod.metadata.deletion_timestamp.is_some() {
        return Some(format!("pod {} is terminating", obj_name(obj)));
    }
    match pod.status.phase {
        Some("Running") | None => None,
        Some(phase) => Some(format!("pod {} is {phase}, not Running", obj_name(obj))),
    }
}

pub(crate) async fn edit_selected(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
) -> Result<()> {
    let Some(obj) = app.selected_obj().cloned() else {
        return Ok(());
    };
    let ns = obj_namespace(&obj).to_string();
    let name = obj_name(&obj).to_string();
    let yaml = crate::yaml::to_string(&crate::app::clean_for_display(&obj))
        .context("serializing object to YAML")?;

    // 0o700 random dir + 0o600 create_new file from the start, and a
    // sanitized file name: object YAML can contain Secret data, no
    // world-readable window or path traversal via name (#65).
    let yaml_for_file = yaml.clone();
    let stem = crate::fsutil::safe_file_stem(&name);
    let (dir_guard, path) = tokio::task::spawn_blocking(move || -> Result<_> {
        let dir_guard = crate::fsutil::private_temp_dir("kube-oxide-edit")?;
        let path = dir_guard.path().join(format!("{stem}.yaml"));
        crate::fsutil::write_private_file(&path, yaml_for_file.as_bytes())?;
        Ok((dir_guard, path))
    })
    .await
    .map_err(|e| anyhow::anyhow!("edit temp file task: {e}"))??;
    // Kept alive across every parse/replace attempt (#154);
    // forgotten (not dropped) when edits must be preserved.
    let mut dir_guard = Some(dir_guard);
    let keep_copy = |app: &mut App, dir_guard: &mut Option<crate::fsutil::TempDir>, why: &str| {
        if let Some(guard) = dir_guard.take() {
            std::mem::forget(guard);
        }
        app.error = Some(format!(
            "{why}; your edits are preserved at {}",
            path.display()
        ));
    };

    // Retry loop like `kubectl edit`: a YAML typo or an API
    // validation error reopens the editor with the error as
    // comments and the user's edits intact, and the fixed
    // document is re-read and applied. User YAML errors never
    // propagate out of the event loop (#154).
    let mut presented = yaml.clone();
    loop {
        if !edit_run_editor(terminal, app, &path).await? {
            // Editor aborted/failed: preserve any edits made.
            if let Some(edited) = crate::fsutil::read_text_capped(&path, 4 * 1024 * 1024)
                && strip_edit_error_header(&edited) != yaml
            {
                let why = app.error.take().unwrap_or_else(|| app.status.clone());
                keep_copy(app, &mut dir_guard, &why);
            }
            return Ok(());
        }
        // Capped, FIFO-safe read: the editor (or anything with
        // write access to the temp dir) must not swap in a huge
        // file, a FIFO, or a symlink to /dev/zero.
        let Some(edited) = crate::fsutil::read_text_capped(&path, 4 * 1024 * 1024) else {
            keep_copy(
                app,
                &mut dir_guard,
                "edited YAML too large or unreadable (>4 MiB); no changes applied",
            );
            return Ok(());
        };
        let value = match classify_edit(
            &edited,
            &yaml,
            &presented,
            &name,
            &ns,
            app.def.namespaced,
            &app.def.kind,
        ) {
            EditStep::NoChanges => {
                app.status = "no changes".into();
                return Ok(());
            }
            EditStep::AbortUnchanged => {
                let why = app.error.take().unwrap_or_else(|| "edit aborted".into());
                keep_copy(app, &mut dir_guard, &why);
                return Ok(());
            }
            EditStep::Retry { msg, commented } => {
                app.error = Some(msg);
                if crate::fsutil::atomic_write_private(&path, commented.as_bytes()).is_err() {
                    keep_copy(app, &mut dir_guard, "could not rewrite edit file");
                    return Ok(());
                }
                presented = commented;
                continue;
            }
            EditStep::Ready(v) => v,
        };
        // Honor a readOnly lockdown flipped in config while the
        // editor was open (hot-reload only runs in the event loop).
        let cfg = load_config_async(&runtime.cli).await;
        let readonly_now = if runtime.cli.write {
            false
        } else if runtime.cli.readonly {
            true
        } else {
            cfg.read_only
        };
        if readonly_now {
            app.readonly = true;
            keep_copy(app, &mut dir_guard, "read-only mode: edit not applied");
            return Ok(());
        }
        if runtime.demo {
            app.status = format!("edited {name} (demo, not applied)");
            return Ok(());
        }
        let Some(client) = &runtime.client else {
            keep_copy(app, &mut dir_guard, "not connected; edit not applied");
            return Ok(());
        };
        let ns_opt = if app.def.namespaced {
            Some(ns.as_str())
        } else {
            None
        };
        match client.replace(&app.def.gvr, ns_opt, &name, value).await {
            Ok(_) => {
                app.status = format!("edited {name}");
                break;
            }
            Err(e) => {
                // API validation/conflict: reopen with the error
                // and the edits, same as a parse error.
                let msg = format!("edit {name}: {e}");
                app.error = Some(msg.clone());
                let commented = prepend_edit_error(&edited, &msg);
                if crate::fsutil::atomic_write_private(&path, commented.as_bytes()).is_err() {
                    keep_copy(app, &mut dir_guard, "could not rewrite edit file");
                    return Ok(());
                }
                presented = commented;
                continue;
            }
        }
    }
    drop(dir_guard);
    load(app, runtime).await;
    Ok(())
}

async fn edit_run_editor(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    path: &std::path::Path,
) -> Result<bool> {
    // Suspend TUI, run $EDITOR, resume.
    disable_raw_mode()?;
    leave_screen(terminal)?;
    let editor = editor_from_vars(|k| std::env::var(k).ok());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi").to_string();
    let editor_args: Vec<String> = parts.map(str::to_string).collect();
    // Foreground editor, but awaited (#89): watch/log tasks keep
    // running while the user edits instead of stalling the executor.
    let status = tokio::process::Command::new(&program)
        .args(&editor_args)
        .arg(path)
        .env_remove("KUBE_OXIDE_TOKEN")
        .status()
        .await;
    resume_terminal(terminal, app.mouse, true)?;

    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            app.status = format!("editor exited with {s}; no changes applied");
            return Ok(false);
        }
        Err(e) => {
            app.error = Some(format!("running editor {editor}: {e}"));
            return Ok(false);
        }
    }
    Ok(true)
}

/// Start (or restart) the watch for the current view from a resourceVersion.
pub(crate) async fn start_watch(app: &mut App, runtime: &mut Runtime, rv: Option<String>) {
    let Some(rv) = rv else { return };
    let Some(client) = runtime.client.clone() else {
        return;
    };
    // Context/cluster in the key: cycling contexts on the same
    // resource+namespace must not keep the old cluster's watch
    // alive (#123).
    let key = format!(
        "{}|{}|{}|{}|{}|{}",
        app.context_name,
        app.cluster_url,
        app.def.gvr.to_string_k9s(),
        app.scope.label(),
        app.label_selector.as_deref().unwrap_or(""),
        app.field_selector.as_deref().unwrap_or("")
    );
    if runtime.watch_key == key && runtime.watch_rx.is_some() {
        return;
    }
    runtime.stop_watch();
    let ns = if app.def.namespaced {
        app.scope.as_option().map(|s| s.to_string())
    } else {
        None
    };
    match client
        .watch_stream_selectors(
            &app.def.gvr,
            ns.as_deref(),
            &rv,
            app.label_selector.as_deref(),
            app.field_selector.as_deref(),
        )
        .await
    {
        Ok(stream) => {
            let (tx, rx) = tokio::sync::mpsc::channel::<serde_json::Value>(4096);
            runtime.watch_rx = Some(rx);
            runtime.watch_key = key;
            runtime.watch_retry_at = None;
            runtime.watch_task = Some(tokio::spawn(async move {
                use futures::StreamExt;
                // Events are size-capped in watch_stream; an
                // oversized/broken event ends the loop and the
                // ERROR below triggers a relist.
                let mut lines = stream;
                while let Some(Ok(line)) = lines.next().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<serde_json::Value>(&line) {
                        Ok(event) => {
                            if tx.send(event).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                // Signal relist when the watch ends.
                let _ = tx.send(serde_json::json!({"type": "ERROR"})).await;
            }));
        }
        Err(_) => {
            // e.g. HTTP 410 Gone on watch open: relist promptly
            // (backed off on repeats) instead of stalling until -r.
            runtime.watch_key.clear();
            runtime.schedule_watch_retry();
        }
    }
}

/// Interactive shell/attach: suspend the TUI and pass the terminal through.
pub(crate) async fn shell_or_attach(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    container: Option<String>,
    attach: bool,
) -> Result<()> {
    let Some(obj) = app.target_obj() else {
        return Ok(());
    };
    let ns = obj_namespace(&obj).to_string();
    let name = obj_name(&obj).to_string();
    if runtime.demo {
        app.status = format!(
            "{} {ns}/{name}: demo mode has no shell — connect to a cluster",
            if attach { "attach" } else { "shell" }
        );
        return Ok(());
    }
    let Some(client) = &runtime.client else {
        return Ok(());
    };
    // Upstream flashes an error for a non-Running pod instead
    // of attempting exec/attach (#154).
    if let Some(reason) = shell_blocked_reason(&obj) {
        app.error = Some(reason);
        return Ok(());
    }
    let attached_result = if attach {
        client.attach(&ns, &name, container.as_deref()).await
    } else {
        client.exec_shell(&ns, &name, container.as_deref()).await
    };
    let mut attached = match attached_result {
        Ok(a) => a,
        Err(e) => {
            app.error = Some(e.to_string());
            return Ok(());
        }
    };

    // Suspend TUI; keep raw mode so keystrokes pass through untouched.
    leave_screen(terminal)?;
    terminal.show_cursor()?;
    println!(
        "\r\n{} {}/{}{} — exit the shell to return to k9s-oxide\r",
        if attach { "Attaching to" } else { "Shell in" },
        crate::ui::clean_text(&ns),
        crate::ui::clean_text(&name),
        container
            .as_ref()
            .map(|c| format!(" [{}]", crate::ui::clean_text(c)))
            .unwrap_or_default()
    );

    let stdin = attached.stdin();
    let stdout = attached.stdout();
    let stderr = attached.stderr();
    let mut resize = attached.terminal_size();
    let status = attached.take_status();

    let stdin_task = tokio::spawn(async move {
        if let Some(mut writer) = stdin {
            let mut input = tokio::io::stdin();
            let _ = tokio::io::copy(&mut input, &mut writer).await;
        }
    });
    let stdout_task = tokio::spawn(async move {
        if let Some(mut reader) = stdout {
            let mut out = tokio::io::stdout();
            let _ = tokio::io::copy(&mut reader, &mut out).await;
        }
    });
    let stderr_task = tokio::spawn(async move {
        if let Some(mut reader) = stderr {
            let mut out = tokio::io::stderr();
            let _ = tokio::io::copy(&mut reader, &mut out).await;
        }
    });
    let resize_task = tokio::spawn(async move {
        use futures::SinkExt;
        let mut tracker = crate::client::ResizeTracker::default();
        loop {
            if let Ok((w, h)) = crossterm::terminal::size()
                && let Some((width, height)) = tracker.next(w, h)
                && let Some(tx) = resize.as_mut()
            {
                let _ = tx.send(kube::api::TerminalSize { width, height }).await;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });

    if let Some(status) = status {
        let _ = status.await;
    } else {
        let _ = attached.join().await;
    }
    stdin_task.abort();
    stdout_task.abort();
    stderr_task.abort();
    resize_task.abort();

    resume_terminal(terminal, app.mouse, false)?;
    app.status = format!("{} session ended", if attach { "attach" } else { "shell" });
    load(app, runtime).await;
    Ok(())
}

/// Start a local TCP listener forwarding to a pod port. Services resolve
/// to a backing pod via their selector.
pub(crate) async fn start_forward(
    app: &mut App,
    runtime: &mut Runtime,
    local: u16,
    mut remote: u16,
) {
    let Some(obj) = app.target_obj() else {
        return;
    };
    let ns = obj_namespace(&obj).to_string();
    let mut pod = obj_name(&obj).to_string();
    // `k9s.portForwardAddress` / `K9S_DEFAULT_PF_ADDRESS`
    // (#152); unset binds dual loopback below.
    let pf_address = runtime
        .port_forward_address
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.strip_prefix('[')
                .and_then(|a| a.strip_suffix(']'))
                .unwrap_or(a)
                .to_string()
        });
    if runtime.demo {
        let host = pf_address.as_deref().unwrap_or("localhost");
        app.status =
            format!("port-forward {host}:{local} -> {ns}/{pod}:{remote} (demo, not bound)");
        return;
    }
    let Some(client) = runtime.client.clone() else {
        return;
    };
    // Only Services resolve through a selector to a backing pod;
    // a Pod forwards to itself (#123).
    if app.def.gvr.resource == "services"
        && !start_forward_service(app, &client, &ns, &mut pod, &mut remote, local, &obj).await
    {
        return;
    }
    if runtime.forwards.iter().any(|f| f.local == local) {
        app.error = Some(format!("local port {local} already forwarding"));
        return;
    }
    // Configured address binds exactly that interface;
    // otherwise bind IPv4 and IPv6 loopback (k9s #4398:
    // IPv6-only clients reported the port unavailable when
    // only 127.0.0.1 was bound).
    let bind_host = pf_address.as_deref().unwrap_or("127.0.0.1");
    let listener_v4 = match tokio::net::TcpListener::bind((bind_host, local)).await {
        Ok(listener) => listener,
        Err(e) => {
            app.error = Some(format!("bind {bind_host}:{local}: {e}"));
            return;
        }
    };
    let listener_v6 = if pf_address.is_some() {
        None
    } else {
        tokio::net::TcpListener::bind(("::1", local)).await.ok()
    };
    let forward_ns = ns.clone();
    let forward_pod = pod.clone();
    let task = tokio::spawn(async move {
        let accept_loop = |listener: tokio::net::TcpListener,
                           client: crate::client::KubeClient,
                           ns: String,
                           pod: String| async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let client = client.clone();
                let ns = ns.clone();
                let pod = pod.clone();
                tokio::spawn(async move {
                    if let Ok(mut forwarder) = client.portforward(&ns, &pod, remote).await
                        && let Some(mut stream) = forwarder.take_stream(remote)
                    {
                        let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                    }
                });
            }
        };
        match listener_v6 {
            Some(v6) => {
                tokio::join!(
                    accept_loop(
                        listener_v4,
                        client.clone(),
                        forward_ns.clone(),
                        forward_pod.clone()
                    ),
                    accept_loop(v6, client, forward_ns, forward_pod)
                );
            }
            None => {
                accept_loop(listener_v4, client, forward_ns, forward_pod).await;
            }
        }
    });
    runtime.forwards.push(Forward {
        namespace: ns.clone(),
        pod: pod.clone(),
        local,
        remote,
        task,
    });
    let host = pf_address.as_deref().unwrap_or("localhost");
    app.status = format!("forwarding {host}:{local} -> {ns}/{pod}:{remote} (:pf to manage)");
}

async fn start_forward_service(
    app: &mut App,
    client: &KubeClient,
    ns: &str,
    pod: &mut String,
    remote: &mut u16,
    _local: u16,
    obj: &serde_json::Value,
) -> bool {
    // Resolve service -> first pod matching its selector.
    let svc = crate::types::Service::parse(obj);
    let selector = svc.spec.selector.clone();
    let svc_ports = svc.spec.ports.clone();
    let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
    match client.list(&pods_gvr, Some(ns)).await {
        Ok(pods) => {
            let matched = pods.iter().find(|candidate| {
                let pod = crate::types::Pod::parse(candidate);
                if pod.status.phase != Some("Running") || pod.metadata.deletion_timestamp.is_some()
                {
                    return false;
                }
                let Some(Some(selector)) = &selector else {
                    return false;
                };
                selector.iter().all(|(k, v)| {
                    pod.metadata
                        .labels
                        .as_ref()
                        .and_then(|labels| labels.get(k).copied())
                        == Some(*v)
                })
            });
            match matched {
                Some(candidate) => {
                    *pod = obj_name(candidate).to_string();
                    // Map service port -> targetPort (int or
                    // named container port) on the backing pod.
                    if let Some(svc_port) = svc_ports
                        .as_ref()
                        .and_then(|ports| ports.iter().find(|p| p.port == Some(*remote as i64)))
                    {
                        match &svc_port.target_port {
                            Some(crate::types::QuantityValue::Other(
                                serde_json::Value::Number(n),
                            )) => {
                                if let Some(tp) = n.as_u64().filter(|p| (1..=65535).contains(p)) {
                                    *remote = tp as u16;
                                }
                            }
                            Some(crate::types::QuantityValue::Text(port_name)) => {
                                if let Some(tp) = crate::types::Pod::parse(candidate)
                                    .spec
                                    .containers
                                    .as_ref()
                                    .and_then(|containers| {
                                        containers.iter().find_map(|c| {
                                            c.ports.as_ref().and_then(|ports| {
                                                ports
                                                    .iter()
                                                    .find(|p| p.name == Some(port_name.as_str()))
                                            })
                                        })
                                    })
                                    .and_then(|p| p.container_port)
                                    .filter(|p| (1..=65535).contains(p))
                                {
                                    *remote = tp as u16;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                None => {
                    app.error = Some(format!("no backing pod found for service {pod}"));
                    return false;
                }
            }
        }
        Err(e) => {
            app.error = Some(format!("resolving service {pod}: {e}"));
            return false;
        }
    }
    true
}

pub(crate) fn container_rows(pod: &serde_json::Value) -> Vec<Vec<String>> {
    // Typed Pod projection instead of pointer-walking Value (#84).
    let pod = crate::types::Pod::parse(pod);
    let containers = pod.spec.containers.as_deref().unwrap_or_default();
    containers
        .iter()
        .map(|c| {
            let name = c.name.unwrap_or_default();
            let status = pod
                .status
                .container_statuses
                .iter()
                .find(|s| s.name == Some(name));
            let state = match status {
                Some(s) if s.state.waiting.is_some() => "waiting",
                Some(s) if s.state.terminated.is_some() => "terminated",
                Some(s) if s.state.running.is_some() => "running",
                _ => "unknown",
            };
            vec![
                name.to_string(),
                c.image.unwrap_or_default().to_string(),
                status.map(|s| s.ready).unwrap_or(false).to_string(),
                status
                    .and_then(|s| s.restart_count)
                    .unwrap_or(0)
                    .to_string(),
                state.to_string(),
            ]
        })
        .collect()
}

pub(crate) async fn load_workloads(app: &mut App, runtime: &mut Runtime) {
    const KINDS: &[(&str, &str, &str, &str)] = &[
        ("apps", "v1", "deployments", "Deployment"),
        ("apps", "v1", "statefulsets", "StatefulSet"),
        ("apps", "v1", "daemonsets", "DaemonSet"),
        ("apps", "v1", "replicasets", "ReplicaSet"),
        ("batch", "v1", "jobs", "Job"),
        ("batch", "v1", "cronjobs", "CronJob"),
    ];
    // Configurable extra workload resources incl. CRDs (k9s #4089):
    // config `k9s.workloads: [apps/v1/deployments, example.com/v1/widgets]`
    let mut kinds: Vec<(String, String, String, String)> = KINDS
        .iter()
        .map(|(g, v, r, k)| (g.to_string(), v.to_string(), r.to_string(), k.to_string()))
        .collect();
    for extra in app.workload_resources.clone() {
        let parts: Vec<&str> = extra.split('/').collect();
        let (group, version, resource) = match parts.as_slice() {
            [g, v, r] => (g.to_string(), v.to_string(), r.to_string()),
            [r] => (String::new(), "v1".to_string(), r.to_string()),
            _ => continue,
        };
        if kinds.iter().any(|(_, _, r, _)| *r == resource) {
            continue;
        }
        kinds.push((group, version, resource.clone(), resource));
    }
    let mut rows: Vec<Vec<String>> = Vec::new();
    let ns = app.scope.as_option().map(|s| s.to_string());
    for (group, version, resource, kind) in &kinds {
        let (group, version, resource, kind) = (
            group.as_str(),
            version.as_str(),
            resource.as_str(),
            kind.as_str(),
        );
        let gvr = crate::resource::Gvr::new(group, version, resource);
        let items = if runtime.demo {
            let mut items = demo::demo_objects(&gvr);
            if let Some(ns) = &ns {
                items.retain(|o| obj_namespace(o) == ns);
            }
            items
        } else if let Some(client) = &runtime.client {
            client.list(&gvr, ns.as_deref()).await.unwrap_or_default()
        } else {
            Vec::new()
        };
        for obj in items {
            let ready = match resource {
                "deployments" | "statefulsets" | "replicasets" => {
                    let (ready, desired) = match resource {
                        "statefulsets" => {
                            let sts = crate::types::StatefulSet::parse(&obj);
                            (sts.status.ready_replicas, sts.spec.replicas)
                        }
                        "replicasets" => {
                            let rs = crate::types::ReplicaSet::parse(&obj);
                            (rs.status.ready_replicas, rs.spec.replicas)
                        }
                        _ => {
                            let dep = crate::types::Deployment::parse(&obj);
                            (dep.status.ready_replicas, dep.spec.replicas)
                        }
                    };
                    format!(
                        "{}/{}",
                        ready.filter(|n| *n >= 0).unwrap_or(0),
                        desired.filter(|n| *n >= 0).unwrap_or(1)
                    )
                }
                "daemonsets" => {
                    let ds = crate::types::DaemonSet::parse(&obj);
                    format!(
                        "{}/{}",
                        ds.status.number_ready.filter(|n| *n >= 0).unwrap_or(0),
                        ds.status
                            .desired_number_scheduled
                            .filter(|n| *n >= 0)
                            .unwrap_or(0)
                    )
                }
                "jobs" => format!(
                    "{} succeeded",
                    crate::types::Job::parse(&obj)
                        .status
                        .succeeded
                        .filter(|n| *n >= 0)
                        .unwrap_or(0)
                ),
                "cronjobs" => crate::types::CronJob::parse(&obj)
                    .spec
                    .schedule
                    .unwrap_or("")
                    .to_string(),
                _ => String::new(),
            };
            rows.push(vec![
                obj_namespace(&obj).to_string(),
                kind.to_string(),
                obj_name(&obj).to_string(),
                ready,
            ]);
        }
    }
    rows.sort();
    app.synthetic = Some((
        vec![
            "NAMESPACE".into(),
            "KIND".into(),
            "NAME".into(),
            "READY".into(),
        ],
        rows,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn container_rows_typed_projection() {
        let pod = json!({
            "spec": {"containers": [
                {"name": "web", "image": "nginx:1.27"},
                {"name": "side", "image": "proxy:2"}
            ]},
            "status": {"containerStatuses": [
                {"name": "web", "ready": true, "restartCount": 2, "state": {"running": {}}},
                {"name": "side", "ready": false, "restartCount": 0,
                 "state": {"waiting": {"reason": "CrashLoopBackOff"}}}
            ]}
        });
        assert_eq!(
            container_rows(&pod),
            vec![
                vec!["web", "nginx:1.27", "true", "2", "running"],
                vec!["side", "proxy:2", "false", "0", "waiting"],
            ]
        );
        // No spec/status at all: empty, not a panic.
        assert!(container_rows(&json!({})).is_empty());
    }

    const ORIGINAL: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm\n  namespace: default\ndata:\n  k: v\n";

    fn classify(edited: &str, presented: &str) -> EditStep {
        classify_edit(
            edited,
            ORIGINAL,
            presented,
            "cm",
            "default",
            true,
            "ConfigMap",
        )
    }

    #[test]
    fn issue_154_edit_parse_error_retries_preserving_edits() {
        // YAML typo: must not exit or lose edits; retry content
        // carries the error as comments plus the user's text.
        let typo = ORIGINAL.replace("  k: v", "   k: v\n  bad: [");
        match classify(&typo, ORIGINAL) {
            EditStep::Retry { msg, commented } => {
                assert!(msg.contains("error parsing edited YAML"), "{msg}");
                assert!(commented.contains("bad: ["), "{commented}");
                assert!(commented.starts_with("# kube-oxide:"), "{commented}");
                // User fixes the typo in the reopened editor: the
                // fixed document (header still present) is Ready,
                // so the loop re-applies instead of discarding it.
                let fixed = commented
                    .replace("   k: v", "  k: v")
                    .replace("bad: [", "k2: v2");
                match classify(&fixed, &commented) {
                    EditStep::Ready(v) => assert_eq!(v["data"]["k2"], "v2"),
                    other => panic!("expected Ready, got {other:?}"),
                }
                // Exiting the reopened editor unchanged aborts
                // instead of looping forever.
                assert!(matches!(
                    classify(&commented, &commented),
                    EditStep::AbortUnchanged
                ));
            }
            other => panic!("expected Retry, got {other:?}"),
        }
    }

    #[test]
    fn issue_154_edit_identity_and_no_change() {
        assert!(matches!(classify(ORIGINAL, ORIGINAL), EditStep::NoChanges));
        let renamed = ORIGINAL.replace("name: cm", "name: other");
        match classify(&renamed, ORIGINAL) {
            EditStep::Retry { msg, commented } => {
                assert!(msg.contains("name/namespace/kind"), "{msg}");
                assert!(commented.contains("name: other"));
            }
            other => panic!("expected Retry, got {other:?}"),
        }
        // Reverting to the original after an error is no-change,
        // even with the error header still on top.
        let commented = prepend_edit_error(ORIGINAL, "boom");
        assert!(matches!(
            classify(&commented, &commented),
            EditStep::NoChanges
        ));
    }

    #[test]
    fn issue_154_editor_precedence() {
        let pick = |vars: &[(&str, &str)]| {
            editor_from_vars(|k| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            })
        };
        assert_eq!(
            pick(&[
                ("K9S_EDITOR", "nvim"),
                ("KUBE_EDITOR", "code -w"),
                ("VISUAL", "vim"),
                ("EDITOR", "nano"),
            ]),
            "nvim"
        );
        assert_eq!(
            pick(&[("KUBE_EDITOR", "code -w"), ("VISUAL", "vim")]),
            "code -w"
        );
        assert_eq!(pick(&[("VISUAL", "vim"), ("EDITOR", "nano")]), "vim");
        assert_eq!(pick(&[("EDITOR", "nano")]), "nano");
        assert_eq!(pick(&[("K9S_EDITOR", "  "), ("EDITOR", "nano")]), "nano");
        assert_eq!(pick(&[]), "vi");
    }

    #[test]
    fn issue_154_shell_blocked_unless_running() {
        for phase in ["Pending", "Succeeded", "Failed", "Unknown"] {
            let pod = json!({"metadata": {"name": "p"}, "status": {"phase": phase}});
            let reason = shell_blocked_reason(&pod).expect(phase);
            assert!(reason.contains(phase), "{reason}");
        }
        let running = json!({"metadata": {"name": "p"}, "status": {"phase": "Running"}});
        assert_eq!(shell_blocked_reason(&running), None);
        // Synthetic node-shell context has no phase: allowed.
        let synthetic = json!({"metadata": {"name": "p"}, "spec": {"containers": []}});
        assert_eq!(shell_blocked_reason(&synthetic), None);
        let terminating = json!({"metadata": {"name": "p", "deletionTimestamp": "2026-01-01T00:00:00Z"},
                                  "status": {"phase": "Running"}});
        assert!(shell_blocked_reason(&terminating).is_some());
    }
}
