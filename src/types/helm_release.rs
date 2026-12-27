use super::*;

/// OCI registry token response. Fields stay verbatim `Value`:
/// a present-but-non-string `token` must not fall through to
/// `access_token` (the old `get().or_else()` chain).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OciTokenResponse {
    #[serde(deserialize_with = "de_present_value")]
    pub token: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub access_token: Option<Value>,
}

impl OciTokenResponse {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
    /// The bearer token, exactly as the old chain read it.
    pub fn bearer(&self) -> Option<&str> {
        self.token
            .as_ref()
            .or(self.access_token.as_ref())
            .and_then(Value::as_str)
    }
    pub fn has_any(&self) -> bool {
        self.token.as_ref().and_then(Value::as_str).is_some()
            || self.access_token.as_ref().and_then(Value::as_str).is_some()
    }
}

/// OCI tags list response.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OciTags {
    #[serde(deserialize_with = "de_string_list")]
    pub tags: Vec<String>,
}

impl OciTags {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// OCI image manifest / index (the chart-layer walk).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OciManifest {
    #[serde(
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub manifests: Option<Vec<OciDescriptor>>,
    #[serde(
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub layers: Option<Vec<OciDescriptor>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl OciManifest {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OciDescriptor {
    #[serde(rename = "mediaType", deserialize_with = "de_opt_string")]
    pub media_type: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub digest: Option<String>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub size: Option<u64>,
    #[serde(deserialize_with = "de_opt_string_map")]
    pub annotations: BTreeMap<String, Option<String>>,
    #[serde(deserialize_with = "de_opt_struct")]
    pub platform: Option<OciPlatform>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OciPlatform {
    #[serde(deserialize_with = "de_opt_string")]
    pub architecture: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub os: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Docker/Helm registry config (`auths` map); unknown entries
/// and fields are preserved for round-tripping.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerConfig {
    #[serde(deserialize_with = "de_opt_spec_map")]
    pub auths: Option<Vec<(String, DockerAuthEntry)>>,
    /// Docker credential-helper configuration (#149).
    #[serde(rename = "credsStore", deserialize_with = "de_opt_string")]
    pub creds_store: Option<String>,
    #[serde(rename = "credHelpers", deserialize_with = "de_opt_string_map")]
    pub cred_helpers: BTreeMap<String, Option<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl DockerConfig {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerAuthEntry {
    #[serde(deserialize_with = "de_opt_string")]
    pub auth: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub username: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub password: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Artifact Hub package search response (`helm search hub`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ArtifactHubSearch {
    #[serde(
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub packages: Option<Vec<ArtifactHubPackage>>,
}

impl ArtifactHubSearch {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ArtifactHubPackage {
    #[serde(deserialize_with = "de_opt_string")]
    pub name: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub version: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub app_version: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_opt_struct")]
    pub repository: Option<ArtifactHubRepository>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ArtifactHubRepository {
    #[serde(deserialize_with = "de_opt_string")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmRelease {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(
        deserialize_with = "de_opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<u64>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub info: Option<HelmReleaseInfo>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub chart: Option<HelmReleaseChart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub manifest: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,
    #[serde(
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub hooks: Option<Vec<HelmHook>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl HelmRelease {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }
    pub fn namespace(&self) -> &str {
        self.namespace.as_deref().unwrap_or("")
    }
    pub fn version(&self) -> u64 {
        self.version.unwrap_or(0)
    }
    pub fn status(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.status.as_deref())
            .unwrap_or("")
    }
    pub fn manifest(&self) -> &str {
        self.manifest.as_deref().unwrap_or("")
    }
    /// Release notes: upstream Helm stores them in
    /// `info.notes`; older oxide releases used top-level
    /// `notes`. Read either, prefer upstream's location.
    pub fn notes(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.notes.as_deref())
            .or(self.notes.as_deref())
            .unwrap_or("")
    }
    pub fn hooks(&self) -> &[HelmHook] {
        self.hooks.as_deref().unwrap_or(&[])
    }
    pub fn last_deployed(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.last_deployed.as_deref())
            .unwrap_or("")
    }
    pub fn description(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.description.as_deref())
            .unwrap_or("")
    }
    pub fn chart_metadata(&self) -> Option<&ChartMeta> {
        self.chart.as_ref().and_then(|c| c.metadata.as_ref())
    }
    /// Set `info.status` (superseded/uninstalled/deployed),
    /// creating `info` when absent like the old index assignment.
    pub fn set_status(&mut self, status: &str) {
        self.info.get_or_insert_with(Default::default).status = Some(status.to_string());
    }
    pub fn set_info_description(&mut self, description: String) {
        self.info.get_or_insert_with(Default::default).description = Some(description);
    }
    pub fn set_last_deployed(&mut self, when: String) {
        self.info.get_or_insert_with(Default::default).last_deployed = Some(when);
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmReleaseInfo {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub first_deployed: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_deployed: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub deleted: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmReleaseChart {
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub metadata: Option<ChartMeta>,
    /// Chart default values: arbitrary user data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<Value>,
    /// Chart template files, upstream `chart.templates`
    /// (`[{name, data}]`, data base64 of the raw template).
    #[serde(
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub templates: Option<Vec<HelmChartFile>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One chart file in a stored release (`chart.templates[]`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmChartFile {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    /// Base64 of the raw file contents (Go `[]byte` JSON).
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub data: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One stored hook (`release.hooks[]`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmHook {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub manifest: Option<String>,
    #[serde(deserialize_with = "de_string_list")]
    pub events: Vec<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<i64>,
    #[serde(
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub delete_policies: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `repositories.yaml` in the Helm config dir.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmRepositoriesFile {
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
    pub generated: Option<String>,
    /// `repositories: null` / wrong-typed reads as empty (the
    /// old code had to special-case that before mutating, #66).
    #[serde(deserialize_with = "de_spec_list")]
    pub repositories: Vec<HelmRepository>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl HelmRepositoriesFile {
    /// The shape written for a fresh file.
    pub fn fresh() -> Self {
        Self {
            api_version: Some(String::new()),
            // Upstream Helm parses this as RFC3339; "" broke
            // every later `helm` command (#115).
            generated: Some(crate::util::now_rfc3339()),
            repositories: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmRepository {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub username: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub password: Option<String>,
    /// repositories.yaml TLS/credential fields (#149),
    /// persisted by `repo add` and honored on downloads.
    #[serde(
        rename = "caFile",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub ca_file: Option<String>,
    #[serde(
        rename = "certFile",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub cert_file: Option<String>,
    #[serde(
        rename = "keyFile",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_file: Option<String>,
    #[serde(
        rename = "insecure_skip_tls_verify",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub insecure_skip_tls_verify: bool,
    #[serde(
        rename = "pass_credentials_all",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub pass_credentials_all: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A chart repository `index.yaml`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmIndex {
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
    pub generated: Option<String>,
    #[serde(deserialize_with = "de_index_entries")]
    pub entries: BTreeMap<String, Vec<ChartIndexEntry>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

pub(crate) fn de_index_entries<'de, D>(
    d: D,
) -> Result<BTreeMap<String, Vec<ChartIndexEntry>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (k, spec_list(v).unwrap_or_default()))
            .collect(),
        _ => BTreeMap::new(),
    })
}

/// One version entry in a repo index: chart metadata plus the
/// download fields. `version` is strict (search displayed only
/// string versions) while `appVersion` coerces, matching the
/// old search walker.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartIndexEntry {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        rename = "appVersion",
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub urls: Vec<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub digest: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub created: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// ---------- Krew plugin manifests / receipts (owned) ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_repositories_generated_is_rfc3339() {
        // #115: generated: "" broke upstream Helm.
        let generated = HelmRepositoriesFile::fresh().generated.unwrap();
        assert!(
            generated.len() >= 20 && generated.ends_with('Z'),
            "{generated}"
        );
        assert_eq!(&generated[4..5], "-");
        assert_eq!(&generated[10..11], "T");
    }
}
