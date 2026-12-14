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
use kube_oxide::app::{Action, App, Mode, Scope};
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
    app.headless = cli.headless || cfg.headless;
    app.logoless = cli.logoless || cfg.logoless;
    app.crumbsless = cli.crumbsless || cfg.crumbsless;

    let mut runtime = Runtime {
        cli,
        client,
        demo: app.demo,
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
        if matches!(app.mode, Mode::Table)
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
        Action::ShowLogs { previous } => {
            if let Some(obj) = app.selected_obj().cloned() {
                let ns = obj_namespace(&obj).to_string();
                let name = obj_name(&obj).to_string();
                let container = obj
                    .pointer("/spec/containers/0/name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let body = if runtime.demo {
                    demo::demo_logs(&name)
                } else if let Some(client) = &runtime.client {
                    match client
                        .pod_logs(&ns, &name, container.as_deref(), 500, previous)
                        .await
                    {
                        Ok(text) => text,
                        Err(e) => format!("logs failed: {e}"),
                    }
                } else {
                    "no client".into()
                };
                app.show_text(format!("Logs {ns}/{name}"), &body);
            }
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
        Some(SpecialView::Contexts) => {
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
        Some(_) => {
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
    match client.list(&app.def.gvr, ns).await {
        Ok(rows) => app.set_rows(rows),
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
