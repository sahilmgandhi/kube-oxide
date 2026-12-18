// SPDX-License-Identifier: Apache-2.0
//! Configuration: reads k9s's own config files so an existing k9s setup
//! carries over.
//!
//! Paths (like k9s v0.60):
//! - `$K9S_CONFIG_DIR` wins when set.
//! - config + aliases/plugins/views/hotkeys/keybindings/skins:
//!   `$XDG_CONFIG_HOME/k9s/` (fallback `~/.config/k9s/`), with the
//!   legacy `$XDG_DATA_HOME/k9s/` (fallback `~/.local/share/k9s/`)
//!   still searched for data files.
//! - macOS default: `~/Library/Application Support/k9s/`.
//!
//! kube-oxide's own dir (`kube-oxide/` instead of `k9s/`) is checked first
//! so users can diverge without touching their k9s setup.

use std::path::PathBuf;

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
        }
    }
}

fn xdg_dir(env: &str, fallback: &str) -> PathBuf {
    if let Ok(dir) = std::env::var(env)
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(fallback)
}

fn macos_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() {
        return Vec::new();
    }
    let base = PathBuf::from(home).join("Library/Application Support");
    vec![base.join("kube-oxide"), base.join("k9s")]
}

fn dedup(mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.retain({
        let mut seen = std::collections::HashSet::new();
        move |d| seen.insert(d.clone())
    });
    dirs
}

pub fn config_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(dir) = std::env::var("K9S_CONFIG_DIR")
        && !dir.is_empty()
    {
        dirs.push(PathBuf::from(dir));
    }
    let base = xdg_dir("XDG_CONFIG_HOME", ".config");
    dirs.push(base.join("kube-oxide"));
    dirs.push(base.join("k9s"));
    dirs.extend(macos_dirs());
    dedup(dirs)
}

