// SPDX-License-Identifier: Apache-2.0
//! TUI/CLI entry point shared by k9s-oxide and k9so: connection, event loop, async actions.

use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crate::app::{Action, App, Mode, Mutation, Scope};
use crate::cli::{Cli, Sub};
use crate::client::{KubeClient, list_contexts};
use crate::config::AppConfig;
use crate::demo;
use crate::resource::{Resolved, SpecialView, obj_name, obj_namespace, resolve};
use anyhow::{Context, Result};
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind, MouseButton, MouseEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

pub async fn run() -> Result<()> {
    // Before anything can open a TLS connection; in a `fips` build
    // this installs the aws-lc-rs provider and asserts FIPS mode.
    crate::crypto::install_crypto_provider()?;
    let cli = Cli::parse();
    match cli.subcommand {
        Some(Sub::Kubectl { ref args }) => {
            return Err(crate::util::ExitError(crate::kubectl::run(args.clone()).await).into());
        }
        Some(Sub::Version { short }) => {
            if short {
                println!("k9s-oxide {}", env!("CARGO_PKG_VERSION"));
            } else {
                println!(
                    "k9s-oxide {} (k9s port; upstream parity target: k9s master)",
                    env!("CARGO_PKG_VERSION")
                );
            }
            return Ok(());
        }
        Some(Sub::Info) => {
            print_info(&cli);
            return Ok(());
        }
        Some(Sub::Completion { shell }) => {
            use clap::CommandFactory;
            let shell = match shell.to_lowercase().as_str() {
                "bash" => clap_complete::Shell::Bash,
                "zsh" => clap_complete::Shell::Zsh,
                "fish" => clap_complete::Shell::Fish,
                "powershell" => clap_complete::Shell::PowerShell,
                "elvish" => clap_complete::Shell::Elvish,
                other => anyhow::bail!("unknown shell {other} (bash|zsh|fish|powershell|elvish)"),
            };
            // Register under the invoked name (k9s-oxide or k9so).
            let bin = std::env::args()
                .next()
                .and_then(|a| {
                    std::path::Path::new(&a)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                })
                .filter(|s| s == "k9so" || s == "k9s-oxide")
                .unwrap_or_else(|| "k9s-oxide".into());
            let mut cmd = Cli::command();
            let static_bin: &'static str = if bin == "k9so" { "k9so" } else { "k9s-oxide" };
            cmd = cmd.name(static_bin).bin_name(static_bin);
            clap_complete::generate(shell, &mut cmd, bin, &mut std::io::stdout());
            return Ok(());
        }
        Some(_) => {
            return run_agent_command(&cli).await;
        }
        None => {}
    }
    run_tui(cli).await
}

/// Non-interactive agent commands + MCP server. JSON by default;
/// errors go to stderr as JSON with a non-zero exit.
async fn run_agent_command(cli: &Cli) -> Result<()> {
    let cfg = AppConfig::load();
    let client = if cli.demo {
        None
    } else {
        Some(KubeClient::connect(cli).await?)
    };
    // Effective read-only: --write overrides config, --readonly or
    // config readOnly otherwise (#45).
    let readonly = if cli.write {
        false
    } else if cli.readonly {
        true
    } else {
        cfg.read_only
    };
    let is_mcp = matches!(cli.subcommand, Some(Sub::Mcp));
    let agent = crate::agent::Agent {
        client,
        demo: cli.demo,
        write: cli.write,
        readonly,
        aliases: cfg.aliases.clone(),
        // CLI --show-secrets is explicit; MCP additionally needs
        // --write, and read-only always redacts (#45).
        show_secrets: cli.show_secrets && !readonly && (!is_mcp || cli.write),
    };
    let ns = if cli.all_namespaces {
        None
    } else {
        cli.namespace.as_deref()
    };
    let default_ns = cli.namespace.as_deref().unwrap_or("default");
    let (value, output) = match &cli.subcommand {
        Some(Sub::List {
            resource,
            filter,
            raw,
            output,
        }) => (
            agent.list(resource, ns, filter.as_deref(), *raw).await,
            output.clone(),
        ),
        Some(Sub::Get {
            resource,
            name,
            output,
        }) => (agent.get(resource, ns, name).await, output.clone()),
        Some(Sub::Describe {
            resource,
            name,
            output,
        }) => (agent.describe(resource, ns, name).await, output.clone()),
        Some(Sub::Logs {
            pod,
            container,
            tail,
            previous,
            since_seconds,
            output,
        }) => (
            agent
                .logs(
                    default_ns,
                    pod,
                    container.as_deref(),
                    *tail,
                    *previous,
                    *since_seconds,
                )
                .await,
            output.clone(),
        ),
        Some(Sub::Events {
            warnings_only,
            output,
        }) => (agent.events(ns, *warnings_only).await, output.clone()),
        Some(Sub::Pulse { output }) => (agent.pulse(ns).await, output.clone()),
        Some(Sub::Sanitize { output }) => (agent.sanitize(ns).await, output.clone()),
        Some(Sub::Resources { output }) => (Ok(agent.resources()), output.clone()),
        Some(Sub::Scale {
            resource,
            name,
            replicas,
        }) => (
            agent.scale(resource, default_ns, name, *replicas).await,
            "json".into(),
        ),
        Some(Sub::Restart { resource, name }) => (
            agent.restart(resource, default_ns, name).await,
            "json".into(),
        ),
        Some(Sub::Delete { resource, name }) => {
            (agent.delete(resource, ns, name).await, "json".into())
        }
        Some(Sub::Mcp) => return crate::agent::run_mcp(agent).await,
        _ => unreachable!("handled above"),
    };
    match value {
        Ok(value) => {
            print_agent_output(&value, &output)?;
            Ok(())
        }
        Err(e) => {
            eprintln!("{}", serde_json::json!({"error": format!("{e:#}")}));
            Err(crate::util::ExitError(1).into())
        }
    }
}

fn print_agent_output(value: &serde_json::Value, output: &str) -> Result<()> {
    match output {
        "json" => println!("{}", serde_json::to_string_pretty(value)?),
        "yaml" => print!("{}", crate::yaml::to_string(value)?),
        "table" => print_table(value),
        other => anyhow::bail!("unknown output {other} (json|yaml|table)"),
    }
    Ok(())
}

