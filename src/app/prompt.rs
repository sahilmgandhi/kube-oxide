// SPDX-License-Identifier: Apache-2.0
//! Prompt/command/filter/text/confirm/scale keys (split from app.rs, #87).

use super::*;

impl App {
    pub(crate) fn on_key_prompt(&mut self, key: KeyEvent) -> Action {
        let Mode::Prompt {
            input,
            kind,
            target,
            ..
        } = &mut self.mode
        else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Table,
            KeyCode::Enter => {
                let input = input.clone();
                let kind = *kind;
                let target = target.clone();
                self.mode = Mode::Table;
                if let Some(target) = target
                    && self.target_key().as_deref() != Some(target.as_str())
                {
                    self.status = SELECTION_CHANGED.into();
                    return Action::None;
                }
                return match kind {
                    PromptKind::Benchmark => Action::Benchmark(input),
                    PromptKind::SetImage => {
                        if input.contains('=') {
                            Action::Mutate(Mutation::SetImage(input))
                        } else {
                            self.status = "set image: enter container=image".into();
                            Action::None
                        }
                    }
                    PromptKind::Label | PromptKind::Annotate => match input.split_once('=') {
                        Some((k, v)) if !k.trim().is_empty() => Action::Mutate(Mutation::Label {
                            key: k.trim().to_string(),
                            value: v.trim().to_string(),
                            annotate: kind == PromptKind::Annotate,
                        }),
                        _ => {
                            self.status = "enter key=value".into();
                            Action::None
                        }
                    },
                };
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if input.len() < 4096 => {
                input.push(c);
            }
            _ => {}
        }
        Action::None
    }

    pub(crate) fn match_plugin_or_hotkey(&mut self, key: KeyEvent) -> Option<Action> {
        let pressed = key_name(key);
        // An empty shortcut (missing shortCut in config) must not
        // match every non-char key (arrows/Enter/Esc).
        if pressed.is_empty() {
            return None;
        }
        if let Some(view) = self.custom_view().cloned() {
            for (jump_key, target) in &view.jumps {
                if !jump_key.is_empty() && key_binding_matches(jump_key, &pressed) {
                    let name = self
                        .target_obj()
                        .as_ref()
                        .map(|o| crate::resource::obj_name(o).to_string())
                        .unwrap_or_default();
                    let action = self.goto_command(target);
                    if !name.is_empty() {
                        self.filter = name;
                    }
                    return Some(action);
                }
            }
        }
        for (idx, plugin) in self.plugins.iter().enumerate() {
            if !plugin.shortcut.is_empty()
                && key_binding_matches(&plugin.shortcut, &pressed)
                && (plugin.scopes.is_empty()
                    || plugin.scopes.iter().any(|s| {
                        s == &self.def.gvr.resource
                            || s == "all"
                            || (s == "containers" && self.special == Some(SpecialView::Containers))
                    }))
            {
                if plugin.confirm || plugin.dangerous {
                    self.mode = Mode::ConfirmPlugin {
                        label: if plugin.dangerous {
                            format!("run DANGEROUS plugin {}?", plugin.name)
                        } else {
                            format!("run plugin {}?", plugin.name)
                        },
                        idx,
                        target: self.target_key().unwrap_or_default(),
                        plugin: (
                            plugin.name.clone(),
                            plugin.command.clone(),
                            plugin.args.clone(),
                        ),
                    };
                    return Some(Action::None);
                }
                return Some(Action::RunPlugin(idx));
            }
        }
        for hotkey in self.hotkeys.clone() {
            if !hotkey.key.is_empty() && key_binding_matches(&hotkey.key, &pressed) {
                return Some(self.goto_command(&hotkey.command));
            }
        }
        None
    }

