use super::*;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ObjectMeta<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub creation_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub deletion_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub resource_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub uid: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub generation: Option<i64>,
    /// Presence-aware, non-string values kept as `None`:
    /// describe distinguishes absent labels (no row) from an
    /// empty object (`<none>`) and renders `key=` for a
    /// non-string value, like the old `as_object` walk.
    #[serde(borrow, deserialize_with = "de_borrowed_opt_str_map_opt")]
    pub labels: Option<BTreeMap<&'a str, Option<&'a str>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map_opt")]
    pub annotations: BTreeMap<&'a str, Option<&'a str>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub owner_references: Option<Vec<OwnerReference<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub finalizers: Vec<&'a str>,
}

impl<'a> ObjectMeta<'a> {
    pub fn annotation(&self, key: &str) -> Option<&'a str> {
        self.annotations.get(key).copied().flatten()
    }
    pub fn label(&self, key: &str) -> Option<&'a str> {
        self.labels.as_ref()?.get(key).copied().flatten()
    }
    /// Label entries (empty when absent/wrong-typed).
    pub fn label_entries(&self) -> impl Iterator<Item = (&'a str, Option<&'a str>)> + '_ {
        self.labels
            .iter()
            .flat_map(|labels| labels.iter().map(|(k, v)| (*k, *v)))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OwnerReference<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub api_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub uid: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub controller: bool,
}

/// Any manifest/API object reduced to identity + metadata; the
/// rest of the object stays `Value` (it is applied as-is).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubeObject<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub api_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    /// Internal `_kind` marker the tree view stamps on objects
    /// whose kind came from discovery, not the document.
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "_kind")]
    pub internal_kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
}
parse_or_default!(KubeObject);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ObjectRef<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "apiVersion")]
    pub api_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub claim_name: Option<&'a str>,
}
parse_or_default!(ObjectRef);

/// Both core `v1/Event` and `events.k8s.io/v1` shapes; deprecated
/// fields serialize as explicit null, hence Option everywhere.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Event<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub message: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub note: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub involved_object: Option<ObjectRef<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub regarding: Option<ObjectRef<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub count: Option<u64>,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub deprecated_count: Option<u64>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub series: Option<EventSeries<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub deprecated_last_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub event_time: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub source: Option<EventSource<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EventSource<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub component: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub host: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EventSeries<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub count: Option<u64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_observed_time: Option<&'a str>,
}

impl<'a> Event<'a> {
    pub fn parse(v: &'a Value) -> Option<Self> {
        Self::deserialize(v).ok()
    }
    pub fn message(&self) -> Option<&'a str> {
        self.message.or(self.note)
    }
    pub fn object(&self) -> (Option<&'a str>, Option<&'a str>) {
        let o = self.involved_object.as_ref().or(self.regarding.as_ref());
        (o.and_then(|o| o.kind), o.and_then(|o| o.name))
    }
    pub fn count(&self) -> u64 {
        self.count
            .or(self.deprecated_count)
            .or_else(|| self.series.as_ref().and_then(|s| s.count))
            .unwrap_or(1)
    }
    pub fn last_seen(&self) -> Option<&'a str> {
        self.last_timestamp
            .or(self.deprecated_last_timestamp)
            .or_else(|| self.series.as_ref().and_then(|s| s.last_observed_time))
            .or(self.event_time)
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pod<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PodSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PodStatus<'a>,
}
parse_or_default!(Pod);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub node_name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub service_account_name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub priority: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub restart_policy: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub containers: Option<Vec<Container<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub init_containers: Option<Vec<Container<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub security_context: Option<PodSecurityContext<'a>>,
    #[serde(deserialize_with = "de_opt_quantity_map")]
    pub overhead: Option<BTreeMap<String, QuantityValue>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub volumes: Option<Vec<Volume<'a>>>,
}

/// Pod volume source presence (drain's emptyDir check, debug
/// ephemeral volumes); the source bodies stay schemaless.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Volume<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_present_value")]
    pub empty_dir: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub ephemeral: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub persistent_volume_claim: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub config_map: Option<Value>,
    #[serde(deserialize_with = "de_present_value")]
    pub secret: Option<Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PodSecurityContext<'a> {
    /// Presence-aware (see `de_borrowed_present_opt_i64`).
    #[serde(deserialize_with = "de_borrowed_present_opt_i64")]
    pub run_as_user: Option<Option<i64>>,
    #[serde(skip)]
    pub _marker: std::marker::PhantomData<&'a ()>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct Container<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub image: Option<&'a str>,
    /// Native sidecars are initContainers with restartPolicy
    /// Always; they count in READY like app containers.
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub restart_policy: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub ports: Option<Vec<ContainerPort<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub env: Option<Vec<EnvVar<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub volume_mounts: Option<Vec<VolumeMount<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub resources: Option<ResourceRequirements<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub security_context: Option<ContainerSecurityContext<'a>>,
    /// Probe presence only (popeye/sanitizer nagging); a
    /// present-but-null probe counts as present, like the old
    /// pointer `is_none` check.
    #[serde(deserialize_with = "de_borrowed_opt_struct")]
    pub liveness_probe: Option<Probe>,
    #[serde(deserialize_with = "de_borrowed_opt_struct")]
    pub readiness_probe: Option<Probe>,
}
parse_or_default!(Container);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ContainerPort<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub container_port: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub protocol: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvVar<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub value: Option<&'a str>,
}
parse_or_default!(EnvVar);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VolumeMount<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub mount_path: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub read_only: Option<bool>,
}

