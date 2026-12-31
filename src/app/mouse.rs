// SPDX-License-Identifier: Apache-2.0
//! Mouse, logs, watch events and port-forward keys (split from app.rs, #87).

use super::*;

impl App {
    /// Drag selection in text/logs: phase 0=down,1=drag,2=up(copy).
    pub fn mouse_select(&mut self, line: usize, phase: u8) -> Action {
        let line_count = match &self.mode {
            Mode::Text { lines, .. } => lines.len(),
            Mode::Logs { lines, .. } => lines.len(),
            _ => return Action::None,
        };
        if line_count == 0 {
            return Action::None;
        }
        let line = line.min(line_count - 1);
        match phase {
            0 => {
                self.sel_start = Some(line);
                self.sel_end = Some(line);
                Action::None
            }
            1 => {
                self.sel_end = Some(line);
                Action::None
            }
            _ => {
                let (Some(start), Some(end)) = (self.sel_start, self.sel_end) else {
                    return Action::None;
                };
                self.sel_start = None;
                self.sel_end = None;
                let (lo, hi) = (start.min(end), start.max(end));
                let lines = match &self.mode {
                    Mode::Text { lines, .. } => lines,
                    Mode::Logs { lines, .. } => lines,
                    _ => return Action::None,
                };
                let text = lines
                    .iter()
                    .skip(lo)
                    .take(hi - lo + 1)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.is_empty() {
                    Action::None
                } else {
                    self.set_toast(format!("copied {} lines", hi - lo + 1));
                    Action::Copy(text)
                }
            }
        }
    }

