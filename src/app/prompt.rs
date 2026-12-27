// SPDX-License-Identifier: Apache-2.0
//! Prompt/command/filter/text/confirm/scale keys (split from app.rs, #87).

use super::*;

/// Initial value shown for a plugin input prompt (#155).
fn plugin_input_prefill(spec: &crate::config::PluginInput) -> String {
    if !spec.default.is_empty() {
        return spec.default.clone();
    }
    match spec.input_type.as_str() {
        "bool" => "false".into(),
        "dropdown" => spec.options.first().cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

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

    /// Does one `scopes:` entry name the current view? Plural,
    /// singular, kind, shortnames/aliases, user aliases, and
    /// GVR forms (`apps/v1/deployments`) all match (#155).
    fn scope_matches_one(&self, scope: &str) -> bool {
        let scope = scope.trim();
        if scope.eq_ignore_ascii_case("all") {
            return true;
        }
        if scope.eq_ignore_ascii_case("containers") {
            return self.special == Some(SpecialView::Containers);
        }
        let def = &self.def;
        let name_matches = |name: &str| {
            name.eq_ignore_ascii_case(&def.gvr.resource)
                || name.eq_ignore_ascii_case(&def.kind)
                || def.aliases.iter().any(|a| name.eq_ignore_ascii_case(a))
                || self.user_aliases.iter().any(|(alias, target)| {
                    alias.eq_ignore_ascii_case(name)
                        && (target.eq_ignore_ascii_case(&def.gvr.resource)
                            || target.eq_ignore_ascii_case(&def.kind)
                            || def.aliases.iter().any(|a| target.eq_ignore_ascii_case(a)))
                })
        };
        if let Some((gv, resource)) = scope.rsplit_once('/') {
            let (group, version) = match gv.rsplit_once('/') {
                Some((g, v)) => (g, v),
                None => ("", gv),
            };
            return name_matches(resource)
                && group.eq_ignore_ascii_case(&def.gvr.group)
                && version.eq_ignore_ascii_case(&def.gvr.version);
        }
        if let Some((resource, group)) = scope.split_once('.') {
            return name_matches(resource) && group.eq_ignore_ascii_case(&def.gvr.group);
        }
        name_matches(scope)
    }

    fn plugin_scope_matches(&self, plugin: &crate::config::Plugin) -> bool {
        // `!scope` excludes a view even under `all`.
        if plugin
            .scopes
            .iter()
            .filter_map(|s| s.trim().strip_prefix('!'))
            .any(|s| self.scope_matches_one(s))
        {
            return false;
        }
        plugin.scopes.is_empty()
            || plugin
                .scopes
                .iter()
                .filter(|s| !s.trim().starts_with('!'))
                .any(|s| self.scope_matches_one(s))
    }

    /// Built-in table keys a plugin/hotkey may only take with
    /// `override: true` (#155), in `key_name` pressed form.
    fn is_builtin_key(pressed: &str) -> bool {
        const BUILTIN: &[&str] = &[
            "Ctrl-C", "Ctrl-E", "Ctrl-G", "Ctrl-A", "Ctrl-D", "Ctrl-K", "Ctrl-N", "Ctrl-R",
            "Ctrl-S", ":", "/", "?", "[", "]", "-", "j", "k", "g", "Shift-G", "n", "0", "d",
            "Shift-Y", "y", "x", "e", "l", "p", "a", "s", "b", "f", "c", "Shift-D", "Shift-K", "t",
            "u", "1", "2", "3", "4", "5", "6", "7", "8", "9", "*", " ", "Shift-L", "Shift-A",
            "Shift-N", "Shift-P", "Shift-M", "i", "Shift-B", "r", "Shift-S", "Shift-R", "Shift-O",
            "q",
        ];
        BUILTIN.iter().any(|k| k.eq_ignore_ascii_case(pressed))
    }

    /// Start a plugin: inputs first, then confirm, then run.
    /// Read-only blocks only `dangerous: true` (#155).
    fn start_plugin(&mut self, idx: usize, inputs: Vec<(String, String)>) -> Action {
        let Some(plugin) = self.plugins.get(idx).cloned() else {
            return Action::None;
        };
        if self.readonly && plugin.dangerous {
            self.status = format!("read-only mode: dangerous plugin {} disabled", plugin.name);
            return Action::None;
        }
        let identity = (
            plugin.name.clone(),
            plugin.command.clone(),
            plugin.args.clone(),
        );
        if inputs.is_empty() && !plugin.inputs.is_empty() {
            let first = &plugin.inputs[0];
            self.mode = Mode::PluginInputs {
                idx,
                target: self.target_key().unwrap_or_default(),
                plugin: identity,
                values: Vec::new(),
                current: 0,
                input: plugin_input_prefill(first),
            };
            return Action::None;
        }
        if plugin.confirm || plugin.dangerous {
            self.mode = Mode::ConfirmPlugin {
                label: if plugin.dangerous {
                    format!("run DANGEROUS plugin {}?", plugin.name)
                } else {
                    format!("run plugin {}?", plugin.name)
                },
                idx,
                target: self.target_key().unwrap_or_default(),
                plugin: identity,
                inputs,
            };
            return Action::None;
        }
        Action::RunPlugin { idx, inputs }
    }

    pub(crate) fn on_key_plugin_inputs(&mut self, key: KeyEvent) -> Action {
        let Mode::PluginInputs {
            idx,
            target,
            plugin: identity,
            values,
            current,
            input,
        } = &mut self.mode
        else {
            return Action::None;
        };
        let idx = *idx;
        let Some(plugin) = self.plugins.get(idx).cloned() else {
            self.mode = Mode::Table;
            return Action::None;
        };
        let Some(spec) = plugin.inputs.get(*current).cloned() else {
            self.mode = Mode::Table;
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Table;
                self.status = "plugin cancelled".into();
            }
            KeyCode::Tab | KeyCode::Down | KeyCode::Up => {
                let dir = if key.code == KeyCode::Up { -1 } else { 1 };
                if spec.input_type == "bool" {
                    *input = if input.eq_ignore_ascii_case("true") {
                        "false".into()
                    } else {
                        "true".into()
                    };
                } else if spec.input_type == "dropdown" && !spec.options.is_empty() {
                    let pos = spec.options.iter().position(|o| o == input).unwrap_or(0);
                    let next = (pos as i64 + dir).rem_euclid(spec.options.len() as i64);
                    *input = spec.options[next as usize].clone();
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Enter => {
                let value = input.trim().to_string();
                let valid = match spec.input_type.as_str() {
                    "number" => {
                        value.is_empty() && !spec.required
                            || value.parse::<f64>().is_ok_and(|n| n.is_finite())
                    }
                    "bool" => matches!(
                        value.to_ascii_lowercase().as_str(),
                        "true" | "false" | "yes" | "no" | "1" | "0"
                    ),
                    "dropdown" => {
                        spec.options.is_empty() || spec.options.iter().any(|o| o == &value)
                    }
                    _ => !spec.required || !value.is_empty(),
                };
                if !valid {
                    self.status = format!("{}: invalid {} value", spec.label, spec.input_type);
                    return Action::None;
                }
                let value = if spec.input_type == "bool" {
                    matches!(value.to_ascii_lowercase().as_str(), "true" | "yes" | "1").to_string()
                } else {
                    value
                };
                values.push((spec.name.clone(), value));
                *current += 1;
                if let Some(next) = plugin.inputs.get(*current) {
                    *input = plugin_input_prefill(next);
                } else {
                    let values = std::mem::take(values);
                    let target = target.clone();
                    let identity = identity.clone();
                    self.mode = Mode::Table;
                    let current_identity = self
                        .plugins
                        .get(idx)
                        .map(|p| (p.name.clone(), p.command.clone(), p.args.clone()));
                    if self.target_key().unwrap_or_default() != target {
                        self.status = SELECTION_CHANGED.into();
                        return Action::None;
                    }
                    if current_identity.as_ref() != Some(&identity) {
                        self.status = "cancelled: plugin changed".into();
                        return Action::None;
                    }
                    // Inputs collected: confirm (if any), then run.
                    let plugin = self.plugins[idx].clone();
                    if plugin.confirm || plugin.dangerous {
                        self.mode = Mode::ConfirmPlugin {
                            label: if plugin.dangerous {
                                format!("run DANGEROUS plugin {}?", plugin.name)
                            } else {
                                format!("run plugin {}?", plugin.name)
                            },
                            idx,
                            target,
                            plugin: identity,
                            inputs: values,
                        };
                        return Action::None;
                    }
                    return Action::RunPlugin {
                        idx,
                        inputs: values,
                    };
                }
            }
            KeyCode::Char(c) => {
                if spec.input_type == "bool" {
                    match c {
                        ' ' | 'y' | 'Y' | 't' | 'T' => *input = "true".into(),
                        'n' | 'N' | 'f' | 'F' => *input = "false".into(),
                        _ => {}
                    }
                } else if input.len() < 4096 {
                    input.push(c);
                }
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
        let builtin = Self::is_builtin_key(&pressed);
        for (idx, plugin) in self.plugins.clone().iter().enumerate() {
            if !plugin.shortcut.is_empty()
                && key_binding_matches(&plugin.shortcut, &pressed)
                && self.plugin_scope_matches(plugin)
                && (plugin.override_ || !builtin)
            {
                return Some(self.start_plugin(idx, Vec::new()));
            }
        }
        for hotkey in self.hotkeys.clone() {
            if !hotkey.key.is_empty()
                && key_binding_matches(&hotkey.key, &pressed)
                && (hotkey.override_ || !builtin)
            {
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
