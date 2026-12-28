use super::*;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceAccount<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    /// Secret refs; only the count is displayed, and entries
    /// are counted even if malformed (old `.len()` behavior).
    pub secrets: Vec<Value>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub image_pull_secrets: Option<Vec<ObjectRef<'a>>>,
}
parse_or_default!(ServiceAccount);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistentVolumeClaim<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PvcSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PvcStatus<'a>,
}
parse_or_default!(PersistentVolumeClaim);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PvcSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub volume_name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub access_modes: Vec<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub storage_class_name: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PvcStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub phase: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map_opt")]
    pub capacity: BTreeMap<&'a str, Option<&'a str>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistentVolume<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PvSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PhaseStatus<'a>,
}
parse_or_default!(PersistentVolume);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PvSpec<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_str_map_opt")]
    pub capacity: BTreeMap<&'a str, Option<&'a str>>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub access_modes: Vec<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub persistent_volume_reclaim_policy: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub claim_ref: Option<ObjectRef<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub storage_class_name: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HorizontalPodAutoscaler<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: HpaSpec<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: HpaStatus,
}
parse_or_default!(HorizontalPodAutoscaler);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HpaSpec<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub scale_target_ref: Option<ObjectRef<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub min_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub max_replicas: Option<i64>,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HpaStatus {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub current_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub desired_replicas: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomResourceDefinition<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: CrdSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: CrdStatus<'a>,
}
parse_or_default!(CustomResourceDefinition);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrdSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub group: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub scope: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub versions: Option<Vec<CrdVersion<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub names: Option<CrdNames<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CrdNames<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub plural: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub singular: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub list_kind: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub short_names: Option<Vec<&'a str>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrdVersion<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub served: bool,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub storage: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrdStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub conditions: Vec<Condition<'a>>,
}

impl CrdStatus<'_> {
    pub fn established(&self) -> bool {
        self.conditions
            .iter()
            .any(|c| c.type_ == Some("Established") && c.status == Some("True"))
    }
}

/// Any object reduced to `status.conditions` (describe
/// condition tables for kinds without a dedicated projection).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusConditions<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: ConditionsStatus<'a>,
}
parse_or_default!(StatusConditions);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConditionsStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub conditions: Option<Vec<Condition<'a>>>,
    #[serde(rename = "observedGeneration", default)]
    pub observed_generation: Option<i64>,
}

/// RoleBinding / ClusterRoleBinding share this shape.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoleBinding<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub role_ref: Option<ObjectRef<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub subjects: Option<Vec<Subject<'a>>>,
}
parse_or_default!(RoleBinding);

// ---------- client API responses / discovery (borrowed) ----------
//
// Shapes the dynamic client reads off apiserver responses.
// Items/objects themselves stay `Value`: they are arbitrary
// (CRD) manifests applied/printed as-is. The envelope around
// them (continue token, watch type, discovery entries) is a
// known shape and is typed here.

/// Presence-aware string map: outer `None` = absent or
/// wrong-typed (not an object); entries keep non-string values
/// as `None` so describe renders `key=` and selectors do not
/// match, exactly like the old `as_object` walks.
pub(crate) fn de_borrowed_opt_str_map_opt<'de: 'a, 'a, D>(
    d: D,
) -> Result<Option<BTreeMap<&'a str, Option<&'a str>>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<BTreeMap<&'de str, Option<&'de str>>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional string map")
        }
        lenient_ignore!(None; bool, i64, u64, f64, str, none, unit, seq);
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<&'de str, BorrowedOptStr<'de>>()? {
                out.insert(k, v.0);
            }
            Ok(Some(out))
        }
    }
    d.deserialize_any(V)
}

/// Non-presence variant of the above (absent/wrong-typed = empty).
pub(crate) fn de_borrowed_str_map_opt<'de: 'a, 'a, D>(
    d: D,
) -> Result<BTreeMap<&'a str, Option<&'a str>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_borrowed_opt_str_map_opt(d)?.unwrap_or_default())
}

/// Double-presence string map: outer `None` = key absent,
/// `Some(None)` = present but null/wrong-typed, `Some(Some)`
/// = a real object. Sanitizer checks warn on absent
/// `resources.limits` / `spec.selector` but not on a present
/// null, matching the old pointer `is_none` checks.
pub(crate) type PresentStrMap<'a> = Option<Option<BTreeMap<&'a str, Option<&'a str>>>>;
pub(crate) type PresentQuantityMap<'a> = Option<Option<BTreeMap<&'a str, QuantityValue>>>;

