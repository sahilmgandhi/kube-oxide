// SPDX-License-Identifier: Apache-2.0
//! Application state and key handling. Pure-ish: keys in, `Action` out;
//! main.rs performs the async work (loads, deletes, logs, edit).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use crate::resource::{
    Gvr, Resolved, ResourceDef, SpecialView, columns_for, command_words, matches_filter, now_unix,
    obj_name, obj_namespace, resolve, row_for,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    All,
    Namespace(String),
}

impl Scope {
    pub fn label(&self) -> String {
        match self {
            Scope::All => "all".into(),
            Scope::Namespace(ns) => ns.clone(),
        }
    }
    pub fn as_option(&self) -> Option<&str> {
        match self {
            Scope::All => None,
            Scope::Namespace(ns) => Some(ns),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickerPurpose {
    Shell,
    Attach,
    Logs,
    Namespace,
}

#[derive(Clone, Debug)]
pub enum Mode {
    Table,
    Command {
        input: String,
    },
    Filter {
        input: String,
    },
    Text {
        title: String,
        lines: Vec<String>,
        scroll: usize,
        source: Option<Box<Value>>,
        decoded: bool,
        search: String,
        searching: bool,
        managed: bool,
    },
    Logs {
        title: String,
        lines: Vec<String>,
        scroll: usize,
        follow: bool,
        timestamps: bool,
        wrap: bool,
        since_seconds: Option<u64>,
        h_offset: usize,
        search: String,
        searching: bool,
    },
    Picker {
        title: String,
        items: Vec<String>,
        selected: usize,
        purpose: PickerPurpose,
    },
    ConfirmDelete,
    ConfirmAction {
        label: String,
        mutation: Mutation,
    },
    ConfirmNodeShell {
        label: String,
    },
    ConfirmPlugin {
        label: String,
        idx: usize,
    },
    Scale {
        input: String,
        /// Current replicas, shown as a hint (not prefilled, so
        /// typing replaces rather than appends).
        current: String,
    },
    PortForward {
        input: String,
        /// Default local:remote, used when input is empty.
        hint: String,
    },
    Prompt {
        label: String,
        input: String,
        kind: PromptKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PromptKind {
    Label,
    Annotate,
    SetImage,
    Benchmark,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mutation {
    Restart,
    Cordon(bool),
    Drain,
    Kill,
    TriggerCronJob,
    ToggleSuspendCronJob,
    RerunJob,
    Rollback,
    Label {
        key: String,
        value: String,
        annotate: bool,
    },
    SetImage(String),
}

impl Mutation {
    pub fn label(&self) -> &'static str {
        match self {
            Mutation::Restart => "restart rollout",
            Mutation::Cordon(true) => "cordon node",
            Mutation::Cordon(false) => "uncordon node",
            Mutation::Drain => "drain node (evict pods)",
            Mutation::Kill => "kill (force delete, grace 0)",
            Mutation::TriggerCronJob => "trigger cronjob now",
            Mutation::ToggleSuspendCronJob => "suspend/resume cronjob",
            Mutation::RerunJob => "rerun job",
            Mutation::Rollback => "rollback deployment",
            Mutation::Label { annotate: true, .. } => "annotate",
            Mutation::Label { .. } => "label",
            Mutation::SetImage(_) => "set image",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Quit,
    Load,
    DeleteSelected,
    ShowLogs {
        previous: bool,
        container: Option<String>,
    },
    Shell {
        container: Option<String>,
    },
    Attach {
        container: Option<String>,
    },
    PortForward {
        local: u16,
        remote: u16,
    },
    StopForward,
    Mutate(Mutation),
    Copy(String),
    ScreenDump,
    DescribeEvents,
    RunPlugin(usize),
    BulkDelete,
    ReloadLogs {
        all_containers: bool,
        timestamps: bool,
        since_seconds: Option<u64>,
    },
    SaveLogs,
    PickNamespace,
    NodeShell,
    Benchmark(String),
    HelmValues,
    HelmRollback,
    RbacPolicy,
    ScanImage,
    EditSelected,
    ScaleSelected(i64),
    SwitchContext(String),
    CycleContext(i32),
    /// Restart a workload row directly from :workloads (k9s #4401).
    WorkloadRestart {
        resource: String,
        namespace: String,
        name: String,
    },
}

pub struct App {
    pub def: ResourceDef,
    pub special: Option<SpecialView>,
    pub scope: Scope,
    pub rows: Vec<Value>,
    /// Synthetic rows for special views (aliases/contexts): pre-rendered.
    pub synthetic: Option<(Vec<String>, Vec<Vec<String>>)>,
    pub selected: usize,
    /// First visible table row from the last render (mouse clicks
    /// are viewport-relative; selection is absolute).
    pub table_offset: std::cell::Cell<usize>,
    pub filter: String,
    pub sort_col: Option<usize>,
    pub sort_reverse: bool,
    pub mode: Mode,
    pub status: String,
    pub error: Option<String>,
    pub readonly: bool,
    pub no_exit_on_ctrl_c: bool,
    pub demo: bool,
    pub context_name: String,
    pub cluster_url: String,
    pub server_version: String,
    pub user_aliases: Vec<(String, String)>,
    pub history: Vec<(ResourceDef, Scope, Option<SpecialView>)>,
    pub forward_history: Vec<(ResourceDef, Scope, Option<SpecialView>)>,
    pub command_history: Vec<String>,
    pub command_history_idx: Option<usize>,
    pub favorite_namespaces: Vec<String>,
    pub workload_resources: Vec<String>,
    completion_state: Option<(String, usize)>,
    /// Backing object for synthetic views (e.g. pod behind containers).
    pub synthetic_context: Option<Value>,
    pub palette: crate::config::Palette,
    pub plugins: Vec<crate::config::Plugin>,
    pub hotkeys: Vec<crate::config::Hotkey>,
    pub marked: std::collections::HashSet<String>,
    pub views: Vec<crate::config::CustomView>,
    pub metrics: std::collections::HashMap<String, (String, String)>,
    pub headless: bool,
    pub logoless: bool,
    pub crumbsless: bool,
    pub loading: bool,
    pub keybindings: Vec<(String, String)>,
    pub splash: bool,
    pub gauges: String,
    pub toast: Option<String>,
    pub sel_start: Option<usize>,
    pub sel_end: Option<usize>,
}

/// Workload kind name -> resource name; unknown kinds pass through
/// (configurable workload resources use their resource name as kind).
fn resource_for_kind(kind: &str) -> &str {
    match kind {
        "Deployment" => "deployments",
        "StatefulSet" => "statefulsets",
        "DaemonSet" => "daemonsets",
        "ReplicaSet" => "replicasets",
        "Job" => "jobs",
        "CronJob" => "cronjobs",
        other => other,
    }
}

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
            demo: false,
            context_name: String::new(),
            cluster_url: String::new(),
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

    /// Indices into `rows` after filter + sort, in display order.
    pub fn visible_indices(&self) -> Vec<usize> {
        let mut idx: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, obj)| matches_filter(obj, &self.filter))
            .map(|(i, _)| i)
            .collect();
        if let Some(col) = self.sort_col {
            let now = now_unix();
            let all_ns = self.all_namespaces();
            idx.sort_by(|&a, &b| {
                let ra = row_for(&self.def, &self.rows[a], all_ns, now);
                let rb = row_for(&self.def, &self.rows[b], all_ns, now);
                let va = ra.get(col).cloned().unwrap_or_default();
                let vb = rb.get(col).cloned().unwrap_or_default();
                let ord = natural_cmp(&va, &vb);
                if self.sort_reverse {
                    ord.reverse()
                } else {
                    ord
                }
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

    fn clamp_selection(&mut self) {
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

    fn push_history(&mut self) {
        self.history
            .push((self.def.clone(), self.scope.clone(), self.special));
        if self.history.len() > 50 {
            self.history.remove(0);
        }
        self.forward_history.clear();
    }

    fn apply_history_entry(&mut self, entry: (ResourceDef, Scope, Option<SpecialView>)) -> Action {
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

    fn go_back(&mut self) -> Action {
        if let Some(entry) = self.history.pop() {
            self.forward_history
                .push((self.def.clone(), self.scope.clone(), self.special));
            return self.apply_history_entry(entry);
        }
        Action::None
    }

    fn go_forward(&mut self) -> Action {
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
                self.rows.clear();
                self.selected = 0;
                self.filter.clear();
                Action::Load
            }
            Resolved::Special(special) => self.goto_special(special),
        }
    }

    pub fn goto_special(&mut self, special: SpecialView) -> Action {
        self.marked.clear();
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

    fn goto_command(&mut self, input: &str) -> Action {
        let mut parts = input.split_whitespace();
        let Some(cmd) = parts.next() else {
            return Action::None;
        };
        // `:po kube-system` scopes to a namespace; `:ns default` too.
        if let Some(ns) = parts.next() {
            if ns == "all" {
                self.scope = Scope::All;
            } else {
                self.scope = Scope::Namespace(ns.to_string());
            }
        }
        match resolve(cmd, &self.user_aliases) {
            Some(resolved) => self.goto(resolved),
            None => {
                // Unknown word: treat as a resource name for discovery in
                // main (CRDs). Encode as dynamic v1 guess; main refines.
                self.goto(Resolved::Dynamic(Gvr::new("", "v1", cmd)))
            }
        }
    }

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
        // Keybinding overrides: pressed key -> canonical key.
        let pressed = key_name(key);
        let key = match self
            .keybindings
            .iter()
            .find(|(from, _)| from.eq_ignore_ascii_case(&pressed))
        {
            Some((_, to)) => parse_key_name(to).unwrap_or(key),
            None => key,
        };
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Quit;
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
                    return Action::None;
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
                | Mode::Prompt { input, .. } => {
                    input.clear();
                    if matches!(self.mode, Mode::Filter { .. }) {
                        self.filter.clear();
                        self.clamp_selection();
                    }
                    return Action::None;
                }
                _ => {}
            }
        }
        match &self.mode {
            Mode::Command { .. } => return self.on_key_command(key),
            Mode::Filter { .. } => return self.on_key_filter(key),
            Mode::Text { .. } => return self.on_key_text(key),
            Mode::Logs { .. } => return self.on_key_logs(key),
            Mode::Picker { .. } => return self.on_key_picker(key),
            Mode::ConfirmDelete => return self.on_key_confirm(key),
            Mode::ConfirmAction { .. } => return self.on_key_confirm_action(key),
            Mode::ConfirmPlugin { .. } => return self.on_key_confirm_plugin(key),
            Mode::ConfirmNodeShell { .. } => {
                self.mode = Mode::Table;
                return match key.code {
                    KeyCode::Char('y') | KeyCode::Enter => Action::NodeShell,
                    _ => {
                        self.status = "cancelled".into();
                        Action::None
                    }
                };
            }
            Mode::Scale { .. } => return self.on_key_scale(key),
            Mode::PortForward { .. } => return self.on_key_port_forward(key),
            Mode::Prompt { .. } => return self.on_key_prompt(key),
            Mode::Table => {}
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
                if !self.marked.is_empty() {
                    if self.readonly {
                        self.status = "read-only mode: delete disabled".into();
                        return Action::None;
                    }
                    return self.confirm_mutation(Mutation::Kill);
                }
                return self.request_delete();
            }
            KeyCode::Char('k') if ctrl => return self.request_delete(),
            KeyCode::Char('r') if ctrl => {
                if let Some((resource, namespace, name)) = self.workload_target() {
                    if self.readonly {
                        self.status = "read-only mode: restart disabled".into();
                        return Action::None;
                    }
                    return Action::WorkloadRestart {
                        resource,
                        namespace,
                        name,
                    };
                }
                return self.request_mutation(Mutation::Restart);
            }
            KeyCode::Char('s') if ctrl => return Action::ScreenDump,
            _ => {}
        }
        if let Some(action) = self.match_plugin_or_hotkey(key) {
            return action;
        }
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
            KeyCode::Char('?') => return self.goto_special(SpecialView::Help),
            KeyCode::Esc => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.clamp_selection();
                } else {
                    return self.go_back();
                }
            }
            KeyCode::Char('[') => return self.go_back(),
            KeyCode::Char(']') => return self.go_forward(),
            KeyCode::Char('-') => return self.go_back(),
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
                return Action::CycleContext(1);
            }
            KeyCode::Left if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Action::CycleContext(-1);
            }
            KeyCode::Char('g') => self.selected = 0,
            KeyCode::Char('G') => {
                let count = self.visible_count();
                if count > 0 {
                    self.selected = count - 1;
                }
            }
            KeyCode::Char('n') => return Action::PickNamespace,
            KeyCode::Char('0') => {
                self.scope = Scope::All;
                self.status = "all namespaces".into();
                return Action::Load;
            }
            KeyCode::Enter => return self.on_enter(),
            KeyCode::Char('d') => {
                if self.selected_obj().is_some() || self.synthetic_context.is_some() {
                    return Action::DescribeEvents;
                }
            }
            KeyCode::Char('Y') => {
                if let Some(obj) = self.target_obj() {
                    let ns = obj_namespace(&obj);
                    let text = if ns.is_empty() {
                        obj_name(&obj).to_string()
                    } else {
                        format!("{ns}/{}", obj_name(&obj))
                    };
                    self.status = format!("copied {text}");
                    return Action::Copy(text);
                }
            }
            KeyCode::Char('y') => self.show_yaml(),
            KeyCode::Char('x') if self.def.gvr.resource == "secrets" => {
                if self.readonly {
                    self.status = "read-only mode: secret decode disabled".into();
                } else if let Some(obj) = self.selected_obj().cloned() {
                    let decoded = decode_secret_data(&obj);
                    let yaml = serde_yaml_ng::to_string(&decoded)
                        .unwrap_or_else(|_| format!("{decoded:#}"));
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
                    return Action::EditSelected;
                }
            }
            KeyCode::Char('l') => {
                if let Some((_, namespace, name)) = self.workload_target() {
                    self.scope = Scope::Namespace(namespace);
                    if let Some(resolved) = resolve("pods", &self.user_aliases) {
                        let action = self.goto(resolved);
                        self.filter = name;
                        return action;
                    }
                }
                if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    return self.pick_container(PickerPurpose::Logs);
                }
                self.status = "logs are available on pods".into();
            }
            KeyCode::Char('p') => {
                if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    return Action::ShowLogs {
                        previous: true,
                        container: None,
                    };
                }
            }
            KeyCode::Char('a') => {
                if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    if self.readonly {
                        self.status = "read-only mode: attach disabled".into();
                    } else {
                        return self.pick_container(PickerPurpose::Attach);
                    }
                }
            }
            KeyCode::Char('s') => {
                if let Some((resource, namespace, name)) = self.workload_target() {
                    if self.readonly {
                        self.status = "read-only mode: scale disabled".into();
                    } else if matches!(
                        resource.as_str(),
                        "deployments" | "statefulsets" | "replicasets"
                    ) {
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
                            .and_then(|o| o.pointer("/spec/replicas"))
                            .and_then(|v| v.as_u64())
                            .map(|n| n.to_string())
                            .unwrap_or_default();
                        self.mode = Mode::Scale {
                            input: String::new(),
                            current,
                        };
                    }
                } else if self.def.gvr.resource == "pods" && self.selected_obj().is_some() {
                    if self.readonly {
                        self.status = "read-only mode: shell disabled".into();
                    } else {
                        return self.pick_container(PickerPurpose::Shell);
                    }
                } else if self.def.gvr.resource == "nodes" && self.selected_obj().is_some() {
                    if self.readonly {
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
                        };
                    }
                } else {
                    self.status =
                        "scale works on deployments/statefulsets/replicasets; shell works on pods"
                            .into();
                }
            }
            KeyCode::Char('b') => {
                if self.def.gvr.resource == "services" && self.selected_obj().is_some() {
                    let obj = self.selected_obj().cloned().unwrap();
                    let port = obj
                        .pointer("/spec/ports/0/port")
                        .and_then(Value::as_u64)
                        .unwrap_or(80);
                    self.mode = Mode::Prompt {
                        label: "Benchmark URL".into(),
                        input: format!(
                            "http://{}.{}.svc:{port}/",
                            obj_name(&obj),
                            obj_namespace(&obj)
                        ),
                        kind: PromptKind::Benchmark,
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
                    } else {
                        let port = self.default_forward_port();
                        self.mode = Mode::PortForward {
                            input: String::new(),
                            hint: format!("{port}:{port}"),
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
                        .and_then(|o| o.pointer("/spec/unschedulable"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    return self.request_mutation(Mutation::Cordon(!unschedulable));
                }
                self.status = "cordon works on nodes".into();
            }
            KeyCode::Char('D') => {
                if self.def.gvr.resource == "nodes" {
                    return self.confirm_mutation(Mutation::Drain);
                }
                self.status = "drain works on nodes".into();
            }
            KeyCode::Char('K') => return self.confirm_mutation(Mutation::Kill),
            KeyCode::Char('t') => match self.def.gvr.resource.as_str() {
                "cronjobs" => return self.request_mutation(Mutation::TriggerCronJob),
                "jobs" => return self.request_mutation(Mutation::RerunJob),
                _ => self.status = "t triggers cronjobs / reruns jobs".into(),
            },
            KeyCode::Char('u') => {
                if self.def.gvr.resource == "cronjobs" {
                    return self.request_mutation(Mutation::ToggleSuspendCronJob);
                }
                self.status = "u suspends/resumes cronjobs".into();
            }
            KeyCode::Char(c @ '1'..='9') => {
                let idx = c as usize - '1' as usize;
                if let Some(ns) = self.favorite_namespaces.get(idx).cloned() {
                    self.scope = Scope::Namespace(ns.clone());
                    self.status = format!("namespace: {ns}");
                    return Action::Load;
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
                    };
                }
            }
            KeyCode::Char('A') => {
                if self.readonly {
                    self.status = "read-only mode: annotate disabled".into();
                } else if self.target_obj().is_some() {
                    self.mode = Mode::Prompt {
                        label: "Annotate key=value".into(),
                        input: String::new(),
                        kind: PromptKind::Annotate,
                    };
                }
            }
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
                        return Action::None;
                    }
                    return Action::HelmRollback;
                }
                if self.def.gvr.resource == "deployments" {
                    return self.confirm_mutation(Mutation::Rollback);
                }
                self.status = "rollback works on deployments".into();
            }
            KeyCode::Char('r') => return Action::Load,
            KeyCode::Char('S') => {
                let cols = self.columns().len();
                if cols > 0 {
                    let next = match self.sort_col {
                        None => Some(0),
                        Some(c) if c + 1 < cols => Some(c + 1),
                        Some(_) => None,
                    };
                    self.sort_col = next;
                    self.status = match next {
                        Some(c) => format!("sort: {}", self.columns()[c]),
                        None => "sort: name".into(),
                    };
                }
            }
            KeyCode::Char('R') => {
                self.sort_reverse = !self.sort_reverse;
            }
            _ => {}
        }
        Action::None
    }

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

    fn on_enter(&mut self) -> Action {
        match self.special {
            Some(SpecialView::Contexts) => {
                if let Some(row) = self.selected_synthetic()
                    && let Some(name) = row.first()
                {
                    return Action::SwitchContext(name.clone());
                }
                Action::None
            }
            Some(SpecialView::Containers) => {
                if let Some(row) = self.selected_synthetic()
                    && let Some(container) = row.first().cloned()
                {
                    return Action::ShowLogs {
                        previous: false,
                        container: Some(container),
                    };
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
                        return action;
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
                    self.push_history();
                    self.special = Some(SpecialView::HelmHistory);
                    self.selected = 0;
                    return Action::Load;
                }
                Action::None
            }
            Some(SpecialView::HelmHistory) => Action::HelmValues,
            Some(SpecialView::Rbac) | Some(SpecialView::Users) | Some(SpecialView::Groups) => {
                Action::RbacPolicy
            }
            Some(SpecialView::Scans) => Action::ScanImage,
            Some(SpecialView::Aliases) => {
                if let Some(row) = self.selected_synthetic()
                    && let Some(target) = row.get(1).cloned()
                {
                    return self.goto_command(&target);
                }
                Action::None
            }
            Some(_) => Action::None,
            None => {
                // Enter on a namespace warps into it (k9s behavior).
                if self.def.gvr.resource == "namespaces" {
                    if let Some(obj) = self.selected_obj() {
                        let ns = obj_name(obj).to_string();
                        self.scope = Scope::Namespace(ns.clone());
                        self.status = format!("namespace: {ns}");
                        if let Some(resolved) = resolve("pods", &self.user_aliases) {
                            return self.goto(resolved);
                        }
                    }
                    return Action::None;
                }
                // Enter on a pod shows its containers (k9s behavior).
                if self.def.gvr.resource == "pods" {
                    if let Some(obj) = self.selected_obj().cloned() {
                        self.push_history();
                        self.special = Some(SpecialView::Containers);
                        self.synthetic_context = Some(obj);
                        self.selected = 0;
                        self.filter.clear();
                        return Action::Load;
                    }
                    return Action::None;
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
                            return action;
                        }
                    }
                    return Action::None;
                }
                self.show_yaml();
                Action::None
            }
        }
    }

    fn request_mutation(&mut self, mutation: Mutation) -> Action {
        if self.readonly {
            self.status = format!("read-only mode: {} disabled", mutation.label());
            return Action::None;
        }
        if self.target_obj().is_none() {
            return Action::None;
        }
        let resource = self.def.gvr.resource.as_str();
        let ok = match &mutation {
            Mutation::Restart => matches!(resource, "deployments" | "statefulsets" | "daemonsets"),
            Mutation::Cordon(_) | Mutation::Drain => resource == "nodes",
            Mutation::Kill => true,
            Mutation::TriggerCronJob | Mutation::ToggleSuspendCronJob => resource == "cronjobs",
            Mutation::RerunJob => resource == "jobs",
            Mutation::Rollback => resource == "deployments",
            Mutation::Label { .. } => true,
            Mutation::SetImage(_) => {
                matches!(resource, "deployments" | "statefulsets" | "daemonsets")
            }
        };
        if !ok {
            self.status = format!("{} not available on {resource}", mutation.label());
            return Action::None;
        }
        Action::Mutate(mutation)
    }

    fn confirm_mutation(&mut self, mutation: Mutation) -> Action {
        if self.readonly {
            self.status = format!("read-only mode: {} disabled", mutation.label());
            return Action::None;
        }
        if let Some(obj) = self.target_obj() {
            self.mode = Mode::ConfirmAction {
                label: format!(
                    "{} {}/{}?",
                    mutation.label(),
                    obj_namespace(&obj),
                    obj_name(&obj)
                ),
                mutation,
            };
        }
        Action::None
    }

    fn on_key_confirm_action(&mut self, key: KeyEvent) -> Action {
        let Mode::ConfirmAction { mutation, .. } = &self.mode else {
            return Action::None;
        };
        let mutation = mutation.clone();
        self.mode = Mode::Table;
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                if mutation == Mutation::Kill && !self.marked.is_empty() {
                    Action::BulkDelete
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

    fn on_key_confirm_plugin(&mut self, key: KeyEvent) -> Action {
        let Mode::ConfirmPlugin { idx, .. } = &self.mode else {
            return Action::None;
        };
        let idx = *idx;
        self.mode = Mode::Table;
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => Action::RunPlugin(idx),
            _ => {
                self.status = "cancelled".into();
                Action::None
            }
        }
    }

    fn request_delete(&mut self) -> Action {
        if self.readonly {
            self.status = "read-only mode: delete disabled".into();
            return Action::None;
        }
        if self.selected_obj().is_some() {
            self.mode = Mode::ConfirmDelete;
        }
        Action::None
    }

    fn show_yaml(&mut self) {
        if let Some(obj) = self.selected_obj().cloned() {
            let title = format!(
                "{} {}/{}",
                self.def.kind,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            let yaml = serde_yaml_ng::to_string(&clean_for_display(&obj))
                .unwrap_or_else(|_| format!("{obj:#}"));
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
        if let Some(obj) = self.selected_obj().cloned() {
            let title = format!(
                "Describe {} {}/{}",
                self.def.kind,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            self.mode = Mode::Text {
                title,
                lines: describe_lines(&self.def, &obj),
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
            .and_then(|obj| obj.pointer("/spec/containers"))
            .and_then(Value::as_array)
            .map(|containers| {
                containers
                    .iter()
                    .filter_map(|c| c.get("name").and_then(Value::as_str))
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn pick_container(&mut self, purpose: PickerPurpose) -> Action {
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
                };
                Action::None
            }
        }
    }

    fn on_key_picker(&mut self, key: KeyEvent) -> Action {
        let Mode::Picker {
            items,
            selected,
            purpose,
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
                self.mode = Mode::Table;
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

    fn on_key_logs(&mut self, key: KeyEvent) -> Action {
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
            return Action::None;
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
            return Action::None;
        }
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
                return Action::ReloadLogs {
                    all_containers: false,
                    timestamps: *timestamps,
                    since_seconds: *since_seconds,
                };
            }
            KeyCode::Char('a') => {
                return Action::ReloadLogs {
                    all_containers: true,
                    timestamps: *timestamps,
                    since_seconds: *since_seconds,
                };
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
                return Action::ReloadLogs {
                    all_containers: false,
                    timestamps: *timestamps,
                    since_seconds: *since_seconds,
                };
            }
            KeyCode::Char('/') => {
                *searching = true;
                search.clear();
            }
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
            KeyCode::Char('s') => return Action::SaveLogs,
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
            _ => {}
        }
        Action::None
    }

    /// Drag selection in text/logs: phase 0=down,1=drag,2=up(copy).
    pub fn mouse_select(&mut self, line: usize, phase: u8) -> Action {
        let lines = match &self.mode {
            Mode::Text { lines, .. } => lines.clone(),
            Mode::Logs { lines, .. } => lines.clone(),
            _ => return Action::None,
        };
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
            lines.extend(new_lines);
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
        };
    }

    /// Apply one watch event to the current rows. Returns false when the
    /// watch is broken (ERROR / gone) and the caller should relist.
    pub fn apply_watch_event(&mut self, event: &Value) -> bool {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "BOOKMARK" => true,
            "ERROR" => false,
            "ADDED" | "MODIFIED" => {
                if let Some(obj) = event.get("object") {
                    let key = object_key(obj);
                    if let Some(existing) = self.rows.iter_mut().find(|o| object_key(o) == key) {
                        *existing = obj.clone();
                    } else {
                        self.rows.push(obj.clone());
                    }
                    self.clamp_selection();
                }
                true
            }
            "DELETED" => {
                if let Some(obj) = event.get("object") {
                    let key = object_key(obj);
                    self.rows.retain(|o| object_key(o) != key);
                    self.clamp_selection();
                }
                true
            }
            _ => true,
        }
    }

    fn default_forward_port(&self) -> u16 {
        let Some(obj) = self.selected_obj() else {
            return 8080;
        };
        // Service port, else first container port, else 8080.
        if let Some(port) = obj.pointer("/spec/ports/0/port").and_then(Value::as_u64) {
            return port as u16;
        }
        if let Some(port) = obj
            .pointer("/spec/containers/0/ports/0/containerPort")
            .and_then(Value::as_u64)
        {
            return port as u16;
        }
        8080
    }

    fn on_key_port_forward(&mut self, key: KeyEvent) -> Action {
        let Mode::PortForward { input, hint } = &mut self.mode else {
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
                self.mode = Mode::Table;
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

    fn on_key_prompt(&mut self, key: KeyEvent) -> Action {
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

    fn match_plugin_or_hotkey(&mut self, key: KeyEvent) -> Option<Action> {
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

    fn on_key_command(&mut self, key: KeyEvent) -> Action {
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

    fn on_key_filter(&mut self, key: KeyEvent) -> Action {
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

    fn on_key_text(&mut self, key: KeyEvent) -> Action {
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
                let yaml = serde_yaml_ng::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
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
                let yaml = serde_yaml_ng::to_string(&obj).unwrap_or_else(|_| format!("{obj:#}"));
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

    fn on_key_confirm(&mut self, key: KeyEvent) -> Action {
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

    fn on_key_scale(&mut self, key: KeyEvent) -> Action {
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

/// Decode base64 `data:` values (secrets) for display.
pub fn decode_secret_data(obj: &Value) -> Value {
    let mut out = clean_for_display(obj);
    if let Some(data) = out.get_mut("data").and_then(Value::as_object_mut) {
        for (_, value) in data.iter_mut() {
            if let Some(encoded) = value.as_str()
                && let Some(decoded) = base64_decode(encoded)
            {
                *value = Value::String(String::from_utf8_lossy(&decoded).into_owned());
            }
        }
    }
    out
}

pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut vals = Vec::new();
    for c in input.bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        vals.push(TABLE.iter().position(|&t| t == c)? as u32);
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        let mut acc: u32 = 0;
        for (i, v) in chunk.iter().enumerate() {
            acc |= v << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

/// k9s shortcut name for a key event: "Shift-L", "Ctrl-X", or the char.
pub fn key_name(key: KeyEvent) -> String {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char(c) if ctrl => format!("Ctrl-{}", c.to_ascii_uppercase()),
        KeyCode::Char(c) if c.is_ascii_uppercase() => format!("Shift-{c}"),
        KeyCode::Char(c) => c.to_string(),
        _ => String::new(),
    }
}

pub fn object_key(obj: &Value) -> String {
    if let Some(uid) = obj.pointer("/metadata/uid").and_then(Value::as_str) {
        return uid.to_string();
    }
    format!("{}/{}", obj_namespace(obj), obj_name(obj))
}

/// Parse a k8s-ish quantity for sorting: 250m, 0.5, 10Gi, 128Mi, 50%.
fn parse_quantity(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches('%');
    for (suffix, mult) in [
        ("Ki", 1024.0),
        ("Mi", 1024.0_f64.powi(2)),
        ("Gi", 1024.0_f64.powi(3)),
        ("Ti", 1024.0_f64.powi(4)),
        ("K", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("m", 0.001),
    ] {
        if let Some(num) = s.strip_suffix(suffix) {
            return num.parse::<f64>().ok().map(|v| v * mult);
        }
    }
    s.parse::<f64>().ok()
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_quantity(a), parse_quantity(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.cmp(b),
    }
}

/// Strip managedFields etc. for YAML display, like k9s does by default.
pub fn clean_for_display(obj: &Value) -> Value {
    let mut obj = obj.clone();
    if let Some(meta) = obj.get_mut("metadata").and_then(Value::as_object_mut) {
        meta.remove("managedFields");
    }
    obj
}

/// A kubectl-describe-flavored summary. Full describe parity (events,
/// per-kind sections) is tracked in PARITY.md.
pub fn describe_lines(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("Name:         {}", obj_name(obj)));
    let ns = obj_namespace(obj);
    if !ns.is_empty() {
        lines.push(format!("Namespace:    {ns}"));
    }
    lines.push(format!(
        "Kind:         {} ({})",
        def.kind,
        def.gvr.to_string_k9s()
    ));
    if let Some(created) = obj
        .pointer("/metadata/creationTimestamp")
        .and_then(Value::as_str)
    {
        lines.push(format!("Created:      {created}"));
    }
    if let Some(labels) = obj.pointer("/metadata/labels").and_then(Value::as_object) {
        if labels.is_empty() {
            lines.push("Labels:       <none>".into());
        } else {
            for (idx, (k, v)) in labels.iter().enumerate() {
                let prefix = if idx == 0 {
                    "Labels:       "
                } else {
                    "              "
                };
                lines.push(format!("{prefix}{k}={}", v.as_str().unwrap_or("")));
            }
        }
    }
    if let Some(owners) = obj
        .pointer("/metadata/ownerReferences")
        .and_then(Value::as_array)
    {
        for owner in owners {
            lines.push(format!(
                "Controlled By: {}/{}",
                owner.get("kind").and_then(Value::as_str).unwrap_or(""),
                owner.get("name").and_then(Value::as_str).unwrap_or("")
            ));
        }
    }
    lines.extend(describe_sections(def, obj));
    lines.push(String::new());
    lines.push("Status:".into());
    if let Some(status) = obj.get("status") {
        let yaml = serde_yaml_ng::to_string(status).unwrap_or_default();
        for line in yaml.lines() {
            lines.push(format!("  {line}"));
        }
    } else {
        lines.push("  <none>".into());
    }
    lines.push(String::new());
    lines.push("Spec:".into());
    if let Some(spec) = obj.get("spec") {
        let yaml = serde_yaml_ng::to_string(spec).unwrap_or_default();
        for line in yaml.lines() {
            lines.push(format!("  {line}"));
        }
    } else {
        lines.push("  <none>".into());
    }
    lines
}

pub fn help_lines() -> Vec<String> {
    [
        "k9s-oxide key bindings (k9s-compatible subset; see PARITY.md)",
        "",
        "  :              command mode (e.g. :po, :deploy, :ns, :ctx, :quit)",
        "  /              filter (substring, or label=value, or -l label=value)",
        "  ?              this help",
        "  ctrl-c         quit",
        "  esc / [        back",
        "  j/k, arrows    move        g/G  top/bottom    pgup/pgdn  page",
        "  enter          drill in (namespace -> pods, workload -> pods, else YAML)",
        "  d              describe    y    YAML          e  edit ($EDITOR)",
        "  l              pod logs (follow)   p  previous logs",
        "  s              shell (pods) / scale (workloads)   a  attach",
        "  ctrl-d/ctrl-k  delete (with confirm; disabled in read-only)",
        "  f              port-forward pod/service (local:remote), :pf lists",
        "  ctrl-r restart rollout   c cordon/uncordon node   D drain node",
        "  K kill (force)   t trigger cronjob/rerun job   u suspend cronjob",
        "  Y copy name    ctrl-s screen dump   [ ] back/forward   - last view",
        "  1-9 favorite namespaces   filter: !inverse re:regex fz:fuzzy -l k=v",
        "  space mark rows, ctrl-d bulk delete   L label   A annotate",
        "  i set image   B rollback deployment   :pulse :xray :rbac :helm",
        "  0              all namespaces",
        "  r              refresh now",
        "  S              cycle sort column    R  reverse sort",
        "  ctrl-a         aliases     ctrl-e  toggle header   ctrl-g  toggle crumbs",
        "",
        "Commands: any resource or alias (po, svc, deploy, sts, ds, job, cj,",
        "cm, sec, ing, ns, no, pvc, pv, sa, crd, ...), full GVRs",
        "(apps/v1/deployments), CRDs by name, plus aliases, contexts, help,",
        "quit. `:po kube-system` scopes to a namespace; `:po all` is all.",
        "",
        "Views: :pulse :xray :rbac :helm :workloads :containers :pf",
        "Logs: t timestamps, a all-containers, w wrap, / search, s save, 1 since",
        "b benchmark service   mouse: scroll/click, drag-select in text/logs",
        "ctrl-u clear input   * mark all   shift-up/down page",
        "ctrl-left/right cycle contexts   double-click row = enter",
        "Text: / search, n/N next/prev, m managedFields, x decode secret",
    ]
    .iter()
    .map(|l| l.to_string())
    .collect()
}

fn yaml_section(lines: &mut Vec<String>, title: &str, value: Option<&Value>) {
    if let Some(value) = value {
        lines.push(String::new());
        lines.push(format!("{title}:"));
        let yaml = serde_yaml_ng::to_string(value).unwrap_or_default();
        for line in yaml.lines() {
            lines.push(format!("  {line}"));
        }
    }
}

/// Per-kind describe sections (kubectl describe style highlights).
pub fn describe_sections(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    match def.gvr.resource.as_str() {
        "pods" => {
            yaml_section(&mut lines, "Containers", obj.pointer("/spec/containers"));
            yaml_section(
                &mut lines,
                "Init Containers",
                obj.pointer("/spec/initContainers"),
            );
            yaml_section(&mut lines, "Conditions", obj.pointer("/status/conditions"));
            yaml_section(&mut lines, "Volumes", obj.pointer("/spec/volumes"));
            if let Some(node) = obj.pointer("/spec/nodeName").and_then(Value::as_str) {
                lines.push(format!("Node:         {node}"));
            }
            if let Some(ip) = obj.pointer("/status/podIP").and_then(Value::as_str) {
                lines.push(format!("IP:           {ip}"));
            }
        }
        "services" => {
            yaml_section(&mut lines, "Ports", obj.pointer("/spec/ports"));
            yaml_section(&mut lines, "Selector", obj.pointer("/spec/selector"));
            if let Some(ip) = obj.pointer("/spec/clusterIP").and_then(Value::as_str) {
                lines.push(format!("ClusterIP:    {ip}"));
            }
        }
        "deployments" | "statefulsets" | "daemonsets" | "replicasets" => {
            yaml_section(&mut lines, "Strategy", obj.pointer("/spec/strategy"));
            yaml_section(
                &mut lines,
                "Pod Template Containers",
                obj.pointer("/spec/template/spec/containers"),
            );
            yaml_section(&mut lines, "Conditions", obj.pointer("/status/conditions"));
        }
        "nodes" => {
            yaml_section(&mut lines, "Capacity", obj.pointer("/status/capacity"));
            yaml_section(
                &mut lines,
                "Allocatable",
                obj.pointer("/status/allocatable"),
            );
            yaml_section(&mut lines, "Conditions", obj.pointer("/status/conditions"));
            yaml_section(&mut lines, "Taints", obj.pointer("/spec/taints"));
            yaml_section(&mut lines, "Addresses", obj.pointer("/status/addresses"));
        }
        "ingresses" => {
            yaml_section(&mut lines, "Rules", obj.pointer("/spec/rules"));
            yaml_section(&mut lines, "TLS", obj.pointer("/spec/tls"));
            yaml_section(
                &mut lines,
                "Load Balancer",
                obj.pointer("/status/loadBalancer"),
            );
        }
        "persistentvolumeclaims" | "persistentvolumes" => {
            yaml_section(&mut lines, "Capacity", obj.pointer("/status/capacity"));
            yaml_section(&mut lines, "Access Modes", obj.pointer("/spec/accessModes"));
            yaml_section(
                &mut lines,
                "Storage Class",
                obj.pointer("/spec/storageClassName"),
            );
        }
        "jobs" => {
            yaml_section(&mut lines, "Conditions", obj.pointer("/status/conditions"));
            yaml_section(
                &mut lines,
                "Pod Template Containers",
                obj.pointer("/spec/template/spec/containers"),
            );
        }
        "cronjobs" => {
            if let Some(schedule) = obj.pointer("/spec/schedule").and_then(Value::as_str) {
                lines.push(format!("Schedule:     {schedule}"));
            }
            yaml_section(&mut lines, "Active Jobs", obj.pointer("/status/active"));
        }
        "secrets" | "configmaps" => {
            if let Some(data) = obj.get("data").and_then(Value::as_object) {
                lines.push(String::new());
                lines.push("Data keys:".into());
                for key in data.keys() {
                    lines.push(format!("  {key}"));
                }
            }
        }
        "roles" | "clusterroles" => {
            yaml_section(&mut lines, "Rules", obj.get("rules"));
        }
        "rolebindings" | "clusterrolebindings" => {
            yaml_section(&mut lines, "Role Ref", obj.get("roleRef"));
            yaml_section(&mut lines, "Subjects", obj.get("subjects"));
        }
        "horizontalpodautoscalers" => {
            yaml_section(
                &mut lines,
                "Scale Target",
                obj.pointer("/spec/scaleTargetRef"),
            );
            yaml_section(&mut lines, "Metrics", obj.pointer("/spec/metrics"));
            yaml_section(&mut lines, "Conditions", obj.pointer("/status/conditions"));
        }
        _ => {}
    }
    lines
}

/// Popeye-style lint checks over a set of objects. Returns issue lines.
pub fn sanitize(def: &ResourceDef, objects: &[Value]) -> Vec<Vec<String>> {
    let mut issues = Vec::new();
    let mut push = |obj: &Value, level: &str, issue: &str| {
        issues.push(vec![
            level.to_string(),
            crate::resource::obj_namespace(obj).to_string(),
            crate::resource::obj_name(obj).to_string(),
            issue.to_string(),
        ]);
    };
    for obj in objects {
        match def.gvr.resource.as_str() {
            "pods" => {
                if let Some(containers) = obj.pointer("/spec/containers").and_then(Value::as_array)
                {
                    for container in containers {
                        let name = container.get("name").and_then(Value::as_str).unwrap_or("");
                        let image = container.get("image").and_then(Value::as_str).unwrap_or("");
                        if image.ends_with(":latest") || !image.contains(':') {
                            push(
                                obj,
                                "WARN",
                                &format!("container {name} uses unpinned image {image}"),
                            );
                        }
                        if container.pointer("/resources/limits").is_none() {
                            push(
                                obj,
                                "WARN",
                                &format!("container {name} has no resource limits"),
                            );
                        }
                        if container.pointer("/resources/requests").is_none() {
                            push(
                                obj,
                                "INFO",
                                &format!("container {name} has no resource requests"),
                            );
                        }
                        if container.get("livenessProbe").is_none() {
                            push(
                                obj,
                                "INFO",
                                &format!("container {name} has no liveness probe"),
                            );
                        }
                        if container.get("readinessProbe").is_none() {
                            push(
                                obj,
                                "INFO",
                                &format!("container {name} has no readiness probe"),
                            );
                        }
                        if container
                            .pointer("/securityContext/runAsUser")
                            .and_then(Value::as_u64)
                            == Some(0)
                        {
                            push(obj, "WARN", &format!("container {name} runs as root"));
                        }
                    }
                }
                let restarts: u64 = obj
                    .pointer("/status/containerStatuses")
                    .and_then(Value::as_array)
                    .map(|statuses| {
                        statuses
                            .iter()
                            .filter_map(|s| s.get("restartCount").and_then(Value::as_u64))
                            .sum()
                    })
                    .unwrap_or(0);
                if restarts > 5 {
                    push(obj, "WARN", &format!("high restart count ({restarts})"));
                }
            }
            "services" => {
                if obj.pointer("/spec/selector").is_none()
                    && obj.pointer("/spec/type").and_then(Value::as_str) != Some("ExternalName")
                {
                    push(obj, "WARN", "service has no selector");
                }
            }
            "deployments" | "statefulsets" => {
                if obj.pointer("/spec/replicas").and_then(Value::as_u64) == Some(1) {
                    push(obj, "INFO", "single replica (no HA)");
                }
                if obj
                    .pointer("/spec/template/spec/containers/0/resources/limits")
                    .is_none()
                {
                    push(obj, "WARN", "pod template has no resource limits");
                }
            }
            "namespaces"
                if obj.pointer("/status/phase").and_then(Value::as_str) == Some("Terminating") =>
            {
                push(obj, "WARN", "namespace stuck terminating");
            }
            _ => {}
        }
    }
    issues
}

/// Parse "Shift-L", "Ctrl-X", or a single char into a key event.
pub fn parse_key_name(name: &str) -> Option<KeyEvent> {
    use crossterm::event::{KeyEventKind, KeyEventState};
    let (code, modifiers) = if let Some(rest) = name.strip_prefix("Ctrl-") {
        (
            KeyCode::Char(rest.chars().next()?.to_ascii_lowercase()),
            KeyModifiers::CONTROL,
        )
    } else if let Some(rest) = name.strip_prefix("Shift-") {
        (
            KeyCode::Char(rest.chars().next()?.to_ascii_uppercase()),
            KeyModifiers::SHIFT,
        )
    } else if name.chars().count() == 1 {
        (KeyCode::Char(name.chars().next()?), KeyModifiers::NONE)
    } else {
        return None;
    };
    Some(KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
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

    fn app_with_pods() -> App {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(vec![
            json!({"metadata": {"name": "b-pod", "namespace": "default"}}),
            json!({"metadata": {"name": "a-pod", "namespace": "default"}}),
        ]);
        app
    }

    #[test]
    fn scale_and_pf_hints_do_not_append() {
        // Regression: prefilled scale "3" + typing "0" scaled to 30.
        let mut app = app_with_pods();
        app.mode = Mode::Scale {
            input: String::new(),
            current: "3".into(),
        };
        app.on_key(key(KeyCode::Char('0')));
        let action = app.on_key(key(KeyCode::Enter));
        assert!(matches!(action, Action::ScaleSelected(0)));
        // Port-forward: empty input uses hint, typed replaces it.
        app.mode = Mode::PortForward {
            input: String::new(),
            hint: "8080:80".into(),
        };
        let action = app.on_key(key(KeyCode::Enter));
        assert!(matches!(
            action,
            Action::PortForward {
                local: 8080,
                remote: 80
            }
        ));
        app.mode = Mode::PortForward {
            input: "0:80".into(),
            hint: "8080:80".into(),
        };
        let action = app.on_key(key(KeyCode::Enter));
        assert!(matches!(action, Action::None));
    }

    #[test]
    fn enter_in_pulse_does_not_jump_to_containers() {
        let mut app = app_with_pods();
        app.special = Some(SpecialView::Pulses);
        let action = app.on_key(key(KeyCode::Enter));
        assert!(matches!(action, Action::None));
        assert_eq!(app.special, Some(SpecialView::Pulses));
    }

    #[test]
    fn navigation_and_filter() {
        let mut app = app_with_pods();
        assert_eq!(obj_name(app.selected_obj().unwrap()), "a-pod");
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(obj_name(app.selected_obj().unwrap()), "b-pod");
        app.on_key(key(KeyCode::Char('/')));
        app.on_key(key(KeyCode::Char('a')));
        app.on_key(key(KeyCode::Char('-')));
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.visible_count(), 1);
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.visible_count(), 2);
    }

    #[test]
    fn command_switches_view() {
        let mut app = app_with_pods();
        app.on_key(key(KeyCode::Char(':')));
        for c in "svc".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        let action = app.on_key(key(KeyCode::Enter));
        assert_eq!(action, Action::Load);
        assert_eq!(app.def.gvr.resource, "services");
    }

    #[test]
    fn watch_events_upsert_and_delete() {
        let mut app = app_with_pods();
        let added = json!({"type": "ADDED", "object": {
            "metadata": {"name": "c-pod", "namespace": "default", "uid": "u3"}}});
        assert!(app.apply_watch_event(&added));
        assert_eq!(app.rows.len(), 3);
        let modified = json!({"type": "MODIFIED", "object": {
            "metadata": {"name": "c-pod", "namespace": "default", "uid": "u3"},
            "status": {"phase": "Running"}}});
        assert!(app.apply_watch_event(&modified));
        assert_eq!(app.rows.len(), 3);
        let deleted = json!({"type": "DELETED", "object": {
            "metadata": {"name": "c-pod", "namespace": "default", "uid": "u3"}}});
        assert!(app.apply_watch_event(&deleted));
        assert_eq!(app.rows.len(), 2);
        assert!(!app.apply_watch_event(&json!({"type": "ERROR"})));
        assert!(app.apply_watch_event(&json!({"type": "BOOKMARK"})));
    }

    #[test]
    fn watch_410_gone_signals_relist_and_churn_is_bounded() {
        let mut app = app_with_pods();
        // resourceVersion expiry: ERROR with Status code 410 must
        // signal the caller to stop the watch and relist.
        let gone = json!({"type": "ERROR", "object": {
            "kind": "Status", "status": "Failure", "reason": "Expired",
            "code": 410, "message": "too old resource version"}});
        assert!(!app.apply_watch_event(&gone));
        // Sustained churn on the same objects must not grow rows.
        for i in 0..10_000 {
            let ev = json!({"type": "MODIFIED", "object": {
                "metadata": {"name": "a-pod", "namespace": "default"},
                "status": {"phase": "Running", "restartCount": i}}});
            assert!(app.apply_watch_event(&ev));
        }
        assert_eq!(app.rows.len(), 2);
    }

    #[test]
    fn multi_container_pod_opens_picker_for_shell() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.set_rows(vec![json!({
            "metadata": {"name": "multi", "namespace": "default"},
            "spec": {"containers": [{"name": "app"}, {"name": "sidecar"}]}
        })]);
        let action = app.on_key(key(KeyCode::Char('s')));
        assert_eq!(action, Action::None);
        assert!(matches!(app.mode, Mode::Picker { .. }));
        app.on_key(key(KeyCode::Char('j')));
        let action = app.on_key(key(KeyCode::Enter));
        assert_eq!(
            action,
            Action::Shell {
                container: Some("sidecar".to_string())
            }
        );
    }

    #[test]
    fn logs_follow_and_pause() {
        let mut app = app_with_pods();
        app.show_logs("Logs".into(), "one\ntwo");
        app.push_log_lines(vec!["three".into()]);
        match &app.mode {
            Mode::Logs {
                lines,
                scroll,
                follow,
                ..
            } => {
                assert_eq!(lines.len(), 3);
                assert_eq!(*scroll, 2);
                assert!(*follow);
            }
            _ => panic!("expected logs mode"),
        }
        app.on_key(key(KeyCode::Char('k')));
        match &app.mode {
            Mode::Logs { follow, .. } => assert!(!follow),
            _ => panic!("expected logs mode"),
        }
    }

    #[test]
    fn enter_pod_opens_containers() {
        let mut app = app_with_pods();
        let action = app.on_key(key(KeyCode::Enter));
        assert_eq!(action, Action::Load);
        assert_eq!(app.special, Some(SpecialView::Containers));
        assert!(app.synthetic_context.is_some());
        // Back returns to pods.
        app.on_key(key(KeyCode::Char('[')));
        assert_eq!(app.special, None);
        // Forward returns to containers.
        app.on_key(key(KeyCode::Char(']')));
        assert_eq!(app.special, Some(SpecialView::Containers));
    }

    #[test]
    fn mutation_keys_and_confirm() {
        let mut app = app_with_pods();
        // Kill requires confirm.
        let action = app.on_key(key(KeyCode::Char('K')));
        assert_eq!(action, Action::None);
        assert!(matches!(app.mode, Mode::ConfirmAction { .. }));
        let action = app.on_key(key(KeyCode::Char('y')));
        assert_eq!(action, Action::Mutate(Mutation::Kill));
        // Restart not available on pods.
        let ctrl_r = KeyEvent {
            code: KeyCode::Char('r'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert_eq!(app.on_key(ctrl_r), Action::None);
        assert!(app.status.contains("not available"));
    }

    #[test]
    fn command_history_cycles() {
        let mut app = app_with_pods();
        for cmd in [":svc", ":deploy"] {
            for c in cmd.chars() {
                app.on_key(key(KeyCode::Char(c)));
            }
            app.on_key(key(KeyCode::Enter));
        }
        app.on_key(key(KeyCode::Char(':')));
        app.on_key(key(KeyCode::Up));
        match &app.mode {
            Mode::Command { input } => assert_eq!(input, "deploy"),
            _ => panic!("expected command mode"),
        }
        app.on_key(key(KeyCode::Up));
        match &app.mode {
            Mode::Command { input } => assert_eq!(input, "svc"),
            _ => panic!("expected command mode"),
        }
    }

    #[test]
    fn secret_decode() {
        let obj = json!({"data": {"password": "aHVudGVyMg=="}});
        let decoded = decode_secret_data(&obj);
        assert_eq!(decoded["data"]["password"], "hunter2");
    }

    #[test]
    fn mark_and_bulk_delete_confirm() {
        let mut app = app_with_pods();
        app.on_key(key(KeyCode::Char(' ')));
        assert_eq!(app.marked.len(), 1);
        let ctrl_d = KeyEvent {
            code: KeyCode::Char('d'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        app.on_key(ctrl_d);
        assert!(matches!(app.mode, Mode::ConfirmAction { .. }));
        assert_eq!(app.on_key(key(KeyCode::Char('y'))), Action::BulkDelete);
    }

    #[test]
    fn plugin_and_hotkey_matching() {
        let mut app = app_with_pods();
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  dive:\n    shortCut: Shift-L\n    scopes: [pods]\n    command: dive\n",
        );
        assert_eq!(app.on_key(key(KeyCode::Char('L'))), Action::RunPlugin(0));
        app.hotkeys = crate::config::parse_hotkeys("hotKeys:\n  shift-1:\n    command: svc\n");
        // '!' is shift-1 on US layout; key_name gives Shift-! so no match.
        assert_eq!(key_name(key(KeyCode::Char('L'))), "Shift-L");
    }

    #[test]
    fn label_prompt() {
        let mut app = app_with_pods();
        app.on_key(key(KeyCode::Char('L')));
        for c in "team=core".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            app.on_key(key(KeyCode::Enter)),
            Action::Mutate(Mutation::Label {
                key: "team".into(),
                value: "core".into(),
                annotate: false,
            })
        );
    }

    #[test]
    fn sanitize_and_describe_sections() {
        let app = app_with_pods();
        let pod = json!({
            "metadata": {"name": "web", "namespace": "default"},
            "spec": {"containers": [{"name": "web", "image": "nginx:latest"}]}
        });
        let issues = sanitize(&app.def, std::slice::from_ref(&pod));
        assert!(issues.iter().any(|i| i[3].contains("limits")));
        assert!(issues.iter().any(|i| i[3].contains("unpinned")));
        let lines = describe_lines(&app.def, &pod);
        assert!(lines.iter().any(|l| l.starts_with("Containers:")));
        assert_eq!(parse_key_name("Shift-L").unwrap().code, KeyCode::Char('L'));
    }

    #[test]
    fn helm_enter_opens_history() {
        let mut app = app_with_pods();
        app.special = Some(SpecialView::Helm);
        app.synthetic = Some((
            vec!["NAMESPACE".into(), "NAME".into()],
            vec![vec!["default".into(), "web".into()]],
        ));
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Load);
        assert_eq!(app.special, Some(SpecialView::HelmHistory));
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::HelmValues);
    }

    #[test]
    fn readonly_blocks_delete() {
        let mut app = app_with_pods();
        app.readonly = true;
        let action = app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(action, Action::None);
        assert!(matches!(app.mode, Mode::Table));
    }
}
