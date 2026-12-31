// SPDX-License-Identifier: Apache-2.0
//! Application state and key handling. Pure-ish: keys in, `Action` out;
//! `crate::tui` performs the async work (loads, deletes, logs, edit).

/// Status shown when a confirmed action's target row changed
/// between prompt and confirmation; the action is dropped.
pub(crate) const SELECTION_CHANGED: &str = "cancelled: selection changed";

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use crate::resource::{
    Gvr, Resolved, ResourceDef, SpecialView, columns_for, command_words, now_unix, obj_name,
    obj_namespace, resolve, row_for,
};

mod actions;
mod keys;
mod mouse;
mod prompt;
mod state;
mod util;
pub(crate) use mouse::filtered_log_lines;
pub(crate) use state::synthetic_matches;
pub(crate) use util::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    All,
    Namespace(String),
}

impl Scope {
    /// `"all"`/`""` is the all-namespaces sentinel, never a
    /// literal namespace (#152).
    pub fn from_namespace(ns: impl Into<String>) -> Self {
        let ns = ns.into();
        if crate::config::is_all_namespaces(&ns) {
            Scope::All
        } else {
            Scope::Namespace(ns)
        }
    }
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
    PreviousLogs,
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
        /// Previous-container logs (`p`); reloads must keep it (#156).
        previous: bool,
        /// Full-screen logs (`f`, upstream Toggle FullScreen, #156).
        fullscreen: bool,
    },
    Picker {
        title: String,
        items: Vec<String>,
        selected: usize,
        purpose: PickerPurpose,
        /// Identity (`object_key`) of the object the picker was
        /// opened for; verified on Enter so a watch update that
        /// moves the selection cannot redirect shell/logs to a
        /// different object than the one picked from.
        target: Option<String>,
    },
    ConfirmDelete {
        /// Identity of the object shown in the dialog; a watch
        /// delete that clamps selection to the next row must not
        /// turn the confirmation into deleting that row instead.
        target: String,
        /// Delete the marked set instead of the selected row.
        bulk: bool,
        propagation: Propagation,
        force: bool,
    },
    ConfirmAction {
        label: String,
        mutation: Mutation,
        target: String,
    },
    ConfirmNodeShell {
        label: String,
        node: String,
    },
    ConfirmPlugin {
        label: String,
        idx: usize,
        target: String,
        /// Plugin identity pinned at confirm time: a config
        /// hot-reload must not swap in a different command.
        plugin: (String, String, Vec<String>),
        inputs: Vec<(String, String)>,
    },
    /// Plugin `inputs:` prompts (#155), one field at a time.
    PluginInputs {
        idx: usize,
        target: String,
        plugin: (String, String, Vec<String>),
        values: Vec<(String, String)>,
        current: usize,
        input: String,
    },
    Scale {
        input: String,
        /// Current replicas, shown as a hint (not prefilled, so
        /// typing replaces rather than appends).
        current: String,
        target: Option<String>,
    },
    PortForward {
        input: String,
        /// Default local:remote, used when input is empty.
        hint: String,
        target: Option<String>,
    },
    Prompt {
        label: String,
        input: String,
        kind: PromptKind,
        target: Option<String>,
    },
}

/// Delete propagation policy (k9s delete dialog, #153).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Propagation {
    Background,
    Foreground,
    Orphan,
    None,
}

