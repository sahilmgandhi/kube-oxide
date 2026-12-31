// SPDX-License-Identifier: Apache-2.0
//! Configuration: reads k9s's own config files so an existing k9s setup
//! carries over.
//!
//! Paths (like k9s v0.60):
//! - `$K9S_CONFIG_DIR`, when set, is used exclusively
//!   (config and data; no XDG/home fallthrough, #152).
//! - config + aliases/plugins/views/hotkeys/keybindings/skins:
//!   `$XDG_CONFIG_HOME/k9s/` (fallback `~/.config/k9s/`), with the
//!   legacy `$XDG_DATA_HOME/k9s/` (fallback `~/.local/share/k9s/`)
//!   still searched for data files.
//! - macOS default: `~/Library/Application Support/k9s/`.
//!
//! kube-oxide's own dir (`kube-oxide/` instead of `k9s/`) is checked first
//! so users can diverge without touching their k9s setup.

use std::path::PathBuf;

/// Cap parsed config collections: files are already size-capped,
/// but tens of thousands of plugins/hotkeys/aliases would be
/// scanned on every keypress/render.
const MAX_CONFIG_ENTRIES: usize = 1000;

/// Node-shell debug pod settings (`k9s.shellPod`, #153).
#[derive(Clone, Debug)]
pub struct ShellPodConfig {
    pub image: String,
    pub namespace: String,
    pub command: Vec<String>,
    pub args: Vec<String>,
    pub labels: std::collections::BTreeMap<String, String>,
    pub image_pull_secrets: Vec<String>,
    pub limits: std::collections::BTreeMap<String, String>,
    /// Mount host `/` at `/host` (read-only).
    pub host_path_volume: bool,
}

impl Default for ShellPodConfig {
    fn default() -> Self {
        Self {
            image: "busybox:1.37".into(),
            namespace: "default".into(),
            command: Vec::new(),
            args: Vec::new(),
            labels: std::collections::BTreeMap::new(),
            image_pull_secrets: Vec::new(),
            limits: std::collections::BTreeMap::new(),
            host_path_volume: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub refresh_rate_secs: f64,
    pub read_only: bool,
    pub default_view: String,
    pub default_namespace: Option<String>,
    pub skin: Option<String>,
    pub headless: bool,
    pub logoless: bool,
    pub crumbsless: bool,
    pub splashless: bool,
    pub mouse: bool,
    pub no_exit_on_ctrl_c: bool,
    /// featureGates.nodeShell; opt-in, defaults to false like
    /// upstream (#153). K9S_FEATURE_GATE_NODE_SHELL overrides.
    pub node_shell: bool,
    /// k9s.shellPod node-shell pod overrides (#153).
    pub shell_pod: ShellPodConfig,
    /// (alias, target) from aliases.yaml.
    pub aliases: Vec<(String, String)>,
    pub favorite_namespaces: Vec<String>,
    /// Extra resources for :workloads (k9s #4089), GVR or bare names.
    pub workload_resources: Vec<String>,
    pub plugins: Vec<Plugin>,
    pub hotkeys: Vec<Hotkey>,
    pub palette: Palette,
    pub views: Vec<CustomView>,
    pub fast_forwards: Vec<FastForward>,
    /// key name -> replacement key name (keybindings.yaml, flat form)
    pub keybindings: Vec<(String, String)>,
    /// Where config was loaded from, for `info`.
    pub config_path: Option<PathBuf>,
    pub aliases_path: Option<PathBuf>,
    /// `k9s.portForwardAddress` / `K9S_DEFAULT_PF_ADDRESS` (#152).
    pub port_forward_address: Option<String>,
    /// `k9s.screenDumpDir` (#152); `--screen-dump-dir` wins.
    pub screen_dump_dir: Option<PathBuf>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            refresh_rate_secs: 2.0,
            read_only: false,
            default_view: "pods".into(),
            default_namespace: None,
            skin: None,
            headless: false,
            logoless: false,
            crumbsless: false,
            splashless: false,
            mouse: true,
            no_exit_on_ctrl_c: false,
            node_shell: false,
            shell_pod: ShellPodConfig::default(),
            aliases: Vec::new(),
            favorite_namespaces: Vec::new(),
            workload_resources: Vec::new(),
            plugins: Vec::new(),
            hotkeys: Vec::new(),
            palette: Palette::default(),
            views: Vec::new(),
            fast_forwards: Vec::new(),
            keybindings: Vec::new(),
            config_path: None,
            aliases_path: None,
            port_forward_address: None,
            screen_dump_dir: None,
        }
    }
}

/// XDG base dir, absolute paths only (per the XDG spec a relative
/// value is invalid and must be ignored). A relative base would
/// resolve config/plugins/skins against the current directory, so
/// launching from an untrusted checkout could load its
/// `.config/k9s/plugins.yaml` when HOME/XDG are unset or relative.
fn xdg_dir(env: &str, fallback: &str) -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(env) {
        let path = PathBuf::from(dir);
        if path.is_absolute() {
            return Some(path);
        }
    }
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    home.is_absolute().then(|| home.join(fallback))
}

fn macos_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    if !home.is_absolute() {
        return Vec::new();
    }
    let base = home.join("Library/Application Support");
    vec![base.join("kube-oxide"), base.join("k9s")]
}

/// Sanitize cluster/context path segments matching upstream
/// SanitizeContextSubpath: replace all [:/]+ with '-' (#152).
fn sanitize_context_segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_colon = false;
    for c in name.chars() {
        if c == ':' || c == '/' {
            if !prev_colon {
                out.push('-');
                prev_colon = true;
            }
        } else {
            out.push(c);
            prev_colon = false;
        }
    }
    out
}

/// Join an env/config-controlled relative path (cluster/context
/// names, which legitimately contain `/` and `:` in EKS/GKE
/// names) under `base`, refusing absolute paths and `..`
/// traversal out of the config tree.
fn safe_join(base: &std::path::Path, rel: &str) -> Option<PathBuf> {
    crate::fsutil::join_contained(base, rel).ok()
}

/// The per-cluster config dir for `K9S_CLUSTER`, traversal-safe.
fn cluster_context_dir(cluster: &str) -> Option<PathBuf> {
    let sanitized = sanitize_context_segment(cluster);
    let dir = all_dirs()
        .into_iter()
        .find(|d| safe_join(&d.join("clusters"), &sanitized).is_some_and(|p| p.exists()))
        .or_else(|| data_dirs().into_iter().next())?;
    safe_join(&dir.join("clusters"), &sanitized)
}

/// Every file `load()` may read, for hot-reload mtime watching:
/// top-level files plus per-cluster/per-context overrides (a
/// readOnly flip there is a lockdown action and must reload).
#[allow(dead_code)]
pub fn config_watch_files() -> Vec<PathBuf> {
    config_watch_files_for(None, None)
}

/// Watch files for a known kubeconfig cluster/context (#123):
/// per-context overrides apply without K9S_CLUSTER/K9S_CONTEXT
/// env vars; the env vars still win when set.
pub fn config_watch_files_for(cluster: Option<&str>, context: Option<&str>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in all_dirs() {
        if let Ok(entries) = std::fs::read_dir(dir.join("plugins")) {
            files.extend(entries.flatten().map(|e| e.path()));
        }
        for file in [
            "config.yaml",
            "plugins.yaml",
            "hotkeys.yaml",
            "views.yaml",
            "keybindings.yaml",
            "fastforwards.yaml",
            "aliases.yaml",
        ] {
            files.push(dir.join(file));
        }
    }
    let cluster = std::env::var("K9S_CLUSTER")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| cluster.map(str::to_string));
    let context = std::env::var("K9S_CONTEXT")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| context.map(str::to_string));
    if let (Some(cluster), Some(context)) = (cluster, context)
        && let Some(cluster_dir) = cluster_context_dir(&cluster)
    {
        for file in [
            "config.yaml",
            "views.yaml",
            "aliases.yaml",
            "plugins.yaml",
            "hotkeys.yaml",
            "keybindings.yaml",
        ] {
            files.push(cluster_dir.join(file));
        }
        let ctx_sanitized = sanitize_context_segment(&context);
        if let Some(ctx_dir) = safe_join(&cluster_dir, &ctx_sanitized) {
            for file in [
                "config.yaml",
                "aliases.yaml",
                "plugins.yaml",
                "views.yaml",
                "hotkeys.yaml",
                "keybindings.yaml",
            ] {
                files.push(ctx_dir.join(file));
            }
        }
    }
    files
}

/// Read a config file with a size cap: a huge or alias-expanded
/// config/plugins/skin file must not OOM the TUI at startup or
/// on hot-reload. Oversized files read as absent.
fn read_config_file(path: &std::path::Path) -> Option<String> {
    // Regular files only, size-capped, FIFO-safe open: a planted
    // FIFO/device in the config dir must not block startup or
    // hot-reload (fsutil::read_bytes_capped).
    crate::fsutil::read_text_capped(path, 4 * 1024 * 1024)
}

fn dedup(mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.retain({
        let mut seen = std::collections::HashSet::new();
        move |d| seen.insert(d.clone())
    });
    dirs
}

fn k9s_config_dir() -> Option<String> {
    std::env::var("K9S_CONFIG_DIR")
        .ok()
        .filter(|d| !d.is_empty())
}

/// Upstream: a set `K9S_CONFIG_DIR` is used exclusively for
/// config, skins, clusters, screen dumps, and benchmarks
/// (#152) — no fallthrough to XDG/home dirs.
fn config_dirs_from(k9s_config_dir: Option<String>) -> Vec<PathBuf> {
    if let Some(dir) = k9s_config_dir {
        return vec![PathBuf::from(dir)];
    }
    let mut dirs = Vec::new();
    if let Some(base) = xdg_dir("XDG_CONFIG_HOME", ".config") {
        dirs.push(base.join("kube-oxide"));
        dirs.push(base.join("k9s"));
    }
    dirs.extend(macos_dirs());
    dedup(dirs)
}

pub fn config_dirs() -> Vec<PathBuf> {
    config_dirs_from(k9s_config_dir())
}

fn data_dirs_from(k9s_config_dir: Option<String>) -> Vec<PathBuf> {
    if let Some(dir) = k9s_config_dir {
        return vec![PathBuf::from(dir)];
    }
    let mut dirs = match xdg_dir("XDG_DATA_HOME", ".local/share") {
        Some(base) => vec![base.join("kube-oxide"), base.join("k9s")],
        None => Vec::new(),
    };
    dirs.extend(macos_dirs());
    dedup(dirs)
}

