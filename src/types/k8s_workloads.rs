use super::*;

/// Replica-count status shared by Deployment/StatefulSet/ReplicaSet.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplicaStatus {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub ready_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub available_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub updated_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub current_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub unavailable_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub observed_generation: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReplicaSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub min_ready_seconds: Option<i64>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub selector: Option<LabelSelector<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub template: Option<PodTemplateSpec<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub strategy: Option<DeploymentStrategy<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LabelSelector<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_map_opt")]
    pub match_labels: Option<BTreeMap<&'a str, Option<&'a str>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PodTemplateSpec<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PodSpec<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DeploymentStrategy<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub rolling_update: Option<RollingUpdate<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RollingUpdate<'a> {
    /// Int-or-string; present null renders `"null"` like the
    /// old `Value::to_string`, absent defaults at the caller.
    #[serde(deserialize_with = "de_opt_chart_string")]
    pub max_unavailable: Option<String>,
    #[serde(deserialize_with = "de_opt_chart_string")]
    pub max_surge: Option<String>,
    #[serde(skip)]
    pub _marker: std::marker::PhantomData<&'a ()>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Deployment<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: ReplicaStatus,
}
parse_or_default!(Deployment);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatefulSet<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: ReplicaStatus,
}
parse_or_default!(StatefulSet);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplicaSet<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: ReplicaStatus,
}
parse_or_default!(ReplicaSet);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonSet<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: DaemonSetStatus,
}
parse_or_default!(DaemonSet);

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonSetStatus {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub desired_number_scheduled: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub current_number_scheduled: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub number_ready: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub updated_number_scheduled: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub number_available: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub observed_generation: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Job<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: JobSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: JobStatus<'a>,
}
parse_or_default!(Job);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct JobSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub completions: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub parallelism: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub backoff_limit: Option<i64>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub selector: Option<LabelSelector<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub template: Option<PodTemplateSpec<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JobStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub active: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub succeeded: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub failed: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub start_time: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub completion_time: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub conditions: Vec<Condition<'a>>,
}

impl JobStatus<'_> {
    /// Hook outcome: only the `Failed` condition means failure —
    /// `failed >= 1` with `backoffLimit > 0` may still be retried.
    pub fn outcome(&self) -> Option<bool> {
        let has = |kind: &str| {
            self.conditions
                .iter()
                .any(|c| c.type_ == Some(kind) && c.status == Some("True"))
        };
        if has("Complete") || self.succeeded.unwrap_or(0) >= 1 {
            Some(true)
        } else if has("Failed") {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CronJob<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: CronJobSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: CronJobStatus<'a>,
}
parse_or_default!(CronJob);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CronJobSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub schedule: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub suspend: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CronJobStatus<'a> {
    /// Active job refs; only the count is displayed, and entries
    /// are counted even if malformed (old `.len()` behavior).
    pub active: Vec<Value>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_schedule_time: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_successful_time: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Service<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: ServiceSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: LoadBalancerStatus<'a>,
}
parse_or_default!(Service);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "clusterIP")]
    pub cluster_ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub session_affinity: Option<&'a str>,
    /// Double-presence: xray follows the selector only when it
    /// really is an object (`Some(Some)`); the sanitizer warns
    /// only when the key is absent entirely. Non-string values
    /// never match.
    #[serde(borrow, deserialize_with = "de_borrowed_present_opt_str_map_opt")]
    pub selector: Option<Option<BTreeMap<&'a str, Option<&'a str>>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub ports: Option<Vec<ServicePort<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServicePort<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub port: Option<i64>,
    /// Int-or-string (named port), kept as written:
    /// port-forward maps ints directly and resolves names
    /// against container ports; describe renders it coerced.
    #[serde(deserialize_with = "de_present_quantity", rename = "targetPort")]
    pub target_port: Option<QuantityValue>,
    #[serde(deserialize_with = "de_borrowed_opt_i64", rename = "nodePort")]
    pub node_port: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub protocol: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoadBalancerStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub load_balancer: LoadBalancerIngress<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoadBalancerIngress<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub ingress: Vec<IngressAddress<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressAddress<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub hostname: Option<&'a str>,
}

impl IngressAddress<'_> {
    pub fn display(&self) -> &str {
        match self.ip {
            Some(ip) if !ip.is_empty() => ip,
            _ => self.hostname.unwrap_or(""),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ingress<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: IngressSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: LoadBalancerStatus<'a>,
}
parse_or_default!(Ingress);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IngressSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub ingress_class_name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub rules: Option<Vec<IngressRule<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressRule<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub host: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub http: Option<IngressHttp<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressHttp<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub paths: Option<Vec<IngressPath<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressPath<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub path: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub backend: Option<IngressBackend<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressBackend<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub service: Option<IngressBackendService<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressBackendService<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_struct")]
    pub port: Option<IngressServicePort>,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressServicePort {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub number: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Namespace<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PhaseStatus<'a>,
}
parse_or_default!(Namespace);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub phase: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigMap<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    /// Presence-aware; non-string values keep their key
    /// (describe lists it, DATA counts it) with `None` value.
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_map_opt")]
    pub data: Option<BTreeMap<&'a str, Option<&'a str>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_map_opt")]
    pub binary_data: Option<BTreeMap<&'a str, Option<&'a str>>>,
}
parse_or_default!(ConfigMap);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Secret<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_map_opt")]
    pub data: Option<BTreeMap<&'a str, Option<&'a str>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_map_opt")]
    pub string_data: Option<BTreeMap<&'a str, Option<&'a str>>>,
}

impl<'a> Secret<'a> {
    pub fn data_value(&self, key: &str) -> Option<&'a str> {
        self.data.as_ref()?.get(key).copied().flatten()
    }
}

/// Exact key-presence shape for Secret redaction detection.
/// Presence is load-bearing and shape-independent there:
/// `data: "token"` (malformed) must still redact, and a
/// present-but-non-string `kind` must still count as a kind.
/// The lenient projections above deliberately lose that, so
/// this walks the map keys directly.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SecretShape<'a> {
    pub kind: Option<&'a str>,
    pub kind_present: bool,
    pub type_: Option<&'a str>,
    pub data_present: bool,
    pub string_data_present: bool,
    pub immutable_present: bool,
}

impl<'a> SecretShape<'a> {
    pub fn parse(v: &'a Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for SecretShape<'a> {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SecretShape<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            lenient_ignore!(SecretShape::default(); bool, i64, u64, f64, str, none, unit, seq);
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut shape = SecretShape::default();
                while let Some(key) = map.next_key::<&'de str>()? {
                    match key {
                        "kind" => {
                            shape.kind_present = true;
                            shape.kind = map.next_value::<BorrowedOptStr>()?.0;
                        }
                        "type" => {
                            shape.type_ = map.next_value::<BorrowedOptStr>()?.0;
                        }
                        "data" => {
                            shape.data_present = true;
                            map.next_value::<IgnoredAny>()?;
                        }
                        "stringData" => {
                            shape.string_data_present = true;
                            map.next_value::<IgnoredAny>()?;
                        }
                        "immutable" => {
                            shape.immutable_present = true;
                            map.next_value::<IgnoredAny>()?;
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(shape)
            }
        }
        d.deserialize_any(V)
    }
}
parse_or_default!(Secret);
