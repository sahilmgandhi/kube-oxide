use super::*;

impl Agent {
    /// Dispatch one MCP tool call.
    pub async fn call_tool(&self, name: &str, args: &Value) -> Result<Value> {
        if !args.is_object() {
            return Err(invalid_params(format!(
                "arguments must be an object, got {}",
                value_kind(args)
            )));
        }
        Self::call_tool_validate(name, args)?;
        // Validation above has rejected null/wrong-typed values,
        // so the typed projection reads exactly what was checked.
        let typed = crate::types::AgentToolArgs::parse(args);
        let s = |key: &str| match key {
            "resource" => typed.resource,
            "namespace" => typed.namespace,
            "name" => typed.name,
            "filter" => typed.filter,
            "pod" => typed.pod,
            "container" => typed.container,
            _ => None,
        };
        let _req = |key: &str| -> Result<&str> {
            s(key).ok_or_else(|| invalid_params(format!("missing required argument {key:?}")))
        };
        // Names/namespaces are shape-checked downstream; the
        // resource string and filter reach resolution/regex
        // compilation, so bound them here.
        if let Some(resource) = s("resource")
            && (resource.trim().is_empty()
                || resource.len() > 253
                || resource
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control()))
        {
            return Err(invalid_params(format!(
                "invalid resource {:?}",
                truncated(resource)
            )));
        }
        if let Some(filter) = s("filter")
            && filter.len() > 4096
        {
            return Err(invalid_params(
                "argument \"filter\" must be at most 4096 bytes".into(),
            ));
        }
        if let Some(value) = self.call_tool_a(name, args).await? {
            return Ok(value);
        }
        if let Some(value) = self.call_tool_b(name, args).await? {
            return Ok(value);
        }
        Err(invalid_params(format!(
            "unknown tool {:?}",
            truncated(name)
        )))
    }

    fn call_tool_validate(name: &str, args: &Value) -> Result<()> {
        // Reject arguments the tool does not advertise instead of
        // silently ignoring them (e.g. show_secrets smuggled onto
        // describe/logs, or a typo'd namespace that would widen
        // the scope to all namespaces).
        let allowed: &[&str] = match name {
            "resources" => &[],
            "list" => &["resource", "namespace", "filter", "raw", "show_secrets"],
            "get" => &["resource", "namespace", "name", "show_secrets"],
            "describe" => &["resource", "namespace", "name"],
            "logs" => &[
                "namespace",
                "pod",
                "container",
                "tail",
                "previous",
                "since_seconds",
            ],
            "events" => &["namespace", "warnings_only"],
            "pulse" | "sanitize" => &["namespace"],
            "scale" => &["resource", "namespace", "name", "replicas"],
            "restart" => &["resource", "namespace", "name"],
            "delete" => &["resource", "namespace", "name"],
            other => {
                return Err(invalid_params(format!(
                    "unknown tool {:?}",
                    truncated(other)
                )));
            }
        };
        if let Some(map) = args.as_object() {
            for (key, value) in map {
                if !allowed.contains(&key.as_str()) {
                    return Err(invalid_params(format!(
                        "unknown argument {:?} for tool {name:?}",
                        truncated(key)
                    )));
                }
                // The schemas have no nullable arguments: an
                // explicit null is a type error, not "omitted"
                // (a null namespace silently widening scope is
                // exactly the typo class rejected above).
                if value.is_null() {
                    return Err(invalid_params(format!("argument {key:?} must not be null")));
                }
            }
        }
        // Wrong-typed optional arguments are invalid params, not
        // silently ignored (#52).
        for key in [
            "resource",
            "name",
            "namespace",
            "filter",
            "pod",
            "container",
        ] {
            if let Some(v) = args.get(key)
                && !v.is_string()
            {
                return Err(invalid_params(format!(
                    "argument {key:?} must be a string, got {}",
                    value_kind(v)
                )));
            }
        }
        for key in ["raw", "previous", "warnings_only", "show_secrets"] {
            if let Some(v) = args.get(key)
                && !v.is_boolean()
            {
                return Err(invalid_params(format!(
                    "argument {key:?} must be a boolean, got {}",
                    value_kind(v)
                )));
            }
        }
        for key in ["tail", "since_seconds", "replicas"] {
            if let Some(v) = args.get(key)
                && v.as_u64().is_none()
            {
                return Err(invalid_params(format!(
                    "argument {key:?} must be a non-negative integer, got {}",
                    value_kind(v)
                )));
            }
        }
        Ok(())
    }

    async fn call_tool_a(&self, name: &str, args: &Value) -> Result<Option<Value>> {
        let typed = crate::types::AgentToolArgs::parse(args);
        let s = |key: &str| match key {
            "resource" => typed.resource,
            "namespace" => typed.namespace,
            "name" => typed.name,
            "filter" => typed.filter,
            "pod" => typed.pod,
            "container" => typed.container,
            _ => None,
        };
        let req = |key: &str| -> Result<&str> {
            s(key).ok_or_else(|| invalid_params(format!("missing required argument {key:?}")))
        };
        let result = match name {
            "resources" => Ok(self.resources()),
            "list" => {
                self.list(
                    req("resource")?,
                    s("namespace").or(self.default_namespace.as_deref()),
                    s("filter"),
                    typed.raw.unwrap_or(false),
                )
                .await
            }
            "get" => {
                self.get(req("resource")?, s("namespace"), req("name")?)
                    .await
            }
            "describe" => {
                self.describe(req("resource")?, s("namespace"), req("name")?)
                    .await
            }
            "logs" => {
                self.logs(
                    req("namespace")?,
                    req("pod")?,
                    s("container"),
                    match typed.tail {
                        None => 200,
                        Some(v) => u32::try_from(v).map_err(|_| {
                            invalid_params(format!("argument \"tail\" must fit in u32, got {v}"))
                        })?,
                    },
                    typed.previous.unwrap_or(false),
                    typed.since_seconds,
                )
                .await
            }
            "events" => {
                self.events(
                    s("namespace").or(self.default_namespace.as_deref()),
                    typed.warnings_only.unwrap_or(false),
                )
                .await
            }
            "pulse" => {
                self.pulse(s("namespace").or(self.default_namespace.as_deref()))
                    .await
            }
            "sanitize" => {
                self.sanitize(s("namespace").or(self.default_namespace.as_deref()))
                    .await
            }
            "scale" => {
                self.scale(
                    req("resource")?,
                    req("namespace")?,
                    req("name")?,
                    match &typed.replicas {
                        None | Some(Value::Null) => {
                            return Err(invalid_params(
                                "missing required argument \"replicas\"".into(),
                            ));
                        }
                        Some(v) => v.as_u64().ok_or_else(|| {
                            invalid_params(format!(
                                "argument \"replicas\" must be a non-negative integer, got {}",
                                value_kind(v)
                            ))
                        })?,
                    },
                )
                .await
            }
            "restart" => {
                self.restart(req("resource")?, req("namespace")?, req("name")?)
                    .await
            }
            "delete" => {
                self.delete(req("resource")?, s("namespace"), req("name")?)
                    .await
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    async fn call_tool_b(&self, name: &str, args: &Value) -> Result<Option<Value>> {
        let typed = crate::types::AgentToolArgs::parse(args);
        let s = |key: &str| match key {
            "resource" => typed.resource,
            "namespace" => typed.namespace,
            "name" => typed.name,
            "filter" => typed.filter,
            "pod" => typed.pod,
            "container" => typed.container,
            _ => None,
        };
        let _req = |key: &str| -> Result<&str> {
            s(key).ok_or_else(|| invalid_params(format!("missing required argument {key:?}")))
        };
        let result = Err(invalid_params(format!(
            "unknown tool {:?}",
            truncated(name)
        )));
        Ok(Some(result?))
    }
}
