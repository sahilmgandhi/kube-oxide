// SPDX-License-Identifier: Apache-2.0
//! `kustomize` build (patches, generators, replacements,
//! components) and `create` workload generators.

use super::*;

mod build;
pub(crate) use build::*;

/// Split a kustomize fieldPath: dots separate segments except inside
/// [key=value] list selectors.
pub(crate) fn parse_field_path(field: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for c in field.chars() {
        match c {
            '[' => {
                depth += 1;
                cur.push(c);
            }
            ']' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            '.' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    // `metadata.annotations.[replaced.host]`: a bracketed segment
    // with dots and no `=` is one literal key, not "[replaced.host]"
    // (#119). `[name=web]` list selectors keep their brackets.
    out.into_iter()
        .map(|seg| {
            if let Some(inner) = seg.strip_circumfix('[', ']')
                && inner.contains('.')
                && !inner.contains('=')
            {
                inner.to_string()
            } else {
                seg
            }
        })
        .collect()
}

fn selector_match(segment: &str) -> Option<(&str, &str)> {
    segment
        .strip_prefix('[')?
        .strip_suffix(']')?
        .split_once('=')
}

pub(crate) fn get_field_path<'a>(doc: &'a Value, field: &str) -> Option<&'a Value> {
    let mut current = doc;
    for segment in parse_field_path(field) {
        current = match current {
            Value::Array(arr) => {
                if let Some((k, v)) = selector_match(&segment) {
                    arr.iter().find(|item| {
                        item.get(k).and_then(|x| x.as_str()) == Some(v)
                            || item
                                .pointer(&format!("/{}", k.replace('.', "/")))
                                .and_then(|x| x.as_str())
                                == Some(v)
                    })?
                } else {
                    arr.get(segment.parse::<usize>().ok()?)?
                }
            }
            Value::Object(map) => map.get(&segment)?,
            _ => return None,
        };
    }
    Some(current)
}

pub(crate) fn set_field_path(doc: &mut Value, field: &str, value: Value) {
    let segments = parse_field_path(field);
    if segments.is_empty() {
        return;
    }
    fn descend<'a>(current: &'a mut Value, segment: &str) -> Option<&'a mut Value> {
        match current {
            Value::Array(arr) => {
                if let Some((k, v)) = selector_match(segment) {
                    arr.iter_mut()
                        .find(|item| item.get(k).and_then(|x| x.as_str()) == Some(v))
                } else {
                    segment
                        .parse::<usize>()
                        .ok()
                        .and_then(move |i| arr.get_mut(i))
                }
            }
            Value::Object(map) => Some(map.entry(segment.to_string()).or_insert_with(|| json!({}))),
            _ => None,
        }
    }
    let mut current = doc;
    for segment in &segments[..segments.len() - 1] {
        match descend(current, segment) {
            Some(next) => current = next,
            None => return,
        }
    }
    let last = &segments[segments.len() - 1];
    match current {
        Value::Array(arr) => {
            if let Some((k, v)) = selector_match(last) {
                if let Some(item) = arr
                    .iter_mut()
                    .find(|item| item.get(k).and_then(|x| x.as_str()) == Some(v))
                {
                    *item = value;
                }
            } else if let Ok(i) = last.parse::<usize>()
                && let Some(item) = arr.get_mut(i)
            {
                *item = value;
            }
        }
        Value::Object(map) => {
            map.insert(last.clone(), value);
        }
        _ => {}
    }
}

/// Read a kustomization/resource/generator/patch file with a
/// size cap and FIFO-safe open: an untrusted tree must not OOM
/// or hang the build on a huge or planted non-regular file.
pub(crate) fn read_kustomize_text(path: &std::path::Path) -> Result<String> {
    const MAX_KUSTOMIZE_FILE_BYTES: u64 = 64 * 1024 * 1024;
    crate::fsutil::read_text_capped(path, MAX_KUSTOMIZE_FILE_BYTES).ok_or_else(|| {
        anyhow::anyhow!(
            "error: cannot read {} (missing, not a regular file, invalid UTF-8, or over {MAX_KUSTOMIZE_FILE_BYTES} bytes)",
            crate::ui::clean_text(&path.display().to_string())
        )
    })
}

