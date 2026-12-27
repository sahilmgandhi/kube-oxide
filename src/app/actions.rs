// SPDX-License-Identifier: Apache-2.0
//! Enter/mutation/picker/logs key actions (split from app.rs, #87).

use super::*;

impl App {
    /// (resource, namespace, name) for the selected :workloads row.
    pub fn workload_target(&self) -> Option<(String, String, String)> {
        if self.special != Some(SpecialView::Workloads) {
            return None;
        }
        let row = self.selected_synthetic()?;
        if row.len() < 3 {
            return None;
        }
        let resource = resource_for_kind(&row[1]).to_string();
        Some((resource, row[0].clone(), row[2].clone()))
    }

    pub(crate) fn on_enter(&mut self) -> Action {
        if let Some(action) = self.on_enter_a() {
            return action;
        }
        if let Some(action) = self.on_enter_b() {
            return action;
        }
        if let Some(action) = self.on_enter_c() {
            return action;
        }
        Action::None
    }

    fn on_enter_a(&mut self) -> Option<Action> {
        Some(match self.special {
            Some(SpecialView::Contexts) => {
                if let Some(row) = self.selected_synthetic()
                    && let Some(name) = row.first()
                {
                    return Some(Action::SwitchContext(name.clone()));
                }
                Action::None
            }
            Some(SpecialView::Containers) => {
                if let Some(row) = self.selected_synthetic()
                    && let Some(container) = row.first().cloned()
                {
                    return Some(Action::ShowLogs {
                        previous: false,
                        container: Some(container),
                    });
                }
                Action::None
            }
            Some(SpecialView::Workloads) => {
                // Row: NAMESPACE KIND NAME READY AGE
                if let Some(row) = self.selected_synthetic()
                    && row.len() >= 3
                {
                    let (ns, kind, name) = (row[0].clone(), row[1].clone(), row[2].clone());
                    self.scope = Scope::Namespace(ns);
                    let resource = match resource_for_kind(&kind) {
                        known @ ("deployments" | "statefulsets" | "daemonsets" | "replicasets"
                        | "jobs" | "cronjobs") => known,
                        _ => "pods",
                    };
                    if let Some(resolved) = resolve(resource, &self.user_aliases) {
                        let action = self.goto(resolved);
                        self.filter = name;
                        return Some(action);
                    }
                }
                Action::None
            }
            Some(SpecialView::Helm) => {
                if let Some(row) = self.selected_synthetic()
                    && row.len() >= 2
                {
                    self.synthetic_context = Some(serde_json::json!({
                        "metadata": {"name": row[1], "namespace": row[0]}
                    }));
                    self.rows.clear();
                    self.push_history();
                    self.special = Some(SpecialView::HelmHistory);
                    self.selected = 0;
                    return Some(Action::Load);
                }
                Action::None
            }
            Some(SpecialView::HelmHistory) => Action::HelmValues,
            _ => return None,
        })
    }

    fn on_enter_b(&mut self) -> Option<Action> {
        Some(match self.special {
            Some(SpecialView::Rbac) | Some(SpecialView::Users) | Some(SpecialView::Groups) => {
                Action::RbacPolicy
            }
            Some(SpecialView::Scans) => Action::ScanImage,
            Some(SpecialView::Aliases) => {
                if let Some(row) = self.selected_synthetic()
                    && let Some(target) = row.get(1).cloned()
                {
                    return Some(self.goto_command(&target));
                }
                Action::None
            }
            Some(_) => Action::None,
            _ => return None,
        })
    }

