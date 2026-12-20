use super::*;

/// `Chart.yaml` metadata (also the `chart.metadata` embedded in
/// a release secret, and the base of a repo index entry).
/// Scalar fields coerce like the old `load_chart` walker
/// (`version: 1.0` reads as written, not as a float error).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartMeta {
    #[serde(
        rename = "apiVersion",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        rename = "appVersion",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        rename = "type",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub type_: Option<String>,
    #[serde(
        rename = "kubeVersion",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kube_version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<String>,
    #[serde(
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub home: Option<String>,
    #[serde(
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sources: Vec<String>,
    #[serde(
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub keywords: Vec<String>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub maintainers: Vec<ChartMaintainer>,
    #[serde(
        deserialize_with = "de_coerced_string_map",
        skip_serializing_if = "is_empty_map"
    )]
    pub annotations: BTreeMap<String, String>,
    #[serde(
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub dependencies: Vec<ChartDependency>,
    #[serde(deserialize_with = "de_bool_default", skip_serializing_if = "is_false")]
    pub deprecated: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Parse a typed document from YAML. A syntactically valid
/// document that is not a map (list, scalar) reads as the
/// default struct, like the old `Value` walkers (whose field
/// lookups all missed); a syntax error is an error.
pub(crate) fn from_yaml_lenient<T>(text: &str) -> Result<T, serde_saphyr::Error>
where
    T: DeserializeOwned + Default,
{
    match crate::yaml::from_str::<T>(text) {
        Ok(value) => Ok(value),
        Err(err) => match crate::yaml::from_str::<Value>(text) {
            Ok(_) => Ok(T::default()),
            Err(_) => Err(err),
        },
    }
}

impl ChartMeta {
    /// Parse Chart.yaml text (see `from_yaml_lenient`).
    pub fn from_yaml(text: &str) -> Result<Self, serde_saphyr::Error> {
        from_yaml_lenient(text)
    }

    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }
    pub fn version(&self) -> &str {
        self.version.as_deref().unwrap_or("")
    }
    pub fn app_version(&self) -> &str {
        self.app_version.as_deref().unwrap_or("")
    }
    pub fn description(&self) -> &str {
        self.description.as_deref().unwrap_or("")
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartMaintainer {
    #[serde(
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    #[serde(
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartDependency {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    /// Coerced (`version: 1.0` displays as written); null/absent
    /// displays empty, matching `value_to_string`.
    #[serde(
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub alias: Option<String>,
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub condition: Option<String>,
    #[serde(
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    /// `import-values` entries are arbitrary chart data.
    #[serde(rename = "import-values", skip_serializing_if = "Option::is_none")]
    pub import_values: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One Helm release as stored (JSON) in its
/// `sh.helm.release.v1.*` secret. Unknown fields from real Helm
/// ride in `extra` so a
/// read-modify-write (supersede, rollback) preserves them.
/// `config`/`chart.values` are arbitrary user values: `Value`
/// by design.
/// MCP tool-call arguments (agent tools). Fields are typed;
/// validation of unknown/null/wrong-typed arguments happens on
/// the raw object first so error kinds stay exact, and
/// `replicas` stays verbatim for its missing-vs-wrong-type
/// distinction.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentToolArgs<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub resource: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub filter: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub pod: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub container: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub raw: Option<bool>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub previous: Option<bool>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub warnings_only: Option<bool>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub show_secrets: Option<bool>,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub tail: Option<u64>,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub since_seconds: Option<u64>,
    #[serde(deserialize_with = "de_present_value")]
    pub replicas: Option<Value>,
}
parse_or_default!(AgentToolArgs);

/// JSON-RPC request envelope. Fields stay verbatim `Value`:
/// id echo, value-kind error messages, and unknown-key
/// rejection need the raw shapes.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpRequest<'a> {
    #[serde(deserialize_with = "de_present_value")]
    pub jsonrpc: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub id: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub method: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub params: Option<Value>,
    #[serde(skip)]
    pub _marker: std::marker::PhantomData<&'a ()>,
}
parse_or_default!(McpRequest);

/// MCP params across methods (initialize/tools/list/tools/call);
/// verbatim fields for exact invalid-params errors.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpParams {
    #[serde(rename = "_meta", deserialize_with = "de_present_value")]
    pub meta: Option<Value>,
    #[serde(rename = "protocolVersion", deserialize_with = "de_present_value")]
    pub protocol_version: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub capabilities: Option<Value>,
    #[serde(rename = "clientInfo", deserialize_with = "de_present_value")]
    pub client_info: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub cursor: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub name: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub arguments: Option<Value>,
}

impl McpParams {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// MCP client capabilities (initialize); verbatim fields.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpCapabilities {
    #[serde(deserialize_with = "de_present_value")]
    pub experimental: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub sampling: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub roots: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub elicitation: Option<Value>,
}

impl McpCapabilities {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpRoots {
    #[serde(rename = "listChanged", deserialize_with = "de_present_value")]
    pub list_changed: Option<Value>,
}

impl McpRoots {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// MCP clientInfo (initialize); verbatim fields.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpClientInfo {
    #[serde(deserialize_with = "de_present_value")]
    pub name: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub version: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub title: Option<Value>,
}

impl McpClientInfo {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// Synthetic TUI context for a :workloads row
/// (`{"workload": {resource, namespace, name}}`), as opposed to
/// a real object stored in the same slot.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkloadContext<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub workload: Option<WorkloadTarget<'a>>,
}
parse_or_default!(WorkloadContext);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkloadTarget<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub resource: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
}

/// Sprig cert dict (`genCA`/`buildCustomCert` result passed
/// back into `genSignedCert`): Go field names Cert/Key.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CertDict {
    #[serde(rename = "Cert", deserialize_with = "de_opt_string")]
    pub cert: Option<String>,
    #[serde(rename = "Key", deserialize_with = "de_opt_string")]
    pub key: Option<String>,
}

impl CertDict {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// Chart.lock: resolved dependencies + digest.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartLock {
    #[serde(
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub digest: Option<String>,
    #[serde(
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub dependencies: Option<Vec<ChartDependency>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Provenance signed-body `files:` digest map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProvFiles {
    #[serde(deserialize_with = "de_opt_string_map")]
    pub files: BTreeMap<String, Option<String>>,
}

/// Helm plugin.yaml (helm plugin install/list/run).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmPluginYaml {
    #[serde(deserialize_with = "de_string_default")]
    pub name: String,
    #[serde(deserialize_with = "de_string_default")]
    pub version: String,
    #[serde(deserialize_with = "de_string_default")]
    pub description: String,
    #[serde(deserialize_with = "de_string_default")]
    pub usage: String,
    #[serde(deserialize_with = "de_string_default")]
    pub command: String,
    #[serde(
        rename = "platformCommand",
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub platform_command: Option<Vec<HelmPlatformCommand>>,
    #[serde(
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub hooks: Option<HelmPluginHooks>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmPlatformCommand {
    #[serde(deserialize_with = "de_opt_string")]
    pub command: Option<String>,
    #[serde(deserialize_with = "de_string_default")]
    pub os: String,
    #[serde(deserialize_with = "de_string_default")]
    pub arch: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmPluginHooks {
    #[serde(deserialize_with = "de_opt_string")]
    pub install: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub update: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
