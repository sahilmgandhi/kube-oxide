use super::*;

/// MCP tool definitions (name, description, input schema, write-gated).
pub fn mcp_tools(write: bool) -> Vec<Value> {
    let ns = json!({"type": "string", "description": "namespace; omit for the startup -n/config namespace, else all namespaces"});
    let ns_one = json!({"type": "string", "description": "namespace of the object; omit for cluster-scoped or default namespace"});
    let show_secrets = json!({"type": "boolean", "description": "reveal Secret values (only honored with --write on a non-readonly server); redacted by default"});
    let mut tools = vec![
        json!({"name": "resources", "description": "Catalog of known Kubernetes resources, kinds, aliases. Call first to discover what can be listed.",
               "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "list", "description": "List resources as structured rows (same columns as the k9s table). Resource accepts aliases (po, deploy), names, kinds, or full GVR (apps/v1/deployments). Filter supports substring, label=value, name:foo, re:regex, fz:fuzzy, !inverse.",
               "inputSchema": {"type": "object", "required": ["resource"], "properties": {
                   "resource": {"type": "string"}, "namespace": ns,
                   "filter": {"type": "string"}, "raw": {"type": "boolean", "description": "include full objects"}, "show_secrets": show_secrets.clone()}}}),
        json!({"name": "get", "description": "Get one object as JSON (managedFields stripped).",
               "inputSchema": {"type": "object", "required": ["resource", "name"], "properties": {
                   "resource": {"type": "string"}, "namespace": ns_one.clone(), "name": {"type": "string"}, "show_secrets": show_secrets}}}),
        json!({"name": "describe", "description": "kubectl-style describe text plus related events and the object.",
               "inputSchema": {"type": "object", "required": ["resource", "name"], "properties": {
                   "resource": {"type": "string"}, "namespace": ns_one.clone(), "name": {"type": "string"}}}}),
        json!({"name": "logs", "description": "Pod logs as an array of lines.",
               "inputSchema": {"type": "object", "required": ["namespace", "pod"], "properties": {
                   "namespace": {"type": "string"}, "pod": {"type": "string"},
                   "container": {"type": "string"}, "tail": {"type": "integer", "default": 200, "minimum": 0, "maximum": 100000},
                   "previous": {"type": "boolean"}, "since_seconds": {"type": "integer", "minimum": 0, "maximum": 31536000}}}}),
        json!({"name": "events", "description": "Cluster events; warnings_only filters to Warning type.",
               "inputSchema": {"type": "object", "properties": {
                   "namespace": ns, "warnings_only": {"type": "boolean"}}}}),
        json!({"name": "pulse", "description": "Cluster health summary: pods running/total, nodes, namespaces, deployments, services, warning events.",
               "inputSchema": {"type": "object", "properties": {"namespace": ns}}}),
        json!({"name": "sanitize", "description": "Popeye-style findings: unpinned images, missing limits/requests/probes, root containers, high restarts.",
               "inputSchema": {"type": "object", "properties": {"namespace": ns}}}),
    ];
    if write {
        tools.push(json!({"name": "scale", "description": "Scale a deployment, statefulset, or replicaset (merge patch spec.replicas).",
               "inputSchema": {"type": "object", "required": ["resource", "namespace", "name", "replicas"], "properties": {
                   "resource": {"type": "string"}, "namespace": {"type": "string"},
                   "name": {"type": "string"}, "replicas": {"type": "integer", "minimum": 0, "maximum": 2147483647}}}}));
        tools.push(json!({"name": "restart", "description": "Rollout-restart a deployment, statefulset, or daemonset via restartedAt annotation.",
               "inputSchema": {"type": "object", "required": ["resource", "namespace", "name"], "properties": {
                   "resource": {"type": "string"}, "namespace": {"type": "string"}, "name": {"type": "string"}}}}));
        tools.push(
            json!({"name": "delete", "description": "Delete one object. Namespace is required for namespaced resources.",
               "inputSchema": {"type": "object", "required": ["resource", "name"], "properties": {
                   "resource": {"type": "string"},
                   "namespace": {"type": "string", "description": "namespace of the object; required for namespaced resources, omit only for cluster-scoped"},
                   "name": {"type": "string"}}}}),
        );
    }
    tools.extend(expanded_tools(write));
    // Advertise the strictness call_tool enforces, and the safety
    // hints clients use for approval prompts (delete must not
    // look like a read). All four hints are explicit booleans on
    // every tool so clients never fall back to spec defaults.
    // `resources` serves the static registry without touching
    // the cluster (closed world); every other tool reads or
    // mutates cluster state (open world). Scale sets an absolute
    // replica count, so repeats converge (idempotent); restart
    // stamps a fresh restartedAt each call and delete removes
    // the object, so neither is idempotent. The catch-all keeps
    // the spec's conservative defaults for any future tool that
    // forgets to classify itself here.
    for tool in &mut tools {
        tool["inputSchema"]["additionalProperties"] = json!(false);
        tool["annotations"] = match tool["name"].as_str() {
            Some("resources") => json!({"readOnlyHint": true, "destructiveHint": false,
                                        "idempotentHint": true, "openWorldHint": false}),
            Some("list" | "get" | "describe" | "logs" | "events" | "pulse" | "sanitize") => {
                json!({"readOnlyHint": true, "destructiveHint": false,
                       "idempotentHint": true, "openWorldHint": true})
            }
            Some("scale") => json!({"readOnlyHint": false, "destructiveHint": false,
                                    "idempotentHint": true, "openWorldHint": true}),
            Some("restart") => json!({"readOnlyHint": false, "destructiveHint": false,
                                      "idempotentHint": false, "openWorldHint": true}),
            Some("delete") => json!({"readOnlyHint": false, "destructiveHint": true,
                                     "idempotentHint": false, "openWorldHint": true}),
            Some(
                "api_resources" | "top" | "explain" | "auth_can_i" | "auth_whoami" | "tree"
                | "capacity" | "rollout_status" | "rollout_history" | "helm_list" | "helm_status"
                | "helm_history" | "helm_template" | "helm_lint" | "helm_search" | "krew_search"
                | "krew_info",
            ) => json!({"readOnlyHint": true, "destructiveHint": false,
                        "idempotentHint": true, "openWorldHint": true}),
            // Offline/local reads: bundled schemas, installed
            // plugin list; no cluster or network.
            Some("conform" | "krew_list") => json!({"readOnlyHint": true, "destructiveHint": false,
                                                    "idempotentHint": true, "openWorldHint": false}),
            Some("apply" | "label" | "annotate" | "cordon" | "uncordon" | "taint") => {
                json!({"readOnlyHint": false, "destructiveHint": false,
                       "idempotentHint": true, "openWorldHint": true})
            }
            Some("patch" | "rollout" | "helm_install" | "helm_upgrade" | "helm_rollback") => {
                json!({"readOnlyHint": false, "destructiveHint": false,
                       "idempotentHint": false, "openWorldHint": true})
            }
            Some("drain" | "helm_uninstall") => {
                json!({"readOnlyHint": false, "destructiveHint": true,
                                                       "idempotentHint": false, "openWorldHint": true})
            }
            _ => json!({"readOnlyHint": false, "destructiveHint": true,
                        "idempotentHint": false, "openWorldHint": true}),
        };
    }
    tools
}

