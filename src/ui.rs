// SPDX-License-Identifier: Apache-2.0
//! Rendering. Layout follows k9s: cluster info + menu + logo header,
//! resource table, crumbs, prompt/status line.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState};

use crate::app::{App, Mode, Scope, synthetic_matches};
use crate::resource::{columns_for, now_unix, obj_name, row_for, row_health};

thread_local! {
    static PALETTE: std::cell::Cell<crate::config::Palette> =
        const { std::cell::Cell::new(crate::config::Palette::DEFAULT) };
}

/// Truecolor support: COLORTERM, known modern terminals (Ghostty/
/// cmux/Rex, kitty, WezTerm...), or multiplexer env hints. Inside
/// tmux/screen without it, quantize skin colors to the xterm 256
/// palette ourselves instead of letting the multiplexer guess
/// (k9s #4285: skin hex colors mangled under TERM=tmux-256color).
fn truecolor() -> bool {
    use std::sync::OnceLock;
    static TRUECOLOR: OnceLock<bool> = OnceLock::new();
    *TRUECOLOR.get_or_init(|| {
        if matches!(
            std::env::var("COLORTERM").as_deref(),
            Ok("truecolor") | Ok("24bit")
        ) {
            return true;
        }
        if std::env::var_os("REX_BLOCK").is_some()
            || std::env::var_os("REX_SERVER").is_some()
            || std::env::var_os("CMUX_WORKSPACE_ID").is_some()
            || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
        {
            return true;
        }
        let term = std::env::var("TERM").unwrap_or_default();
        [
            "ghostty",
            "kitty",
            "wezterm",
            "alacritty",
            "foot",
            "contour",
            "rio",
            "direct",
        ]
        .iter()
        .any(|name| term.contains(name))
    })
}

/// Nearest xterm 256-color index for an RGB triple.
fn quantize_256((r, g, b): (u8, u8, u8)) -> u8 {
    let cube = |v: u8| -> (u8, u8) {
        // (index 0-5, level)
        let levels = [0u8, 95, 135, 175, 215, 255];
        let mut best = 0;
        for (i, level) in levels.iter().enumerate() {
            if v.abs_diff(*level) < v.abs_diff(levels[best]) {
                best = i;
            }
        }
        (best as u8, levels[best])
    };
    let (ri, rl) = cube(r);
    let (gi, gl) = cube(g);
    let (bi, bl) = cube(b);
    let cube_idx = 16 + 36 * ri + 6 * gi + bi;
    let cube_dist = (r as i32 - rl as i32).pow(2)
        + (g as i32 - gl as i32).pow(2)
        + (b as i32 - bl as i32).pow(2);
    // Grayscale ramp 232-255, levels 8 + 10*i.
    let gray_avg = (r as u16 + g as u16 + b as u16) / 3;
    let gi2 = ((gray_avg.saturating_sub(8) + 5) / 10).min(23) as u8;
    let gray_level = 8 + 10 * gi2 as u16;
    let gray_dist = (r as i32 - gray_level as i32).pow(2)
        + (g as i32 - gray_level as i32).pow(2)
        + (b as i32 - gray_level as i32).pow(2);
    if gray_dist < cube_dist {
        232 + gi2
    } else {
        cube_idx
    }
}

fn rgb(c: (u8, u8, u8)) -> Color {
    if truecolor() {
        Color::Rgb(c.0, c.1, c.2)
    } else {
        Color::Indexed(quantize_256(c))
    }
}
fn accent() -> Color {
    PALETTE.with(|p| rgb(p.get().accent))
}
fn dim() -> Color {
    PALETTE.with(|p| rgb(p.get().dim))
}