pub fn data_dirs() -> Vec<PathBuf> {
    data_dirs_from(k9s_config_dir())
}

/// `"all"` (and `""`) is k9s's all-namespaces sentinel, never a
/// literal namespace name (#152).
pub fn is_all_namespaces(ns: &str) -> bool {
    ns.is_empty() || ns == "all"
}

/// Merge per-context entries over global ones, key-overriding
/// on collision (#152).
fn merge_by<T>(mut base: Vec<T>, overlay: Vec<T>, key: impl Fn(&T) -> &str) -> Vec<T> {
    for item in overlay {
        if let Some(slot) = base.iter_mut().find(|b| key(b) == key(&item)) {
            *slot = item;
        } else {
            base.push(item);
        }
    }
    base.truncate(MAX_CONFIG_ENTRIES);
    base
}

fn merge_aliases(
    base: Vec<(String, String)>,
    overlay: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let mut merged = merge_by(base, overlay, |(k, _)| k);
    merged.sort();
    merged
}

fn merge_plugins(base: Vec<Plugin>, overlay: Vec<Plugin>) -> Vec<Plugin> {
    merge_by(base, overlay, |p| &p.name)
}

fn merge_hotkeys(base: Vec<Hotkey>, overlay: Vec<Hotkey>) -> Vec<Hotkey> {
    merge_by(base, overlay, |h| &h.key)
}

fn merge_views(base: Vec<CustomView>, overlay: Vec<CustomView>) -> Vec<CustomView> {
    merge_by(base, overlay, |v| &v.key)
}

fn merge_keybindings(
    base: Vec<(String, String)>,
    overlay: Vec<(String, String)>,
) -> Vec<(String, String)> {
    merge_by(base, overlay, |(k, _)| k)
}

/// All dirs searched for aliases/plugins/views/hotkeys/keybindings/
/// skins: k9s v0.60 keeps them in the config dir; older layouts used
/// the data dir, so search config first, then data (#22).
pub fn all_dirs() -> Vec<PathBuf> {
    let mut dirs = config_dirs();
    dirs.extend(data_dirs());
    dedup(dirs)
}

fn first_existing(dirs: &[PathBuf], file: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(file)).find(|p| p.exists())
}

/// Best-effort `readOnly: true` scan for a config that failed to
/// parse. Covers the spellings YAML allows for the same setting
/// (quoted key, space before the colon, flow mapping, trailing
/// comment, `!!bool` tag) so a syntax error elsewhere cannot
/// silently drop the lockdown; a commented-out line does not count.
fn malformed_config_readonly(text: &str) -> bool {
    for line in text.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut rest = line;
        while let Some(idx) = rest.find("readOnly") {
            let before_ok = idx == 0
                || !rest[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
            let after = rest[idx + "readOnly".len()..]
                .trim_start_matches(['"', '\''])
                .trim_start();
            if before_ok && let Some(value) = after.strip_prefix(':') {
                let value = value.trim_start();
                let value = value
                    .strip_prefix("!!bool")
                    .map(str::trim_start)
                    .unwrap_or(value)
                    .trim_start_matches(['"', '\'']);
                let word: String = value
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase();
                if matches!(word.as_str(), "true" | "1" | "yes" | "on") {
                    return true;
                }
            }
            rest = &rest[idx + "readOnly".len()..];
        }
    }
    false
}

impl AppConfig {
    #[allow(dead_code)]
    pub fn load() -> Self {
        Self::load_for(None, None)
    }

    /// Load with the active kubeconfig cluster/context so
    /// `clusters/<cluster>/<context>/config.yaml` (e.g.
    /// `readOnly: true`) applies without env vars (#123).
    /// K9S_CLUSTER/K9S_CONTEXT still override when set.
    pub fn load_for(cluster: Option<&str>, context: Option<&str>) -> Self {
        let mut cfg = AppConfig::default();
        if let Some(path) = first_existing(&config_dirs(), "config.yaml") {
            if let Some(text) = read_config_file(&path) {
                cfg.apply_yaml(&text);
            }
            cfg.config_path = Some(path);
        }
        if let Some(path) = first_existing(&all_dirs(), "aliases.yaml") {
            if let Some(text) = read_config_file(&path) {
                cfg.aliases = parse_aliases(&text);
            }
            cfg.aliases_path = Some(path);
        }
        // Global plugins merge across config/data dirs and
        // their `plugins/` subdirs; earlier dirs win (#155).
        for dir in all_dirs().iter().rev() {
            cfg.plugins = merge_plugins(cfg.plugins, load_plugins_from(dir));
        }
        if let Some(path) = first_existing(&all_dirs(), "hotkeys.yaml")
            && let Some(text) = read_config_file(&path)
        {
            cfg.hotkeys = parse_hotkeys(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "views.yaml")
            && let Some(text) = read_config_file(&path)
        {
            cfg.views = parse_views(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "fastforwards.yaml")
            && let Some(text) = read_config_file(&path)
        {
            cfg.fast_forwards = parse_fast_forwards(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "keybindings.yaml")
            && let Some(text) = read_config_file(&path)
        {
            cfg.keybindings = parse_keybindings(&text);
        }
        // Per-context config: clusters/<cluster>/<context>/config.yaml
        // overrides global for the active kubeconfig identity
        // (or K9S_CLUSTER/K9S_CONTEXT when exported).
        let cluster = std::env::var("K9S_CLUSTER")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| cluster.map(str::to_string));
        let context = std::env::var("K9S_CONTEXT")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| context.map(str::to_string));
        if let (Some(cluster), Some(context)) = (cluster, context)
            && let Some(cluster_dir) = cluster_context_dir(&cluster)
        {
            // Cluster-level files (context-agnostic, k9s #4392)
            // load first; per-context files override them.
            if let Some(text) = read_config_file(&cluster_dir.join("config.yaml")) {
                cfg.apply_yaml(&text);
            }
            if let Some(text) = read_config_file(&cluster_dir.join("views.yaml")) {
                cfg.views = merge_views(cfg.views, parse_views(&text));
            }
            if let Some(text) = read_config_file(&cluster_dir.join("aliases.yaml")) {
                cfg.aliases = merge_aliases(cfg.aliases, parse_aliases(&text));
            }
            cfg.plugins = merge_plugins(cfg.plugins, load_plugins_from(&cluster_dir));
            if let Some(text) = read_config_file(&cluster_dir.join("hotkeys.yaml")) {
                cfg.hotkeys = merge_hotkeys(cfg.hotkeys, parse_hotkeys(&text));
            }
            if let Some(text) = read_config_file(&cluster_dir.join("keybindings.yaml")) {
                cfg.keybindings = merge_keybindings(cfg.keybindings, parse_keybindings(&text));
            }
            // Traversal in K9S_CONTEXT skips per-context files
            // (cluster-level files above still applied).
            let ctx_sanitized = sanitize_context_segment(&context);
            if let Some(ctx_dir) = safe_join(&cluster_dir, &ctx_sanitized) {
                if let Some(text) = read_config_file(&ctx_dir.join("config.yaml")) {
                    cfg.apply_yaml(&text);
                }
                if let Some(text) = read_config_file(&ctx_dir.join("aliases.yaml")) {
                    cfg.aliases = merge_aliases(cfg.aliases, parse_aliases(&text));
                }
                cfg.plugins = merge_plugins(cfg.plugins, load_plugins_from(&ctx_dir));
                if let Some(text) = read_config_file(&ctx_dir.join("views.yaml")) {
                    cfg.views = merge_views(cfg.views, parse_views(&text));
                }
                if let Some(text) = read_config_file(&ctx_dir.join("hotkeys.yaml")) {
                    cfg.hotkeys = merge_hotkeys(cfg.hotkeys, parse_hotkeys(&text));
                }
                if let Some(text) = read_config_file(&ctx_dir.join("keybindings.yaml")) {
                    cfg.keybindings = merge_keybindings(cfg.keybindings, parse_keybindings(&text));
                }
            }
        }
        if let Some(skin) = cfg.skin.clone() {
            cfg.palette = load_skin(&skin);
        }
        // Env overrides k9s honors.
        if let Ok(ns) = std::env::var("K9S_DEFAULT_NAMESPACE")
            && !ns.is_empty()
        {
            cfg.default_namespace = Some(ns);
        }
        if let Ok(view) = std::env::var("K9S_DEFAULT_VIEW")
            && !view.is_empty()
        {
            cfg.default_view = view;
        }
        if let Ok(skin) = std::env::var("K9S_SKIN")
            && !skin.is_empty()
        {
            cfg.skin = Some(skin.clone());
            cfg.palette = load_skin(&skin);
        }
        if let Ok(addr) = std::env::var("K9S_DEFAULT_PF_ADDRESS")
            && !addr.is_empty()
        {
            cfg.port_forward_address = Some(addr);
        }
        if std::env::var("K9S_READ_ONLY").is_ok_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "yes" | "on"
            )
        }) {
            cfg.read_only = true;
        }
        cfg.apply_node_shell_env(std::env::var("K9S_FEATURE_GATE_NODE_SHELL").ok().as_deref());
        cfg
    }

    /// `K9S_FEATURE_GATE_NODE_SHELL` overrides config (#153);
    /// unrecognized values are ignored.
    pub fn apply_node_shell_env(&mut self, value: Option<&str>) {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("true" | "1" | "yes" | "on") => self.node_shell = true,
            Some("false" | "0" | "no" | "off") => self.node_shell = false,
            _ => {}
        }
    }

    /// Apply a k9s `config.yaml`. Tolerant: unknown keys are ignored, so a
    /// full k9s config loads even where kube-oxide doesn't implement a knob
    /// yet.
    pub fn apply_yaml(&mut self, text: &str) {
        let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sConfigFile>(text) else {
            // Fail closed on readOnly: a syntax error elsewhere in
            // the file must not silently drop a lockdown setting.
            if malformed_config_readonly(text) {
                self.read_only = true;
            }
            return;
        };
        let k9s = file.into_config();
        if let Some(v) = k9s.refresh_rate
            && v.is_finite()
            && v > 0.0
            && v <= crate::client::MAX_DURATION_SECS
        {
            self.refresh_rate_secs = v;
        }
        if let Some(v) = k9s.read_only {
            self.read_only = v;
        }
        if let Some(v) = k9s.no_exit_on_ctrl_c {
            self.no_exit_on_ctrl_c = v;
        }
        // Upstream default config ships defaultView: "" (#140):
        // empty means unset, not an unknown resource.
        if let Some(v) = k9s.default_view.filter(|v| !v.trim().is_empty()) {
            self.default_view = v;
        }
        if let Some(mut list) = k9s.favorite_namespaces {
            list.truncate(MAX_CONFIG_ENTRIES);
            self.favorite_namespaces = list;
        }
        if let Some(mut list) = k9s.workloads {
            list.truncate(MAX_CONFIG_ENTRIES);
            self.workload_resources = list;
        }
        if let Some(v) = k9s.default_namespace.filter(|v| !v.trim().is_empty()) {
            self.default_namespace = Some(v);
        }
        // k9s v0.60 schema keys (#123).
        if let Some(ns) = k9s.namespace {
            if let Some(v) = ns.active.filter(|v| !v.trim().is_empty()) {
                self.default_namespace = Some(v);
            }
            if let Some(mut list) = ns.favorites {
                list.truncate(MAX_CONFIG_ENTRIES);
                self.favorite_namespaces = list;
            }
        }
        if let Some(view) = k9s.view
            && let Some(v) = view.active.filter(|v| !v.trim().is_empty())
        {
            self.default_view = v;
        }
        if let Some(gates) = k9s.feature_gates
            && let Some(v) = gates.node_shell
        {
            self.node_shell = v;
        }
        if let Some(pod) = k9s.shell_pod {
            if let Some(v) = pod.image.filter(|v| !v.trim().is_empty()) {
                self.shell_pod.image = v;
            }
            if let Some(v) = pod.namespace.filter(|v| !v.trim().is_empty()) {
                self.shell_pod.namespace = v;
            }
            if let Some(v) = pod.command {
                self.shell_pod.command = v;
            }
            if let Some(v) = pod.args {
                self.shell_pod.args = v;
            }
            for (k, v) in pod.labels {
                if let Some(v) = v {
                    self.shell_pod.labels.insert(k, v);
                }
            }
            if let Some(v) = pod.image_pull_secrets {
                self.shell_pod.image_pull_secrets = v;
            }
            for (k, v) in pod.limits {
                // Invalid quantities are dropped, never panic
                // building the shell pod (k9s #4508).
                if let Some(v) = v.filter(|v| valid_quantity(v)) {
                    self.shell_pod.limits.insert(k, v);
                }
            }
            if let Some(v) = pod.host_path_volume {
                self.shell_pod.host_path_volume = v;
            }
        }
        if let Some(ui) = k9s.ui {
            if let Some(v) = ui.skin {
                self.skin = Some(v);
            }
            if let Some(v) = ui.headless {
                self.headless = v;
            }
            if let Some(v) = ui.logoless {
                self.logoless = v;
            }
            if let Some(v) = ui.crumbsless {
                self.crumbsless = v;
            }
            if let Some(v) = ui.splashless {
                self.splashless = v;
            }
            if let Some(v) = ui.enable_mouse {
                self.mouse = v;
            }
        }
        // Top-level `k9s.skin` (per-context) wins over `ui.skin`
        // in the same file; a later file wins over an earlier
        // one either way (#152).
        if let Some(v) = k9s.skin.filter(|v| !v.trim().is_empty()) {
            self.skin = Some(v);
        }
        if let Some(v) = k9s.port_forward_address.filter(|v| !v.trim().is_empty()) {
            self.port_forward_address = Some(v);
        }
        if let Some(v) = k9s.screen_dump_dir.filter(|v| !v.trim().is_empty()) {
            self.screen_dump_dir = Some(PathBuf::from(v));
        }
    }
}