    pub(crate) fn on_key_command(&mut self, key: KeyEvent) -> Action {
        if key.code != KeyCode::Tab {
            self.completion_state = None;
        }
        let Mode::Command { input } = &mut self.mode else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Table,
            KeyCode::Enter => {
                let input = input.clone();
                self.mode = Mode::Table;
                self.command_history_idx = None;
                if !input.trim().is_empty() && self.command_history.last() != Some(&input) {
                    self.command_history.push(input.clone());
                    if self.command_history.len() > 100 {
                        self.command_history.remove(0);
                    }
                }
                return self.goto_command(&input);
            }
            KeyCode::Up => {
                if !self.command_history.is_empty() {
                    let idx = match self.command_history_idx {
                        None => self.command_history.len() - 1,
                        Some(0) => 0,
                        Some(i) => i - 1,
                    };
                    self.command_history_idx = Some(idx);
                    *input = self.command_history[idx].clone();
                }
            }
            KeyCode::Down => {
                if let Some(idx) = self.command_history_idx {
                    if idx + 1 < self.command_history.len() {
                        self.command_history_idx = Some(idx + 1);
                        *input = self.command_history[idx + 1].clone();
                    } else {
                        self.command_history_idx = None;
                        input.clear();
                    }
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Tab => {
                // Cycle through completion candidates (k9s #4206).
                let words = command_words(&self.user_aliases);
                let (prefix, idx) = match &self.completion_state {
                    Some((prefix, idx)) => (prefix.clone(), *idx),
                    None => (input.clone(), 0),
                };
                let candidates: Vec<&String> =
                    words.iter().filter(|w| w.starts_with(&prefix)).collect();
                if !candidates.is_empty() {
                    let next = idx % candidates.len();
                    *input = candidates[next].clone();
                    self.completion_state = Some((prefix, next + 1));
                }
            }
            KeyCode::Char(c) => input.push(c),
            _ => {}
        }
        Action::None
    }

    pub(crate) fn on_key_filter(&mut self, key: KeyEvent) -> Action {
        let Mode::Filter { input } = &mut self.mode else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.mode = Mode::Table;
                self.clamp_selection();
            }
            KeyCode::Enter => {
                if let Err(e) = crate::resource::validate_filter(input) {
                    self.error = Some(e);
                    return Action::None;
                }
                self.error = None;
                self.filter = input.clone();
                self.mode = Mode::Table;
                self.selected = 0;
                self.clamp_selection();
            }
            KeyCode::Backspace => {
                input.pop();
                self.filter = input.clone();
                self.error = crate::resource::validate_filter(input).err();
                self.selected = 0;
                self.clamp_selection();
            }
            KeyCode::Char(c) => {
                if input.len() >= 4096 {
                    return Action::None;
                }
                input.push(c);
                self.filter = input.clone();
                self.error = crate::resource::validate_filter(input).err();
                self.selected = 0;
                self.clamp_selection();
            }
            _ => {}
        }
        Action::None
    }

    pub(crate) fn on_key_text(&mut self, key: KeyEvent) -> Action {
        if let Mode::Text {
            lines,
            scroll,
            search,
            searching,
            ..
        } = &mut self.mode
            && *searching
        {
            match key.code {
                KeyCode::Esc => {
                    *searching = false;
                    search.clear();
                }
                KeyCode::Enter => {
                    *searching = false;
                    if let Some(idx) = lines
                        .iter()
                        .position(|l| l.to_lowercase().contains(&search.to_lowercase()))
                    {
                        *scroll = idx;
                    }
                }
                KeyCode::Backspace => {
                    search.pop();
                }
                KeyCode::Char(c) => search.push(c),
                _ => {}
            }
            return Action::None;
        }
        if key.code == KeyCode::Char('/') {
            if let Mode::Text {
                search, searching, ..
            } = &mut self.mode
            {
                *searching = true;
                search.clear();
            }
            return Action::None;
        }
        if let Some(action) = self.on_key_text_n(key) {
            return action;
        }
        if let Some(action) = self.on_key_text_m(key) {
            return action;
        }
        if key.code == KeyCode::Char('Y')
            && let Mode::Text { lines, .. } = &self.mode
        {
            let text = lines.join("\n");
            self.status = "copied to clipboard".into();
            return Action::Copy(text);
        }
        if let Some(action) = self.on_key_text_x(key) {
            return action;
        }
        let Mode::Text { lines, scroll, .. } = &mut self.mode else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Table,
            KeyCode::Down | KeyCode::Char('j') => {
                if *scroll + 1 < lines.len() {
                    *scroll += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                *scroll = (*scroll + 20).min(lines.len().saturating_sub(1));
            }
            KeyCode::PageUp => *scroll = scroll.saturating_sub(20),
            KeyCode::Char('g') => *scroll = 0,
            KeyCode::Char('G') => *scroll = lines.len().saturating_sub(1),
            _ => {}
        }
        Action::None
    }

    fn on_key_text_n(&mut self, key: KeyEvent) -> Option<Action> {
        if matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N')) {
            if let Mode::Text {
                lines,
                scroll,
                search,
                ..
            } = &mut self.mode
                && !search.is_empty()
            {
                let needle = search.to_lowercase();
                let hits: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.to_lowercase().contains(&needle))
                    .map(|(i, _)| i)
                    .collect();
                let next = if key.code == KeyCode::Char('n') {
                    hits.iter().find(|&&i| i > *scroll).or(hits.first())
                } else {
                    hits.iter().rev().find(|&&i| i < *scroll).or(hits.last())
                };
                if let Some(idx) = next {
                    *scroll = *idx;
                }
            }
            return Some(Action::None);
        }
        None
    }

    fn on_key_text_m(&mut self, key: KeyEvent) -> Option<Action> {
        if key.code == KeyCode::Char('m') {
            if let Mode::Text {
                lines,
                source: Some(source),
                managed,
                ..
            } = &mut self.mode
            {
                *managed = !*managed;
                let obj = display_obj_kind(source, self.readonly, *managed, Some(&self.def.kind));
                let yaml = crate::yaml::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
                *lines = yaml.lines().map(|l| l.to_string()).collect();
                self.status = if *managed {
                    "managedFields shown (m to hide)".into()
                } else {
                    "managedFields hidden".into()
                };
            }
            return Some(Action::None);
        }
        None
    }

    fn on_key_text_x(&mut self, key: KeyEvent) -> Option<Action> {
        if key.code == KeyCode::Char('x') {
            if let Mode::Text {
                lines,
                source: Some(source),
                decoded,
                ..
            } = &mut self.mode
            {
                if !*decoded && self.readonly {
                    self.status = "read-only mode: secret decode disabled".into();
                    return Some(Action::None);
                }
                *decoded = !*decoded;
                let obj = if *decoded {
                    decode_secret_data(source)
                } else {
                    display_obj_kind(source, self.readonly, false, Some(&self.def.kind))
                };
                let yaml = crate::yaml::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
                *lines = yaml.lines().map(|l| l.to_string()).collect();
                self.status = if *decoded {
                    "secret data decoded (x to re-encode)".into()
                } else {
                    "secret data encoded".into()
                };
            }
            return Some(Action::None);
        }
        None
    }

    pub(crate) fn on_key_confirm(&mut self, key: KeyEvent) -> Action {
        // Delete dialog options (#153): p/tab cycles propagation
        // (Background/Foreground/Orphan/None), f toggles force
        // (grace 0). Only y/enter confirms, esc/n cancels.
        match key.code {
            KeyCode::Char('p') | KeyCode::Tab => {
                if let Mode::ConfirmDelete { propagation, .. } = &mut self.mode {
                    *propagation = propagation.next();
                }
                Action::None
            }
            KeyCode::Char('f') => {
                if let Mode::ConfirmDelete { force, .. } = &mut self.mode {
                    *force = !*force;
                }
                Action::None
            }
            KeyCode::Char('y') | KeyCode::Enter => {
                let (target, bulk, propagation, force) = match &self.mode {
                    Mode::ConfirmDelete {
                        target,
                        bulk,
                        propagation,
                        force,
                    } => (target.clone(), *bulk, *propagation, *force),
                    _ => (String::new(), false, Propagation::Background, false),
                };
                self.mode = Mode::Table;
                let current = if bulk {
                    self.marked_key()
                } else {
                    self.selected_obj().map(object_key).unwrap_or_default()
                };
                if current != target {
                    self.status = SELECTION_CHANGED.into();
                    Action::None
                } else if bulk {
                    Action::BulkDelete { propagation, force }
                } else {
                    Action::DeleteSelected { propagation, force }
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                self.mode = Mode::Table;
                self.status = "delete cancelled".into();
                Action::None
            }
            _ => Action::None,
        }
    }

    pub(crate) fn on_key_scale(&mut self, key: KeyEvent) -> Action {
        let Mode::Scale { input, target, .. } = &mut self.mode else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Table;
                // Drop the :workloads scale context so a later
                // scale cannot land on this workload by mistake.
                if self
                    .synthetic_context
                    .as_ref()
                    .is_some_and(|c| crate::types::WorkloadContext::parse(c).workload.is_some())
                {
                    self.synthetic_context = None;
                }
            }
            KeyCode::Enter => {
                let parsed: Result<i64, _> = input.parse();
                let target = target.clone();
                self.mode = Mode::Table;
                let current = match self.workload_target() {
                    Some((resource, namespace, name)) => {
                        Some(format!("workload:{resource}/{namespace}/{name}"))
                    }
                    None => self.target_key(),
                };
                if target.is_some() && target != current {
                    self.status = SELECTION_CHANGED.into();
                    if self
                        .synthetic_context
                        .as_ref()
                        .is_some_and(|c| crate::types::WorkloadContext::parse(c).workload.is_some())
                    {
                        self.synthetic_context = None;
                    }
                    return Action::None;
                }
                match parsed {
                    Ok(n) if n >= 0 => return Action::ScaleSelected(n),
                    _ => self.status = "scale: enter a non-negative number".into(),
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if c.is_ascii_digit() => input.push(c),
            _ => {}
        }
        Action::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::registry;
    use crossterm::event::{KeyEventKind, KeyEventState};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn command_prompt_typing_and_escape() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.on_key(key(KeyCode::Char(':')));
        for c in "svc".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        match &app.mode {
            Mode::Command { input } => assert_eq!(input, "svc"),
            other => panic!("expected command mode, got {other:?}"),
        }
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Table));
    }
}
