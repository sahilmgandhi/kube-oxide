// SPDX-License-Identifier: Apache-2.0
//! create/apply/replace commands (split from write.rs, #33).

use super::*;

pub(crate) async fn cmd_create(opts: &GlobalOpts) -> Result<()> {
    // create -f, plus generators: namespace/configmap/secret/serviceaccount
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    if args.kind.is_some() && !opts.filename.is_empty() {
        bail!("error: -f/--filename cannot be specified with a create generator");
    }
    if let Some(kind) = &args.kind {
        match kind.as_str() {
            "namespace" | "ns" => {
                let name = opts.rest.get(1).cloned().unwrap_or_default();
                if name.is_empty() {
                    bail!("error: You must specify a namespace name.");
                }
                let client = connect_optional_client_dry(opts).await?;
                let obj = json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":name}});
                let def = resolve_def_optional(client.as_ref(), "namespaces").await?;
                let created =
                    create_maybe_dry_optional(opts, client.as_ref(), &def, None, obj).await?;
                result_line(
                    &def,
                    &created,
                    if opts.dry_run.is_some() {
                        "created (dry run)"
                    } else {
                        "created"
                    },
                    opts,
                );
                return Ok(());
            }
            "configmap" | "cm" | "secret" | "serviceaccount" | "sa" => {
                return cmd_create_generator(opts, kind).await;
            }
            "deployment" | "deploy" | "job" | "cronjob" | "cj" | "service" | "svc" => {
                return cmd_create_workload(opts, kind).await;
            }
            "ingress"
            | "ing"
            | "role"
            | "clusterrole"
            | "rolebinding"
            | "clusterrolebinding"
            | "quota"
            | "resourcequota"
            | "priorityclass"
            | "pc"
            | "pdb"
            | "poddisruptionbudget" => {
                return cmd_create_simple_generator(opts, kind).await;
            }
            "token" => {
                let sa = opts.rest.get(1).cloned().unwrap_or_default();
                if sa.is_empty() {
                    bail!("error: You must specify a service account name.");
                }
                let duration = parse_token_duration(args.duration.as_deref())?;
                let client = connect(opts).await?;
                let ns = effective_namespace(opts, &client);
                let mut spec = json!({"expirationSeconds": duration});
                if !args.audience.is_empty() {
                    // --audience is repeatable and comma-splittable.
                    let audiences: Vec<String> = args
                        .audience
                        .iter()
                        .flat_map(|a| a.split(',').map(str::to_string).collect::<Vec<_>>())
                        .collect();
                    spec["audiences"] = json!(audiences);
                }
                let body = json!({
                    "apiVersion": "authentication.k8s.io/v1", "kind": "TokenRequest",
                    "spec": spec
                });
                let resp = client
                    .raw_request(
                        "POST",
                        &format!(
                            "/api/v1/namespaces/{}/serviceaccounts/{}/token",
                            crate::resource::encode_segment(ns),
                            crate::resource::encode_segment(&sa)
                        ),
                        Some(body),
                    )
                    .await?;
                println!(
                    "{}",
                    crate::types::TokenRequest::parse(&resp)
                        .status
                        .token
                        .unwrap_or("")
                );
                return Ok(());
            }
            other => bail!("error: unknown create type \"{other}\""),
        }
    }
    let manifests = load_manifests_async(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to create");
    }
    // --dry-run=client previews with no kubeconfig at all.
    let client = connect_optional_client_dry(opts).await?;
    // Preflight every manifest before creating any.
    let mut prepared = Vec::new();
    for obj in manifests {
        let def = def_for_object_optional(client.as_ref(), &obj).await?;
        check_manifest_namespace(opts, &def, &obj)?;
        let ns = object_ns_optional(opts, client.as_ref(), &def, &obj);
        prepared.push((def, ns, obj));
    }
    for (def, ns, mut obj) in prepared {
        if let Some(ns) = &ns {
            if !obj.get("metadata").is_some_and(|m| m.is_object()) {
                obj["metadata"] = json!({});
            }
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let created =
            create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), obj).await?;
        result_line(
            &def,
            &created,
            if opts.dry_run.is_some() {
                "created (dry run)"
            } else {
                "created"
            },
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_create_generator(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // create secret generic|tls|docker-registry NAME ...
    let (subtype, name_idx) = if kind == "secret"
        && matches!(
            opts.rest.get(1).map(|s| s.as_str()),
            Some("generic" | "tls" | "docker-registry")
        ) {
        (opts.rest[1].clone(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    if name.is_empty() {
        bail!("error: You must specify a name.");
    }
    let mut data = serde_json::Map::new();
    let mut binary_data = serde_json::Map::new();
    for source in &args.sources {
        match source {
            super::typed::CreateSource::Literal(lit) => {
                // A literal without '=' (or with an empty key) is
                // an error, not silently dropped data.
                match lit.split_once('=') {
                    Some((k, v)) if !k.is_empty() => {
                        data.insert(k.into(), Value::String(v.into()));
                    }
                    _ => bail!("error: invalid --from-literal value \"{lit}\" (key=value)"),
                }
            }
            super::typed::CreateSource::File(file) => {
                // --from-file=[key=]path; path may be a directory
                // (each regular file becomes a key) and content
                // may be binary (ConfigMap binaryData / Secret
                // base64). Reads are capped + FIFO-safe (#121).
                const MAX: u64 = 16 * 1024 * 1024;
                let read_capped = |path: &std::path::Path| -> Result<Vec<u8>> {
                    crate::fsutil::read_bytes_capped(path, MAX).ok_or_else(|| {
                        anyhow::anyhow!(
                            "error: cannot read {} (missing, not a regular file, or over {MAX} bytes)",
                            path.display()
                        )
                    })
                };
                let mut insert_bytes = |key: String, bytes: Vec<u8>| {
                    match String::from_utf8(bytes.clone()) {
                        Ok(text) if kind != "secret" => {
                            binary_data.remove(&key);
                            data.insert(key, Value::String(text));
                        }
                        _ => {
                            // Binary values (and Secret values,
                            // whose string form is base64-encoded
                            // later) ride in binary_data
                            // pre-encoded and are merged in the
                            // manifest builder.
                            data.remove(&key);
                            binary_data.insert(key, Value::String(base64_encode(&bytes)));
                        }
                    }
                };
                match file.split_once('=') {
                    Some((k, p)) => {
                        insert_bytes(k.to_string(), read_capped(std::path::Path::new(p))?);
                    }
                    None => {
                        let path = std::path::Path::new(file);
                        if path.is_dir() {
                            let mut entries: Vec<_> = std::fs::read_dir(path)?.flatten().collect();
                            entries.sort_by_key(|e| e.file_name());
                            for entry in entries {
                                let is_file =
                                    entry.file_type().map(|t| t.is_file()).unwrap_or(false);
                                if is_file {
                                    insert_bytes(
                                        entry.file_name().to_string_lossy().into_owned(),
                                        read_capped(&entry.path())?,
                                    );
                                }
                            }
                        } else {
                            let key = path
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            insert_bytes(key, read_capped(path)?);
                        }
                    }
                }
            }
            super::typed::CreateSource::EnvFile(file) => {
                let text =
                    crate::fsutil::read_text_capped(std::path::Path::new(file), 16 * 1024 * 1024)
                        .ok_or_else(|| anyhow::anyhow!("error: cannot read env file {file}"))?;
                for line in text.lines() {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    if let Some((k, v)) = line.split_once('=') {
                        // Literal quotes are part of the value
                        // (B='quoted' stays 'quoted', #121).
                        data.insert(k.trim().into(), Value::String(v.trim().into()));
                    }
                }
            }
        }
    }
    let (resource, obj) =
        create_generator_manifest(kind, &subtype, &name, data, binary_data, args)?;
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), resource).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), obj).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

fn create_generator_manifest(
    kind: &str,
    subtype: &str,
    name: &str,
    data: serde_json::Map<String, Value>,
    binary_data: serde_json::Map<String, Value>,
    args: &super::typed::CreateArgs,
) -> Result<(&'static str, Value)> {
    let (resource, obj) = match kind {
        "configmap" | "cm" => {
            let mut obj =
                json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":name},"data":data});
            if !binary_data.is_empty() {
                obj["binaryData"] = Value::Object(binary_data);
            }
            ("configmaps", obj)
        }
        "secret" => {
            let (secret_type, raw): (&str, serde_json::Map<String, Value>) = match subtype {
                "tls" => {
                    let cert = args
                        .cert
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("error: --cert is required"))?;
                    let key = args
                        .key
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("error: --key is required"))?;
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        "tls.crt".into(),
                        Value::String(
                            crate::fsutil::read_text_capped(
                                std::path::Path::new(&cert),
                                16 * 1024 * 1024,
                            )
                            .ok_or_else(|| {
                                anyhow::anyhow!("error: cannot read --cert file {cert}")
                            })?,
                        ),
                    );
                    raw.insert(
                        "tls.key".into(),
                        Value::String(
                            crate::fsutil::read_text_capped(
                                std::path::Path::new(&key),
                                16 * 1024 * 1024,
                            )
                            .ok_or_else(|| {
                                anyhow::anyhow!("error: cannot read --key file {key}")
                            })?,
                        ),
                    );
                    ("kubernetes.io/tls", raw)
                }
                "docker-registry" => {
                    let server = args.docker_server.clone().unwrap_or_default();
                    let username = args.docker_username.clone().unwrap_or_default();
                    let password = args.docker_password.clone().unwrap_or_default();
                    let email = args.docker_email.clone().unwrap_or_default();
                    let auth = base64_encode(format!("{username}:{password}").as_bytes());
                    let config = json!({"auths": {server: {
                            "username": username, "password": password,
                            "email": email, "auth": auth}}});
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        ".dockerconfigjson".into(),
                        Value::String(config.to_string()),
                    );
                    ("kubernetes.io/dockerconfigjson", raw)
                }
                _ => (args.secret_type.as_deref().unwrap_or("Opaque"), data),
            };
            let mut encoded: serde_json::Map<String, Value> = raw
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        Value::String(base64_encode(v.as_str().unwrap_or("").as_bytes())),
                    )
                })
                .collect();
            // Binary --from-file values arrive pre-encoded.
            for (k, v) in binary_data {
                encoded.insert(k, v);
            }
            (
                "secrets",
                json!({"apiVersion":"v1","kind":"Secret","metadata":{"name":name},"type":secret_type,"data":encoded}),
            )
        }
        _ => (
            "serviceaccounts",
            json!({"apiVersion":"v1","kind":"ServiceAccount","metadata":{"name":name}}),
        ),
    };
    Ok((resource, obj))
}