    fn on_enter_c(&mut self) -> Option<Action> {
        Some(match self.special {
            None => {
                // Enter on a namespace warps into it (k9s behavior).
                if self.def.gvr.resource == "namespaces" {
                    if let Some(obj) = self.selected_obj() {
                        let ns = obj_name(obj).to_string();
                        self.scope = Scope::Namespace(ns.clone());
                        self.status = format!("namespace: {ns}");
                        if let Some(resolved) = resolve("pods", &self.user_aliases) {
                            return Some(self.goto(resolved));
                        }
                    }
                    return Some(Action::None);
                }
                // Enter on a pod shows its containers (k9s behavior).
                if self.def.gvr.resource == "pods" {
                    if let Some(obj) = self.selected_obj().cloned() {
                        self.push_history();
                        self.special = Some(SpecialView::Containers);
                        self.synthetic_context = Some(obj);
                        self.rows.clear();
                        self.selected = 0;
                        self.filter.clear();
                        return Some(Action::Load);
                    }
                    return Some(Action::None);
                }
                // Enter on a deployment/statefulset/daemonset/job shows its pods.
                if matches!(
                    self.def.gvr.resource.as_str(),
                    "deployments" | "statefulsets" | "daemonsets" | "replicasets" | "jobs"
                ) {
                    if let Some(obj) = self.selected_obj().cloned() {
                        let ns = obj_namespace(&obj).to_string();
                        if !ns.is_empty() {
                            self.scope = Scope::Namespace(ns);
                        }
                        let name = obj_name(&obj).to_string();
                        if let Some(resolved) = resolve("pods", &self.user_aliases) {
                            let action = self.goto(resolved);
                            self.filter = name;
                            return Some(action);
                        }
                    }
                    return Some(Action::None);
                }
                self.show_yaml();
                Action::None
            }
            _ => return None,
        })
    }

    /// Sort by a named column (Shift-N/A/P/S/R, #153); pressing
    /// the same column again toggles direction.
    pub(crate) fn sort_by_column(&mut self, name: &str) {
        let cols = self.columns();
        match cols.iter().position(|c| c == name) {
            Some(idx) if self.sort_col == Some(idx) => {
                self.sort_reverse = !self.sort_reverse;
                self.status = format!(
                    "sort: {name}{}",
                    if self.sort_reverse { " (desc)" } else { "" }
                );
            }
            Some(idx) => {
                self.sort_col = Some(idx);
                self.sort_reverse = false;
                self.status = format!("sort: {name}");
            }
            None => self.status = format!("no {name} column in this view"),
        }
    }

    pub(crate) fn confirm_mutation(&mut self, mutation: Mutation) -> Action {
        if self.readonly {
            self.status = format!("read-only mode: {} disabled", mutation.label());
            return Action::None;
        }
        // Restart from :workloads: the row is synthetic, so pin
        // the workload identity instead of an object key (#153).
        if mutation == Mutation::Restart
            && let Some((resource, namespace, name)) = self.workload_target()
        {
            if !matches!(
                resource.as_str(),
                "deployments" | "statefulsets" | "daemonsets"
            ) {
                self.status = format!("restart not available on {resource}");
                return Action::None;
            }
            self.mode = Mode::ConfirmAction {
                label: format!("{} {namespace}/{name}?", mutation.label()),
                mutation,
                target: format!("workload:{resource}/{namespace}/{name}"),
            };
            return Action::None;
        }
        if let Some(obj) = self.target_obj() {
            // Bulk kill confirms the marked set, not just the
            // selected row the label would otherwise name.
            let bulk = mutation == Mutation::Kill && !self.marked.is_empty();
            let label = if bulk {
                format!("{} {} marked objects?", mutation.label(), self.marked.len())
            } else {
                format!(
                    "{} {}/{}?",
                    mutation.label(),
                    obj_namespace(&obj),
                    obj_name(&obj)
                )
            };
            let target = if bulk {
                self.marked_key()
            } else {
                object_key(&obj)
            };
            self.mode = Mode::ConfirmAction {
                label,
                mutation,
                target,
            };
        }
        Action::None
    }

