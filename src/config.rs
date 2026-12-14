// SPDX-License-Identifier: Apache-2.0
//! Configuration: reads k9s's own config files so an existing k9s setup
//! carries over.
//!
//! Paths (XDG, like k9s):
//! - config:  `$XDG_CONFIG_HOME/k9s/config.yaml`   (fallback `~/.config/k9s/`)
//! - aliases: `$XDG_DATA_HOME/k9s/aliases.yaml`    (fallback `~/.local/share/k9s/`)
//! - skins:   `$XDG_DATA_HOME/k9s/skins/<name>.yaml`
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
    /// (alias, target) from aliases.yaml.
    pub aliases: Vec<(String, String)>,
    pub favorite_namespaces: Vec<String>,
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
            aliases: Vec::new(),
            favorite_namespaces: Vec::new(),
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

pub fn config_dirs() -> Vec<PathBuf> {
    let base = xdg_dir("XDG_CONFIG_HOME", ".config");
    vec![base.join("kube-oxide"), base.join("k9s")]
}

pub fn data_dirs() -> Vec<PathBuf> {
    let base = xdg_dir("XDG_DATA_HOME", ".local/share");
    vec![base.join("kube-oxide"), base.join("k9s")]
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
        if let Some(path) = first_existing(&data_dirs(), "aliases.yaml") {
            if let Ok(text) = std::fs::read_to_string(&path) {
                cfg.aliases = parse_aliases(&text);
            }
            cfg.aliases_path = Some(path);
        }
        // Env overrides k9s honors.
        if let Ok(ns) = std::env::var("K9S_DEFAULT_NAMESPACE")
            && !ns.is_empty()
        {
            cfg.default_namespace = Some(ns);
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
        if let Some(v) = k9s.get("defaultView").and_then(|v| v.as_str()) {
            self.default_view = v.to_string();
        }
        if let Some(list) = k9s.get("favoriteNamespaces").and_then(|v| v.as_sequence()) {
            self.favorite_namespaces = list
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
        .filter_map(|(k, v)| Some((k.as_str()?.to_string(), v.as_str()?.to_string())))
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
