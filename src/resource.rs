// SPDX-License-Identifier: Apache-2.0
//! Resource registry: the generic engine behind every table view.
//!
//! k9s has a hand-written viewer + renderer per resource. kube-oxide keeps
//! one registry of resource definitions (GVR, scope, aliases, columns) and
//! renders all of them through the same table code, with per-resource
//! column extractors where k9s shows specialized data. Anything not in the
//! registry (CRDs, new API groups) is resolved through API discovery at
//! runtime and rendered with generic columns.

use serde_json::Value;

/// A group/version/resource triple. Core group is "".
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Gvr {
    pub group: String,
    pub version: String,
    pub resource: String,
}

impl Gvr {
    pub fn new(group: &str, version: &str, resource: &str) -> Self {
        Self {
            group: group.into(),
            version: version.into(),
            resource: resource.into(),
        }
    }

    /// k9s-style string form: `apps/v1/deployments`, `v1/pods`.
    pub fn to_string_k9s(&self) -> String {
        if self.group.is_empty() {
            format!("{}/{}", self.version, self.resource)
        } else {
            format!("{}/{}/{}", self.group, self.version, self.resource)
        }
    }

    /// API path prefix for list/get/delete, e.g. `/apis/apps/v1` or `/api/v1`.
    pub fn api_prefix(&self) -> String {
        if self.group.is_empty() {
            format!("/api/{}", encode_segment(&self.version))
        } else {
            format!(
                "/apis/{}/{}",
                encode_segment(&self.group),
                encode_segment(&self.version)
            )
        }
    }

    /// Full collection path, optionally namespaced.
    pub fn collection_path(&self, namespace: Option<&str>) -> String {
        match namespace {
            Some(ns) => format!(
                "{}/namespaces/{}/{}",
                self.api_prefix(),
                encode_segment(ns),
                encode_segment(&self.resource)
            ),
            None => format!("{}/{}", self.api_prefix(), encode_segment(&self.resource)),
        }
    }

    pub fn object_path(&self, namespace: Option<&str>, name: &str) -> String {
        format!(
            "{}/{}",
            self.collection_path(namespace),
            encode_segment(name)
        )
    }
}

/// One registered resource view.
#[derive(Clone, Debug)]
pub struct ResourceDef {
    pub gvr: Gvr,
    pub kind: String,
    pub namespaced: bool,
    pub aliases: &'static [&'static str],
}

impl ResourceDef {
    pub fn title(&self) -> String {
        // k9s titles look like "Pods" / "Deployments" (kind pluralized loosely).
        let k = self.kind.as_str();
        if k.ends_with('s') || k.ends_with('x') {
            format!("{k}es")
        } else if let Some(stripped) = k.strip_suffix('y') {
            format!("{stripped}ies")
        } else {
            format!("{k}s")
        }
    }
}

macro_rules! def {
    ($group:expr, $version:expr, $resource:expr, $kind:expr, $ns:expr, [$($alias:expr),*]) => {
        ResourceDef {
            gvr: Gvr::new($group, $version, $resource),
            kind: $kind.to_string(),
            namespaced: $ns,
            aliases: &[$($alias),*],
        }
    };
}