/// Strip terminal control characters from cluster-controlled text
/// (object names, labels, log lines, messages) so a malicious or
/// compromised workload can't inject escape sequences into the
/// operator's terminal.
pub fn clean_text(text: &str) -> String {
    text.chars()
        .map(|c| {
            // C0/C1 controls (ESC, BEL, CR, ...) plus bidi/zero-width
            // format characters that can visually spoof names,
            // statuses, or prompts in a terminal.
            let spoofing = matches!(
                c,
                '\u{061c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{2060}'
                    | '\u{180e}'
                    | '\u{feff}'
                    // Line/paragraph separators, combining grapheme
                    // joiner, Hangul/Khmer fillers, interlinear
                    // annotation anchors, and Unicode tag characters
                    // (invisible payload/spoofing carriers).
                    | '\u{2028}' | '\u{2029}'
                    | '\u{034f}'
                    | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
                    | '\u{3164}' | '\u{ffa0}'
                    | '\u{fff9}'..='\u{fffb}'
                    // Soft hyphen, invisible operators, deprecated
                    // format controls, and remaining specials.
                    | '\u{00ad}'
                    | '\u{2061}'..='\u{2064}'
                    | '\u{206a}'..='\u{206f}'
                    | '\u{fff0}'..='\u{fff8}'
                    | '\u{e0001}'
                    | '\u{e0020}'..='\u{e007f}'
            );
            if (c.is_control() && c != '\t') || spoofing {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

/// `clean_text` per line, preserving newlines (descriptions).
pub fn clean_lines(text: &str) -> String {
    text.lines().map(clean_text).collect::<Vec<_>>().join("\n")
}

/// Raw cluster/chart-controlled text for stdout (pod logs, helm
/// show/get output, jsonpath values): strip terminal escapes
/// when stdout is a terminal, pass bytes through unchanged when
/// piped/redirected so scripts see the exact value.
pub fn clean_for_terminal(text: &str) -> std::borrow::Cow<'_, str> {
    use std::io::IsTerminal;
    clean_for_terminal_if(text, std::io::stdout().is_terminal())
}

fn clean_for_terminal_if(text: &str, tty: bool) -> std::borrow::Cow<'_, str> {
    if tty {
        std::borrow::Cow::Owned(
            text.split('\n')
                .map(clean_text)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

pub fn draw(frame: &mut Frame, app: &App) {
    PALETTE.with(|p| p.set(app.palette));
    // Skin background/foreground across the whole frame.
    frame.render_widget(
        Block::default().style(
            Style::default()
                .fg(rgb(app.palette.fg))
                .bg(rgb(app.palette.bg)),
        ),
        frame.area(),
    );
    let logs_fullscreen = matches!(
        app.mode,
        Mode::Logs {
            fullscreen: true,
            ..
        }
    );
    let header_h = if app.headless || logs_fullscreen {
        0
    } else {
        5
    };
    let crumbs_h = if app.crumbsless { 0 } else { 1 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_h),
            Constraint::Min(3),
            Constraint::Length(crumbs_h),
            Constraint::Length(1),
        ])
        .split(frame.area());

    if header_h > 0 {
        draw_header(frame, app, chunks[0]);
    }
    match &app.mode {
        Mode::Text {
            title,
            lines,
            scroll,
            ..
        } => {
            draw_text(frame, title, lines, *scroll, chunks[1]);
        }
        Mode::Logs {
            title,
            lines,
            scroll,
            follow,
            wrap,
            h_offset,
            search,
            ..
        } => {
            let title = format!(
                "{title}{}{}",
                if *follow { " [follow]" } else { "" },
                if search.is_empty() {
                    String::new()
                } else {
                    format!(" /{search}")
                }
            );
            let filtered: Vec<String> = crate::app::filtered_log_lines(lines, search)
                .into_iter()
                .cloned()
                .collect();
            draw_text_wrap(
                frame, &title, &filtered, *scroll, chunks[1], *wrap, *h_offset,
            );
        }
        _ => draw_table(frame, app, chunks[1]),
    }
    if crumbs_h > 0 {
        draw_crumbs(frame, app, chunks[2]);
    }
    draw_footer(frame, app, chunks[3]);

    if app.splash {
        draw_splash(frame);
    }
    if let Some(toast) = &app.toast {
        let area = frame.area();
        let width = u16::try_from(toast.len().saturating_add(4))
            .unwrap_or(u16::MAX)
            .min(area.width);
        let rect = Rect {
            x: area.x + area.width.saturating_sub(width),
            y: area.y,
            width,
            height: 3.min(area.height),
        };
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Paragraph::new(clean_text(toast)).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(accent())),
            ),
            rect,
        );
    }
    if matches!(app.mode, Mode::ConfirmDelete { .. }) {
        draw_confirm(frame, app);
    }
    if let Mode::ConfirmAction { label, .. } = &app.mode {
        draw_confirm_label(frame, label);
    }
    if let Mode::ConfirmNodeShell { label, .. } = &app.mode {
        draw_confirm_label(frame, label);
    }
    if let Mode::ConfirmPlugin { label, .. } = &app.mode {
        draw_confirm_label(frame, label);
    }
    if let Mode::Picker {
        title,
        items,
        selected,
        ..
    } = &app.mode
    {
        draw_picker(frame, title, items, *selected);
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    // The logo only appears when the menu keeps room for
    // `<ctrl-c> quit` (at 120 cols it used to truncate it).
    let logo_width = if !app.logoless && area.width >= 140 {
        33
    } else {
        0
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(38),
            Constraint::Min(42),
            Constraint::Length(logo_width),
        ])
        .split(area);

    let ns = match &app.scope {
        Scope::All => "all".to_string(),
        Scope::Namespace(ns) => ns.clone(),
    };
    let info = vec![
        Line::from(vec![
            Span::styled("Context: ", Style::default().fg(dim())),
            Span::raw(clean_text(if app.context_name.is_empty() {
                "n/a"
            } else {
                &app.context_name
            })),
        ]),
        Line::from(vec![
            Span::styled("Cluster: ", Style::default().fg(dim())),
            Span::raw(clean_text(if app.cluster_url.is_empty() {
                "n/a"
            } else {
                &app.cluster_url
            })),
        ]),
        Line::from(vec![
            Span::styled("Namespace: ", Style::default().fg(dim())),
            Span::raw(clean_text(&ns)),
            Span::styled("  K8s Rev: ", Style::default().fg(dim())),
            Span::raw(clean_text(if app.server_version.is_empty() {
                "n/a"
            } else {
                &app.server_version
            })),
        ]),
        Line::from(vec![
            Span::styled("Mode: ", Style::default().fg(dim())),
            Span::styled(
                if app.demo {
                    "demo"
                } else if app.readonly {
                    "read-only"
                } else {
                    "read/write"
                },
                Style::default().fg(if app.readonly {
                    Color::Yellow
                } else {
                    Color::Green
                }),
            ),
            Span::styled(
                if app.gauges.is_empty() {
                    String::new()
                } else {
                    clean_text(&format!("  {}", app.gauges))
                },
                Style::default().fg(dim()),
            ),
        ]),
    ];
    frame.render_widget(Paragraph::new(info), cols[0]);

    let menu = vec![
        Line::from("<:> command  </> filter  <?> help  <ctrl-c> quit"),
        Line::from("<d> describe <y> yaml    <e> edit  <l> logs"),
        Line::from("<s> scale    <0> all ns  <r> refresh"),
        Line::from("<ctrl-d> delete          <esc> back"),
    ];
    if area.width >= 95 {
        frame.render_widget(
            Paragraph::new(menu).style(Style::default().fg(dim())),
            cols[1],
        );
    }

    if logo_width > 0 {
        let logo = [
            "",
            "█▄▀ █▀█ █▀▀ ─ █▀█ ▀▄▀ █ █▀▄ █▀▀",
            "█ █ ▄▄█ ▄▄█   █▄█ █ █ █ █▄█ █▄▄",
            "",
            "",
        ];
        let lines: Vec<Line> = logo
            .iter()
            .map(|line| Line::from(Span::styled(*line, Style::default().fg(accent()))))
            .collect();
        frame.render_widget(Paragraph::new(lines), cols[2]);
    }
}