/// Parse k9s `aliases.yaml`:
/// ```yaml
/// aliases:
///   dp: deployments
/// ```
pub fn parse_aliases(text: &str) -> Vec<(String, String)> {
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sAliasesFile>(text) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = file
        .into_entries()
        .into_iter()
        .filter_map(|(k, v)| {
            let v = v?;
            if k.trim().is_empty() || v.trim().is_empty() {
                return None;
            }
            // Action entries (`quit: Q`) belong in
            // keybindings.yaml; in aliases they would pollute
            // resource resolution (e.g. `quit: dp` shadowing the
            // deployments alias).
            if canonical_key_for_action(&k).is_some() {
                None
            } else {
                Some((k, v))
            }
        })
        .collect();
    out.sort();
    out.truncate(MAX_CONFIG_ENTRIES);
    out
}

/// Built-in aliases k9s ships in its aliases.yaml template, used when the
/// user has none of their own. (The registry already covers most; these are
/// kept for the aliases view.)
pub fn builtin_aliases() -> Vec<(String, String)> {
    [
        ("dp", "deployments"),
        ("sec", "v1/secrets"),
        ("jo", "jobs"),
        ("cr", "clusterroles"),
        ("crb", "clusterrolebindings"),
        ("ro", "roles"),
        ("rb", "rolebindings"),
        ("np", "networkpolicies"),
        ("charts", "helm"),
        ("chart", "helm"),
        ("bench", "benchmarks"),
        ("usr", "users"),
        ("grp", "groups"),
        ("hz", "pulses"),
        ("q!", "quit"),
        ("qa", "quit"),
    ]
    .iter()
    .map(|(a, t)| (a.to_string(), t.to_string()))
    .collect()
}
/// RGB palette derived from a k9s skin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub fg: (u8, u8, u8),
    pub bg: (u8, u8, u8),
    pub accent: (u8, u8, u8),
    pub dim: (u8, u8, u8),
    pub good: (u8, u8, u8),
    pub warn: (u8, u8, u8),
    pub bad: (u8, u8, u8),
    /// Pulse chart series colors; always padded to 4 so an
    /// incomplete skin palette cannot panic (k9s #4528).
    pub chart: [(u8, u8, u8); 4],
}

impl Default for Palette {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Palette {
    pub const DEFAULT: Self = Self {
        fg: (255, 255, 255),
        bg: (0, 0, 0),
        accent: (0, 255, 255),
        dim: (128, 128, 128),
        good: (0, 255, 0),
        warn: (255, 255, 0),
        bad: (255, 0, 0),
        chart: [(0, 255, 255), (0, 255, 0), (255, 255, 0), (255, 0, 255)],
    };

    #[allow(dead_code)]
    pub fn chart_color(&self, idx: usize) -> (u8, u8, u8) {
        self.chart[idx % self.chart.len()]
    }

    pub fn inverted(&self) -> Self {
        Self {
            fg: self.bg,
            bg: self.fg,
            ..*self
        }
    }
}

fn parse_color(text: &str) -> Option<(u8, u8, u8)> {
    let text = text.trim().trim_start_matches('#');
    if text.len() == 6 && text.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some((
            u8::from_str_radix(&text[0..2], 16).ok()?,
            u8::from_str_radix(&text[2..4], 16).ok()?,
            u8::from_str_radix(&text[4..6], 16).ok()?,
        ));
    }
    if text.len() == 3 && text.chars().all(|c| c.is_ascii_hexdigit()) {
        let v: Vec<u8> = text
            .chars()
            .map(|c| u8::from_str_radix(&c.to_string(), 16).unwrap_or(0) * 17)
            .collect();
        return Some((v[0], v[1], v[2]));
    }
    Some(match text.to_lowercase().as_str() {
        "black" => (0, 0, 0),
        "white" => (255, 255, 255),
        "red" => (255, 0, 0),
        "green" => (0, 255, 0),
        "blue" => (0, 0, 255),
        "yellow" => (255, 255, 0),
        "cyan" | "aqua" => (0, 255, 255),
        "magenta" | "fuchsia" => (255, 0, 255),
        "gray" | "grey" => (128, 128, 128),
        "orange" => (255, 165, 0),
        "purple" => (128, 0, 128),
        "pink" => (255, 192, 203),
        "brown" => (165, 42, 42),
        "lime" => (0, 255, 0),
        "navy" => (0, 0, 128),
        "teal" => (0, 128, 128),
        "silver" => (192, 192, 192),
        "maroon" => (128, 0, 0),
        "olive" => (128, 128, 0),
        _ => return None,
    })
}

/// Kubernetes quantity shape: number + optional suffix.
pub fn valid_quantity(v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() {
        return false;
    }
    let split = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(v.len());
    let (num, suffix) = v.split_at(split);
    num.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.0)
        && matches!(
            suffix,
            "" | "m"
                | "k"
                | "M"
                | "G"
                | "T"
                | "P"
                | "E"
                | "Ki"
                | "Mi"
                | "Gi"
                | "Ti"
                | "Pi"
                | "Ei"
                | "n"
                | "u"
        )
}

/// Parse a k9s skin YAML into a palette (unknown keys ignored).
pub fn parse_skin(text: &str) -> Palette {
    let mut palette = Palette::default();
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sSkinFile>(text) else {
        return palette;
    };
    let skin = file.into_skin();
    let color = |value: &Option<String>| value.as_deref().and_then(parse_color);
    if let Some(body) = &skin.body {
        if let Some(c) = color(&body.fg_color) {
            palette.fg = c;
        }
        if let Some(c) = color(&body.bg_color) {
            palette.bg = c;
        }
    }
    if let Some(c) = skin
        .frame
        .as_ref()
        .and_then(|f| f.title.as_ref())
        .and_then(|t| color(&t.highlight_color))
        .or_else(|| skin.info.as_ref().and_then(|i| color(&i.section_color)))
        .or_else(|| skin.body.as_ref().and_then(|b| color(&b.logo_color)))
    {
        palette.accent = c;
    }
    if let Some(c) = skin
        .frame
        .as_ref()
        .and_then(|f| f.menu.as_ref())
        .and_then(|m| color(&m.fg_color))
    {
        palette.dim = c;
    }
    let status = skin.frame.as_ref().and_then(|f| f.status.as_ref());
    if let Some(c) = status
        .and_then(|st| color(&st.completed_color))
        .or_else(|| status.and_then(|st| color(&st.add_color)))
    {
        palette.good = c;
    }
    if let Some(c) = status.and_then(|st| color(&st.modify_color)) {
        palette.warn = c;
    }
    if let Some(c) = status
        .and_then(|st| color(&st.error_color))
        .or_else(|| status.and_then(|st| color(&st.kill_color)))
    {
        palette.bad = c;
    }
    // charts: {default: {chartColors: [...]}} (or colors:):
    // pad/cycle incomplete palettes instead of indexing past.
    fn find_colors(v: &serde_json::Value) -> Option<Vec<(u8, u8, u8)>> {
        match v {
            serde_json::Value::Object(map) => {
                for key in ["chartColors", "colors"] {
                    if let Some(arr) = map.get(key).and_then(|v| v.as_array()) {
                        let colors: Vec<_> = arr
                            .iter()
                            .filter_map(|c| c.as_str().and_then(parse_color))
                            .collect();
                        if !colors.is_empty() {
                            return Some(colors);
                        }
                    }
                }
                map.values().find_map(find_colors)
            }
            serde_json::Value::Array(arr) => arr.iter().find_map(find_colors),
            _ => None,
        }
    }
    if let Some(colors) = skin
        .extra
        .get("charts")
        .and_then(find_colors)
        .or_else(|| skin.extra.values().find_map(find_colors))
    {
        for i in 0..palette.chart.len() {
            palette.chart[i] = colors[i % colors.len()];
        }
    }
    palette
}