impl Propagation {
    pub fn label(self) -> &'static str {
        match self {
            Propagation::Background => "Background",
            Propagation::Foreground => "Foreground",
            Propagation::Orphan => "Orphan",
            Propagation::None => "None",
        }
    }
    /// DeleteOptions value; `None` omits the field (server default).
    pub fn as_option(self) -> Option<&'static str> {
        match self {
            Propagation::None => None,
            other => Some(other.label()),
        }
    }
    pub fn next(self) -> Self {
        match self {
            Propagation::Background => Propagation::Foreground,
            Propagation::Foreground => Propagation::Orphan,
            Propagation::Orphan => Propagation::None,
            Propagation::None => Propagation::Background,
        }
    }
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
    DeleteSelected {
        propagation: Propagation,
        force: bool,
    },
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
    RunPlugin {
        idx: usize,
        inputs: Vec<(String, String)>,
    },
    BulkDelete {
        propagation: Propagation,
        force: bool,
    },
    /// Force-delete (grace 0) the marked set (#153).
    BulkKill,
    /// Switch to all namespaces; RBAC-gated at dispatch (#153).
    AllNamespaces,
    ReloadLogs {
        all_containers: bool,
        timestamps: bool,
        since_seconds: Option<u64>,
        previous: bool,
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
    #[allow(dead_code)]
    WorkloadRestart {
        resource: String,
        namespace: String,
        name: String,
    },
}