/// Built-in registry, mirroring k9s `internal/client/gvrs.go` plus the
/// common resources k9s reaches through discovery.
pub fn registry() -> Vec<ResourceDef> {
    vec![
        // Core
        def!("", "v1", "pods", "Pod", true, ["po", "pod"]),
        def!("", "v1", "services", "Service", true, ["svc", "service"]),
        def!(
            "",
            "v1",
            "namespaces",
            "Namespace",
            false,
            ["ns", "namespace"]
        ),
        def!("", "v1", "nodes", "Node", false, ["no", "node"]),
        def!(
            "",
            "v1",
            "configmaps",
            "ConfigMap",
            true,
            ["cm", "configmap"]
        ),
        def!("", "v1", "secrets", "Secret", true, ["sec", "secret"]),
        def!(
            "",
            "v1",
            "serviceaccounts",
            "ServiceAccount",
            true,
            ["sa", "serviceaccount"]
        ),
        def!(
            "",
            "v1",
            "persistentvolumeclaims",
            "PersistentVolumeClaim",
            true,
            ["pvc", "persistentvolumeclaim"]
        ),
        def!(
            "",
            "v1",
            "persistentvolumes",
            "PersistentVolume",
            false,
            ["pv", "persistentvolume"]
        ),
        def!("", "v1", "endpoints", "Endpoints", true, ["ep", "endpoint"]),
        def!(
            "",
            "v1",
            "replicationcontrollers",
            "ReplicationController",
            true,
            ["rc", "replicationcontroller"]
        ),
        def!(
            "",
            "v1",
            "limitranges",
            "LimitRange",
            true,
            ["limits", "limitrange"]
        ),
        def!(
            "",
            "v1",
            "resourcequotas",
            "ResourceQuota",
            true,
            ["quota", "resourcequota"]
        ),
        def!(
            "",
            "v1",
            "podtemplates",
            "PodTemplate",
            true,
            ["podtemplate"]
        ),
        def!(
            "",
            "v1",
            "componentstatuses",
            "ComponentStatus",
            false,
            ["cs", "componentstatus"]
        ),
        // Apps
        def!(
            "apps",
            "v1",
            "deployments",
            "Deployment",
            true,
            ["deploy", "dp", "deployment"]
        ),
        def!(
            "apps",
            "v1",
            "statefulsets",
            "StatefulSet",
            true,
            ["sts", "statefulset"]
        ),
        def!(
            "apps",
            "v1",
            "daemonsets",
            "DaemonSet",
            true,
            ["ds", "daemonset"]
        ),
        def!(
            "apps",
            "v1",
            "replicasets",
            "ReplicaSet",
            true,
            ["rs", "replicaset"]
        ),
        def!(
            "apps",
            "v1",
            "controllerrevisions",
            "ControllerRevision",
            true,
            ["controllerrevision"]
        ),
        // Batch
        def!("batch", "v1", "jobs", "Job", true, ["jo", "job"]),
        def!(
            "batch",
            "v1",
            "cronjobs",
            "CronJob",
            true,
            ["cj", "cronjob"]
        ),
        // Networking
        def!(
            "networking.k8s.io",
            "v1",
            "ingresses",
            "Ingress",
            true,
            ["ing", "ingress"]
        ),
        def!(
            "networking.k8s.io",
            "v1",
            "ingressclasses",
            "IngressClass",
            false,
            ["ingressclass"]
        ),
        def!(
            "networking.k8s.io",
            "v1",
            "networkpolicies",
            "NetworkPolicy",
            true,
            ["netpol", "np", "networkpolicy"]
        ),
        // RBAC
        def!(
            "rbac.authorization.k8s.io",
            "v1",
            "roles",
            "Role",
            true,
            ["ro", "role"]
        ),
        def!(
            "rbac.authorization.k8s.io",
            "v1",
            "rolebindings",
            "RoleBinding",
            true,
            ["rb", "rolebinding"]
        ),
        def!(
            "rbac.authorization.k8s.io",
            "v1",
            "clusterroles",
            "ClusterRole",
            false,
            ["cr", "clusterrole"]
        ),
        def!(
            "rbac.authorization.k8s.io",
            "v1",
            "clusterrolebindings",
            "ClusterRoleBinding",
            false,
            ["crb", "clusterrolebinding"]
        ),
        // Storage
        def!(
            "storage.k8s.io",
            "v1",
            "storageclasses",
            "StorageClass",
            false,
            ["sc", "storageclass"]
        ),
        def!(
            "storage.k8s.io",
            "v1",
            "csidrivers",
            "CSIDriver",
            false,
            ["csidriver"]
        ),
        def!(
            "storage.k8s.io",
            "v1",
            "csinodes",
            "CSINode",
            false,
            ["csinode"]
        ),
        def!(
            "storage.k8s.io",
            "v1",
            "volumeattachments",
            "VolumeAttachment",
            false,
            ["volumeattachment"]
        ),
        // Autoscaling / policy / scheduling / admission
        def!(
            "autoscaling",
            "v2",
            "horizontalpodautoscalers",
            "HorizontalPodAutoscaler",
            true,
            ["hpa", "horizontalpodautoscaler"]
        ),
        def!(
            "policy",
            "v1",
            "poddisruptionbudgets",
            "PodDisruptionBudget",
            true,
            ["pdb", "poddisruptionbudget"]
        ),
        def!(
            "scheduling.k8s.io",
            "v1",
            "priorityclasses",
            "PriorityClass",
            false,
            ["pc", "priorityclass"]
        ),
        def!(
            "admissionregistration.k8s.io",
            "v1",
            "mutatingwebhookconfigurations",
            "MutatingWebhookConfiguration",
            false,
            ["mutatingwebhookconfiguration"]
        ),
        def!(
            "admissionregistration.k8s.io",
            "v1",
            "validatingwebhookconfigurations",
            "ValidatingWebhookConfiguration",
            false,
            ["validatingwebhookconfiguration"]
        ),
        // Discovery / events / certificates / coordination / node
        def!(
            "discovery.k8s.io",
            "v1",
            "endpointslices",
            "EndpointSlice",
            true,
            ["endpointslice"]
        ),
        def!(
            "events.k8s.io",
            "v1",
            "events",
            "Event",
            true,
            ["ev", "event"]
        ),
        def!(
            "certificates.k8s.io",
            "v1",
            "certificatesigningrequests",
            "CertificateSigningRequest",
            false,
            ["csr", "certificatesigningrequest"]
        ),
        def!(
            "coordination.k8s.io",
            "v1",
            "leases",
            "Lease",
            true,
            ["lease"]
        ),
        def!(
            "node.k8s.io",
            "v1",
            "runtimeclasses",
            "RuntimeClass",
            false,
            ["runtimeclass"]
        ),
        // API extensions
        def!(
            "apiextensions.k8s.io",
            "v1",
            "customresourcedefinitions",
            "CustomResourceDefinition",
            false,
            ["crd", "customresourcedefinition", "crds"]
        ),
        def!(
            "apiregistration.k8s.io",
            "v1",
            "apiservices",
            "APIService",
            false,
            ["apiservice"]
        ),
        // Metrics (k9s uses these for CPU/MEM columns)
        def!(
            "metrics.k8s.io",
            "v1beta1",
            "pods",
            "PodMetrics",
            true,
            ["podmetrics"]
        ),
        def!(
            "metrics.k8s.io",
            "v1beta1",
            "nodes",
            "NodeMetrics",
            false,
            ["nodemetrics"]
        ),
    ]
}

/// k9s pseudo-views that are not API resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialView {
    Aliases,
    Benchmarks,
    Contexts,
    Cpu,
    Dirs,
    Help,
    Helm,
    HelmHistory,
    Memory,
    PortForwards,
    Pulses,
    Quit,
    Rbac,
    References,
    Scans,
    ScreenDumps,
    Users,
    Groups,
    Workloads,
    Containers,
    Xrays,
    Sanitizers,
    FastForwards,
}

