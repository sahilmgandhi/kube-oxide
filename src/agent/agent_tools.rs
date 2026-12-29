use super::*;

impl Agent {
    pub fn resolve_def(&self, resource: &str) -> Result<ResourceDef> {
        match resolve(resource, &self.aliases) {
            Some(Resolved::Resource(def)) => Ok(def),
            Some(Resolved::Dynamic(gvr)) => Ok(ResourceDef {
                kind: gvr.resource.clone(),
                namespaced: true,
                aliases: &[],
                gvr,
            }),
            // Bad resource names are caller error: MCP maps them
            // to -32602, not an isError tool result.
            Some(Resolved::Special(_)) => Err(invalid_params(format!(
                "{} is a special view; use pulse/sanitize instead",
                truncated(resource)
            ))),
            None => Err(invalid_params(format!(
                "unknown resource {:?}; try `resources` for the catalog or a full GVR like apps/v1/deployments",
                truncated(resource)
            ))),
        }
    }

    /// resolve_def plus API discovery for dynamic GVRs: a
    /// cluster-scoped CRD/built-in outside the registry must not
    /// be assumed namespaced (#124: namespaced path 404s).
    pub async fn resolve_def_discovered(&self, resource: &str) -> Result<ResourceDef> {
        let def = self.resolve_def(resource)?;
        let is_dynamic = matches!(resolve(resource, &self.aliases), Some(Resolved::Dynamic(_)));
        if !is_dynamic || self.demo {
            return Ok(def);
        }
        let Some(client) = &self.client else {
            return Ok(def);
        };
        match client.discover_resources_cached(true).await {
            Ok(discovered) => match discovered.into_iter().find(|r| r.gvr == def.gvr) {
                Some(found) => Ok(ResourceDef {
                    kind: found.kind,
                    namespaced: found.namespaced,
                    aliases: &[],
                    gvr: found.gvr,
                }),
                None => Err(invalid_params(format!(
                    "unknown resource {:?}: not served by this cluster; try `resources` for the catalog",
                    truncated(resource)
                ))),
            },
            // Discovery failure: keep the guess rather than
            // failing a possibly-valid namespaced CRD read.
            Err(_) => Ok(def),
        }
    }