pub(crate) fn kustomize_build(dir: &std::path::Path) -> Result<Vec<Value>> {
    let root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut visited = std::collections::HashSet::new();
    kustomize_build_inner(dir, &root, &mut visited, 0)
}

pub(crate) fn kustomize_build_inner(
    dir: &std::path::Path,
    root: &std::path::Path,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
) -> Result<Vec<Value>> {
    if depth > 16 {
        bail!("error: kustomization nesting too deep (cycle?)");
    }
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical.clone()) {
        bail!("error: kustomization cycle at {}", dir.display());
    }
    // Load restrictor: files must stay under the root or under this
    // kustomization's own directory (a ../base's files live outside
    // the overlay root but inside the base). Directory references
    // (../base, ../components) are allowed like kubectl kustomize.
    let own_dir = canonical.clone();
    let check_contained = |path: &std::path::Path| -> Result<()> {
        let canon = path
            .canonicalize()
            .map_err(|e| anyhow::anyhow!("error: {}: {e}", path.display()))?;
        if !canon.starts_with(root) && !canon.starts_with(&own_dir) {
            bail!(
                "error: {} is outside the kustomization root {}",
                path.display(),
                root.display()
            );
        }
        Ok(())
    };
    let kust_path = ["kustomization.yaml", "kustomization.yml", "Kustomization"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.exists())
        .ok_or_else(|| anyhow::anyhow!("error: no kustomization file in {}", dir.display()))?;
    let kust: Value = crate::yaml::from_str(&read_kustomize_text(&kust_path)?)?;
    let mut load = KustomizeLoad::default();
    kustomize_load_components_resources(
        &kust,
        dir,
        root,
        visited,
        depth,
        &check_contained,
        &mut load,
    )?;
    let KustomizeLoad {
        mut docs,
        components,
    } = load;
    if docs.len() > 100_000 {
        bail!(
            "error: kustomization produces too many resources ({})",
            docs.len()
        );
    }
    // Component transformers apply to the whole accumulated
    // build (parent resources included), in listed order,
    // before this kustomization's own pipeline (#145).
    for component in &components {
        kustomize_apply_pipeline(&component.kust, &component.dir, root, &mut docs)?;
    }
    kustomize_apply_pipeline(&kust, dir, root, &mut docs)?;
    visited.remove(&canonical);
    Ok(docs)
}

/// Strategic-merge style deep merge: objects merge, named lists
/// merge by name, $patch: delete removes.
pub fn strategic_merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, patch_val) in patch_map {
                if key == "$patch" {
                    continue;
                }
                if patch_val.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                    base_map.remove(key);
                    continue;
                }
                if patch_val.get("$patch").and_then(|v| v.as_str()) == Some("replace") {
                    let mut replaced = patch_val.clone();
                    if let Some(m) = replaced.as_object_mut() {
                        m.remove("$patch");
                    }
                    base_map.insert(key.clone(), replaced);
                    continue;
                }
                match base_map.get_mut(key) {
                    Some(existing) => strategic_merge(existing, patch_val),
                    None => {
                        base_map.insert(key.clone(), patch_val.clone());
                    }
                }
            }
        }
        (Value::Array(base_arr), Value::Array(patch_arr)) => {
            let named = patch_arr
                .iter()
                .all(|v| v.get("name").and_then(|n| n.as_str()).is_some());
            if named && !patch_arr.is_empty() {
                for patch_item in patch_arr {
                    let name = patch_item
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("");
                    if patch_item.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                        base_arr.retain(|v| v.get("name").and_then(|n| n.as_str()) != Some(name));
                        continue;
                    }
                    if patch_item.get("$patch").and_then(|v| v.as_str()) == Some("replace") {
                        let mut replaced = patch_item.clone();
                        if let Some(m) = replaced.as_object_mut() {
                            m.remove("$patch");
                        }
                        match base_arr
                            .iter_mut()
                            .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                        {
                            Some(existing) => *existing = replaced,
                            None => base_arr.push(replaced),
                        }
                        continue;
                    }
                    match base_arr
                        .iter_mut()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                    {
                        Some(existing) => strategic_merge(existing, patch_item),
                        None => base_arr.push(patch_item.clone()),
                    }
                }
            } else {
                *base_arr = patch_arr.clone();
            }
        }
        (base, patch) => *base = patch.clone(),
    }
}

