use super::*;

/// A krew plugin manifest (`index/<index>/plugins/<name>.yaml`).
/// A receipt (`receipts/<name>.yaml`) is the same document plus
/// `status.source`, hence the alias below.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewPlugin {
    #[serde(
        rename = "apiVersion",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    #[serde(
        deserialize_with = "de_struct_default",
        skip_serializing_if = "KrewMetadata::is_empty"
    )]
    pub metadata: KrewMetadata,
    #[serde(
        deserialize_with = "de_struct_default",
        skip_serializing_if = "KrewSpec::is_empty"
    )]
    pub spec: KrewSpec,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<KrewStatus>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Installed-plugin receipt: the manifest as installed, with
/// `status.source.name` recording which index it came from.
pub type KrewReceipt = KrewPlugin;

impl KrewPlugin {
    pub fn name(&self) -> &str {
        self.metadata.name.as_deref().unwrap_or("")
    }
    pub fn version(&self) -> &str {
        self.spec.version.as_deref().unwrap_or("")
    }
    pub fn source_index(&self) -> Option<&str> {
        // Upstream normalizes an empty source name to the
        // default index (#157); surface it as None so callers
        // apply their default instead of building "/<name>".
        self.status
            .as_ref()
            .and_then(|s| s.source.as_ref())
            .and_then(|s| s.name.as_deref())
            .filter(|name| !name.is_empty())
    }
    pub fn set_source_index(&mut self, index: &str) {
        self.status.get_or_insert_with(Default::default).source = Some(KrewSource {
            name: Some(index.to_string()),
            extra: BTreeMap::new(),
        });
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewMetadata {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl KrewMetadata {
    pub(crate) fn is_empty(&self) -> bool {
        self.name.is_none() && self.extra.is_empty()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KrewSpec {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub homepage: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub short_description: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub caveats: Option<String>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub platforms: Vec<KrewPlatform>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl KrewSpec {
    pub(crate) fn is_empty(&self) -> bool {
        self.version.is_none()
            && self.homepage.is_none()
            && self.short_description.is_none()
            && self.description.is_none()
            && self.caveats.is_none()
            && self.platforms.is_empty()
            && self.extra.is_empty()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewPlatform {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub uri: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub sha256: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub bin: Option<String>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub files: Vec<KrewFileMapping>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub selector: Option<KrewSelector>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewFileMapping {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub from: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub to: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// k8s label selector over the `{os, arch}` labels krew exposes.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KrewSelector {
    #[serde(
        deserialize_with = "de_opt_string_map",
        skip_serializing_if = "is_empty_map"
    )]
    pub match_labels: BTreeMap<String, Option<String>>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub match_expressions: Vec<KrewMatchExpression>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewMatchExpression {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub key: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub operator: Option<String>,
    #[serde(
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub values: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewStatus {
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<KrewSource>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewSource {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// ---------- kubeconfig (owned, partial) ----------

/// The slice of kubeconfig the helm namespace fallback reads.
/// The full file (clusters/users/auth) stays with the kube
/// client config loader; unknown keys ride in `extra`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Kubeconfig {
    #[serde(
        rename = "apiVersion",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    #[serde(
        rename = "current-context",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub current_context: Option<String>,
    /// Presence-aware: `config view --minify` keeps the
    /// preferences block verbatim when present.
    #[serde(
        deserialize_with = "de_present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub preferences: Option<Value>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub contexts: Vec<KubeconfigContext>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub clusters: Vec<KubeconfigNamed>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub users: Vec<KubeconfigNamed>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Kubeconfig {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
    /// Named entries of a section (`contexts`/`clusters`/`users`).
    pub fn entry_names<'a>(&'a self, section: &str) -> Vec<Option<&'a str>> {
        match section {
            "contexts" => self.contexts.iter().map(|c| c.name.as_deref()).collect(),
            "clusters" => self.clusters.iter().map(|c| c.name.as_deref()).collect(),
            "users" => self.users.iter().map(|c| c.name.as_deref()).collect(),
            _ => Vec::new(),
        }
    }
}

/// A named kubeconfig entry whose body is not modeled here
/// (cluster/user); unknown fields ride in `extra`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeconfigNamed {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl KubeconfigNamed {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeconfigContext {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<KubeconfigContextBody>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl KubeconfigContext {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeconfigContextBody {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub cluster: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub user: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