/// `create ingress|role|clusterrole|rolebinding|
/// clusterrolebinding|quota|priorityclass|pdb` generators (#122).
pub(crate) async fn cmd_create_simple_generator(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let name = opts.rest.get(1).cloned().unwrap_or_default();
    if name.is_empty() {
        bail!("error: You must specify a name.");
    }
    let split_csv = |values: &[String]| -> Vec<String> {
        values
            .iter()
            .flat_map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let (resource, obj): (&str, Value) = match kind {
        "ingress" | "ing" => {
            // --rule=host/path=svc:port[,tls][,tls=secret]
            let mut rules = Vec::new();
            let mut tls = Vec::new();
            for rule in &args.rule {
                let mut parts = rule.split(',');
                let main = parts.next().unwrap_or("");
                let (host_path, svc_port) = main
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("error: invalid --rule \"{rule}\""))?;
                let (host, path) = match host_path.split_once('/') {
                    Some((h, p)) => (h.to_string(), format!("/{p}")),
                    None => (host_path.to_string(), "/".to_string()),
                };
                let (svc, port) = svc_port
                    .rsplit_once(':')
                    .ok_or_else(|| anyhow::anyhow!("error: invalid --rule \"{rule}\""))?;
                let port_value = match port.parse::<i64>() {
                    Ok(n) => json!({"number": n}),
                    Err(_) => json!({"name": port}),
                };
                let mut rule_obj = json!({
                    "http": {"paths": [{
                        "path": path, "pathType": "ImplementationSpecific",
                        "backend": {"service": {"name": svc, "port": port_value}}
                    }]}
                });
                if !host.is_empty() && host != "*" {
                    rule_obj["host"] = json!(host);
                }
                rules.push(rule_obj);
                for extra in parts {
                    if extra == "tls" {
                        tls.push(json!({"hosts": [host]}));
                    } else if let Some(secret) = extra.strip_prefix("tls=") {
                        tls.push(json!({"hosts": [host], "secretName": secret}));
                    }
                }
            }
            let mut spec = json!({"rules": rules});
            if let Some(class) = &args.class {
                spec["ingressClassName"] = json!(class);
            }
            if !tls.is_empty() {
                spec["tls"] = json!(tls);
            }
            let mut obj = json!({
                "apiVersion": "networking.k8s.io/v1", "kind": "Ingress",
                "metadata": {"name": name}, "spec": spec
            });
            for ann in &args.annotation {
                if let Some((k, v)) = ann.split_once('=') {
                    obj["metadata"]["annotations"][k] = json!(v);
                }
            }
            ("ingresses", obj)
        }
        "role" | "clusterrole" => {
            let verbs = split_csv(&args.verb);
            let resources = split_csv(&args.resource);
            if verbs.is_empty() || resources.is_empty() {
                bail!("error: --verb and --resource are required");
            }
            // resource may be group/resource (apps/deployments)
            // or bare (pods = core).
            let mut api_groups: Vec<String> = Vec::new();
            let mut resource_names_only: Vec<String> = Vec::new();
            for r in &resources {
                match r.split_once('/') {
                    Some((group, res)) => {
                        if !api_groups.iter().any(|g| g == group) {
                            api_groups.push(group.to_string());
                        }
                        resource_names_only.push(res.to_string());
                    }
                    None => {
                        if !api_groups.iter().any(|g| g.is_empty()) {
                            api_groups.push(String::new());
                        }
                        resource_names_only.push(r.clone());
                    }
                }
            }
            let mut rule = json!({
                "apiGroups": api_groups, "resources": resource_names_only, "verbs": verbs
            });
            let names = split_csv(&args.resource_name);
            if !names.is_empty() {
                rule["resourceNames"] = json!(names);
            }
            let (api, kind_name, resource) = if kind == "role" {
                ("rbac.authorization.k8s.io/v1", "Role", "roles")
            } else {
                (
                    "rbac.authorization.k8s.io/v1",
                    "ClusterRole",
                    "clusterroles",
                )
            };
            (
                resource,
                json!({"apiVersion": api, "kind": kind_name,
                       "metadata": {"name": name}, "rules": [rule]}),
            )
        }
        "rolebinding" | "clusterrolebinding" => {
            let (role_kind, role_name) = match (&args.role, &args.clusterrole) {
                (Some(r), None) if kind == "rolebinding" => ("Role", r.clone()),
                (None, Some(r)) => ("ClusterRole", r.clone()),
                _ => bail!(
                    "error: exactly one of --role/--clusterrole is required{}",
                    if kind == "clusterrolebinding" {
                        " (--clusterrole only)"
                    } else {
                        ""
                    }
                ),
            };
            let mut subjects = Vec::new();
            // --user is the binding subject here (global kubeconfig
            // --user is shadowed, like kubectl); it is cleared
            // before connecting below.
            if let Some(user) = &opts.user {
                for u in split_csv(std::slice::from_ref(user)) {
                    subjects.push(json!({"kind": "User", "name": u,
                        "apiGroup": "rbac.authorization.k8s.io"}));
                }
            }
            for group in split_csv(&args.group) {
                subjects.push(json!({"kind": "Group", "name": group,
                    "apiGroup": "rbac.authorization.k8s.io"}));
            }
            for sa in split_csv(&args.serviceaccount) {
                let (sa_ns, sa_name) = match sa.split_once(':') {
                    Some((ns, n)) => (Some(ns.to_string()), n.to_string()),
                    None => (opts.namespace.clone(), sa),
                };
                let mut subject = json!({"kind": "ServiceAccount", "name": sa_name});
                if let Some(ns) = sa_ns {
                    subject["namespace"] = json!(ns);
                }
                subjects.push(subject);
            }
            if subjects.is_empty() {
                bail!("error: at least one subject (--user/--group/--serviceaccount) is required");
            }
            let (kind_name, resource) = if kind == "rolebinding" {
                ("RoleBinding", "rolebindings")
            } else {
                ("ClusterRoleBinding", "clusterrolebindings")
            };
            (
                resource,
                json!({
                    "apiVersion": "rbac.authorization.k8s.io/v1", "kind": kind_name,
                    "metadata": {"name": name},
                    "roleRef": {"apiGroup": "rbac.authorization.k8s.io",
                                "kind": role_kind, "name": role_name},
                    "subjects": subjects
                }),
            )
        }
        "quota" | "resourcequota" => {
            let mut hard = serde_json::Map::new();
            for pair in split_csv(&args.hard) {
                let (k, v) = pair
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("error: invalid --hard \"{pair}\""))?;
                hard.insert(k.to_string(), json!(v));
            }
            if hard.is_empty() {
                bail!("error: --hard is required");
            }
            (
                "resourcequotas",
                json!({"apiVersion": "v1", "kind": "ResourceQuota",
                       "metadata": {"name": name}, "spec": {"hard": hard}}),
            )
        }
        "priorityclass" | "pc" => {
            let value: i64 = args
                .value
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("error: --value is required"))?
                .parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --value"))?;
            let mut obj = json!({
                "apiVersion": "scheduling.k8s.io/v1", "kind": "PriorityClass",
                "metadata": {"name": name}, "value": value,
                "globalDefault": args.global_default
            });
            if let Some(desc) = &args.description {
                obj["description"] = json!(desc);
            }
            if let Some(policy) = &args.preemption_policy {
                obj["preemptionPolicy"] = json!(policy);
            }
            ("priorityclasses", obj)
        }
        _ => {
            // pdb
            let selector = opts
                .selector
                .clone()
                .ok_or_else(|| anyhow::anyhow!("error: --selector is required"))?;
            let mut match_labels = serde_json::Map::new();
            for term in selector.split(',') {
                if let Some((k, v)) = term.trim().split_once('=') {
                    match_labels.insert(k.trim().to_string(), json!(v.trim()));
                }
            }
            let mut spec = json!({"selector": {"matchLabels": match_labels}});
            let int_or_string = |v: &str| match v.parse::<i64>() {
                Ok(n) => json!(n),
                Err(_) => json!(v),
            };
            match (&args.min_available, &args.max_unavailable) {
                (Some(v), None) => spec["minAvailable"] = int_or_string(v),
                (None, Some(v)) => spec["maxUnavailable"] = int_or_string(v),
                _ => bail!("error: exactly one of --min-available/--max-unavailable is required"),
            }
            (
                "poddisruptionbudgets",
                json!({"apiVersion": "policy/v1", "kind": "PodDisruptionBudget",
                       "metadata": {"name": name}, "spec": spec}),
            )
        }
    };
    // For bindings, --user named a subject, not the kubeconfig
    // user; do not connect as that identity.
    let mut connect_opts;
    let opts = if matches!(kind, "rolebinding" | "clusterrolebinding") {
        connect_opts = opts.clone();
        connect_opts.user = None;
        &connect_opts
    } else {
        opts
    };
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), resource).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), obj).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

