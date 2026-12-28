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