impl SpecialView {
    pub fn from_command(cmd: &str) -> Option<Self> {
        Some(match cmd {
            "aliases" | "alias" => Self::Aliases,
            "benchmarks" | "benchmark" | "be" => Self::Benchmarks,
            "contexts" | "context" | "ctx" => Self::Contexts,
            "cpu" => Self::Cpu,
            "dirs" | "dir" => Self::Dirs,
            "help" | "h" => Self::Help,
            "helm" | "hm" => Self::Helm,
            "helm-history" | "hmh" => Self::HelmHistory,
            "memory" | "mem" => Self::Memory,
            "portforwards" | "portforward" | "pf" => Self::PortForwards,
            "pulses" | "pulse" | "pu" => Self::Pulses,
            "quit" | "q" => Self::Quit,
            "rbac" => Self::Rbac,
            "references" | "reference" | "ref" => Self::References,
            "scans" | "scan" | "scn" => Self::Scans,
            "screendumps" | "screendump" | "sd" => Self::ScreenDumps,
            "users" | "user" => Self::Users,
            "groups" | "group" => Self::Groups,
            "workloads" | "workload" | "wk" => Self::Workloads,
            "containers" | "container" | "co" => Self::Containers,
            "xrays" | "xray" | "x" => Self::Xrays,
            "sanitizers" | "sanitize" | "popeye" | "san" => Self::Sanitizers,
            "fastforwards" | "fastforward" | "ff" => Self::FastForwards,
            _ => return None,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Aliases => "aliases",
            Self::Benchmarks => "benchmarks",
            Self::Contexts => "contexts",
            Self::Cpu => "cpu",
            Self::Dirs => "dirs",
            Self::Help => "help",
            Self::Helm => "helm",
            Self::HelmHistory => "helm-history",
            Self::Memory => "memory",
            Self::PortForwards => "portforwards",
            Self::Pulses => "pulses",
            Self::Quit => "quit",
            Self::Rbac => "rbac",
            Self::References => "references",
            Self::Scans => "scans",
            Self::ScreenDumps => "screendumps",
            Self::Users => "users",
            Self::Groups => "groups",
            Self::Workloads => "workloads",
            Self::Containers => "containers",
            Self::Xrays => "xrays",
            Self::Sanitizers => "sanitizers",
            Self::FastForwards => "fastforwards",
        }
    }
}

/// What a `:` command resolved to.
#[derive(Clone, Debug)]
pub enum Resolved {
    Resource(ResourceDef),
    Special(SpecialView),
    /// A GVR typed in full (`apps/v1/deployments`) or discovered (CRDs).
    /// Scope is unknown until discovery runs; assume namespaced and let the
    /// list call fall back to cluster scope on failure.
    Dynamic(Gvr),
}

/// Resolve a command word against built-in aliases, user aliases
/// (`aliases.yaml`), special views, and full GVR syntax.
pub fn resolve(cmd: &str, user_aliases: &[(String, String)]) -> Option<Resolved> {
    let cmd = cmd.trim().to_lowercase();
    if cmd.is_empty() {
        return None;
    }
    // User aliases win over built-ins, like k9s.
    for (alias, target) in user_aliases {
        if alias.to_lowercase() == cmd {
            return resolve(target, &[]);
        }
    }
    if let Some(special) = SpecialView::from_command(&cmd) {
        return Some(Resolved::Special(special));
    }
    for def in registry() {
        if def.gvr.resource == cmd
            || def.kind.to_lowercase() == cmd
            || def.aliases.contains(&cmd.as_str())
        {
            return Some(Resolved::Resource(def));
        }
    }
    // Full GVR: group/version/resource or version/resource (core).
    let parts: Vec<&str> = cmd.split('/').collect();
    match parts.as_slice() {
        [version, resource] if version.starts_with('v') => {
            let gvr = Gvr::new("", version, resource);
            if let Some(def) = registry().into_iter().find(|d| d.gvr == gvr) {
                return Some(Resolved::Resource(def));
            }
            return Some(Resolved::Dynamic(gvr));
        }
        [group, version, resource] => {
            let gvr = Gvr::new(group, version, resource);
            if let Some(def) = registry().into_iter().find(|d| d.gvr == gvr) {
                return Some(Resolved::Resource(def));
            }
            return Some(Resolved::Dynamic(gvr));
        }
        _ => {}
    }
    // resource.group form, e.g. deployments.apps
    if let Some((resource, group)) = cmd.split_once('.') {
        for def in registry() {
            if def.gvr.resource == resource && def.gvr.group == group {
                return Some(Resolved::Resource(def));
            }
        }
        return Some(Resolved::Dynamic(Gvr::new(group, "v1", resource)));
    }
    None
}

/// All command words, for `:` completion.
pub fn command_words(user_aliases: &[(String, String)]) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for def in registry() {
        words.push(def.gvr.resource.clone());
        for a in def.aliases {
            words.push((*a).to_string());
        }
    }
    for name in [
        "aliases",
        "benchmarks",
        "contexts",
        "cpu",
        "dirs",
        "help",
        "helm",
        "helm-history",
        "memory",
        "portforwards",
        "pulses",
        "quit",
        "rbac",
        "references",
        "scans",
        "screendumps",
        "users",
        "groups",
        "workloads",
        "containers",
        "xrays",
        "sanitizers",
        "fastforwards",
    ] {
        words.push(name.to_string());
    }
    for (alias, _) in user_aliases {
        words.push(alias.clone());
    }
    words.sort();
    words.dedup();
    words
}

// ---------- object field helpers ----------

pub fn obj_name(obj: &Value) -> &str {
    obj.pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or("")
}