pub(crate) fn de_borrowed_present_opt_str_map_opt<'de: 'a, 'a, D>(
    d: D,
) -> Result<PresentStrMap<'a>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(de_borrowed_opt_str_map_opt(d)?))
}

/// Double-presence quantity map for container resources:
/// values keep their written form (capacity sums numeric
/// quantities too), keys borrow from the input.
pub(crate) fn de_borrowed_present_opt_quantity_map<'de: 'a, 'a, D>(
    d: D,
) -> Result<PresentQuantityMap<'a>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<Option<BTreeMap<&'de str, QuantityValue>>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional quantity map")
        }
        lenient_ignore!(Some(None); bool, i64, u64, f64, str, none, unit, seq);
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<&'de str, Value>()? {
                let v = match v {
                    Value::String(s) => QuantityValue::Text(s),
                    other => QuantityValue::Other(other),
                };
                out.insert(k, v);
            }
            Ok(Some(Some(out)))
        }
    }
    d.deserialize_any(V)
}

/// Presence-aware optional bool (`privileged: null` is present
/// but not true; only `== Some(true)` matters to callers, and
/// absent vs null both read `None` there).
pub(crate) fn de_borrowed_opt_bool<'de, D>(d: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<bool>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional bool")
        }
        lenient_ignore!(None; i64, u64, f64, str, none, unit, seq, map);
        fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
    }
    d.deserialize_any(V)
}

/// Presence-aware optional i64: outer `None` = key absent,
/// `Some(None)` = present but null/wrong-typed. `runAsUser:
/// null` on a container overrides the pod-level value in the
/// old pointer chain (`Some(Null).or(pod)`), so the distinction
/// is load-bearing.
pub(crate) fn de_borrowed_present_opt_i64<'de, D>(d: D) -> Result<Option<Option<i64>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(de_borrowed_opt_i64(d)?))
}

/// A present key captured verbatim (`Some(Null)` stays `Some`,
/// like `Value::get`), for watch-event objects and other
/// schemaless payloads inside a typed envelope.
pub(crate) fn de_present_value<'de, D>(d: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Value::deserialize(d)?))
}

/// Lenient owned item list: a list clones its items (they are
/// generic manifests), anything else reads as absent so a
/// malformed `items` cannot sink the page metadata beside it.
pub(crate) fn de_lenient_value_vec<'de, D>(d: D) -> Result<Option<Vec<Value>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Array(items) => Some(items),
        _ => None,
    })
}

/// One page of a list response: items plus the pagination
/// metadata. Replaces the old `doc.get("items")` +
/// clone-the-whole-doc `ListPage::parse` pair on every page.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ListResponse {
    #[serde(deserialize_with = "de_lenient_value_vec")]
    pub items: Option<Vec<Value>>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ListMeta,
}

impl ListResponse {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
    /// Continue token for the next page, if any.
    pub fn cont(&self) -> Option<String> {
        self.metadata.cont.clone().filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListMeta {
    #[serde(rename = "continue", deserialize_with = "de_opt_string")]
    pub cont: Option<String>,
    #[serde(deserialize_with = "de_opt_string")]
    pub resource_version: Option<String>,
    pub remaining_item_count: Option<i64>,
}

/// One watch event envelope; `object` is the watched manifest
/// (or a Status for ERROR), schemaless by design.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchEvent<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_present_value")]
    pub object: Option<Value>,
}

impl<'a> WatchEvent<'a> {
    pub fn parse(v: &'a Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
    /// `object.message` of an ERROR event (a Status object).
    pub fn error_message(&self) -> Option<&str> {
        self.object.as_ref().and_then(|o| Status::parse(o).message)
    }
}

/// `meta.k8s.io/v1` Status (watch ERROR object, API errors).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Status<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub message: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub code: Option<i64>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub details: Option<StatusDetails<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusDetails<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub uid: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
}

/// ServiceAccount TokenRequest response (`create token`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenRequest<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: TokenRequestStatus<'a>,
}
parse_or_default!(TokenRequest);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenRequestStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub token: Option<&'a str>,
}
parse_or_default!(Status);

/// `/version` response (only the field callers display; the
/// full document is still passed through verbatim for
/// `kubectl version -o json`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VersionInfo<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "gitVersion")]
    pub git_version: Option<&'a str>,
}
parse_or_default!(VersionInfo);

