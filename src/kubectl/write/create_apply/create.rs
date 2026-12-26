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
            "namespace" | "ns" => return create_namespace(opts).await,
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
            "token" => return create_token(opts, args).await,
            other => bail!("error: unknown create type \"{other}\""),
        }
    }
    create_from_manifests(opts).await
}

async fn create_namespace(opts: &GlobalOpts) -> Result<()> {
    let name = opts.rest.get(1).cloned().unwrap_or_default();
    if name.is_empty() {
        bail!("error: You must specify a namespace name.");
    }
    let client = connect_optional_client_dry(opts).await?;
    let obj = json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":name}});
    let def = resolve_def_optional(client.as_ref(), "namespaces").await?;
    let created = create_maybe_dry_optional(opts, client.as_ref(), &def, None, obj).await?;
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

async fn create_token(opts: &GlobalOpts, args: &super::typed::CreateArgs) -> Result<()> {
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
    Ok(())
}

async fn create_from_manifests(opts: &GlobalOpts) -> Result<()> {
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
    let (data, binary_data) = create_generator_data(kind, args)?;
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

fn create_generator_data(
    kind: &str,
    args: &super::typed::CreateArgs,
) -> Result<(
    serde_json::Map<String, Value>,
    serde_json::Map<String, Value>,
)> {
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
                create_source_file(kind, file, &mut data, &mut binary_data)?;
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
    Ok((data, binary_data))
}

fn read_create_file_capped(path: &std::path::Path) -> Result<Vec<u8>> {
    const MAX: u64 = 16 * 1024 * 1024;
    crate::fsutil::read_bytes_capped(path, MAX).ok_or_else(|| {
        anyhow::anyhow!(
            "error: cannot read {} (missing, not a regular file, or over {MAX} bytes)",
            path.display()
        )
    })
}

fn insert_create_bytes(
    kind: &str,
    data: &mut serde_json::Map<String, Value>,
    binary_data: &mut serde_json::Map<String, Value>,
    key: String,
    bytes: Vec<u8>,
) {
    match String::from_utf8(bytes.clone()) {
        Ok(text) if kind != "secret" => {
            binary_data.remove(&key);
            data.insert(key, Value::String(text));
        }
        _ => {
            // Binary values (and Secret values, whose string
            // form is base64-encoded later) ride in binary_data
            // pre-encoded and are merged in the manifest builder.
            data.remove(&key);
            binary_data.insert(key, Value::String(base64_encode(&bytes)));
        }
    }
}

fn create_source_file(
    kind: &str,
    file: &str,
    data: &mut serde_json::Map<String, Value>,
    binary_data: &mut serde_json::Map<String, Value>,
) -> Result<()> {
    // --from-file=[key=]path; path may be a directory
    // (each regular file becomes a key) and content
    // may be binary (ConfigMap binaryData / Secret
    // base64). Reads are capped + FIFO-safe (#121).
    match file.split_once('=') {
        Some((k, p)) => {
            insert_create_bytes(
                kind,
                data,
                binary_data,
                k.to_string(),
                read_create_file_capped(std::path::Path::new(p))?,
            );
        }
        None => {
            let path = std::path::Path::new(file);
            if path.is_dir() {
                let mut entries: Vec<_> = std::fs::read_dir(path)?.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for entry in entries {
                    let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
                    if is_file {
                        insert_create_bytes(
                            kind,
                            data,
                            binary_data,
                            entry.file_name().to_string_lossy().into_owned(),
                            read_create_file_capped(&entry.path())?,
                        );
                    }
                }
            } else {
                let key = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                insert_create_bytes(kind, data, binary_data, key, read_create_file_capped(path)?);
            }
        }
    }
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