fn require_client(client: &Option<KubeClient>) -> Result<&KubeClient> {
    client.as_ref().ok_or_else(|| {
        anyhow::anyhow!("error: no kubeconfig available (only --dry-run=client works offline)")
    })
}

pub(crate) async fn cmd_apply(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Apply(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let server_side = args.server_side;
    let prune = args.prune;
    if prune
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: --prune requires a non-empty -l/--selector");
    }
    if !args.args.is_empty() {
        bail!("error: unexpected argument \"{}\"", args.args[0]);
    }
    let manifests = load_manifests_or_kustomize(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to apply");
    }
    // Argument/manifest validation above runs before connecting;
    // --dry-run=client previews with no kubeconfig at all.
    let client = connect_optional_client_dry(opts).await?;
    if prune && client.is_none() {
        bail!(
            "error: --prune requires a cluster connection (cannot list objects to prune offline)"
        );
    }
    // Preflight every manifest before mutating any: a bad kind,
    // missing name, namespace mismatch, or non-object annotations
    // in document N must not leave documents 1..N applied.
    let mut prepared: Vec<(ResourceDef, Option<String>, Value)> = Vec::new();
    for obj in &manifests {
        let def = def_for_object_optional(client.as_ref(), obj).await?;
        check_manifest_namespace(opts, &def, obj)?;
        if obj_name(obj).is_empty() {
            bail!(
                "error: {} object has no metadata.name",
                crate::types::KubeObject::parse(obj)
                    .kind
                    .unwrap_or("manifest")
            );
        }
        if let Some(annotations) = obj.pointer("/metadata/annotations")
            && !annotations.is_object()
        {
            bail!("error: manifest metadata.annotations is not an object");
        }
        let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
        prepared.push((def, ns, obj.clone()));
    }
    for (def, ns, obj) in prepared {
        apply_one(opts, args, &client, server_side, def, ns, obj).await?;
    }
    if prune {
        prune_applied(require_client(&client)?, opts, &manifests).await?;
    }
    Ok(())
}