/// MCP invalid-params marker: unknown tool / missing or mistyped
/// arguments map to JSON-RPC -32602, not a tool result (#52).
#[derive(Debug)]
pub struct InvalidParams(pub String);
impl std::fmt::Display for InvalidParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for InvalidParams {}
pub(crate) fn invalid_params(msg: String) -> anyhow::Error {
    InvalidParams(msg).into()
}

/// Bound what an error echoes back: a 1 MiB method/tool/argument
/// name must not produce a 1 MiB error response.
pub(crate) fn truncated(value: &str) -> String {
    const MAX: usize = 64;
    if value.len() <= MAX {
        return value.to_string();
    }
    let mut end = MAX;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &value[..end])
}

/// JSON type name for invalid-params messages; never echo the
/// (possibly huge or sensitive) value itself.
pub(crate) fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Expanded surface: kubectl/helm/krew operations that fit
/// request/response, delegated to the same binary's CLI
/// (src/agent/expand.rs). Interactive/streaming operations
/// (exec, attach, port-forward, watch, cp, proxy, debug,
/// stern follow) are deliberately not exposed: MCP tool
/// calls are single request/response, and a pseudo-terminal
/// or long-lived stream has no safe bounded form here.
fn expanded_tools(write: bool) -> Vec<Value> {
    let s = |desc: &str| json!({"type": "string", "description": desc});
    let b = |desc: &str| json!({"type": "boolean", "description": desc});
    let i = |desc: &str, max: u64| json!({"type": "integer", "minimum": 0, "maximum": max, "description": desc});
    let ns = s("namespace; omit for the startup/default namespace");
    let resource =
        s("resource type, alias, kind, or GVR (e.g. deployments, po, apps/v1/deployments)");
    let name = s("object name");
    let chart = s("chart reference: repo/name, oci:// URL, local path, or .tgz");
    let release = s("helm release name");
    let values = s("helm values as a YAML string");
    let set = json!({"type": "array", "items": {"type": "string"},
                     "description": "helm --set entries, each key=value"});
    let timeout = i("timeout in seconds", 3600);
    let tool = |name: &str, desc: &str, required: &[&str], props: Value| {
        json!({"name": name, "description": desc,
               "inputSchema": {"type": "object", "required": required, "properties": props}})
    };
    let mut tools = vec![
        tool(
            "api_resources",
            "kubectl api-resources as JSON: every resource type the cluster serves.",
            &[],
            json!({"api_group": s("only this API group"), "namespaced": b("only namespaced (true) or cluster-scoped (false)"),
                    "verbs": s("comma-separated verbs, e.g. list,get"), "categories": s("category, e.g. all")}),
        ),
        tool(
            "top",
            "kubectl top: CPU/memory usage for pods or nodes (metrics-server).",
            &["kind"],
            json!({"kind": {"type": "string", "enum": ["pods", "nodes"]}, "namespace": ns.clone(),
                    "all_namespaces": b("pods in all namespaces")}),
        ),
        tool(
            "explain",
            "kubectl explain: OpenAPI field documentation for a resource or field path.",
            &["resource"],
            json!({"resource": s("e.g. deployment, pod.spec.containers"), "recursive": b("print all fields recursively")}),
        ),
        tool(
            "auth_can_i",
            "kubectl auth can-i: check whether the current credentials may perform verb on resource. Returns allowed boolean.",
            &["verb", "resource"],
            json!({"verb": s("e.g. get, list, delete"), "resource": s("resource, optionally with subresource: pods/log"),
                    "subresource": s("e.g. log, status"), "namespace": ns.clone()}),
        ),
        tool(
            "auth_whoami",
            "kubectl auth whoami: identity the cluster sees for these credentials.",
            &[],
            json!({}),
        ),
        tool(
            "tree",
            "kubectl tree: ownership hierarchy under one object.",
            &["resource", "name"],
            json!({"resource": resource.clone(), "name": name.clone(), "namespace": ns.clone()}),
        ),
        tool(
            "capacity",
            "kube-capacity style node/pod resource requests, limits, and utilization as JSON.",
            &[],
            json!({"namespace": ns.clone(), "util": b("include utilization"), "pods": b("include per-pod rows")}),
        ),
        tool(
            "rollout_status",
            "kubectl rollout status for a workload.",
            &["resource", "name"],
            json!({"resource": resource.clone(), "name": name.clone(), "namespace": ns.clone()}),
        ),
        tool(
            "rollout_history",
            "kubectl rollout history for a workload.",
            &["resource", "name"],
            json!({"resource": resource.clone(), "name": name.clone(), "namespace": ns.clone()}),
        ),
        tool(
            "conform",
            "kubeconform-style offline schema validation of a YAML/JSON manifest string against bundled Kubernetes schemas.",
            &["manifest"],
            json!({"manifest": s("manifest YAML/JSON, may be multi-document"),
                    "ignore_missing_schemas": b("skip kinds without a bundled schema"),
                    "kubernetes_version": s("schema version, e.g. 1.32.0")}),
        ),
        tool(
            "helm_list",
            "helm list as JSON.",
            &[],
            json!({"namespace": ns.clone(), "all_namespaces": b("all namespaces"),
                    "all": b("include failed/uninstalled releases"), "filter": s("release name regex"),
                    "max": i("max releases", 10000)}),
        ),
        tool(
            "helm_status",
            "helm status as JSON.",
            &["release"],
            json!({"release": release.clone(), "namespace": ns.clone(), "revision": i("specific revision", 1000000)}),
        ),
        tool(
            "helm_history",
            "helm history as JSON.",
            &["release"],
            json!({"release": release.clone(), "namespace": ns.clone(), "max": i("max revisions", 10000)}),
        ),
        tool(
            "helm_template",
            "helm template: render a chart locally, returns parsed manifests (Secret values redacted by default).",
            &["chart"],
            json!({"chart": chart.clone(), "release": release.clone(), "namespace": ns.clone(),
                    "values_yaml": values.clone(), "set": set.clone(), "version": s("chart version"),
                    "include_crds": b("include CRDs")}),
        ),
        tool(
            "helm_lint",
            "helm lint a chart.",
            &["chart"],
            json!({"chart": chart.clone(), "values_yaml": values.clone(), "set": set.clone(),
                    "strict": b("fail on warnings")}),
        ),
        tool(
            "helm_search",
            "helm search repo as JSON.",
            &["keyword"],
            json!({"keyword": s("search keyword"), "versions": b("show all versions"),
                    "version": s("version constraint")}),
        ),
        tool(
            "krew_search",
            "krew search the plugin index.",
            &[],
            json!({"keyword": s("search keyword; omit to list all")}),
        ),
        tool(
            "krew_info",
            "krew info for one plugin.",
            &["plugin"],
            json!({"plugin": s("plugin name")}),
        ),
        tool(
            "krew_list",
            "krew list: installed kubectl plugins.",
            &[],
            json!({}),
        ),
    ];
    if write {
        let kv = |desc: &str| {
            json!({"type": "object", "description": desc,
                   "additionalProperties": {"type": ["string", "null"]}})
        };
        tools.extend([
            tool("apply", "kubectl apply a YAML/JSON manifest string (three-way / server-side).", &["manifest"],
                 json!({"manifest": s("manifest YAML/JSON, may be multi-document"), "namespace": ns.clone(),
                        "server_side": b("server-side apply"), "force": b("force conflicts / recreate on conflict"),
                        "dry_run": {"type": "string", "enum": ["client", "server"]},
                        "prune": b("prune previously-applied objects no longer in the manifest"),
                        "prune_selector": s("label selector scoping prune; omit to prune all")})),
            tool("patch", "kubectl patch one object.", &["resource", "name", "patch"],
                 json!({"resource": resource.clone(), "name": name.clone(), "namespace": ns.clone(),
                        "patch": {"description": "patch document (object, or array for json patch type)"},
                        "patch_type": {"type": "string", "enum": ["strategic", "merge", "json"]}})),
            tool("label", "kubectl label: set labels (null value removes a label).", &["resource", "name", "labels"],
                 json!({"resource": resource.clone(), "name": name.clone(), "namespace": ns.clone(),
                        "labels": kv("label key to value, or null to remove"),
                        "overwrite": b("overwrite existing labels")})),
            tool("annotate", "kubectl annotate: set annotations (null value removes one).", &["resource", "name", "annotations"],
                 json!({"resource": resource.clone(), "name": name.clone(), "namespace": ns.clone(),
                        "annotations": kv("annotation key to value, or null to remove"),
                        "overwrite": b("overwrite existing annotations")})),
            tool("rollout", "kubectl rollout restart/pause/resume/undo a workload.", &["action", "resource", "name"],
                 json!({"action": {"type": "string", "enum": ["restart", "pause", "resume", "undo"]},
                        "resource": resource.clone(), "name": name.clone(), "namespace": ns.clone(),
                        "to_revision": i("undo to this revision", 1000000)})),
            tool("cordon", "kubectl cordon a node (mark unschedulable).", &["node"],
                 json!({"node": s("node name")})),
            tool("uncordon", "kubectl uncordon a node.", &["node"],
                 json!({"node": s("node name")})),
            tool("drain", "kubectl drain a node: cordon and evict pods. Destructive to running workloads.", &["node"],
                 json!({"node": s("node name"), "ignore_daemonsets": b("ignore DaemonSet pods"),
                        "delete_emptydir_data": b("delete pods using emptyDir"),
                        "force": b("force deletion of unmanaged pods"),
                        "timeout_seconds": timeout.clone(), "grace_period": i("pod grace period seconds", 3600)})),
            tool("taint", "kubectl taint a node; entries are key=value:Effect or key:Effect- to remove.", &["node", "taints"],
                 json!({"node": s("node name"),
                        "taints": {"type": "array", "items": {"type": "string"}},
                        "overwrite": b("overwrite existing taints")})),
            tool("helm_install", "helm install a chart.", &["release", "chart"],
                 json!({"release": release.clone(), "chart": chart.clone(), "namespace": ns.clone(),
                        "create_namespace": b("create the namespace if missing"),
                        "values_yaml": values.clone(), "set": set.clone(), "version": s("chart version"),
                        "wait": b("wait for resources to be ready"), "atomic": b("roll back on failure"),
                        "dry_run": b("simulate only"), "timeout_seconds": timeout.clone()})),
            tool("helm_upgrade", "helm upgrade a release.", &["release", "chart"],
                 json!({"release": release.clone(), "chart": chart.clone(), "namespace": ns.clone(),
                        "install": b("install if the release does not exist"),
                        "reuse_values": b("reuse previous values"), "reset_values": b("reset to chart defaults"),
                        "values_yaml": values.clone(), "set": set.clone(), "version": s("chart version"),
                        "wait": b("wait for resources to be ready"), "atomic": b("roll back on failure"),
                        "dry_run": b("simulate only"), "timeout_seconds": timeout.clone()})),
            tool("helm_uninstall", "helm uninstall a release. Destructive.", &["release"],
                 json!({"release": release.clone(), "namespace": ns.clone(),
                        "keep_history": b("keep release history"), "wait": b("wait for deletion"),
                        "dry_run": b("simulate only"), "timeout_seconds": timeout.clone()})),
            tool("helm_rollback", "helm rollback a release to a previous revision.", &["release"],
                 json!({"release": release.clone(), "revision": i("revision; omit for previous", 1000000),
                        "namespace": ns.clone(), "wait": b("wait for resources to be ready"),
                        "timeout_seconds": timeout})),
        ]);
    }
    tools
}
