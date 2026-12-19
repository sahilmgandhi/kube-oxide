// SPDX-License-Identifier: Apache-2.0
//! Clipboard, screen dump, describe-with-events (split from tui.rs, #87).

use super::*;

/// OSC 52 clipboard copy (works over SSH, no external tools).
pub(crate) fn copy_osc52(text: &str) {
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
pub(crate) fn screen_dump_dir(cli: &Cli) -> std::path::PathBuf {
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

pub(crate) async fn screen_dump(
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
        lines.extend(crate::describe::event_lines(&events));
    }
}