pub fn obj_namespace(obj: &Value) -> &str {
    obj.pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Event field accessors handling both core `v1/Event`
/// (`message`/`involvedObject`/`count`/`lastTimestamp`) and
/// `events.k8s.io/v1` (`note`/`regarding`/`deprecatedCount` or
/// `series.count`/`deprecatedLastTimestamp`/`eventTime`) — #21.
pub fn event_message(e: &Value) -> Option<&str> {
    // Filter by type, not presence: events.k8s.io/v1 objects always
    // serialize deprecated fields as explicit null (#52).
    ["message", "note"]
        .iter()
        .find_map(|k| e.get(k).and_then(Value::as_str))
}
pub fn event_object(e: &Value) -> (Option<&str>, Option<&str>) {
    let obj = ["involvedObject", "regarding"]
        .iter()
        .find_map(|k| e.get(k).filter(|v| v.is_object()));
    (
        obj.and_then(|o| o.get("kind")).and_then(Value::as_str),
        obj.and_then(|o| o.get("name")).and_then(Value::as_str),
    )
}
pub fn event_count(e: &Value) -> Option<u64> {
    // Single-occurrence events.k8s.io/v1 events set neither
    // deprecatedCount nor series; they happened once (#52).
    e.get("count")
        .and_then(Value::as_u64)
        .or_else(|| e.get("deprecatedCount").and_then(Value::as_u64))
        .or_else(|| e.pointer("/series/count").and_then(Value::as_u64))
        .or(Some(1))
}
pub fn event_last_seen(e: &Value) -> Option<&str> {
    e.get("lastTimestamp")
        .and_then(Value::as_str)
        .or_else(|| e.get("deprecatedLastTimestamp").and_then(Value::as_str))
        .or_else(|| {
            e.pointer("/series/lastObservedTime")
                .and_then(Value::as_str)
        })
        .or_else(|| e.get("eventTime").and_then(Value::as_str))
}

pub fn obj_age(obj: &Value, now_unix: i64) -> String {
    match obj
        .pointer("/metadata/creationTimestamp")
        .and_then(Value::as_str)
    {
        Some(ts) => match parse_rfc3339_unix(ts) {
            Some(created) => format_age(now_unix - created),
            None => "n/a".into(),
        },
        None => "n/a".into(),
    }
}

/// Parse `2026-12-14T03:18:20Z` (fractional seconds tolerated) to unix time.
pub fn parse_rfc3339_unix(ts: &str) -> Option<i64> {
    let (date, time) = ts.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let time = time.trim_end_matches('Z');
    let time = time.split(['+', '-']).next()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.split('.').next()?.parse().ok()?;
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

/// k9s-style compact age: `5s`, `3m`, `2h`, `4d`, `2y`.
pub fn format_age(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 120 {
        format!("{secs}s")
    } else if secs < 600 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 172_800 {
        // kubectl HumanDuration: 3h20m, 25h
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins > 0 && hours < 24 {
            format!("{hours}h{mins}m")
        } else {
            format!("{hours}h")
        }
    } else if secs < 31_536_000 {
        format!("{}d", secs / 86_400)
    } else {
        format!("{}y", secs / 31_536_000)
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------- columns ----------

/// Column headers for a resource view. `all_namespaces` adds NAMESPACE,
/// matching k9s.
pub fn columns_for(def: &ResourceDef, all_namespaces: bool) -> Vec<&'static str> {
    let mut cols: Vec<&'static str> = Vec::new();
    if def.namespaced && all_namespaces {
        cols.push("NAMESPACE");
    }
    cols.push("NAME");
    let extra: &[&str] = match def.gvr.resource.as_str() {
        "pods" => &["READY", "STATUS", "RESTARTS", "CPU", "MEM", "AGE"],
        "deployments" | "statefulsets" => &["READY", "UP-TO-DATE", "AVAILABLE", "AGE"],
        "daemonsets" => &["DESIRED", "CURRENT", "READY", "AGE"],
        "replicasets" => &["DESIRED", "CURRENT", "READY", "AGE"],
        "services" => &["TYPE", "CLUSTER-IP", "EXTERNAL-IP", "PORT(S)", "AGE"],
        "namespaces" => &["STATUS", "AGE"],
        "nodes" => &["STATUS", "ROLES", "CPU", "MEM", "AGE", "VERSION"],
        "jobs" => &["COMPLETIONS", "DURATION", "AGE"],
        "cronjobs" => &["SCHEDULE", "SUSPEND", "ACTIVE", "LAST SCHEDULE", "AGE"],
        "persistentvolumeclaims" => &[
            "STATUS",
            "VOLUME",
            "CAPACITY",
            "ACCESS MODES",
            "STORAGECLASS",
            "AGE",
        ],
        "persistentvolumes" => &[
            "CAPACITY",
            "ACCESS MODES",
            "RECLAIM POLICY",
            "STATUS",
            "CLAIM",
            "STORAGECLASS",
            "AGE",
        ],
        "ingresses" => &["CLASS", "HOSTS", "ADDRESS", "PORTS", "AGE"],
        "configmaps" | "secrets" => &["DATA", "AGE"],
        "serviceaccounts" => &["SECRETS", "AGE"],
        "events" => &["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"],
        "horizontalpodautoscalers" => &[
            "REFERENCE",
            "TARGETS",
            "MINPODS",
            "MAXPODS",
            "REPLICAS",
            "AGE",
        ],
        "customresourcedefinitions" => &["GROUP", "VERSIONS", "SCOPE", "AGE"],
        "roles" | "clusterroles" => &["AGE"],
        "rolebindings" | "clusterrolebindings" => &["ROLE", "AGE"],
        _ => &["AGE"],
    };
    cols.extend_from_slice(extra);
    cols
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn i(v: Option<&Value>) -> i64 {
    v.and_then(Value::as_i64).unwrap_or(0)
}

/// Render one object as a table row matching `columns_for`.
pub fn row_for(def: &ResourceDef, obj: &Value, all_namespaces: bool, now: i64) -> Vec<String> {
    let mut row: Vec<String> = Vec::new();
    if def.namespaced && all_namespaces {
        row.push(obj_namespace(obj).to_string());
    }
    row.push(obj_name(obj).to_string());
    let age = obj_age(obj, now);
    match def.gvr.resource.as_str() {
        "pods" => {
            let statuses = obj
                .pointer("/status/containerStatuses")
                .and_then(Value::as_array);
            let total = obj
                .pointer("/spec/containers")
                .and_then(Value::as_array)
                .map(|c| c.len())
                .unwrap_or_else(|| statuses.map(|a| a.len()).unwrap_or(0));
            let ready = statuses
                .map(|a| {
                    a.iter()
                        .filter(|c| c.get("ready").and_then(Value::as_bool) == Some(true))
                        .count()
                })
                .unwrap_or(0);
            let restarts: i64 = statuses
                .map(|a| a.iter().map(|c| i(c.get("restartCount"))).sum::<i64>())
                .unwrap_or(0);
            row.push(format!("{ready}/{total}"));
            row.push(pod_status(obj));
            row.push(restarts.to_string());
            row.push("n/a".into()); // CPU, filled from metrics in ui
            row.push("n/a".into()); // MEM
            row.push(age);
        }
        "deployments" | "statefulsets" => {
            let desired = i(obj.pointer("/spec/replicas"));
            let ready = i(obj.pointer("/status/readyReplicas"));
            row.push(format!("{ready}/{desired}"));
            row.push(i(obj.pointer("/status/updatedReplicas")).to_string());
            row.push(i(obj.pointer("/status/availableReplicas")).to_string());
            row.push(age);
        }
        "daemonsets" => {
            row.push(i(obj.pointer("/status/desiredNumberScheduled")).to_string());
            row.push(i(obj.pointer("/status/currentNumberScheduled")).to_string());
            row.push(i(obj.pointer("/status/numberReady")).to_string());
            row.push(age);
        }
        "replicasets" => {
            row.push(i(obj.pointer("/spec/replicas")).to_string());
            row.push(i(obj.pointer("/status/replicas")).to_string());
            row.push(i(obj.pointer("/status/readyReplicas")).to_string());
            row.push(age);
        }
        "services" => {
            row.push(s(obj.pointer("/spec/type")));
            row.push(s(obj.pointer("/spec/clusterIP")));
            let ext = obj
                .pointer("/status/loadBalancer/ingress")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .map(|e| {
                    let ip = s(e.get("ip"));
                    if ip.is_empty() {
                        s(e.get("hostname"))
                    } else {
                        ip
                    }
                })
                .unwrap_or_else(|| "<none>".into());
            row.push(ext);
            let ports = obj
                .pointer("/spec/ports")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|p| {
                            format!(
                                "{}/{}",
                                i(p.get("port")),
                                s(p.get("protocol")).if_empty("TCP")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            row.push(ports);
            row.push(age);
        }
        "namespaces" => {
            row.push(s(obj.pointer("/status/phase")));
            row.push(age);
        }
        "nodes" => {
            row.push(node_status(obj));
            row.push(node_roles(obj));
            row.push("n/a".into()); // CPU
            row.push("n/a".into()); // MEM
            row.push(age);
            row.push(s(obj.pointer("/status/nodeInfo/kubeletVersion")));
        }
        "jobs" => {
            let completions = obj.pointer("/spec/completions").and_then(Value::as_i64);
            let succeeded = i(obj.pointer("/status/succeeded"));
            row.push(match completions {
                Some(c) => format!("{succeeded}/{c}"),
                None => succeeded.to_string(),
            });
            row.push(job_duration(obj, now));
            row.push(age);
        }
        "cronjobs" => {
            row.push(s(obj.pointer("/spec/schedule")));
            row.push(
                obj.pointer("/spec/suspend")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    .to_string(),
            );
            row.push(
                obj.pointer("/status/active")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0)
                    .to_string(),
            );
            row.push(
                obj.pointer("/status/lastScheduleTime")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339_unix)
                    .map(|t| format_age(now - t))
                    .unwrap_or_else(|| "<none>".into()),
            );
            row.push(age);
        }
        "persistentvolumeclaims" => {
            row.push(s(obj.pointer("/status/phase")));
            row.push(s(obj.pointer("/spec/volumeName")));
            row.push(s(obj.pointer("/status/capacity/storage")));
            row.push(join_strs(obj.pointer("/spec/accessModes")));
            row.push(s(obj.pointer("/spec/storageClassName")));
            row.push(age);
        }
        "persistentvolumes" => {
            row.push(s(obj.pointer("/spec/capacity/storage")));
            row.push(join_strs(obj.pointer("/spec/accessModes")));
            row.push(s(obj.pointer("/spec/persistentVolumeReclaimPolicy")));
            row.push(s(obj.pointer("/status/phase")));
            let claim_ns = s(obj.pointer("/spec/claimRef/namespace"));
            let claim_name = s(obj.pointer("/spec/claimRef/name"));
            row.push(if claim_name.is_empty() {
                String::new()
            } else {
                format!("{claim_ns}/{claim_name}")
            });
            row.push(s(obj.pointer("/spec/storageClassName")));
            row.push(age);
        }
        "ingresses" => {
            row.push(s(obj.pointer("/spec/ingressClassName")));
            let hosts = obj
                .pointer("/spec/rules")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|r| s(r.get("host")))
                        .filter(|h| !h.is_empty())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            row.push(if hosts.is_empty() { "*".into() } else { hosts });
            let addr = obj
                .pointer("/status/loadBalancer/ingress")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .map(|e| {
                    let ip = s(e.get("ip"));
                    if ip.is_empty() {
                        s(e.get("hostname"))
                    } else {
                        ip
                    }
                })
                .unwrap_or_default();
            row.push(addr);
            row.push("80".into());
            row.push(age);
        }
        "configmaps" => {
            row.push(count_keys(obj.pointer("/data")).to_string());
            row.push(age);
        }
        "secrets" => {
            row.push(count_keys(obj.pointer("/data")).to_string());
            row.push(age);
        }
        "serviceaccounts" => {
            row.push(
                obj.get("secrets")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0)
                    .to_string(),
            );
            row.push(age);
        }
        "events" => {
            let last = event_last_seen(obj)
                .or_else(|| {
                    obj.pointer("/metadata/creationTimestamp")
                        .and_then(Value::as_str)
                })
                .and_then(parse_rfc3339_unix)
                .map(|t| format_age(now - t))
                .unwrap_or_default();
            row.push(last);
            row.push(s(obj.get("type")));
            row.push(s(obj.get("reason")));
            let (kind, name) = event_object(obj);
            row.push(format!(
                "{}/{}",
                kind.unwrap_or_default().to_lowercase(),
                name.unwrap_or_default()
            ));
            row.push(event_message(obj).unwrap_or_default().to_string());
        }
        "horizontalpodautoscalers" => {
            row.push(format!(
                "{}/{}",
                s(obj.pointer("/spec/scaleTargetRef/kind")),
                s(obj.pointer("/spec/scaleTargetRef/name"))
            ));
            row.push(String::new()); // TARGETS needs metrics math; see PARITY.md
            row.push(i(obj.pointer("/spec/minReplicas")).to_string());
            row.push(i(obj.pointer("/spec/maxReplicas")).to_string());
            row.push(i(obj.pointer("/status/currentReplicas")).to_string());
            row.push(age);
        }
        "customresourcedefinitions" => {
            row.push(s(obj.pointer("/spec/group")));
            let versions = obj
                .pointer("/spec/versions")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|v| s(v.get("name")))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            row.push(versions);
            row.push(s(obj.pointer("/spec/scope")));
            row.push(age);
        }
        "rolebindings" | "clusterrolebindings" => {
            row.push(format!(
                "{}/{}",
                s(obj.pointer("/roleRef/kind")),
                s(obj.pointer("/roleRef/name"))
            ));
            row.push(age);
        }
        _ => row.push(age),
    }
    row
}

trait IfEmpty {
    fn if_empty(self, fallback: &str) -> String;
}
impl IfEmpty for String {
    fn if_empty(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_string()
        } else {
            self
        }
    }
}