/// Bundled skins (47 names; user skins in skins/<name>.yaml win).
pub fn bundled_skin(name: &str) -> Option<&'static str> {
    bundled_skin_a(name).or_else(|| bundled_skin_b(name).or_else(|| bundled_skin_c(name)))
}

fn bundled_skin_a(name: &str) -> Option<&'static str> {
    Some(match name {
        "dracula" => {
            "k9s:\n  body: {fgColor: '#f8f8f2', bgColor: '#282a36', logoColor: '#bd93f9'}\n  info: {sectionColor: '#ff79c6'}\n  frame:\n    menu: {fgColor: '#6272a4'}\n    status: {completedColor: '#50fa7b', modifyColor: '#f1fa8c', errorColor: '#ff5555'}\n"
        }
        "gruvbox-dark" | "gruvbox" => {
            "k9s:\n  body: {fgColor: '#ebdbb2', bgColor: '#282828', logoColor: '#fabd2f'}\n  info: {sectionColor: '#fe8019'}\n  frame:\n    menu: {fgColor: '#928374'}\n    status: {completedColor: '#b8bb26', modifyColor: '#fabd2f', errorColor: '#fb4934'}\n"
        }
        "nord" => {
            "k9s:\n  body: {fgColor: '#d8dee9', bgColor: '#2e3440', logoColor: '#88c0d0'}\n  info: {sectionColor: '#81a1c1'}\n  frame:\n    menu: {fgColor: '#4c566a'}\n    status: {completedColor: '#a3be8c', modifyColor: '#ebcb8b', errorColor: '#bf616a'}\n"
        }
        "solarized-dark" | "solarized" => {
            "k9s:\n  body: {fgColor: '#839496', bgColor: '#002b36', logoColor: '#268bd2'}\n  info: {sectionColor: '#2aa198'}\n  frame:\n    menu: {fgColor: '#586e75'}\n    status: {completedColor: '#859900', modifyColor: '#b58900', errorColor: '#dc322f'}\n"
        }
        "catppuccin" | "catppuccin-mocha" => {
            "k9s:\n  body: {fgColor: '#cdd6f4', bgColor: '#1e1e2e', logoColor: '#cba6f7'}\n  info: {sectionColor: '#f5c2e7'}\n  frame:\n    menu: {fgColor: '#6c7086'}\n    status: {completedColor: '#a6e3a1', modifyColor: '#f9e2af', errorColor: '#f38ba8'}\n"
        }
        "tokyo-night" => {
            "k9s:\n  body: {fgColor: '#c0caf5', bgColor: '#1a1b26', logoColor: '#7aa2f7'}\n  info: {sectionColor: '#bb9af7'}\n  frame:\n    menu: {fgColor: '#565f89'}\n    status: {completedColor: '#9ece6a', modifyColor: '#e0af68', errorColor: '#f7768e'}\n"
        }
        "monokai" => {
            "k9s:\n  body: {fgColor: '#f8f8f2', bgColor: '#272822', logoColor: '#a6e22e'}\n  info: {sectionColor: '#f92672'}\n  frame:\n    menu: {fgColor: '#75715e'}\n    status: {completedColor: '#a6e22e', modifyColor: '#e6db74', errorColor: '#f92672'}\n"
        }
        "one-dark" | "onedark" => {
            "k9s:\n  body: {fgColor: '#abb2bf', bgColor: '#282c34', logoColor: '#61afef'}\n  info: {sectionColor: '#c678dd'}\n  frame:\n    menu: {fgColor: '#5c6370'}\n    status: {completedColor: '#98c379', modifyColor: '#e5c07b', errorColor: '#e06c75'}\n"
        }
        "ayu-dark" | "ayu" => {
            "k9s:\n  body: {fgColor: '#bfbdb6', bgColor: '#0d1017', logoColor: '#e6b450'}\n  info: {sectionColor: '#ffb454'}\n  frame:\n    menu: {fgColor: '#565b66'}\n    status: {completedColor: '#aad94c', modifyColor: '#ffb454', errorColor: '#f07178'}\n"
        }
        "nightfox" => {
            "k9s:\n  body: {fgColor: '#cdcecf', bgColor: '#192330', logoColor: '#719cd6'}\n  info: {sectionColor: '#9d79d6'}\n  frame:\n    menu: {fgColor: '#575860'}\n    status: {completedColor: '#81b29a', modifyColor: '#dbc074', errorColor: '#c94f6d'}\n"
        }
        "rose-pine" => {
            "k9s:\n  body: {fgColor: '#e0def4', bgColor: '#191724', logoColor: '#c4a7e7'}\n  info: {sectionColor: '#ebbcba'}\n  frame:\n    menu: {fgColor: '#6e6a86'}\n    status: {completedColor: '#9ccfd8', modifyColor: '#f6c177', errorColor: '#eb6f92'}\n"
        }
        "kanagawa" => {
            "k9s:\n  body: {fgColor: '#dcd7ba', bgColor: '#1f1f28', logoColor: '#7e9cd8'}\n  info: {sectionColor: '#957fb8'}\n  frame:\n    menu: {fgColor: '#727169'}\n    status: {completedColor: '#98bb6c', modifyColor: '#e6c384', errorColor: '#e46876'}\n"
        }
        "everforest" => {
            "k9s:\n  body: {fgColor: '#d3c6aa', bgColor: '#2d353b', logoColor: '#a7c080'}\n  info: {sectionColor: '#d699b6'}\n  frame:\n    menu: {fgColor: '#859289'}\n    status: {completedColor: '#a7c080', modifyColor: '#dbbc7f', errorColor: '#e67e80'}\n"
        }
        "github-dark" => {
            "k9s:\n  body: {fgColor: '#c9d1d9', bgColor: '#0d1117', logoColor: '#58a6ff'}\n  info: {sectionColor: '#bc8cff'}\n  frame:\n    menu: {fgColor: '#8b949e'}\n    status: {completedColor: '#3fb950', modifyColor: '#d29922', errorColor: '#f85149'}\n"
        }
        "material" => {
            "k9s:\n  body: {fgColor: '#eeffff', bgColor: '#263238', logoColor: '#89ddff'}\n  info: {sectionColor: '#c792ea'}\n  frame:\n    menu: {fgColor: '#546e7a'}\n    status: {completedColor: '#c3e88d', modifyColor: '#ffcb6b', errorColor: '#f07178'}\n"
        }
        "snazzy" => {
            "k9s:\n  body: {fgColor: '#eff0eb', bgColor: '#282a36', logoColor: '#57c7ff'}\n  info: {sectionColor: '#ff6ac1'}\n  frame:\n    menu: {fgColor: '#686868'}\n    status: {completedColor: '#5af78e', modifyColor: '#f3f99d', errorColor: '#ff5c57'}\n"
        }
        "cobalt2" => {
            "k9s:\n  body: {fgColor: '#ffffff', bgColor: '#193549', logoColor: '#ffc600'}\n  info: {sectionColor: '#ff628c'}\n  frame:\n    menu: {fgColor: '#0088ff'}\n    status: {completedColor: '#3ad900', modifyColor: '#ffc600', errorColor: '#ff628c'}\n"
        }
        "dracula-light" | "alucard" => {
            "k9s:\n  body: {fgColor: '#1f1f1f', bgColor: '#fffbeb', logoColor: '#644ac9'}\n  info: {sectionColor: '#a3144d'}\n  frame:\n    menu: {fgColor: '#6c664b'}\n    status: {completedColor: '#14710a', modifyColor: '#846e15', errorColor: '#cb3a2a'}\n"
        }
        "stock" => {
            "k9s:\n  body: {fgColor: '#ffffff', bgColor: '#000000', logoColor: '#00ffff'}\n  info: {sectionColor: '#00ffff'}\n  frame:\n    menu: {fgColor: '#808080'}\n    status: {completedColor: '#00ff00', modifyColor: '#ffff00', errorColor: '#ff0000'}\n"
        }
        "flash" => {
            "k9s:\n  body: {fgColor: '#000000', bgColor: '#ffff00', logoColor: '#ff0000'}\n  info: {sectionColor: '#ff0000'}\n  frame:\n    menu: {fgColor: '#555555'}\n    status: {completedColor: '#008000', modifyColor: '#ff8c00', errorColor: '#ff0000'}\n"
        }
        _ => return None,
    })
}

