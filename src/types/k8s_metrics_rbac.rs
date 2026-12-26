use super::*;

/// metrics.k8s.io PodMetrics / NodeMetrics items.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PodMetrics<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub containers: Option<Vec<ContainerMetrics<'a>>>,
}
parse_or_default!(PodMetrics);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerMetrics<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub usage: ResourceUsage<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeMetrics<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub usage: ResourceUsage<'a>,
}
parse_or_default!(NodeMetrics);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourceUsage<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub cpu: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub memory: Option<&'a str>,
}

/// Endpoints (core v1): subsets of addresses x ports.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Endpoints<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    /// Presence-aware: describe prints the section only when
    /// `subsets` really is a list.
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub subsets: Option<Vec<EndpointSubset<'a>>>,
}
parse_or_default!(Endpoints);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EndpointSubset<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub addresses: Option<Vec<EndpointAddress<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub not_ready_addresses: Option<Vec<EndpointAddress<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub ports: Option<Vec<EndpointPort<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointAddress<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub hostname: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointPort<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub port: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub protocol: Option<&'a str>,
}

/// Lease (coordination.k8s.io/v1), node describe section.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Lease<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: LeaseSpec<'a>,
}
parse_or_default!(Lease);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LeaseSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub holder_identity: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub acquire_time: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub renew_time: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub lease_duration_seconds: Option<i64>,
}

/// SelfSubjectAccessReview response (`auth can-i`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfSubjectAccessReview<'a> {
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: AccessReviewStatus,
    #[serde(skip)]
    pub _marker: std::marker::PhantomData<&'a ()>,
}
parse_or_default!(SelfSubjectAccessReview);

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessReviewStatus {
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub allowed: Option<bool>,
}

/// SelfSubjectRulesReview response (`auth can-i --list`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfSubjectRulesReview<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: RulesReviewStatus<'a>,
}
parse_or_default!(SelfSubjectRulesReview);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RulesReviewStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub resource_rules: Option<Vec<PolicyRule<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub non_resource_rules: Option<Vec<PolicyRule<'a>>>,
}

/// SelfSubjectReview response (`auth whoami`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfSubjectReview<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: SelfSubjectStatus<'a>,
}
parse_or_default!(SelfSubjectReview);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SelfSubjectStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub user_info: UserInfo<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserInfo<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub username: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub uid: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub groups: Option<Vec<&'a str>>,
    /// Extra attributes: values are string lists; a non-list
    /// value renders empty, a non-string entry is dropped —
    /// same as the old `as_array` walk. Presence-aware so the
    /// section appears only for a real object.
    #[serde(borrow, deserialize_with = "de_borrowed_opt_extra_map")]
    pub extra: Option<Vec<(&'a str, Vec<&'a str>)>>,
}

pub(crate) fn de_borrowed_opt_str_vec<'de: 'a, 'a, D>(
    d: D,
) -> Result<Option<Vec<&'a str>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<Vec<&'de str>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional list of strings")
        }
        lenient_ignore!(None; bool, i64, u64, f64, str, none, unit, map);
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element::<BorrowedOptStr>()? {
                if let Some(s) = elem.0 {
                    out.push(s);
                }
            }
            Ok(Some(out))
        }
    }
    d.deserialize_any(V)
}

pub(crate) type ExtraMap<'a> = Option<Vec<(&'a str, Vec<&'a str>)>>;

pub(crate) fn de_borrowed_opt_extra_map<'de: 'a, 'a, D>(d: D) -> Result<ExtraMap<'a>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<Vec<(&'de str, Vec<&'de str>)>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional extra-attributes map")
        }
        lenient_ignore!(None; bool, i64, u64, f64, str, none, unit, seq);
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some((k, v)) = map.next_entry::<&'de str, BorrowedOptStrVec<'de>>()? {
                out.push((k, v.0.unwrap_or_default()));
            }
            Ok(Some(out))
        }
    }
    d.deserialize_any(V)
}

pub(crate) struct BorrowedOptStrVec<'a>(pub(crate) Option<Vec<&'a str>>);

impl<'de: 'a, 'a> Deserialize<'de> for BorrowedOptStrVec<'a> {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(BorrowedOptStrVec(de_borrowed_opt_str_vec(d)?))
    }
}

/// RBAC subject (RoleBinding/ClusterRoleBinding `subjects[]`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Subject<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub api_group: Option<&'a str>,
}

/// Role/ClusterRole policy rule.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PolicyRule<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub verbs: Option<Vec<&'a str>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub api_groups: Option<Vec<&'a str>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub resources: Option<Vec<&'a str>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub resource_names: Option<Vec<&'a str>>,
    #[serde(
        borrow,
        rename = "nonResourceURLs",
        alias = "nonResourceUrls",
        deserialize_with = "de_borrowed_opt_str_vec"
    )]
    pub non_resource_urls: Option<Vec<&'a str>>,
}

/// Role / ClusterRole share this shape.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Role<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub rules: Option<Vec<PolicyRule<'a>>>,
}
parse_or_default!(Role);

/// StorageClass (storage.k8s.io/v1) describe fields.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StorageClass<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub provisioner: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reclaim_policy: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub volume_binding_mode: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub allow_volume_expansion: Option<bool>,
}
parse_or_default!(StorageClass);

/// NetworkPolicy (networking.k8s.io/v1) describe fields.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkPolicy<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: NetworkPolicySpec<'a>,
}
parse_or_default!(NetworkPolicy);

/// One `x-kubernetes-group-version-kind` entry in an OpenAPI
/// definition (explain lookup). The schema document itself is
/// arbitrary JSON Schema and stays `Value`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenApiDefinition<'a> {
    #[serde(
        borrow,
        deserialize_with = "de_borrowed_opt_lenient_vec",
        rename = "x-kubernetes-group-version-kind"
    )]
    pub group_version_kinds: Option<Vec<GroupVersionKind<'a>>>,
}
parse_or_default!(OpenApiDefinition);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupVersionKind<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub group: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NetworkPolicySpec<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub pod_selector: Option<LabelSelector<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_vec")]
    pub policy_types: Option<Vec<&'a str>>,
}

// ---------- k9s config files (owned) ----------
