// SPDX-License-Identifier: Apache-2.0
//! TUI/CLI entry point shared by k9s-oxide and k9s-o: connection, event loop, async actions.

use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crate::app::{Action, App, Mode, Mutation, Propagation, Scope};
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

mod actions;
mod agent;
#[cfg(test)]
mod coverage_tests;
mod load;
mod mutate;
mod special;
mod support;
mod tools;
pub(crate) use actions::*;
pub(crate) use agent::*;
pub(crate) use load::*;
pub(crate) use mutate::*;
pub(crate) use special::*;
pub(crate) use support::*;
pub(crate) use tools::*;

pub async fn run(argv0: &str, args: Vec<String>) -> Result<()> {
    // Before anything can open a TLS connection; in a `fips` build
    // this installs the aws-lc-rs provider and asserts FIPS mode.
    crate::crypto::install_crypto_provider()?;
    // Forwarded args (#86): multicall passes a synthetic argv0
    // (k9s-oxide/k9s-o) so `kube-oxide k9s ...` parses exactly
    // like the symlink form. try_parse_from + ExitError keeps
    // clap's help/version/error output and exit codes without
    // exiting the process from library code.
    let cli = match Cli::try_parse_from(std::iter::once(argv0.to_string()).chain(args)) {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            return Err(crate::util::ExitError(e.exit_code()).into());
        }
    };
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
            print_info(&cli).await;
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
            // Register under the invoked name (k9s-oxide or k9s-o;
            // legacy k9so canonicalizes to k9s-o).
            let bin = std::env::args()
                .next()
                .and_then(|a| {
                    std::path::Path::new(&a)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                })
                .filter(|s| s == "k9s-o" || s == "k9so" || s == "k9s-oxide")
                .map(|s| if s == "k9so" { "k9s-o".into() } else { s })
                .unwrap_or_else(|| "k9s-oxide".into());
            let mut cmd = Cli::command();
            let static_bin: &'static str = if bin == "k9s-o" { "k9s-o" } else { "k9s-oxide" };
            cmd = cmd.name(static_bin).bin_name(static_bin);
            clap_complete::generate(shell, &mut cmd, bin, &mut std::io::stdout());
            return Ok(());
        }
        Some(Sub::GenerateMan { dir }) => {
            return crate::manpages::generate_man(dir.as_path());
        }
        Some(Sub::GenerateCompletions { dir }) => {
            return crate::manpages::generate_completions(dir.as_path());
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
/// #89: config loading reads many files; keep it off the executor.
/// Active kubeconfig (cluster, context) for per-context config
/// (#123), resolved from the kubeconfig itself so it works
/// before connecting and without K9S_CLUSTER/K9S_CONTEXT.
pub(crate) fn config_identity(cli: &Cli) -> (Option<String>, Option<String>) {
    if cli.demo {
        return (None, None);
    }
    let contexts = list_contexts(cli);
    let chosen = cli
        .context
        .as_deref()
        .and_then(|name| contexts.iter().find(|c| c.name == name))
        .or_else(|| contexts.iter().find(|c| c.current));
    let context = cli
        .context
        .clone()
        .or_else(|| chosen.map(|c| c.name.clone()));
    let cluster = cli
        .cluster
        .clone()
        .or_else(|| chosen.map(|c| c.cluster.clone()))
        .filter(|c| !c.is_empty());
    (cluster, context)
}

async fn load_config_async(cli: &Cli) -> AppConfig {
    let cli = cli.clone();
    tokio::task::spawn_blocking(move || {
        let (cluster, context) = config_identity(&cli);
        AppConfig::load_for(cluster.as_deref(), context.as_deref())
    })
    .await
    .expect("config load task")
}

pub(crate) struct Runtime {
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
    /// Background plugin completion flashes (#155).
    plugin_tx: tokio::sync::mpsc::Sender<(bool, String)>,
    plugin_rx: tokio::sync::mpsc::Receiver<(bool, String)>,
    log_target: Option<(String, String, Vec<String>)>,
    fast_forwards: Vec<crate::config::FastForward>,
    /// `k9s.portForwardAddress` / `K9S_DEFAULT_PF_ADDRESS` (#152).
    port_forward_address: Option<String>,
    /// `k9s.screenDumpDir` (#152); CLI flag wins.
    screen_dump_dir: Option<std::path::PathBuf>,
    /// Decoded helm rows by secret uid/name -> (resourceVersion, row):
    /// refresh must not re-download/decode payloads (k9s #4526).
    helm_cache: std::collections::HashMap<String, (String, Vec<String>)>,
}

pub(crate) struct Forward {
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

async fn run_tui(mut cli: Cli) -> Result<()> {
    run_tui_log_file(&cli).await;
    let cfg = load_config_async(&cli).await;
    let refresh_secs = cli.refresh.unwrap_or(cfg.refresh_rate_secs);
    // #79: -r inf/1e20 panicked in Duration::from_secs_f64.
    if !refresh_secs.is_finite()
        || refresh_secs < 0.0
        || refresh_secs > crate::client::MAX_DURATION_SECS
    {
        anyhow::bail!("error: invalid --refresh value \"{refresh_secs}\"");
    }
    let refresh_secs = refresh_secs.max(0.5);
    // `-c` / `view.active` use the same multi-token syntax as
    // `:cmd` (#156): `po kube-system`, `po @prod`, `ctx prod`.
    let initial = cli
        .command
        .clone()
        .unwrap_or_else(|| cfg.default_view.clone());
    let initial_cmd = initial.split_whitespace().next().unwrap_or("").to_string();
    {
        let tokens: Vec<&str> = initial.split_whitespace().collect();
        let ctx = if matches!(
            resolve(&initial_cmd, &cfg.aliases),
            Some(Resolved::Special(SpecialView::Contexts))
        ) {
            tokens.get(1).map(|t| (*t).to_string())
        } else {
            tokens
                .iter()
                .find_map(|t| t.strip_prefix('@').filter(|c| !c.is_empty()))
                .map(str::to_string)
        };
        if let Some(ctx) = ctx {
            cli.context = Some(ctx);
        }
    }

    let (client, context_name, cluster_url, default_ns, identity) = if cli.demo {
        (
            None,
            "demo".to_string(),
            "demo".to_string(),
            "default".to_string(),
            ("demo".to_string(), String::new(), Vec::new(), String::new()),
        )
    } else {
        let client = KubeClient::connect(&cli).await?;
        let info = (
            client.context_name.clone(),
            client.cluster_url.clone(),
            client.default_namespace.clone(),
            (
                client.cluster_name.clone(),
                client.user_name.clone(),
                client.groups.clone(),
                client.kubeconfig_path.clone(),
            ),
        );
        (Some(client), info.0, info.1, info.2, info.3)
    };

    if matches!(
        resolve(&initial_cmd, &cfg.aliases),
        Some(Resolved::Special(SpecialView::Quit))
    ) {
        return Ok(());
    }
    let initial_unknown = resolve(&initial_cmd, &cfg.aliases).is_none();
    let (def, initial_special) = match resolve(&initial_cmd, &cfg.aliases) {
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
        Scope::from_namespace(ns)
    } else if def.namespaced {
        Scope::from_namespace(default_ns)
    } else {
        Scope::All
    };

    let mut app = run_tui_app(TuiAppInit {
        cli: &cli,
        cfg: &cfg,
        def,
        scope,
        initial_special,
        context_name,
        cluster_url,
        identity,
        initial_unknown,
        initial: &initial_cmd,
    });
    if initial.split_whitespace().count() > 1 {
        // Context already applied pre-connect; this sets
        // namespace/filter/selectors/dir_path. History from the
        // synthetic goto is not meaningful at startup.
        let _ = app.goto_command(&initial);
        if matches!(
            resolve(&initial_cmd, &cfg.aliases),
            Some(Resolved::Special(SpecialView::Contexts))
        ) {
            app.special = None;
        }
        app.history.clear();
        app.forward_history.clear();
    }

    let (plugin_tx, plugin_rx) = tokio::sync::mpsc::channel(64);
    let mut runtime = Runtime {
        plugin_tx,
        plugin_rx,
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
        port_forward_address: cfg.port_forward_address.clone(),
        screen_dump_dir: cfg.screen_dump_dir.clone(),
        helm_cache: Default::default(),
    };

    if let Some(client) = &runtime.client {
        if let Ok(version) = client.server_version().await {
            app.server_version = version;
        }
    } else {
        app.server_version = "demo".into();
    }

    crate::client::CAPTURE_EXEC_STDERR.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut terminal = setup_terminal(cfg.mouse)?;
    let result = event_loop(&mut terminal, &mut app, &mut runtime, refresh_secs).await;
    // A restore failure must not mask the event-loop result (or
    // vice versa): surface whichever failed, restore first since
    // a broken terminal is what the user sees.
    match restore_terminal(&mut terminal, cfg.mouse) {
        Ok(()) => result,
        Err(e) => match result {
            Ok(()) => Err(e),
            Err(loop_err) => Err(e.context(format!("event loop also failed: {loop_err}"))),
        },
    }
}

async fn run_tui_log_file(cli: &Cli) {
    if let Some(path) = &cli.log_file {
        use tokio::io::AsyncWriteExt;
        // 0o600 on creation: logs must not be world-readable by
        // default umask (existing files keep their mode).
        let mut options = tokio::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        options.mode(0o600);
        if let Ok(mut file) = options.open(path).await {
            let _ = file
                .write_all(
                    format!(
                        "k9s-oxide {} starting (logLevel={})\n",
                        env!("CARGO_PKG_VERSION"),
                        crate::ui::clean_text(cli.log_level.as_deref().unwrap_or("info"))
                    )
                    .as_bytes(),
                )
                .await;
        }
    }
}

/// Resolved startup state for the TUI app: initial view/scope
/// plus the context identity shown in the header.
struct TuiAppInit<'a> {
    cli: &'a Cli,
    cfg: &'a AppConfig,
    def: crate::resource::ResourceDef,
    scope: Scope,
    initial_special: Option<SpecialView>,
    context_name: String,
    cluster_url: String,
    identity: (String, String, Vec<String>, String),
    initial_unknown: bool,
    initial: &'a str,
}

fn run_tui_app(init: TuiAppInit<'_>) -> App {
    let TuiAppInit {
        cli,
        cfg,
        def,
        scope,
        initial_special,
        context_name,
        cluster_url,
        identity,
        initial_unknown,
        initial,
    } = init;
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
    app.cluster_name = identity.0;
    app.user_name = identity.1;
    app.groups = identity.2;
    app.kubeconfig_path = identity.3;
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
            !pl.override_
                && BUILTIN_KEYS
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
    app.node_shell = cfg.node_shell;
    app.shell_pod = cfg.shell_pod.clone();
    app.splash = !cli.splashless && !cfg.splashless;
    app.palette = if cli.invert {
        cfg.palette.inverted()
    } else {
        cfg.palette
    };
    if initial_special == Some(SpecialView::Help) {
        app.goto_special(SpecialView::Help);
        app.special = None;
    } else if initial_unknown {
        app.status = format!("unknown resource: {initial} (showing pods)");
    }
    app.headless = cli.headless || cfg.headless;
    app.logoless = cli.logoless || cfg.logoless;
    app.crumbsless = cli.crumbsless || cfg.crumbsless;
    app.mouse = cfg.mouse;
    app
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
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
        hook(info);
    }));
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    let setup = (|| -> Result<Terminal<CrosstermBackend<Stdout>>> {
        execute!(stdout, EnterAlternateScreen)?;
        // Bracketed paste: pasted text arrives as one event, so it can't
        // trigger keybindings like the scale dialog (k9s #4292).
        let _ = execute!(stdout, crossterm::event::EnableBracketedPaste);
        if mouse {
            execute!(stdout, crossterm::event::EnableMouseCapture)?;
        }
        let backend = CrosstermBackend::new(stdout);
        Ok(Terminal::new(backend)?)
    })();
    if setup.is_err() {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            crossterm::event::DisableBracketedPaste,
            crossterm::event::DisableMouseCapture,
            LeaveAlternateScreen
        );
    }
    setup
}