fn join_strs(v: Option<&Value>) -> String {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default()
}

fn count_keys(v: Option<&Value>) -> usize {
    v.and_then(Value::as_object).map(|o| o.len()).unwrap_or(0)
}

/// Pod STATUS the way kubectl/k9s derive it: waiting/terminated reason wins
/// over phase.
pub fn pod_status(obj: &Value) -> String {
    if obj.pointer("/metadata/deletionTimestamp").is_some() {
        return "Terminating".into();
    }
    if let Some(statuses) = obj
        .pointer("/status/containerStatuses")
        .and_then(Value::as_array)
    {
        for c in statuses {
            if let Some(reason) = c.pointer("/state/waiting/reason").and_then(Value::as_str)
                && (reason != "ContainerCreating" || statuses.len() == 1)
            {
                return reason.to_string();
            }
            if let Some(reason) = c
                .pointer("/state/terminated/reason")
                .and_then(Value::as_str)
                && reason != "Completed"
            {
                return reason.to_string();
            }
        }
    }
    if let Some(reason) = obj.pointer("/status/reason").and_then(Value::as_str) {
        return reason.to_string();
    }
    s(obj.pointer("/status/phase")).if_empty("Unknown")
}

fn node_status(obj: &Value) -> String {
    let mut status = "Unknown".to_string();
    if let Some(conds) = obj.pointer("/status/conditions").and_then(Value::as_array) {
        for c in conds {
            if s(c.get("type")) == "Ready" {
                status = if s(c.get("status")) == "True" {
                    "Ready".into()
                } else {
                    "NotReady".into()
                };
            }
        }
    }
    if obj.pointer("/spec/unschedulable").and_then(Value::as_bool) == Some(true) {
        status.push_str(",SchedulingDisabled");
    }
    status
}