/// `-o table` for every agent shape (list/events/resources/findings/
/// pulse/get/describe/logs), never raw JSON (#23). Cluster-controlled
/// text is cleaned so crafted names can't inject terminal codes.
fn print_table(value: &serde_json::Value) {
    use serde_json::Value;
    let cell = |v: Option<&Value>| -> String {
        let s = match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(a)) => a
                .iter()
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        crate::ui::clean_text(&s)
    };
    let render = |headers: Vec<String>, rows: Vec<Vec<String>>| {
        let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
        for row in &rows {
            for (i, c) in row.iter().enumerate() {
                if i < widths.len() {
                    widths[i] = widths[i].max(c.chars().count());
                }
            }
        }
        let line = |row: &[String]| {
            row.iter()
                .enumerate()
                .map(|(i, c)| format!("{c:<width$}", width = widths.get(i).copied().unwrap_or(0)))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string()
        };
        println!("{}", line(&headers));
        for row in &rows {
            println!("{}", line(row));
        }
    };
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if let Some(items) = arr("items") {
        // list: column_order from agent, no duplicated name/namespace.
        let headers: Vec<String> = value
            .get("column_order")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_else(|| vec!["NAMESPACE".into(), "NAME".into()]);
        let rows = items
            .iter()
            .map(|item| {
                headers
                    .iter()
                    .map(|h| {
                        let key = h.to_lowercase();
                        if key == "name" || key == "namespace" {
                            cell(item.get(&key))
                        } else {
                            cell(item.get("columns").and_then(|c| c.get(&key)))
                        }
                    })
                    .collect()
            })
            .collect();
        render(headers, rows);
    } else if let Some(text) = value.get("describe").and_then(|v| v.as_str()) {
        // Describe carries an events array too; checking events
        // first dropped the description text (#52).
        // Clean per line: clean_text strips newlines too.
        for line in text.lines() {
            println!("{}", crate::ui::clean_text(line));
        }
        if let Some(events) = arr("events").filter(|e| !e.is_empty()) {
            println!();
            println!("Events:");
            let headers = ["TYPE", "REASON", "COUNT", "LAST SEEN", "MESSAGE"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            let rows = events
                .iter()
                .map(|e| {
                    vec![
                        cell(e.get("type")),
                        cell(e.get("reason")),
                        crate::resource::event_count(e)
                            .map(|c| c.to_string())
                            .unwrap_or_default(),
                        crate::resource::event_last_seen(e)
                            .unwrap_or_default()
                            .to_string(),
                        crate::resource::event_message(e)
                            .map(crate::ui::clean_text)
                            .unwrap_or_default(),
                    ]
                })
                .collect();
            render(headers, rows);
        }
    } else if let Some(events) = arr("events") {
        let headers = [
            "NAMESPACE",
            "TYPE",
            "REASON",
            "OBJECT",
            "COUNT",
            "LAST SEEN",
            "MESSAGE",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let rows = events
            .iter()
            .map(|e| {
                vec![
                    cell(e.get("namespace")),
                    cell(e.get("type")),
                    cell(e.get("reason")),
                    match (cell(e.get("object_kind")), cell(e.get("object"))) {
                        (k, n) if !k.is_empty() => format!("{}/{n}", k.to_lowercase()),
                        (_, n) => n,
                    },
                    cell(e.get("count")),
                    cell(e.get("last_seen")),
                    cell(e.get("message")),
                ]
            })
            .collect();
        render(headers, rows);
    } else if let Some(resources) = arr("resources") {
        let headers = [
            "RESOURCE",
            "GROUP",
            "VERSION",
            "KIND",
            "NAMESPACED",
            "ALIASES",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let rows = resources
            .iter()
            .map(|r| {
                [
                    "resource",
                    "group",
                    "version",
                    "kind",
                    "namespaced",
                    "aliases",
                ]
                .iter()
                .map(|k| cell(r.get(k)))
                .collect()
            })
            .collect();
        render(headers, rows);
    } else if let Some(findings) = arr("findings") {
        let headers = ["NAMESPACE", "POD", "CONTAINER", "SEVERITY", "ISSUE"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let rows = findings
            .iter()
            .map(|f| {
                ["namespace", "pod", "container", "severity", "issue"]
                    .iter()
                    .map(|k| cell(f.get(k)))
                    .collect()
            })
            .collect();
        render(headers, rows);
    } else if let Some(lines) = arr("lines") {
        for line in lines {
            println!("{}", cell(Some(line)));
        }
    } else if let Some(obj) = value.as_object() {
        // pulse / get / misc: key-value table, nested flattened one level.
        let mut rows = Vec::new();
        for (k, v) in obj {
            match v {
                Value::Object(inner) => {
                    for (ik, iv) in inner {
                        rows.push(vec![format!("{k}.{ik}"), cell(Some(iv))]);
                    }
                }
                Value::Array(_) => rows.push(vec![
                    k.clone(),
                    format!("[{} items]", v.as_array().map(|a| a.len()).unwrap_or(0)),
                ]),
                _ => rows.push(vec![k.clone(), cell(Some(v))]),
            }
        }
        render(vec!["KEY".into(), "VALUE".into()], rows);
    } else {
        println!("{}", cell(Some(value)));
    }
}

fn print_info(cli: &Cli) {
    let cfg = AppConfig::load();
    println!("k9s-oxide {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Config:  {}",
        cfg.config_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                "none found (checked K9S_CONFIG_DIR, kube-oxide/ then k9s/ XDG and macOS dirs)"
                    .into()
            })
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
    /// Consecutive watch failures (open error / stream ERROR) since the
    /// last good event; drives relist backoff (#69).
    watch_failures: u32,
    /// When the next relist is due after a watch failure.
    watch_retry_at: Option<Instant>,
    forwards: Vec<Forward>,
    log_target: Option<(String, String, Vec<String>)>,
    fast_forwards: Vec<crate::config::FastForward>,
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
    /// Record a watch failure and schedule the relist: immediate on
    /// the first failure (e.g. a single 410), then exponential
    /// backoff 250ms doubling to a 30s cap on repeats.
    fn schedule_watch_retry(&mut self) {
        let delay = watch_backoff(self.watch_failures);
        self.watch_failures = self.watch_failures.saturating_add(1);
        self.watch_retry_at = Some(Instant::now() + delay);
    }
}

/// Relist delay after `failures` consecutive watch failures.
fn watch_backoff(failures: u32) -> Duration {
    if failures == 0 {
        Duration::ZERO
    } else {
        Duration::from_millis((250u64 << (failures - 1).min(7)).min(30_000))
    }
}

async fn run_tui(cli: Cli) -> Result<()> {
    if let Some(path) = &cli.log_file {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(
                file,
                "k9s-oxide {} starting (logLevel={})",
                env!("CARGO_PKG_VERSION"),
                cli.log_level.as_deref().unwrap_or("info")
            );
        }
    }
    let cfg = AppConfig::load();
    let refresh_secs = cli.refresh.unwrap_or(cfg.refresh_rate_secs);
    // #79: -r inf/1e20 panicked in Duration::from_secs_f64.
    if !refresh_secs.is_finite()
        || refresh_secs < 0.0
        || refresh_secs > crate::client::MAX_DURATION_SECS
    {
        anyhow::bail!("error: invalid --refresh value \"{refresh_secs}\"");
    }
    let refresh_secs = refresh_secs.max(0.5);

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
    let (def, initial_special) = match resolve(&initial, &cfg.aliases) {
        Some(Resolved::Resource(def)) => (def, None),
        Some(Resolved::Special(special)) => (
            match resolve("pods", &[]) {
                Some(Resolved::Resource(def)) => def,
                _ => unreachable!("pods is in the registry"),
            },
            Some(special),
        ),
        _ => (
            match resolve("pods", &[]) {
                Some(Resolved::Resource(def)) => def,
                _ => unreachable!("pods is in the registry"),
            },
            None,
        ),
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
    app.special = initial_special;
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
    app.workload_resources = cfg.workload_resources.clone();
    // Warn on plugin shortcuts that collide with built-in keys (#4234).
    const BUILTIN_KEYS: &[&str] = &[
        ":", "/", "?", "d", "y", "e", "l", "p", "s", "a", "f", "b", "n", "r", "g", "G", "j", "k",
        "q", "c", "D", "K", "t", "u", "L", "A", "i", "B", "Y", "S", "R", "0", " ", "Shift-L",
        "Shift-A", "Shift-D", "Shift-K", "Shift-G", "Shift-S", "Shift-R", "Shift-Y", "Shift-B",
        "Ctrl-D", "Ctrl-R", "Ctrl-C", "Ctrl-A", "Ctrl-E", "Ctrl-G", "Ctrl-S", "Ctrl-K",
    ];
    let conflicts: Vec<String> = cfg
        .plugins
        .iter()
        .filter(|pl| {
            BUILTIN_KEYS
                .iter()
                .any(|k| k.eq_ignore_ascii_case(&pl.shortcut))
        })
        .map(|pl| format!("{} ({})", pl.name, pl.shortcut))
        .collect();
    if !conflicts.is_empty() {
        app.status = format!(
            "warning: plugin shortcuts collide with built-in keys: {}",
            conflicts.join(", ")
        );
    }
    app.plugins = cfg.plugins.clone();
    app.hotkeys = cfg.hotkeys.clone();
    app.views = cfg.views.clone();
    app.keybindings = cfg.keybindings.clone();
    app.no_exit_on_ctrl_c = cfg.no_exit_on_ctrl_c;
    app.splash = !cli.splashless && !cfg.splashless;
    app.palette = if cli.invert {
        cfg.palette.inverted()
    } else {
        cfg.palette
    };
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
        watch_failures: 0,
        watch_retry_at: None,
        forwards: Vec::new(),
        log_target: None,
        fast_forwards: cfg.fast_forwards.clone(),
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
    // Restore the terminal even on panic, so a crash doesn't leave
    // the user's shell in raw mode / alternate screen.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            crossterm::event::DisableBracketedPaste,
            crossterm::event::DisableMouseCapture,
            LeaveAlternateScreen
        );
        hook(info);
    }));
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    // Bracketed paste: pasted text arrives as one event, so it can't
    // trigger keybindings like the scale dialog (k9s #4292).
    let _ = execute!(stdout, crossterm::event::EnableBracketedPaste);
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
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::DisableBracketedPaste
    );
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
    let splash_until = Instant::now() + Duration::from_millis(1500);
    let mut toast_until: Option<Instant> = None;
    let mut last_config_mtime = config_mtime();
    let mut last_refresh = Instant::now();
    let mut last_click: Option<(Instant, usize)> = None;
    let mut last_title = String::new();
    loop {
        if app.splash && Instant::now() >= splash_until {
            app.splash = false;
        }
        if app.toast.is_some() {
            match toast_until {
                None => toast_until = Some(Instant::now() + Duration::from_secs(3)),
                Some(until) if Instant::now() >= until => {
                    app.toast = None;
                    toast_until = None;
                }
                _ => {}
            }
        }
        // Config hot-reload (checked on the poll cadence).
        let mtime = config_mtime();
        if mtime != last_config_mtime {
            last_config_mtime = mtime;
            let cfg = AppConfig::load();
            app.plugins = cfg.plugins.clone();
            app.hotkeys = cfg.hotkeys.clone();
            app.views = cfg.views.clone();
            app.keybindings = cfg.keybindings.clone();
            app.no_exit_on_ctrl_c = cfg.no_exit_on_ctrl_c;
            app.favorite_namespaces = cfg.favorite_namespaces.clone();
            app.workload_resources = cfg.workload_resources.clone();
            app.palette = cfg.palette;
            runtime.fast_forwards = cfg.fast_forwards.clone();
            app.set_toast("config reloaded".into());
        }
        // Pane/window title for multiplexers (tmux, cmux, Rex):
        // context + view + namespace, updated only on change.
        let title = format!(
            "k9s-oxide {} {} {}",
            app.context_name,
            app.title(),
            match &app.scope {
                Scope::All => "all-namespaces".to_string(),
                Scope::Namespace(ns) => ns.clone(),
            }
        );
        if title != last_title {
            use std::io::Write;
            let clean: String = title.chars().filter(|c| !c.is_control()).collect();
            let _ = write!(io::stdout(), "\x1b]2;{clean}\x07");
            let _ = io::stdout().flush();
            last_title = title;
        }
        terminal.draw(|frame| crate::ui::draw(frame, app))?;

        if event::poll(Duration::from_millis(200))? {
            match event::read()? {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    let action = app.on_key(key);
                    if handle_action(terminal, app, runtime, action).await? {
                        return Ok(());
                    }
                    last_refresh = Instant::now();
                }
                Event::Paste(text) => {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    match &mut app.mode {
                        Mode::Command { input }
                        | Mode::Filter { input }
                        | Mode::Prompt { input, .. } => input.push_str(&clean),
                        _ => {}
                    }
                    if matches!(app.mode, Mode::Filter { .. })
                        && let Mode::Filter { input } = &app.mode
                    {
                        app.filter = input.clone();
                    }
                }
                Event::Mouse(mouse) => {
                    let header = if app.headless { 0 } else { 5 };
                    // Table border + header row occupy 2 lines.
                    let row = (mouse.row as usize)
                        .checked_sub(header + 2)
                        .map(|r| r + app.table_offset.get())
                        .filter(|_| matches!(app.mode, Mode::Table));
                    // Text/logs drag selection: line = scroll + offset.
                    let text_line =
                        (mouse.row as usize)
                            .checked_sub(header + 1)
                            .and_then(|offset| {
                                let scroll = match &app.mode {
                                    Mode::Text { scroll, .. } => Some(*scroll),
                                    Mode::Logs { scroll, .. } => Some(*scroll),
                                    _ => None,
                                }?;
                                Some(scroll + offset)
                            });
                    let action = match mouse.kind {
                        MouseEventKind::ScrollDown => app.on_mouse(Some(true), None),
                        MouseEventKind::ScrollUp => app.on_mouse(Some(false), None),
                        MouseEventKind::Down(MouseButton::Left) => match text_line {
                            Some(line) => app.mouse_select(line, 0),
                            None => {
                                // Double-click row = Enter (k9s #4377).
                                let now = Instant::now();
                                let double = matches!(
                                    (last_click, row),
                                    (Some((at, r)), Some(cur))
                                        if r == cur
                                            && now.duration_since(at)
                                                < Duration::from_millis(400)
                                );
                                last_click = row.map(|r| (now, r));
                                if double {
                                    app.on_key(crossterm::event::KeyEvent::new(
                                        crossterm::event::KeyCode::Enter,
                                        crossterm::event::KeyModifiers::NONE,
                                    ))
                                } else {
                                    app.on_mouse(None, row)
                                }
                            }
                        },
                        MouseEventKind::Drag(MouseButton::Left) => match text_line {
                            Some(line) => app.mouse_select(line, 1),
                            None => Action::None,
                        },
                        MouseEventKind::Up(MouseButton::Left) => match text_line {
                            Some(line) => app.mouse_select(line, 2),
                            None => Action::None,
                        },
                        _ => Action::None,
                    };
                    if handle_action(terminal, app, runtime, action).await? {
                        return Ok(());
                    }
                }
                _ => {}
            }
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
                if app.apply_watch_event(&event) {
                    runtime.watch_failures = 0;
                } else {
                    watch_broken = true;
                }
            }
        }
        if watch_broken {
            runtime.stop_watch();
            runtime.schedule_watch_retry();
        }
        // Relist when a scheduled watch retry is due (immediate after
        // a first 410, backed off on repeats), regardless of -r.
        let retry_due = runtime
            .watch_retry_at
            .map(|at| Instant::now() >= at)
            .unwrap_or(false);
        if retry_due && matches!(app.mode, Mode::Table) && app.special.is_none() {
            runtime.watch_retry_at = None;
            load(app, runtime).await;
            last_refresh = Instant::now();
        }
        // Polling fallback when no watch is running (but not while a
        // backed-off watch retry is pending).
        if runtime.watch_rx.is_none()
            && runtime.watch_retry_at.is_none()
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
                    app.set_toast(format!("deleted {name} (demo)"));
                } else if let Some(client) = &runtime.client {
                    let ns_opt = if app.def.namespaced {
                        Some(ns.as_str())
                    } else {
                        None
                    };
                    match client.delete(&app.def.gvr, ns_opt, &name).await {
                        Ok(()) => app.set_toast(format!("deleted {name}")),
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
                runtime.log_target = Some((
                    ns.clone(),
                    name.clone(),
                    container.clone().into_iter().collect(),
                ));
                if runtime.demo {
                    app.show_logs(format!("Logs {ns}/{name}"), &demo::demo_logs(&name));
                } else if previous {
                    if let Some(client) = &runtime.client {
                        let body = match client
                            .pod_logs(&ns, &name, container.as_deref(), 500, true, None)
                            .await
                        {
                            Ok(text) => text,
                            Err(e) => format!("logs failed: {e}"),
                        };
                        app.show_logs(format!("Logs {ns}/{name} (previous)"), &body);
                    }
                } else if let Some(client) = &runtime.client {
                    match client
                        .pod_logs_stream(&ns, &name, container.as_deref(), 500, false, None)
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
        Action::RunPlugin(idx) => {
            run_plugin(terminal, app, runtime, idx).await?;
            Ok(false)
        }
        Action::BulkDelete => {
            bulk_delete(app, runtime).await;
            Ok(false)
        }
        Action::PickNamespace => {
            let namespaces = list_or_demo(runtime, "", "v1", "namespaces", None).await;
            let mut items = vec!["all".to_string()];
            items.extend(
                namespaces
                    .iter()
                    .map(|n| obj_name(n).to_string())
                    .collect::<Vec<_>>(),
            );
            app.mode = Mode::Picker {
                title: "Select namespace".into(),
                items,
                selected: 0,
                purpose: crate::app::PickerPurpose::Namespace,
            };
            Ok(false)
        }
        Action::ReloadLogs {
            all_containers,
            timestamps,
            since_seconds,
        } => {
            reload_logs(app, runtime, all_containers, timestamps, since_seconds).await;
            Ok(false)
        }
        Action::SaveLogs => {
            if let Mode::Logs { title, lines, .. } = &app.mode {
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
                match crate::fsutil::ensure_private_dir(&dir).and_then(|()| {
                    crate::fsutil::write_private_file(&path, lines.join("\n").as_bytes())
                }) {
                    Ok(()) => app.status = format!("saved {title} to {}", path.display()),
                    Err(e) => app.error = Some(format!("save logs: {e}")),
                }
            }
            Ok(false)
        }
        Action::NodeShell => {
            node_shell(terminal, app, runtime).await?;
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
        Action::EditSelected => {
            edit_selected(terminal, app, runtime).await?;
            Ok(false)
        }
        Action::WorkloadRestart {
            resource,
            namespace,
            name,
        } => {
            if runtime.demo {
                app.status = format!("restarted {namespace}/{name} (demo)");
            } else if let Some(client) = &runtime.client {
                let gvr = match resolve(&resource, &app.user_aliases) {
                    Some(Resolved::Resource(def)) => def.gvr,
                    _ => crate::resource::Gvr::new("apps", "v1", "deployments"),
                };
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let patch = serde_json::json!({
                    "spec": {"template": {"metadata": {"annotations": {
                        "kubectl.kubernetes.io/restartedAt": stamp.to_string()
                    }}}}
                });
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
        Action::ScaleSelected(replicas) => {
            // Scale from :workloads row (synthetic context target).
            if let Some(target) = app
                .synthetic_context
                .as_ref()
                .and_then(|c| c.get("workload"))
                .cloned()
            {
                let resource = target["resource"].as_str().unwrap_or("deployments");
                let ns = target["namespace"]
                    .as_str()
                    .unwrap_or("default")
                    .to_string();
                let name = target["name"].as_str().unwrap_or("").to_string();
                app.synthetic_context = None;
                if runtime.demo {
                    app.status = format!("scaled {name} to {replicas} (demo)");
                } else if let Some(client) = &runtime.client {
                    let gvr = match resolve(resource, &app.user_aliases) {
                        Some(Resolved::Resource(def)) => def.gvr,
                        _ => crate::resource::Gvr::new("apps", "v1", resource),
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
                if app.def.gvr.resource == "nodes" && !app.metrics.is_empty() {
                    let (mut cpu_used, mut cpu_total, mut mem_used, mut mem_total) =
                        (0.0, 0.0, 0.0, 0.0);
                    for node in &app.rows {
                        if let Some((cpu, mem)) = app.metrics.get(obj_name(node)) {
                            cpu_used += crate::client::parse_cpu_millis(cpu);
                            mem_used += crate::client::parse_memory_bytes(mem);
                        }
                        cpu_total += crate::client::parse_cpu_millis(
                            node.pointer("/status/allocatable/cpu")
                                .and_then(|v| v.as_str())
                                .unwrap_or("0"),
                        );
                        mem_total += crate::client::parse_memory_bytes(
                            node.pointer("/status/allocatable/memory")
                                .and_then(|v| v.as_str())
                                .unwrap_or("0"),
                        );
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
    let yaml = crate::yaml::to_string(&crate::app::clean_for_display(&obj))
        .context("serializing object to YAML")?;

    // 0o700 random dir + 0o600 create_new file from the start, and a
    // sanitized file name: object YAML can contain Secret data, no
    // world-readable window or path traversal via name (#65).
    let dir_guard = crate::fsutil::private_temp_dir("kube-oxide-edit")?;
    let path = dir_guard
        .path()
        .join(format!("{}.yaml", crate::fsutil::safe_file_stem(&name)));
    crate::fsutil::write_private_file(&path, yaml.as_bytes())?;

    // Suspend TUI, run $EDITOR, resume.
    disable_raw_mode()?;
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::DisableBracketedPaste
    );
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| "vi".into());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(&path)
        .env_remove("KUBE_OXIDE_TOKEN")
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
    drop(dir_guard);
    if edited == yaml {
        app.status = "no changes".into();
        return Ok(());
    }
    let value: serde_json::Value = crate::yaml::from_str(&edited).context("parsing edited YAML")?;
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
            runtime.watch_retry_at = None;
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
            // e.g. HTTP 410 Gone on watch open: relist promptly
            // (backed off on repeats) instead of stalling until -r.
            runtime.watch_key.clear();
            runtime.schedule_watch_retry();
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
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::DisableBracketedPaste
    );
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    println!(
        "\r\n{} {ns}/{name}{} — exit the shell to return to k9s-oxide\r",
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
        let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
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
    // Bind IPv4 and IPv6 loopback (k9s #4398: IPv6-only clients
    // reported the port unavailable when only 127.0.0.1 was bound).
    let listener_v4 = match tokio::net::TcpListener::bind(("127.0.0.1", local)).await {
        Ok(listener) => listener,
        Err(e) => {
            app.error = Some(format!("bind 127.0.0.1:{local}: {e}"));
            return;
        }
    };
    let listener_v6 = tokio::net::TcpListener::bind(("::1", local)).await.ok();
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
    // Inside tmux/screen, wrap in DCS passthrough so the sequence
    // reaches the outer terminal even when the multiplexer isn't
    // configured to forward OSC 52 (set-clipboard). cmux/Rex speak
    // OSC 52 natively and need no wrapping.
    if std::env::var_os("TMUX").is_some() {
        let _ = write!(out, "\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\");
    } else if std::env::var("TERM")
        .map(|term| term.starts_with("screen"))
        .unwrap_or(false)
    {
        let _ = write!(out, "\x1bP\x1b]52;c;{encoded}\x07\x1b\\");
    } else {
        let _ = write!(out, "\x1b]52;c;{encoded}\x07");
    }
    let _ = out.flush();
}

/// Default dump dir is under the per-user data dir and forced
/// 0o700 on use: dumps may contain decoded Secrets, and a
/// predictable /tmp path could be pre-created by another local
/// user to DoS the feature (#65/#76).
fn screen_dump_dir(cli: &Cli) -> std::path::PathBuf {
    cli.screen_dump_dir
        .clone()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            crate::config::data_dirs()
                .into_iter()
                .next()
                .unwrap_or_else(std::env::temp_dir)
                .join("screendumps")
        })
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
    let dir = screen_dump_dir(cli);
    crate::fsutil::ensure_private_dir(&dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = dir.join(format!("kube-oxide-{stamp}.txt"));
    crate::fsutil::write_private_file(&path, text.as_bytes())?;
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
    let events_gvr = crate::resource::Gvr::new("", "v1", "events");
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
            let message = crate::resource::event_message(event).unwrap_or("");
            let count = crate::resource::event_count(event).unwrap_or(1);
            lines.push(format!("  {kind} {reason} x{count}: {message}"));
        }
    }
}

async fn apply_mutation(app: &mut App, runtime: &mut Runtime, mutation: Mutation) {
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

async fn apply_mutation_to(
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
                job["metadata"]["name"] = serde_json::json!(format!("{name}-manual-{stamp}"));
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
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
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

async fn bulk_delete(app: &mut App, runtime: &mut Runtime) {
    let objects = app.marked_objects();
    let count = objects.len();
    if runtime.demo {
        let names: Vec<String> = objects.iter().map(|o| obj_name(o).to_string()).collect();
        app.rows
            .retain(|o| !names.contains(&obj_name(o).to_string()));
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

async fn run_plugin(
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
        // Longest first: $NAME is a prefix of $NAMESPACE.
        text.replace("$RESOURCE_NAME", &app.def.gvr.resource)
            .replace("$NAMESPACE", &namespace)
            .replace("$CONTEXT", &app.context_name)
            .replace("$FILTER", &app.filter)
            .replace("$IMAGE", &image)
            .replace("$NAME", &name)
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
        match cmd.output().await {
            Ok(output) => {
                let body = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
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
        crossterm::event::DisableBracketedPaste
    );
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    let status = std::process::Command::new(&command)
        .args(&args)
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("NAME", &name)
        .env("NAMESPACE", &namespace)
        .env("CONTEXT", &app.context_name)
        .status();
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    enable_raw_mode()?;
    terminal.clear()?;
    match status {
        Ok(s) => app.status = format!("plugin {} exited {s}", plugin.name),
        Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
    }
    load(app, runtime).await;
    Ok(())
}

async fn list_or_demo(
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

async fn load_special(app: &mut App, runtime: &mut Runtime) {
    let ns = app.scope.as_option().map(|s| s.to_string());
    match app.special {
        Some(SpecialView::Pulses) => {
            let pods = list_or_demo(runtime, "", "v1", "pods", ns.as_deref()).await;
            let nodes = list_or_demo(runtime, "", "v1", "nodes", None).await;
            let namespaces = list_or_demo(runtime, "", "v1", "namespaces", None).await;
            let deployments =
                list_or_demo(runtime, "apps", "v1", "deployments", ns.as_deref()).await;
            let events = list_or_demo(runtime, "", "v1", "events", ns.as_deref()).await;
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
            let gateways = list_or_demo(
                runtime,
                "gateway.networking.k8s.io",
                "v1",
                "gateways",
                ns.as_deref(),
            )
            .await;
            if !gateways.is_empty() {
                rows.push(vec!["Gateways".into(), format!("{}", gateways.len())]);
            }
            let routes = list_or_demo(
                runtime,
                "gateway.networking.k8s.io",
                "v1",
                "httproutes",
                ns.as_deref(),
            )
            .await;
            if !routes.is_empty() {
                rows.push(vec!["HTTPRoutes".into(), format!("{}", routes.len())]);
            }
            let ingresses = list_or_demo(
                runtime,
                "networking.k8s.io",
                "v1",
                "ingresses",
                ns.as_deref(),
            )
            .await;
            if !ingresses.is_empty() {
                rows.push(vec!["Ingresses".into(), format!("{}", ingresses.len())]);
            }
            app.synthetic = Some((vec!["RESOURCE".into(), "STATUS".into()], rows));
        }
        Some(SpecialView::Cpu) | Some(SpecialView::Memory) => {
            let by_cpu = app.special == Some(SpecialView::Cpu);
            let pods = list_or_demo(runtime, "", "v1", "pods", ns.as_deref()).await;
            if let Some(client) = &runtime.client {
                app.metrics = client.metrics("pods", ns.as_deref()).await;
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
                        Some(crate::client::parse_cpu_millis(&row[idx]))
                    } else {
                        Some(crate::client::parse_memory_bytes(&row[idx]))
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
        Some(SpecialView::Rbac) | Some(SpecialView::Users) | Some(SpecialView::Groups) => {
            let bindings = list_or_demo(
                runtime,
                "rbac.authorization.k8s.io",
                "v1",
                "rolebindings",
                ns.as_deref(),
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
                        let subject_name =
                            subject.get("name").and_then(|v| v.as_str()).unwrap_or("");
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
                        if dir.exists() {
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
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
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
        Some(SpecialView::Sanitizers) => {
            let mut rows = Vec::new();
            for (group, version, resource) in [
                ("", "v1", "pods"),
                ("", "v1", "services"),
                ("apps", "v1", "deployments"),
                ("apps", "v1", "statefulsets"),
                ("", "v1", "namespaces"),
            ] {
                let objects = list_or_demo(runtime, group, version, resource, ns.as_deref()).await;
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
        Some(SpecialView::References) => {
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
        Some(SpecialView::Scans) => {
            let pods = list_or_demo(runtime, "", "v1", "pods", ns.as_deref()).await;
            let mut rows = Vec::new();
            for pod in &pods {
                if let Some(containers) = pod.pointer("/spec/containers").and_then(|v| v.as_array())
                {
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
        _ => {}
    }
}

fn collect_refs(value: &serde_json::Value, rows: &mut Vec<Vec<String>>) {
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

async fn load_helm(app: &mut App, runtime: &mut Runtime, ns: Option<&str>) {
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
            && obj_name(ctx) != name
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
fn decode_helm_release(encoded: &str) -> Option<serde_json::Value> {
    use std::io::Read;
    let gz = crate::app::base64_decode(encoded)?;
    let decoder = flate2::read::GzDecoder::new(&gz[..]);
    // Cap decompression: a crafted helm secret must not gzip-bomb us.
    let mut inner = String::new();
    decoder
        .take(16 * 1024 * 1024)
        .read_to_string(&mut inner)
        .ok()?;
    let json_bytes = crate::app::base64_decode(inner.trim())?;
    serde_json::from_slice(&json_bytes).ok()
}

async fn load_xray(app: &mut App, runtime: &mut Runtime) {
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
                    owners
                        .iter()
                        .any(|o| o.get("name").and_then(|v| v.as_str()) == Some(&name))
                })
                .unwrap_or(false);
            let labeled = obj_name(&item).starts_with(&name);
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

async fn reload_logs(
    app: &mut App,
    runtime: &mut Runtime,
    all_containers: bool,
    timestamps: bool,
    since_seconds: Option<u64>,
) {
    let Some((ns, name, containers)) = runtime.log_target.clone() else {
        return;
    };
    let containers: Vec<String> = if all_containers {
        app.selected_containers()
    } else {
        containers
    };
    runtime.stop_logs();
    if runtime.demo {
        let body = containers
            .iter()
            .map(|c| format!("[{c}] {}", demo::demo_logs(&name)))
            .collect::<Vec<_>>()
            .join("\n");
        let wrap = matches!(&app.mode, Mode::Logs { wrap: true, .. });
        app.show_logs(format!("Logs {ns}/{name}"), &body);
        if let Mode::Logs {
            timestamps: ts,
            wrap: w,
            since_seconds: ss,
            ..
        } = &mut app.mode
        {
            *ts = timestamps;
            *w = wrap;
            *ss = since_seconds;
        }
        return;
    }
    let Some(client) = &runtime.client else {
        return;
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(1024);
    runtime.log_rx = Some(rx);
    let mut tasks = Vec::new();
    for container in &containers {
        match client
            .pod_logs_stream(&ns, &name, Some(container), 500, timestamps, since_seconds)
            .await
        {
            Ok(stream) => {
                let tx = tx.clone();
                let prefix = if containers.len() > 1 {
                    format!("[{container}] ")
                } else {
                    String::new()
                };
                tasks.push(tokio::spawn(async move {
                    use futures::StreamExt;
                    use futures::io::AsyncBufReadExt;
                    let mut lines = stream.lines();
                    while let Some(Ok(line)) = lines.next().await {
                        if tx.send(format!("{prefix}{line}")).await.is_err() {
                            break;
                        }
                    }
                }));
            }
            Err(e) => app.error = Some(format!("logs {container}: {e}")),
        }
    }
    runtime.log_task = Some(tokio::spawn(async move {
        for task in tasks {
            let _ = task.await;
        }
    }));
    let wrap = matches!(&app.mode, Mode::Logs { wrap: true, .. });
    app.show_logs(format!("Logs {ns}/{name}"), "");
    if let Mode::Logs {
        timestamps: ts,
        wrap: w,
        since_seconds: ss,
        ..
    } = &mut app.mode
    {
        *ts = timestamps;
        *w = wrap;
        *ss = since_seconds;
    }
    runtime.log_target = Some((ns, name, containers));
}

async fn benchmark(app: &mut App, url: &str) {
    // hey-style: 200 requests, 10 concurrent, report latency percentiles.
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        app.error = Some("benchmark URL must not contain whitespace/control characters".into());
        return;
    }
    let url = url.to_string();
    app.status = format!("benchmarking {url} ...");
    let result = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let parsed = url
            .strip_prefix("http://")
            .unwrap_or(&url)
            .trim_end_matches('/')
            .to_string();
        let (hostport, path) = match parsed.split_once('/') {
            Some((h, p)) => (h.to_string(), format!("/{p}")),
            None => (parsed.clone(), "/".to_string()),
        };
        let hostport = if hostport.contains(':') {
            hostport
        } else {
            format!("{hostport}:80")
        };
        // 200 requests, 10 concurrent workers (hey-style).
        let started = std::time::Instant::now();
        let (mut latencies, errors) = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..10)
                .map(|_| {
                    let hostport = &hostport;
                    let path = &path;
                    scope.spawn(move || {
                        let mut lat = Vec::new();
                        let mut errs = 0usize;
                        for _ in 0..20 {
                            let req_start = std::time::Instant::now();
                            match std::net::TcpStream::connect(hostport) {
                                Ok(mut stream) => {
                                    let _ =
                                        stream.set_read_timeout(Some(Duration::from_secs(5)));
                                    let request = format!(
                                        "GET {path} HTTP/1.0\r\nHost: {hostport}\r\nConnection: close\r\n\r\n"
                                    );
                                    if stream.write_all(request.as_bytes()).is_err() {
                                        errs += 1;
                                        continue;
                                    }
                                    let mut buf = Vec::new();
                                    let _ = stream.read_to_end(&mut buf);
                                    if buf.starts_with(b"HTTP/") {
                                        lat.push(req_start.elapsed().as_secs_f64() * 1000.0);
                                    } else {
                                        errs += 1;
                                    }
                                }
                                Err(_) => errs += 1,
                            }
                        }
                        (lat, errs)
                    })
                })
                .collect();
            let mut all_lat = Vec::new();
            let mut all_errs = 0usize;
            for handle in handles {
                if let Ok((lat, errs)) = handle.join() {
                    all_lat.extend(lat);
                    all_errs += errs;
                }
            }
            (all_lat, all_errs)
        });
        let total = started.elapsed().as_secs_f64();
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pct = |p: f64| -> f64 {
            if latencies.is_empty() {
                0.0
            } else {
                latencies[((latencies.len() as f64 * p) as usize).min(latencies.len() - 1)]
            }
        };
        format!(
            "Benchmark {url}\nrequests: 200  concurrency: 10  errors: {errors}\n             total: {total:.2}s  rps: {:.1}\n             latency ms: p50 {:.1}  p90 {:.1}  p99 {:.1}  max {:.1}",
            200.0 / total.max(0.001),
            pct(0.50),
            pct(0.90),
            pct(0.99),
            latencies.last().copied().unwrap_or(0.0)
        )
    })
    .await;
    match result {
        Ok(body) => app.show_text("Benchmark".into(), &body),
        Err(e) => app.error = Some(format!("benchmark: {e}")),
    }
}

async fn node_shell(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
) -> Result<()> {
    let Some(node) = app.selected_obj().cloned() else {
        return Ok(());
    };
    let node_name = obj_name(&node).to_string();
    if runtime.demo {
        app.status = "demo mode has no node shell".into();
        return Ok(());
    }
    let Some(client) = runtime.client.clone() else {
        return Ok(());
    };
    let pod_name = format!(
        "kube-oxide-node-shell-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let pod = serde_json::json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": pod_name, "namespace": "default", "labels": {"app.kubernetes.io/managed-by": "kube-oxide", "kube-oxide/node-shell": "true"}},
        "spec": {
            "nodeName": node_name,
            "hostNetwork": true,
            "hostPID": true,
            "restartPolicy": "Never",
            "tolerations": [{"operator": "Exists"}],
            "containers": [{
                "name": "shell",
                "image": "busybox:1.37",
                "command": ["sleep", "3600"],
                "securityContext": {"privileged": true},
                "volumeMounts": [{"name": "host", "mountPath": "/host"}]
            }],
            "volumes": [{"name": "host", "hostPath": {"path": "/"}}]
        }
    });
    let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
    app.status = format!("starting node shell pod on {node_name} ...");
    terminal.draw(|frame| crate::ui::draw(frame, app))?;
    if let Err(e) = client.create(&pods_gvr, Some("default"), pod).await {
        app.error = Some(format!("node shell pod: {e}"));
        return Ok(());
    }
    // Wait for Running (up to ~60s).
    let mut running = false;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Ok(current) = client.get(&pods_gvr, Some("default"), &pod_name).await
            && current.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
        {
            running = true;
            break;
        }
    }
    if running {
        app.synthetic_context = Some(serde_json::json!({
            "metadata": {"name": pod_name, "namespace": "default", "labels": {"app.kubernetes.io/managed-by": "kube-oxide", "kube-oxide/node-shell": "true"}},
            "spec": {"containers": [{"name": "shell"}]}
        }));
        shell_or_attach(terminal, app, runtime, Some("shell".into()), false).await?;
        app.synthetic_context = None;
    } else {
        app.error = Some("node shell pod did not reach Running".into());
    }
    let _ = client.delete(&pods_gvr, Some("default"), &pod_name).await;
    app.status = format!("node shell on {node_name} done, debug pod deleted");
    load(app, runtime).await;
    Ok(())
}

fn config_mtime() -> Option<std::time::SystemTime> {
    let mut latest = None;
    for dir in crate::config::config_dirs()
        .into_iter()
        .chain(crate::config::data_dirs())
    {
        for file in [
            "config.yaml",
            "plugins.yaml",
            "hotkeys.yaml",
            "views.yaml",
            "keybindings.yaml",
            "fastforwards.yaml",
            "aliases.yaml",
        ] {
            if let Ok(meta) = std::fs::metadata(dir.join(file))
                && let Ok(modified) = meta.modified()
                && latest.is_none_or(|l| modified > l)
            {
                latest = Some(modified);
            }
        }
    }
    latest
}

async fn helm_release_for_row(
    app: &App,
    runtime: &Runtime,
) -> Option<(String, String, serde_json::Value)> {
    let row = app.selected_synthetic()?;
    let (ns, name) = (row.first()?.clone(), row.get(1)?.clone());
    let secrets = list_or_demo(runtime, "", "v1", "secrets", Some(&ns)).await;
    for secret in &secrets {
        if secret.get("type").and_then(|v| v.as_str()) != Some("helm.sh/release.v1") {
            continue;
        }
        if let Some(release) = secret
            .pointer("/data/release")
            .and_then(|v| v.as_str())
            .and_then(decode_helm_release)
            && release.get("name").and_then(|v| v.as_str()) == Some(&name)
        {
            return Some((ns, name, release));
        }
    }
    None
}

async fn helm_values(app: &mut App, runtime: &mut Runtime) {
    match helm_release_for_row(app, runtime).await {
        Some((ns, name, release)) => {
            let values = release
                .get("config")
                .cloned()
                .unwrap_or(serde_json::json!({}));
            let yaml = crate::yaml::to_string(&values).unwrap_or_default();
            app.show_text(format!("Helm values {ns}/{name}"), &yaml);
        }
        None => app.error = Some("helm release not found/decodable".into()),
    }
}

async fn helm_rollback(app: &mut App, runtime: &mut Runtime) {
    let Some(row) = app.selected_synthetic() else {
        return;
    };
    let (Some(ns), Some(name)) = (row.first().cloned(), row.get(1).cloned()) else {
        return;
    };
    if runtime.demo {
        app.set_toast(format!("helm rollback {ns}/{name} (demo)"));
        return;
    }
    // Forward the session's kubeconfig/context (external helm must
    // hit the same cluster), `--` before the untrusted release
    // name, and never leak the bearer token env (#65).
    let mut cmd = tokio::process::Command::new("helm");
    cmd.arg("rollback").arg("-n").arg(&ns);
    if let Some(kubeconfig) = &runtime.cli.kubeconfig {
        cmd.arg("--kubeconfig").arg(kubeconfig);
    }
    if !app.context_name.is_empty() && app.context_name != "in-cluster" {
        cmd.arg("--kube-context").arg(&app.context_name);
    }
    cmd.arg("--").arg(&name);
    cmd.env_remove("KUBE_OXIDE_TOKEN");
    match cmd.output().await {
        Ok(output) if output.status.success() => {
            app.set_toast(format!("helm rollback {ns}/{name} done"));
            load(app, runtime).await;
        }
        Ok(output) => {
            app.error = Some(format!(
                "helm rollback: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Err(e) => app.error = Some(format!("helm CLI not available: {e}")),
    }
}

async fn rbac_policy(app: &mut App, runtime: &mut Runtime) {
    let Some(row) = app.selected_synthetic() else {
        return;
    };
    // Row: KIND SUBJECT ROLE NAMESPACE BINDING
    let role = row.get(2).cloned().unwrap_or_default();
    let ns = row.get(3).cloned().unwrap_or_default();
    let mut body = String::new();
    for (resource, scope) in [("roles", Some(ns.as_str())), ("clusterroles", None)] {
        let roles = list_or_demo(
            runtime,
            "rbac.authorization.k8s.io",
            "v1",
            resource,
            scope.filter(|s| !s.is_empty()),
        )
        .await;
        for candidate in roles {
            if obj_name(&candidate) == role {
                body = crate::yaml::to_string(&candidate).unwrap_or_default();
            }
        }
    }
    if body.is_empty() {
        body = format!("role {role} not found (demo has no Role objects)");
    }
    app.show_text(format!("Policy {role}"), &body);
}

async fn scan_image(app: &mut App) {
    let Some(row) = app.selected_synthetic() else {
        return;
    };
    let Some(image) = row.get(3).cloned() else {
        return;
    };
    for (tool, args) in [
        ("trivy", vec!["image", "--quiet", "--", image.as_str()]),
        ("grype", vec!["--", image.as_str()]),
    ] {
        match tokio::process::Command::new(tool)
            .args(&args)
            .env_remove("KUBE_OXIDE_TOKEN")
            .output()
            .await
        {
            Ok(output) => {
                let body = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                app.show_text(format!("Scan {image} ({tool})"), &body);
                return;
            }
            Err(_) => continue,
        }
    }
    app.error = Some("image scan needs trivy or grype on PATH".into());
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn issue69_watch_backoff() {
        assert_eq!(watch_backoff(0), Duration::ZERO);
        assert_eq!(watch_backoff(1), Duration::from_millis(250));
        assert_eq!(watch_backoff(2), Duration::from_millis(500));
        assert_eq!(watch_backoff(3), Duration::from_millis(1000));
        assert_eq!(watch_backoff(20), Duration::from_millis(30_000));
    }
}
