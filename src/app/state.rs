// SPDX-License-Identifier: Apache-2.0
//! App state, navigation and view switching (split from app.rs, #87).

use super::*;

impl App {
    pub fn new(def: ResourceDef, scope: Scope) -> Self {
        Self {
            def,
            special: None,
            scope,
            rows: Vec::new(),
            synthetic: None,
            selected: 0,
            table_offset: std::cell::Cell::new(0),
            filter: String::new(),
            sort_col: None,
            sort_reverse: false,
            mode: Mode::Table,
            status: String::new(),
            error: None,
            readonly: false,
            no_exit_on_ctrl_c: false,
            node_shell: false,
            shell_pod: crate::config::ShellPodConfig::default(),
            demo: false,
            context_name: String::new(),
            cluster_url: String::new(),
            cluster_name: String::new(),
            user_name: String::new(),
            groups: Vec::new(),
            kubeconfig_path: String::new(),
            server_version: String::new(),
            user_aliases: Vec::new(),
            metrics: std::collections::HashMap::new(),
            history: Vec::new(),
            forward_history: Vec::new(),
            command_history: Vec::new(),
            command_history_idx: None,
            favorite_namespaces: Vec::new(),
            workload_resources: Vec::new(),
            completion_state: None,
            synthetic_context: None,
            palette: crate::config::Palette::default(),
            plugins: Vec::new(),
            hotkeys: Vec::new(),
            marked: std::collections::HashSet::new(),
            views: Vec::new(),
            headless: false,
            logoless: false,
            crumbsless: false,
            mouse: true,
            loading: false,
            keybindings: Vec::new(),
            splash: false,
            gauges: String::new(),
            toast: None,
            sel_start: None,
            sel_end: None,
        }
    }

    pub fn set_toast(&mut self, message: String) {
        self.status = message.clone();
        self.toast = Some(message);
    }

    pub fn title(&self) -> String {
        if let Some(special) = self.special {
            return match special {
                SpecialView::Aliases => "Aliases".into(),
                SpecialView::Contexts => "Contexts".into(),
                SpecialView::PortForwards => "PortForwards".into(),
                SpecialView::Workloads => "Workloads".into(),
                SpecialView::Containers => "Containers".into(),
                SpecialView::Pulses => "Pulse".into(),
                SpecialView::Xrays => "XRay".into(),
                SpecialView::Rbac => "RBAC".into(),
                SpecialView::Users => "Users".into(),
                SpecialView::Groups => "Groups".into(),
                SpecialView::Dirs => "Dirs".into(),
                SpecialView::ScreenDumps => "ScreenDumps".into(),
                SpecialView::Cpu => "CPU".into(),
                SpecialView::Memory => "Memory".into(),
                SpecialView::Helm => "Helm".into(),
                SpecialView::HelmHistory => "HelmHistory".into(),
                SpecialView::Sanitizers => "Sanitizers".into(),
                SpecialView::FastForwards => "FastForwards".into(),
                SpecialView::Benchmarks => "Benchmarks".into(),
                SpecialView::References => "References".into(),
                SpecialView::Scans => "Scans".into(),
                SpecialView::Help => "Help".into(),
                other => other.name().to_string(),
            };
        }
        self.def.title()
    }

    pub fn all_namespaces(&self) -> bool {
        self.def.namespaced && self.scope == Scope::All
    }

    pub fn custom_view(&self) -> Option<&crate::config::CustomView> {
        let gvr_key = if self.def.gvr.group.is_empty() {
            format!("{}/{}", self.def.gvr.version, self.def.gvr.resource)
        } else {
            format!(
                "{}/{}/{}",
                self.def.gvr.group, self.def.gvr.version, self.def.gvr.resource
            )
        };
        self.views
            .iter()
            .find(|v| v.key == gvr_key || v.key == self.def.gvr.resource)
    }

    pub fn columns(&self) -> Vec<String> {
        if let Some((cols, _)) = &self.synthetic {
            return cols.clone();
        }
        let all: Vec<String> = columns_for(&self.def, self.all_namespaces())
            .iter()
            .map(|c| c.to_string())
            .collect();
        if let Some(view) = self.custom_view()
            && !view.columns.is_empty()
        {
            let picked: Vec<String> = view
                .columns
                .iter()
                .enumerate()
                .filter(|(i, c)| {
                    all.contains(c) || view.column_exprs.get(*i).is_some_and(|e| e.is_some())
                })
                .map(|(_, c)| c.clone())
                .collect();
            if !picked.is_empty() {
                return picked;
            }
        }
        all
    }