fn node_roles(obj: &Value) -> String {
    let mut roles = Vec::new();
    if let Some(labels) = obj.pointer("/metadata/labels").and_then(Value::as_object) {
        for key in labels.keys() {
            if let Some(role) = key.strip_prefix("node-role.kubernetes.io/")
                && !role.is_empty()
            {
                roles.push(role.to_string());
            }
        }
    }
    if roles.is_empty() {
        "<none>".into()
    } else {
        roles.join(",")
    }
}

fn job_duration(obj: &Value, now: i64) -> String {
    let start = obj
        .pointer("/status/startTime")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_unix);
    let end = obj
        .pointer("/status/completionTime")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_unix)
        .unwrap_or(now);
    match start {
        Some(st) => format_age(end - st),
        None => String::new(),
    }
}

/// Is this row in a "bad" state k9s would paint red/yellow?
/// Returns 0 = ok, 1 = warn, 2 = error.
pub fn row_health(def: &ResourceDef, obj: &Value) -> u8 {
    match def.gvr.resource.as_str() {
        "pods" => match pod_status(obj).as_str() {
            "Running" | "Succeeded" | "Completed" => 0,
            "Pending" | "ContainerCreating" | "Terminating" => 1,
            _ => 2,
        },
        "deployments" | "statefulsets" | "replicasets" => {
            let desired = i(obj.pointer("/spec/replicas"));
            let ready = i(obj.pointer("/status/readyReplicas"));
            if desired == 0 || ready >= desired {
                0
            } else if ready == 0 {
                2
            } else {
                1
            }
        }
        "nodes" => {
            if node_status(obj).starts_with("Ready") {
                0
            } else {
                2
            }
        }
        "namespaces" => {
            if s(obj.pointer("/status/phase")) == "Active" {
                0
            } else {
                1
            }
        }
        "persistentvolumeclaims" => {
            if s(obj.pointer("/status/phase")) == "Bound" {
                0
            } else {
                1
            }
        }
        "events" if s(obj.get("type")) == "Warning" => 1,
        _ => 0,
    }
}

/// Filter match: plain substring over name/namespace/labels, plus k9s-style
/// `key=value` label match and `-l key=value`.
/// Validate a filter expression; invalid `re:` regexes are an error
/// instead of silently matching nothing (#23).
pub fn validate_filter(filter: &str) -> Result<(), String> {
    let f = filter.trim().trim_start_matches('!').trim();
    if let Some(pattern) = f.strip_prefix("re:") {
        regex::Regex::new(pattern).map_err(|e| format!("invalid regex filter: {e}"))?;
    }
    Ok(())
}

