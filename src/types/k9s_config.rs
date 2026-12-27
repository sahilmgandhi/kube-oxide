use super::*;

/// `config.yaml`: either wrapped in `k9s:` or bare at the root.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sConfigFile {
    #[serde(
        deserialize_with = "de_present_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub k9s: Option<Option<K9sConfig>>,
    #[serde(flatten)]
    pub root: K9sConfig,
}

impl K9sConfigFile {
    pub fn into_config(self) -> K9sConfig {
        match self.k9s {
            Some(Some(config)) => config,
            // Present-but-null/wrong-typed `k9s:`: no settings,
            // and the root is not consulted (old behavior).
            Some(None) => K9sConfig::default(),
            None => self.root,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sConfig {
    #[serde(
        deserialize_with = "de_opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub refresh_rate: Option<f64>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub read_only: Option<bool>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub no_exit_on_ctrl_c: Option<bool>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_view: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub favorite_namespaces: Option<Vec<String>>,
    /// Extra resources for :workloads (k9s #4089).
    #[serde(
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub workloads: Option<Vec<String>>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_namespace: Option<String>,
    /// Per-context skin directly under `k9s:` (#152); wins over
    /// `ui.skin`, loses to `K9S_SKIN`.
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub skin: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub port_forward_address: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub screen_dump_dir: Option<String>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub ui: Option<K9sUi>,
    /// k9s v0.60 schema: `namespace: {active, favorites}`.
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<K9sNamespace>,
    /// k9s v0.60 schema: `view: {active}`.
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub view: Option<K9sView>,
    /// k9s v0.60 schema: `featureGates: {nodeShell}`.
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub feature_gates: Option<K9sFeatureGates>,
    /// k9s `shellPod:` node-shell pod overrides (#153).
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_pod: Option<K9sShellPod>,
    /// Unimplemented k9s knobs (thresholds, logger, ...) are kept
    /// verbatim so a round-trip would not drop them.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sNamespace {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub active: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub favorites: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sView {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub active: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sFeatureGates {
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_shell: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `k9s.shellPod` (#153): every field optional, defaults are
/// applied by `crate::config::ShellPodConfig`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sShellPod {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub image: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub command: Option<Vec<String>>,
    #[serde(
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub args: Option<Vec<String>>,
    #[serde(
        deserialize_with = "de_opt_string_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub labels: BTreeMap<String, Option<String>>,
    #[serde(
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_pull_secrets: Option<Vec<String>>,
    #[serde(
        deserialize_with = "de_opt_string_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub limits: BTreeMap<String, Option<String>>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub host_path_volume: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sUi {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub skin: Option<String>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub headless: Option<bool>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub logoless: Option<bool>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub crumbsless: Option<bool>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub splashless: Option<bool>,
    #[serde(
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub enable_mouse: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `aliases.yaml`: `aliases: {dp: deployments}` or a bare map.
/// Non-string targets read as `None` and are dropped by callers.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sAliasesFile {
    #[serde(
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub aliases: Option<Vec<(String, Option<String>)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sAliasesFile {
    pub fn into_entries(self) -> Vec<(String, Option<String>)> {
        self.aliases.unwrap_or_else(|| spec_entries(self.rest))
    }
}

/// `plugins.yaml`: `plugins: {name: {...}}` or a bare map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sPluginsFile {
    #[serde(
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub plugins: Option<Vec<(String, K9sPluginSpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sPluginsFile {
    pub fn into_entries(self) -> Vec<(String, K9sPluginSpec)> {
        self.plugins.unwrap_or_else(|| spec_entries(self.rest))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sPluginSpec {
    #[serde(deserialize_with = "de_string_default")]
    pub short_cut: String,
    #[serde(deserialize_with = "de_string_default")]
    pub description: String,
    #[serde(deserialize_with = "de_string_list")]
    pub scopes: Vec<String>,
    #[serde(deserialize_with = "de_string_default")]
    pub command: String,
    #[serde(deserialize_with = "de_string_list")]
    pub args: Vec<String>,
    #[serde(deserialize_with = "de_bool_default")]
    pub background: bool,
    #[serde(deserialize_with = "de_bool_default")]
    pub confirm: bool,
    #[serde(deserialize_with = "de_bool_default")]
    pub dangerous: bool,
    #[serde(rename = "override", deserialize_with = "de_bool_default")]
    pub override_: bool,
    #[serde(deserialize_with = "de_bool_default")]
    pub overwrite_output: bool,
    #[serde(deserialize_with = "de_string_list")]
    pub pipes: Vec<String>,
    #[serde(deserialize_with = "de_spec_list")]
    pub inputs: Vec<K9sPluginInputSpec>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One `inputs:` entry (#155): prompted before the plugin runs,
/// referenced in args as `$INPUT_<NAME>`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sPluginInputSpec {
    #[serde(deserialize_with = "de_string_default")]
    pub name: String,
    #[serde(deserialize_with = "de_string_default")]
    pub label: String,
    #[serde(rename = "type", deserialize_with = "de_string_default")]
    pub input_type: String,
    #[serde(deserialize_with = "de_bool_default")]
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(deserialize_with = "de_string_list")]
    pub options: Vec<String>,
}

/// `hotkeys.yaml`: `hotKeys:` (standard), `hotkeys:`, or bare.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sHotkeysFile {
    #[serde(
        rename = "hotKeys",
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub hot_keys: Option<Vec<(String, K9sHotkeySpec)>>,
    #[serde(
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub hotkeys: Option<Vec<(String, K9sHotkeySpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sHotkeysFile {
    pub fn into_entries(self) -> Vec<(String, K9sHotkeySpec)> {
        self.hot_keys
            .or(self.hotkeys)
            .unwrap_or_else(|| spec_entries(self.rest))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sHotkeySpec {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub short_cut: Option<String>,
    #[serde(deserialize_with = "de_string_default")]
    pub description: String,
    #[serde(deserialize_with = "de_string_default")]
    pub command: String,
    #[serde(rename = "override", deserialize_with = "de_bool_default")]
    pub override_: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `views.yaml`: `views: {v1/pods: {...}}` or a bare map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sViewsFile {
    #[serde(
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub views: Option<Vec<(String, K9sViewSpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sViewsFile {
    pub fn into_entries(self) -> Vec<(String, K9sViewSpec)> {
        self.views.unwrap_or_else(|| spec_entries(self.rest))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sViewSpec {
    #[serde(deserialize_with = "de_string_list")]
    pub columns: Vec<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub sort_column: Option<String>,
    #[serde(
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub jumps: Option<Vec<(String, K9sJumpSpec)>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A view jump target: `{resource: deployments}`,
/// `{command: pods}`, or a bare string.
#[derive(Debug, Default, Clone, Serialize)]
pub struct K9sJumpSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Bare-string form, captured when the entry is not a map.
    #[serde(skip)]
    pub bare: Option<String>,
}

impl<'de> Deserialize<'de> for K9sJumpSpec {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // Manual impl so the bare-string form works.
        let value = Value::deserialize(d)?;
        Ok(match value {
            Value::String(s) => K9sJumpSpec {
                bare: Some(s),
                ..Default::default()
            },
            other => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct MapForm {
                    #[serde(deserialize_with = "de_opt_string")]
                    resource: Option<String>,
                    #[serde(deserialize_with = "de_opt_string")]
                    command: Option<String>,
                }
                let form: MapForm = serde_json::from_value(other).unwrap_or_default();
                K9sJumpSpec {
                    resource: form.resource,
                    command: form.command,
                    bare: None,
                }
            }
        })
    }
}

impl K9sJumpSpec {
    pub fn target(&self) -> Option<&str> {
        self.resource
            .as_deref()
            .or(self.command.as_deref())
            .or(self.bare.as_deref())
    }
}

/// `fastforwards.yaml`: `fastForwards: [...]` or a bare list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum K9sFastForwardsFile {
    Wrapped {
        #[serde(
            default,
            rename = "fastForwards",
            deserialize_with = "de_opt_spec_list",
            skip_serializing_if = "Option::is_none"
        )]
        fast_forwards: Option<Vec<K9sFastForwardSpec>>,
    },
    List(#[serde(deserialize_with = "de_spec_list")] Vec<K9sFastForwardSpec>),
}

impl K9sFastForwardsFile {
    pub fn into_specs(self) -> Vec<K9sFastForwardSpec> {
        match self {
            Self::Wrapped { fast_forwards } => fast_forwards.unwrap_or_default(),
            Self::List(list) => list,
        }
    }
}

impl Default for K9sFastForwardsFile {
    fn default() -> Self {
        Self::Wrapped {
            fast_forwards: None,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sFastForwardSpec {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub pod: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub service: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub target: Option<String>,
    #[serde(
        deserialize_with = "de_opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub local: Option<u64>,
    #[serde(
        deserialize_with = "de_opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `keybindings.yaml`, all three forms k9s uses:
/// `views: {all: {keyBindings: {quit: {key: ctrl-c}}}}`,
/// `keyBindings: {...}`, or a flat action->key map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sKeybindingsFile {
    #[serde(
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub views: Option<Vec<(String, K9sKeybindingView)>>,
    #[serde(
        rename = "keyBindings",
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_bindings: Option<Vec<(String, K9sKeybindingSpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sKeybindingView {
    #[serde(
        rename = "keyBindings",
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_bindings: Option<Vec<(String, K9sKeybindingSpec)>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One binding: `{key: ctrl-c}` / `{shortCut: ...}` or a bare
/// key string (flat form). Null/wrong-typed reads as no key.
#[derive(Debug, Default, Clone, Serialize)]
pub struct K9sKeybindingSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(rename = "shortCut", skip_serializing_if = "Option::is_none")]
    pub short_cut: Option<String>,
    #[serde(skip)]
    pub bare: Option<String>,
}

impl<'de> Deserialize<'de> for K9sKeybindingSpec {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(d)?;
        Ok(match value {
            Value::String(s) => K9sKeybindingSpec {
                bare: Some(s),
                ..Default::default()
            },
            other => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct MapForm {
                    #[serde(deserialize_with = "de_opt_string")]
                    key: Option<String>,
                    #[serde(rename = "shortCut", deserialize_with = "de_opt_string")]
                    short_cut: Option<String>,
                }
                let form: MapForm = serde_json::from_value(other).unwrap_or_default();
                K9sKeybindingSpec {
                    key: form.key,
                    short_cut: form.short_cut,
                    bare: None,
                }
            }
        })
    }
}

impl K9sKeybindingSpec {
    pub fn key(&self) -> Option<&str> {
        self.key
            .as_deref()
            .or(self.short_cut.as_deref())
            .or(self.bare.as_deref())
    }
}

/// A k9s skin file: `k9s: {body: ..., frame: ...}` or bare.
/// Only the colors the palette reads are typed; the rest of a
/// real skin (views, dialogs, ...) rides in `extra`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sSkinFile {
    #[serde(
        deserialize_with = "de_present_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub k9s: Option<Option<K9sSkin>>,
    #[serde(flatten)]
    pub root: K9sSkin,
}

impl K9sSkinFile {
    pub fn into_skin(self) -> K9sSkin {
        match self.k9s {
            Some(Some(skin)) => skin,
            Some(None) => K9sSkin::default(),
            None => self.root,
        }
    }
}

macro_rules! skin_section {
    ($name:ident, $(($field:ident, $rename:literal)),+ $(,)?) => {
        #[derive(Debug, Default, Clone, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name {
            $(
                #[serde(
                    rename = $rename,
                    deserialize_with = "de_opt_string",
                    skip_serializing_if = "Option::is_none"
                )]
                pub $field: Option<String>,
            )+
            #[serde(flatten)]
            pub extra: BTreeMap<String, Value>,
        }
    };
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sSkin {
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub body: Option<SkinBody>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub info: Option<SkinInfo>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub frame: Option<SkinFrame>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

skin_section!(
    SkinBody,
    (fg_color, "fgColor"),
    (bg_color, "bgColor"),
    (logo_color, "logoColor")
);
skin_section!(SkinInfo, (section_color, "sectionColor"));

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SkinFrame {
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<SkinFrameTitle>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub menu: Option<SkinFrameMenu>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<SkinFrameStatus>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

skin_section!(SkinFrameTitle, (highlight_color, "highlightColor"));
skin_section!(SkinFrameMenu, (fg_color, "fgColor"));
skin_section!(
    SkinFrameStatus,
    (completed_color, "completedColor"),
    (add_color, "addColor"),
    (modify_color, "modifyColor"),
    (error_color, "errorColor"),
    (kill_color, "killColor")
);

// ---------- Helm chart / release / repo files (owned) ----------
