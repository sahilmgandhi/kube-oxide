use super::*;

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
    let mut defs = Vec::new();
    defs.extend(registry_a());
    defs.extend(registry_b());
    defs.extend(registry_c());
    defs.extend(registry_d());
    defs
}

fn registry_a() -> Vec<ResourceDef> {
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
    ]
}

fn registry_b() -> Vec<ResourceDef> {
    vec![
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
    ]
}

fn registry_c() -> Vec<ResourceDef> {
    vec![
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
    ]
}

fn registry_d() -> Vec<ResourceDef> {
    vec![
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
            "benchmarks" | "benchmark" | "be" | "bench" => Self::Benchmarks,
            "contexts" | "context" | "ctx" => Self::Contexts,
            "cpu" => Self::Cpu,
            "dirs" | "dir" => Self::Dirs,
            "help" | "h" => Self::Help,
            "helm" | "hm" | "charts" | "chart" => Self::Helm,
            "helm-history" | "hmh" => Self::HelmHistory,
            "memory" | "mem" => Self::Memory,
            "portforwards" | "portforward" | "pf" => Self::PortForwards,
            "pulses" | "pulse" | "pu" | "hz" => Self::Pulses,
            "quit" | "q" | "q!" | "qa" => Self::Quit,
            "rbac" => Self::Rbac,
            "references" | "reference" | "ref" => Self::References,
            "scans" | "scan" | "scn" => Self::Scans,
            "screendumps" | "screendump" | "sd" => Self::ScreenDumps,
            "users" | "user" | "usr" => Self::Users,
            "groups" | "group" | "grp" => Self::Groups,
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