fn bundled_skin_b(name: &str) -> Option<&'static str> {
    Some(match name {
        "hotdog" => {
            "k9s:\n  body: {fgColor: '#ffff00', bgColor: '#ff0000', logoColor: '#ffffff'}\n  info: {sectionColor: '#ffffff'}\n  frame:\n    menu: {fgColor: '#ffd700'}\n    status: {completedColor: '#00ff00', modifyColor: '#ffa500', errorColor: '#8b0000'}\n"
        }
        "inverse" => {
            "k9s:\n  body: {fgColor: '#000000', bgColor: '#ffffff', logoColor: '#0000ff'}\n  info: {sectionColor: '#0000ff'}\n  frame:\n    menu: {fgColor: '#666666'}\n    status: {completedColor: '#008000', modifyColor: '#b8860b', errorColor: '#ff0000'}\n"
        }
        "molokai" => {
            "k9s:\n  body: {fgColor: '#f8f8f2', bgColor: '#1b1d1e', logoColor: '#f92672'}\n  info: {sectionColor: '#f92672'}\n  frame:\n    menu: {fgColor: '#75715e'}\n    status: {completedColor: '#a6e22e', modifyColor: '#e6db74', errorColor: '#f92672'}\n"
        }
        "papercolor-dark" => {
            "k9s:\n  body: {fgColor: '#d0d0d0', bgColor: '#1c1c1c', logoColor: '#5fafd7'}\n  info: {sectionColor: '#5fafd7'}\n  frame:\n    menu: {fgColor: '#808080'}\n    status: {completedColor: '#afd787', modifyColor: '#d7af5f', errorColor: '#d75f5f'}\n"
        }
        "papercolor-light" => {
            "k9s:\n  body: {fgColor: '#444444', bgColor: '#eeeeee', logoColor: '#005f87'}\n  info: {sectionColor: '#005f87'}\n  frame:\n    menu: {fgColor: '#878787'}\n    status: {completedColor: '#5f8700', modifyColor: '#af8700', errorColor: '#af0000'}\n"
        }
        "pink" => {
            "k9s:\n  body: {fgColor: '#ffffff', bgColor: '#2d1b2e', logoColor: '#ff69b4'}\n  info: {sectionColor: '#ff69b4'}\n  frame:\n    menu: {fgColor: '#b088b0'}\n    status: {completedColor: '#7fff9f', modifyColor: '#ffd1dc', errorColor: '#ff3366'}\n"
        }
        "pumpkin" => {
            "k9s:\n  body: {fgColor: '#ffe8cc', bgColor: '#2b1608', logoColor: '#ff7518'}\n  info: {sectionColor: '#ff7518'}\n  frame:\n    menu: {fgColor: '#a67c52'}\n    status: {completedColor: '#a3be8c', modifyColor: '#ffb347', errorColor: '#ff4500'}\n"
        }
        "red" => {
            "k9s:\n  body: {fgColor: '#ffd7d7', bgColor: '#2b0000', logoColor: '#ff3333'}\n  info: {sectionColor: '#ff3333'}\n  frame:\n    menu: {fgColor: '#a66'}\n    status: {completedColor: '#7fff7f', modifyColor: '#ffb347', errorColor: '#ff0000'}\n"
        }
        "solarflare" => {
            "k9s:\n  body: {fgColor: '#d7d7af', bgColor: '#18262d', logoColor: '#d7af5f'}\n  info: {sectionColor: '#d7af5f'}\n  frame:\n    menu: {fgColor: '#5f8787'}\n    status: {completedColor: '#afd787', modifyColor: '#d7af5f', errorColor: '#d75f5f'}\n"
        }
        "ubuntu" => {
            "k9s:\n  body: {fgColor: '#ffffff', bgColor: '#300a24', logoColor: '#e95420'}\n  info: {sectionColor: '#e95420'}\n  frame:\n    menu: {fgColor: '#aea79f'}\n    status: {completedColor: '#8ae234', modifyColor: '#fce94f', errorColor: '#ef2929'}\n"
        }
        "vim" => {
            "k9s:\n  body: {fgColor: '#d0d0d0', bgColor: '#1c1c1c', logoColor: '#87afd7'}\n  info: {sectionColor: '#87afd7'}\n  frame:\n    menu: {fgColor: '#808080'}\n    status: {completedColor: '#87d787', modifyColor: '#d7d787', errorColor: '#d78787'}\n"
        }
        "vscode-dark" => {
            "k9s:\n  body: {fgColor: '#d4d4d4', bgColor: '#1e1e1e', logoColor: '#569cd6'}\n  info: {sectionColor: '#569cd6'}\n  frame:\n    menu: {fgColor: '#858585'}\n    status: {completedColor: '#6a9955', modifyColor: '#dcdcaa', errorColor: '#f44747'}\n"
        }
        "vscode-light" => {
            "k9s:\n  body: {fgColor: '#333333', bgColor: '#ffffff', logoColor: '#0000ff'}\n  info: {sectionColor: '#0000ff'}\n  frame:\n    menu: {fgColor: '#767676'}\n    status: {completedColor: '#008000', modifyColor: '#795e26', errorColor: '#cd3131'}\n"
        }
        "gruvbox-light" => {
            "k9s:\n  body: {fgColor: '#3c3836', bgColor: '#fbf1c7', logoColor: '#d79921'}\n  info: {sectionColor: '#d79921'}\n  frame:\n    menu: {fgColor: '#928374'}\n    status: {completedColor: '#79740e', modifyColor: '#b57614', errorColor: '#cc241d'}\n"
        }
        "solarized-light" => {
            "k9s:\n  body: {fgColor: '#657b83', bgColor: '#fdf6e3', logoColor: '#268bd2'}\n  info: {sectionColor: '#268bd2'}\n  frame:\n    menu: {fgColor: '#93a1a1'}\n    status: {completedColor: '#859900', modifyColor: '#b58900', errorColor: '#dc322f'}\n"
        }
        "catppuccin-latte" => {
            "k9s:\n  body: {fgColor: '#4c4f69', bgColor: '#eff1f5', logoColor: '#8839ef'}\n  info: {sectionColor: '#8839ef'}\n  frame:\n    menu: {fgColor: '#9ca0b0'}\n    status: {completedColor: '#40a02b', modifyColor: '#df8e1d', errorColor: '#d20f39'}\n"
        }
        "catppuccin-frappe" => {
            "k9s:\n  body: {fgColor: '#c6d0f5', bgColor: '#303446', logoColor: '#ca9ee6'}\n  info: {sectionColor: '#ca9ee6'}\n  frame:\n    menu: {fgColor: '#838ba7'}\n    status: {completedColor: '#a6d189', modifyColor: '#e5c890', errorColor: '#e78284'}\n"
        }
        "catppuccin-macchiato" => {
            "k9s:\n  body: {fgColor: '#cad3f5', bgColor: '#24273a', logoColor: '#c6a0f6'}\n  info: {sectionColor: '#c6a0f6'}\n  frame:\n    menu: {fgColor: '#8087a2'}\n    status: {completedColor: '#a6da95', modifyColor: '#eed49f', errorColor: '#ed8796'}\n"
        }
        "tokyo-night-light" => {
            "k9s:\n  body: {fgColor: '#3760bf', bgColor: '#e1e2e7', logoColor: '#2e7de9'}\n  info: {sectionColor: '#2e7de9'}\n  frame:\n    menu: {fgColor: '#848cb5'}\n    status: {completedColor: '#587539', modifyColor: '#8c6c3e', errorColor: '#f52a65'}\n"
        }
        "one-light" => {
            "k9s:\n  body: {fgColor: '#383a42', bgColor: '#fafafa', logoColor: '#4078f2'}\n  info: {sectionColor: '#4078f2'}\n  frame:\n    menu: {fgColor: '#a0a1a7'}\n    status: {completedColor: '#50a14f', modifyColor: '#c18401', errorColor: '#e45649'}\n"
        }
        _ => return None,
    })
}

fn bundled_skin_c(name: &str) -> Option<&'static str> {
    Some(match name {
        "ayu-light" => {
            "k9s:\n  body: {fgColor: '#5c6166', bgColor: '#fafafa', logoColor: '#ff9940'}\n  info: {sectionColor: '#ff9940'}\n  frame:\n    menu: {fgColor: '#abb0b6'}\n    status: {completedColor: '#86b300', modifyColor: '#f29718', errorColor: '#f07171'}\n"
        }
        "nightfox-light" => {
            "k9s:\n  body: {fgColor: '#3d2b5a', bgColor: '#faf4ed', logoColor: '#286983'}\n  info: {sectionColor: '#286983'}\n  frame:\n    menu: {fgColor: '#9893a5'}\n    status: {completedColor: '#56949f', modifyColor: '#ea9d34', errorColor: '#b4637a'}\n"
        }
        "rose-pine-dawn" => {
            "k9s:\n  body: {fgColor: '#575279', bgColor: '#faf4ed', logoColor: '#907aa9'}\n  info: {sectionColor: '#907aa9'}\n  frame:\n    menu: {fgColor: '#9893a5'}\n    status: {completedColor: '#56949f', modifyColor: '#ea9d34', errorColor: '#b4637a'}\n"
        }
        "github-light" => {
            "k9s:\n  body: {fgColor: '#24292f', bgColor: '#ffffff', logoColor: '#0969da'}\n  info: {sectionColor: '#0969da'}\n  frame:\n    menu: {fgColor: '#57606a'}\n    status: {completedColor: '#1a7f37', modifyColor: '#9a6700', errorColor: '#cf222e'}\n"
        }
        "sula" => {
            "k9s:\n  body: {fgColor: '#e6e6fa', bgColor: '#1a1a2e', logoColor: '#9370db'}\n  info: {sectionColor: '#9370db'}\n  frame:\n    menu: {fgColor: '#7a7a9e'}\n    status: {completedColor: '#98fb98', modifyColor: '#f0e68c', errorColor: '#ff6b6b'}\n"
        }
        "xterm" => {
            "k9s:\n  body: {fgColor: '#ffffff', bgColor: '#000000', logoColor: '#00cdcd'}\n  info: {sectionColor: '#00cdcd'}\n  frame:\n    menu: {fgColor: '#7f7f7f'}\n    status: {completedColor: '#00cd00', modifyColor: '#cdcd00', errorColor: '#cd0000'}\n"
        }
        "transparent" => {
            "k9s:\n  body: {fgColor: '#ffffff', bgColor: '#000000', logoColor: '#00ffff'}\n"
        }
        _ => return None,
    })
}

pub fn load_skin(name: &str) -> Palette {
    // Skin names come from config/env; refuse path traversal.
    if name.is_empty()
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Palette::default();
    }
    for dir in all_dirs() {
        let path = dir.join("skins").join(format!("{name}.yaml"));
        if let Some(text) = read_config_file(&path) {
            return parse_skin(&text);
        }
    }
    bundled_skin(name).map(parse_skin).unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plugin {
    pub name: String,
    pub shortcut: String,
    pub description: String,
    pub scopes: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    pub background: bool,
    pub confirm: bool,
    pub dangerous: bool,
    /// `override: true`: win over the built-in key (#155).
    pub override_: bool,
    /// `overwriteOutput: true`: background stdout replaces the
    /// generic success flash (#155).
    pub overwrite_output: bool,
    /// `pipes:` shell commands the plugin output flows through.
    pub pipes: Vec<String>,
    pub inputs: Vec<PluginInput>,
}

