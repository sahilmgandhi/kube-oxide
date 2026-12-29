use super::*;

// Expanded MCP tools all run in-process: value-returning
// cores on the connected client / local index where they
// exist, and captured-output CLI cores (apply, drain, helm
// install/upgrade/uninstall/rollback via GlobalOpts::emit)
// for the rest. No cold subprocess per call. Arguments are
// built only from validated fields below; there is no shell
// and no free-form argv passthrough, so a tool call cannot
// smuggle extra flags.

const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 180;

/// Strip ANSI SGR sequences (tree color) for MCP text.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI ... final byte @-~
            let mut peek = chars.clone();
            if peek.next() == Some('[') {
                chars = peek;
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn bad(msg: String) -> anyhow::Error {
    invalid_params(msg)
}

/// Positional/flag value that must be one token and must not
/// be parseable as a flag.
fn token(args: &Value, key: &str, required: bool) -> Result<Option<String>> {
    let Some(v) = args.get(key) else {
        if required {
            return Err(bad(format!("missing required argument {key:?}")));
        }
        return Ok(None);
    };
    let s = v
        .as_str()
        .ok_or_else(|| bad(format!("argument {key:?} must be a string")))?;
    if s.is_empty()
        || s.len() > 1024
        || s.starts_with('-')
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(bad(format!("invalid argument {key:?}: {:?}", truncated(s))));
    }
    Ok(Some(s.to_string()))
}

fn req_token(args: &Value, key: &str) -> Result<String> {
    Ok(token(args, key, true)?.unwrap())
}

/// Object/node/release name: token shape plus the same
/// name validation the original tools apply. Without it a
/// name like `x,metadata.namespace=kube-system` injects
/// extra field-selector terms (rollout_status), and
/// `../secrets/x` reaches paths/selectors as-is.
fn req_name(args: &Value, key: &str) -> Result<String> {
    let name = req_token(args, key)?;
    validate_name(key, &name)?;
    Ok(name)
}

/// Optional `--timeout=<n>s` argv entry; returns the seconds
/// (0 when omitted) for the captured-run deadline.
fn timeout_arg(args: &Value, argv: &mut Vec<String>) -> Result<u64> {
    let timeout = flag_u64(args, "timeout_seconds", 3600)?.unwrap_or(0);
    if timeout > 0 {
        argv.push(format!("--timeout={timeout}s"));
    }
    Ok(timeout)
}

fn flag_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn flag_u64(args: &Value, key: &str, max: u64) -> Result<Option<u64>> {
    match args.get(key) {
        None => Ok(None),
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| bad(format!("argument {key:?} must be a non-negative integer")))?;
            if n > max {
                return Err(bad(format!("argument {key:?} must be <= {max}")));
            }
            Ok(Some(n))
        }
    }
}

fn manifest(args: &Value, key: &str) -> Result<String> {
    let s = args
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| bad(format!("missing required argument {key:?}")))?;
    if s.trim().is_empty() || s.len() > MAX_MANIFEST_BYTES {
        return Err(bad(format!(
            "argument {key:?} must be 1..={MAX_MANIFEST_BYTES} bytes"
        )));
    }
    Ok(s.to_string())
}

fn set_entries(args: &Value) -> Result<Vec<String>> {
    let Some(v) = args.get("set") else {
        return Ok(Vec::new());
    };
    let items = v
        .as_array()
        .ok_or_else(|| bad("argument \"set\" must be an array of strings".into()))?;
    if items.len() > 100 {
        return Err(bad("argument \"set\" allows at most 100 entries".into()));
    }
    let mut out = Vec::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| bad("argument \"set\" entries must be strings".into()))?;
        if s.len() > 4096 || s.starts_with('-') || !s.contains('=') || s.contains('\0') {
            return Err(bad(format!(
                "invalid \"set\" entry {:?} (want key=value)",
                truncated(s)
            )));
        }
        out.push(s.to_string());
    }
    Ok(out)
}

/// label/annotation map: string value sets, null removes.
fn kv_entries(args: &Value, key: &str) -> Result<Vec<String>> {
    let map = args
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| bad(format!("missing required argument {key:?} (object)")))?;
    if map.is_empty() || map.len() > 100 {
        return Err(bad(format!("argument {key:?} must have 1..=100 entries")));
    }
    let mut out = Vec::new();
    for (k, v) in map {
        if k.is_empty()
            || k.len() > 317
            || k.starts_with('-')
            || k.chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '=')
        {
            return Err(bad(format!("invalid {key} key {:?}", truncated(k))));
        }
        match v {
            Value::Null => out.push(format!("{k}-")),
            Value::String(s) if s.len() <= 1024 && !s.contains('\0') => {
                out.push(format!("{k}={s}"))
            }
            _ => return Err(bad(format!("{key}[{k:?}] must be a string or null"))),
        }
    }
    Ok(out)
}

impl Agent {
    fn ns_arg(&self, args: &Value, argv: &mut Vec<String>) -> Result<()> {
        let ns = token(args, "namespace", false)?.or_else(|| self.default_namespace.clone());
        if let Some(ns) = ns {
            validate_name("namespace", &ns)?;
            argv.push("-n".into());
            argv.push(ns);
        }
        Ok(())
    }

    fn global_args(&self, argv: &mut Vec<String>) {
        for (flag, value) in [
            ("--kubeconfig", &self.kubeconfig),
            ("--context", &self.context),
            ("--cluster", &self.cluster),
            ("--user", &self.user),
        ] {
            if let Some(value) = value {
                argv.push(flag.into());
                argv.push(value.clone());
            }
        }
    }

