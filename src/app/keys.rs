// SPDX-License-Identifier: Apache-2.0
//! Table-mode key handling (split from app.rs, #87).

use super::*;

impl App {
    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        if self.splash {
            self.splash = false;
            return Action::None;
        }
        if self.no_exit_on_ctrl_c
            && key.code == KeyCode::Char('c')
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.status = "noExitOnCtrlC: use :quit to exit".into();
            return Action::None;
        }
        let key = self.on_key_remap(key);
        if let Some(action) = self.on_key_ctrl(key) {
            return action;
        }
        if let Some(action) = self.on_key_mode(key) {
            return action;
        }
        // Plugins/hotkeys first: `override: true` takes even
        // built-in Ctrl keys; without it built-ins win (#155).
        if let Some(action) = self.match_plugin_or_hotkey(key) {
            return action;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if ctrl => return Action::Quit,
            KeyCode::Char('e') if ctrl => {
                self.headless = !self.headless;
                return Action::None;
            }
            KeyCode::Char('g') if ctrl => {
                self.crumbsless = !self.crumbsless;
                return Action::None;
            }
            KeyCode::Char('a') if ctrl => return self.goto_special(SpecialView::Aliases),
            KeyCode::Char('d') if ctrl => {
                if self.special == Some(SpecialView::PortForwards) {
                    return Action::StopForward;
                }
                // Graceful delete dialog (propagation/force
                // options), bulk when rows are marked (#153).
                return self.request_delete();
            }
            KeyCode::Char('k') if ctrl => {
                // Upstream Ctrl-k: immediate force-kill (grace 0)
                // on pods, single or marked (#153).
                if self.def.gvr.resource != "pods" || self.special.is_some() {
                    self.status = "kill (ctrl-k) works on pods".into();
                    return Action::None;
                }
                if self.readonly {
                    self.status = "read-only mode: kill disabled".into();
                    return Action::None;
                }
                if !self.marked.is_empty() {
                    return Action::BulkKill;
                }
                if self.selected_obj().is_some() {
                    return Action::Mutate(Mutation::Kill);
                }
                return Action::None;
            }
            KeyCode::Char('n') if ctrl => return Action::PickNamespace,
            KeyCode::Char('r') if ctrl => {
                // Ctrl-r is read-only Refresh on every view (#153)
                return Action::Load;
            }
            KeyCode::Char('s') if ctrl => return Action::ScreenDump,
            _ => {}
        }
        if let Some(action) = self.on_key_table1(key, ctrl) {
            return action;
        }
        if let Some(action) = self.on_key_table2(key, ctrl) {
            return action;
        }
        Action::None
    }

    fn on_key_ctrl(&mut self, key: KeyEvent) -> Option<Action> {
        // Ctrl-s saves logs (upstream); plain s is AutoScroll (#156).
        if key.code == KeyCode::Char('s')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(self.mode, Mode::Logs { .. })
        {
            return Some(Action::SaveLogs);
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Some(Action::Quit);
        }
        // ctrl-u/ctrl-d half-page scroll in text/logs (k9s #4241).
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('u') | KeyCode::Char('d'))
        {
            let down = key.code == KeyCode::Char('d');
            match &mut self.mode {
                Mode::Text { lines, scroll, .. } | Mode::Logs { lines, scroll, .. } => {
                    if down {
                        *scroll = (*scroll + 20).min(lines.len().saturating_sub(1));
                    } else {
                        *scroll = scroll.saturating_sub(20);
                    }
                    return Some(Action::None);
                }
                _ => {}
            }
        }
        // ctrl-u clears any text input (command/filter/prompt/scale/pf).
        if key.code == KeyCode::Char('u') && key.modifiers.contains(KeyModifiers::CONTROL) {
            match &mut self.mode {
                Mode::Command { input }
                | Mode::Filter { input }
                | Mode::Scale { input, .. }
                | Mode::PortForward { input, .. }
                | Mode::Prompt { input, .. }
                | Mode::PluginInputs { input, .. } => {
                    input.clear();
                    if matches!(self.mode, Mode::Filter { .. }) {
                        self.filter.clear();
                        self.clamp_selection();
                    }
                    return Some(Action::None);
                }
                _ => {}
            }
        }
        // Ctrl/Alt/Super+letter is not the plain letter: it must
        // not confirm dialogs, insert into inputs, or trigger
        // text/log actions. (Explicit ctrl combos above and in
        // table mode are handled separately.)
        if matches!(key.code, KeyCode::Char(_))
            && key.modifiers.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SUPER
                    | KeyModifiers::META,
            )
            && !matches!(self.mode, Mode::Table)
        {
            return Some(Action::None);
        }
        None
    }

    fn on_key_mode(&mut self, key: KeyEvent) -> Option<Action> {
        match &self.mode {
            Mode::Command { .. } => return Some(self.on_key_command(key)),
            Mode::Filter { .. } => return Some(self.on_key_filter(key)),
            Mode::Text { .. } => return Some(self.on_key_text(key)),
            Mode::Logs { .. } => return Some(self.on_key_logs(key)),
            Mode::Picker { .. } => return Some(self.on_key_picker(key)),
            Mode::ConfirmDelete { .. } => return Some(self.on_key_confirm(key)),
            Mode::ConfirmAction { .. } => return Some(self.on_key_confirm_action(key)),
            Mode::ConfirmPlugin { .. } => return Some(self.on_key_confirm_plugin(key)),
            Mode::PluginInputs { .. } => return Some(self.on_key_plugin_inputs(key)),
            Mode::ConfirmNodeShell { node, .. } => {
                let node = node.clone();
                self.mode = Mode::Table;
                return Some(match key.code {
                    KeyCode::Char('y') | KeyCode::Enter => {
                        if self.selected_obj().map(obj_name) == Some(node.as_str()) {
                            Action::NodeShell
                        } else {
                            self.status = SELECTION_CHANGED.into();
                            Action::None
                        }
                    }
                    _ => {
                        self.status = "cancelled".into();
                        Action::None
                    }
                });
            }
            Mode::Scale { .. } => return Some(self.on_key_scale(key)),
            Mode::PortForward { .. } => return Some(self.on_key_port_forward(key)),
            Mode::Prompt { .. } => return Some(self.on_key_prompt(key)),
            Mode::Table => {}
        }
        None
    }

    fn on_key_remap(&self, key: KeyEvent) -> KeyEvent {
        // Keybinding overrides: pressed key -> canonical key.
        // Not inside text inputs, where a remapped letter must
        // still be typeable, and never for an empty binding
        // (which would match every non-char key: arrows, Enter).
        let pressed = key_name(key);
        let in_input = matches!(
            self.mode,
            Mode::Command { .. }
                | Mode::Filter { .. }
                | Mode::Scale { .. }
                | Mode::PortForward { .. }
                | Mode::Prompt { .. }
                | Mode::PluginInputs { .. }
                | Mode::Text {
                    searching: true,
                    ..
                }
                | Mode::Logs {
                    searching: true,
                    ..
                }
        );

        if in_input || pressed.is_empty() {
            key
        } else {
            match self
                .keybindings
                .iter()
                .find(|(from, _)| !from.is_empty() && key_binding_matches(from, &pressed))
            {
                Some((_, to)) => parse_key_name(to).unwrap_or(key),
                None => key,
            }
        }
    }

    pub(crate) fn on_key_table1(&mut self, key: KeyEvent, _ctrl: bool) -> Option<Action> {
        if matches!(key.code, KeyCode::Char(_))
            && key.modifiers.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SUPER
                    | KeyModifiers::META,
            )
        {
            return None;
        }
        if let Some(action) = self.on_key_table1_a(key) {
            return Some(action);
        }
        if let Some(action) = self.on_key_table1_b(key) {
            return Some(action);
        }
        if let Some(action) = self.on_key_table1_c(key) {
            return Some(action);
        }
        None
    }

    fn on_key_table1_a(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char(':') => {
                self.mode = Mode::Command {
                    input: String::new(),
                };
            }
            KeyCode::Char('/') => {
                // Fresh filter each time; /<Enter> clears the old one.
                self.mode = Mode::Filter {
                    input: String::new(),
                };
            }
            KeyCode::Char('?') => return Some(self.goto_special(SpecialView::Help)),
            KeyCode::Esc => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.clamp_selection();
                } else {
                    return Some(self.go_back());
                }
            }
            KeyCode::Char('[') => return Some(self.go_back()),
            KeyCode::Char(']') => return Some(self.go_forward()),
            KeyCode::Char('-') => return Some(self.go_back()),
            KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                let count = self.visible_count();
                if count > 0 {
                    self.selected = (self.selected + 20).min(count - 1);
                }
            }
            KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.selected = self.selected.saturating_sub(20);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let count = self.visible_count();
                if count > 0 && self.selected + 1 < count {
                    self.selected += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::PageDown => {
                let count = self.visible_count();
                if count > 0 {
                    self.selected = (self.selected + 20).min(count - 1);
                }
            }
            KeyCode::PageUp => {
                self.selected = self.selected.saturating_sub(20);
            }
            KeyCode::Right if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Some(Action::CycleContext(1));
            }
            KeyCode::Left if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Some(Action::CycleContext(-1));
            }
            KeyCode::Char('g') => self.selected = 0,
            KeyCode::Char('G') => {
                let count = self.visible_count();
                if count > 0 {
                    self.selected = count - 1;
                }
            }
            KeyCode::Char('n') => {
                // Upstream n copies the selected namespace;
                // the picker moved to ctrl-n (#153).
                if let Some(obj) = self.target_obj() {
                    let ns = obj_namespace(&obj);
                    if !ns.is_empty() {
                        self.status = format!("copied namespace {ns}");
                        return Some(Action::Copy(ns.to_string()));
                    }
                }
                self.status = "no namespace on selected row (ctrl-n picks)".into();
            }
            KeyCode::Char('0') => {
                // RBAC-gated at dispatch (#153): a namespace-
                // scoped user must not flip into cluster-wide
                // lists that only 403.
                return Some(Action::AllNamespaces);
            }
            KeyCode::Enter => return Some(self.on_enter()),
            KeyCode::Char('d') => {
                if self.selected_obj().is_some() || self.synthetic_context.is_some() {
                    return Some(Action::DescribeEvents);
                }
            }
            _ => return None,
        }
        Some(Action::None)
    }

    fn on_key_table1_b(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('Y') => {
                if let Some(obj) = self.target_obj() {
                    let ns = obj_namespace(&obj);
                    let text = if ns.is_empty() {
                        obj_name(&obj).to_string()
                    } else {
                        format!("{ns}/{}", obj_name(&obj))
                    };
                    self.status = format!("copied {text}");
                    return Some(Action::Copy(text));
                }
            }
            KeyCode::Char('y') => self.show_yaml(),
            KeyCode::Char('x') if self.def.gvr.resource == "secrets" => {
                if self.readonly {
                    self.status = "read-only mode: secret decode disabled".into();
                } else if let Some(obj) = self.selected_obj().cloned() {
                    let decoded = decode_secret_data(&obj);
                    let yaml =
                        crate::yaml::to_string(&decoded).unwrap_or_else(|_| format!("{decoded:#}"));
                    self.mode = Mode::Text {
                        title: format!(
                            "Secret {}/{} (decoded)",
                            obj_namespace(&obj),
                            obj_name(&obj)
                        ),
                        lines: yaml.lines().map(|l| l.to_string()).collect(),
                        scroll: 0,
                        source: Some(Box::new(obj)),
                        decoded: true,
                        search: String::new(),
                        searching: false,
                        managed: false,
                    };
                    self.status = "secret data decoded (x to re-encode)".into();
                }
            }
            KeyCode::Char('e') => {
                if self.readonly {
                    self.status = "read-only mode: edit disabled".into();
                } else if self.selected_obj().is_some() {
                    return Some(Action::EditSelected);
                }
            }
            KeyCode::Char('l') => {
                if let Some((_, namespace, name)) = self.workload_target() {
                    self.scope = Scope::Namespace(namespace);
                    if let Some(resolved) = resolve("pods", &self.user_aliases) {
                        let action = self.goto(resolved);
                        self.filter = name;
                        return Some(action);
                    }
                }
                if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    return Some(self.pick_container(PickerPurpose::Logs));
                }
                self.status = "logs are available on pods".into();
            }
            KeyCode::Char('p') => {
                if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    return Some(self.pick_container(PickerPurpose::PreviousLogs));
                }
            }
            KeyCode::Char('a') => {
                if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    if self.readonly {
                        self.status = "read-only mode: attach disabled".into();
                    } else {
                        return Some(self.pick_container(PickerPurpose::Attach));
                    }
                }
            }
            _ => return None,
        }
        Some(Action::None)
    }

    fn on_key_table1_c(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('s') => {
                if self.def.gvr.resource == "cronjobs" && self.selected_obj().is_some() {
                    // Upstream cronjob s = suspend/resume (#153).
                    return Some(self.confirm_mutation(Mutation::ToggleSuspendCronJob));
                }
                if let Some((resource, namespace, name)) = self.workload_target() {
                    if self.readonly {
                        self.status = "read-only mode: scale disabled".into();
                    } else if matches!(
                        resource.as_str(),
                        "deployments" | "statefulsets" | "replicasets"
                    ) {
                        let scale_target = format!("workload:{resource}/{namespace}/{name}");
                        self.synthetic_context = Some(serde_json::json!({
                            "workload": {"resource": resource, "namespace": namespace, "name": name}
                        }));
                        let current = self
                            .synthetic
                            .as_ref()
                            .and_then(|(_, rows)| rows.get(self.selected))
                            .and_then(|row| row.get(3))
                            .and_then(|ready| ready.split('/').next())
                            .unwrap_or("")
                            .to_string();
                        self.mode = Mode::Scale {
                            input: String::new(),
                            current,
                            target: Some(scale_target),
                        };
                    } else {
                        self.status = "scale works on deployments/statefulsets/replicasets".into();
                    }
                } else if matches!(
                    self.def.gvr.resource.as_str(),
                    "deployments" | "statefulsets" | "replicasets"
                ) && self.selected_obj().is_some()
                {
                    if self.readonly {
                        self.status = "read-only mode: scale disabled".into();
                    } else {
                        let current = self
                            .selected_obj()
                            .and_then(|o| crate::types::Deployment::parse(o).spec.replicas)
                            .filter(|n| *n >= 0)
                            .map(|n| n.to_string())
                            .unwrap_or_default();
                        self.mode = Mode::Scale {
                            input: String::new(),
                            current,
                            target: self.target_key(),
                        };
                    }
                } else if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    if self.readonly {
                        self.status = "read-only mode: shell disabled".into();
                    } else {
                        return Some(self.pick_container(PickerPurpose::Shell));
                    }
                } else if self.def.gvr.resource == "nodes" && self.selected_obj().is_some() {
                    if !self.node_shell {
                        self.status = "node shell disabled (featureGates.nodeShell: false)".into();
                    } else if self.readonly {
                        self.status = "read-only mode: node shell disabled".into();
                    } else {
                        // Privileged host pod: confirm first.
                        let node = self
                            .selected_obj()
                            .map(|o| obj_name(o).to_string())
                            .unwrap_or_default();
                        self.mode = Mode::ConfirmNodeShell {
                            label: format!(
                                "Start PRIVILEGED node shell pod on {node}? (host network/PID, host / mounted)"
                            ),
                            node,
                        };
                    }
                } else {
                    self.status =
                        "scale works on deployments/statefulsets/replicasets; shell works on pods"
                            .into();
                }
            }
            _ => return None,
        }
        Some(Action::None)
    }

    pub(crate) fn on_key_table2(&mut self, key: KeyEvent, _ctrl: bool) -> Option<Action> {
        if matches!(key.code, KeyCode::Char(_))
            && key.modifiers.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SUPER
                    | KeyModifiers::META,
            )
        {
            return None;
        }
        if let Some(action) = self.on_key_table2_a(key) {
            return Some(action);
        }
        if let Some(action) = self.on_key_table2_b(key) {
            return Some(action);
        }
        if let Some(action) = self.on_key_table2_c(key) {
            return Some(action);
        }
        None
    }

    fn on_key_table2_a(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('b') => {
                if self.readonly && self.def.gvr.resource == "services" {
                    // Reject before opening the prompt (#124).
                    self.status = "read-only mode: benchmark disabled".into();
                } else if self.def.gvr.resource == "services" && self.selected_obj().is_some() {
                    let obj = self.selected_obj().cloned().unwrap();
                    let port = crate::types::Service::parse(&obj)
                        .spec
                        .ports
                        .as_ref()
                        .and_then(|ports| ports.first())
                        .and_then(|p| p.port)
                        .filter(|p| (1..=65535).contains(p))
                        .unwrap_or(80);
                    self.mode = Mode::Prompt {
                        label: "Benchmark URL".into(),
                        input: format!(
                            "http://{}.{}.svc:{port}/",
                            obj_name(&obj),
                            obj_namespace(&obj)
                        ),
                        kind: PromptKind::Benchmark,
                        target: None,
                    };
                } else {
                    self.status = "benchmark (b) works on services".into();
                }
            }
            KeyCode::Char('f') => {
                if matches!(self.def.gvr.resource.as_str(), "pods" | "services")
                    && self.selected_obj().is_some()
                {
                    if self.readonly {
                        self.status = "read-only mode: port-forward disabled".into();
                    } else if let Some((local, remote, true)) = self.annotation_forward() {
                        return Some(Action::PortForward { local, remote });
                    } else {
                        let hint = match self.annotation_forward() {
                            Some((local, remote, false)) => format!("{local}:{remote}"),
                            _ => {
                                let port = self.default_forward_port();
                                format!("{port}:{port}")
                            }
                        };
                        self.mode = Mode::PortForward {
                            input: String::new(),
                            hint,
                            target: self.target_key(),
                        };
                    }
                } else {
                    self.status = "port-forward works on pods and services".into();
                }
            }
            KeyCode::Char('c') => {
                if self.def.gvr.resource == "nodes" {
                    let unschedulable = self
                        .selected_obj()
                        .map(|o| crate::types::Node::parse(o).spec.unschedulable)
                        .unwrap_or(false);
                    return Some(self.confirm_mutation(Mutation::Cordon(!unschedulable)));
                }
                self.status = "cordon works on nodes".into();
            }
            KeyCode::Char('D') => {
                if self.def.gvr.resource == "nodes" {
                    return Some(self.confirm_mutation(Mutation::Drain));
                }
                self.status = "drain works on nodes".into();
            }
            KeyCode::Char('K') => return Some(self.confirm_mutation(Mutation::Kill)),
            KeyCode::Char('t') => match self.def.gvr.resource.as_str() {
                "cronjobs" => return Some(self.confirm_mutation(Mutation::TriggerCronJob)),
                "jobs" => return Some(self.confirm_mutation(Mutation::RerunJob)),
                _ => self.status = "t triggers cronjobs / reruns jobs".into(),
            },
            KeyCode::Char('u') => {
                if self.def.gvr.resource == "nodes" {
                    return Some(self.confirm_mutation(Mutation::Cordon(false)));
                }
                if self.def.gvr.resource == "cronjobs" {
                    return Some(self.confirm_mutation(Mutation::ToggleSuspendCronJob));
                }
                self.status = "u uncords nodes / suspends cronjobs".into();
            }
            _ => return None,
        }
        Some(Action::None)
    }

    fn on_key_table2_b(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char(c @ '1'..='9') => {
                let idx = c as usize - '1' as usize;
                // Upstream persists "all" in favorites but skips
                // it when binding 1-9 (#152).
                let favorites: Vec<&String> = self
                    .favorite_namespaces
                    .iter()
                    .filter(|ns| !crate::config::is_all_namespaces(ns))
                    .collect();
                if let Some(ns) = favorites.get(idx).map(|ns| (*ns).clone()) {
                    self.scope = Scope::Namespace(ns.clone());
                    self.status = format!("namespace: {ns}");
                    return Some(Action::Load);
                }
                self.status =
                    "no favorite namespaces configured (k9s config favoriteNamespaces)".into();
            }
            KeyCode::Char('*') => {
                // Mark/unmark all visible rows (k9s #4247 select-all).
                let visible: Vec<String> = self
                    .visible_indices()
                    .iter()
                    .map(|&i| object_key(&self.rows[i]))
                    .collect();
                if visible.iter().all(|k| self.marked.contains(k)) && !visible.is_empty() {
                    for k in &visible {
                        self.marked.remove(k);
                    }
                } else {
                    for k in visible {
                        self.marked.insert(k);
                    }
                }
                self.status = format!("{} marked", self.marked.len());
            }
            KeyCode::Char(' ') => {
                if let Some(obj) = self.selected_obj().cloned() {
                    let key = object_key(&obj);
                    if !self.marked.remove(&key) {
                        self.marked.insert(key);
                    }
                    self.status = format!("{} marked", self.marked.len());
                    let count = self.visible_count();
                    if count > 0 && self.selected + 1 < count {
                        self.selected += 1;
                    }
                }
            }
            KeyCode::Char('L') => {
                if self.readonly {
                    self.status = "read-only mode: label disabled".into();
                } else if self.target_obj().is_some() {
                    self.mode = Mode::Prompt {
                        label: "Label key=value".into(),
                        input: String::new(),
                        kind: PromptKind::Label,
                        target: self.target_key(),
                    };
                }
            }
            KeyCode::Char('A') => self.sort_by_column("AGE"),
            KeyCode::Char('N') => self.sort_by_column("NAME"),
            KeyCode::Char('P') => self.sort_by_column("NAMESPACE"),
            KeyCode::Char('M') => {
                if self.readonly {
                    self.status = "read-only mode: annotate disabled".into();
                } else if self.target_obj().is_some() {
                    self.mode = Mode::Prompt {
                        label: "Annotate key=value".into(),
                        input: String::new(),
                        kind: PromptKind::Annotate,
                        target: self.target_key(),
                    };
                }
            }
            _ => return None,
        }
        Some(Action::None)
    }

    fn on_key_table2_c(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('i') => {
                if self.readonly {
                    self.status = "read-only mode: set image disabled".into();
                } else if matches!(
                    self.def.gvr.resource.as_str(),
                    "deployments" | "statefulsets" | "daemonsets"
                ) && self.target_obj().is_some()
                    && !self.readonly
                {
                    self.mode = Mode::Prompt {
                        label: "Set image container=image".into(),
                        input: String::new(),
                        kind: PromptKind::SetImage,
                        target: self.target_key(),
                    };
                } else {
                    self.status = "set image works on deployments/statefulsets/daemonsets".into();
                }
            }
            KeyCode::Char('B') => {
                if matches!(
                    self.special,
                    Some(SpecialView::Helm) | Some(SpecialView::HelmHistory)
                ) {
                    if self.readonly {
                        self.status = "read-only mode: helm rollback disabled".into();
                        return Some(Action::None);
                    }
                    return Some(Action::HelmRollback);
                }
                if self.def.gvr.resource == "deployments" {
                    return Some(self.confirm_mutation(Mutation::Rollback));
                }
                self.status = "rollback works on deployments".into();
            }
            KeyCode::Char('r') => {
                // r restarts restartable workloads / drains nodes,
                // always behind a confirmation; elsewhere it is
                // refresh like ctrl-r (#153).
                if self.workload_target().is_some()
                    || matches!(
                        self.def.gvr.resource.as_str(),
                        "deployments" | "statefulsets" | "daemonsets"
                    ) && self.selected_obj().is_some()
                {
                    return Some(self.confirm_mutation(Mutation::Restart));
                }
                if self.def.gvr.resource == "nodes" && self.selected_obj().is_some() {
                    return Some(self.confirm_mutation(Mutation::Drain));
                }
                return Some(Action::Load);
            }
            KeyCode::Char('W') => {
                self.wide_columns = !self.wide_columns;
                self.status = format!(
                    "wide columns: {}",
                    if self.wide_columns { "on" } else { "off" }
                );
            }
            KeyCode::Char('S') => self.sort_by_column("STATUS"),
            KeyCode::Char('R') => self.sort_by_column("READY"),
            KeyCode::Char('O') => {
                // Sort by the selected (current sort) column;
                // repeat toggles direction (#153).
                match self.sort_col {
                    Some(_) => {
                        self.sort_reverse = !self.sort_reverse;
                        let col = self
                            .columns()
                            .get(self.sort_col.unwrap())
                            .cloned()
                            .unwrap_or_default();
                        self.status = format!(
                            "sort: {col}{}",
                            if self.sort_reverse { " (desc)" } else { "" }
                        );
                    }
                    None => self.sort_by_column("NAME"),
                }
            }
            _ => return None,
        }
        Some(Action::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::registry;
    use crossterm::event::{KeyEventKind, KeyEventState};
    use serde_json::json;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn vim_navigation_keys() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(
            (0..3)
                .map(|i| json!({"metadata": {"name": format!("p{i}"), "namespace": "default"}}))
                .collect(),
        );
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.selected, 1);
        app.on_key(key(KeyCode::Char('k')));
        assert_eq!(app.selected, 0);
        app.on_key(key(KeyCode::Char('G')));
        assert_eq!(app.selected, 2);
    }
    fn app_for(resource: &str) -> App {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == resource)
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(vec![
            json!({"metadata": {"name": "b", "namespace": "default"}}),
            json!({"metadata": {"name": "a", "namespace": "prod"}}),
        ]);
        app
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn issue_153_mutation_keys_confirm_first() {
        // r on a restartable workload confirms Restart; ctrl-r refreshes.
        let mut app = app_for("deployments");
        assert_eq!(app.on_key(ctrl('r')), Action::Load);
        assert_eq!(app.on_key(key(KeyCode::Char('r'))), Action::None);
        assert!(matches!(
            app.mode,
            Mode::ConfirmAction {
                mutation: Mutation::Restart,
                ..
            }
        ));
        assert_eq!(
            app.on_key(key(KeyCode::Char('y'))),
            Action::Mutate(Mutation::Restart)
        );
        // Node c/u/r confirm cordon/uncordon/drain.
        for (k, mutation) in [
            ('c', Mutation::Cordon(true)),
            ('u', Mutation::Cordon(false)),
            ('r', Mutation::Drain),
        ] {
            let mut app = app_for("nodes");
            assert_eq!(app.on_key(key(KeyCode::Char(k))), Action::None, "{k}");
            assert!(
                matches!(&app.mode, Mode::ConfirmAction { mutation: m, .. } if *m == mutation),
                "{k}: {:?}",
                app.mode
            );
        }
        // CronJob t/s/u confirm; Job t confirms rerun.
        for (resource, k, mutation) in [
            ("cronjobs", 't', Mutation::TriggerCronJob),
            ("cronjobs", 's', Mutation::ToggleSuspendCronJob),
            ("cronjobs", 'u', Mutation::ToggleSuspendCronJob),
            ("jobs", 't', Mutation::RerunJob),
        ] {
            let mut app = app_for(resource);
            assert_eq!(
                app.on_key(key(KeyCode::Char(k))),
                Action::None,
                "{resource} {k}"
            );
            assert!(
                matches!(&app.mode, Mode::ConfirmAction { mutation: m, .. } if *m == mutation),
                "{resource} {k}: {:?}",
                app.mode
            );
        }
    }

    #[test]
    fn issue_153_sort_keys_and_annotate_moved() {
        let mut app = app_for("pods");
        for (k, col) in [
            ('A', "AGE"),
            ('N', "NAME"),
            ('S', "STATUS"),
            ('P', "NAMESPACE"),
        ] {
            app.on_key(key(KeyCode::Char(k)));
            let idx = app.columns().iter().position(|c| c == col).unwrap();
            assert_eq!(app.sort_col, Some(idx), "{k} -> {col}");
            assert!(!app.sort_reverse, "{k}");
            // Repeat press toggles direction.
            app.on_key(key(KeyCode::Char(k)));
            assert_eq!(app.sort_col, Some(idx), "{k} repeat");
            assert!(app.sort_reverse, "{k} repeat toggles");
            app.sort_reverse = false;
        }
        // Shift-O toggles the selected (current sort) column.
        app.on_key(key(KeyCode::Char('O')));
        assert!(app.sort_reverse);
        // Shift-A sorts; annotate moved to Shift-M.
        assert!(matches!(app.mode, Mode::Table));
        app.on_key(key(KeyCode::Char('M')));
        assert!(matches!(
            app.mode,
            Mode::Prompt {
                kind: PromptKind::Annotate,
                ..
            }
        ));
    }

    #[test]
    fn issue_153_delete_dialog_and_kill_semantics() {
        // Ctrl-d dialog: p cycles propagation, f toggles force.
        let mut app = app_for("pods");
        app.on_key(ctrl('d'));
        assert!(matches!(app.mode, Mode::ConfirmDelete { .. }));
        app.on_key(key(KeyCode::Char('p')));
        app.on_key(key(KeyCode::Char('f')));
        assert_eq!(
            app.on_key(key(KeyCode::Char('y'))),
            Action::DeleteSelected {
                propagation: Propagation::Foreground,
                force: true
            }
        );
        // Marked Ctrl-d is bulk delete (graceful by default), not kill.
        let mut app = app_for("pods");
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(ctrl('d'));
        assert_eq!(
            app.on_key(key(KeyCode::Char('y'))),
            Action::BulkDelete {
                propagation: Propagation::Background,
                force: false
            }
        );
        // Marked Shift-K confirms then bulk-kills (grace 0).
        let mut app = app_for("pods");
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(key(KeyCode::Char('K')));
        assert_eq!(app.on_key(key(KeyCode::Char('y'))), Action::BulkKill);
        // Ctrl-k on pods force-kills immediately, single or marked.
        let mut app = app_for("pods");
        assert_eq!(app.on_key(ctrl('k')), Action::Mutate(Mutation::Kill));
        let mut app = app_for("pods");
        app.on_key(key(KeyCode::Char(' ')));
        assert_eq!(app.on_key(ctrl('k')), Action::BulkKill);
        // Ctrl-k elsewhere does not delete.
        let mut app = app_for("deployments");
        assert_eq!(app.on_key(ctrl('k')), Action::None);
        assert!(matches!(app.mode, Mode::Table));
    }

    #[test]
    fn issue_153_namespace_keys() {
        let mut app = app_for("pods");
        // n copies the selected namespace (upstream); ctrl-n picks.
        assert_eq!(
            app.on_key(key(KeyCode::Char('n'))),
            Action::Copy("default".into())
        );
        assert_eq!(app.on_key(ctrl('n')), Action::PickNamespace);
        // 0 is RBAC-gated at dispatch: scope must not change yet.
        app.scope = Scope::Namespace("default".into());
        assert_eq!(app.on_key(key(KeyCode::Char('0'))), Action::AllNamespaces);
        assert_eq!(app.scope, Scope::Namespace("default".into()));
    }

    #[test]
    fn issue_152_favorite_all_is_skipped() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.favorite_namespaces = vec!["all".into(), "default".into()];
        app.on_key(key(KeyCode::Char('1')));
        assert_eq!(app.scope, Scope::Namespace("default".into()));
    }
}