pub fn matches_filter(obj: &Value, filter: &str) -> bool {
    let f = filter.trim();
    if f.is_empty() {
        return true;
    }
    // Inverse: "!web" or "-web" (k9s inverse filter).
    if let Some(rest) = f.strip_prefix('!') {
        return !matches_filter(obj, rest);
    }
    let f = f.strip_prefix("-l ").unwrap_or(f).trim();
    if let Some((key, val)) = f.split_once('=')
        && !key.contains(' ')
        && !key.contains(':')
    {
        return obj
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
            .and_then(|labels| labels.get(key.trim()))
            .and_then(Value::as_str)
            == Some(val.trim());
    }
    let mut haystacks = vec![obj_name(obj).to_string(), obj_namespace(obj).to_string()];
    if let Some(labels) = obj.pointer("/metadata/labels").and_then(Value::as_object) {
        for (k, v) in labels {
            haystacks.push(k.clone());
            haystacks.push(v.as_str().unwrap_or("").to_string());
        }
    }
    // Name-only filter: "name:web" (k9s #4199).
    if let Some(pattern) = f.strip_prefix("name:") {
        return obj_name(obj)
            .to_lowercase()
            .contains(&pattern.trim().to_lowercase());
    }
    // Regex: "re:^web-.*$"
    if let Some(pattern) = f.strip_prefix("re:") {
        return regex::Regex::new(pattern)
            .map(|re| haystacks.iter().any(|h| re.is_match(h)))
            .unwrap_or(false);
    }
    // Fuzzy subsequence: "fz:wb1" matches "web-abc".
    if let Some(pattern) = f.strip_prefix("fz:") {
        let pattern = pattern.to_lowercase();
        return haystacks.iter().any(|h| {
            let mut chars = pattern.chars();
            let mut next = chars.next();
            for c in h.to_lowercase().chars() {
                if Some(c) == next {
                    next = chars.next();
                    if next.is_none() {
                        return true;
                    }
                }
            }
            next.is_none()
        });
    }
    let needle = f.to_lowercase();
    haystacks.iter().any(|h| h.to_lowercase().contains(&needle))
}