/// One plugin `inputs:` prompt (#155), max 5 upstream.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginInput {
    pub name: String,
    pub label: String,
    /// string | number | bool | dropdown
    pub input_type: String,
    pub required: bool,
    pub default: String,
    pub options: Vec<String>,
}

fn plugin_from_spec(name: String, spec: crate::types::K9sPluginSpec) -> Option<Plugin> {
    if spec.short_cut.trim().is_empty() || spec.command.trim().is_empty() {
        return None;
    }
    Some(Plugin {
        name,
        shortcut: spec.short_cut,
        description: spec.description,
        scopes: spec.scopes,
        command: spec.command,
        args: spec.args,
        background: spec.background,
        confirm: spec.confirm,
        dangerous: spec.dangerous,
        override_: spec.override_,
        overwrite_output: spec.overwrite_output,
        pipes: spec.pipes,
        inputs: spec
            .inputs
            .into_iter()
            .filter(|i| !i.name.trim().is_empty())
            .take(5)
            .map(|i| PluginInput {
                label: if i.label.is_empty() {
                    i.name.clone()
                } else {
                    i.label
                },
                name: i.name,
                input_type: if i.input_type.is_empty() {
                    "string".into()
                } else {
                    i.input_type.to_ascii_lowercase()
                },
                required: i.required,
                default: match i.default {
                    Some(serde_json::Value::String(v)) => v,
                    Some(serde_json::Value::Bool(v)) => v.to_string(),
                    Some(serde_json::Value::Number(v)) => v.to_string(),
                    _ => String::new(),
                },
                options: i.options,
            })
            .collect(),
    })
}

/// Parse one `plugins/<name>.yaml` file: a bare plugin spec
/// (upstream shape), or a `plugins:` map (#155).
pub fn parse_plugin_file(name: &str, text: &str) -> Vec<Plugin> {
    let mapped = parse_plugins(text);
    if !mapped.is_empty() {
        return mapped;
    }
    let Ok(spec) = crate::yaml::from_str_strict::<crate::types::K9sPluginSpec>(text) else {
        return Vec::new();
    };
    plugin_from_spec(name.to_string(), spec)
        .into_iter()
        .collect()
}

/// Plugins from one config dir: `plugins.yaml` merged with
/// `plugins/*.yaml|yml` (dir files win on name, #155).
fn load_plugins_from(dir: &std::path::Path) -> Vec<Plugin> {
    let mut plugins = read_config_file(&dir.join("plugins.yaml"))
        .map(|text| parse_plugins(&text))
        .unwrap_or_default();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("plugins"))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "yaml" || e == "yml"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for file in files.into_iter().take(MAX_CONFIG_ENTRIES) {
        let Some(name) = file.file_stem().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(text) = read_config_file(&file) {
            plugins = merge_plugins(plugins, parse_plugin_file(name, &text));
        }
    }
    plugins
}