async fn apply_one(
    opts: &GlobalOpts,
    args: &super::typed::ApplyArgs,
    client: &Option<KubeClient>,
    server_side: bool,
    def: ResourceDef,
    ns: Option<String>,
    mut obj: Value,
) -> Result<()> {
    let def = &def;
    if let Some(ns) = &ns {
        obj["metadata"]["namespace"] = Value::String(ns.clone());
    }
    let name = obj_name(&obj).to_string();
    if opts.dry_run.as_deref() == Some("server") {
        let fm = args
            .field_manager
            .clone()
            .unwrap_or_else(|| "kubectl-oxide".into());
        let path = format!(
            "{}?fieldManager={}&dryRun=All",
            def.gvr.object_path(ns.as_deref(), &name),
            crate::resource::encode_segment(&fm)
        );
        let applied = require_client(client)?
            .patch_typed(
                &path,
                "application/apply-patch+yaml",
                crate::yaml::to_string(&obj)?.into_bytes(),
            )
            .await?;
        result_line(def, &applied, "configured (dry run)", opts);
        return Ok(());
    }
    if opts.dry_run.is_some() {
        result_line(def, &obj, "configured (dry run)", opts);
        return Ok(());
    }
    let client = require_client(client)?;
    // Only NotFound means "create"; a 403/500 must surface, not
    // be swallowed into a create that fails confusingly (#121).
    let existing = match client.get(&def.gvr, ns.as_deref(), &name).await {
        Ok(obj) => Some(obj),
        Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => None,
        Err(e) => return Err(e),
    };
    if server_side {
        let force = if args.force_conflicts {
            "&force=true"
        } else {
            ""
        };
        let fm = args
            .field_manager
            .clone()
            .unwrap_or_else(|| "kubectl-oxide".into());
        let path = format!(
            "{}?fieldManager={}{force}",
            def.gvr.object_path(ns.as_deref(), &name),
            crate::resource::encode_segment(&fm)
        );
        let applied = client
            .patch_typed(
                &path,
                "application/apply-patch+yaml",
                crate::yaml::to_string(&obj)?.into_bytes(),
            )
            .await?;
        result_line(
            def,
            &applied,
            if existing.is_some() {
                "configured"
            } else {
                "created"
            },
            opts,
        );
        return Ok(());
    }
    if args.force && existing.is_some() {
        // apply --force: delete and recreate (immutable-field
        // changes), surfacing delete errors (#122).
        client.delete(&def.gvr, ns.as_deref(), &name).await?;
        // Wait briefly for the name to free up.
        for _ in 0..60 {
            match client.get(&def.gvr, ns.as_deref(), &name).await {
                Ok(_) => {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                Err(_) => break,
            }
        }
        let mut obj = obj;
        if !obj.get("metadata").map(|m| m.is_object()).unwrap_or(false) {
            obj["metadata"] = json!({});
        }
        if !obj
            .pointer("/metadata/annotations")
            .map(|a| a.is_object())
            .unwrap_or(false)
        {
            obj["metadata"]["annotations"] = json!({});
        }
        obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
            Value::String(serde_json::to_string(&obj)?);
        let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
        result_line(def, &created, "created", opts);
        return Ok(());
    }
    apply_one_client(opts, def, ns.as_deref(), &name, obj, existing, client).await
}

async fn apply_one_client(
    opts: &GlobalOpts,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    mut obj: Value,
    existing: Option<Value>,
    client: &KubeClient,
) -> Result<()> {
    // Client-side apply: three-way merge against the
    // last-applied-configuration annotation, like kubectl.
    let manifest_json = serde_json::to_string(&obj)?;
    if !obj.get("metadata").map(|m| m.is_object()).unwrap_or(false) {
        obj["metadata"] = json!({});
    }
    if !obj
        .pointer("/metadata/annotations")
        .map(|a| a.is_object())
        .unwrap_or(false)
    {
        obj["metadata"]["annotations"] = json!({});
    }
    obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
        Value::String(manifest_json);
    match existing {
        None => {
            let created = client.create(&def.gvr, ns, obj).await?;
            result_line(def, &created, "created", opts);
        }
        Some(current) => {
            let original: Value = current
                .pointer("/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration")
                .and_then(|v| v.as_str())
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(json!({}));
            let mut patch = three_way_patch(&original, &obj, &current);
            // Never patch server-owned fields.
            if let Some(meta) = patch.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                for key in [
                    "uid",
                    "resourceVersion",
                    "creationTimestamp",
                    "generation",
                    "managedFields",
                ] {
                    meta.remove(key);
                }
            }
            if let Some(map) = patch.as_object_mut() {
                map.remove("status");
            }
            let patched = client.merge_patch(&def.gvr, ns, name, patch).await?;
            result_line(def, &patched, "configured", opts);
        }
    }
    Ok(())
}