/// Percent-encode one URL path segment (names/namespaces/GVR parts
/// must never inject extra segments or query strings).
pub fn encode_segment(segment: &str) -> String {
    if segment == "." || segment == ".." {
        return segment.replace('.', "%2E");
    }
    let mut out = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_aliases_and_gvr() {
        assert!(
            matches!(resolve("po", &[]), Some(Resolved::Resource(d)) if d.gvr.resource == "pods")
        );
        assert!(
            matches!(resolve("deploy", &[]), Some(Resolved::Resource(d)) if d.gvr.group == "apps")
        );
        assert!(
            matches!(resolve("apps/v1/deployments", &[]), Some(Resolved::Resource(d)) if d.kind == "Deployment")
        );
        assert!(matches!(resolve("v1/pods", &[]), Some(Resolved::Resource(d)) if d.kind == "Pod"));
        assert!(matches!(
            resolve("pulse", &[]),
            Some(Resolved::Special(SpecialView::Pulses))
        ));
        assert!(
            resolve("nonsense-xyz", &[]).is_none()
                || matches!(resolve("nonsense-xyz", &[]), Some(Resolved::Dynamic(_)))
        );
    }

    #[test]
    fn renderer_fixtures() {
        // Table-driven renderer checks (k9s fixture style).
        let now = parse_rfc3339_unix("2026-12-14T04:00:00Z").unwrap();
        let cases: Vec<(&str, Value, &str, &str)> = vec![
            (
                "pods",
                json!({"metadata": {"name": "web-1", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"containers": [{"name": "web"}]},
                       "status": {"phase": "Running",
                                  "containerStatuses": [{"ready": true, "restartCount": 2}]}}),
                "STATUS",
                "Running",
            ),
            (
                "deployments",
                json!({"metadata": {"name": "web", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"replicas": 3},
                       "status": {"readyReplicas": 2, "availableReplicas": 2}}),
                "READY",
                "2/3",
            ),
            (
                "services",
                json!({"metadata": {"name": "web", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"type": "ClusterIP", "clusterIP": "10.0.0.1",
                                "ports": [{"port": 80}]}}),
                "CLUSTER-IP",
                "10.0.0.1",
            ),
            (
                "namespaces",
                json!({"metadata": {"name": "prod",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "status": {"phase": "Active"}}),
                "STATUS",
                "Active",
            ),
            (
                "statefulsets",
                json!({"metadata": {"name": "db", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"replicas": 3},
                       "status": {"readyReplicas": 3, "updatedReplicas": 3,
                                  "availableReplicas": 3}}),
                "READY",
                "3/3",
            ),
            (
                "daemonsets",
                json!({"metadata": {"name": "agent", "namespace": "kube-system",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "status": {"desiredNumberScheduled": 5,
                                  "currentNumberScheduled": 5, "numberReady": 4}}),
                "READY",
                "4",
            ),
            (
                "cronjobs",
                json!({"metadata": {"name": "backup", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"schedule": "0 2 * * *", "suspend": false},
                       "status": {"active": []}}),
                "SCHEDULE",
                "0 2 * * *",
            ),
            (
                "jobs",
                json!({"metadata": {"name": "migrate", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"completions": 4},
                       "status": {"succeeded": 4}}),
                "COMPLETIONS",
                "4/4",
            ),
            (
                "configmaps",
                json!({"metadata": {"name": "cfg", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "data": {"a": "1", "b": "2"}}),
                "DATA",
                "2",
            ),
            (
                "secrets",
                json!({"metadata": {"name": "tok", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "data": {"token": "aHVudGVyMg=="}}),
                "DATA",
                "1",
            ),
            (
                "ingresses",
                json!({"metadata": {"name": "web", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"ingressClassName": "nginx",
                                "rules": [{"host": "web.example.com"}]}}),
                "HOSTS",
                "web.example.com",
            ),
            (
                "persistentvolumeclaims",
                json!({"metadata": {"name": "data", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "spec": {"storageClassName": "fast",
                                "accessModes": ["ReadWriteOnce"]},
                       "status": {"phase": "Bound", "capacity": {"storage": "10Gi"}}}),
                "STATUS",
                "Bound",
            ),
            (
                "rolebindings",
                json!({"metadata": {"name": "read-pods", "namespace": "default",
                        "creationTimestamp": "2026-12-14T03:00:00Z"},
                       "roleRef": {"kind": "Role", "name": "pod-reader"}}),
                "ROLE",
                "Role/pod-reader",
            ),
            (
                "nodes",
                json!({"metadata": {"name": "node-1",
                        "creationTimestamp": "2026-12-14T03:00:00Z",
                        "labels": {"node-role.kubernetes.io/control-plane": ""}},
                       "status": {"conditions": [{"type": "Ready", "status": "True"}],
                                  "nodeInfo": {"kubeletVersion": "v1.34.0"}}}),
                "STATUS",
                "Ready",
            ),
        ];
        for (resource, obj, column, expected) in cases {
            let def = registry()
                .into_iter()
                .find(|d| d.gvr.resource == resource)
                .unwrap();
            let cols = columns_for(&def, true);
            let idx = cols.iter().position(|c| *c == column).unwrap();
            let row = row_for(&def, &obj, true, now);
            assert_eq!(row[idx], expected, "{resource} {column}");
        }
    }

    #[test]
    fn user_alias_wins() {
        let aliases = vec![("po".to_string(), "services".to_string())];
        assert!(
            matches!(resolve("po", &aliases), Some(Resolved::Resource(d)) if d.gvr.resource == "services")
        );
    }

    #[test]
    fn age_math() {
        let ts = parse_rfc3339_unix("2026-12-14T03:18:20Z").unwrap();
        assert_eq!(format_age(30), "30s");
        assert_eq!(format_age(3600), "1h");
        assert_eq!(format_age(86_400 * 3), "3d");
        // Round-trip sanity: one day later is +86400.
        let ts2 = parse_rfc3339_unix("2026-12-15T03:18:20Z").unwrap();
        assert_eq!(ts2 - ts, 86_400);
    }

    #[test]
    fn pod_row() {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let pod = json!({
            "metadata": {"name": "web-abc", "namespace": "prod",
                         "creationTimestamp": "2026-12-14T00:00:00Z"},
            "status": {"phase": "Running", "containerStatuses": [
                {"name": "web", "ready": true, "restartCount": 2},
                {"name": "sidecar", "ready": false, "restartCount": 1,
                 "state": {"waiting": {"reason": "CrashLoopBackOff"}}}
            ]}
        });
        let now = parse_rfc3339_unix("2026-12-14T02:00:00Z").unwrap();
        let row = row_for(&def, &pod, true, now);
        assert_eq!(
            row,
            vec![
                "prod",
                "web-abc",
                "1/2",
                "CrashLoopBackOff",
                "3",
                "n/a",
                "n/a",
                "2h"
            ]
        );
        assert_eq!(row_health(&def, &pod), 2);
    }

    #[test]
    fn filter_label_and_substring() {
        let obj = json!({"metadata": {"name": "web-1", "namespace": "prod",
                                      "labels": {"app": "web"}}});
        assert!(matches_filter(&obj, "web"));
        assert!(matches_filter(&obj, "app=web"));
        assert!(matches_filter(&obj, "-l app=web"));
        assert!(!matches_filter(&obj, "app=api"));
        assert!(!matches_filter(&obj, "zzz"));
        assert!(matches_filter(&obj, "!api"));
        assert!(!matches_filter(&obj, "!web"));
        assert!(matches_filter(&obj, "re:^web-.*"));
        assert!(!matches_filter(&obj, "re:^api-"));
        assert!(matches_filter(&obj, "fz:wb1"));
        assert!(matches_filter(&obj, "name:web"));
        assert!(!matches_filter(&obj, "name:prod"));
        assert!(!matches_filter(&obj, "fz:xyz"));
    }
    #[test]
    fn events_k8s_io_fields() {
        let e = json!({"type":"Warning","reason":"Failed","note":"boom",
            "regarding":{"kind":"Pod","name":"web-1"},
            "deprecatedCount":3,"deprecatedLastTimestamp":"2026-01-01T00:00:00Z"});
        assert_eq!(event_message(&e), Some("boom"));
        assert_eq!(event_object(&e), (Some("Pod"), Some("web-1")));
        assert_eq!(event_count(&e), Some(3));
        assert_eq!(event_last_seen(&e), Some("2026-01-01T00:00:00Z"));
        // #52: pure events.k8s.io/v1 serializes deprecated* as null;
        // that must not short-circuit series/eventTime fallbacks.
        let e = json!({"note":"Scheduled","regarding":{"kind":"Pod","name":"web-1"},
            "deprecatedCount":null,"deprecatedLastTimestamp":null,
            "series":{"count":4,"lastObservedTime":"2026-01-02T00:00:00Z"},
            "eventTime":"2026-01-01T12:00:00Z"});
        assert_eq!(event_count(&e), Some(4));
        assert_eq!(event_last_seen(&e), Some("2026-01-02T00:00:00Z"));
        // Single occurrence: no series/deprecatedCount -> count 1,
        // last_seen from eventTime.
        let e = json!({"note":"Started","deprecatedCount":null,
            "deprecatedLastTimestamp":null,"eventTime":"2026-01-03T00:00:00Z"});
        assert_eq!(event_count(&e), Some(1));
        assert_eq!(event_last_seen(&e), Some("2026-01-03T00:00:00Z"));
        assert!(validate_filter("re:[unclosed").is_err());
        assert!(validate_filter("re:^web").is_ok());
        // Custom alias to GVR keeps registry kind/title (not "podses").
        match resolve("mypods", &[("mypods".into(), "v1/pods".into())]) {
            Some(Resolved::Resource(d)) => assert_eq!(d.title(), "Pods"),
            _ => panic!("expected resource"),
        }
    }
}