    /// Effective sort: explicit S/R choice, else the custom
    /// view's `sortColumn: NAME:asc|desc` (#123).
    pub fn effective_sort(&self) -> Option<(usize, bool)> {
        if let Some(col) = self.sort_col {
            return Some((col, self.sort_reverse));
        }
        let sort = self.custom_view()?.sort_column.as_deref()?;
        let (name, reverse) = match sort.rsplit_once(':') {
            Some((name, dir)) if dir.eq_ignore_ascii_case("desc") => (name, true),
            Some((name, dir)) if dir.eq_ignore_ascii_case("asc") => (name, false),
            _ => (sort, false),
        };
        let name = name.trim().to_uppercase();
        self.columns()
            .iter()
            .position(|c| *c == name)
            .map(|col| (col, reverse))
    }

    /// Indices into `rows` after filter + sort, in display order.
    pub fn visible_indices(&self) -> Vec<usize> {
        let mut idx: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, obj)| matches_filter(obj, &self.filter))
            .map(|(i, _)| i)
            .collect();
        if let Some((col, sort_reverse)) = self.effective_sort() {
            let now = now_unix();
            let all_ns = self.all_namespaces();
            // `col` indexes the displayed (possibly custom-view)
            // columns; map it to the full row / JSONPath expr
            // instead of sorting by whatever full column shares
            // the index.
            let displayed = self.columns();
            let col_name = displayed.get(col).cloned();
            let full = columns_for(&self.def, all_ns);
            let full_idx = col_name
                .as_deref()
                .and_then(|name| full.iter().position(|c| *c == name));
            let expr = self.custom_view().and_then(|view| {
                let name = col_name.as_deref()?;
                let i = view.columns.iter().position(|c| c == name)?;
                view.column_exprs.get(i).cloned().flatten()
            });
            let cell = |obj: &Value| -> String {
                if let Some(expr) = &expr {
                    // Readonly: sort by the redacted value, not
                    // the raw Secret cell (#110).
                    if self.readonly {
                        let mut redacted = obj.clone();
                        crate::agent::redact_secrets_known(&mut redacted, Some(&self.def.kind));
                        return jsonpath_cell(&redacted, expr);
                    }
                    return jsonpath_cell(obj, expr);
                }
                // CPU/MEM live in metrics, not row_for.
                if matches!(col_name.as_deref(), Some("CPU" | "MEM")) {
                    let key = if self.def.gvr.resource == "pods" {
                        format!("{}/{}", obj_namespace(obj), obj_name(obj))
                    } else {
                        obj_name(obj).to_string()
                    };
                    if let Some((cpu, mem)) = self.metrics.get(&key) {
                        return if col_name.as_deref() == Some("CPU") {
                            cpu.clone()
                        } else {
                            mem.clone()
                        };
                    }
                }
                let row = row_for(&self.def, obj, all_ns, now);
                full_idx
                    .and_then(|i| row.get(i).cloned())
                    .unwrap_or_default()
            };
            idx.sort_by(|&a, &b| {
                let va = cell(&self.rows[a]);
                let vb = cell(&self.rows[b]);
                let ord = natural_cmp(&va, &vb);
                if sort_reverse { ord.reverse() } else { ord }
            });
        } else {
            idx.sort_by(|&a, &b| {
                obj_namespace(&self.rows[a])
                    .cmp(obj_namespace(&self.rows[b]))
                    .then_with(|| obj_name(&self.rows[a]).cmp(obj_name(&self.rows[b])))
            });
        }
        idx
    }

    pub fn visible_count(&self) -> usize {
        if let Some((_, rows)) = &self.synthetic {
            return rows
                .iter()
                .filter(|r| {
                    self.filter.is_empty()
                        || r.iter()
                            .any(|c| c.to_lowercase().contains(&self.filter.to_lowercase()))
                })
                .count();
        }
        self.visible_indices().len()
    }

    pub fn selected_obj(&self) -> Option<&Value> {
        let idx = self.visible_indices();
        idx.get(self.selected).map(|&i| &self.rows[i])
    }

    /// Object actions operate on: synthetic context (containers view)
    /// or the selected table row.
    pub fn target_obj(&self) -> Option<Value> {
        if let Some(ctx) = &self.synthetic_context {
            return Some(ctx.clone());
        }
        self.selected_obj().cloned()
    }

    /// Identity of the current action target, for pinning dialogs.
    pub(crate) fn target_key(&self) -> Option<String> {
        self.target_obj().as_ref().map(object_key)
    }

    pub(crate) fn marked_key(&self) -> String {
        let mut keys: Vec<&String> = self.marked.iter().collect();
        keys.sort();
        keys.iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn selected_synthetic(&self) -> Option<Vec<String>> {
        let (_, rows) = self.synthetic.as_ref()?;
        let filtered: Vec<&Vec<String>> = rows
            .iter()
            .filter(|r| {
                self.filter.is_empty()
                    || r.iter()
                        .any(|c| c.to_lowercase().contains(&self.filter.to_lowercase()))
            })
            .collect();
        filtered.get(self.selected).map(|r| (*r).clone())
    }

    pub(crate) fn clamp_selection(&mut self) {
        let count = self.visible_count();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
    }

    pub fn set_rows(&mut self, rows: Vec<Value>) {
        // Preserve selection by name across refreshes, like k9s.
        let prev = self
            .selected_obj()
            .map(|o| (obj_namespace(o).to_string(), obj_name(o).to_string()));
        self.rows = rows;
        self.synthetic = None;
        if let Some((ns, name)) = prev
            && let Some(pos) = self.visible_indices().iter().position(|&i| {
                obj_namespace(&self.rows[i]) == ns && obj_name(&self.rows[i]) == name
            })
        {
            self.selected = pos;
        }
        self.clamp_selection();
    }

    pub(crate) fn push_history(&mut self) {
        self.history
            .push((self.def.clone(), self.scope.clone(), self.special));
        if self.history.len() > 50 {
            self.history.remove(0);
        }
        self.forward_history.clear();
    }

    pub(crate) fn apply_history_entry(
        &mut self,
        entry: (ResourceDef, Scope, Option<SpecialView>),
    ) -> Action {
        let (def, scope, special) = entry;
        self.def = def;
        self.scope = scope;
        self.special = special;
        self.synthetic = None;
        self.synthetic_context = None;
        self.rows.clear();
        self.selected = 0;
        self.filter.clear();
        self.marked.clear();
        match special {
            Some(SpecialView::Aliases) => self.goto_special(SpecialView::Aliases),
            _ => Action::Load,
        }
    }

    pub(crate) fn go_back(&mut self) -> Action {
        if let Some(entry) = self.history.pop() {
            self.forward_history
                .push((self.def.clone(), self.scope.clone(), self.special));
            return self.apply_history_entry(entry);
        }
        Action::None
    }

    pub(crate) fn go_forward(&mut self) -> Action {
        if let Some(entry) = self.forward_history.pop() {
            self.history
                .push((self.def.clone(), self.scope.clone(), self.special));
            return self.apply_history_entry(entry);
        }
        Action::None
    }

    /// Switch to a resolved command target. Returns an action for main.
    pub fn goto(&mut self, resolved: Resolved) -> Action {
        self.marked.clear();
        match resolved {
            Resolved::Resource(def) => {
                self.push_history();
                self.def = def;
                self.special = None;
                self.synthetic = None;
                // A stale synthetic context (containers pod, helm
                // release, workload scale target) must not become
                // the action target in the new view.
                self.synthetic_context = None;
                self.rows.clear();
                self.selected = 0;
                self.filter.clear();
                self.sort_col = None;
                Action::Load
            }
            Resolved::Dynamic(gvr) => {
                self.push_history();
                self.def = ResourceDef {
                    kind: gvr.resource.clone(),
                    namespaced: true,
                    aliases: &[],
                    gvr,
                };
                self.special = None;
                self.synthetic = None;
                self.synthetic_context = None;
                self.rows.clear();
                self.selected = 0;
                self.filter.clear();
                self.sort_col = None;
                Action::Load
            }
            Resolved::Special(special) => self.goto_special(special),
        }
    }

    pub fn goto_special(&mut self, special: SpecialView) -> Action {
        self.marked.clear();
        if !matches!(special, SpecialView::Quit | SpecialView::Help) {
            // Special views render synthetic rows; the previous
            // resource's rows must not stay actionable underneath
            // (ctrl-d/K/L in :pulse would hit a stale pod).
            // Containers/xray/references keep their root object.
            if matches!(
                special,
                SpecialView::Containers | SpecialView::Xrays | SpecialView::References
            ) {
                if self.synthetic_context.is_none() {
                    self.synthetic_context = self.selected_obj().cloned();
                }
            } else {
                self.synthetic_context = None;
            }
            self.rows.clear();
            self.synthetic = None;
            self.sort_col = None;
        }
        match special {
            SpecialView::Quit => Action::Quit,
            SpecialView::Help => {
                self.mode = Mode::Text {
                    title: "Help".into(),
                    lines: help_lines(),
                    scroll: 0,
                    source: None,
                    decoded: false,
                    search: String::new(),
                    searching: false,
                    managed: false,
                };
                Action::None
            }
            SpecialView::Aliases => {
                self.push_history();
                self.special = Some(special);
                let mut rows: Vec<Vec<String>> = crate::config::builtin_aliases()
                    .into_iter()
                    .map(|(a, t)| vec![a, t])
                    .collect();
                for (a, t) in &self.user_aliases {
                    rows.push(vec![a.clone(), t.clone()]);
                }
                rows.sort();
                rows.dedup();
                self.synthetic = Some((vec!["ALIAS".into(), "RESOURCE".into()], rows));
                self.selected = 0;
                self.filter.clear();
                Action::None
            }
            SpecialView::PortForwards => {
                self.push_history();
                self.special = Some(special);
                self.selected = 0;
                self.filter.clear();
                Action::Load
            }
            SpecialView::Workloads
            | SpecialView::Containers
            | SpecialView::Pulses
            | SpecialView::Xrays
            | SpecialView::Rbac
            | SpecialView::Users
            | SpecialView::Groups
            | SpecialView::Dirs
            | SpecialView::ScreenDumps
            | SpecialView::Cpu
            | SpecialView::Memory
            | SpecialView::Helm
            | SpecialView::HelmHistory
            | SpecialView::Sanitizers
            | SpecialView::FastForwards
            | SpecialView::Benchmarks
            | SpecialView::References
            | SpecialView::Scans => {
                self.push_history();
                self.special = Some(special);
                self.selected = 0;
                self.filter.clear();
                Action::Load
            }
            SpecialView::Contexts => {
                // main fills synthetic rows (needs kubeconfig access).
                self.push_history();
                self.special = Some(special);
                self.selected = 0;
                self.filter.clear();
                Action::Load
            }
        }
    }

    pub(crate) fn goto_command(&mut self, input: &str) -> Action {
        let mut parts = input.split_whitespace();
        let Some(cmd) = parts.next() else {
            return Action::None;
        };
        let arg = parts.next();
        let resolved = resolve(cmd, &self.user_aliases);
        // `:xray <resource> [namespace]` (#140): the second token
        // is the target resource, not a namespace. Bare `:xray`
        // keeps working on the currently selected row.
        if matches!(resolved, Some(Resolved::Special(SpecialView::Xrays))) {
            if let Some(resource) = arg {
                match resolve(resource, &self.user_aliases) {
                    Some(Resolved::Resource(def)) => self.def = def,
                    Some(Resolved::Dynamic(gvr)) => {
                        self.def = ResourceDef {
                            kind: gvr.resource.clone(),
                            namespaced: true,
                            aliases: &[],
                            gvr,
                        };
                    }
                    _ => {
                        self.def = ResourceDef {
                            kind: resource.to_string(),
                            namespaced: true,
                            aliases: &[],
                            gvr: Gvr::new("", "v1", resource),
                        };
                    }
                }
                // Resource-type xray, not the previous selection.
                self.synthetic_context = None;
                self.rows.clear();
                if let Some(ns) = parts.next() {
                    self.scope = if ns == "all" {
                        Scope::All
                    } else {
                        Scope::Namespace(ns.to_string())
                    };
                }
            }
            return self.goto(Resolved::Special(SpecialView::Xrays));
        }
        // `:po kube-system` scopes to a namespace; `:ns default` too.
        if let Some(ns) = arg {
            if ns == "all" {
                self.scope = Scope::All;
            } else {
                self.scope = Scope::Namespace(ns.to_string());
            }
        }
        match resolved {
            Some(resolved) => self.goto(resolved),
            None => {
                // Unknown word: treat as a resource name for discovery in
                // main (CRDs). Encode as dynamic v1 guess; main refines.
                self.goto(Resolved::Dynamic(Gvr::new("", "v1", cmd)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::registry;
    use serde_json::json;

    #[test]
    fn selection_clamps_and_scope_label() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::Namespace("prod".into()));
        assert_eq!(app.scope.label(), "prod");
        assert_eq!(app.scope.as_option(), Some("prod"));
        app.set_rows(vec![
            json!({"metadata": {"name": "a", "namespace": "prod"}}),
            json!({"metadata": {"name": "b", "namespace": "prod"}}),
        ]);
        app.selected = 99;
        app.clamp_selection();
        assert!(app.selected < 2, "selected={}", app.selected);
    }

    #[test]
    fn issue_140_xray_resource_is_not_a_namespace() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::Namespace("df-k9s".into()));
        app.goto_command("pulse");
        app.goto_command("xray po");
        assert_eq!(app.scope.as_option(), Some("df-k9s"));
        assert_eq!(app.special, Some(SpecialView::Xrays));
        assert_eq!(app.def.gvr.resource, "pods");
        // Then :po still lists pods in the preserved namespace.
        app.goto_command("po");
        assert_eq!(app.scope.as_option(), Some("df-k9s"));
        assert_eq!(app.special, None);
        // Optional third token is the namespace scope.
        app.goto_command("xray deploy kube-system");
        assert_eq!(app.scope.as_option(), Some("kube-system"));
        assert_eq!(app.def.gvr.resource, "deployments");
        app.goto_command("xray po all");
        assert_eq!(app.scope.as_option(), None);
        // Bare :xray keeps scope and selection target.
        app.goto_command("xray");
        assert_eq!(app.special, Some(SpecialView::Xrays));
    }
}