    pub(crate) async fn list_objects(
        &self,
        def: &ResourceDef,
        namespace: Option<&str>,
    ) -> Result<Vec<Value>> {
        let ns = if def.namespaced { namespace } else { None };
        if self.demo {
            let mut items = demo::demo_objects(&def.gvr);
            if let Some(ns) = ns {
                items.retain(|o| obj_namespace(o) == ns);
            }
            return Ok(items);
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no cluster connection (use --demo or a kubeconfig)"))?;
        // No cluster-scope fallback on error: a namespaced list
        // that fails (RBAC, wrong scope for a CRD) must not
        // silently widen to all namespaces.
        client
            .list(&def.gvr, ns)
            .await
            .map_err(|e| anyhow::anyhow!("list {}: {e}", def.gvr.resource))
    }

    /// Catalog of known resources + aliases, for agent discovery.
    pub fn resources(&self) -> Value {
        let items: Vec<Value> = registry()
            .iter()
            .map(|def| {
                json!({
                    "resource": def.gvr.resource,
                    "group": def.gvr.group,
                    "version": def.gvr.version,
                    "kind": def.kind,
                    "namespaced": def.namespaced,
                    "aliases": def.aliases,
                })
            })
            .collect();
        json!({"resources": items, "count": items.len()})
    }

    pub async fn list(
        &self,
        resource: &str,
        namespace: Option<&str>,
        filter: Option<&str>,
        raw: bool,
    ) -> Result<Value> {
        validate_namespace(namespace)?;
        if let Some(filter) = filter {
            validate_filter(filter).map_err(invalid_params)?;
        }
        let def = self.resolve_def_discovered(resource).await?;
        // Cluster-scoped: a default namespace must not leak into
        // the request or the reported scope (#124).
        let namespace = if def.namespaced { namespace } else { None };
        let mut items = self.list_objects(&def, namespace).await?;
        if let Some(filter) = filter {
            items.retain(|o| matches_filter(o, filter));
        }
        let all_ns = namespace.is_none() && def.namespaced;
        let columns = columns_for(&def, all_ns);
        let now = now_secs();
        let rows: Vec<Value> = items
            .iter()
            .map(|obj| {
                // Event rows carry the free-text message, which
                // can embed a Secret manifest; redact before
                // extracting cells, like Agent::events.
                let cleaned;
                let obj = if def.gvr.resource == "events" && !self.show_secrets {
                    cleaned = {
                        let mut c = obj.clone();
                        clean_with_known(&mut c, false, Some("Event"));
                        c
                    };
                    &cleaned
                } else {
                    obj
                };
                let cells = row_for(&def, obj, all_ns, now);
                let mut map = serde_json::Map::new();
                for (col, cell) in columns.iter().zip(cells.iter()) {
                    map.insert(col.to_lowercase(), json!(cell));
                }
                let mut row = json!({
                    "namespace": obj_namespace(obj),
                    "name": obj_name(obj),
                    "columns": Value::Object(map),
                });
                if raw {
                    let mut object = obj.clone();
                    clean_with_known(&mut object, self.show_secrets, Some(&def.kind));
                    row["object"] = object;
                }
                row
            })
            .collect();
        Ok(json!({
            "resource": def.gvr.resource,
            "group": def.gvr.group,
            "version": def.gvr.version,
            "kind": def.kind,
            "namespace": namespace,
            "count": rows.len(),
            "column_order": columns,
            "items": rows,
        }))
    }

    /// Namespace for a single-object read: explicit, else the
    /// context default for namespaced kinds (the tool schema
    /// promises "omit for default namespace"; passing None to
    /// the client built a cluster-scoped object path).
    pub(crate) fn effective_ns(
        &self,
        def: &ResourceDef,
        namespace: Option<&str>,
    ) -> Option<String> {
        if !def.namespaced {
            return None;
        }
        Some(
            namespace
                .map(|s| s.to_string())
                .unwrap_or_else(|| match &self.client {
                    Some(client) if !client.default_namespace.is_empty() => {
                        client.default_namespace.clone()
                    }
                    _ => "default".to_string(),
                }),
        )
    }

    pub async fn get(&self, resource: &str, namespace: Option<&str>, name: &str) -> Result<Value> {
        validate_namespace(namespace)?;
        validate_name("name", name)?;
        let def = self.resolve_def_discovered(resource).await?;
        let namespace = self.effective_ns(&def, namespace);
        let namespace = namespace.as_deref();
        if self.demo {
            let items = self.list_objects(&def, namespace).await?;
            let found = items
                .into_iter()
                .find(|o| obj_name(o) == name)
                .ok_or_else(|| anyhow::anyhow!("{} {name} not found (demo)", def.gvr.resource))?;
            let mut found = found;
            clean_with_known(&mut found, self.show_secrets, Some(&def.kind));
            return Ok(found);
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no cluster connection"))?;
        let mut obj = client.get(&def.gvr, namespace, name).await?;
        clean_with_known(&mut obj, self.show_secrets, Some(&def.kind));
        Ok(obj)
    }

    pub async fn describe(
        &self,
        resource: &str,
        namespace: Option<&str>,
        name: &str,
    ) -> Result<Value> {
        let def = self.resolve_def_discovered(resource).await?;
        let obj = self.get(resource, namespace, name).await?;
        let namespace = self.effective_ns(&def, namespace);
        let namespace = namespace.as_deref();
        let lines = crate::describe::describe_lines(&def, &obj);
        // Related events, like kubectl describe.
        let mut events = Vec::new();
        if !self.demo
            && let Some(client) = &self.client
        {
            let gvr = Gvr::new("", "v1", "events");
            let selector = format!("involvedObject.name={name}");
            if let Ok(found) = client.list_field_selector(&gvr, namespace, &selector).await {
                events = found
                    .iter()
                    .map(|e| {
                        let mut e = e.clone();
                        clean_with_known(&mut e, self.show_secrets, Some("Event"));
                        e
                    })
                    .collect();
            }
        }
        Ok(json!({
            "resource": def.gvr.resource,
            "namespace": obj_namespace(&obj),
            "name": obj_name(&obj),
            "describe": lines.join("\n"),
            "events": events,
            "object": obj,
        }))
    }

    pub async fn logs(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail: u32,
        previous: bool,
        since_seconds: Option<u64>,
    ) -> Result<Value> {
        validate_name("namespace", namespace)?;
        validate_name("pod", pod)?;
        if let Some(container) = container {
            validate_name("container", container)?;
        }
        // Bound the response an agent can pull into context/memory.
        if tail > 100_000 {
            return Err(invalid_params(format!(
                "argument \"tail\" must be <= 100000, got {tail}"
            )));
        }
        if since_seconds.is_some_and(|v| v > 31_536_000) {
            return Err(invalid_params(
                "argument \"since_seconds\" must be <= 31536000".into(),
            ));
        }
        let text = if self.demo {
            demo::demo_logs(pod)
        } else {
            let client = self
                .client
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no cluster connection"))?;
            client
                .pod_logs(
                    namespace,
                    pod,
                    container,
                    Some(tail),
                    previous,
                    since_seconds,
                )
                .await?
        };
        // Cap per-line length like the TUI log view.
        let lines: Vec<String> = text
            .lines()
            .map(|line| {
                if line.len() > 64 * 1024 {
                    let mut end = 64 * 1024;
                    while !line.is_char_boundary(end) {
                        end -= 1;
                    }
                    line[..end].to_string()
                } else {
                    line.to_string()
                }
            })
            .collect();
        Ok(json!({
            "namespace": namespace,
            "pod": pod,
            "container": container,
            "line_count": lines.len(),
            "lines": lines,
        }))
    }

    pub async fn events(&self, namespace: Option<&str>, warnings_only: bool) -> Result<Value> {
        validate_namespace(namespace)?;
        let def = self.resolve_def("events")?;
        let mut items = if warnings_only && !self.demo {
            // type=Warning to the apiserver, not list-all.
            match &self.client {
                Some(client) => client
                    .list_field_selector(&def.gvr, namespace, "type=Warning")
                    .await
                    .map_err(|e| anyhow::anyhow!("list events: {e}"))?,
                None => self.list_objects(&def, namespace).await?,
            }
        } else {
            self.list_objects(&def, namespace).await?
        };
        if warnings_only {
            items.retain(|e| {
                crate::types::Event::parse(e).and_then(|ev| ev.type_) == Some("Warning")
            });
        }
        let rows: Vec<Value> = items
            .iter()
            .map(|e| {
                // Event messages are cluster-controlled free text
                // and can embed a whole Secret manifest; run the
                // same redaction as describe before extracting
                // fields (#110).
                let mut cleaned = e.clone();
                clean_with_known(&mut cleaned, self.show_secrets, Some("Event"));
                let e = &cleaned;
                let event = crate::types::Event::parse(e).unwrap_or_default();
                json!({
                    "namespace": obj_namespace(e),
                    "type": event.type_,
                    "reason": event.reason,
                    "message": event_message(e),
                    "object": event_object(e).1,
                    "object_kind": event_object(e).0,
                    "count": event_count(e),
                    "last_seen": event_last_seen(e),
                })
            })
            .collect();
        Ok(json!({"count": rows.len(), "events": rows}))
    }

    pub async fn pulse(&self, namespace: Option<&str>) -> Result<Value> {
        validate_namespace(namespace)?;
        let count = |resource: &str, ns: Option<&str>| {
            let resource = resource.to_string();
            let ns = ns.map(|s| s.to_string());
            async move {
                match self.resolve_def(&resource) {
                    Ok(def) => {
                        let scope = if def.namespaced { ns.as_deref() } else { None };
                        match &self.client {
                            Some(c) if !self.demo => c.count(&def.gvr, scope).await.unwrap_or(0),
                            _ => self
                                .list_objects(&def, ns.as_deref())
                                .await
                                .map(|v| v.len())
                                .unwrap_or(0),
                        }
                    }
                    Err(_) => 0,
                }
            }
        };
        let pods_def = self.resolve_def("pods")?;
        let pods = self.list_objects(&pods_def, namespace).await?;
        // Running phase alone counts CrashLoopBackOff (0/1 ready) pods;
        // require all containers ready (or no statuses yet but Running).
        let running = pods
            .iter()
            .filter(|p| {
                let pod = crate::types::Pod::parse(p);
                if pod.status.phase != Some("Running") {
                    return false;
                }
                let statuses = &pod.status.container_statuses;
                statuses.is_empty() || statuses.iter().all(|s| s.ready)
            })
            .count();
        let warnings = self.events(namespace, true).await?["count"]
            .as_u64()
            .unwrap_or(0);
        Ok(json!({
            "namespace": namespace,
            "pods": {"running": running, "total": pods.len()},
            "nodes": count("nodes", None).await,
            "namespaces": count("namespaces", None).await,
            "deployments": count("deployments", namespace).await,
            "services": count("services", namespace).await,
            "warning_events": warnings,
        }))
    }

    /// Popeye-style findings as structured data. Same rule set
    /// and thresholds as TUI `:popeye` (crate::app::sanitize)
    /// over the same resources (#124).
    pub async fn sanitize(&self, namespace: Option<&str>) -> Result<Value> {
        validate_namespace(namespace)?;
        let mut findings = Vec::new();
        for resource in [
            "pods",
            "services",
            "deployments",
            "statefulsets",
            "namespaces",
        ] {
            let def = self.resolve_def(resource)?;
            let scope = if def.namespaced { namespace } else { None };
            let objects = self.list_objects(&def, scope).await?;
            for issue in crate::app::sanitize(&def, &objects) {
                // [level, namespace, name, issue]
                let (level, ns, name, text) = (
                    issue.first().cloned().unwrap_or_default(),
                    issue.get(1).cloned().unwrap_or_default(),
                    issue.get(2).cloned().unwrap_or_default(),
                    issue.get(3).cloned().unwrap_or_default(),
                );
                findings.push(json!({
                    "resource": resource,
                    "namespace": ns,
                    "name": name,
                    "pod": if resource == "pods" { json!(name) } else { Value::Null },
                    "container": Value::Null,
                    "issue": text,
                    "severity": level.to_lowercase(),
                    "level": level,
                }));
            }
        }
        findings.sort_by(|a, b| {
            let rank = |v: &Value| match v["level"].as_str() {
                Some("WARN") => 0,
                Some("INFO") => 1,
                _ => 2,
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.to_string().cmp(&b.to_string()))
        });
        Ok(json!({"count": findings.len(), "findings": findings}))
    }

    pub(crate) fn require_write(&self) -> Result<()> {
        if !self.readonly && self.write {
            Ok(())
        } else {
            bail!("read-only: mutating tools need --write (CLI) or `mcp --write`")
        }
    }

    pub async fn scale(
        &self,
        resource: &str,
        namespace: &str,
        name: &str,
        replicas: u64,
    ) -> Result<Value> {
        self.require_write()?;
        validate_name("namespace", namespace)?;
        validate_name("name", name)?;
        if replicas > i32::MAX as u64 {
            return Err(invalid_params(format!(
                "argument \"replicas\" must fit in i32, got {replicas}"
            )));
        }
        let def = self.resolve_def_discovered(resource).await?;
        // Merge-patching spec.replicas into arbitrary kinds (a
        // Secret, a CR) is not scaling; only real workloads.
        if !matches!(
            def.gvr.resource.as_str(),
            "deployments" | "statefulsets" | "replicasets"
        ) {
            return Err(invalid_params(format!(
                "scale works on deployments/statefulsets/replicasets, not {}",
                def.gvr.resource
            )));
        }
        if self.demo {
            return Ok(json!({"scaled": name, "replicas": replicas, "demo": true}));
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no cluster connection"))?;
        let patch = json!({"spec": {"replicas": replicas}});
        client
            .merge_patch(&def.gvr, Some(namespace), name, patch)
            .await?;
        Ok(json!({"scaled": name, "namespace": namespace, "replicas": replicas}))
    }

    pub async fn restart(&self, resource: &str, namespace: &str, name: &str) -> Result<Value> {
        self.require_write()?;
        validate_name("namespace", namespace)?;
        validate_name("name", name)?;
        let def = self.resolve_def_discovered(resource).await?;
        if !matches!(
            def.gvr.resource.as_str(),
            "deployments" | "statefulsets" | "daemonsets"
        ) {
            return Err(invalid_params(format!(
                "restart works on deployments/statefulsets/daemonsets, not {}",
                def.gvr.resource
            )));
        }
        if self.demo {
            return Ok(json!({"restarted": name, "demo": true}));
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no cluster connection"))?;
        let patch = json!({
            "spec": {"template": {"metadata": {"annotations": {
                "kubectl.kubernetes.io/restartedAt": now_secs().to_string()
            }}}}
        });
        client
            .merge_patch(&def.gvr, Some(namespace), name, patch)
            .await?;
        Ok(json!({"restarted": name, "namespace": namespace}))
    }

    pub async fn delete(
        &self,
        resource: &str,
        namespace: Option<&str>,
        name: &str,
    ) -> Result<Value> {
        self.require_write()?;
        validate_namespace(namespace)?;
        validate_name("name", name)?;
        let def = self.resolve_def_discovered(resource).await?;
        // A namespaced delete without a namespace would build a
        // cluster-scoped/collection path; require it explicitly.
        if def.namespaced && namespace.is_none() {
            return Err(invalid_params(format!(
                "namespace is required to delete a namespaced {}",
                def.gvr.resource
            )));
        }
        if self.demo {
            return Ok(json!({"deleted": name, "demo": true}));
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no cluster connection"))?;
        let ns = if def.namespaced { namespace } else { None };
        client.delete(&def.gvr, ns, name).await?;
        Ok(json!({"deleted": name, "namespace": namespace}))
    }
}