/// Prune allowlist by group+resource: a CRD that happens to be
/// named `deployments` in another group is not a Deployment and
/// must not be pruned.
pub(crate) fn prune_allowlisted(gvr: &Gvr) -> bool {
    matches!(
        (gvr.group.as_str(), gvr.resource.as_str()),
        (
            "",
            "configmaps" | "services" | "persistentvolumeclaims" | "serviceaccounts"
        ) | (
            "apps",
            "deployments" | "daemonsets" | "statefulsets" | "replicasets"
        ) | ("batch", "jobs" | "cronjobs")
            | ("networking.k8s.io", "ingresses" | "networkpolicies")
            | ("rbac.authorization.k8s.io", "roles" | "rolebindings")
            | ("autoscaling", "horizontalpodautoscalers")
            | ("policy", "poddisruptionbudgets")
    )
}

pub(crate) async fn prune_applied(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<()> {
    // Delete objects matching the selector whose kind/name/namespace
    // is not in the applied set, per resource type present.
    // Prune scope is each applied object's own namespace, never
    // the -n/context namespace alone: manifests pinned to prod
    // must not prune selector matches in default. Distinct
    // group/version/resource triples are distinct kinds even when
    // the plural collides.
    let mut kinds: Vec<(ResourceDef, Option<String>)> = Vec::new();
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for manifest in manifests {
        if let Ok(def) = def_for_object(client, manifest).await {
            let ns = object_ns(opts, client, &def, manifest);
            keep.insert(format!(
                "{}/{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                ns.clone().unwrap_or_default(),
                obj_name(manifest)
            ));
            if !kinds.iter().any(|(k, kns)| k.gvr == def.gvr && *kns == ns) {
                kinds.push((def, ns));
            }
        }
    }
    for (def, ns) in kinds {
        if !prune_allowlisted(&def.gvr) {
            eprintln!(
                "warning: skipping prune for {} (not in allowlist)",
                def.gvr.resource
            );
            continue;
        }
        let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
        for obj in objects {
            let key = format!(
                "{}/{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            if !keep.contains(&key) {
                let delete_ns = if def.namespaced {
                    Some(obj_namespace(&obj))
                } else {
                    None
                };
                if is_client_dry(opts) {
                    println!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                } else if is_server_dry(opts) {
                    client
                        .raw_request(
                            "DELETE",
                            &format!(
                                "{}?dryRun=All",
                                def.gvr.object_path(delete_ns, obj_name(&obj))
                            ),
                            Some(json!({
                                "kind": "DeleteOptions", "apiVersion": "v1",
                                "propagationPolicy": "Background", "dryRun": ["All"]
                            })),
                        )
                        .await?;
                    println!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                } else {
                    client.delete(&def.gvr, delete_ns, obj_name(&obj)).await?;
                    println!(
                        "{}/{} pruned",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn cmd_replace(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Replace(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let manifests = load_manifests_async(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to replace");
    }
    let client = connect_optional_client_dry(opts).await?;
    let force = args.force;
    // Preflight every manifest before replacing any (a nameless
    // or unknown-kind document N must not leave 1..N replaced,
    // and --force must never delete an unnamed object).
    let mut prepared: Vec<(ResourceDef, Option<String>, Value)> = Vec::new();
    for obj in &manifests {
        let def = def_for_object_optional(client.as_ref(), obj).await?;
        check_manifest_namespace(opts, &def, obj)?;
        if obj_name(obj).is_empty() {
            bail!(
                "error: {} object has no metadata.name",
                crate::types::KubeObject::parse(obj)
                    .kind
                    .unwrap_or("manifest")
            );
        }
        let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
        prepared.push((def, ns, obj.clone()));
    }
    for (def, ns, mut obj) in prepared {
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if is_client_dry(opts) {
            result_line(&def, &obj, "replaced (dry run)", opts);
            continue;
        }
        // Non-client-dry paths always have a client
        // (connect_optional_client_dry guarantees it).
        let Some(client) = client.as_ref() else {
            bail!("error: no kubeconfig available (only --dry-run=client works offline)");
        };
        // Server dry-run validates via a dry PUT even for --force:
        // a dry delete+create would either persist nothing to create
        // against or fail AlreadyExists on the live object.
        if force && !is_server_dry(opts) {
            // Surface RBAC/delete failures instead of masking
            // them as AlreadyExists on the create (#121).
            match client.delete(&def.gvr, ns.as_deref(), &name).await {
                Ok(()) => {}
                Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => {}
                Err(e) => return Err(e),
            }
            let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
            result_line(&def, &created, "replaced", opts);
            continue;
        }
        match client.get(&def.gvr, ns.as_deref(), &name).await {
            Ok(existing) => {
                if let Some(rv) = crate::types::KubeObject::parse(&existing)
                    .metadata
                    .resource_version
                {
                    obj["metadata"]["resourceVersion"] = Value::String(rv.to_string());
                }
            }
            Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => {}
            Err(e) => return Err(e),
        }
        let replaced = replace_maybe_dry(opts, client, &def, ns.as_deref(), &name, obj).await?;
        result_line(&def, &replaced, &dry_verb(opts, "replaced"), opts);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_allowlist_matches_upstream_kinds() {
        assert!(prune_allowlisted(&Gvr::new("", "v1", "configmaps")));
        assert!(prune_allowlisted(&Gvr::new("apps", "v1", "deployments")));
        assert!(prune_allowlisted(&Gvr::new(
            "rbac.authorization.k8s.io",
            "v1",
            "roles"
        )));
        // Secrets and cluster-scoped kinds are never pruned.
        assert!(!prune_allowlisted(&Gvr::new("", "v1", "secrets")));
        assert!(!prune_allowlisted(&Gvr::new("", "v1", "namespaces")));
        assert!(!prune_allowlisted(&Gvr::new(
            "example.com",
            "v1",
            "widgets"
        )));
    }
}
