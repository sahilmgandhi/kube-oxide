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
pub(crate) fn registry() -> Vec<ResourceDef> {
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
pub(crate) fn resolve(cmd: &str, user_aliases: &[(String, String)]) -> Option<Resolved> {
    resolve_inner(cmd, user_aliases, &mut Vec::new())
}

fn resolve_inner(
    cmd: &str,
    user_aliases: &[(String, String)],
    seen: &mut Vec<String>,
) -> Option<Resolved> {
    let cmd = cmd.trim().to_lowercase();
    if cmd.is_empty() {
        return None;
    }
    // User aliases win over built-ins, like k9s. A cyclic alias
    // file (a -> b -> a, or a -> a) must not recurse until the
    // stack overflows.
    for (alias, target) in user_aliases {
        if alias.to_lowercase() == cmd {
            if seen.contains(&cmd) {
                return None;
            }
            seen.push(cmd.clone());
            return resolve_inner(target, user_aliases, seen);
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
pub(crate) fn command_words(user_aliases: &[(String, String)]) -> Vec<String> {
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

pub(crate) fn obj_name(obj: &Value) -> &str {
    crate::types::KubeObject::parse(obj)
        .metadata
        .name
        .unwrap_or("")
}

pub(crate) fn obj_namespace(obj: &Value) -> &str {
    crate::types::KubeObject::parse(obj)
        .metadata
        .namespace
        .unwrap_or("")
}

/// Event field accessors handling both core `v1/Event`
/// (`message`/`involvedObject`/`count`/`lastTimestamp`) and
/// `events.k8s.io/v1` (`note`/`regarding`/`deprecatedCount` or
/// `series.count`/`deprecatedLastTimestamp`/`eventTime`) — #21.
pub(crate) fn event_message(e: &Value) -> Option<&str> {
    crate::types::Event::parse(e).and_then(|ev| ev.message())
}
pub(crate) fn event_object(e: &Value) -> (Option<&str>, Option<&str>) {
    crate::types::Event::parse(e).map_or((None, None), |ev| ev.object())
}
pub(crate) fn event_count(e: &Value) -> Option<u64> {
    // Single-occurrence events.k8s.io/v1 events set neither
    // deprecatedCount nor series; they happened once (#52).
    Some(crate::types::Event::parse(e).map_or(1, |ev| ev.count()))
}
pub(crate) fn event_last_seen(e: &Value) -> Option<&str> {
    crate::types::Event::parse(e).and_then(|ev| ev.last_seen())
}

pub(crate) fn obj_age(obj: &Value, now_unix: i64) -> String {
    match crate::types::KubeObject::parse(obj)
        .metadata
        .creation_timestamp
    {
        Some(ts) => match parse_rfc3339_unix(ts) {
            Some(created) => format_age(now_unix - created),
            None => "n/a".into(),
        },
        None => "n/a".into(),
    }
}

/// Parse `2026-12-14T03:18:20Z` (fractional seconds and numeric
/// UTC offsets tolerated) to unix time. Out-of-range fields from a
/// malformed object return `None` instead of overflowing.
pub(crate) fn parse_rfc3339_unix(ts: &str) -> Option<i64> {
    let (date, time) = ts.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(0..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days_in_month).contains(&day) {
        return None;
    }
    // Split the zone designator: `Z`, `+HH:MM`, or `-HH:MM`.
    let (time, offset_secs): (&str, i64) = if let Some(t) = time.strip_suffix('Z') {
        (t, 0)
    } else {
        let idx = time.rfind(['+', '-'])?;
        let (t, zone) = time.split_at(idx);
        let sign: i64 = if zone.starts_with('-') { -1 } else { 1 };
        let (zh, zm) = zone[1..].split_once(':')?;
        let zh: i64 = zh.parse().ok()?;
        let zm: i64 = zm.parse().ok()?;
        if !(0..=23).contains(&zh) || !(0..=59).contains(&zm) {
            return None;
        }
        (t, sign * (zh * 3600 + zm * 60))
    };
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec_part = t.next()?;
    if t.next().is_some() {
        return None;
    }
    let sec: i64 = sec_part.split('.').next()?.parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days.checked_mul(86_400)?
        .checked_add(hour * 3600 + min * 60 + sec - offset_secs)
}

/// k9s-style compact age: `5s`, `3m`, `2h`, `4d`, `2y`.
pub(crate) fn format_age(secs: i64) -> String {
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

pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------- columns ----------

/// Column headers for a resource view. `all_namespaces` adds NAMESPACE,
/// matching k9s.
pub(crate) fn columns_for(def: &ResourceDef, all_namespaces: bool) -> Vec<&'static str> {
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

fn os(v: Option<&str>) -> String {
    v.unwrap_or_default().to_string()
}

fn oi(v: Option<i64>) -> i64 {
    v.unwrap_or(0)
}

/// Render one object as a table row matching `columns_for`.
/// Each known kind parses its typed projection (#85); unknown
/// kinds (CRDs) only get NAME/AGE from metadata — the generic
/// engine stays `Value`-based for schemaless resources.
pub(crate) fn row_for(
    def: &ResourceDef,
    obj: &Value,
    all_namespaces: bool,
    now: i64,
) -> Vec<String> {
    use crate::types as t;
    let mut row: Vec<String> = Vec::new();
    if def.namespaced && all_namespaces {
        row.push(obj_namespace(obj).to_string());
    }
    row.push(obj_name(obj).to_string());
    let age = obj_age(obj, now);
    match def.gvr.resource.as_str() {
        "pods" => {
            let pod = t::Pod::parse(obj);
            let statuses = &pod.status.container_statuses;
            // Native sidecars (initContainers with
            // restartPolicy: Always) count in READY, like
            // kubectl; plain init containers do not.
            let sidecars: Vec<&str> = pod
                .spec
                .init_containers
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter(|c| c.restart_policy == Some("Always"))
                .filter_map(|c| c.name)
                .collect();
            let total = pod
                .spec
                .containers
                .as_ref()
                .map(|c| c.len())
                .unwrap_or_else(|| statuses.len())
                + sidecars.len();
            let ready = statuses.iter().filter(|c| c.ready).count()
                + pod
                    .status
                    .init_container_statuses
                    .iter()
                    .filter(|c| c.ready && c.name.is_some_and(|n| sidecars.contains(&n)))
                    .count();
            // Saturating: malformed restartCounts near u64::MAX
            // must not overflow-panic the table renderer.
            let restarts: u64 = statuses
                .iter()
                .map(|c| c.restart_count.unwrap_or(0))
                .fold(0u64, u64::saturating_add);
            row.push(format!("{ready}/{total}"));
            row.push(pod_status(obj));
            row.push(restarts.to_string());
            row.push("n/a".into()); // CPU, filled from metrics in ui
            row.push("n/a".into()); // MEM
            row.push(age);
        }
        "deployments" | "statefulsets" => {
            let (spec, status) = if def.gvr.resource == "deployments" {
                let d = t::Deployment::parse(obj);
                (d.spec, d.status)
            } else {
                let d = t::StatefulSet::parse(obj);
                (d.spec, d.status)
            };
            row.push(format!(
                "{}/{}",
                oi(status.ready_replicas),
                oi(spec.replicas)
            ));
            row.push(oi(status.updated_replicas).to_string());
            row.push(oi(status.available_replicas).to_string());
            row.push(age);
        }
        "daemonsets" => {
            let status = t::DaemonSet::parse(obj).status;
            row.push(oi(status.desired_number_scheduled).to_string());
            row.push(oi(status.current_number_scheduled).to_string());
            row.push(oi(status.number_ready).to_string());
            row.push(age);
        }
        "replicasets" => {
            let rs = t::ReplicaSet::parse(obj);
            row.push(oi(rs.spec.replicas).to_string());
            row.push(oi(rs.status.replicas).to_string());
            row.push(oi(rs.status.ready_replicas).to_string());
            row.push(age);
        }
        "services" => {
            let svc = t::Service::parse(obj);
            row.push(os(svc.spec.type_));
            row.push(os(svc.spec.cluster_ip));
            let ext = svc
                .status
                .load_balancer
                .ingress
                .first()
                .map(|e| e.display().to_string())
                .unwrap_or_else(|| "<none>".into());
            row.push(ext);
            let ports = svc
                .spec
                .ports
                .iter()
                .map(|p| format!("{}/{}", oi(p.port), os(p.protocol).if_empty("TCP")))
                .collect::<Vec<_>>()
                .join(",");
            row.push(ports);
            row.push(age);
        }
        "namespaces" => {
            row.push(os(t::Namespace::parse(obj).status.phase));
            row.push(age);
        }
        "nodes" => {
            row.push(node_status(obj));
            row.push(node_roles(obj));
            row.push("n/a".into()); // CPU
            row.push("n/a".into()); // MEM
            row.push(age);
            row.push(os(t::Node::parse(obj).status.node_info.kubelet_version));
        }
        "jobs" => {
            let job = t::Job::parse(obj);
            let succeeded = oi(job.status.succeeded);
            row.push(match job.spec.completions {
                Some(c) => format!("{succeeded}/{c}"),
                None => succeeded.to_string(),
            });
            row.push(job_duration(obj, now));
            row.push(age);
        }
        "cronjobs" => {
            let cj = t::CronJob::parse(obj);
            row.push(os(cj.spec.schedule));
            row.push(cj.spec.suspend.to_string());
            row.push(cj.status.active.len().to_string());
            row.push(
                cj.status
                    .last_schedule_time
                    .and_then(parse_rfc3339_unix)
                    .map(|t| format_age(now - t))
                    .unwrap_or_else(|| "<none>".into()),
            );
            row.push(age);
        }
        "persistentvolumeclaims" => {
            let pvc = t::PersistentVolumeClaim::parse(obj);
            row.push(os(pvc.status.phase));
            row.push(os(pvc.spec.volume_name));
            row.push(os(pvc.status.capacity.get("storage").copied()));
            row.push(pvc.spec.access_modes.join(","));
            row.push(os(pvc.spec.storage_class_name));
            row.push(age);
        }
        "persistentvolumes" => {
            let pv = t::PersistentVolume::parse(obj);
            row.push(os(pv.spec.capacity.get("storage").copied()));
            row.push(pv.spec.access_modes.join(","));
            row.push(os(pv.spec.persistent_volume_reclaim_policy));
            row.push(os(pv.status.phase));
            let claim = pv.spec.claim_ref.as_ref();
            let claim_ns = claim.and_then(|c| c.namespace).unwrap_or("");
            let claim_name = claim.and_then(|c| c.name).unwrap_or("");
            row.push(if claim_name.is_empty() {
                String::new()
            } else {
                format!("{claim_ns}/{claim_name}")
            });
            row.push(os(pv.spec.storage_class_name));
            row.push(age);
        }
        "ingresses" => {
            let ing = t::Ingress::parse(obj);
            row.push(os(ing.spec.ingress_class_name));
            let hosts = ing
                .spec
                .rules
                .iter()
                .filter_map(|r| r.host)
                .filter(|h| !h.is_empty())
                .collect::<Vec<_>>()
                .join(",");
            row.push(if hosts.is_empty() { "*".into() } else { hosts });
            let addr = ing
                .status
                .load_balancer
                .ingress
                .first()
                .map(|e| e.display().to_string())
                .unwrap_or_default();
            row.push(addr);
            row.push("80".into());
            row.push(age);
        }
        "configmaps" => {
            row.push(t::ConfigMap::parse(obj).data.len().to_string());
            row.push(age);
        }
        "secrets" => {
            row.push(t::Secret::parse(obj).data.len().to_string());
            row.push(age);
        }
        "serviceaccounts" => {
            row.push(t::ServiceAccount::parse(obj).secrets.len().to_string());
            row.push(age);
        }
        "events" => {
            let event = t::Event::parse(obj).unwrap_or_default();
            let last = event
                .last_seen()
                .or(event.metadata.creation_timestamp)
                .and_then(parse_rfc3339_unix)
                .map(|t| format_age(now - t))
                .unwrap_or_default();
            row.push(last);
            row.push(os(event.type_));
            row.push(os(event.reason));
            let (kind, name) = event.object();
            row.push(format!(
                "{}/{}",
                kind.unwrap_or_default().to_lowercase(),
                name.unwrap_or_default()
            ));
            row.push(event.message().unwrap_or_default().to_string());
        }
        "horizontalpodautoscalers" => {
            let hpa = t::HorizontalPodAutoscaler::parse(obj);
            let target = hpa.spec.scale_target_ref.as_ref();
            row.push(format!(
                "{}/{}",
                target.and_then(|r| r.kind).unwrap_or(""),
                target.and_then(|r| r.name).unwrap_or("")
            ));
            row.push(String::new()); // TARGETS needs metrics math
            row.push(oi(hpa.spec.min_replicas).to_string());
            row.push(oi(hpa.spec.max_replicas).to_string());
            row.push(oi(hpa.status.current_replicas).to_string());
            row.push(age);
        }
        "customresourcedefinitions" => {
            let crd = t::CustomResourceDefinition::parse(obj);
            row.push(os(crd.spec.group));
            let versions = crd
                .spec
                .versions
                .iter()
                .map(|v| v.name.unwrap_or(""))
                .collect::<Vec<_>>()
                .join(",");
            row.push(versions);
            row.push(os(crd.spec.scope));
            row.push(age);
        }
        "rolebindings" | "clusterrolebindings" => {
            let binding = t::RoleBinding::parse(obj);
            let role = binding.role_ref.as_ref();
            row.push(format!(
                "{}/{}",
                role.and_then(|r| r.kind).unwrap_or(""),
                role.and_then(|r| r.name).unwrap_or("")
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

/// Pod STATUS the way kubectl/k9s derive it: waiting/terminated reason wins
/// over phase.
pub(crate) fn pod_status(obj: &Value) -> String {
    let pod = crate::types::Pod::parse(obj);
    if pod.metadata.deletion_timestamp.is_some() {
        return "Terminating".into();
    }
    let statuses = &pod.status.container_statuses;
    for c in statuses {
        if let Some(reason) = c.state.waiting.as_ref().and_then(|w| w.reason)
            && (reason != "ContainerCreating" || statuses.len() == 1)
        {
            return reason.to_string();
        }
        if let Some(reason) = c.state.terminated.as_ref().and_then(|t| t.reason)
            && reason != "Completed"
        {
            return reason.to_string();
        }
    }
    if let Some(reason) = pod.status.reason {
        return reason.to_string();
    }
    // kubectl/k9s display Succeeded pods as Completed.
    match pod.status.phase {
        Some("Succeeded") => "Completed".into(),
        phase => os(phase).if_empty("Unknown"),
    }
}

fn node_status(obj: &Value) -> String {
    let node = crate::types::Node::parse(obj);
    let mut status = "Unknown".to_string();
    for c in &node.status.conditions {
        if c.type_ == Some("Ready") {
            status = if c.status == Some("True") {
                "Ready".into()
            } else {
                "NotReady".into()
            };
        }
    }
    if node.spec.unschedulable {
        status.push_str(",SchedulingDisabled");
    }
    status
}

fn node_roles(obj: &Value) -> String {
    let node = crate::types::Node::parse(obj);
    let mut roles = Vec::new();
    for key in node.metadata.labels.keys() {
        if let Some(role) = key.strip_prefix("node-role.kubernetes.io/")
            && !role.is_empty()
        {
            roles.push(role.to_string());
        }
    }
    if roles.is_empty() {
        "<none>".into()
    } else {
        roles.join(",")
    }
}

fn job_duration(obj: &Value, now: i64) -> String {
    let job = crate::types::Job::parse(obj);
    let start = job.status.start_time.and_then(parse_rfc3339_unix);
    let end = job
        .status
        .completion_time
        .and_then(parse_rfc3339_unix)
        .unwrap_or(now);
    match start {
        Some(st) => format_age(end - st),
        None => String::new(),
    }
}

/// Is this row in a "bad" state k9s would paint red/yellow?
/// Returns 0 = ok, 1 = warn, 2 = error.
pub(crate) fn row_health(def: &ResourceDef, obj: &Value) -> u8 {
    use crate::types as t;
    match def.gvr.resource.as_str() {
        "pods" => match pod_status(obj).as_str() {
            "Running" | "Succeeded" | "Completed" => 0,
            "Pending" | "ContainerCreating" | "Terminating" => 1,
            _ => 2,
        },
        "deployments" | "statefulsets" | "replicasets" => {
            let (spec, status) = match def.gvr.resource.as_str() {
                "deployments" => {
                    let d = t::Deployment::parse(obj);
                    (d.spec, d.status)
                }
                "statefulsets" => {
                    let d = t::StatefulSet::parse(obj);
                    (d.spec, d.status)
                }
                _ => {
                    let d = t::ReplicaSet::parse(obj);
                    (d.spec, d.status)
                }
            };
            let desired = oi(spec.replicas);
            let ready = oi(status.ready_replicas);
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
            if t::Namespace::parse(obj).status.phase == Some("Active") {
                0
            } else {
                1
            }
        }
        "persistentvolumeclaims" => {
            if t::PersistentVolumeClaim::parse(obj).status.phase == Some("Bound") {
                0
            } else {
                1
            }
        }
        "events" if t::Event::parse(obj).and_then(|e| e.type_) == Some("Warning") => 1,
        _ => 0,
    }
}

/// Filter match: plain substring over name/namespace/labels, plus k9s-style
/// `key=value` label match and `-l key=value`.
/// Validate a filter expression; invalid `re:` regexes are an error
/// instead of silently matching nothing (#23).
pub(crate) fn validate_filter(filter: &str) -> Result<(), String> {
    let f = filter.trim().trim_start_matches('!').trim();
    if let Some(pattern) = f.strip_prefix("re:") {
        crate::util::cached_regex(pattern).map_err(|e| format!("invalid regex filter: {e}"))?;
    }
    Ok(())
}

pub(crate) fn matches_filter(obj: &Value, filter: &str) -> bool {
    let f = filter.trim();
    if f.is_empty() {
        return true;
    }
    // Inverse: "!web" (k9s inverse filter). Count leading `!`
    // iteratively: a filter of thousands of `!` must not recurse
    // until the stack overflows.
    let bangs = f.chars().take_while(|c| *c == '!').count();
    if bangs > 0 {
        let matched = matches_filter(obj, &f[bangs..]);
        return if bangs % 2 == 1 { !matched } else { matched };
    }
    let label_selector = f.starts_with("-l ") || f.starts_with("-l=");
    let f = f
        .strip_prefix("-l ")
        .or_else(|| f.strip_prefix("-l="))
        .unwrap_or(f)
        .trim();
    // Label-selector forms: k=v, k!=v, k==v, k in (a,b),
    // k notin (a), and comma-AND of those. A plain substring
    // filter has no selector operators.
    let selector_form = label_selector
        || f.contains("!=")
        || f.contains("==")
        || f.contains(" in (")
        || f.contains(" in(")
        || f.contains(" notin (")
        || f.contains(" notin(")
        || (f.contains('=') && !f.contains(':') && !f.contains(' '));
    if selector_form {
        let labels = obj
            .pointer("/metadata/labels")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        return crate::kubectl::selector_matches(f, &labels);
    }
    let mut haystacks = vec![obj_name(obj).to_string(), obj_namespace(obj).to_string()];
    for (k, v) in crate::types::KubeObject::parse(obj).metadata.labels {
        haystacks.push(k.to_string());
        haystacks.push(v.to_string());
    }
    // Name-only filter: "name:web" (k9s #4199).
    if let Some(pattern) = f.strip_prefix("name:") {
        return obj_name(obj)
            .to_lowercase()
            .contains(&pattern.trim().to_lowercase());
    }
    // Regex: "re:^web-.*$"
    if let Some(pattern) = f.strip_prefix("re:") {
        return crate::util::cached_regex(pattern)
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
pub(crate) fn encode_segment(segment: &str) -> String {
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
    fn filter_label_selector_forms() {
        let obj = json!({"metadata": {"name": "web-1", "namespace": "default",
            "labels": {"app": "web", "tier": "front"}}});
        assert!(matches_filter(&obj, "app=web"));
        assert!(matches_filter(&obj, "app!=db"));
        assert!(!matches_filter(&obj, "app!=web"));
        assert!(matches_filter(&obj, "app in (web,api)"));
        assert!(matches_filter(&obj, "app notin (api)"));
        assert!(matches_filter(&obj, "app=web,tier=front"));
        assert!(!matches_filter(&obj, "app=web,tier=back"));
        assert!(matches_filter(&obj, "-l app=web"));
        assert!(matches_filter(&obj, "web"));
        assert!(!matches_filter(&obj, "!app=web"));
    }

    #[test]
    fn encode_segment_blocks_path_and_query_injection() {
        assert_eq!(encode_segment(".."), "%2E%2E");
        assert_eq!(encode_segment("../secrets/x"), "..%2Fsecrets%2Fx");
        assert_eq!(
            encode_segment("a?watch=true&x=1"),
            "a%3Fwatch%3Dtrue%26x%3D1"
        );
        assert_eq!(encode_segment("web-1"), "web-1");
        let gvr = Gvr::new("", "v1", "pods");
        assert_eq!(
            gvr.object_path(Some("default"), "../secrets/api-token"),
            "/api/v1/namespaces/default/pods/..%2Fsecrets%2Fapi-token"
        );
    }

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
    fn cyclic_user_alias_and_malformed_inputs_do_not_panic() {
        let aliases = vec![
            ("a".to_string(), "b".to_string()),
            ("b".to_string(), "a".to_string()),
            ("self".to_string(), "self".to_string()),
        ];
        assert!(resolve("a", &aliases).is_none());
        assert!(resolve("self", &aliases).is_none());
        // Alias chains still resolve.
        let aliases = vec![
            ("a".to_string(), "b".to_string()),
            ("b".to_string(), "services".to_string()),
        ];
        assert!(
            matches!(resolve("a", &aliases), Some(Resolved::Resource(d)) if d.gvr.resource == "services")
        );
        let obj = json!({"metadata": {"name": "web-1"}});
        assert!(matches_filter(&obj, &"!".repeat(10_000)));
        assert!(matches_filter(&obj, &format!("{}web", "!".repeat(10_000))));
        // Out-of-range / overflowing timestamps are rejected, and
        // numeric offsets are applied rather than ignored.
        assert_eq!(parse_rfc3339_unix("2026-13-40T99:99:99Z"), None);
        assert_eq!(parse_rfc3339_unix("999999999999-01-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_unix("2026-02-29T00:00:00Z"), None);
        assert_eq!(
            parse_rfc3339_unix("2026-01-01T09:00:00+09:00"),
            parse_rfc3339_unix("2026-01-01T00:00:00Z")
        );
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
        // Native sidecars count in READY; Succeeded shows as
        // Completed (kubectl/k9s list parity).
        let pod = json!({
            "metadata": {"name": "job-1", "namespace": "prod",
                         "creationTimestamp": "2026-12-14T00:00:00Z"},
            "spec": {
                "containers": [{"name": "main"}],
                "initContainers": [
                    {"name": "side", "restartPolicy": "Always"},
                    {"name": "init", "restartPolicy": "Never"}
                ]
            },
            "status": {"phase": "Succeeded",
                "containerStatuses": [{"name": "main", "ready": true, "restartCount": 0}],
                "initContainerStatuses": [
                    {"name": "side", "ready": true, "restartCount": 0},
                    {"name": "init", "ready": false, "restartCount": 0}
                ]}
        });
        let row = row_for(&def, &pod, true, now);
        assert_eq!(row[2], "2/2", "{row:?}");
        assert_eq!(row[3], "Completed", "{row:?}");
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