pub fn data_dirs() -> Vec<PathBuf> {
    let base = xdg_dir("XDG_DATA_HOME", ".local/share");
    let mut dirs = vec![base.join("kube-oxide"), base.join("k9s")];
    dirs.extend(macos_dirs());
    dedup(dirs)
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

impl AppConfig {
    pub fn load() -> Self {
        let mut cfg = AppConfig::default();
        if let Some(path) = first_existing(&config_dirs(), "config.yaml") {
            if let Ok(text) = std::fs::read_to_string(&path) {
                cfg.apply_yaml(&text);
            }
            cfg.config_path = Some(path);
        }
        if let Some(path) = first_existing(&all_dirs(), "aliases.yaml") {
            if let Ok(text) = std::fs::read_to_string(&path) {
                cfg.aliases = parse_aliases(&text);
            }
            cfg.aliases_path = Some(path);
        }
        if let Some(path) = first_existing(&all_dirs(), "plugins.yaml")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            cfg.plugins = parse_plugins(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "hotkeys.yaml")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            cfg.hotkeys = parse_hotkeys(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "views.yaml")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            cfg.views = parse_views(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "fastforwards.yaml")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            cfg.fast_forwards = parse_fast_forwards(&text);
        }
        if let Some(path) = first_existing(&all_dirs(), "keybindings.yaml")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            cfg.keybindings = parse_keybindings(&text);
        }
        // Per-context config: clusters/<cluster>/<context>/config.yaml
        // overrides global when K9S_CONTEXT/K9S_CLUSTER identify it.
        if let (Ok(cluster), Ok(context)) =
            (std::env::var("K9S_CLUSTER"), std::env::var("K9S_CONTEXT"))
            && let Some(dir) = all_dirs()
                .into_iter()
                .find(|d| d.join("clusters").join(&cluster).exists())
                .or_else(|| data_dirs().into_iter().next())
        {
            // Cluster-level files (context-agnostic, k9s #4392)
            // load first; per-context files override them.
            let cluster_dir = dir.join("clusters").join(&cluster);
            if let Ok(text) = std::fs::read_to_string(cluster_dir.join("config.yaml")) {
                cfg.apply_yaml(&text);
            }
            if let Ok(text) = std::fs::read_to_string(cluster_dir.join("views.yaml")) {
                cfg.views = parse_views(&text);
            }
            if let Ok(text) = std::fs::read_to_string(cluster_dir.join("aliases.yaml")) {
                cfg.aliases = parse_aliases(&text);
            }
            let path = cluster_dir.join(&context).join("config.yaml");
            if let Ok(text) = std::fs::read_to_string(&path) {
                cfg.apply_yaml(&text);
            }
            let ctx_dir = cluster_dir.join(&context);
            if let Ok(text) = std::fs::read_to_string(ctx_dir.join("aliases.yaml")) {
                cfg.aliases = parse_aliases(&text);
            }
            if let Ok(text) = std::fs::read_to_string(ctx_dir.join("plugins.yaml")) {
                cfg.plugins = parse_plugins(&text);
            }
            if let Ok(text) = std::fs::read_to_string(ctx_dir.join("views.yaml")) {
                cfg.views = parse_views(&text);
            }
            if let Ok(text) = std::fs::read_to_string(ctx_dir.join("keybindings.yaml")) {
                cfg.keybindings = parse_keybindings(&text);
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
        if std::env::var("K9S_READ_ONLY").is_ok_and(|v| v == "true" || v == "1") {
            cfg.read_only = true;
        }
        cfg
    }

    /// Apply a k9s `config.yaml`. Tolerant: unknown keys are ignored, so a
    /// full k9s config loads even where kube-oxide doesn't implement a knob
    /// yet (those are tracked in PARITY.md).
    pub fn apply_yaml(&mut self, text: &str) {
        let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
            return;
        };
        let k9s = doc.get("k9s").unwrap_or(&doc);
        if let Some(v) = k9s.get("refreshRate").and_then(|v| v.as_f64())
            && v > 0.0
        {
            self.refresh_rate_secs = v;
        }
        if let Some(v) = k9s.get("readOnly").and_then(|v| v.as_bool()) {
            self.read_only = v;
        }
        if let Some(v) = k9s.get("noExitOnCtrlC").and_then(|v| v.as_bool()) {
            self.no_exit_on_ctrl_c = v;
        }
        if let Some(v) = k9s.get("defaultView").and_then(|v| v.as_str()) {
            self.default_view = v.to_string();
        }
        if let Some(list) = k9s.get("favoriteNamespaces").and_then(|v| v.as_sequence()) {
            self.favorite_namespaces = list
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        if let Some(list) = k9s.get("workloads").and_then(|v| v.as_sequence()) {
            self.workload_resources = list
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        if let Some(v) = k9s.get("defaultNamespace").and_then(|v| v.as_str()) {
            self.default_namespace = Some(v.to_string());
        }
        if let Some(ui) = k9s.get("ui") {
            if let Some(v) = ui.get("skin").and_then(|v| v.as_str()) {
                self.skin = Some(v.to_string());
            }
            if let Some(v) = ui.get("headless").and_then(|v| v.as_bool()) {
                self.headless = v;
            }
            if let Some(v) = ui.get("logoless").and_then(|v| v.as_bool()) {
                self.logoless = v;
            }
            if let Some(v) = ui.get("crumbsless").and_then(|v| v.as_bool()) {
                self.crumbsless = v;
            }
            if let Some(v) = ui.get("splashless").and_then(|v| v.as_bool()) {
                self.splashless = v;
            }
            if let Some(v) = ui.get("enableMouse").and_then(|v| v.as_bool()) {
                self.mouse = v;
            }
        }
    }
}

/// Parse k9s `aliases.yaml`:
/// ```yaml
/// aliases:
///   dp: deployments
/// ```
pub fn parse_aliases(text: &str) -> Vec<(String, String)> {
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return Vec::new();
    };
    let Some(map) = doc
        .get("aliases")
        .and_then(|v| v.as_mapping())
        .or_else(|| doc.as_mapping())
    else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = map
        .iter()
        .filter_map(|(k, v)| {
            let (k, v) = (k.as_str()?, v.as_str()?);
            // `quit: Q` is action -> key; invert to pressed -> canonical.
            if let Some(canonical) = canonical_key_for_action(k) {
                Some((normalize_key_name(v), canonical.to_string()))
            } else {
                Some((k.to_string(), v.to_string()))
            }
        })
        .collect();
    out.sort();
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
    ]
    .iter()
    .map(|(a, t)| (a.to_string(), t.to_string()))
    .collect()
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
    fn views_jsonpath_and_keybindings_and_no_exit() {
        let views =
            parse_views("views:\n  v1/pods:\n    columns: [NAME:.metadata.name, STATUS, AGE|R]\n");
        assert_eq!(views[0].columns, vec!["NAME", "STATUS", "AGE"]);
        assert_eq!(views[0].column_exprs[0].as_deref(), Some(".metadata.name"));
        assert_eq!(
            parse_keybindings("quit: Q\n"),
            vec![("Q".to_string(), "Ctrl-C".to_string())]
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
        assert!(bundled_skin_names().len() >= 44);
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
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            fg: (255, 255, 255),
            bg: (0, 0, 0),
            accent: (0, 255, 255),
            dim: (128, 128, 128),
            good: (0, 255, 0),
            warn: (255, 255, 0),
            bad: (255, 0, 0),
        }
    }
}