    /// Mouse: scroll moves selection/log scroll; click selects a row.
    pub fn on_mouse(&mut self, scroll_down: Option<bool>, click_row: Option<usize>) -> Action {
        match &mut self.mode {
            Mode::Logs {
                scroll,
                follow,
                lines,
                ..
            } => {
                if let Some(down) = scroll_down {
                    *follow = false;
                    if down {
                        *scroll = (*scroll + 3).min(lines.len().saturating_sub(1));
                    } else {
                        *scroll = scroll.saturating_sub(3);
                    }
                }
                Action::None
            }
            Mode::Table => {
                if let Some(down) = scroll_down {
                    let count = self.visible_count();
                    if down && self.selected + 1 < count {
                        self.selected += 1;
                    } else if !down {
                        self.selected = self.selected.saturating_sub(1);
                    }
                }
                if let Some(row) = click_row
                    && row < self.visible_count()
                {
                    self.selected = row;
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    /// Append streamed log lines, keeping follow pinned to the bottom.
    pub fn push_log_lines(&mut self, new_lines: Vec<String>) {
        if let Mode::Logs {
            lines,
            scroll,
            follow,
            ..
        } = &mut self.mode
        {
            // Cap individual line length: one huge log line must
            // not balloon memory/rendering.
            lines.extend(new_lines.into_iter().map(|mut l| {
                const MAX_LOG_LINE: usize = 64 * 1024;
                if l.len() > MAX_LOG_LINE {
                    let mut end = MAX_LOG_LINE;
                    while !l.is_char_boundary(end) {
                        end -= 1;
                    }
                    l.truncate(end);
                }
                l
            }));
            // Cap memory like k9s' log buffer.
            const MAX_LOG_LINES: usize = 10_000;
            if lines.len() > MAX_LOG_LINES {
                let excess = lines.len() - MAX_LOG_LINES;
                lines.drain(..excess);
                *scroll = scroll.saturating_sub(excess);
            }
            if *follow {
                *scroll = lines.len().saturating_sub(1);
            }
        }
    }

    pub fn show_logs(&mut self, title: String, body: &str) {
        let lines: Vec<String> = body.lines().map(|l| l.to_string()).collect();
        let scroll = lines.len().saturating_sub(1);
        self.mode = Mode::Logs {
            title,
            lines,
            scroll,
            follow: true,
            timestamps: false,
            wrap: false,
            since_seconds: None,
            h_offset: 0,
            search: String::new(),
            searching: false,
            previous: false,
            fullscreen: false,
        };
    }

    /// Apply one watch event to the current rows. Returns false when the
    /// watch is broken (ERROR / gone) and the caller should relist.
    #[cfg(test)]
    pub fn apply_watch_event(&mut self, event: &Value) -> bool {
        self.apply_watch_events(std::slice::from_ref(event))
    }

    /// Apply a drained batch of watch events: one key index and
    /// one selection clamp for the whole burst. Per-event, this
    /// was a linear scan plus `clamp_selection` ->
    /// `visible_indices` (full filter+sort) per event, so a
    /// rollout burst cost O(W x N log N) (audit 1.2).
    /// Returns false when any event says the watch is broken.
    pub fn apply_watch_events(&mut self, events: &[Value]) -> bool {
        let mut ok = true;
        let mut index: std::collections::HashMap<String, usize> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, o)| (object_key(o), i))
            .collect();
        let mut deleted: std::collections::HashSet<usize> = Default::default();
        let mut changed = false;
        for raw in events {
            let event = crate::types::WatchEvent::parse(raw);
            match event.type_.unwrap_or("") {
                "BOOKMARK" => {}
                "ERROR" => ok = false,
                "ADDED" | "MODIFIED" => {
                    if let Some(obj) = &event.object {
                        let key = object_key(obj);
                        match index.get(&key) {
                            Some(&i) if !deleted.contains(&i) => {
                                self.rows[i] = obj.clone();
                            }
                            _ => {
                                index.insert(key, self.rows.len());
                                self.rows.push(obj.clone());
                            }
                        }
                        changed = true;
                    }
                }
                "DELETED" => {
                    if let Some(obj) = &event.object {
                        let key = object_key(obj);
                        if let Some(&i) = index.get(&key) {
                            deleted.insert(i);
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if !deleted.is_empty() {
            let mut i = 0;
            self.rows.retain(|_| {
                let keep = !deleted.contains(&i);
                i += 1;
                keep
            });
        }
        if changed {
            self.clamp_selection();
        }
        ok
    }

    pub(crate) fn default_forward_port(&self) -> u16 {
        let Some(obj) = self.selected_obj() else {
            return 8080;
        };
        // Service port, else first container port, else 8080.
        if let Some(port) = crate::types::Service::parse(obj)
            .spec
            .ports
            .as_ref()
            .and_then(|ports| ports.first())
            .and_then(|p| p.port)
            .filter(|p| (1..=65535).contains(p))
        {
            return port as u16;
        }
        if let Some(port) = crate::types::Pod::parse(obj)
            .spec
            .containers
            .as_ref()
            .and_then(|cs| cs.first())
            .and_then(|c| c.ports.as_ref())
            .and_then(|ports| ports.first())
            .and_then(|p| p.container_port)
            .filter(|p| (1..=65535).contains(p))
        {
            return port as u16;
        }
        8080
    }

    /// `k9scli.io/auto-port-forwards` / `port-forwards`
    /// annotation: `container::[local:]port`, port may be a
    /// named container port (k9s #4524). Returns
    /// (local, remote, auto).
    pub(crate) fn annotation_forward(&self) -> Option<(u16, u16, bool)> {
        let obj = self.selected_obj()?;
        parse_annotation_forward(obj)
    }

    pub(crate) fn on_key_port_forward(&mut self, key: KeyEvent) -> Action {
        let Mode::PortForward {
            input,
            hint,
            target,
        } = &mut self.mode
        else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Table,
            KeyCode::Enter => {
                let input = if input.trim().is_empty() {
                    hint.clone()
                } else {
                    input.clone()
                };
                let target = target.clone();
                self.mode = Mode::Table;
                if let Some(target) = target
                    && self.target_key().as_deref() != Some(target.as_str())
                {
                    self.status = SELECTION_CHANGED.into();
                    return Action::None;
                }
                let parsed = match input.split_once(':') {
                    Some((local, remote)) => {
                        match (local.trim().parse::<u16>(), remote.trim().parse::<u16>()) {
                            (Ok(l), Ok(r)) => Some((l, r)),
                            _ => None,
                        }
                    }
                    None => input.trim().parse::<u16>().ok().map(|port| (port, port)),
                };
                match parsed {
                    Some((local, remote)) if local > 0 && remote > 0 => {
                        return Action::PortForward { local, remote };
                    }
                    _ => {
                        self.status = "port-forward: enter local:remote, e.g. 8080:80".into();
                    }
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if c.is_ascii_digit() || c == ':' => input.push(c),
            _ => {}
        }
        Action::None
    }

    pub fn marked_objects(&self) -> Vec<Value> {
        self.rows
            .iter()
            .filter(|o| self.marked.contains(&object_key(o)))
            .cloned()
            .collect()
    }
}

pub(crate) fn parse_annotation_forward(obj: &Value) -> Option<(u16, u16, bool)> {
    let ann = obj.pointer("/metadata/annotations")?;
    for (key, auto) in [
        ("k9scli.io/auto-port-forwards", true),
        ("k9scli.io/port-forwards", false),
    ] {
        let Some(spec) = ann.get(key).and_then(|v| v.as_str()) else {
            continue;
        };
        // First entry; entries are comma/semicolon separated.
        let entry = spec.split([',', ';']).next()?.trim();
        let (container, ports) = entry.split_once("::")?;
        let mut parts = ports.rsplit(':');
        let remote_spec = parts.next()?.trim();
        let local_spec = parts.next().map(|s| s.trim());
        let remote = match remote_spec.parse::<u16>() {
            Ok(p) if p > 0 => p,
            _ => {
                // Named port on the named container (or any).
                let pod = crate::types::Pod::parse(obj);
                pod.spec
                    .containers
                    .as_ref()?
                    .iter()
                    .filter(|c| container.is_empty() || c.name == Some(container))
                    .find_map(|c| {
                        c.ports.as_ref()?.iter().find_map(|p| {
                            (p.name == Some(remote_spec))
                                .then_some(p.container_port)
                                .flatten()
                        })
                    })
                    .filter(|p| (1..=65535).contains(p))? as u16
            }
        };
        let local = match local_spec {
            Some(l) => l.parse::<u16>().ok().filter(|p| *p > 0)?,
            None => remote,
        };
        return Some((local, remote, auto));
    }
    None
}

/// Log lines matching the filter, over the whole buffer
/// (k9s #4509), not just newly streamed lines.
pub(crate) fn filtered_log_lines<'a>(lines: &'a [String], search: &str) -> Vec<&'a String> {
    if search.is_empty() {
        return lines.iter().collect();
    }
    let needle = search.to_lowercase();
    lines
        .iter()
        .filter(|l| l.to_lowercase().contains(&needle))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::registry;
    use serde_json::json;

    #[test]
    fn mouse_scroll_and_click_select() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(
            (0..5)
                .map(|i| json!({"metadata": {"name": format!("p{i}"), "namespace": "default"}}))
                .collect(),
        );
        let before = app.selected;
        app.on_mouse(Some(true), None);
        assert!(app.selected > before, "scroll down moves selection");
        app.on_mouse(Some(false), None);
        assert_eq!(app.selected, before);
        app.on_mouse(None, Some(3));
        assert_eq!(app.selected, 3);
        // Click past the end clamps instead of panicking.
        app.on_mouse(None, Some(999));
        assert!(app.selected < 5);
    }
}

#[cfg(test)]
mod upstream_mouse_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn named_auto_port_forward_and_log_filter_buffer() {
        let pod = json!({
            "metadata": {"name": "web", "annotations": {
                "k9scli.io/auto-port-forwards": "web::9090:http"}},
            "spec": {"containers": [{"name": "web", "ports": [
                {"name": "http", "containerPort": 8080}]}]}
        });
        assert_eq!(parse_annotation_forward(&pod), Some((9090, 8080, true)));
        let lines = vec!["ok".into(), "ERROR boom".into(), "ok2".into()];
        assert_eq!(filtered_log_lines(&lines, "error").len(), 1);
        assert_eq!(filtered_log_lines(&lines, "").len(), 3);
    }
}