/// JSON6902 ops: add/replace/remove on JSON pointers. Invalid
/// ops are skipped whole, never partially applied to the wrong
/// element: a non-numeric array segment used to fall back to
/// index 0, `remove /arr/-` used to append, and `replace` on a
/// missing key used to insert.
pub fn apply_json6902(doc: &mut Value, ops: &Value) {
    let Some(ops) = ops.as_array() else { return };
    for op in ops {
        let kind = op.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let path = op.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(kind, "add" | "replace" | "remove") {
            continue;
        }
        if kind != "remove" && op.get("value").is_none() {
            continue;
        }
        let value = op.get("value").cloned().unwrap_or(Value::Null);
        // RFC 6901: "" is the whole document (unsupported here),
        // otherwise the pointer must start with '/'. Empty
        // segments are real keys, not separators to drop.
        if !path.starts_with('/') {
            continue;
        }
        let segments_owned: Vec<String> = path[1..]
            .split('/')
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect();
        let segments: Vec<&str> = segments_owned.iter().map(|s| s.as_str()).collect();
        if segments.len() > 128
            || segments
                .iter()
                .any(|s| s.parse::<usize>().map(|i| i > 10_000).unwrap_or(false))
        {
            continue;
        }
        let (last, parents) = segments.split_last().unwrap();
        fn descend<'a>(current: &'a mut Value, parents: &[&str]) -> Option<&'a mut Value> {
            let Some((segment, rest)) = parents.split_first() else {
                return Some(current);
            };
            let next = match current {
                Value::Object(map) => map.get_mut(*segment)?,
                Value::Array(arr) => {
                    let idx: usize = segment.parse().ok()?;
                    arr.get_mut(idx)?
                }
                _ => return None,
            };
            descend(next, rest)
        }
        let Some(current) = descend(doc, parents) else {
            continue;
        };
        match current {
            Value::Object(map) => match kind {
                "remove" => {
                    map.remove(*last);
                }
                // replace requires the key to exist; add may create.
                "replace" if !map.contains_key(*last) => {}
                _ => {
                    map.insert(last.to_string(), value);
                }
            },
            Value::Array(arr) => {
                if *last == "-" {
                    if kind == "add" {
                        arr.push(value);
                    }
                } else if let Ok(idx) = last.parse::<usize>() {
                    match kind {
                        "remove" if idx < arr.len() => {
                            arr.remove(idx);
                        }
                        "add" if idx <= arr.len() => arr.insert(idx, value),
                        "replace" if idx < arr.len() => arr[idx] = value,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) async fn cmd_kustomize(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Kustomize(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let dir = args.dir.clone().unwrap_or_else(|| ".".into());
    let docs = kustomize_build(std::path::Path::new(&dir))?;
    for (i, doc) in docs.iter().enumerate() {
        if i > 0 {
            println!("---");
        }
        print!("{}", crate::yaml::to_string(doc)?);
    }
    Ok(())
}

/// kubectl `-o go-template`: full Go-template semantics via the
/// Helm renderer (if/with/range/else, pipelines, variables,
/// printf), with `<no value>` for missing keys like Go's default
/// missingkey mode. A malformed template is an error, not
/// silently echoed or partially rendered.
pub fn go_template(template: &str, value: &Value) -> Result<String> {
    crate::helm::Renderer::go_template().render(template, value)
}

pub(crate) fn parse_port(value: &str, flag: &str) -> Result<i64> {
    let port: i64 = value
        .parse()
        .map_err(|_| anyhow::anyhow!("error: invalid {flag} value \"{value}\""))?;
    if !(1..=65535).contains(&port) {
        bail!("error: {flag} must be between 1 and 65535");
    }
    Ok(port)
}

/// Container name for `create` generators (#137): deployment
/// containers are named after the image basename upstream
/// (`--image=ghcr.io/org/busybox:1.36` -> `busybox`), other
/// kinds after the resource name.
pub(crate) fn create_container_name(kind: &str, name: &str, image: &str) -> String {
    if !matches!(kind, "deployment" | "deploy") {
        return name.to_string();
    }
    let base = image
        .split('@')
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    let sanitized: String = base
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let sanitized = sanitized.trim_matches('-');
    if sanitized.is_empty() {
        name.to_string()
    } else {
        sanitized.to_string()
    }
}

pub(crate) async fn cmd_create_workload(opts: &GlobalOpts, kind: &str) -> Result<()> {
    // create svc clusterip|nodeport|loadbalancer|externalname NAME
    let (svc_subtype, name_idx) = if matches!(kind, "service" | "svc")
        && matches!(
            opts.rest.get(1).map(|s| s.to_lowercase()).as_deref(),
            Some("clusterip" | "nodeport" | "loadbalancer" | "externalname")
        ) {
        (opts.rest[1].to_lowercase(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    if name.is_empty() {
        bail!("error: You must specify a name.");
    }
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // Invalid generator flags error instead of silently defaulting
    // (a typo'd --port must not expose port 80, a missing --image
    // must not deploy nginx).
    let flags = parse_create_workload_flags(kind, args, &svc_subtype)?;
    // `create job --from=cronjob/...` must read the CronJob, so
    // it connects even under --dry-run=client (like kubectl);
    // every other generator previews fully offline (#51/#106).
    let client = if kind == "job" && args.from.is_some() {
        Some(connect(opts).await?)
    } else {
        connect_optional_client_dry(opts).await?
    };
    let mut container = json!({
        "name": create_container_name(kind, &name, &flags.image),
        "image": flags.image
    });
    if let Some(port) = flags.port_flag
        && matches!(kind, "deployment" | "deploy" | "job" | "cronjob" | "cj")
    {
        container["ports"] = json!([{"containerPort": port}]);
    }
    if matches!(kind, "deployment" | "deploy" | "job" | "cronjob" | "cj")
        && !args.command_args.is_empty()
    {
        container["command"] = json!(args.command_args);
    }
    // create job NAME --from=cronjob/CJ: copy the CronJob's jobTemplate.
    if create_job_from_cronjob(opts, kind, args, &client, &name).await? {
        return Ok(());
    }
    let (resource, obj) = create_workload_manifest(WorkloadSpec {
        kind,
        name: &name,
        container,
        replicas: flags.replicas,
        schedule: &flags.schedule,
        tcp_ports: &flags.tcp_ports,
        svc_subtype: &svc_subtype,
        port: flags.port,
        node_port: flags.node_port,
        args,
    });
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

struct CreateWorkloadFlags {
    image: String,
    replicas: i64,
    port_flag: Option<i64>,
    port: i64,
    schedule: String,
    node_port: Option<i64>,
    tcp_ports: Vec<(i64, i64)>,
}

fn parse_create_workload_flags(
    kind: &str,
    args: &super::typed::CreateArgs,
    svc_subtype: &str,
) -> Result<CreateWorkloadFlags> {
    let image = match &args.image {
        Some(image) if !image.is_empty() => image.clone(),
        _ if matches!(kind, "deployment" | "deploy" | "job" | "cronjob" | "cj")
            && args.from.is_none() =>
        {
            bail!("error: --image is required")
        }
        _ => String::new(),
    };
    let replicas: i64 = match &args.replicas {
        Some(v) => {
            let n: i64 = v
                .parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --replicas value \"{v}\""))?;
            if n < 0 {
                bail!("error: --replicas must be >= 0");
            }
            n
        }
        None => 1,
    };
    let port_flag = args
        .port
        .as_deref()
        .map(|v| parse_port(v, "--port"))
        .transpose()?;
    let port: i64 = port_flag.unwrap_or(80);
    let schedule = match &args.schedule {
        Some(schedule) if !schedule.is_empty() => schedule.clone(),
        _ if matches!(kind, "cronjob" | "cj") => bail!("error: --schedule is required"),
        _ => String::new(),
    };
    if svc_subtype == "externalname" && args.external_name.as_deref().is_none_or(|v| v.is_empty()) {
        bail!("error: --external-name is required");
    }
    let node_port = args
        .node_port
        .as_deref()
        .map(|v| parse_port(v, "--node-port"))
        .transpose()?;
    let mut tcp_ports: Vec<(i64, i64)> = Vec::new();
    for tcp in &args.tcp {
        let (p, target) = match tcp.split_once(':') {
            Some((p, target)) => (parse_port(p, "--tcp")?, parse_port(target, "--tcp")?),
            None => {
                let p = parse_port(tcp, "--tcp")?;
                (p, p)
            }
        };
        tcp_ports.push((p, target));
    }
    Ok(CreateWorkloadFlags {
        image,
        replicas,
        port_flag,
        port,
        schedule,
        node_port,
        tcp_ports,
    })
}

async fn create_job_from_cronjob(
    opts: &GlobalOpts,
    kind: &str,
    args: &super::typed::CreateArgs,
    client: &Option<KubeClient>,
    name: &str,
) -> Result<bool> {
    if kind == "job"
        && let Some(from) = &args.from
    {
        let cj_name = from
            .strip_prefix("cronjob/")
            .or_else(|| from.strip_prefix("cj/"))
            .ok_or_else(|| anyhow::anyhow!("error: --from must be cronjob/<name>"))?;
        let Some(client) = client.as_ref() else {
            bail!(
                "error: create job --from requires a cluster connection (cannot read the cronjob offline)"
            );
        };
        let def = resolve_def(client, "cronjobs").await?;
        let ns = scope_ns(opts, client, &def).map(|s| s.to_string());
        let cj = client.get(&def.gvr, ns.as_deref(), cj_name).await?;
        let spec = cj
            .pointer("/spec/jobTemplate/spec")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("error: cronjob {cj_name} has no jobTemplate"))?;
        let mut metadata = json!({
            "name": name,
            "annotations": {"cronjob.kubernetes.io/instantiate": "manual"}
        });
        // ownerReferences to the CronJob, like kubectl (#121).
        let mut owner = json!({
            "apiVersion": "batch/v1", "kind": "CronJob", "name": cj_name,
            "controller": true, "blockOwnerDeletion": true
        });
        if let Some(uid) = cj.pointer("/metadata/uid").and_then(|v| v.as_str()) {
            owner["uid"] = json!(uid);
        }
        metadata["ownerReferences"] = json!([owner]);
        let obj = json!({
            "apiVersion": "batch/v1", "kind": "Job",
            "metadata": metadata,
            "spec": spec
        });
        let job_def = resolve_def(client, "jobs").await?;
        let created = create_maybe_dry(opts, client, &job_def, ns.as_deref(), obj).await?;
        result_line(
            &job_def,
            &created,
            if opts.dry_run.is_some() {
                "created (dry run)"
            } else {
                "created"
            },
            opts,
        );
        return Ok(true);
    }
    Ok(false)
}

/// Validated `create` generator inputs for one workload/service.
struct WorkloadSpec<'a> {
    kind: &'a str,
    name: &'a str,
    container: Value,
    replicas: i64,
    schedule: &'a str,
    tcp_ports: &'a [(i64, i64)],
    svc_subtype: &'a str,
    port: i64,
    node_port: Option<i64>,
    args: &'a super::typed::CreateArgs,
}

fn create_workload_manifest(spec: WorkloadSpec<'_>) -> (&'static str, Value) {
    let WorkloadSpec {
        kind,
        name,
        container,
        replicas,
        schedule,
        tcp_ports,
        svc_subtype,
        port,
        node_port,
        args,
    } = spec;
    let (resource, obj) = match kind {
        "deployment" | "deploy" => (
            "deployments",
            json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {"name": name, "labels": {"app": name}},
                "spec": {"replicas": replicas,
                         "selector": {"matchLabels": {"app": name}},
                         "template": {"metadata": {"labels": {"app": name}},
                                      "spec": {"containers": [container]}}}
            }),
        ),
        "job" => (
            "jobs",
            json!({
                "apiVersion": "batch/v1", "kind": "Job",
                "metadata": {"name": name},
                "spec": {"template": {"spec": {"containers": [container], "restartPolicy": "Never"}}}
            }),
        ),
        "cronjob" | "cj" => (
            "cronjobs",
            json!({
                "apiVersion": "batch/v1", "kind": "CronJob",
                "metadata": {"name": name},
                "spec": {"schedule": schedule,
                         "jobTemplate": {"spec": {"template": {"spec": {
                             "containers": [container], "restartPolicy": "OnFailure"}}}}}
            }),
        ),
        _ => {
            let mut ports: Vec<Value> = Vec::new();
            for (p, target) in tcp_ports {
                // Multi-port Services require a name per port
                // (#121); kubectl names them "<port>-<target>".
                ports.push(json!({
                    "name": format!("{p}-{target}"),
                    "port": p, "targetPort": target, "protocol": "TCP"
                }));
            }
            if ports.is_empty() && svc_subtype != "externalname" {
                ports.push(json!({"port": port, "targetPort": port}));
            }
            if let Some(node_port) = node_port {
                if let Some(first) = ports.first_mut() {
                    first["nodePort"] = json!(node_port);
                } else {
                    ports.push(json!({"port": port, "targetPort": port, "nodePort": node_port}));
                }
            }
            let svc_type = match svc_subtype {
                "nodeport" => "NodePort",
                "loadbalancer" => "LoadBalancer",
                "externalname" => "ExternalName",
                _ => "ClusterIP",
            };
            let mut spec = json!({"type": svc_type, "selector": {"app": name}});
            if !ports.is_empty() {
                spec["ports"] = json!(ports);
            }
            if svc_subtype == "externalname" {
                spec["externalName"] = json!(args.external_name.clone().unwrap_or_default());
                if let Some(map) = spec.as_object_mut() {
                    map.remove("selector");
                }
            }
            if let Some(cluster_ip) = &args.clusterip {
                spec["clusterIP"] = json!(cluster_ip);
            }
            (
                "services",
                json!({
                    "apiVersion": "v1", "kind": "Service",
                    "metadata": {"name": name, "labels": {"app": name}},
                    "spec": spec
                }),
            )
        }
    };
    (resource, obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_deploy_container_name_from_image_137() {
        // #137 exact: deployment container is the image
        // basename, not the deployment name.
        assert_eq!(
            create_container_name("deploy", "web", "ghcr.io/org/busybox:1.36"),
            "busybox"
        );
        assert_eq!(
            create_container_name("deployment", "web", "busybox@sha256:abc"),
            "busybox"
        );
        assert_eq!(
            create_container_name("deployment", "web", "reg.example:5000/My_App.Server:v1"),
            "my-app-server"
        );
        // Other kinds keep the resource name.
        assert_eq!(create_container_name("job", "web", "busybox:1"), "web");
    }

    #[test]
    fn field_paths_and_merge() {
        let mut doc = serde_json::json!({"spec":{"containers":[{"name":"a","image":"x:1"}]}});
        assert_eq!(
            get_field_path(&doc, "spec.containers.[name=a].image").unwrap(),
            "x:1"
        );
        set_field_path(
            &mut doc,
            "spec.containers.0.image",
            Value::String("y:2".into()),
        );
        assert_eq!(doc["spec"]["containers"][0]["image"], "y:2");
        let mut base = serde_json::json!({"a":1,"b":{"c":2}});
        strategic_merge(&mut base, &serde_json::json!({"b":{"d":3}}));
        assert_eq!(base["b"]["c"], 2);
        assert_eq!(base["b"]["d"], 3);
    }

    #[test]
    fn json6902_invalid_ops_do_not_mutate_wrong_element() {
        let mut doc = serde_json::json!({"spec":{"containers":[
            {"name":"a","image":"x:1"},{"name":"b","image":"y:1"}]}});
        // Non-numeric array segment: not index 0.
        apply_json6902(
            &mut doc,
            &serde_json::json!([{"op":"replace","path":"/spec/containers/name/image","value":"evil"}]),
        );
        assert_eq!(doc["spec"]["containers"][0]["image"], "x:1");
        // remove /- must not append.
        apply_json6902(
            &mut doc,
            &serde_json::json!([{"op":"remove","path":"/spec/containers/-"}]),
        );
        assert_eq!(doc["spec"]["containers"].as_array().unwrap().len(), 2);
        // replace on a missing key must not insert; add may.
        apply_json6902(
            &mut doc,
            &serde_json::json!([{"op":"replace","path":"/spec/replicas","value":3}]),
        );
        assert!(doc["spec"].get("replicas").is_none());
        apply_json6902(
            &mut doc,
            &serde_json::json!([{"op":"add","path":"/spec/replicas","value":3}]),
        );
        assert_eq!(doc["spec"]["replicas"], 3);
        // Missing parent / no leading slash / missing value: no-op.
        apply_json6902(
            &mut doc,
            &serde_json::json!([
                {"op":"add","path":"/metadata/labels/app","value":"web"},
                {"op":"add","path":"spec/replicas","value":9},
                {"op":"add","path":"/spec/paused"}
            ]),
        );
        assert!(doc.get("metadata").is_none());
        assert_eq!(doc["spec"]["replicas"], 3);
        assert!(doc["spec"].get("paused").is_none());
    }

    #[test]
    fn absolute_directory_refs_rejected() {
        // An untrusted kustomization must not pull in an arbitrary
        // absolute directory (its resources/generated secrets would
        // then be emitted); relative ../base stays allowed.
        let root = crate::fsutil::private_temp_dir("kube-oxide-kust-test").unwrap();
        let outside = crate::fsutil::private_temp_dir("kube-oxide-kust-out").unwrap();
        std::fs::write(
            outside.path().join("kustomization.yaml"),
            "resources: [cm.yaml]\n",
        )
        .unwrap();
        std::fs::write(
            outside.path().join("cm.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: leaked}\n",
        )
        .unwrap();
        for field in ["resources", "components"] {
            std::fs::write(
                root.path().join("kustomization.yaml"),
                format!("{field}: [{}]\n", outside.path().display()),
            )
            .unwrap();
            assert!(
                kustomize_build(root.path()).is_err(),
                "{field} absolute ref must be rejected"
            );
        }
    }

    #[test]
    fn go_template_unclosed_and_printf_spaces() {
        let doc = serde_json::json!({"metadata":{"name":"web","labels":{"app":"web"}},"spec":{"replicas":3},"items":[{"name":"a"},{"name":"b"}]});
        // Malformed templates error like kubectl, not echo verbatim.
        assert!(go_template("hi {{.metadata.name", &doc).is_err());
        assert_eq!(
            go_template(
                "{{printf \"%s has %d replicas\" .metadata.name .spec.replicas}}",
                &doc
            )
            .unwrap(),
            "web has 3 replicas"
        );
        // if/with/range/pipelines/variables (previously rendered
        // as literal lookup text or empty).
        assert_eq!(
            go_template("{{if eq .spec.replicas 3}}three{{else}}other{{end}}", &doc).unwrap(),
            "three"
        );
        assert_eq!(
            go_template("{{with .metadata}}{{.name}}{{end}}", &doc).unwrap(),
            "web"
        );
        assert_eq!(
            go_template("{{range .items}}{{.name}},{{end}}", &doc).unwrap(),
            "a,b,"
        );
        assert_eq!(
            go_template("{{.metadata.name | printf \"%s!\"}}", &doc).unwrap(),
            "web!"
        );
        assert_eq!(
            go_template("{{$n := .metadata.name}}{{$n}}", &doc).unwrap(),
            "web"
        );
        // Missing key prints <no value> (Go default), deep
        // missing errors.
        assert_eq!(
            go_template("{{if .missing}}yes{{else}}no{{end}}", &doc).unwrap(),
            "no"
        );
        assert_eq!(
            go_template("{{range .missing}}x{{else}}empty{{end}}", &doc).unwrap(),
            "empty"
        );
        assert_eq!(
            go_template("{{with .missing}}x{{else}}none{{end}}", &doc).unwrap(),
            "none"
        );
        assert_eq!(
            go_template("{{range $i, $v := .items}}{{$i}}={{$v.name}};{{end}}", &doc).unwrap(),
            "0=a;1=b;"
        );
        assert_eq!(go_template("{{.items | len}}", &doc).unwrap(), "2");
        assert_eq!(
            go_template(
                "{{if and .metadata.name (eq .spec.replicas 3)}}ok{{end}}",
                &doc
            )
            .unwrap(),
            "ok"
        );
        assert_eq!(go_template("{{.missing}}", &doc).unwrap(), "<no value>");
        assert!(go_template("{{.missing.deep}}", &doc).is_err());
        assert!(parse_port("80", "--port").is_ok());
        assert!(parse_port("0", "--port").is_err());
        assert!(parse_port("70000", "--port").is_err());
        assert!(parse_port("http", "--port").is_err());
    }
    #[test]
    fn strategic_merge_patch_replace() {
        let mut base =
            serde_json::json!({"a": {"x": 1, "y": 2}, "l": [{"name": "c", "v": 1, "w": 2}]});
        strategic_merge(
            &mut base,
            &serde_json::json!({"a": {"$patch": "replace", "x": 9}, "l": [{"name": "c", "$patch": "replace", "v": 9}]}),
        );
        assert_eq!(
            base,
            serde_json::json!({"a": {"x": 9}, "l": [{"name": "c", "v": 9}]})
        );
    }
}