impl Palette {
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

fn yaml_color(doc: &serde_yaml_ng::Value, path: &[&str]) -> Option<(u8, u8, u8)> {
    let mut cur = doc;
    for key in path {
        cur = cur.get(key)?;
    }
    parse_color(cur.as_str()?)
}

/// Parse a k9s skin YAML into a palette (unknown keys ignored).
pub fn parse_skin(text: &str) -> Palette {
    let mut palette = Palette::default();
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return palette;
    };
    let k9s = doc.get("k9s").unwrap_or(&doc);
    if let Some(c) = yaml_color(k9s, &["body", "fgColor"]) {
        palette.fg = c;
    }
    if let Some(c) = yaml_color(k9s, &["body", "bgColor"]) {
        palette.bg = c;
    }
    if let Some(c) = yaml_color(k9s, &["frame", "title", "highlightColor"])
        .or_else(|| yaml_color(k9s, &["info", "sectionColor"]))
        .or_else(|| yaml_color(k9s, &["body", "logoColor"]))
    {
        palette.accent = c;
    }
    if let Some(c) = yaml_color(k9s, &["frame", "menu", "fgColor"]) {
        palette.dim = c;
    }
    if let Some(c) = yaml_color(k9s, &["frame", "status", "completedColor"])
        .or_else(|| yaml_color(k9s, &["frame", "status", "addColor"]))
    {
        palette.good = c;
    }
    if let Some(c) = yaml_color(k9s, &["frame", "status", "modifyColor"]) {
        palette.warn = c;
    }
    if let Some(c) = yaml_color(k9s, &["frame", "status", "errorColor"])
        .or_else(|| yaml_color(k9s, &["frame", "status", "killColor"]))
    {
        palette.bad = c;
    }
    palette
}

/// Bundled skins (subset of k9s' 44; user skins in skins/<name>.yaml win).
pub fn bundled_skin(name: &str) -> Option<&'static str> {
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
        if let Ok(text) = std::fs::read_to_string(&path) {
            return parse_skin(&text);
        }
    }
    bundled_skin(name).map(parse_skin).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plugin {
    pub name: String,
    pub shortcut: String,
    pub description: String,
    pub scopes: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    pub background: bool,
    pub confirm: bool,
}