    pub(crate) fn on_key_confirm_action(&mut self, key: KeyEvent) -> Action {
        let Mode::ConfirmAction {
            mutation, target, ..
        } = &self.mode
        else {
            return Action::None;
        };
        let mutation = mutation.clone();
        let target = target.clone();
        self.mode = Mode::Table;
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                let bulk = mutation == Mutation::Kill && !self.marked.is_empty();
                let current = if bulk {
                    self.marked_key()
                } else if let Some((resource, namespace, name)) = self.workload_target() {
                    format!("workload:{resource}/{namespace}/{name}")
                } else {
                    self.target_key().unwrap_or_default()
                };
                if current != target {
                    self.status = SELECTION_CHANGED.into();
                    Action::None
                } else if bulk {
                    // Kill means grace 0, not graceful bulk
                    // delete (#153).
                    Action::BulkKill
                } else if let Some(rest) = target.strip_prefix("workload:") {
                    let mut parts = rest.splitn(3, '/');
                    match (parts.next(), parts.next(), parts.next()) {
                        (Some(resource), Some(namespace), Some(name)) => Action::WorkloadRestart {
                            resource: resource.to_string(),
                            namespace: namespace.to_string(),
                            name: name.to_string(),
                        },
                        _ => Action::None,
                    }
                } else {
                    Action::Mutate(mutation)
                }
            }
            _ => {
                self.status = "cancelled".into();
                Action::None
            }
        }
    }

    pub(crate) fn on_key_confirm_plugin(&mut self, key: KeyEvent) -> Action {
        let Mode::ConfirmPlugin {
            idx,
            target,
            plugin,
            inputs,
            ..
        } = &self.mode
        else {
            return Action::None;
        };
        let idx = *idx;
        let target = target.clone();
        let plugin = plugin.clone();
        let inputs = inputs.clone();
        self.mode = Mode::Table;
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                let current = self
                    .plugins
                    .get(idx)
                    .map(|p| (p.name.clone(), p.command.clone(), p.args.clone()));
                if self.target_key().unwrap_or_default() != target {
                    self.status = SELECTION_CHANGED.into();
                    Action::None
                } else if current.as_ref() != Some(&plugin) {
                    self.status = "cancelled: plugin changed".into();
                    Action::None
                } else {
                    Action::RunPlugin { idx, inputs }
                }
            }
            _ => {
                self.status = "cancelled".into();
                Action::None
            }
        }
    }

    pub(crate) fn request_delete(&mut self) -> Action {
        if self.readonly {
            self.status = "read-only mode: delete disabled".into();
            return Action::None;
        }
        if !self.marked.is_empty() {
            self.mode = Mode::ConfirmDelete {
                target: self.marked_key(),
                bulk: true,
                propagation: Propagation::Background,
                force: false,
            };
        } else if let Some(obj) = self.selected_obj() {
            let target = object_key(obj);
            self.mode = Mode::ConfirmDelete {
                target,
                bulk: false,
                propagation: Propagation::Background,
                force: false,
            };
        }
        Action::None
    }

    pub(crate) fn show_yaml(&mut self) {
        if !matches!(
            self.special,
            None | Some(SpecialView::Containers)
                | Some(SpecialView::Xrays)
                | Some(SpecialView::References)
        ) {
            return;
        }
        if let Some(obj) = self.target_obj() {
            let title = format!(
                "{} {}/{}",
                self.def.kind,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            let kind = self.special.is_none().then_some(self.def.kind.as_str());
            let shown = display_obj_kind(&obj, self.readonly, false, kind);
            let yaml = crate::yaml::to_string(&shown).unwrap_or_else(|_| format!("{shown:#}"));
            self.mode = Mode::Text {
                title,
                lines: yaml.lines().map(|l| l.to_string()).collect(),
                scroll: 0,
                source: Some(Box::new(obj)),
                decoded: false,
                search: String::new(),
                searching: false,
                managed: false,
            };
        }
    }

    pub fn show_describe(&mut self) {
        if !matches!(
            self.special,
            None | Some(SpecialView::Containers)
                | Some(SpecialView::Xrays)
                | Some(SpecialView::References)
        ) {
            return;
        }
        if let Some(obj) = self.target_obj() {
            let title = format!(
                "Describe {} {}/{}",
                self.def.kind,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            let kind = self.special.is_none().then_some(self.def.kind.as_str());
            let shown = display_obj_kind(&obj, self.readonly, true, kind);
            self.mode = Mode::Text {
                title,
                lines: crate::describe::describe_lines(&self.def, &shown),
                scroll: 0,
                source: Some(Box::new(obj)),
                decoded: false,
                search: String::new(),
                searching: false,
                managed: false,
            };
        }
    }

    pub fn show_text(&mut self, title: String, body: &str) {
        self.mode = Mode::Text {
            title,
            lines: body.lines().map(|l| l.to_string()).collect(),
            scroll: 0,
            source: None,
            decoded: false,
            search: String::new(),
            searching: false,
            managed: false,
        };
    }

    /// Container names of the selected pod.
    pub fn selected_containers(&self) -> Vec<String> {
        self.target_obj()
            .as_ref()
            .and_then(|obj| crate::types::Pod::parse(obj).spec.containers)
            .map(|containers| {
                containers
                    .iter()
                    .filter_map(|c| c.name)
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn pick_container(&mut self, purpose: PickerPurpose) -> Action {
        let containers = self.selected_containers();
        match containers.len() {
            0 => match purpose {
                PickerPurpose::Shell => Action::Shell { container: None },
                PickerPurpose::Attach => Action::Attach { container: None },
                PickerPurpose::Logs | PickerPurpose::Namespace => Action::ShowLogs {
                    previous: false,
                    container: None,
                },
            },
            1 => {
                let container = Some(containers[0].clone());
                match purpose {
                    PickerPurpose::Shell => Action::Shell { container },
                    PickerPurpose::Attach => Action::Attach { container },
                    PickerPurpose::Namespace | PickerPurpose::Logs => Action::ShowLogs {
                        previous: false,
                        container,
                    },
                }
            }
            _ => {
                self.mode = Mode::Picker {
                    title: "Select container".into(),
                    items: containers,
                    selected: 0,
                    purpose,
                    target: self.target_key(),
                };
                Action::None
            }
        }
    }

    pub(crate) fn on_key_picker(&mut self, key: KeyEvent) -> Action {
        let Mode::Picker {
            items,
            selected,
            purpose,
            target,
            ..
        } = &mut self.mode
        else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Table,
            KeyCode::Down | KeyCode::Char('j') => {
                if *selected + 1 < items.len() {
                    *selected += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
            KeyCode::Enter => {
                let container = items.get(*selected).cloned();
                let purpose = *purpose;
                let target = target.clone();
                self.mode = Mode::Table;
                if purpose != PickerPurpose::Namespace && container.is_none() {
                    self.status = "nothing to select".into();
                    return Action::None;
                }
                if let Some(target) = target
                    && self.target_key().as_deref() != Some(target.as_str())
                {
                    self.status = SELECTION_CHANGED.into();
                    return Action::None;
                }
                return match purpose {
                    PickerPurpose::Shell => Action::Shell { container },
                    PickerPurpose::Attach => Action::Attach { container },
                    PickerPurpose::Logs => Action::ShowLogs {
                        previous: false,
                        container,
                    },
                    PickerPurpose::Namespace => {
                        if let Some(ns) = container {
                            self.scope = if ns == "all" {
                                Scope::All
                            } else {
                                Scope::Namespace(ns)
                            };
                        }
                        Action::Load
                    }
                };
            }
            _ => {}
        }
        Action::None
    }

    pub(crate) fn on_key_logs(&mut self, key: KeyEvent) -> Action {
        if let Some(action) = self.on_key_logs_searching(key) {
            return action;
        }
        if let Some(action) = self.on_key_logs_a(key) {
            return action;
        }
        if let Some(action) = self.on_key_logs_b(key) {
            return action;
        }
        Action::None
    }

    fn on_key_logs_searching(&mut self, key: KeyEvent) -> Option<Action> {
        let Mode::Logs {
            lines,
            scroll,
            follow,
            timestamps: _,
            wrap: _,
            since_seconds: _,
            h_offset: _,
            search,
            searching,
            ..
        } = &mut self.mode
        else {
            return Some(Action::None);
        };
        if *searching {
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
                        *follow = false;
                    }
                }
                KeyCode::Backspace => {
                    search.pop();
                }
                KeyCode::Char(c) => search.push(c),
                _ => {}
            }
            return Some(Action::None);
        }
        None
    }

    fn on_key_logs_a(&mut self, key: KeyEvent) -> Option<Action> {
        let Mode::Logs {
            lines,
            scroll,
            follow,
            timestamps,
            wrap,
            since_seconds,
            h_offset,
            search,
            searching,
            ..
        } = &mut self.mode
        else {
            return None;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Table,
            KeyCode::Char('f') => {
                *follow = !*follow;
                if *follow {
                    *scroll = lines.len().saturating_sub(1);
                }
            }
            KeyCode::Char('t') => {
                *timestamps = !*timestamps;
                return Some(Action::ReloadLogs {
                    all_containers: false,
                    timestamps: *timestamps,
                    since_seconds: *since_seconds,
                });
            }
            KeyCode::Char('a') => {
                return Some(Action::ReloadLogs {
                    all_containers: true,
                    timestamps: *timestamps,
                    since_seconds: *since_seconds,
                });
            }
            KeyCode::Char('w') => *wrap = !*wrap,
            KeyCode::Char('l') | KeyCode::Right => *h_offset += 20,
            KeyCode::Char('h') | KeyCode::Left => *h_offset = h_offset.saturating_sub(20),
            KeyCode::Char('1') => {
                // Cycle since window: all -> 1m -> 5m -> 15m -> 1h -> all.
                *since_seconds = match *since_seconds {
                    None => Some(60),
                    Some(60) => Some(300),
                    Some(300) => Some(900),
                    Some(900) => Some(3600),
                    _ => None,
                };
                return Some(Action::ReloadLogs {
                    all_containers: false,
                    timestamps: *timestamps,
                    since_seconds: *since_seconds,
                });
            }
            KeyCode::Char('/') => {
                *searching = true;
                search.clear();
            }
            _ => return None,
        }
        Some(Action::None)
    }

    fn on_key_logs_b(&mut self, key: KeyEvent) -> Option<Action> {
        let Mode::Logs {
            lines,
            scroll,
            follow,
            timestamps: _,
            wrap: _,
            since_seconds: _,
            h_offset: _,
            search,
            ..
        } = &mut self.mode
        else {
            return None;
        };
        match key.code {
            KeyCode::Char('n') | KeyCode::Char('N') => {
                if !search.is_empty() {
                    let needle = search.to_lowercase();
                    let range: Vec<usize> = lines
                        .iter()
                        .enumerate()
                        .filter(|(_, l)| l.to_lowercase().contains(&needle))
                        .map(|(i, _)| i)
                        .collect();
                    if let Some(next) = if key.code == KeyCode::Char('n') {
                        range.iter().find(|&&i| i > *scroll).or(range.first())
                    } else {
                        range.iter().rev().find(|&&i| i < *scroll).or(range.last())
                    } {
                        *scroll = *next;
                        *follow = false;
                    }
                }
            }
            KeyCode::Char('s') => return Some(Action::SaveLogs),
            KeyCode::Down | KeyCode::Char('j') => {
                *follow = false;
                if *scroll + 1 < lines.len() {
                    *scroll += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                *follow = false;
                *scroll = scroll.saturating_sub(1);
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                *follow = false;
                *scroll = (*scroll + 20).min(lines.len().saturating_sub(1));
            }
            KeyCode::PageUp => {
                *follow = false;
                *scroll = scroll.saturating_sub(20);
            }
            KeyCode::Char('g') => {
                *follow = false;
                *scroll = 0;
            }
            KeyCode::Char('G') => {
                *follow = true;
                *scroll = lines.len().saturating_sub(1);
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
    fn delete_requires_confirm_then_dispatches() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "deployments")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(vec![
            json!({"metadata": {"name": "web", "namespace": "default"},
                                  "spec": {"replicas": 3}}),
        ]);
        // Ctrl-D opens confirm; 'n' cancels without dispatch.
        let ctrl_d = KeyEvent {
            code: KeyCode::Char('d'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert_eq!(app.on_key(ctrl_d), Action::None);
        assert!(matches!(
            app.mode,
            Mode::ConfirmAction { .. } | Mode::ConfirmDelete { .. }
        ));
        assert_eq!(app.on_key(key(KeyCode::Char('n'))), Action::None);
        // Again, confirm with 'y' dispatches the delete.
        app.on_key(ctrl_d);
        let action = app.on_key(key(KeyCode::Char('y')));
        assert!(
            matches!(
                action,
                Action::DeleteSelected { .. } | Action::BulkDelete { .. } | Action::Mutate(_)
            ),
            "{action:?}"
        );
    }

    #[test]
    fn scale_prompt_dispatches_typed_replicas() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "deployments")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(vec![
            json!({"metadata": {"name": "web", "namespace": "default"},
                                  "spec": {"replicas": 3}}),
        ]);
        app.mode = Mode::Scale {
            input: String::new(),
            current: "3".into(),
            target: None,
        };
        app.on_key(key(KeyCode::Char('5')));
        assert!(matches!(
            app.on_key(key(KeyCode::Enter)),
            Action::ScaleSelected(5)
        ));
    }
}