    /// In-process tools reuse the already-connected client
    /// instead of spawning a cold subprocess (re-auth +
    /// discovery per call).
    fn cluster_client(&self) -> Result<&KubeClient> {
        if self.demo {
            bail!("not available in --demo mode (needs a real cluster)");
        }
        self.client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no cluster connection (use --demo or a kubeconfig)"))
    }

    fn ns_value(&self, args: &Value) -> Result<Option<String>> {
        let ns = token(args, "namespace", false)?.or_else(|| self.default_namespace.clone());
        if let Some(ns) = &ns {
            validate_name("namespace", ns)?;
        }
        Ok(ns)
    }

    /// Result envelope for an in-process tool, with the
    /// same Secret redaction on structured output.
    fn in_process(&self, output: Value) -> Value {
        self.in_process_kind(output, None)
    }

    fn in_process_kind(&self, mut output: Value, kind: Option<&str>) -> Value {
        clean_with_known(&mut output, self.show_secrets, kind);
        json!({"exit_code": 0, "stderr": "", "output": output})
    }

    /// Namespace for a resolved def: namespaced resources
    /// default to the agent/context namespace (like the CLI
    /// scope_ns the delegated form used), cluster-scoped get
    /// none even if the caller passed one.
    fn ns_for(
        &self,
        client: &KubeClient,
        def: &crate::resource::ResourceDef,
        args: &Value,
    ) -> Result<Option<String>> {
        if !def.namespaced {
            return Ok(None);
        }
        Ok(Some(
            self.ns_value(args)?
                .unwrap_or_else(|| client.default_namespace.clone()),
        ))
    }

    /// Text result envelope for an in-process tool.
    fn text_result(&self, text: String) -> Value {
        json!({"exit_code": 0, "stderr": "",
               "stdout": self.redact_text(text.trim_end().to_string())})
    }

    /// Write result: structured patched object (redacted)
    /// plus the kubectl result line as stdout.
    fn write_result(&self, kind: &str, name: &str, verb: &str, output: Value) -> Value {
        // Known kind: a patch response that omits kind (some
        // aggregated APIs) must still redact Secret data.
        let mut result = self.in_process_kind(output, Some(kind));
        result["stdout"] = json!(format!("{}/{name} {verb}", kind.to_lowercase()));
        result
    }

    fn redact_text(&self, text: String) -> String {
        if self.show_secrets || text.is_empty() {
            return text;
        }
        // clean_inner on a bare string is a no-op; delegated
        // CLI stderr / non-JSON stdout can embed a whole
        // Secret manifest (helm template fallback, kubectl
        // errors), so check the text itself.
        if embeds_secret_manifest(&text) {
            return "<redacted embedded Secret>".to_string();
        }
        text
    }

