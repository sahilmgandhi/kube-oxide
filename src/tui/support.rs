// SPDX-License-Identifier: Apache-2.0
//! Clipboard, screen dump, describe-with-events (split from tui.rs, #87).

use super::*;

/// OSC 52 sequence for `text`, wrapped for the multiplexer:
/// inside tmux/screen, DCS passthrough so the sequence reaches
/// the outer terminal even when the multiplexer isn't configured
/// to forward OSC 52 (set-clipboard). cmux/Rex speak OSC 52
/// natively and need no wrapping.
pub(crate) fn osc52_sequence(text: &str, in_tmux: bool, term: Option<&str>) -> String {
    let encoded = crate::util::base64_encode(text.as_bytes());
    if in_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else if term.map(|t| t.starts_with("screen")).unwrap_or(false) {
        format!("\x1bP\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    }
}

/// OSC 52 clipboard copy (works over SSH, no external tools).
pub(crate) fn copy_osc52(text: &str) {
    use std::io::Write;
    let seq = osc52_sequence(
        text,
        std::env::var_os("TMUX").is_some(),
        std::env::var("TERM").ok().as_deref(),
    );
    let mut out = std::io::stdout();
    let _ = write!(out, "{seq}");
    let _ = out.flush();
}

/// Suspend the TUI screen for a foreground program (editor,
/// shell, plugin): drop bracketed paste/mouse, leave the
/// alternate screen. Raw mode is the caller's choice.
pub(crate) fn leave_screen(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableMouseCapture
    );
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    Ok(())
}

/// Rollout-restart merge patch (kubectl's restartedAt annotation).
pub(crate) fn restart_patch() -> serde_json::Value {
    serde_json::json!({
        "spec": {"template": {"metadata": {"annotations": {
            "kubectl.kubernetes.io/restartedAt":
                crate::resource::now_unix().to_string()
        }}}}
    })
}

/// Run a local command (background plugin, image scan) capturing
/// stdout+stderr with a byte cap and a timeout. `Command::output`
/// buffers unbounded output: a plugin/scanner (or a crafted image
/// making it spew) could OOM the TUI, and a hung tool froze it
/// forever. Output past the cap is drained and discarded so the
/// child never blocks on a full pipe.
pub(crate) async fn run_capped(
    mut cmd: tokio::process::Command,
    timeout: Duration,
) -> std::io::Result<(std::process::ExitStatus, String)> {
    const MAX_OUTPUT: u64 = 1024 * 1024;
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    async fn read_capped<R: tokio::io::AsyncRead + Unpin>(mut pipe: R) -> Vec<u8> {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if (buf.len() as u64) < MAX_OUTPUT {
                        let keep = ((MAX_OUTPUT as usize).saturating_sub(buf.len())).min(n);
                        buf.extend_from_slice(&chunk[..keep]);
                    }
                }
            }
        }
        buf
    }
    let run = async {
        let (out, err, status) =
            tokio::join!(read_capped(stdout), read_capped(stderr), child.wait());
        let status = status?;
        let mut body = String::from_utf8_lossy(&out).into_owned();
        body.push_str(&String::from_utf8_lossy(&err));
        if out.len() as u64 >= MAX_OUTPUT || err.len() as u64 >= MAX_OUTPUT {
            body.push_str("\n[output truncated at 1 MiB]");
        }
        Ok::<_, std::io::Error>((status, body))
    };
    match tokio::time::timeout(timeout, run).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("timed out after {}s", timeout.as_secs()),
        )),
    }
}

/// Default dump dir is under the per-user data dir and forced
/// 0o700 on use: dumps may contain decoded Secrets, and a
/// predictable /tmp path could be pre-created by another local
/// user to DoS the feature (#65/#76).
pub(crate) fn screen_dump_dir(
    cli: &Cli,
    configured: Option<&std::path::Path>,
) -> std::path::PathBuf {
    cli.screen_dump_dir
        .clone()
        .map(std::path::PathBuf::from)
        .or_else(|| configured.map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| {
            crate::config::data_dirs()
                .into_iter()
                .next()
                .unwrap_or_else(std::env::temp_dir)
                .join("screendumps")
        })
}

pub(crate) async fn screen_dump(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    cli: &Cli,
    configured: Option<&std::path::Path>,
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
    let dir = screen_dump_dir(cli, configured);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = dir.join(format!("kube-oxide-{stamp}.txt"));
    let write_path = path.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        crate::fsutil::ensure_private_dir(&dir)?;
        crate::fsutil::write_private_file(&write_path, text.as_bytes())?;
        Ok(())
    })
    .await
    .map_err(|e| anyhow::anyhow!("screen dump task: {e}"))??;
    Ok(path)
}

pub(crate) async fn describe_with_events(app: &mut App, runtime: &mut Runtime) {
    let Some(obj) = app.target_obj() else {
        return;
    };
    app.show_describe();
    if !matches!(app.mode, Mode::Text { .. }) || runtime.demo {
        return;
    }
    let Some(client) = &runtime.client else {
        return;
    };
    let name = obj_name(&obj).to_string();
    let ns = obj_namespace(&obj).to_string();
    let events_gvr = crate::resource::Gvr::new("", "v1", "events");
    // Field-selector values cannot be escaped.
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || ",=()!".contains(c))
    {
        return;
    }
    let selector = format!("involvedObject.name={name}");
    let ns_opt = if ns.is_empty() {
        None
    } else {
        Some(ns.as_str())
    };
    if let Ok(mut events) = client
        .list_field_selector(&events_gvr, ns_opt, &selector)
        .await
        && !events.is_empty()
        && let Mode::Text { lines, .. } = &mut app.mode
    {
        if app.readonly {
            for event in &mut events {
                crate::agent::redact_secrets_known(event, Some("Event"));
            }
        }
        lines.extend(crate::describe::event_lines(&events));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_passthrough_wrapping() {
        // "hi" base64 = aGk=
        assert_eq!(
            osc52_sequence("hi", false, Some("xterm-256color")),
            "\x1b]52;c;aGk=\x07"
        );
        assert_eq!(
            osc52_sequence("hi", true, Some("tmux-256color")),
            "\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\"
        );
        assert_eq!(
            osc52_sequence("hi", false, Some("screen-256color")),
            "\x1bP\x1b]52;c;aGk=\x07\x1b\\"
        );
        // tmux wins over screen TERM; missing TERM is plain.
        assert!(osc52_sequence("hi", true, Some("screen")).starts_with("\x1bPtmux;"));
        assert_eq!(osc52_sequence("hi", false, None), "\x1b]52;c;aGk=\x07");
    }

    #[test]
    fn restart_patch_shape() {
        let p = restart_patch();
        assert!(
            p.pointer("/spec/template/metadata/annotations/kubectl.kubernetes.io~1restartedAt")
                .is_some()
        );
    }
}