/// Resource requests/limits: quantity strings by resource
/// name. Non-string values stay as `None` entries so presence
/// checks (`requests.cpu` set, even to null) match the old
/// pointer walk.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourceRequirements<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_present_opt_quantity_map")]
    pub requests: Option<Option<BTreeMap<&'a str, QuantityValue>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_present_opt_quantity_map")]
    pub limits: Option<Option<BTreeMap<&'a str, QuantityValue>>>,
}

impl ResourceRequirements<'_> {
    pub fn request(&self, name: &str) -> Option<&str> {
        self.requests
            .as_ref()?
            .as_ref()?
            .get(name)
            .and_then(|v| v.as_str())
    }
    pub fn limit(&self, name: &str) -> Option<&str> {
        self.limits
            .as_ref()?
            .as_ref()?
            .get(name)
            .and_then(|v| v.as_str())
    }
    /// Quantity as written (string or number), for capacity
    /// sums; absent/other shapes read `"0"` at the caller.
    pub fn request_quantity(&self, name: &str) -> Option<&QuantityValue> {
        self.requests.as_ref()?.as_ref()?.get(name)
    }
    pub fn limit_quantity(&self, name: &str) -> Option<&QuantityValue> {
        self.limits.as_ref()?.as_ref()?.get(name)
    }
    pub fn has_request(&self, name: &str) -> bool {
        self.requests
            .as_ref()
            .and_then(|m| m.as_ref())
            .is_some_and(|m| m.contains_key(name))
    }
    pub fn has_limit(&self, name: &str) -> bool {
        self.limits
            .as_ref()
            .and_then(|m| m.as_ref())
            .is_some_and(|m| m.contains_key(name))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ContainerSecurityContext<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub privileged: Option<bool>,
    #[serde(deserialize_with = "de_borrowed_opt_bool")]
    pub allow_privilege_escalation: Option<bool>,
    /// Presence-aware: `runAsUser: null` overrides pod-level.
    #[serde(deserialize_with = "de_borrowed_present_opt_i64")]
    pub run_as_user: Option<Option<i64>>,
    #[serde(skip)]
    pub _marker: std::marker::PhantomData<&'a ()>,
}

/// Probe body is not read; presence is the signal.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Probe {}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub phase: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub pod_ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub host_ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub start_time: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub qos_class: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub nominated_node_name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub conditions: Option<Vec<Condition<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub container_statuses: Vec<ContainerStatus<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub init_container_statuses: Vec<ContainerStatus<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainerStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "containerID")]
    pub container_id: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub image: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub ready: bool,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub restart_count: Option<u64>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub state: ContainerState<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub last_state: ContainerState<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerState<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub waiting: Option<ContainerStateDetail<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub terminated: Option<ContainerStateDetail<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub running: Option<ContainerStateDetail<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerStateDetail<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub message: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_i64", rename = "exitCode")]
    pub exit_code: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "startedAt")]
    pub started_at: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "finishedAt")]
    pub finished_at: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: NodeSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: NodeStatus<'a>,
}
parse_or_default!(Node);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub unschedulable: bool,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "providerID")]
    pub provider_id: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub taints: Option<Vec<Taint<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Taint<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub key: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub value: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub effect: Option<&'a str>,
}
parse_or_default!(Taint);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub conditions: Option<Vec<Condition<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub addresses: Option<Vec<NodeAddress<'a>>>,
    /// Presence-aware: describe prints the System Info header
    /// for any object, even an empty one.
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub node_info: Option<NodeInfo<'a>>,
    #[serde(deserialize_with = "de_opt_quantity_map")]
    pub capacity: Option<BTreeMap<String, QuantityValue>>,
    #[serde(deserialize_with = "de_opt_quantity_map")]
    pub allocatable: Option<BTreeMap<String, QuantityValue>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeInfo<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "machineID")]
    pub machine_id: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "systemUUID")]
    pub system_uuid: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "bootID")]
    pub boot_id: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kernel_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub os_image: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub operating_system: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub architecture: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub container_runtime_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kubelet_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kube_proxy_version: Option<&'a str>,
}

impl NodeInfo<'_> {
    /// Describe System Info rows, in kubectl's field order,
    /// skipping absent fields.
    pub fn describe_rows(&self) -> Vec<(&'static str, &str)> {
        [
            ("machineID", self.machine_id),
            ("systemUUID", self.system_uuid),
            ("bootID", self.boot_id),
            ("kernelVersion", self.kernel_version),
            ("osImage", self.os_image),
            ("operatingSystem", self.operating_system),
            ("architecture", self.architecture),
            ("containerRuntimeVersion", self.container_runtime_version),
            ("kubeletVersion", self.kubelet_version),
            ("kubeProxyVersion", self.kube_proxy_version),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Condition<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub status: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub message: Option<&'a str>,
    #[serde(rename = "observedGeneration", default)]
    pub observed_generation: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeAddress<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub address: Option<&'a str>,
}