    /// Captured-output in-process run for apply/drain/helm
    /// writes: same validated argv + CLI cores, but `emit`
    /// captures stdout (the MCP channel) instead of a cold
    /// subprocess. The cores still connect(opts) themselves,
    /// so exec-plugin auth re-runs; no binary cold start.
    async fn run_captured(
        &self,
        tool: crate::cli_shared::CliTool,
        mut argv: Vec<String>,
        stdin_manifest: Option<String>,
        cluster: bool,
        timeout_secs: u64,
    ) -> Result<Value> {
        if cluster && self.demo {
            bail!("not available in --demo mode (needs a real cluster)");
        }
        let mut globals = Vec::new();
        self.global_args(&mut globals);
        globals.append(&mut argv);
        let prepared = crate::cli_shared::prepare(tool, globals)
            .map_err(|code| anyhow::anyhow!("argument parse failed (exit {code})"))?;
        let mut opts = prepared.opts;
        let sink = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        opts.capture = Some(sink.clone());
        opts.stdin_manifest = stdin_manifest;
        let fut = async {
            match tool {
                crate::cli_shared::CliTool::Helm => crate::helm::cli::cmd_helm(&opts).await,
                crate::cli_shared::CliTool::Kubectl => match prepared.command.as_str() {
                    "apply" => crate::kubectl::cmd_apply(&opts).await,
                    "drain" => crate::kubectl::cmd_drain(&opts).await,
                    other => bail!("run_captured: unsupported kubectl command {other}"),
                },
                crate::cli_shared::CliTool::Krew => {
                    bail!("run_captured: krew not supported")
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), fut)
            .await
            .map_err(|_| anyhow::anyhow!("timed out after {timeout_secs}s"))??;
        let text = sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Ok(self.text_result(text))
    }

    /// Helm values_yaml goes through a private temp file
    /// (helm -f has no stdin form); removed on drop.
    fn values_file(&self, args: &Value) -> Result<Option<(crate::fsutil::TempDir, String)>> {
        let Some(values) = args.get("values_yaml") else {
            return Ok(None);
        };
        let values = values
            .as_str()
            .ok_or_else(|| bad("argument \"values_yaml\" must be a string".into()))?;
        if values.len() > MAX_MANIFEST_BYTES {
            return Err(bad("argument \"values_yaml\" too large".into()));
        }
        let dir = crate::fsutil::private_temp_dir("kube-oxide-mcp-values")?;
        let path = dir.path().join("values.yaml");
        crate::fsutil::write_private_file(&path, values.as_bytes())?;
        Ok(Some((dir, path.to_string_lossy().into_owned())))
    }

    fn helm_chart_args(
        &self,
        args: &Value,
        argv: &mut Vec<String>,
    ) -> Result<Option<crate::fsutil::TempDir>> {
        let mut keep = None;
        if let Some((dir, path)) = self.values_file(args)? {
            argv.push("-f".into());
            argv.push(path);
            keep = Some(dir);
        }
        for entry in set_entries(args)? {
            argv.push("--set".into());
            argv.push(entry);
        }
        if let Some(version) = token(args, "version", false)? {
            argv.push("--version".into());
            argv.push(version);
        }
        Ok(keep)
    }

    pub(crate) async fn call_expanded(&self, name: &str, args: &Value) -> Result<Option<Value>> {
        let result = match name {
            // ---- kubectl reads ----
            "api_resources" => {
                let client = self.cluster_client()?;
                let discovered = client.discover_resources().await?;
                let split = |v: Option<String>| {
                    v.map(|v| v.split(',').map(str::to_string).collect())
                        .unwrap_or_default()
                };
                let api_args = crate::kubectl::typed::ApiResourcesArgs {
                    api_group: token(args, "api_group", false)?,
                    namespaced: args.get("namespaced").and_then(Value::as_bool),
                    verbs: split(token(args, "verbs", false)?),
                    categories: split(token(args, "categories", false)?),
                    ..Default::default()
                };
                Ok(self.in_process(crate::kubectl::api_resources_value(
                    &discovered,
                    &api_args,
                    None,
                )))
            }
            "top" => {
                let kind = req_token(args, "kind")?;
                if kind != "pods" && kind != "nodes" {
                    return Err(bad("argument \"kind\" must be \"pods\" or \"nodes\"".into()));
                }
                let client = self.cluster_client()?;
                let ns = if flag_bool(args, "all_namespaces") || kind == "nodes" {
                    None
                } else {
                    Some(
                        self.ns_value(args)?
                            .unwrap_or_else(|| client.default_namespace.clone()),
                    )
                };
                let metrics = client.metrics_result(&kind, ns.as_deref()).await?;
                let mut items: Vec<Value> = metrics
                    .iter()
                    .map(|(key, (cpu, mem))| {
                        let (ns, name) = key.split_once('/').unwrap_or(("", key));
                        json!({"namespace": ns, "name": name, "cpu": cpu, "memory": mem})
                    })
                    .collect();
                items.sort_by(|a, b| {
                    (a["namespace"].as_str(), a["name"].as_str())
                        .cmp(&(b["namespace"].as_str(), b["name"].as_str()))
                });
                Ok(self.in_process(json!(items)))
            }
            "explain" => {
                let client = self.cluster_client()?;
                let text = crate::kubectl::explain_text(
                    client,
                    &req_token(args, "resource")?,
                    flag_bool(args, "recursive"),
                    None,
                )
                .await?;
                Ok(self.text_result(text))
            }
            "auth_can_i" => {
                let client = self.cluster_client()?;
                let verb = req_token(args, "verb")?;
                let resource = req_token(args, "resource")?;
                let ns = self.ns_value(args)?.unwrap_or_default();
                // resource may be pods, pods/log, or
                // deployments.apps (kubectl auth can-i forms).
                let (base, sub) = match resource.split_once('/') {
                    Some((b, sub)) => (b.to_string(), Some(sub.to_string())),
                    None => (resource.clone(), None),
                };
                let def = crate::kubectl::resolve_def(client, &base).await?;
                let resource = match sub {
                    Some(sub) => format!("{}/{sub}", def.gvr.resource),
                    None => def.gvr.resource.clone(),
                };
                let allowed = client.can_i(&verb, &def.gvr.group, &resource, &ns).await?;
                let mut result = self.in_process(json!({"allowed": allowed}));
                result["allowed"] = json!(allowed);
                result["exit_code"] = json!(if allowed { 0 } else { 1 });
                result["stdout"] = json!(if allowed { "yes" } else { "no" });
                Ok(result)
            }
            "auth_whoami" => {
                let client = self.cluster_client()?;
                let resp = client
                    .raw_request(
                        "POST",
                        "/apis/authentication.k8s.io/v1/selfsubjectreviews",
                        Some(json!({
                            "apiVersion": "authentication.k8s.io/v1",
                            "kind": "SelfSubjectReview"
                        })),
                    )
                    .await?;
                Ok(self.in_process(resp))
            }
            "tree" => {
                let client = self.cluster_client()?;
                let def =
                    crate::kubectl::resolve_def(client, &req_token(args, "resource")?).await?;
                let ns = self.ns_for(client, &def, args)?;
                let text = crate::kubectl::tree_text(
                    client,
                    &def,
                    ns.as_deref(),
                    &req_name(args, "name")?,
                )
                .await?;
                // Delegated form ran with NO_COLOR=1.
                Ok(self.text_result(strip_ansi(&text)))
            }
            "capacity" => {
                let client = self.cluster_client()?;
                let ns = self
                    .ns_value(args)?
                    .unwrap_or_else(|| client.default_namespace.clone());
                let (_rows, json_rows, _pods, _totals) =
                    crate::kubectl::capacity_rows(client, Some(&ns), flag_bool(args, "util"))
                        .await?;
                Ok(self.in_process(json!(json_rows)))
            }
            "rollout_status" => {
                let client = self.cluster_client()?;
                let def =
                    crate::kubectl::resolve_def(client, &req_token(args, "resource")?).await?;
                let name = req_name(args, "name")?;
                let ns = self.ns_for(client, &def, args)?;
                let timeout = flag_u64(args, "timeout_seconds", 3600)?.unwrap_or(30);
                let deadline =
                    std::time::Instant::now().checked_add(std::time::Duration::from_secs(timeout));
                let field = format!("metadata.name={name}");
                let kind = def.kind.clone();
                let mut seen = false;
                let mut status_err: Option<String> = None;
                let mut waiting: Option<String> = None;
                let met = client
                    .watch_until(
                        &def.gvr,
                        ns.as_deref(),
                        None,
                        Some(&field),
                        deadline,
                        |items| match items.first() {
                            None => seen,
                            Some(obj) => {
                                seen = true;
                                if let Some(err) = crate::kubectl::rollout_status_error(&kind, obj)
                                {
                                    status_err = Some(err);
                                    return true;
                                }
                                match crate::kubectl::rollout_waiting_reason(&kind, obj) {
                                    None => true,
                                    Some(reason) => {
                                        waiting = Some(reason);
                                        false
                                    }
                                }
                            }
                        },
                    )
                    .await?;
                if let Some(err) = status_err {
                    bail!("{err}");
                }
                if !seen {
                    bail!("error: {}/{name} not found", def.kind.to_lowercase());
                }
                if !met {
                    let reason = waiting.unwrap_or_default();
                    bail!(
                        "error: timed out waiting for the condition: Waiting for {}/{name} rollout to finish: {reason}",
                        def.kind.to_lowercase()
                    );
                }
                Ok(self.text_result(format!(
                    "{}/{name} successfully rolled out",
                    def.kind.to_lowercase()
                )))
            }
            "rollout_history" => {
                let client = self.cluster_client()?;
                let def =
                    crate::kubectl::resolve_def(client, &req_token(args, "resource")?).await?;
                let name = req_name(args, "name")?;
                let ns = self.ns_for(client, &def, args)?;
                let revisions =
                    crate::kubectl::rollout_revisions(client, &def, ns.as_deref(), &name).await?;
                let mut text = String::from("REVISION  CHANGE-CAUSE\n");
                for (rev, cause, _) in &revisions {
                    text.push_str(&format!("{rev}         {}\n", crate::ui::clean_text(cause)));
                }
                let mut result = self.text_result(text);
                result["output"] = json!(
                    revisions
                        .iter()
                        .map(|(rev, cause, _)| json!({"revision": rev, "change_cause": cause}))
                        .collect::<Vec<_>>()
                );
                // change-cause is an annotation: it can embed
                // a whole Secret manifest. The text form was
                // redacted by text_result; the structured
                // form added after it must be too.
                clean_with_known(&mut result, self.show_secrets, None);
                Ok(result)
            }
            "conform" => {
                // Offline validation in-process; no subprocess.
                let manifests =
                    crate::kubectl::parse_manifest_sources(&[manifest(args, "manifest")?])?;
                if manifests.is_empty() {
                    return Err(bad("argument \"manifest\" has no documents".into()));
                }
                let (results, invalid) = crate::kubectl::conform_validate(
                    &manifests,
                    flag_bool(args, "ignore_missing_schemas"),
                );
                let mut result = self.in_process(json!(results));
                if invalid > 0 {
                    result["exit_code"] = json!(1);
                }
                Ok(result)
            }
            // ---- helm reads ----
            "helm_list" => {
                let client = self.cluster_client()?;
                let ns = if flag_bool(args, "all_namespaces") {
                    None
                } else {
                    Some(
                        self.ns_value(args)?
                            .unwrap_or_else(|| client.default_namespace.clone()),
                    )
                };
                let releases = crate::helm::cli::helm_releases(client, ns.as_deref()).await?;
                let mut keys: Vec<(String, String)> = releases
                    .iter()
                    .filter_map(|r| r.name.clone().map(|name| (r.namespace().to_string(), name)))
                    .collect();
                keys.sort();
                keys.dedup();
                let filter = token(args, "filter", false)?
                    .map(|f| {
                        crate::util::cached_regex(&f)
                            .map_err(|e| bad(format!("invalid filter regex: {e}")))
                    })
                    .transpose()?;
                let mut items = Vec::new();
                for (release_ns, name) in keys {
                    if filter.as_ref().is_some_and(|re| !re.is_match(&name)) {
                        continue;
                    }
                    if let Some(release) = releases
                        .iter()
                        .filter(|r| r.name() == name && r.namespace() == release_ns)
                        .max_by_key(|r| r.version())
                    {
                        if !flag_bool(args, "all") && release.status() != "deployed" {
                            continue;
                        }
                        let meta = release.chart_metadata();
                        items.push(json!({
                            "name": name, "namespace": release.namespace(),
                            "revision": release.version.map(|v| v.to_string()).unwrap_or_default(),
                            "updated": release.last_deployed(),
                            "status": release.status(),
                            "chart": format!("{}-{}", meta.map(|m| m.name()).unwrap_or(""), meta.map(|m| m.version()).unwrap_or("")),
                            "app_version": meta.map(|m| m.app_version()).unwrap_or(""),
                        }));
                    }
                }
                if let Some(max) = flag_u64(args, "max", 10_000)?
                    && max > 0
                {
                    items.truncate(max as usize);
                }
                Ok(self.in_process(json!(items)))
            }
            "helm_status" => {
                let client = self.cluster_client()?;
                let release_name = req_name(args, "release")?;
                let ns = self
                    .ns_value(args)?
                    .unwrap_or_else(|| client.default_namespace.clone());
                let releases = crate::helm::cli::helm_releases(client, Some(&ns)).await?;
                let release = match flag_u64(args, "revision", 1_000_000)? {
                    Some(rev) => releases
                        .iter()
                        .find(|r| r.name() == release_name && r.version() == rev)
                        .cloned(),
                    None => crate::helm::cli::helm_latest(&releases, &release_name),
                };
                let Some(release) = release else {
                    bail!("Error: release: not found");
                };
                Ok(self.in_process(json!({
                    "name": release_name,
                    "info": {
                        "status": release.status(),
                        "description": release.description(),
                        "notes": release.notes(),
                        "last_deployed": release.last_deployed(),
                    },
                    "namespace": ns,
                    "version": release.version(),
                })))
            }
            "helm_history" => {
                let client = self.cluster_client()?;
                let release_name = req_name(args, "release")?;
                let ns = self
                    .ns_value(args)?
                    .unwrap_or_else(|| client.default_namespace.clone());
                let releases = crate::helm::cli::helm_releases(client, Some(&ns)).await?;
                let mut history: Vec<_> = releases
                    .iter()
                    .filter(|r| r.name() == release_name)
                    .collect();
                if history.is_empty() {
                    bail!("Error: release: not found");
                }
                history.sort_by_key(|r| r.version());
                if let Some(max) = flag_u64(args, "max", 10_000)?
                    && max > 0
                    && history.len() > max as usize
                {
                    history = history.split_off(history.len() - max as usize);
                }
                let items: Vec<Value> = history
                    .iter()
                    .map(|r| {
                        let meta = r.chart_metadata();
                        json!({
                            "revision": r.version(),
                            "updated": r.last_deployed(), "status": r.status(),
                            "chart": format!("{}-{}", meta.map(|m| m.name()).unwrap_or(""), meta.map(|m| m.version()).unwrap_or("")),
                            "app_version": meta.map(|m| m.app_version()).unwrap_or(""),
                            "description": r.description(),
                        })
                    })
                    .collect();
                Ok(self.in_process(json!(items)))
            }
            "helm_template" | "helm_lint" => self.helm_template_in_process(name, args).await,
            "helm_search" => {
                let rows = crate::helm::cli::helm_search_repo_rows(
                    &req_token(args, "keyword")?,
                    flag_bool(args, "versions"),
                    token(args, "version", false)?.as_deref(),
                    false,
                    false,
                )?;
                let items: Vec<Value> = rows
                    .iter()
                    .map(|row| {
                        json!({"name": row[0], "chart_version": row[1],
                               "app_version": row[2], "description": row[3]})
                    })
                    .collect();
                Ok(self.in_process(json!(items)))
            }
            // ---- krew reads (in-process; local index only) ----
            "krew_search" => {
                let keyword = token(args, "keyword", false)?
                    .unwrap_or_default()
                    .to_lowercase();
                let root = crate::krew::cli::krew_root();
                let plugins = crate::krew::cli::krew_all_plugins(&root);
                let installed: std::collections::BTreeSet<String> =
                    crate::krew::cli::krew_installed(&root)
                        .into_iter()
                        .collect();
                let items: Vec<Value> = plugins
                    .iter()
                    .filter(|((index, name), manifest)| {
                        keyword.is_empty()
                            || name.to_lowercase().contains(&keyword)
                            || index.to_lowercase().contains(&keyword)
                            || manifest
                                .spec
                                .short_description
                                .as_deref()
                                .is_some_and(|d| d.to_lowercase().contains(&keyword))
                            || manifest
                                .spec
                                .description
                                .as_deref()
                                .is_some_and(|d| d.to_lowercase().contains(&keyword))
                    })
                    .map(|((index, name), manifest)| {
                        json!({
                            "name": if index == "default" { name.clone() } else { format!("{index}/{name}") },
                            "index": index,
                            "version": manifest.version(),
                            "description": manifest.spec.short_description.clone().unwrap_or_default(),
                            "installed": installed.contains(name),
                        })
                    })
                    .collect();
                Ok(self.in_process(json!(items)))
            }
            "krew_info" => {
                let raw = req_token(args, "plugin")?;
                let (index, name) = match raw.split_once('/') {
                    Some((idx, n)) => (idx.to_string(), n.to_string()),
                    None => ("default".to_string(), raw),
                };
                let root = crate::krew::cli::krew_root();
                let Some(manifest) =
                    crate::krew::cli::krew_plugin_in_index(&root, Some(&index), &name)
                else {
                    bail!("error: plugin \"{name}\" does not exist in the plugin index");
                };
                Ok(self.in_process(json!({
                    "name": name,
                    "index": index,
                    "version": manifest.version(),
                    "homepage": manifest.spec.homepage.clone().unwrap_or_default(),
                    "description": manifest.spec.description.clone()
                        .unwrap_or_else(|| manifest.spec.short_description.clone().unwrap_or_default()),
                    "short_description": manifest.spec.short_description.clone().unwrap_or_default(),
                })))
            }
            "krew_list" => {
                let root = crate::krew::cli::krew_root();
                let items: Vec<Value> = crate::krew::cli::krew_installed(&root)
                    .into_iter()
                    .map(|name| {
                        let receipt = crate::krew::cli::krew_receipt(&root, &name);
                        json!({
                            "name": name,
                            "version": receipt.as_ref().map(|r| r.version().to_string()).unwrap_or_default(),
                            "index": receipt.as_ref().and_then(|r| r.source_index().map(str::to_string)).unwrap_or_else(|| "default".into()),
                        })
                    })
                    .collect();
                Ok(self.in_process(json!(items)))
            }
            // ---- kubectl writes (write-gated) ----
            "apply" => {
                self.require_write()?;
                let mut argv = vec!["apply".into(), "-f".into(), "-".into()];
                self.ns_arg(args, &mut argv)?;
                if flag_bool(args, "server_side") {
                    argv.push("--server-side".into());
                }
                if flag_bool(args, "force") {
                    argv.push("--force".into());
                }
                if let Some(dry) = token(args, "dry_run", false)? {
                    if dry != "client" && dry != "server" {
                        return Err(bad(
                            "argument \"dry_run\" must be \"client\" or \"server\"".into()
                        ));
                    }
                    argv.push(format!("--dry-run={dry}"));
                }
                if flag_bool(args, "prune") {
                    argv.push("--prune".into());
                    match token(args, "prune_selector", false)? {
                        Some(sel) => {
                            argv.push("-l".into());
                            argv.push(sel);
                        }
                        None => argv.push("--all".into()),
                    }
                }
                // Client dry-run needs no cluster.
                let cluster = !(args.get("dry_run").and_then(Value::as_str) == Some("client"));
                self.run_captured(
                    crate::cli_shared::CliTool::Kubectl,
                    argv,
                    Some(manifest(args, "manifest")?),
                    cluster,
                    DEFAULT_TIMEOUT_SECS,
                )
                .await
            }
            "patch" => {
                self.require_write()?;
                let patch = args
                    .get("patch")
                    .ok_or_else(|| bad("missing required argument \"patch\"".into()))?;
                if !patch.is_object() && !patch.is_array() {
                    return Err(bad(
                        "argument \"patch\" must be an object (or array for json patch)".into(),
                    ));
                }
                let patch_json = serde_json::to_string(patch)?;
                if patch_json.len() > MAX_MANIFEST_BYTES {
                    return Err(bad("argument \"patch\" too large".into()));
                }
                let ty = token(args, "patch_type", false)?.unwrap_or_else(|| "strategic".into());
                let content_type = match ty.as_str() {
                    "merge" => "application/merge-patch+json",
                    "json" => "application/json-patch+json",
                    "strategic" => "application/strategic-merge-patch+json",
                    _ => {
                        return Err(bad(
                            "argument \"patch_type\" must be strategic|merge|json".into()
                        ));
                    }
                };
                if ty == "json" && !patch.is_array() {
                    return Err(bad(
                        "argument \"patch\" must be an array for json patch".into()
                    ));
                }
                let client = self.cluster_client()?;
                let def =
                    crate::kubectl::resolve_def(client, &req_token(args, "resource")?).await?;
                let name = req_name(args, "name")?;
                let ns = self.ns_for(client, &def, args)?;
                let patched = client
                    .patch_typed(
                        &def.gvr.object_path(ns.as_deref(), &name),
                        content_type,
                        patch_json.into_bytes(),
                    )
                    .await?;
                Ok(self.write_result(&def.kind, &name, "patched", patched))
            }
            "label" | "annotate" => {
                self.require_write()?;
                let key = if name == "label" {
                    "labels"
                } else {
                    "annotations"
                };
                let entries = kv_entries(args, key)?;
                let mut patch_map = serde_json::Map::new();
                for pair in &entries {
                    if let Some((k, v)) = pair.split_once('=') {
                        patch_map.insert(k.into(), Value::String(v.into()));
                    } else if let Some(k) = pair.strip_suffix('-') {
                        patch_map.insert(k.into(), Value::Null);
                    }
                }
                let client = self.cluster_client()?;
                let def =
                    crate::kubectl::resolve_def(client, &req_token(args, "resource")?).await?;
                let obj_name = req_name(args, "name")?;
                let ns = self.ns_for(client, &def, args)?;
                if !flag_bool(args, "overwrite") {
                    let current = client.get(&def.gvr, ns.as_deref(), &obj_name).await?;
                    let existing = current.pointer(&format!("/metadata/{key}"));
                    for (k, v) in &patch_map {
                        if v.is_null() {
                            continue;
                        }
                        if let Some(old) = existing.and_then(|m| m.get(k)).and_then(|v| v.as_str())
                            && Some(old) != v.as_str()
                        {
                            bail!(
                                "error: '{k}' already has a value ({old}), and --overwrite is false"
                            );
                        }
                    }
                }
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        &obj_name,
                        json!({"metadata": {key: patch_map}}),
                    )
                    .await?;
                Ok(self.write_result(
                    &def.kind,
                    &obj_name,
                    if name == "label" {
                        "labeled"
                    } else {
                        "annotated"
                    },
                    patched,
                ))
            }
            "rollout" => {
                self.require_write()?;
                let action = req_token(args, "action")?;
                if !matches!(action.as_str(), "restart" | "pause" | "resume" | "undo") {
                    return Err(bad(
                        "argument \"action\" must be restart|pause|resume|undo (status/history are read tools)".into(),
                    ));
                }
                let client = self.cluster_client()?;
                let def =
                    crate::kubectl::resolve_def(client, &req_token(args, "resource")?).await?;
                let obj_name = req_name(args, "name")?;
                let ns = self.ns_for(client, &def, args)?;
                let (patched, verb) = match action.as_str() {
                    "restart" => (
                        client
                            .merge_patch(
                                &def.gvr,
                                ns.as_deref(),
                                &obj_name,
                                json!({"spec": {"template": {"metadata": {"annotations": {
                                    "kubectl.kubernetes.io/restartedAt": crate::util::now_rfc3339()
                                }}}}}),
                            )
                            .await?,
                        "restarted",
                    ),
                    "pause" | "resume" => (
                        client
                            .merge_patch(
                                &def.gvr,
                                ns.as_deref(),
                                &obj_name,
                                json!({"spec": {"paused": action == "pause"}}),
                            )
                            .await?,
                        if action == "pause" {
                            "paused"
                        } else {
                            "resumed"
                        },
                    ),
                    _ => {
                        // undo
                        let current = client.get(&def.gvr, ns.as_deref(), &obj_name).await?;
                        if current.pointer("/spec/paused").and_then(|v| v.as_bool()) == Some(true) {
                            bail!("error: cannot rollback a paused deployment");
                        }
                        let revisions = crate::kubectl::rollout_revisions(
                            client,
                            &def,
                            ns.as_deref(),
                            &obj_name,
                        )
                        .await?;
                        let target = match flag_u64(args, "to_revision", 1_000_000)? {
                            Some(rev) => revisions.iter().find(|r| r.0 == rev as i64),
                            None => revisions.iter().rev().nth(1),
                        }
                        .ok_or_else(|| anyhow::anyhow!("error: no rollout history found"))?;
                        let mut template = target.2.clone();
                        if let Some(labels) = template
                            .pointer_mut("/metadata/labels")
                            .and_then(|v| v.as_object_mut())
                        {
                            labels.remove("pod-template-hash");
                        }
                        let patch =
                            json!([{"op": "replace", "path": "/spec/template", "value": template}]);
                        (
                            client
                                .patch_typed(
                                    &def.gvr.object_path(ns.as_deref(), &obj_name),
                                    "application/json-patch+json",
                                    serde_json::to_vec(&patch)?,
                                )
                                .await?,
                            "rolled back",
                        )
                    }
                };
                Ok(self.write_result(&def.kind, &obj_name, verb, patched))
            }
            "cordon" | "uncordon" => {
                self.require_write()?;
                let node = req_name(args, "node")?;
                let client = self.cluster_client()?;
                let def = crate::kubectl::resolve_def(client, "nodes").await?;
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        None,
                        &node,
                        json!({"spec": {"unschedulable": name == "cordon"}}),
                    )
                    .await?;
                Ok(self.write_result(
                    &def.kind,
                    &node,
                    if name == "cordon" {
                        "cordoned"
                    } else {
                        "uncordoned"
                    },
                    patched,
                ))
            }
            "drain" => {
                self.require_write()?;
                let mut argv = vec!["drain".into(), req_name(args, "node")?];
                if flag_bool(args, "ignore_daemonsets") {
                    argv.push("--ignore-daemonsets".into());
                }
                if flag_bool(args, "delete_emptydir_data") {
                    argv.push("--delete-emptydir-data".into());
                }
                if flag_bool(args, "force") {
                    argv.push("--force".into());
                }
                let timeout = timeout_arg(args, &mut argv)?;
                if let Some(grace) = flag_u64(args, "grace_period", 3600)? {
                    argv.push(format!("--grace-period={grace}"));
                }
                self.run_captured(
                    crate::cli_shared::CliTool::Kubectl,
                    argv,
                    None,
                    true,
                    timeout.max(DEFAULT_TIMEOUT_SECS) + 30,
                )
                .await
            }
            "taint" => {
                self.require_write()?;
                let taints = args
                    .get("taints")
                    .and_then(Value::as_array)
                    .ok_or_else(|| bad("missing required argument \"taints\" (array)".into()))?;
                if taints.is_empty() || taints.len() > 50 {
                    return Err(bad("argument \"taints\" must have 1..=50 entries".into()));
                }
                let mut specs = Vec::new();
                for t in taints {
                    let t = t
                        .as_str()
                        .ok_or_else(|| bad("argument \"taints\" entries must be strings".into()))?;
                    if t.len() > 512
                        || t.starts_with('-')
                        || t.chars().any(|c| c.is_whitespace() || c.is_control())
                    {
                        return Err(bad(format!("invalid taint {:?}", truncated(t))));
                    }
                    specs.push(t.to_string());
                }
                crate::kubectl::validate_taint_ops(&specs)?;
                let node = req_name(args, "node")?;
                let client = self.cluster_client()?;
                let def = crate::kubectl::resolve_def(client, "nodes").await?;
                let obj = client.get(&def.gvr, None, &node).await?;
                let original: Vec<Value> = obj
                    .pointer("/spec/taints")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mut current = original.clone();
                crate::kubectl::apply_taints(&mut current, &specs, flag_bool(args, "overwrite"))?;
                let patch = crate::kubectl::taint_patch(&original, &current);
                let patched = client
                    .patch_typed(
                        &def.gvr.object_path(None, &node),
                        "application/strategic-merge-patch+json",
                        serde_json::to_vec(&patch)?,
                    )
                    .await?;
                Ok(self.write_result(&def.kind, &node, "tainted", patched))
            }
            // ---- helm writes (write-gated) ----
            "helm_install" | "helm_upgrade" => {
                self.require_write()?;
                let verb = if name == "helm_install" {
                    "install"
                } else {
                    "upgrade"
                };
                let mut argv = vec![
                    verb.into(),
                    req_name(args, "release")?,
                    req_token(args, "chart")?,
                ];
                self.ns_arg(args, &mut argv)?;
                if flag_bool(args, "create_namespace") {
                    argv.push("--create-namespace".into());
                }
                if flag_bool(args, "install") {
                    argv.push("--install".into());
                }
                if flag_bool(args, "reuse_values") {
                    argv.push("--reuse-values".into());
                }
                if flag_bool(args, "reset_values") {
                    argv.push("--reset-values".into());
                }
                if flag_bool(args, "wait") {
                    argv.push("--wait".into());
                }
                if flag_bool(args, "atomic") {
                    argv.push("--atomic".into());
                }
                if flag_bool(args, "dry_run") {
                    argv.push("--dry-run".into());
                }
                let timeout = timeout_arg(args, &mut argv)?;
                let _keep = self.helm_chart_args(args, &mut argv)?;
                self.run_captured(
                    crate::cli_shared::CliTool::Helm,
                    argv,
                    None,
                    true,
                    timeout.max(DEFAULT_TIMEOUT_SECS) + 30,
                )
                .await
            }
            "helm_uninstall" => {
                self.require_write()?;
                let mut argv = vec!["uninstall".into(), req_name(args, "release")?];
                self.ns_arg(args, &mut argv)?;
                if flag_bool(args, "keep_history") {
                    argv.push("--keep-history".into());
                }
                if flag_bool(args, "wait") {
                    argv.push("--wait".into());
                }
                if flag_bool(args, "dry_run") {
                    argv.push("--dry-run".into());
                }
                let timeout = timeout_arg(args, &mut argv)?;
                self.run_captured(
                    crate::cli_shared::CliTool::Helm,
                    argv,
                    None,
                    true,
                    timeout.max(DEFAULT_TIMEOUT_SECS) + 30,
                )
                .await
            }
            "helm_rollback" => {
                self.require_write()?;
                let mut argv = vec!["rollback".into(), req_name(args, "release")?];
                if let Some(rev) = flag_u64(args, "revision", 1_000_000)? {
                    argv.push(rev.to_string());
                }
                self.ns_arg(args, &mut argv)?;
                if flag_bool(args, "wait") {
                    argv.push("--wait".into());
                }
                let timeout = timeout_arg(args, &mut argv)?;
                self.run_captured(
                    crate::cli_shared::CliTool::Helm,
                    argv,
                    None,
                    true,
                    timeout.max(DEFAULT_TIMEOUT_SECS) + 30,
                )
                .await
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    /// helm template/lint in-process: same chart loading,
    /// values merging and rendering as the CLI, without a
    /// cold subprocess. Manifests are parsed and Secret-
    /// redacted like the delegated form was.
    async fn helm_template_in_process(&self, name: &str, args: &Value) -> Result<Value> {
        let chart_ref = req_token(args, "chart")?;
        let release = token(args, "release", false)?.unwrap_or_else(|| "release-name".into());
        validate_name("release", &release)?;
        let namespace = self
            .ns_value(args)?
            .unwrap_or_else(|| "default".to_string());
        let _keep = self.values_file(args)?;
        let mut opts = crate::kubectl::GlobalOpts {
            namespace: Some(namespace.clone()),
            kubeconfig: self.kubeconfig.clone(),
            context: self.context.clone(),
            cluster: self.cluster.clone(),
            user: self.user.clone(),
            ..Default::default()
        };
        if let Some((_, path)) = &_keep {
            opts.ordered_values.push(path.clone());
        }
        let chart_args = crate::kubectl::typed::HelmChartArgs {
            set: set_entries(args)?,
            version: token(args, "version", false)?,
            ..Default::default()
        };
        opts.typed = crate::kubectl::typed::TypedCommand::Helm(if name == "helm_lint" {
            let lint = crate::kubectl::typed::HelmLintArgs {
                chart: chart_args,
                strict: flag_bool(args, "strict"),
                ..Default::default()
            };
            crate::kubectl::typed::HelmCommand::Lint(lint)
        } else {
            let template = crate::kubectl::typed::HelmTemplateArgs {
                chart: chart_args,
                include_crds: flag_bool(args, "include_crds"),
                ..Default::default()
            };
            crate::kubectl::typed::HelmCommand::Template(template)
        });
        let chart = crate::helm::cli::helm_load_chart_ref(&chart_ref, &opts).await?;
        let (values, _config) =
            crate::helm::cli::helm_values_async(opts.clone(), chart.clone(), None).await?;
        let manifests = crate::helm::render_chart_opts_async_lookup(
            chart.clone(),
            release,
            namespace,
            values.clone(),
            1,
            false,
            name == "helm_template",
            None,
            name == "helm_lint",
        )
        .await?;
        if name == "helm_lint" {
            let (errors, warnings) = crate::helm::cli::helm_lint_findings(
                &chart,
                &manifests,
                &chart_ref,
                flag_bool(args, "strict"),
            );
            let failed = if errors.is_empty() { 0 } else { 1 };
            let mut result = self.in_process(json!({
                "chart": chart_ref,
                "errors": errors,
                "warnings": warnings,
                "linted": 1,
                "failed": failed,
            }));
            if failed == 1 {
                result["exit_code"] = json!(1);
                result["stderr"] = json!("Error: 1 chart(s) linted, 1 chart(s) failed");
            }
            return Ok(result);
        }
        let mut docs: Vec<Value> = Vec::new();
        if flag_bool(args, "include_crds") {
            for crd in crate::helm::chart_crds(&chart, &values)? {
                if let Ok(parsed) = crate::yaml::from_str_multiple::<Value>(&crd) {
                    docs.extend(parsed.into_iter().filter(|d| !d.is_null()));
                }
            }
        }
        for (path, rendered) in &manifests {
            if path.ends_with("NOTES.txt") || rendered.trim().is_empty() {
                continue;
            }
            let parsed = crate::yaml::from_str_multiple::<Value>(rendered)
                .map_err(|e| anyhow::anyhow!("error: parsing rendered {path}: {e}"))?;
            docs.extend(parsed.into_iter().filter(|d| !d.is_null()));
        }
        for doc in &mut docs {
            clean_with_known(doc, self.show_secrets, None);
        }
        Ok(json!({"exit_code": 0, "stderr": "", "manifests": docs}))
    }
}
