// SPDX-License-Identifier: Apache-2.0
//! kube-oxide entry point: CLI, connection, event loop, async actions.

use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use kube_oxide::app::{Action, App, Mode, Mutation, Scope};
use kube_oxide::cli::{Cli, Sub};
use kube_oxide::client::{KubeClient, list_contexts};
use kube_oxide::config::AppConfig;
use kube_oxide::demo;
use kube_oxide::resource::{Resolved, SpecialView, obj_name, obj_namespace, resolve};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.subcommand {
        Some(Sub::Version) => {
            println!(
                "kube-oxide {} (k9s port; upstream parity target: k9s master)",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        Some(Sub::Info) => {
            print_info(&cli);
            return Ok(());
        }
        None => {}
    }
    run(cli).await
}

fn print_info(cli: &Cli) {
    let cfg = AppConfig::load();
    println!("kube-oxide {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Config:  {}",
        cfg.config_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none found (checked kube-oxide/ then k9s/ XDG dirs)".into())
    );
    println!(
        "Aliases: {}",
        cfg.aliases_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none found".into())
    );
    println!(
        "Log:     {}",
        cli.log_file
            .clone()
            .unwrap_or_else(|| "stderr (default)".into())
    );
    let contexts = list_contexts(cli);
    if contexts.is_empty() {
        println!("Contexts: none (no kubeconfig found; --demo works without one)");
    } else {
        println!("Contexts:");
        for ctx in contexts {
            println!(
                "  {}{} cluster={} user={} namespace={}",
                if ctx.current { "* " } else { "  " },
                ctx.name,
                ctx.cluster,
                ctx.user,
                if ctx.namespace.is_empty() {
                    "default"
                } else {
                    &ctx.namespace
                }
            );
        }
    }
}

struct Runtime {
    cli: Cli,
    client: Option<KubeClient>,
    demo: bool,
    log_rx: Option<tokio::sync::mpsc::Receiver<String>>,
    log_task: Option<tokio::task::JoinHandle<()>>,
    watch_rx: Option<tokio::sync::mpsc::Receiver<serde_json::Value>>,
    watch_task: Option<tokio::task::JoinHandle<()>>,
    watch_key: String,
    forwards: Vec<Forward>,
}

struct Forward {
    namespace: String,
    pod: String,
    local: u16,
    remote: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Runtime {
    fn stop_logs(&mut self) {
        if let Some(task) = self.log_task.take() {
            task.abort();
        }
        self.log_rx = None;
    }
    fn stop_watch(&mut self) {
        if let Some(task) = self.watch_task.take() {
            task.abort();
        }
        self.watch_rx = None;
        self.watch_key.clear();
    }
}

async fn run(cli: Cli) -> Result<()> {
    let cfg = AppConfig::load();
    let refresh_secs = cli.refresh.unwrap_or(cfg.refresh_rate_secs).max(0.5);

    let (client, context_name, cluster_url, default_ns) = if cli.demo {
        (
            None,
            "demo".to_string(),
            "demo".to_string(),
            "default".to_string(),
        )
    } else {
        let client = KubeClient::connect(&cli).await?;
        let info = (
            client.context_name.clone(),
            client.cluster_url.clone(),
            client.default_namespace.clone(),
        );
        (Some(client), info.0, info.1, info.2)
    };

    let initial = cli
        .command
        .clone()
        .unwrap_or_else(|| cfg.default_view.clone());
    let def = match resolve(&initial, &cfg.aliases) {
        Some(Resolved::Resource(def)) => def,
        _ => match resolve("pods", &[]) {
            Some(Resolved::Resource(def)) => def,
            _ => unreachable!("pods is in the registry"),
        },
    };
    let scope = if cli.all_namespaces {
        Scope::All
    } else if let Some(ns) = cli.namespace.clone().or(cfg.default_namespace.clone()) {
        Scope::Namespace(ns)
    } else if def.namespaced {
        Scope::Namespace(default_ns)
    } else {
        Scope::All
    };

    let mut app = App::new(def, scope);
    app.readonly = if cli.write {
        false
    } else if cli.readonly {
        true
    } else {
        cfg.read_only
    };
    app.demo = cli.demo;
    app.context_name = context_name;
    app.cluster_url = cluster_url;
    app.user_aliases = cfg.aliases.clone();
    app.favorite_namespaces = cfg.favorite_namespaces.clone();
    app.headless = cli.headless || cfg.headless;
    app.logoless = cli.logoless || cfg.logoless;
    app.crumbsless = cli.crumbsless || cfg.crumbsless;

    let mut runtime = Runtime {
        cli,
        client,
        demo: app.demo,
        log_rx: None,
        log_task: None,
        watch_rx: None,
        watch_task: None,
        watch_key: String::new(),
        forwards: Vec::new(),
    };

    if let Some(client) = &runtime.client {
        if let Ok(version) = client.server_version().await {
            app.server_version = version;
        }
    } else {
        app.server_version = "demo".into();
    }

    let mut terminal = setup_terminal(cfg.mouse)?;
    let result = event_loop(&mut terminal, &mut app, &mut runtime, refresh_secs).await;
    restore_terminal(&mut terminal, cfg.mouse)?;
    result
}

fn setup_terminal(mouse: bool) -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    if mouse {
        execute!(stdout, crossterm::event::EnableMouseCapture)?;
    }
    let backend = CrosstermBackend::new(stdout);
    Ok(Terminal::new(backend)?)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>, mouse: bool) -> Result<()> {
    disable_raw_mode()?;
    if mouse {
        execute!(
            terminal.backend_mut(),
            crossterm::event::DisableMouseCapture
        )?;
    }
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    Ok(())
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    refresh_secs: f64,
) -> Result<()> {
    load(app, runtime).await;
    let mut last_refresh = Instant::now();
    loop {
        terminal.draw(|frame| kube_oxide::ui::draw(frame, app))?;

        if event::poll(Duration::from_millis(200))?
            && let Event::Key(key) = event::read()?
        {
            if key.kind == KeyEventKind::Release {
                continue;
            }
            let action = app.on_key(key);
            if handle_action(terminal, app, runtime, action).await? {
                return Ok(());
            }
            last_refresh = Instant::now();
        }
        // Streamed log lines.
        if let Some(rx) = &mut runtime.log_rx {
            let mut lines = Vec::new();
            while let Ok(line) = rx.try_recv() {
                lines.push(line);
            }
            if !lines.is_empty() {
                app.push_log_lines(lines);
            }
        }
        if !matches!(app.mode, Mode::Logs { .. }) && runtime.log_rx.is_some() {
            runtime.stop_logs();
        }
        // Watch events.
        let mut watch_broken = false;
        if let Some(rx) = &mut runtime.watch_rx {
            while let Ok(event) = rx.try_recv() {
                if !app.apply_watch_event(&event) {
                    watch_broken = true;
                }
            }
        }
        if watch_broken {
            runtime.stop_watch();
            load(app, runtime).await;
            last_refresh = Instant::now();
        }
        // Polling fallback when no watch is running.
        if runtime.watch_rx.is_none()
            && matches!(app.mode, Mode::Table)
            && app.special.is_none()
            && last_refresh.elapsed() >= Duration::from_secs_f64(refresh_secs)
        {
            load(app, runtime).await;
            last_refresh = Instant::now();
        }
    }
}

/// Returns true when the app should quit.
async fn handle_action(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    action: Action,
) -> Result<bool> {
    match action {
        Action::None => Ok(false),
        Action::Quit => Ok(true),
        Action::Load => {
            load(app, runtime).await;
            Ok(false)
        }
        Action::DeleteSelected => {
            if let Some(obj) = app.selected_obj().cloned() {
                let ns = obj_namespace(&obj).to_string();
                let name = obj_name(&obj).to_string();
                if runtime.demo {
                    app.rows.retain(|o| obj_name(o) != name);
                    app.status = format!("deleted {name} (demo)");
                } else if let Some(client) = &runtime.client {
                    let ns_opt = if app.def.namespaced {
                        Some(ns.as_str())
                    } else {
                        None
                    };
                    match client.delete(&app.def.gvr, ns_opt, &name).await {
                        Ok(()) => app.status = format!("deleted {name}"),
                        Err(e) => app.error = Some(format!("delete {name}: {e}")),
                    }
                }
                load(app, runtime).await;
            }
            Ok(false)
        }
        Action::ShowLogs {
            previous,
            container,
        } => {
            if let Some(obj) = app.target_obj() {
                let ns = obj_namespace(&obj).to_string();
                let name = obj_name(&obj).to_string();
                let container = container.or_else(|| {
                    obj.pointer("/spec/containers/0/name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                });
                runtime.stop_logs();
                if runtime.demo {
                    app.show_logs(format!("Logs {ns}/{name}"), &demo::demo_logs(&name));
                } else if previous {
                    if let Some(client) = &runtime.client {
                        let body = match client
                            .pod_logs(&ns, &name, container.as_deref(), 500, true)
                            .await
                        {
                            Ok(text) => text,
                            Err(e) => format!("logs failed: {e}"),
                        };
                        app.show_logs(format!("Logs {ns}/{name} (previous)"), &body);
                    }
                } else if let Some(client) = &runtime.client {
                    match client
                        .pod_logs_stream(&ns, &name, container.as_deref(), 500, false)
                        .await
                    {
                        Ok(stream) => {
                            app.show_logs(format!("Logs {ns}/{name}"), "");
                            let (tx, rx) = tokio::sync::mpsc::channel::<String>(1024);
                            runtime.log_rx = Some(rx);
                            runtime.log_task = Some(tokio::spawn(async move {
                                use futures::StreamExt;
                                use futures::io::AsyncBufReadExt;
                                let mut lines = stream.lines();
                                while let Some(Ok(line)) = lines.next().await {
                                    if tx.send(line).await.is_err() {
                                        break;
                                    }
                                }
                            }));
                        }
                        Err(e) => {
                            app.show_logs(
                                format!("Logs {ns}/{name}"),
                                &format!("logs failed: {e}"),
                            );
                        }
                    }
                }
            }
            Ok(false)
        }
        Action::Shell { container } => {
            shell_or_attach(terminal, app, runtime, container, false).await?;
            Ok(false)
        }
        Action::Attach { container } => {
            shell_or_attach(terminal, app, runtime, container, true).await?;
            Ok(false)
        }
        Action::PortForward { local, remote } => {
            start_forward(app, runtime, local, remote).await;
            Ok(false)
        }
        Action::StopForward => {
            if let Some(row) = app.selected_synthetic() {
                // Row: NAMESPACE POD LOCAL REMOTE
                if let (Some(ns), Some(pod), Some(local)) = (row.first(), row.get(1), row.get(2)) {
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
            match screen_dump(terminal, &runtime.cli) {
                Ok(path) => app.status = format!("screen dump: {}", path.display()),
                Err(e) => app.error = Some(format!("screen dump: {e}")),
            }
            Ok(false)
        }
        Action::DescribeEvents => {
            describe_with_events(app, runtime).await;
            Ok(false)
        }
        Action::EditSelected => {
            edit_selected(terminal, app, runtime).await?;
            Ok(false)
        }
        Action::ScaleSelected(replicas) => {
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
        Action::SwitchContext(name) => {
            if runtime.demo {
                app.status = "context switching needs a real kubeconfig".into();
                return Ok(false);
            }
            let mut cli = runtime.cli.clone();
            cli.context = Some(name.clone());
            match KubeClient::connect(&cli).await {
                Ok(client) => {
                    app.context_name = client.context_name.clone();
                    app.cluster_url = client.cluster_url.clone();
                    if let Ok(version) = client.server_version().await {
                        app.server_version = version;
                    }
                    runtime.client = Some(client);
                    runtime.cli = cli;
                    app.special = None;
                    app.synthetic = None;
                    app.status = format!("context: {name}");
                    load(app, runtime).await;
                }
                Err(e) => app.error = Some(format!("switch context {name}: {e}")),
            }
            Ok(false)
        }
    }
}

async fn load(app: &mut App, runtime: &mut Runtime) {
    app.loading = true;
    app.error = None;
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
            return;
        }
        Some(SpecialView::Contexts) => {
            runtime.stop_watch();
            let contexts = list_contexts(&runtime.cli);
            let rows = contexts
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
            return;
        }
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
            return;
        }
        Some(SpecialView::Workloads) => {
            runtime.stop_watch();
            load_workloads(app, runtime).await;
            app.loading = false;
            return;
        }
        Some(_) => {
            runtime.stop_watch();
            app.loading = false;
            return;
        }
        None => {}
    }

    if runtime.demo {
        let mut rows = demo::demo_objects(&app.def.gvr);
        if let Scope::Namespace(ns) = &app.scope
            && app.def.namespaced
        {
            rows.retain(|o| obj_namespace(o) == ns);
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
        return;
    }

    let Some(client) = &runtime.client else {
        app.loading = false;
        return;
    };
    let ns = if app.def.namespaced {
        app.scope.as_option()
    } else {
        None
    };
    match client.list_with_rv(&app.def.gvr, ns).await {
        Ok((rows, rv)) => {
            app.set_rows(rows);
            if matches!(app.def.gvr.resource.as_str(), "pods" | "nodes") {
                let ns = if app.def.namespaced {
                    app.scope.as_option()
                } else {
                    None
                };
                app.metrics = client.metrics(&app.def.gvr.resource, ns).await;
            }
            start_watch(app, runtime, rv).await;
        }
        Err(first_err) => {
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
    app.loading = false;
}

async fn edit_selected(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
) -> Result<()> {
    let Some(obj) = app.selected_obj().cloned() else {
        return Ok(());
    };
    let ns = obj_namespace(&obj).to_string();
    let name = obj_name(&obj).to_string();
    let yaml = serde_yaml_ng::to_string(&kube_oxide::app::clean_for_display(&obj))
        .context("serializing object to YAML")?;

    let path = std::env::temp_dir().join(format!("kube-oxide-edit-{name}.yaml"));
    std::fs::write(&path, &yaml)?;

    // Suspend TUI, run $EDITOR, resume.
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| "vi".into());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(&path)
        .status();
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    enable_raw_mode()?;
    terminal.clear()?;

    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            app.status = format!("editor exited with {s}; no changes applied");
            return Ok(());
        }
        Err(e) => {
            app.error = Some(format!("running editor {editor}: {e}"));
            return Ok(());
        }
    }

    let edited = std::fs::read_to_string(&path)?;
    if edited == yaml {
        app.status = "no changes".into();
        return Ok(());
    }
    let value: serde_json::Value =
        serde_yaml_ng::from_str(&edited).context("parsing edited YAML")?;
    if runtime.demo {
        app.status = format!("edited {name} (demo, not applied)");
        return Ok(());
    }
    if let Some(client) = &runtime.client {
        let ns_opt = if app.def.namespaced {
            Some(ns.as_str())
        } else {
            None
        };
        match client.replace(&app.def.gvr, ns_opt, &name, value).await {
            Ok(_) => app.status = format!("edited {name}"),
            Err(e) => app.error = Some(format!("edit {name}: {e}")),
        }
    }
    load(app, runtime).await;
    Ok(())
}

/// Start (or restart) the watch for the current view from a resourceVersion.
async fn start_watch(app: &mut App, runtime: &mut Runtime, rv: Option<String>) {
    let Some(rv) = rv else { return };
    let Some(client) = runtime.client.clone() else {
        return;
    };
    let key = format!("{}|{}", app.def.gvr.to_string_k9s(), app.scope.label());
    if runtime.watch_key == key && runtime.watch_rx.is_some() {
        return;
    }
    runtime.stop_watch();
    let ns = if app.def.namespaced {
        app.scope.as_option().map(|s| s.to_string())
    } else {
        None
    };
    match client.watch_stream(&app.def.gvr, ns.as_deref(), &rv).await {
        Ok(stream) => {
            let (tx, rx) = tokio::sync::mpsc::channel::<serde_json::Value>(4096);
            runtime.watch_rx = Some(rx);
            runtime.watch_key = key;
            runtime.watch_task = Some(tokio::spawn(async move {
                use futures::StreamExt;
                use futures::io::AsyncBufReadExt;
                let mut lines = stream.lines();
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
            // Polling fallback covers us.
            runtime.watch_key.clear();
        }
    }
}

/// Interactive shell/attach: suspend the TUI and pass the terminal through.
async fn shell_or_attach(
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
    let mut attached = if attach {
        client.attach(&ns, &name, container.as_deref()).await
    } else {
        client.exec_shell(&ns, &name, container.as_deref()).await
    }
    .inspect_err(|e| {
        app.error = Some(e.to_string());
    })?;

    // Suspend TUI; keep raw mode so keystrokes pass through untouched.
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    println!(
        "\r\n{} {ns}/{name}{} — exit the shell to return to kube-oxide\r",
        if attach { "Attaching to" } else { "Shell in" },
        container
            .as_ref()
            .map(|c| format!(" [{c}]"))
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
        let mut last = (0u16, 0u16);
        loop {
            if let Ok((w, h)) = crossterm::terminal::size()
                && (w, h) != last
            {
                last = (w, h);
                if let Some(tx) = resize.as_mut() {
                    let _ = tx
                        .send(kube::api::TerminalSize {
                            width: w,
                            height: h,
                        })
                        .await;
                }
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

    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.clear()?;
    app.status = format!("{} session ended", if attach { "attach" } else { "shell" });
    load(app, runtime).await;
    Ok(())
}

/// Start a local TCP listener forwarding to a pod port. Services resolve
/// to a backing pod via their selector.
async fn start_forward(app: &mut App, runtime: &mut Runtime, local: u16, remote: u16) {
    let Some(obj) = app.target_obj() else {
        return;
    };
    let ns = obj_namespace(&obj).to_string();
    let mut pod = obj_name(&obj).to_string();
    if runtime.demo {
        app.status =
            format!("port-forward localhost:{local} -> {ns}/{pod}:{remote} (demo, not bound)");
        return;
    }
    let Some(client) = runtime.client.clone() else {
        return;
    };
    if app.def.gvr.resource == "services" {
        // Resolve service -> first pod matching its selector.
        let selector = obj.pointer("/spec/selector").cloned();
        let pods_gvr = kube_oxide::resource::Gvr::new("", "v1", "pods");
        match client.list(&pods_gvr, Some(&ns)).await {
            Ok(pods) => {
                let matched = pods.iter().find(|candidate| {
                    let Some(selector) = selector.as_ref().and_then(|s| s.as_object()) else {
                        return false;
                    };
                    selector.iter().all(|(k, v)| {
                        candidate
                            .pointer("/metadata/labels")
                            .and_then(|labels| labels.get(k))
                            == Some(v)
                    })
                });
                match matched {
                    Some(candidate) => pod = obj_name(candidate).to_string(),
                    None => {
                        app.error = Some(format!("no backing pod found for service {pod}"));
                        return;
                    }
                }
            }
            Err(e) => {
                app.error = Some(format!("resolving service {pod}: {e}"));
                return;
            }
        }
    }
    if runtime.forwards.iter().any(|f| f.local == local) {
        app.error = Some(format!("local port {local} already forwarding"));
        return;
    }
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", local)).await {
        Ok(listener) => listener,
        Err(e) => {
            app.error = Some(format!("bind 127.0.0.1:{local}: {e}"));
            return;
        }
    };
    let forward_ns = ns.clone();
    let forward_pod = pod.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let client = client.clone();
            let ns = forward_ns.clone();
            let pod = forward_pod.clone();
            tokio::spawn(async move {
                if let Ok(mut forwarder) = client.portforward(&ns, &pod, remote).await
                    && let Some(mut stream) = forwarder.take_stream(remote)
                {
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                }
            });
        }
    });
    runtime.forwards.push(Forward {
        namespace: ns.clone(),
        pod: pod.clone(),
        local,
        remote,
        task,
    });
    app.status = format!("forwarding localhost:{local} -> {ns}/{pod}:{remote} (:pf to manage)");
}

fn container_rows(pod: &serde_json::Value) -> Vec<Vec<String>> {
    let statuses = pod
        .pointer("/status/containerStatuses")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let containers = pod
        .pointer("/spec/containers")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    containers
        .iter()
        .map(|c| {
            let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let image = c.get("image").and_then(|v| v.as_str()).unwrap_or("");
            let status = statuses
                .iter()
                .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(name));
            let ready = status
                .and_then(|s| s.get("ready"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let restarts = status
                .and_then(|s| s.get("restartCount"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let state = status
                .and_then(|s| s.get("state"))
                .and_then(|s| s.as_object())
                .and_then(|s| s.keys().next().cloned())
                .unwrap_or_else(|| "unknown".into());
            vec![
                name.to_string(),
                image.to_string(),
                if ready { "true".into() } else { "false".into() },
                restarts.to_string(),
                state,
            ]
        })
        .collect()
}

async fn load_workloads(app: &mut App, runtime: &mut Runtime) {
    const KINDS: &[(&str, &str, &str, &str)] = &[
        ("apps", "v1", "deployments", "Deployment"),
        ("apps", "v1", "statefulsets", "StatefulSet"),
        ("apps", "v1", "daemonsets", "DaemonSet"),
        ("apps", "v1", "replicasets", "ReplicaSet"),
        ("batch", "v1", "jobs", "Job"),
        ("batch", "v1", "cronjobs", "CronJob"),
    ];
    let mut rows: Vec<Vec<String>> = Vec::new();
    let ns = app.scope.as_option().map(|s| s.to_string());
    for (group, version, resource, kind) in KINDS {
        let gvr = kube_oxide::resource::Gvr::new(group, version, resource);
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
            let ready = match *resource {
                "deployments" | "statefulsets" | "replicasets" => format!(
                    "{}/{}",
                    obj.pointer("/status/readyReplicas")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    obj.pointer("/spec/replicas")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1)
                ),
                "daemonsets" => format!(
                    "{}/{}",
                    obj.pointer("/status/numberReady")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    obj.pointer("/status/desiredNumberScheduled")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                ),
                "jobs" => format!(
                    "{} succeeded",
                    obj.pointer("/status/succeeded")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                ),
                "cronjobs" => obj
                    .pointer("/spec/schedule")
                    .and_then(|v| v.as_str())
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

/// OSC 52 clipboard copy (works over SSH, no external tools).
fn copy_osc52(text: &str) {
    use std::io::Write;
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0] as u32,
            *chunk.get(1).unwrap_or(&0) as u32,
            *chunk.get(2).unwrap_or(&0) as u32,
        ];
        let acc = (b[0] << 16) | (b[1] << 8) | b[2];
        encoded.push(TABLE[(acc >> 18) as usize & 63] as char);
        encoded.push(TABLE[(acc >> 12) as usize & 63] as char);
        encoded.push(if chunk.len() > 1 {
            TABLE[(acc >> 6) as usize & 63] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            TABLE[acc as usize & 63] as char
        } else {
            '='
        });
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{encoded}\x07");
    let _ = out.flush();
}

fn screen_dump(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    cli: &Cli,
) -> Result<std::path::PathBuf> {
    let buffer = terminal.current_buffer_mut().clone();
    let area = buffer.area;
    let mut text = String::new();
    for y in 0..area.height {
        let mut line = String::new();
        for x in 0..area.width {
            line.push_str(buffer[(x, y)].symbol());
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    let dir = cli
        .screen_dump_dir
        .clone()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("kube-oxide-dumps"));
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("kube-oxide-{stamp}.txt"));
    std::fs::write(&path, text)?;
    Ok(path)
}

async fn describe_with_events(app: &mut App, runtime: &mut Runtime) {
    let Some(obj) = app.target_obj() else {
        return;
    };
    app.show_describe();
    if runtime.demo {
        return;
    }
    let Some(client) = &runtime.client else {
        return;
    };
    let name = obj_name(&obj).to_string();
    let ns = obj_namespace(&obj).to_string();
    let events_gvr = kube_oxide::resource::Gvr::new("", "v1", "events");
    let selector = format!("involvedObject.name={name}");
    let ns_opt = if ns.is_empty() {
        None
    } else {
        Some(ns.as_str())
    };
    if let Ok(events) = client
        .list_field_selector(&events_gvr, ns_opt, &selector)
        .await
        && !events.is_empty()
        && let Mode::Text { lines, .. } = &mut app.mode
    {
        lines.push(String::new());
        lines.push(format!("Events ({}):", events.len()));
        for event in &events {
            let kind = event
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("Normal");
            let reason = event.get("reason").and_then(|v| v.as_str()).unwrap_or("");
            let message = event.get("message").and_then(|v| v.as_str()).unwrap_or("");
            let count = event.get("count").and_then(|v| v.as_u64()).unwrap_or(1);
            lines.push(format!("  {kind} {reason} x{count}: {message}"));
        }
    }
}

async fn apply_mutation(app: &mut App, runtime: &mut Runtime, mutation: Mutation) {
    let Some(obj) = app.target_obj() else {
        return;
    };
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
                let patch = serde_json::json!({"spec": {"unschedulable": true}});
                client.merge_patch(&app.def.gvr, None, &name, patch).await?;
                let pods_gvr = kube_oxide::resource::Gvr::new("", "v1", "pods");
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
                job["metadata"]["name"] = serde_json::json!(format!("{name}-manual-{stamp}"));
                job["metadata"]["namespace"] = serde_json::json!(ns);
                if let Some(meta) = job.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("creationTimestamp");
                }
                let jobs_gvr = kube_oxide::resource::Gvr::new("batch", "v1", "jobs");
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
                        serde_json::json!(format!("{name}-rerun-{stamp}")),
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
                let jobs_gvr = kube_oxide::resource::Gvr::new("batch", "v1", "jobs");
                let created = client.create(&jobs_gvr, Some(&ns), job).await?;
                Ok(format!("rerun as {}", obj_name(&created)))
            }
        }
    }
    .await;
    match result {
        Ok(message) => app.status = message,
        Err(e) => app.error = Some(format!("{label} {name}: {e}")),
    }
    load(app, runtime).await;
}
