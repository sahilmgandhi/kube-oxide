// SPDX-License-Identifier: Apache-2.0
//! Prompt/command/filter/text/confirm/scale keys (split from app.rs, #87).

use super::*;

impl App {
    pub(crate) fn on_key_prompt(&mut self, key: KeyEvent) -> Action {
        let Mode::Prompt { input, kind, .. } = &mut self.mode else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Table,
            KeyCode::Enter => {
                let input = input.clone();
                let kind = *kind;
                self.mode = Mode::Table;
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
            KeyCode::Char(c) => input.push(c),
            _ => {}
        }
        Action::None
    }

    pub(crate) fn match_plugin_or_hotkey(&mut self, key: KeyEvent) -> Option<Action> {
        let pressed = key_name(key);
        if let Some(view) = self.custom_view().cloned() {
            for (jump_key, target) in &view.jumps {
                if jump_key.eq_ignore_ascii_case(&pressed) {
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
            if plugin.shortcut.eq_ignore_ascii_case(&pressed)
                && (plugin.scopes.is_empty()
                    || plugin.scopes.iter().any(|s| {
                        s == &self.def.gvr.resource
                            || s == "all"
                            || (s == "containers" && self.special == Some(SpecialView::Containers))
                    }))
            {
                if plugin.confirm {
                    self.mode = Mode::ConfirmPlugin {
                        label: format!("run plugin {}?", plugin.name),
                        idx,
                    };
                    return Some(Action::None);
                }
                return Some(Action::RunPlugin(idx));
            }
        }
        for hotkey in self.hotkeys.clone() {
            if hotkey.key.eq_ignore_ascii_case(&pressed) {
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
                self.clamp_selection();
            }
            KeyCode::Char(c) => {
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
            return Action::None;
        }
        if key.code == KeyCode::Char('m') {
            if let Mode::Text {
                lines,
                source: Some(source),
                managed,
                ..
            } = &mut self.mode
            {
                *managed = !*managed;
                let obj = if *managed {
                    (**source).clone()
                } else {
                    clean_for_display(source)
                };
                let yaml = crate::yaml::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
                *lines = yaml.lines().map(|l| l.to_string()).collect();
                self.status = if *managed {
                    "managedFields shown (m to hide)".into()
                } else {
                    "managedFields hidden".into()
                };
            }
            return Action::None;
        }
        if key.code == KeyCode::Char('Y')
            && let Mode::Text { lines, .. } = &self.mode
        {
            let text = lines.join("\n");
            self.status = "copied to clipboard".into();
            return Action::Copy(text);
        }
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
                    return Action::None;
                }
                *decoded = !*decoded;
                let obj = if *decoded {
                    decode_secret_data(source)
                } else {
                    clean_for_display(source)
                };
                let yaml = crate::yaml::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
                *lines = yaml.lines().map(|l| l.to_string()).collect();
                self.status = if *decoded {
                    "secret data decoded (x to re-encode)".into()
                } else {
                    "secret data encoded".into()
                };
            }
            return Action::None;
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

    pub(crate) fn on_key_confirm(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                self.mode = Mode::Table;
                Action::DeleteSelected
            }
            _ => {
                self.mode = Mode::Table;
                self.status = "delete cancelled".into();
                Action::None
            }
        }
    }

    pub(crate) fn on_key_scale(&mut self, key: KeyEvent) -> Action {
        let Mode::Scale { input, .. } = &mut self.mode else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Table,
            KeyCode::Enter => {
                let parsed: Result<i64, _> = input.parse();
                self.mode = Mode::Table;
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