/// Navigation history: view + selectors that scoped it.
pub type HistoryEntry = (
    ResourceDef,
    Scope,
    Option<SpecialView>,
    Option<String>,
    Option<String>,
    Option<String>,
);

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
    pub node_shell: bool,
    pub shell_pod: crate::config::ShellPodConfig,
    pub demo: bool,
    pub context_name: String,
    pub cluster_url: String,
    /// Kubeconfig identity for plugin vars (#155): cluster/user
    /// names (not URLs), impersonation groups, kubeconfig path.
    pub cluster_name: String,
    pub user_name: String,
    pub groups: Vec<String>,
    pub kubeconfig_path: String,
    pub server_version: String,
    pub user_aliases: Vec<(String, String)>,
    pub history: Vec<HistoryEntry>,
    pub forward_history: Vec<HistoryEntry>,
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
    pub mouse: bool,
    pub loading: bool,
    pub keybindings: Vec<(String, String)>,
    pub splash: bool,
    pub gauges: String,
    pub toast: Option<String>,
    pub sel_start: Option<usize>,
    pub sel_end: Option<usize>,
    /// Server-side label selector from `:po -l app=web` / Enter
    /// drill-downs (#156); cleared on plain navigation.
    pub label_selector: Option<String>,
    /// Server-side field selector (node -> pods, #156).
    pub field_selector: Option<String>,
    /// Manifest directory for `:dir <path>` (#156).
    pub dir_path: Option<String>,
    /// Wide custom-view columns (`|W`) shown (Shift-W, #156).
    pub wide_columns: bool,
    /// Owner UID filter (CronJob -> owned Jobs, #156).
    pub owner_uid: Option<String>,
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
            target: None,
        };
        app.on_key(key(KeyCode::Char('0')));
        let action = app.on_key(key(KeyCode::Enter));
        assert!(matches!(action, Action::ScaleSelected(0)));
        // Port-forward: empty input uses hint, typed replaces it.
        app.mode = Mode::PortForward {
            input: String::new(),
            hint: "8080:80".into(),
            target: None,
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
            target: None,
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
    fn watch_batch_delete_readd_and_error() {
        let mut app = app_with_pods();
        let ev = |ty: &str, name: &str, uid: &str| {
            json!({"type": ty, "object": {
                "metadata": {"name": name, "namespace": "default", "uid": uid}}})
        };
        // Delete then re-add same uid in one burst: one row.
        assert!(app.apply_watch_events(&[
            ev("DELETED", "a-pod", ""),
            ev("ADDED", "a-pod", ""),
            ev("MODIFIED", "b-pod", ""),
            ev("DELETED", "b-pod", ""),
        ]));
        assert_eq!(app.rows.len(), 1);
        assert!(!app.apply_watch_events(&[json!({"type": "ERROR"})]));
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
        // Ctrl-r is read-only Refresh on every view (#153)
        let ctrl_r = KeyEvent {
            code: KeyCode::Char('r'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert_eq!(app.on_key(ctrl_r), Action::Load);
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
        // Marked ctrl-d opens the bulk delete dialog (#153).
        assert!(matches!(app.mode, Mode::ConfirmDelete { bulk: true, .. }));
        assert_eq!(
            app.on_key(key(KeyCode::Char('y'))),
            Action::BulkDelete {
                propagation: Propagation::Background,
                force: false
            }
        );
    }

    #[test]
    fn plugin_and_hotkey_matching() {
        let mut app = app_with_pods();
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  dive:\n    shortCut: Shift-L\n    override: true\n    scopes: [pods]\n    command: dive\n",
        );
        assert_eq!(
            app.on_key(key(KeyCode::Char('L'))),
            Action::RunPlugin {
                idx: 0,
                inputs: vec![]
            }
        );
        app.hotkeys = crate::config::parse_hotkeys("hotKeys:\n  shift-1:\n    command: svc\n");
        // '!' is shift-1 on US layout; key_name gives Shift-! so no match.
        assert_eq!(key_name(key(KeyCode::Char('L'))), "Shift-L");
    }

    #[test]
    fn issue_155_plugin_scopes_override_readonly() {
        // scopes match shortnames/singulars/kind, not just plural.
        for scope in ["po", "pod", "Pod", "pods", "all"] {
            let mut app = app_with_pods();
            app.plugins = crate::config::parse_plugins(&format!(
                "plugins:\n  x:\n    shortCut: Shift-X\n    scopes: [{scope}]\n    command: echo\n"
            ));
            assert_eq!(
                app.on_key(key(KeyCode::Char('X'))),
                Action::RunPlugin {
                    idx: 0,
                    inputs: vec![]
                },
                "scope {scope}"
            );
        }
        // override: true wins over built-in Ctrl-D; without it the
        // built-in delete dialog wins over a plugin on `d`.
        let mut app = app_with_pods();
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  x:\n    shortCut: Ctrl-D\n    override: true\n    scopes: [po]\n    command: echo\n",
        );
        assert_eq!(
            app.on_key(key_mod(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Action::RunPlugin {
                idx: 0,
                inputs: vec![]
            }
        );
        let mut app = app_with_pods();
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  x:\n    shortCut: d\n    scopes: [po]\n    command: echo\n",
        );
        assert_eq!(app.on_key(key(KeyCode::Char('d'))), Action::DescribeEvents);
        // Read-only blocks only dangerous plugins.
        let mut app = app_with_pods();
        app.readonly = true;
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  safe:\n    shortCut: Shift-X\n    scopes: [po]\n    command: echo\n  bad:\n    shortCut: Shift-Z\n    scopes: [po]\n    command: echo\n    dangerous: true\n",
        );
        assert_eq!(
            app.on_key(key(KeyCode::Char('X'))),
            Action::RunPlugin {
                idx: 1,
                inputs: vec![]
            }
        );
        assert_eq!(app.on_key(key(KeyCode::Char('Z'))), Action::None);
        assert!(app.status.contains("read-only"), "{}", app.status);
        // Hotkeys follow the same override rule.
        let mut app = app_with_pods();
        app.hotkeys = crate::config::parse_hotkeys(
            "hotKeys:\n  x:\n    shortCut: Ctrl-R\n    override: true\n    command: svc\n",
        );
        app.on_key(key_mod(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert_eq!(app.def.gvr.resource, "services");
        let mut app = app_with_pods();
        app.hotkeys =
            crate::config::parse_hotkeys("hotKeys:\n  x:\n    shortCut: d\n    command: svc\n");
        assert_eq!(app.on_key(key(KeyCode::Char('d'))), Action::DescribeEvents);
        assert_eq!(app.def.gvr.resource, "pods");
    }

    #[test]
    fn issue_155_plugin_inputs_flow() {
        let mut app = app_with_pods();
        app.plugins = crate::config::parse_plugins(
            "plugins:\n  x:\n    shortCut: Shift-X\n    scopes: [po]\n    command: echo\n    args: [$INPUT_MESSAGE, $INPUT_COUNT, $INPUT_FLAG, $INPUT_ENV]\n    inputs:\n      - name: message\n        type: string\n        required: true\n        default: hello\n      - name: count\n        type: number\n        required: true\n      - name: flag\n        type: bool\n      - name: env\n        type: dropdown\n        options: [dev, staging]\n",
        );
        assert_eq!(app.on_key(key(KeyCode::Char('X'))), Action::None);
        assert!(matches!(app.mode, Mode::PluginInputs { current: 0, .. }));
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
        for c in "abc".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
        assert!(matches!(app.mode, Mode::PluginInputs { current: 1, .. }));
        for _ in 0..3 {
            app.on_key(key(KeyCode::Backspace));
        }
        app.on_key(key(KeyCode::Char('3')));
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
        app.on_key(key(KeyCode::Char('y')));
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(
            app.on_key(key(KeyCode::Enter)),
            Action::RunPlugin {
                idx: 0,
                inputs: vec![
                    ("message".into(), "hello".into()),
                    ("count".into(), "3".into()),
                    ("flag".into(), "true".into()),
                    ("env".into(), "staging".into()),
                ],
            }
        );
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
        let lines = crate::describe::describe_lines(&app.def, &pod);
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

    fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn empty_shortcut_and_keybinding_do_not_match_arrow_keys() {
        let mut app = app_with_pods();
        app.plugins = vec![crate::config::Plugin {
            name: "x".into(),
            shortcut: String::new(),
            description: String::new(),
            scopes: vec![],
            command: "true".into(),
            args: vec![],
            background: false,
            confirm: false,
            dangerous: false,
            ..Default::default()
        }];
        app.hotkeys = vec![crate::config::Hotkey {
            key: String::new(),
            description: String::new(),
            command: "quit".into(),
            ..Default::default()
        }];
        app.keybindings = vec![(String::new(), "Ctrl-D".into())];
        assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
        assert!(matches!(app.mode, Mode::Table));
        assert_eq!(app.on_key(key(KeyCode::Enter)).clone(), Action::Load);
    }

    #[test]
    fn ctrl_alt_letters_do_not_trigger_plain_actions() {
        let mut app = app_with_pods();
        // Ctrl-y must not confirm a delete dialog.
        app.on_key(key_mod(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert!(matches!(app.mode, Mode::ConfirmDelete { .. }));
        assert_eq!(
            app.on_key(key_mod(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            Action::None
        );
        // Alt-d is not describe; ctrl-t does not trigger cronjobs.
        assert_eq!(
            app.on_key(key_mod(KeyCode::Char('d'), KeyModifiers::ALT)),
            Action::None
        );
        assert_eq!(
            app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Action::None
        );
        // Ctrl-letter does not insert into command input.
        app.on_key(key(KeyCode::Esc));
        app.on_key(key(KeyCode::Char(':')));
        app.on_key(key_mod(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(matches!(&app.mode, Mode::Command { input } if input.is_empty()));
    }

    #[test]
    fn confirm_delete_pinned_to_shown_object() {
        let mut app = app_with_pods();
        app.on_key(key_mod(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert!(matches!(app.mode, Mode::ConfirmDelete { .. }));
        // Watch deletes the shown pod; selection clamps to b-pod.
        let deleted = json!({"type": "DELETED", "object": {
            "metadata": {"name": "a-pod", "namespace": "default"}}});
        assert!(app.apply_watch_event(&deleted));
        assert_eq!(obj_name(app.selected_obj().unwrap()), "b-pod");
        // Confirming now must not delete b-pod.
        assert_eq!(app.on_key(key(KeyCode::Char('y'))), Action::None);
        assert!(app.status.contains("selection changed"), "{}", app.status);
    }

    #[test]
    fn special_view_rows_and_stale_context_not_actionable() {
        let mut app = app_with_pods();
        app.synthetic_context = Some(json!({
            "metadata": {"name": "stale", "namespace": "default"}}));
        // Navigating to a resource drops the stale context.
        let action = app.goto_command("deployments");
        assert_eq!(action, Action::Load);
        assert!(app.synthetic_context.is_none());
        // Entering a special view drops underlying rows: ctrl-d in
        // :pulse cannot delete a pod from the previous view.
        app.set_rows(vec![
            json!({"metadata": {"name": "a-pod", "namespace": "default"}}),
        ]);
        app.goto_special(SpecialView::Pulses);
        assert!(app.rows.is_empty());
        assert_eq!(
            app.on_key(key_mod(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Action::None
        );
        assert!(matches!(app.mode, Mode::Table));
    }

    #[test]
    fn keybinding_remap_not_applied_in_text_input() {
        let mut app = app_with_pods();
        app.keybindings = vec![("q".into(), "Ctrl-C".into())];
        app.on_key(key(KeyCode::Char(':')));
        // Typing q in command mode inserts it instead of quitting.
        assert_eq!(app.on_key(key(KeyCode::Char('q'))), Action::None);
        assert!(matches!(&app.mode, Mode::Command { input } if input == "q"));
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.on_key(key(KeyCode::Char('q'))), Action::Quit);
    }

    #[test]
    fn parse_key_name_strict_and_case_insensitive() {
        assert!(parse_key_name("Ctrl-Delete").is_none());
        assert!(parse_key_name("ctrl-x").is_some());
        assert!(parse_key_name("CTRL-X").is_some());
        assert!(parse_key_name("shift-l").is_some());
        assert_eq!(
            key_name(key_mod(KeyCode::Char('x'), KeyModifiers::ALT)),
            "Alt-X"
        );
    }

    #[test]
    fn suffixed_job_names_fit_dns_label() {
        let name = "a".repeat(63);
        let out = suffixed_name(&name, "-manual-1700000000");
        assert!(out.len() <= 63, "{out}");
        assert!(out.ends_with("-manual-1700000000"));
        assert_eq!(suffixed_name("web", "-rerun-1"), "web-rerun-1");
    }

    #[test]
    fn quit_keybinding_uppercase_letter_matches_shift() {
        // `quit: Q` in keybindings.yaml: the event is Shift-Q.
        for binding in ["Q", "Shift-Q"] {
            let mut app = app_with_pods();
            app.keybindings = vec![(binding.to_string(), "Ctrl-C".to_string())];
            let action = app.on_key(key_mod(KeyCode::Char('Q'), KeyModifiers::SHIFT));
            assert_eq!(action, Action::Quit, "binding {binding}");
        }
        // The binding itself does not match plain q (which
        // quits only via the default table binding).
        assert!(!key_binding_matches("Q", "q"));
        assert!(key_binding_matches("Q", "Shift-Q"));
    }

    #[test]
    fn readonly_blocks_delete() {
        let mut app = app_with_pods();
        app.readonly = true;
        let action = app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(action, Action::None);
        assert!(matches!(app.mode, Mode::Table));
    }

    #[test]
    fn readonly_yaml_redacts_secret_values() {
        // `y` (and `m` managedFields) must not bypass the
        // read-only secret-decode gate via base64 data.
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "secrets")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.readonly = true;
        app.set_rows(vec![json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {"name": "api-token", "namespace": "default",
                         "annotations": {"x": "hunter2"},
                         "managedFields": [{"manager": "kubectl"}]},
            "data": {"token": "aHVudGVyMg=="},
            "stringData": {"pw": "hunter2"}
        })]);
        app.on_key(key(KeyCode::Char('y')));
        let Mode::Text { lines, .. } = &app.mode else {
            panic!("expected text mode");
        };
        let text = lines.join("\n");
        assert!(!text.contains("aHVudGVyMg=="), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("<redacted"), "{text}");
        // `m` shows managedFields but stays redacted.
        app.on_key(key(KeyCode::Char('m')));
        let Mode::Text { lines, .. } = &app.mode else {
            panic!("expected text mode");
        };
        let text = lines.join("\n");
        assert!(text.contains("managedFields"), "{text}");
        assert!(!text.contains("aHVudGVyMg=="), "{text}");
    }
}