/// Best-effort restore: every step is attempted even when an
/// earlier one fails (a failed `disable_raw_mode` must not leave
/// the alternate screen up, a failed mouse-disable must not skip
/// leaving it); the first error is returned.
fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>, mouse: bool) -> Result<()> {
    let mut first_err: Option<anyhow::Error> = None;
    let mut step = |result: std::io::Result<()>| {
        if let Err(e) = result
            && first_err.is_none()
        {
            first_err = Some(e.into());
        }
    };
    step(disable_raw_mode());
    if mouse {
        step(execute!(
            terminal.backend_mut(),
            crossterm::event::DisableMouseCapture
        ));
    }
    step(execute!(
        terminal.backend_mut(),
        crossterm::event::DisableBracketedPaste
    ));
    step(execute!(terminal.backend_mut(), LeaveAlternateScreen));
    step(terminal.show_cursor());
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Re-enter the TUI after a foreground editor/plugin/shell. If
/// any step fails part-way (alternate screen entered but raw
/// mode or mouse capture failed), fully restore the terminal
/// before returning the error instead of leaving the user's
/// shell in a half-TUI state. `raw` is false for shell/attach,
/// which keeps raw mode while suspended.
pub(crate) fn resume_terminal(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    mouse: bool,
    raw: bool,
) -> Result<()> {
    let resume = (|| -> Result<()> {
        execute!(terminal.backend_mut(), EnterAlternateScreen)?;
        let _ = execute!(
            terminal.backend_mut(),
            crossterm::event::EnableBracketedPaste
        );
        if mouse {
            // Best-effort like bracketed paste: losing mouse
            // capture must not kill the session.
            let _ = execute!(terminal.backend_mut(), crossterm::event::EnableMouseCapture);
        }
        if raw {
            enable_raw_mode()?;
        }
        terminal.clear()?;
        Ok(())
    })();
    if let Err(e) = resume {
        let _ = restore_terminal(terminal, mouse);
        return Err(e);
    }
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
    let mut last_config_mtime = config_mtime(&runtime.cli).await;
    let mut last_refresh = Instant::now();
    let mut last_metrics = Instant::now();
    let mut last_click: Option<(Instant, usize, String)> = None;
    let mut last_title = String::new();
    // Dirty-only drawing: idle redraw was every 200ms poll
    // tick (full table render at 10k rows). Force 1s cadence
    // for AGE columns/toast/splash (audit 1.2).
    let mut dirty = true;
    let mut last_draw = Instant::now() - Duration::from_secs(2);
    let mut last_config_check = Instant::now() - Duration::from_secs(2);
    loop {
        if app.splash && Instant::now() >= splash_until {
            app.splash = false;
            dirty = true;
        }
        if app.toast.is_some() {
            match toast_until {
                None => toast_until = Some(Instant::now() + Duration::from_secs(3)),
                Some(until) if Instant::now() >= until => {
                    app.toast = None;
                    toast_until = None;
                    dirty = true;
                }
                _ => {}
            }
        }
        if last_config_check.elapsed() >= Duration::from_secs(1) {
            last_config_check = Instant::now();
            if event_config_reload(terminal, app, runtime, &mut last_config_mtime).await {
                dirty = true;
            }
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
            // clean_text also strips bidi/zero-width spoofing,
            // not just C0/C1 controls.
            let clean = crate::ui::clean_text(&title);
            let _ = write!(io::stdout(), "\x1b]2;{clean}\x07");
            let _ = io::stdout().flush();
            last_title = title;
            dirty = true;
        }
        if dirty || last_draw.elapsed() >= Duration::from_secs(1) {
            terminal.draw(|frame| crate::ui::draw(frame, app))?;
            dirty = false;
            last_draw = Instant::now();
        }

        let (quit, had_event) =
            event_poll(terminal, app, runtime, &mut last_refresh, &mut last_click).await?;
        if quit {
            return Ok(());
        }
        dirty |= had_event;
        // Background plugin completions (#155).
        while let Ok((is_error, message)) = runtime.plugin_rx.try_recv() {
            dirty = true;
            if is_error {
                app.error = Some(message);
            } else {
                app.set_toast(message);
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
                dirty = true;
            }
        }
        if !matches!(app.mode, Mode::Logs { .. }) && runtime.log_rx.is_some() {
            runtime.stop_logs();
        }
        // Watch events.
        let mut watch_broken = false;
        if let Some(rx) = &mut runtime.watch_rx {
            let mut events = Vec::new();
            while let Ok(event) = rx.try_recv() {
                events.push(event);
            }
            if !events.is_empty() {
                dirty = true;
                if app.apply_watch_events(&events) {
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
            dirty = true;
        }
        // Metrics keep refreshing while a watch is open (#156):
        // watch events carry no CPU/MEM, so gauges froze.
        if runtime.watch_rx.is_some()
            && matches!(app.mode, Mode::Table)
            && app.special.is_none()
            && matches!(app.def.gvr.resource.as_str(), "pods" | "nodes")
            && last_metrics.elapsed() >= Duration::from_secs_f64(refresh_secs)
        {
            if let Some(client) = runtime.client.clone() {
                refresh_metrics(app, &client).await;
                dirty = true;
            }
            last_metrics = Instant::now();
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
            dirty = true;
        }
    }
}

async fn event_config_reload(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    last_config_mtime: &mut Option<std::time::SystemTime>,
) -> bool {
    // Config hot-reload (checked at 1s cadence by caller).
    let mtime = config_mtime(&runtime.cli).await;
    if mtime != *last_config_mtime {
        *last_config_mtime = mtime;
        let cfg = load_config_async(&runtime.cli).await;
        app.plugins = cfg.plugins.clone();
        app.hotkeys = cfg.hotkeys.clone();
        app.views = cfg.views.clone();
        app.keybindings = cfg.keybindings.clone();
        app.no_exit_on_ctrl_c = cfg.no_exit_on_ctrl_c;
        app.node_shell = cfg.node_shell;
        app.shell_pod = cfg.shell_pod.clone();
        app.favorite_namespaces = cfg.favorite_namespaces.clone();
        app.workload_resources = cfg.workload_resources.clone();
        app.palette = if runtime.cli.invert {
            cfg.palette.inverted()
        } else {
            cfg.palette
        };
        app.user_aliases = cfg.aliases.clone();
        if app.mouse != cfg.mouse {
            app.mouse = cfg.mouse;
            let _ = if cfg.mouse {
                execute!(terminal.backend_mut(), crossterm::event::EnableMouseCapture)
            } else {
                execute!(
                    terminal.backend_mut(),
                    crossterm::event::DisableMouseCapture
                )
            };
        }
        runtime.fast_forwards = cfg.fast_forwards.clone();
        runtime.port_forward_address = cfg.port_forward_address.clone();
        runtime.screen_dump_dir = cfg.screen_dump_dir.clone();
        // readOnly must hot-reload too: flipping it in config
        // is a lockdown action, not a restart-required one.
        // CLI --write/--readonly still win over config.
        let was_readonly = app.readonly;
        app.readonly = if runtime.cli.write {
            false
        } else if runtime.cli.readonly {
            true
        } else {
            cfg.read_only
        };
        // Lockdown must also redact a Secret/Helm-values view
        // left on screen (copy/dump would exfiltrate it): on
        // the transition to readonly, re-render any sourced
        // text view redacted (decoded or not) and clear
        // source-less text (Helm values, plugin output).
        if app.readonly
            && (!was_readonly || matches!(&app.mode, Mode::Text { decoded: true, .. }))
            && let Mode::Text {
                lines,
                source,
                decoded,
                ..
            } = &mut app.mode
        {
            *decoded = false;
            *lines = match source {
                Some(source) => {
                    let obj =
                        crate::app::display_obj_kind(source, true, false, Some(&app.def.kind));
                    let yaml = crate::yaml::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
                    yaml.lines().map(|l| l.to_string()).collect()
                }
                None => vec!["<redacted: read-only lockdown>".to_string()],
            };
        }
        app.set_toast("config reloaded".into());
        return true;
    }
    false
}

async fn event_poll(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    last_refresh: &mut Instant,
    last_click: &mut Option<(Instant, usize, String)>,
) -> Result<(bool, bool)> {
    if event::poll(Duration::from_millis(200))? {
        match event::read()? {
            Event::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    return Ok((false, false));
                }
                let action = app.on_key(key);
                if handle_action(terminal, app, runtime, action).await? {
                    return Ok((true, true));
                }
                *last_refresh = Instant::now();
            }
            Event::Paste(text) => {
                // Strip controls and bidi/zero-width spoofing;
                // cap like typed input.
                let clean: String = crate::ui::clean_text(&text).chars().take(4096).collect();
                match &mut app.mode {
                    Mode::Command { input }
                    | Mode::Filter { input }
                    | Mode::Prompt { input, .. } => {
                        let room = 4096usize.saturating_sub(input.len());
                        input.push_str(&clean.chars().take(room).collect::<String>());
                    }
                    _ => {}
                }
                if matches!(app.mode, Mode::Filter { .. })
                    && let Mode::Filter { input } = &app.mode
                {
                    app.filter = input.clone();
                    app.error = crate::resource::validate_filter(input).err();
                    app.selected = 0;
                    app.clamp_selection();
                }
            }
            Event::Mouse(mouse) => {
                let header = if app.headless { 0 } else { 5 };
                let term_h = terminal.size().map(|s| s.height).unwrap_or(0);
                // Clicks on crumbs/footer/below the table must
                // not select (or double-click Enter) a row that
                // is not on screen.
                let row = mouse_table_row(
                    mouse.row,
                    term_h,
                    header,
                    !app.crumbsless,
                    app.table_offset.get(),
                )
                .filter(|_| matches!(app.mode, Mode::Table));
                // Text/logs drag selection: line = scroll + offset.
                let text_line = mouse_text_offset(mouse.row, term_h, header, !app.crumbsless)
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
                            let view = app.title();
                            let double = matches!(
                                (last_click.as_ref(), row),
                                (Some((at, r, v)), Some(cur))
                                    if *r == cur
                                        && *v == view
                                        && now.duration_since(*at)
                                            < Duration::from_millis(400)
                            );
                            *last_click = row.map(|r| (now, r, view));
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
                    return Ok((true, true));
                }
            }
            _ => {}
        }
        return Ok((false, true));
    }
    Ok((false, false))
}