/// Parse k9s `plugins.yaml`.
pub fn parse_plugins(text: &str) -> Vec<Plugin> {
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return Vec::new();
    };
    let Some(map) = doc
        .get("plugins")
        .and_then(|v| v.as_mapping())
        .or_else(|| doc.as_mapping())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, spec) in map {
        let Some(name) = name.as_str() else { continue };
        let get_str = |key: &str| {
            spec.get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let get_list = |key: &str| -> Vec<String> {
            spec.get(key)
                .and_then(|v| v.as_sequence())
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default()
        };
        out.push(Plugin {
            name: name.to_string(),
            shortcut: get_str("shortCut"),
            description: get_str("description"),
            scopes: get_list("scopes"),
            command: get_str("command"),
            args: get_list("args"),
            background: spec
                .get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            confirm: spec
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hotkey {
    pub key: String,
    pub description: String,
    pub command: String,
}

/// Parse k9s `hotkeys.yaml`.
pub fn parse_hotkeys(text: &str) -> Vec<Hotkey> {
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return Vec::new();
    };
    let Some(map) = doc
        .get("hotKeys")
        .and_then(|v| v.as_mapping())
        .or_else(|| doc.get("hotkeys").and_then(|v| v.as_mapping()))
        .or_else(|| doc.as_mapping())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, spec) in map {
        let Some(key) = key.as_str() else { continue };
        // k9s hotkeys.yaml: map key is a name, binding is shortCut
        // (e.g. view-secrets: {shortCut: Shift-Y, ...}); legacy
        // entries keyed by the shortcut itself still work (#52).
        let shortcut = spec.get("shortCut").and_then(|v| v.as_str()).unwrap_or(key);
        out.push(Hotkey {
            key: shortcut.to_string(),
            description: spec
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            command: spec
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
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
    pub sort_column: Option<String>,
    /// (key, target resource/command)
    pub jumps: Vec<(String, String)>,
}

/// Parse k9s `views.yaml` (custom columns, sort, jumps).
pub fn parse_views(text: &str) -> Vec<CustomView> {
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return Vec::new();
    };
    let Some(map) = doc
        .get("views")
        .and_then(|v| v.as_mapping())
        .or_else(|| doc.as_mapping())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, spec) in map {
        let Some(key) = key.as_str() else { continue };
        let (columns, column_exprs): (Vec<String>, Vec<Option<String>>) = spec
            .get("columns")
            .and_then(|v| v.as_sequence())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| {
                        // k9s: `NAME:.metadata.name`, `AGE|R` (modifier).
                        let (head, expr) = match s.split_once(':') {
                            Some((h, e)) if e.trim_start().starts_with('.') => {
                                (h, Some(e.trim().to_string()))
                            }
                            _ => (s, None),
                        };
                        let head = head.split('|').next().unwrap_or(head).trim();
                        (head.to_uppercase(), expr)
                    })
                    .unzip()
            })
            .unwrap_or_default();
        let jumps = spec
            .get("jumps")
            .and_then(|v| v.as_mapping())
            .map(|jumps| {
                jumps
                    .iter()
                    .filter_map(|(k, v)| {
                        let target = v
                            .get("resource")
                            .and_then(|r| r.as_str())
                            .or_else(|| v.get("command").and_then(|r| r.as_str()))
                            .or_else(|| v.as_str())?;
                        Some((k.as_str()?.to_string(), target.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(CustomView {
            key: key.to_string(),
            columns,
            column_exprs,
            sort_column: spec
                .get("sortColumn")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            jumps,
        });
    }
    out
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
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return Vec::new();
    };
    let list = doc
        .get("fastForwards")
        .and_then(|v| v.as_sequence())
        .or_else(|| doc.as_sequence());
    let Some(list) = list else { return Vec::new() };
    list.iter()
        .filter_map(|item| {
            Some(FastForward {
                namespace: item
                    .get("namespace")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default")
                    .to_string(),
                target: item
                    .get("pod")
                    .or_else(|| item.get("service"))
                    .or_else(|| item.get("target"))
                    .and_then(|v| v.as_str())?
                    .to_string(),
                local: item.get("local").and_then(|v| v.as_u64())? as u16,
                remote: item.get("remote").and_then(|v| v.as_u64())? as u16,
            })
        })
        .collect()
}

/// Parse flat `keybindings.yaml`: map of pressed key -> action key.
pub fn parse_keybindings(text: &str) -> Vec<(String, String)> {
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return Vec::new();
    };
    // k9s format: views: {all: {keyBindings: {quit: {key: ctrl-c}}}}
    if let Some(views) = doc.get("views").and_then(|v| v.as_mapping()) {
        let mut out = Vec::new();
        for (_, view) in views {
            if let Some(bindings) = view.get("keyBindings").and_then(|v| v.as_mapping()) {
                for (action, spec) in bindings {
                    let key = spec
                        .get("key")
                        .or_else(|| spec.get("shortCut"))
                        .and_then(|v| v.as_str())
                        .or_else(|| spec.as_str());
                    let (Some(action), Some(key)) = (action.as_str(), key) else {
                        continue;
                    };
                    if let Some(canonical) = canonical_key_for_action(action) {
                        out.push((normalize_key_name(key), canonical.to_string()));
                    }
                }
            }
        }
        out.sort();
        return out;
    }
    let map = doc
        .get("keyBindings")
        .and_then(|v| v.as_mapping())
        .or_else(|| doc.as_mapping());
    let Some(map) = map else { return Vec::new() };
    let mut out: Vec<(String, String)> = map
        .iter()
        .filter_map(|(k, v)| {
            let (k, v) = (k.as_str()?, v.as_str()?);
            // `quit: Q` is action -> key; invert to pressed -> canonical.
            if let Some(canonical) = canonical_key_for_action(k) {
                Some((normalize_key_name(v), canonical.to_string()))
            } else {
                Some((k.to_string(), v.to_string()))
            }
        })
        .collect();
    out.sort();
    out
}

fn normalize_key_name(key: &str) -> String {
    if let Some(rest) = key.strip_prefix("ctrl-") {
        format!("Ctrl-{}", rest.to_uppercase())
    } else if let Some(rest) = key.strip_prefix("shift-") {
        format!("Shift-{}", rest.to_uppercase())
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