/// Exec credential plugin response
/// (`client.authentication.k8s.io/v1` ExecCredential).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecCredential<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "apiVersion")]
    pub api_version: Option<&'a str>,
    /// Presence-aware: absent status is an error, a present but
    /// malformed one falls through to "neither token nor cert",
    /// matching the old `get("status")` chain.
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub status: Option<ExecCredentialStatus<'a>>,
}
parse_or_default!(ExecCredential);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExecCredentialStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub token: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub client_certificate_data: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub client_key_data: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub expiration_timestamp: Option<&'a str>,
}

/// Legacy discovery: `/apis` APIGroupList.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiGroupList<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub groups: Vec<ApiGroup<'a>>,
}
parse_or_default!(ApiGroupList);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ApiGroup<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub versions: Vec<GroupVersion<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub preferred_version: Option<GroupVersion<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupVersion<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub version: Option<&'a str>,
}

/// Legacy discovery: `/api/v1`, `/apis/<group>/<version>`
/// APIResourceList.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiResourceList<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub resources: Option<Vec<ApiResource<'a>>>,
}
parse_or_default!(ApiResourceList);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ApiResource<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub singular_name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub namespaced: bool,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub verbs: Vec<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub short_names: Vec<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub categories: Vec<&'a str>,
}

/// Aggregated discovery (KEP-3352): APIGroupDiscoveryList.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiGroupDiscoveryList<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub items: Option<Vec<ApiGroupDiscovery<'a>>>,
}
parse_or_default!(ApiGroupDiscoveryList);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiGroupDiscovery<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub versions: Option<Vec<ApiVersionDiscovery<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiVersionDiscovery<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub version: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub resources: Option<Vec<ApiResourceDiscovery<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ApiResourceDiscovery<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub resource: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub singular_resource: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub scope: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub response_kind: Option<ObjectRef<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub verbs: Vec<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub short_names: Vec<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub categories: Vec<&'a str>,
}

/// Server-side Table (`meta.k8s.io/v1`, #54) response page.
/// Cells are arbitrary scalars the server rendered, kept as
/// `Value` and stringified by the caller; row objects are
/// partial (metadata only), which is the memory win.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TableDoc {
    #[serde(deserialize_with = "de_string_default")]
    pub kind: String,
    #[serde(rename = "columnDefinitions", deserialize_with = "de_spec_list")]
    pub columns: Vec<TableColumnDoc>,
    #[serde(deserialize_with = "de_spec_list")]
    pub rows: Vec<TableRowDoc>,
    #[serde(deserialize_with = "de_struct_default")]
    pub metadata: TableMetaDoc,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TableColumnDoc {
    #[serde(deserialize_with = "de_string_default")]
    pub name: String,
    #[serde(deserialize_with = "de_opt_i64_default")]
    pub priority: i64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TableRowDoc {
    #[serde(deserialize_with = "de_lenient_value_vec_default")]
    pub cells: Vec<Value>,
    #[serde(deserialize_with = "de_opt_struct")]
    pub object: Option<PartialObjectDoc>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PartialObjectDoc {
    #[serde(deserialize_with = "de_struct_default")]
    pub metadata: TableObjectMetaDoc,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TableObjectMetaDoc {
    #[serde(deserialize_with = "de_string_default")]
    pub name: String,
    #[serde(deserialize_with = "de_string_default")]
    pub namespace: String,
    #[serde(deserialize_with = "de_owned_str_map")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TableMetaDoc {
    #[serde(rename = "continue", deserialize_with = "de_opt_string")]
    pub cont: Option<String>,
}

pub(crate) fn de_opt_i64_default<'de, D>(d: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        _ => 0,
    })
}

pub(crate) fn de_lenient_value_vec_default<'de, D>(d: D) -> Result<Vec<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_lenient_value_vec(d)?.unwrap_or_default())
}

pub(crate) fn de_owned_str_map<'de, D>(d: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Object(map) => map
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
            .collect(),
        _ => BTreeMap::new(),
    })
}

/// On-disk discovery cache document (our own format, written
/// and read by the client). Strict on purpose: any field of
/// the wrong shape rejects the whole file, like the old
/// `?`-chained `Value` walk — a tampered cache must miss, not
/// partially load. Unknown keys are ignored, as before.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct DiscoveryCacheFile {
    pub version: u64,
    pub cluster: String,
    pub context: String,
    pub fetched_at: u64,
    pub checksum: String,
    pub resources: Vec<DiscoveryCacheEntry>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct DiscoveryCacheEntry {
    pub group: String,
    pub version: String,
    pub resource: String,
    pub namespaced: bool,
    pub kind: String,
    pub shortnames: Vec<String>,
    pub verbs: Vec<String>,
    pub categories: Vec<String>,
    pub singular_name: String,
}