/// Table row index for a mouse click, bounded to the visible
/// table body (header + top border + column header above, bottom
/// border + crumbs + footer below).
fn mouse_table_row(
    mouse_row: u16,
    term_h: u16,
    header: usize,
    crumbs: bool,
    table_offset: usize,
) -> Option<usize> {
    let content_h = (term_h as usize).saturating_sub(header + usize::from(crumbs) + 1);
    let offset = (mouse_row as usize).checked_sub(header + 2)?;
    (offset < content_h.saturating_sub(3)).then_some(offset + table_offset)
}

/// Text/log line offset for a mouse click, bounded to the visible
/// text body (borders above/below).
fn mouse_text_offset(mouse_row: u16, term_h: u16, header: usize, crumbs: bool) -> Option<usize> {
    let content_h = (term_h as usize).saturating_sub(header + usize::from(crumbs) + 1);
    let offset = (mouse_row as usize).checked_sub(header + 1)?;
    (offset < content_h.saturating_sub(2)).then_some(offset)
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

    #[test]
    fn mouse_clicks_bounded_to_visible_body() {
        // 24-row terminal, 5 header, crumbs: content 17 rows,
        // table body rows at y=7..=20, crumbs 22, footer 23.
        assert_eq!(mouse_table_row(7, 24, 5, true, 0), Some(0));
        assert_eq!(mouse_table_row(20, 24, 5, true, 10), Some(23));
        assert_eq!(mouse_table_row(21, 24, 5, true, 0), None);
        assert_eq!(mouse_table_row(23, 24, 5, true, 0), None);
        assert_eq!(mouse_table_row(6, 24, 5, true, 0), None);
        assert_eq!(mouse_text_offset(6, 24, 5, true), Some(0));
        assert_eq!(mouse_text_offset(20, 24, 5, true), Some(14));
        assert_eq!(mouse_text_offset(21, 24, 5, true), None);
        assert_eq!(mouse_table_row(0, 0, 5, true, 0), None);
    }
}