/// Parse k9s `plugins.yaml`.
pub fn parse_plugins(text: &str) -> Vec<Plugin> {
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sPluginsFile>(text) else {
        return Vec::new();
    };
    let mut out: Vec<Plugin> = file
        .into_entries()
        .into_iter()
        .filter_map(|(name, spec)| plugin_from_spec(name, spec))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.truncate(MAX_CONFIG_ENTRIES);
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hotkey {
    pub key: String,
    pub description: String,
    pub command: String,
    pub override_: bool,
}

/// Parse k9s `hotkeys.yaml`.
pub fn parse_hotkeys(text: &str) -> Vec<Hotkey> {
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sHotkeysFile>(text) else {
        return Vec::new();
    };
    let mut out: Vec<Hotkey> = file
        .into_entries()
        .into_iter()
        .filter(|(key, spec)| {
            !spec.short_cut.as_deref().unwrap_or(key).trim().is_empty()
                && !spec.command.trim().is_empty()
        })
        .map(|(key, spec)| {
            // k9s hotkeys.yaml: map key is a name, binding is shortCut
            // (e.g. view-secrets: {shortCut: Shift-Y, ...}); legacy
            // entries keyed by the shortcut itself still work (#52).
            Hotkey {
                key: spec.short_cut.unwrap_or(key),
                description: spec.description,
                command: spec.command,
                override_: spec.override_,
            }
        })
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out.truncate(MAX_CONFIG_ENTRIES);
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct CustomView {
    /// "v1/pods", "apps/v1/deployments", or bare resource name.
    pub key: String,
    pub columns: Vec<String>,
    /// Parallel to `columns`: JSONPath (`.metadata.name`) for
    /// `NAME:.metadata.name` style columns, else None.
    pub column_exprs: Vec<Option<String>>,
    /// Parallel to `columns`: trailing modifiers (`|W`, `|H`,
    /// `|R`, ...) without the `|`, else empty (#156).
    pub column_mods: Vec<String>,
    pub sort_column: Option<String>,
    /// (key, target resource/command)
    pub jumps: Vec<(String, String)>,
}

/// Parse k9s `views.yaml` (custom columns, sort, jumps).
pub fn parse_views(text: &str) -> Vec<CustomView> {
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sViewsFile>(text) else {
        return Vec::new();
    };
    file.into_entries()
        .into_iter()
        .take(MAX_CONFIG_ENTRIES)
        .map(|(key, spec)| {
            let mut columns = Vec::new();
            let mut column_exprs = Vec::new();
            let mut column_mods = Vec::new();
            for s in spec.columns.iter().take(64) {
                // k9s: `NAME:.metadata.name|WR`, `AGE|R`. Strip
                // trailing `|[NTWSLRH]+` modifiers from the whole
                // spec first, or they stick to the JSONPath (#156).
                let (spec_text, mods) = match s.rsplit_once('|') {
                    Some((head, tail))
                        if !tail.is_empty() && tail.chars().all(|c| "NTWSLRH".contains(c)) =>
                    {
                        (head, tail.to_string())
                    }
                    _ => (s.as_str(), String::new()),
                };
                let (head, expr) = match spec_text.split_once(':') {
                    Some((h, e)) if e.trim_start().starts_with('.') => {
                        (h, Some(e.trim().to_string()))
                    }
                    _ => (spec_text, None),
                };
                columns.push(head.trim().to_uppercase());
                column_exprs.push(expr);
                column_mods.push(mods);
            }
            let jumps = spec
                .jumps
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(k, jump)| {
                    let target = jump.target()?;
                    (!k.trim().is_empty() && !target.trim().is_empty())
                        .then(|| (k, target.to_string()))
                })
                .collect();
            CustomView {
                key,
                columns,
                column_exprs,
                column_mods,
                sort_column: spec.sort_column,
                jumps,
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct FastForward {
    pub namespace: String,
    pub target: String,
    pub local: u16,
    pub remote: u16,
}

/// Parse `fastforwards.yaml`: list of {namespace, pod|service, local, remote}.
pub fn parse_fast_forwards(text: &str) -> Vec<FastForward> {
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sFastForwardsFile>(text) else {
        return Vec::new();
    };
    file.into_specs()
        .into_iter()
        .take(MAX_CONFIG_ENTRIES)
        .filter_map(|item| {
            Some(FastForward {
                namespace: item.namespace.unwrap_or_else(|| "default".to_string()),
                target: item.pod.or(item.service).or(item.target)?,
                local: u16::try_from(item.local?).ok().filter(|p| *p > 0)?,
                remote: u16::try_from(item.remote?).ok().filter(|p| *p > 0)?,
            })
        })
        .collect()
}

/// Parse flat `keybindings.yaml`: map of pressed key -> action key.
pub fn parse_keybindings(text: &str) -> Vec<(String, String)> {
    let Ok(file) = crate::yaml::from_str_strict::<crate::types::K9sKeybindingsFile>(text) else {
        return Vec::new();
    };
    // k9s format: views: {all: {keyBindings: {quit: {key: ctrl-c}}}}
    if let Some(views) = file.views {
        let mut out = Vec::new();
        for (_, view) in views {
            for (action, spec) in view.key_bindings.unwrap_or_default() {
                let Some(key) = spec.key() else {
                    continue;
                };
                if !key.trim().is_empty()
                    && let Some(canonical) = canonical_key_for_action(&action)
                {
                    out.push((normalize_key_name(key), canonical.to_string()));
                }
            }
        }
        out.sort();
        out.truncate(MAX_CONFIG_ENTRIES);
        return out;
    }
    let entries = match file.key_bindings {
        Some(entries) => entries,
        None => crate::types::spec_entries(file.rest),
    };
    let mut out: Vec<(String, String)> = entries
        .into_iter()
        .filter_map(|(k, spec)| {
            // Flat form values are bare key strings; a map-form
            // value here was ignored by the old walker (as_str).
            let v = spec.bare?;
            if k.trim().is_empty() || v.trim().is_empty() {
                return None;
            }
            // `quit: Q` is action -> key; invert to pressed -> canonical.
            if let Some(canonical) = canonical_key_for_action(&k) {
                Some((normalize_key_name(&v), canonical.to_string()))
            } else {
                Some((k, v))
            }
        })
        .collect();
    out.sort();
    out.truncate(MAX_CONFIG_ENTRIES);
    out
}

fn normalize_key_name(key: &str) -> String {
    // A bare uppercase letter (`quit: Q`) is Shift-Q: key
    // events name it that way, so the binding must too.
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && c.is_ascii_uppercase()
    {
        return format!("Shift-{c}");
    }
    let lower = key.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("ctrl-") {
        format!("Ctrl-{}", rest.to_uppercase())
    } else if let Some(rest) = lower.strip_prefix("shift-") {
        format!("Shift-{}", rest.to_uppercase())
    } else if let Some(rest) = lower.strip_prefix("alt-") {
        format!("Alt-{}", rest.to_uppercase())
    } else {
        key.to_string()
    }
}

fn canonical_key_for_action(action: &str) -> Option<&'static str> {
    Some(match action {
        "quit" => "Ctrl-C",
        "help" => "?",
        "command" => ":",
        "filter" => "/",
        "describe" => "d",
        "yaml" => "y",
        "edit" => "e",
        "logs" => "l",
        "shell" => "s",
        "attach" => "a",
        "delete" => "Ctrl-D",
        "refresh" => "r",
        "back" => "[",
        "forward" => "]",
        _ => return None,
    })
}

/// All bundled skin names.
#[cfg(test)]
pub fn bundled_skin_names() -> Vec<&'static str> {
    vec![
        "ayu-dark",
        "ayu-light",
        "catppuccin",
        "catppuccin-frappe",
        "catppuccin-latte",
        "catppuccin-macchiato",
        "cobalt2",
        "dracula",
        "dracula-light",
        "everforest",
        "flash",
        "github-dark",
        "github-light",
        "gruvbox-dark",
        "gruvbox-light",
        "hotdog",
        "inverse",
        "kanagawa",
        "material",
        "molokai",
        "monokai",
        "nightfox",
        "nightfox-light",
        "nord",
        "one-dark",
        "one-light",
        "papercolor-dark",
        "papercolor-light",
        "pink",
        "pumpkin",
        "red",
        "rose-pine",
        "rose-pine-dawn",
        "snazzy",
        "solarflare",
        "solarized-dark",
        "solarized-light",
        "stock",
        "sula",
        "tokyo-night",
        "tokyo-night-light",
        "transparent",
        "ubuntu",
        "vim",
        "vscode-dark",
        "vscode-light",
        "xterm",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_k9s_config() {
        let mut cfg = AppConfig::default();
        cfg.apply_yaml(
            r#"
k9s:
  refreshRate: 5
  readOnly: true
  defaultView: deployments
  favoriteNamespaces:
    - kube-system
    - prod
  ui:
    skin: dracula
    headless: true
    enableMouse: false
"#,
        );
        assert_eq!(cfg.refresh_rate_secs, 5.0);
        assert!(cfg.read_only);
        assert_eq!(cfg.default_view, "deployments");
        assert_eq!(cfg.skin.as_deref(), Some("dracula"));
        assert!(cfg.headless);
        assert!(!cfg.mouse);
        assert_eq!(cfg.favorite_namespaces, vec!["kube-system", "prod"]);
    }

    #[test]
    fn parses_v060_schema_keys_and_dangerous_plugin() {
        // #123: namespace.active/favorites, view.active,
        // featureGates.nodeShell were dropped.
        let mut cfg = AppConfig::default();
        cfg.apply_yaml(
            "k9s:\n  namespace:\n    active: prod\n    favorites: [prod, staging]\n  view:\n    active: deployments\n  featureGates:\n    nodeShell: false\n",
        );
        assert_eq!(cfg.default_namespace.as_deref(), Some("prod"));
        assert_eq!(cfg.favorite_namespaces, vec!["prod", "staging"]);
        assert_eq!(cfg.default_view, "deployments");
        assert!(!cfg.node_shell);
        // #140: upstream default config defaultView: "" /
        // defaultNamespace: "" mean unset.
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  defaultView: \"\"\n  defaultNamespace: \"\"\n");
        assert_eq!(cfg.default_view, "pods");
        assert_eq!(cfg.default_namespace, None);
        // #124: dangerous: true must parse.
        let plugins = parse_plugins(
            "plugins:\n  nuke:\n    shortCut: Shift-N\n    command: kubectl\n    dangerous: true\n",
        );
        assert!(plugins[0].dangerous);
    }

    #[test]
    fn issue_153_node_shell_default_off_env_and_shell_pod() {
        // Upstream featureGates.nodeShell defaults to false.
        assert!(!AppConfig::default().node_shell);
        // K9S_FEATURE_GATE_NODE_SHELL overrides config both ways;
        // garbage values are ignored (fail closed stays off).
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  featureGates:\n    nodeShell: true\n");
        assert!(cfg.node_shell);
        cfg.apply_node_shell_env(Some("false"));
        assert!(!cfg.node_shell);
        cfg.apply_node_shell_env(Some("true"));
        assert!(cfg.node_shell);
        cfg.apply_node_shell_env(Some("banana"));
        assert!(cfg.node_shell);
        // k9s.shellPod parses into AppConfig.
        let mut cfg = AppConfig::default();
        cfg.apply_yaml(
            "k9s:\n  shellPod:\n    image: internal.reg/debug:1\n    namespace: ops\n    command: [sleep]\n    args: [\"7200\"]\n    labels:\n      team: core\n    imagePullSecrets: [regcred]\n    limits:\n      cpu: 500m\n      memory: 512Mi\n",
        );
        assert_eq!(cfg.shell_pod.image, "internal.reg/debug:1");
        assert_eq!(cfg.shell_pod.namespace, "ops");
        assert_eq!(cfg.shell_pod.command, vec!["sleep"]);
        assert_eq!(cfg.shell_pod.args, vec!["7200"]);
        assert_eq!(
            cfg.shell_pod.labels.get("team").map(|s| s.as_str()),
            Some("core")
        );
        assert_eq!(cfg.shell_pod.image_pull_secrets, vec!["regcred"]);
        assert_eq!(
            cfg.shell_pod.limits.get("cpu").map(|s| s.as_str()),
            Some("500m")
        );
    }

    #[test]
    fn views_jsonpath_and_keybindings_and_no_exit() {
        let views =
            parse_views("views:\n  v1/pods:\n    columns: [NAME:.metadata.name, STATUS, AGE|R]\n");
        assert_eq!(views[0].columns, vec!["NAME", "STATUS", "AGE"]);
        assert_eq!(views[0].column_exprs[0].as_deref(), Some(".metadata.name"));
        let views = parse_views(
            "views:\n  v1/pods@prod.*:\n    columns: [NAME, 'NODE:.spec.nodeName|W', 'IP|H', 'AGE|R']\n",
        );
        assert_eq!(views[0].columns, vec!["NAME", "NODE", "IP", "AGE"]);
        assert_eq!(views[0].column_exprs[1].as_deref(), Some(".spec.nodeName"));
        assert_eq!(views[0].column_mods[1], "W");
        assert_eq!(views[0].column_mods[2], "H");
        assert_eq!(
            parse_keybindings("quit: Q\n"),
            vec![("Shift-Q".to_string(), "Ctrl-C".to_string())]
        );
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  noExitOnCtrlC: true\n");
        assert!(cfg.no_exit_on_ctrl_c);
    }

    #[test]
    fn parses_skin_plugins_hotkeys() {
        let palette = parse_skin(bundled_skin("dracula").unwrap());
        assert_eq!(palette.bg, (0x28, 0x2a, 0x36));
        assert_eq!(palette.bad, (0xff, 0x55, 0x55));
        let plugins = parse_plugins(
            "plugins:\n  dive:\n    shortCut: Shift-L\n    description: Dive\n    scopes: [containers]\n    command: dive\n    args: [$IMAGE]\n    background: true\n",
        );
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].shortcut, "Shift-L");
        assert!(plugins[0].background);
        let hotkeys =
            parse_hotkeys("hotKeys:\n  shift-1:\n    description: Pods\n    command: pods\n");
        assert_eq!(hotkeys[0].command, "pods");
        assert_eq!(hotkeys[0].key, "shift-1");
        // Standard k9s form: name key + shortCut field (#52).
        let hotkeys = parse_hotkeys(
            "hotKeys:\n  view-secrets:\n    shortCut: Shift-Y\n    description: Secrets\n    command: secrets\n",
        );
        assert_eq!(hotkeys[0].key, "Shift-Y");
        assert_eq!(hotkeys[0].command, "secrets");
    }

    #[test]
    fn parses_views() {
        let views = parse_views(
            "views:\n  v1/pods:\n    columns: [NAME, STATUS, AGE]\n    sortColumn: NAME:asc\n    jumps:\n      shift-p: {resource: deployments}\n",
        );
        assert_eq!(views[0].columns, vec!["NAME", "STATUS", "AGE"]);
        assert_eq!(views[0].jumps[0].1, "deployments");
    }

    #[test]
    fn all_bundled_skins_parse() {
        assert_eq!(bundled_skin_names().len(), 47);
        for name in bundled_skin_names() {
            assert!(bundled_skin(name).is_some(), "{name}");
            let _ = parse_skin(bundled_skin(name).unwrap());
        }
        let bindings = parse_keybindings(
            "views:\n  all:\n    keyBindings:\n      quit: {key: ctrl-q}\n      describe: {key: shift-d}\n",
        );
        assert!(bindings.contains(&("Ctrl-Q".into(), "Ctrl-C".into())));
        assert!(bindings.contains(&("Shift-D".into(), "d".into())));
    }

    #[test]
    fn empty_config_values_do_not_panic() {
        // k9s #4319/#4321: null entries in aliases/thresholds/config.
        let _ = parse_aliases("aliases:\n  po:\n  svc: services\n");
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  thresholds:\n    cpu:\n      warn:\n");
        cfg.apply_yaml("k9s:\n  ui:\n    skin:\n");
        let _ = parse_plugins("plugins:\n  empty:\n");
        let _ = parse_views("views:\n  v1/pods:\n");
        let _ = parse_keybindings("keyBindings:\n  quit:\n");
    }

    #[test]
    fn config_collections_are_capped() {
        let mut text = String::from("plugins:\n");
        for i in 0..2000 {
            text.push_str(&format!(
                "  p{i}:\n    shortCut: Shift-X\n    command: dive\n"
            ));
        }
        assert_eq!(parse_plugins(&text).len(), MAX_CONFIG_ENTRIES);
        let mut text = String::from("aliases:\n");
        for i in 0..2000 {
            text.push_str(&format!("  a{i}: pods\n"));
        }
        assert_eq!(parse_aliases(&text).len(), MAX_CONFIG_ENTRIES);
    }

    #[test]
    fn parses_aliases() {
        let aliases = parse_aliases("aliases:\n  dp: deployments\n  sec: v1/secrets\n");
        assert_eq!(
            aliases,
            vec![
                ("dp".to_string(), "deployments".to_string()),
                ("sec".to_string(), "v1/secrets".to_string())
            ]
        );
    }

    #[test]
    fn garbage_config_is_tolerated() {
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("::not yaml::[");
        assert_eq!(cfg.default_view, "pods");
    }

    #[test]
    fn bool_spellings_do_not_disable_readonly_or_confirm() {
        // Strict-boolean YAML leaves yes/"true" as strings; they
        // must not read as absent (readOnly off, plugin confirm off).
        for yaml in [
            "k9s:\n  readOnly: yes\n",
            "k9s:\n  readOnly: \"true\"\n",
            "k9s:\n  readOnly: on\n",
            "k9s:\n  readOnly: 1\n",
        ] {
            let mut cfg = AppConfig::default();
            cfg.apply_yaml(yaml);
            assert!(cfg.read_only, "{yaml}");
        }
        let plugins = parse_plugins(
            "plugins:\n  x:\n    shortCut: Shift-X\n    command: dive\n    confirm: \"true\"\n    background: yes\n",
        );
        assert!(plugins[0].confirm && plugins[0].background);
        // Bare-string scopes must stay scoped, not widen to all.
        let plugins = parse_plugins(
            "plugins:\n  x:\n    shortCut: Shift-X\n    command: dive\n    scopes: pods\n",
        );
        assert_eq!(plugins[0].scopes, vec!["pods"]);
    }

    #[test]
    fn malformed_config_still_honors_readonly() {
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  readOnly: true\n  ui: [unclosed\n");
        assert!(cfg.read_only);
        // And a malformed file without readOnly leaves it off.
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  ui: [unclosed\n");
        assert!(!cfg.read_only);
        // Other spellings of the same lockdown must fail closed
        // too: quoted key, space before colon, flow mapping,
        // trailing comment, YAML tag.
        for yaml in [
            "k9s:\n  \"readOnly\": true\n  ui: [unclosed\n",
            "k9s:\n  readOnly : true\n  ui: [unclosed\n",
            "k9s: {readOnly: true, ui: [unclosed}\n",
            "k9s:\n  readOnly: true # lockdown\n  ui: [unclosed\n",
            "k9s:\n  readOnly: !!bool true\n  ui: [unclosed\n",
        ] {
            let mut cfg = AppConfig::default();
            cfg.apply_yaml(yaml);
            assert!(cfg.read_only, "{yaml}");
        }
        // A commented-out readOnly must not lock the TUI.
        let mut cfg = AppConfig::default();
        cfg.apply_yaml("k9s:\n  # readOnly: true\n  ui: [unclosed\n");
        assert!(!cfg.read_only);
    }

    #[test]
    fn empty_shortcuts_and_bad_ports_dropped() {
        // Empty plugin shortcut matched every non-char key.
        assert!(parse_plugins("plugins:\n  x:\n    command: dive\n").is_empty());
        assert!(parse_plugins("plugins:\n  x:\n    shortCut: Shift-X\n").is_empty());
        assert!(
            parse_hotkeys("hotKeys:\n  x:\n    command: pods\n").is_empty() || {
                // Legacy key-as-shortcut form: key "x" is a real binding.
                parse_hotkeys("hotKeys:\n  x:\n    command: pods\n")[0].key == "x"
            }
        );
        assert!(parse_keybindings("quit: \"\"\n").is_empty());
        assert!(parse_aliases("aliases:\n  \"\": pods\n").is_empty());
        assert!(
            parse_aliases("aliases:\n  quit: dp\n  dp: deployments\n")
                .contains(&("dp".to_string(), "deployments".to_string()))
        );
        // Port truncation: 70000 must not become 4464.
        assert!(parse_fast_forwards("- {pod: web, local: 70000, remote: 80}\n").is_empty());
        assert!(parse_fast_forwards("- {pod: web, local: 0, remote: 80}\n").is_empty());
        assert_eq!(
            parse_fast_forwards("- {pod: web, local: 8080, remote: 80}\n")[0].local,
            8080
        );
    }

    #[test]
    fn cluster_context_traversal_refused() {
        let base = std::path::Path::new("/cfg/clusters");
        assert!(safe_join(base, "../../etc").is_none());
        assert!(safe_join(base, "/etc").is_none());
        assert!(safe_join(base, "..").is_none());
        // EKS-style names with slashes/colons still work.
        assert_eq!(
            safe_join(base, "arn:aws:eks:us-east-1:123:cluster/prod").unwrap(),
            base.join("arn:aws:eks:us-east-1:123:cluster/prod")
        );
        // Oversized config files read as absent.
        let dir = crate::fsutil::private_temp_dir("kube-oxide-cfg-test").unwrap();
        let path = dir.path().join("config.yaml");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(5 * 1024 * 1024).unwrap();
        drop(file);
        assert!(read_config_file(&path).is_none());
        std::fs::write(&path, "k9s: {}\n").unwrap();
        assert!(read_config_file(&path).is_some());
    }
    #[test]
    fn issue_152_context_config_parity() {
        // 1. EKS/OpenShift sanitization: [:/]+ -> '-'.
        assert_eq!(
            sanitize_context_segment("arn:aws:eks:us-east-1:123:cluster/prod"),
            "arn-aws-eks-us-east-1-123-cluster-prod"
        );
        assert_eq!(
            sanitize_context_segment("default/api-host:6443/user"),
            "default-api-host-6443-user"
        );
        // 3+6. Per-context k9s.skin, portForwardAddress, screenDumpDir.
        let mut cfg = AppConfig::default();
        cfg.apply_yaml(
            "k9s:\n  skin: red\n  portForwardAddress: 0.0.0.0\n  screenDumpDir: /tmp/dumps\n  ui:\n    skin: dracula\n",
        );
        assert_eq!(cfg.skin.as_deref(), Some("red"));
        assert_eq!(cfg.port_forward_address.as_deref(), Some("0.0.0.0"));
        assert_eq!(
            cfg.screen_dump_dir.as_deref(),
            Some(std::path::Path::new("/tmp/dumps"))
        );
        // 4. K9S_CONFIG_DIR is exclusive for config and data.
        let only = vec![PathBuf::from("/tmp/clean")];
        assert_eq!(config_dirs_from(Some("/tmp/clean".into())), only);
        assert_eq!(data_dirs_from(Some("/tmp/clean".into())), only);
        // 5. Per-context files merge over global, key-overriding.
        let aliases = merge_aliases(
            parse_aliases("aliases:\n  a1: pods\n  a2: deployments\n"),
            parse_aliases("aliases:\n  a2: services\n"),
        );
        assert_eq!(
            aliases,
            vec![
                ("a1".to_string(), "pods".to_string()),
                ("a2".to_string(), "services".to_string())
            ]
        );
        let views = merge_views(
            parse_views(
                "views:\n  v1/pods:\n    columns: [NAME]\n  v1/services:\n    columns: [NAME]\n",
            ),
            parse_views("views:\n  v1/pods:\n    columns: [NAME, STATUS]\n"),
        );
        assert_eq!(views.len(), 2);
        assert_eq!(
            views.iter().find(|v| v.key == "v1/pods").unwrap().columns,
            vec!["NAME", "STATUS"]
        );
        let plugins = merge_plugins(
            parse_plugins(
                "plugins:\n  a:\n    shortCut: Shift-A\n    command: a\n  b:\n    shortCut: Shift-B\n    command: b\n",
            ),
            parse_plugins("plugins:\n  b:\n    shortCut: Shift-C\n    command: c\n"),
        );
        assert_eq!(plugins.len(), 2);
        assert_eq!(plugins.iter().find(|p| p.name == "b").unwrap().command, "c");
        let hotkeys = merge_hotkeys(
            parse_hotkeys(
                "hotKeys:\n  a:\n    shortCut: Shift-A\n    command: pods\n  b:\n    shortCut: Shift-B\n    command: services\n",
            ),
            parse_hotkeys("hotKeys:\n  b:\n    shortCut: Shift-B\n    command: deployments\n"),
        );
        assert_eq!(hotkeys.len(), 2);
        assert_eq!(
            hotkeys.iter().find(|h| h.key == "Shift-B").unwrap().command,
            "deployments"
        );
        // Watch list includes per-context hotkeys.yaml.
        let files = config_watch_files_for(Some("prod"), Some("prod"));
        assert!(
            files
                .iter()
                .any(|f| f.ends_with("clusters/prod/prod/hotkeys.yaml")),
            "{files:?}"
        );
    }

    #[test]
    fn issue_155_plugin_fields_and_dir() {
        let plugins = parse_plugins(
            "plugins:\n  x:\n    shortCut: Ctrl-D\n    override: true\n    overwriteOutput: true\n    background: true\n    scopes: [po, deploy]\n    command: kubectl\n    args: [get, po]\n    pipes: [grep fred, wc -l]\n    inputs:\n      - name: message\n        label: Message\n        type: string\n        required: true\n        default: hello\n      - name: env\n        type: dropdown\n        default: staging\n        options: [dev, staging]\n",
        );
        assert_eq!(plugins.len(), 1);
        let plugin = &plugins[0];
        assert!(plugin.override_ && plugin.overwrite_output && plugin.background);
        assert_eq!(plugin.pipes, vec!["grep fred", "wc -l"]);
        assert_eq!(plugin.inputs.len(), 2);
        assert_eq!(plugin.inputs[0].default, "hello");
        assert!(plugin.inputs[0].required);
        assert_eq!(plugin.inputs[1].options, vec!["dev", "staging"]);
        let file = parse_plugin_file(
            "blee",
            "shortCut: g\ndescription: blee\nscopes: [po]\ncommand: kubectl\nargs: [get, po]\npipes: [grep fred]\n",
        );
        assert_eq!(file.len(), 1);
        assert_eq!(file[0].name, "blee");
        assert_eq!(file[0].pipes, vec!["grep fred"]);
        let dir =
            std::env::temp_dir().join(format!("kube-oxide-plugins-155-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::write(
            dir.join("plugins.yaml"),
            "plugins:\n  a:\n    shortCut: Shift-A\n    command: echo\n  b:\n    shortCut: Shift-B\n    command: echo\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("plugins/b.yaml"),
            "shortCut: Shift-C\ncommand: echo\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("plugins/c.yml"),
            "shortCut: Shift-D\ncommand: echo\n",
        )
        .unwrap();
        let loaded = load_plugins_from(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(loaded.len(), 3);
        assert_eq!(
            loaded.iter().find(|p| p.name == "b").unwrap().shortcut,
            "Shift-C"
        );
        assert!(loaded.iter().any(|p| p.name == "c"));
    }
}

#[cfg(test)]
mod upstream_config_tests {
    use super::*;
    #[test]
    fn pulse_palette_incomplete_and_valueless_alias_and_shell_limits() {
        let palette = parse_skin("k9s:\n  charts:\n    default:\n      chartColors: ['#112233']\n");
        assert_eq!(palette.chart_color(0), (0x11, 0x22, 0x33));
        assert_eq!(palette.chart_color(5), (0x11, 0x22, 0x33));
        assert_eq!(
            parse_aliases("aliases:\n  po:\n  svc: services\n"),
            vec![("svc".to_string(), "services".to_string())]
        );
        assert!(valid_quantity("500m"));
        assert!(valid_quantity("512Mi"));
        assert!(!valid_quantity("banana"));
        assert!(!valid_quantity("-1"));
        assert!(!valid_quantity(""));
    }
}