fn draw_table(frame: &mut Frame, app: &App, area: Rect) {
    let all_columns = app.columns();
    // Narrow terminals: drop low-priority columns instead of
    // crushing every column into unreadable stubs.
    let drop: &[&str] = if area.width < 70 {
        &["CPU", "MEM", "RESTARTS", "AGE", "NAMESPACE"]
    } else if area.width < 105 {
        &["CPU", "MEM", "RESTARTS", "AGE"]
    } else {
        &[]
    };
    let keep: Vec<usize> = all_columns
        .iter()
        .enumerate()
        .filter(|(_, c)| !drop.contains(&c.as_str()))
        .map(|(i, _)| i)
        .collect();
    let columns: Vec<String> = keep.iter().map(|&i| all_columns[i].clone()).collect();
    // One visible_indices per frame: count and rows share it
    // (was visible_count + draw_table_rows = 2 full sorts).
    let visible = if app.synthetic.is_some() {
        Vec::new()
    } else {
        app.visible_indices()
    };
    let count = if app.synthetic.is_some() {
        app.visible_count()
    } else {
        visible.len()
    };
    let title = clean_text(&format!(
        " {}({}){} ",
        app.title(),
        count,
        if app.filter.is_empty() {
            String::new()
        } else {
            format!(" filter:{}", app.filter)
        }
    ));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(accent()))
        .title(Span::styled(
            title,
            Style::default().fg(accent()).add_modifier(Modifier::BOLD),
        ));

    let header = table_header(app, &columns, &keep);

    let now = now_unix();
    // Viewport-only rows: building all N ratatui rows per
    // frame was O(N) for ~30 shown. Window start preserves
    // the previous offset; app.table_offset still holds the
    // absolute first row so mouse mapping is unchanged.
    let body_h = (area.height as usize).saturating_sub(3).max(1);
    let selected = if count > 0 {
        app.selected.min(count - 1)
    } else {
        0
    };
    let start = table_window_start(count, selected, app.table_offset.get(), body_h);
    let rows: Vec<Row> = if let Some((_, synthetic)) = &app.synthetic {
        synthetic
            .iter()
            .filter(|r| synthetic_matches(r, &app.filter))
            .skip(start)
            .take(body_h)
            .map(|r| {
                Row::new(
                    keep.iter()
                        .map(|&i| {
                            Cell::from(clean_text(r.get(i).map(|s| s.as_str()).unwrap_or("")))
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    } else {
        let end = (start + body_h).min(visible.len());
        draw_table_rows(app, &visible[start.min(visible.len())..end], &keep, now)
    };

    let widths = table_widths(&columns);

    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    let mut state = TableState::default();
    if count > 0 {
        state.select(Some(selected - start));
    }
    frame.render_stateful_widget(table, area, &mut state);
    app.table_offset.set(start);
}

/// First visible row for a viewport of `height`, keeping the
/// previous offset unless selection moved out of view.
fn table_window_start(count: usize, selected: usize, prev_offset: usize, height: usize) -> usize {
    if count <= height || height == 0 {
        return 0;
    }
    let mut start = prev_offset.min(count - height);
    if selected < start {
        start = selected;
    } else if selected >= start + height {
        start = selected + 1 - height;
    }
    start.min(count - height)
}

fn table_header(app: &App, columns: &[String], keep: &[usize]) -> Row<'static> {
    let sort = app.effective_sort();
    Row::new(
        columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let label = if sort.map(|(col, _)| col) == keep.get(i).copied() {
                    format!(
                        "{c}{}",
                        if sort.is_some_and(|(_, rev)| rev) {
                            "↓"
                        } else {
                            "↑"
                        }
                    )
                } else {
                    c.clone()
                };
                Cell::from(clean_text(&label))
            })
            .collect::<Vec<_>>(),
    )
    .style(
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
}

fn table_widths(columns: &[String]) -> Vec<Constraint> {
    columns
        .iter()
        .map(|c| match c.as_str() {
            "NAME" => Constraint::Min(20),
            "NAMESPACE" => Constraint::Length(15),
            "MESSAGE" | "ISSUE" => Constraint::Min(42),
            "PATH" | "XRAY" => Constraint::Min(30),
            "OBJECT" | "IMAGE" | "POD" => Constraint::Min(20),
            "RESOURCE" => Constraint::Min(22),
            "LEVEL" => Constraint::Length(12),
            "AGE" | "READY" | "RESTARTS" => Constraint::Length(10),
            "STATUS" => Constraint::Min(18),
            "CPU" | "MEM" => Constraint::Length(10),
            _ => Constraint::Length(14),
        })
        .collect()
}

fn draw_table_rows(app: &App, visible: &[usize], keep: &[usize], now: i64) -> Vec<Row<'static>> {
    // Everything column/view-shaped is computed once per
    // frame, not per row/cell (audit 1.2).
    let all_ns = app.all_namespaces();
    let full = columns_for(&app.def, all_ns);
    let wanted = app.columns();
    let cpu_idx = full.iter().position(|c| *c == "CPU");
    let mem_idx = full.iter().position(|c| *c == "MEM");
    let status = wanted
        .iter()
        .position(|c| c == "STATUS")
        .unwrap_or(usize::MAX);
    let view = app.custom_view().cloned();
    let has_expr = view
        .as_ref()
        .is_some_and(|v| v.column_exprs.iter().any(|e| e.is_some()));
    let reorder = has_expr
        || wanted.len() != full.len()
        || wanted.iter().zip(full.iter()).any(|(w, f)| w != f);
    // Per wanted column: JSONPath expr or full-row index.
    let plan: Vec<Option<Result<usize, String>>> = if reorder {
        wanted
            .iter()
            .map(|col| {
                if let Some(view) = &view
                    && let Some(i) = view.columns.iter().position(|c| c == col)
                    && let Some(Some(expr)) = view.column_exprs.get(i)
                {
                    return Some(Err(expr.clone()));
                }
                full.iter().position(|c| c == col).map(Ok)
            })
            .collect()
    } else {
        Vec::new()
    };
    let metrics_kind = matches!(app.def.gvr.resource.as_str(), "pods" | "nodes");
    let readonly_events = app.readonly && app.def.gvr.resource == "events";
    visible
        .iter()
        .map(|&i| {
            let obj = &app.rows[i];
            // Readonly events table: message is free text that
            // can embed a Secret manifest.
            let cleaned;
            let obj = if readonly_events {
                cleaned = {
                    let mut c = obj.clone();
                    crate::agent::redact_secrets_known(&mut c, Some("Event"));
                    c
                };
                &cleaned
            } else {
                obj
            };
            let mut cells = row_for(&app.def, obj, all_ns, now);
            if metrics_kind && !app.metrics.is_empty() {
                let key = if app.def.gvr.resource == "pods" {
                    format!("{}/{}", crate::resource::obj_namespace(obj), obj_name(obj))
                } else {
                    obj_name(obj).to_string()
                };
                if let Some((cpu, mem)) = app.metrics.get(&key) {
                    // `cells` is the FULL row here; index it by
                    // full columns, not the custom view's (#123:
                    // CPU/MEM landed in READY/STATUS).
                    if let Some(cell) = cpu_idx.and_then(|idx| cells.get_mut(idx)) {
                        *cell = cpu.clone();
                    }
                    if let Some(cell) = mem_idx.and_then(|idx| cells.get_mut(idx)) {
                        *cell = mem.clone();
                    }
                }
            }
            if !app.marked.is_empty()
                && app.marked.contains(&crate::app::object_key(obj))
                && let Some(name_cell) = cells.iter_mut().find(|c| *c == obj_name(obj))
            {
                *name_cell = format!("✓ {name_cell}");
            }
            if reorder {
                // Read-only: evaluate JSONPath columns against a
                // redacted clone, never the raw object (#110).
                let redacted_obj = if app.readonly && has_expr {
                    let mut clone = obj.clone();
                    crate::agent::redact_secrets_known(&mut clone, Some(&app.def.kind));
                    Some(clone)
                } else {
                    None
                };
                cells = plan
                    .iter()
                    .map(|step| match step {
                        Some(Err(expr)) => {
                            crate::app::jsonpath_cell(redacted_obj.as_ref().unwrap_or(obj), expr)
                        }
                        Some(Ok(idx)) => cells.get(*idx).cloned().unwrap_or_default(),
                        None => String::new(),
                    })
                    .collect();
            }
            if keep.len() != cells.len() {
                cells = keep
                    .iter()
                    .map(|&i| cells.get(i).cloned().unwrap_or_default())
                    .collect();
            }
            let health = row_health(&app.def, obj);
            let name = obj_name(obj);
            Row::new(
                cells
                    .into_iter()
                    .enumerate()
                    .map(|(col, text)| {
                        let style = if health == 2 && (text == name || col == status) {
                            Style::default().fg(Color::Red)
                        } else if health == 1 && col == status {
                            Style::default().fg(Color::Yellow)
                        } else {
                            Style::default()
                        };
                        Cell::from(clean_text(&text)).style(style)
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

fn draw_text(frame: &mut Frame, title: &str, lines: &[String], scroll: usize, area: Rect) {
    draw_text_wrap(frame, title, lines, scroll, area, false, 0);
}

fn draw_text_wrap(
    frame: &mut Frame,
    title: &str,
    lines: &[String],
    scroll: usize,
    area: Rect,
    wrap: bool,
    h_offset: usize,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(accent()))
        .title(Span::styled(
            clean_text(&format!(" {title} ")),
            Style::default().fg(accent()).add_modifier(Modifier::BOLD),
        ));
    let height = area.height.saturating_sub(2) as usize;
    // scroll is the last line to show when following; clamp so a full
    // window is visible instead of just the final line.
    let start = scroll.min(lines.len().saturating_sub(height.max(1)));
    let visible: Vec<Line> = lines
        .iter()
        .skip(start)
        .take(height.max(1))
        .map(|l| Line::from(clean_text(&l.chars().skip(h_offset).collect::<String>())))
        .collect();
    let mut paragraph = Paragraph::new(visible).block(block);
    if wrap {
        paragraph = paragraph.wrap(ratatui::widgets::Wrap { trim: false });
    }
    frame.render_widget(paragraph, area);
}

fn draw_crumbs(frame: &mut Frame, app: &App, area: Rect) {
    let mut crumbs = vec![app.context_name.clone()];
    if app.context_name.is_empty() {
        crumbs[0] = "k9s-oxide".into();
    }
    crumbs.push(app.scope.label());
    crumbs.push(app.title().to_lowercase());
    let text = crumbs
        .iter()
        .map(|c| format!("<{}>", clean_text(c)))
        .collect::<Vec<_>>()
        .join(" ");
    frame.render_widget(
        Paragraph::new(Span::styled(text, Style::default().fg(accent()))),
        area,
    );
}

fn footer_prompt(prefix: String, input: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(prefix, Style::default().fg(accent())),
        Span::raw(clean_text(input)),
        Span::styled("▌", Style::default().fg(accent())),
    ])
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let line = match &app.mode {
        Mode::Command { input } => footer_prompt(":".into(), input),
        Mode::Filter { input } => {
            // Invalid regex must be visible in the prompt, not
            // swallowed until Esc (#123).
            let mut spans = vec![
                Span::styled("/", Style::default().fg(accent())),
                Span::raw(clean_text(input)),
                Span::styled("▌", Style::default().fg(accent())),
            ];
            if let Some(err) = &app.error {
                spans.push(Span::styled(
                    clean_text(&format!("  💣 {err}")),
                    Style::default().fg(Color::Red),
                ));
            }
            Line::from(spans)
        }
        Mode::Scale { input, current, .. } => footer_prompt(
            if current.is_empty() {
                "Scale replicas: ".to_string()
            } else {
                clean_text(&format!("Scale replicas (current {current}): "))
            },
            input,
        ),
        Mode::Prompt { label, input, .. } => {
            footer_prompt(clean_text(&format!("{label}: ")), input)
        }
        Mode::PluginInputs {
            idx,
            current,
            input,
            ..
        } => {
            let spec = app.plugins.get(*idx).and_then(|p| p.inputs.get(*current));
            let label = match spec {
                Some(spec) if spec.input_type == "dropdown" && !spec.options.is_empty() => {
                    format!("{} [{}] (tab cycles): ", spec.label, spec.options.join("|"))
                }
                Some(spec) if spec.input_type == "bool" => {
                    format!("{} (y/n): ", spec.label)
                }
                Some(spec) => format!("{}: ", spec.label),
                None => "plugin input: ".to_string(),
            };
            footer_prompt(clean_text(&label), input)
        }
        Mode::PortForward { input, hint, .. } => footer_prompt(
            clean_text(&format!("Port-forward local:remote [{hint}]: ")),
            input,
        ),
        Mode::Text {
            title,
            searching,
            search,
            ..
        } => {
            if title == "Help" && !*searching {
                Line::from(Span::styled(
                    "<esc/q> back <j/k> scroll </> search <n/N> next/prev",
                    Style::default().fg(dim()),
                ))
            } else if *searching {
                footer_prompt("/".into(), search)
            } else {
                Line::from(Span::styled(
                    "<esc/q> back <j/k> scroll </> search <n/N> next/prev <m> managedFields <x> decode <Y> copy",
                    Style::default().fg(dim()),
                ))
            }
        }
        Mode::Logs {
            follow,
            searching,
            search,
            ..
        } => {
            if *searching {
                footer_prompt("/".into(), search)
            } else {
                Line::from(Span::styled(
                    if *follow {
                        "<esc> back <s> autoscroll <f> fullscreen <t> timestamps <a> all <w> wrap </> search <ctrl-s> save"
                    } else {
                        "<esc> back <s> autoscroll <f> fullscreen <G> bottom <t> timestamps <a> all <w> wrap </> search <ctrl-s> save"
                    },
                    Style::default().fg(dim()),
                ))
            }
        }
        Mode::Picker { .. } => Line::from(Span::styled(
            "<enter> select  <esc> cancel",
            Style::default().fg(dim()),
        )),
        _ => {
            if let Some(err) = &app.error {
                Line::from(Span::styled(
                    clean_text(&format!("💣 {}", crate::util::format_api_error(err))),
                    Style::default().fg(Color::Red),
                ))
            } else if app.loading {
                Line::from(Span::styled("loading…", Style::default().fg(dim())))
            } else {
                Line::from(Span::styled(
                    clean_text(&app.status),
                    Style::default().fg(dim()),
                ))
            }
        }
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_confirm_label(frame: &mut Frame, label: &str) {
    let area = centered_rect(50, 5, frame.area());
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                clean_text(label),
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "<y/enter> confirm  <esc> cancel",
                Style::default().fg(dim()),
            )),
        ])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(" Confirm "),
        ),
        area,
    );
}

fn draw_confirm(frame: &mut Frame, app: &App) {
    let area = centered_rect(60, 8, frame.area());
    let (bulk, propagation, force) = match &app.mode {
        Mode::ConfirmDelete {
            bulk,
            propagation,
            force,
            ..
        } => (*bulk, *propagation, *force),
        _ => (false, crate::app::Propagation::Background, false),
    };
    let name = if bulk {
        format!("{} marked objects", app.marked.len())
    } else {
        app.selected_obj()
            .map(|o| format!("{}/{}", crate::resource::obj_namespace(o), obj_name(o)))
            .unwrap_or_default()
    };
    let text = vec![
        Line::from(clean_text(&format!("Delete {} {name}?", app.def.kind))),
        Line::from(format!(
            "Propagation: {}    Force (grace 0): {}",
            propagation.label(),
            if force { "yes" } else { "no" }
        )),
        Line::from(""),
        Line::from("<p> propagation  <f> force  <y/enter> confirm  <esc> cancel"),
    ];
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(text).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Red))
                .title(" Confirm "),
        ),
        area,
    );
}

fn draw_picker(frame: &mut Frame, title: &str, items: &[String], selected: usize) {
    let height = u16::try_from(items.len().saturating_add(2))
        .unwrap_or(u16::MAX)
        .min(14);
    let area = centered_rect(40, height, frame.area());
    let lines: Vec<Line> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            if i == selected {
                Line::from(Span::styled(
                    clean_text(&format!("▸ {item}")),
                    Style::default()
                        .bg(Color::DarkGray)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(clean_text(&format!("  {item}")))
            }
        })
        .collect();
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(accent()))
                .title(clean_text(&format!(" {title} "))),
        ),
        area,
    );
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(height) / 2),
            Constraint::Length(height),
            Constraint::Min(0),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn draw_splash(frame: &mut Frame) {
    let area = frame.area();
    let width = 46.min(area.width);
    let height = 9.min(area.height);
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    let text = vec![
        Line::from(Span::styled(
            "k9s-oxide",
            Style::default().fg(accent()).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("A Rust port of k9s"),
        Line::from(""),
        Line::from(Span::styled("press any key", Style::default().fg(dim()))),
    ];
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(text)
            .alignment(ratatui::layout::Alignment::Center)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(accent())),
            ),
        rect,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Scope;
    use crate::resource::registry;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    #[test]
    fn clean_text_strips_terminal_injection() {
        let cleaned = clean_text("ok\x1b]52;c;AAAA\x07\r\n\u{202e}evil\u{200b}\tkeep");
        assert!(!cleaned.contains('\x1b'));
        assert!(!cleaned.contains('\x07'));
        assert!(!cleaned.contains('\u{202e}'));
        assert!(!cleaned.contains('\u{200b}'));
        assert!(cleaned.contains('\t'));
        // Tag characters, line separators, and fillers are
        // invisible spoofing carriers too.
        let cleaned = clean_text("a\u{e0041}\u{2028}\u{3164}\u{034f}b");
        assert_eq!(cleaned.chars().filter(|c| *c == '\u{fffd}').count(), 4);
        // Raw multi-line output (logs, chart readme/manifest):
        // cleaned only for a terminal, byte-identical when piped
        // so scripts extracting values are unaffected.
        let raw = "log \x1b]52;c;AAAA\x07 line\nsecond\r\n";
        assert_eq!(clean_for_terminal_if(raw, false), raw);
        let cleaned = clean_for_terminal_if(raw, true);
        assert!(
            !cleaned.contains('\x1b') && !cleaned.contains('\x07'),
            "{cleaned:?}"
        );
        assert!(cleaned.ends_with('\n'), "{cleaned:?}");
    }

    #[test]
    fn quantize_256_basics() {
        assert_eq!(quantize_256((0, 0, 0)), 16);
        assert_eq!(quantize_256((255, 255, 255)), 231);
        assert_eq!(quantize_256((255, 0, 0)), 196);
        assert_eq!(quantize_256((128, 128, 128)), 244);
    }

    #[test]
    fn render_cleans_cluster_controlled_text_everywhere() {
        // Header (kubeconfig context/cluster/ns/version), text/log
        // lines, crumbs, footer inputs, confirm and picker must not
        // pass escape sequences or bidi spoofing to the terminal.
        let evil = "x\x1b]52;c;AAAA\x07\u{202e}y";
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::Namespace(evil.into()));
        app.context_name = evil.into();
        app.cluster_url = evil.into();
        app.server_version = evil.into();
        app.gauges = evil.into();
        app.filter = evil.into();
        app.set_rows(vec![json!({
            "metadata": {"name": evil, "namespace": "default"},
            "status": {"phase": "Running"}
        })]);
        let render = |app: &App| -> String {
            let backend = TestBackend::new(160, 40);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| draw(f, app)).unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<Vec<_>>()
                .join("")
        };
        for mode in [
            Mode::Table,
            Mode::Text {
                title: evil.into(),
                lines: vec![evil.into()],
                scroll: 0,
                source: None,
                decoded: false,
                search: evil.into(),
                searching: true,
                managed: false,
            },
            Mode::Logs {
                title: evil.into(),
                lines: vec![evil.into()],
                scroll: 0,
                follow: false,
                timestamps: false,
                wrap: false,
                since_seconds: None,
                h_offset: 0,
                search: evil.into(),
                searching: true,
                previous: false,
                fullscreen: false,
            },
            Mode::Picker {
                title: evil.into(),
                items: vec![evil.into()],
                selected: 0,
                purpose: crate::app::PickerPurpose::Namespace,
                target: None,
            },
            Mode::Prompt {
                label: evil.into(),
                input: evil.into(),
                kind: crate::app::PromptKind::Label,
                target: None,
            },
        ] {
            app.mode = mode;
            let text = render(&app);
            assert!(!text.contains('\x1b'), "ESC leaked: {text:?}");
            assert!(!text.contains('\x07'), "BEL leaked: {text:?}");
            assert!(!text.contains('\u{202e}'), "bidi leaked: {text:?}");
        }
        // Confirm-delete dialog shows the object name.
        app.mode = Mode::ConfirmDelete {
            target: crate::app::object_key(&app.rows[0]),
            bulk: false,
            propagation: crate::app::Propagation::Background,
            force: false,
        };
        let text = render(&app);
        assert!(!text.contains('\x1b'), "ESC leaked: {text:?}");
        assert!(!text.contains('\u{202e}'), "bidi leaked: {text:?}");
    }

    #[test]
    fn clean_text_strips_invisible_format_chars() {
        // Soft hyphen, invisible operators, deprecated format
        // controls, and specials can spoof names/statuses.
        let evil = "web\u{00ad}\u{2061}\u{2064}\u{206a}\u{206f}\u{fff0}\u{fff8}abc";
        assert_eq!(
            clean_text(evil),
            "web\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}abc"
        );
    }

    #[test]
    fn custom_view_cpu_mem_reorder_sort_and_filter_error() {
        // #123 exact repros: [NAME, CPU, MEM, READY, STATUS]
        // put metrics in READY/STATUS; same-length reorder was
        // skipped; sortColumn ignored; filter error invisible.
        let render = |app: &App| -> String {
            let backend = TestBackend::new(160, 30);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| draw(f, app)).unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<Vec<_>>()
                .join("")
        };
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::Namespace("default".into()));
        app.views = crate::config::parse_views(
            "views:\n  v1/pods:\n    columns: [NAME, CPU, MEM, READY, STATUS]\n    sortColumn: NAME:desc\n",
        );
        app.set_rows(vec![
            json!({"metadata": {"name": "a-pod", "namespace": "default"},
                   "status": {"phase": "Running", "containerStatuses": [{"name": "c", "ready": true, "restartCount": 0}]}}),
            json!({"metadata": {"name": "b-pod", "namespace": "default"},
                   "status": {"phase": "Running", "containerStatuses": [{"name": "c", "ready": true, "restartCount": 0}]}}),
        ]);
        app.metrics
            .insert("default/a-pod".into(), ("111m".into(), "222Mi".into()));
        app.metrics
            .insert("default/b-pod".into(), ("333m".into(), "444Mi".into()));
        // sortColumn NAME:desc
        let names: Vec<&str> = app
            .visible_indices()
            .iter()
            .map(|&i| obj_name(&app.rows[i]))
            .collect();
        assert_eq!(names, vec!["b-pod", "a-pod"]);
        let text = render(&app);
        // CPU/MEM values present, READY/STATUS not overwritten.
        for want in ["111m", "222Mi", "1/1", "Running"] {
            assert!(text.contains(want), "missing {want}: {text}");
        }
        // Same-length reorder on secrets: [AGE, DATA, NAME].
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "secrets")
            .unwrap();
        let mut app = App::new(def, Scope::Namespace("default".into()));
        app.views =
            crate::config::parse_views("views:\n  v1/secrets:\n    columns: [AGE, DATA, NAME]\n");
        app.set_rows(vec![
            json!({"metadata": {"name": "mysecret", "namespace": "default",
            "creationTimestamp": "2026-12-14T00:00:00Z"}, "data": {"k": "dg=="}}),
        ]);
        let text = render(&app);
        let row_start = text.find("mysecret").unwrap();
        // DATA=1 cell precedes NAME in the row; header AGE first.
        assert!(text[..row_start].contains("AGE"), "{text}");
        // Filter error visible while prompt is open.
        app.mode = Mode::Filter {
            input: "re:[".into(),
        };
        app.error = Some("invalid regex: unclosed".into());
        let text = render(&app);
        assert!(text.contains("invalid regex"), "{text}");
    }

    #[test]
    fn viewport_rows_and_mouse_offset() {
        assert_eq!(table_window_start(100, 0, 0, 10), 0);
        assert_eq!(table_window_start(100, 50, 0, 10), 41);
        assert_eq!(table_window_start(100, 45, 41, 10), 41);
        assert_eq!(table_window_start(100, 10, 41, 10), 10);
        assert_eq!(table_window_start(5, 4, 3, 10), 0);
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(
            (0..100)
                .map(|i| {
                    json!({
                        "metadata": {"name": format!("pod-{i:03}"), "namespace": "default"},
                        "status": {"phase": "Running"}
                    })
                })
                .collect(),
        );
        app.selected = 50;
        let backend = TestBackend::new(120, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("pod-050"), "{text}");
        assert!(!text.contains("pod-000"), "{text}");
        // Mouse mapping: first body row click = table_offset.
        assert!(app.table_offset.get() > 0 && app.table_offset.get() <= 50);
        let first = app.table_offset.get();
        app.on_mouse(None, Some(first));
        assert_eq!(app.selected, first);
    }

    #[test]
    fn renders_pod_table() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.context_name = "demo".into();
        app.set_rows(vec![json!({
            "metadata": {"name": "web-abc", "namespace": "default",
                         "creationTimestamp": "2026-12-14T00:00:00Z"},
            "status": {"phase": "Running", "containerStatuses": [
                {"name": "web", "ready": true, "restartCount": 0}]}
        })]);
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<Vec<_>>()
            .join("");
        assert!(text.contains("web-abc"), "table should show pod name");
        assert!(text.contains("Pods(1)"), "title should show count: {text}");
        // Header at 120 cols: ctrl-c quit fully visible.
        assert!(text.contains("<ctrl-c> quit"), "header truncated: {text}");
        // ? help footer: help shortcuts, not YAML shortcuts.
        app.goto_special(crate::resource::SpecialView::Help);
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<Vec<_>>()
            .join("");
        assert!(text.contains("<n/N> next/prev"), "help footer: {text}");
        assert!(!text.contains("managedFields"), "help footer: {text}");
        assert!(!text.contains("<x> decode"), "help footer: {text}");
    }
}
