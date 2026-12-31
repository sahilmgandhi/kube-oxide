use super::*;

/// `-c/--containers` selection for `set env|resources`:
/// unset or `*` selects every container.
pub(crate) fn container_selected(spec: Option<&str>, name: Option<&str>) -> bool {
    match spec {
        None => true,
        Some(spec) => spec
            .split(',')
            .any(|want| want == "*" || Some(want) == name),
    }
}

pub(crate) async fn cmd_set(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Set(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let sub = args.subcommand();
    // `set subject --user=alice` names a subject, not a
    // kubeconfig user (upstream's local flag shadows the
    // global): connecting with it would fail whenever alice
    // is not a kubeconfig user entry (#122).
    let client = if sub == "subject" {
        let mut connect_opts = opts.clone();
        connect_opts.user = None;
        connect(&connect_opts).await?
    } else {
        connect(opts).await?
    };
    let positional = args.args();
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to set.");
    }
    let (ty, rest) = parse_type_names(positional);
    let (mut names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    // set serviceaccount TYPE NAME SA: SA is the last positional.
    let mut service_account: Option<String> = None;
    if sub == "serviceaccount" {
        if names.len() != 2 {
            bail!("error: usage: set serviceaccount TYPE NAME SERVICEACCOUNT");
        }
        service_account = names.pop();
    }
    if names.is_empty() && !(sub == "env" && args.env_list() && args.env_all()) {
        bail!("error: You must specify a resource name.");
    }
    let def = resolve_def(&client, &ty).await?;
    if sub == "env" && args.env_list() {
        return set_env_list(opts, args, &client, &def, &names, &pairs).await;
    }
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    for name in &names {
        let ctx = SetCtx {
            opts,
            args,
            sub,
            client: &client,
            def: &def,
            ns: &ns,
            name,
            pairs: &pairs,
            service_account: &service_account,
        };
        set_one(&ctx).await?;
    }
    Ok(())
}

/// One `set` target shared by the subcommand helpers.
struct SetCtx<'a> {
    opts: &'a GlobalOpts,
    args: &'a super::typed::SetCommand,
    sub: &'a str,
    client: &'a KubeClient,
    def: &'a ResourceDef,
    ns: &'a Option<String>,
    name: &'a str,
    pairs: &'a [String],
    service_account: &'a Option<String>,
}

async fn set_one(ctx: &SetCtx<'_>) -> Result<()> {
    let (opts, args, sub, client, def, ns, name) = (
        ctx.opts, ctx.args, ctx.sub, ctx.client, ctx.def, ctx.ns, ctx.name,
    );
    let (pairs, service_account) = (ctx.pairs, ctx.service_account);
    let mut obj = client.get(&def.gvr, ns.as_deref(), name).await?;
    // Pod spec location: spec.template.spec for workloads, spec for pods.
    let pod_spec_ptr = pod_spec_pointer(&def.gvr.resource);
    set_validate_containers(args, &obj, pod_spec_ptr, name)?;
    let custom_patch = match sub {
        "selector" => Some(set_selector_patch(def, pairs, &obj)?),
        "subject" => Some(set_subject_patch(opts, args, ns, &obj)?),
        "serviceaccount" => Some(set_serviceaccount_patch(def, service_account)),
        "image" => {
            set_image(&mut obj, pod_spec_ptr, pairs)?;
            None
        }
        "env" => {
            set_env(args, &mut obj, pod_spec_ptr, pairs)?;
            None
        }
        "resources" => {
            set_resources(args, &mut obj, pod_spec_ptr);
            None
        }
        other => bail!(
            "error: unknown set subcommand \"{other}\" (image|env|resources|selector|subject|serviceaccount)"
        ),
    };
    let patch = if let Some(custom) = custom_patch {
        custom
    } else if def.gvr.resource == "pods" {
        json!({"spec": obj.get("spec").cloned().unwrap_or(json!({}))})
    } else if def.gvr.resource == "cronjobs" {
        json!({"spec": {"jobTemplate": {"spec": {"template": {"spec": obj
            .pointer(pod_spec_ptr)
            .cloned()
            .unwrap_or(json!({}))}}}}})
    } else {
        json!({"spec": {"template": {"spec": obj
            .pointer("/spec/template/spec")
            .cloned()
            .unwrap_or(json!({}))}}})
    };
    let replaced =
        merge_patch_maybe_dry(opts, client, def, ns.as_deref(), name, patch, Some(obj)).await?;
    result_line(
        def,
        &replaced,
        &dry_verb(opts, &format!("{sub} updated")),
        opts,
    );
    Ok(())
}

fn set_validate_containers(
    args: &super::typed::SetCommand,
    obj: &Value,
    pod_spec_ptr: &str,
    name: &str,
) -> Result<()> {
    if let Some(spec) = args.containers() {
        if spec.is_empty() || spec.split(',').any(|c| c.is_empty()) {
            bail!("error: flag -c/--containers needs a value");
        }
        let existing: Vec<&str> = obj
            .pointer(&format!("{pod_spec_ptr}/containers"))
            .and_then(|v| v.as_array())
            .map(|cs| {
                cs.iter()
                    .filter_map(|c| crate::types::Container::parse(c).name)
                    .collect()
            })
            .unwrap_or_default();
        for want in spec.split(',') {
            if want != "*" && !existing.contains(&want) {
                bail!("error: container {want} not found in {name}");
            }
        }
    }
    Ok(())
}

pub(crate) fn pod_spec_pointer(resource: &str) -> &'static str {
    match resource {
        "pods" => "/spec",
        "cronjobs" => "/spec/jobTemplate/spec/template/spec",
        _ => "/spec/template/spec",
    }
}

pub(crate) fn set_selector_patch(
    def: &ResourceDef,
    pairs: &[String],
    obj: &Value,
) -> Result<Value> {
    // #143: upstream set selector is Service-only, flat spec.selector.
    if def.kind != "Service" {
        bail!(
            "error: set selector is only supported for services, got {}",
            def.kind.to_lowercase()
        );
    }
    // set selector TYPE NAME 'app=web,tier=fe'
    let mut match_labels = serde_json::Map::new();
    for pair in pairs {
        for term in pair.split(',') {
            if let Some((k, v)) = term.trim().split_once('=') {
                match_labels.insert(k.trim().to_string(), json!(v.trim()));
            }
        }
    }
    if match_labels.is_empty() {
        bail!("error: set selector requires a label selector");
    }
    // Merge patch: null out selector keys being removed, or
    // the old selector leaks alongside the new one.
    if let Some(old) = obj.pointer("/spec/selector").and_then(|v| v.as_object()) {
        for key in old.keys() {
            if !match_labels.contains_key(key) {
                match_labels.insert(key.clone(), Value::Null);
            }
        }
    }
    Ok(json!({"spec": {"selector": match_labels}}))
}

pub(crate) fn set_subject_patch(
    opts: &GlobalOpts,
    args: &super::typed::SetCommand,
    ns: &Option<String>,
    obj: &Value,
) -> Result<Value> {
    // set subject rolebinding NAME --user/--group/--serviceaccount
    // #143: append to existing subjects (upstream), never revoke
    // everyone else on the binding.
    let mut subjects: Vec<Value> = obj
        .get("subjects")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let existing_len = subjects.len();
    if let Some(user) = &opts.user {
        for u in user.split(',').filter(|s| !s.is_empty()) {
            subjects.push(json!({"kind": "User", "name": u,
                "apiGroup": "rbac.authorization.k8s.io"}))
        }
    }
    for group in args.groups() {
        for g in group.split(',').filter(|s| !s.is_empty()) {
            subjects.push(json!({"kind": "Group", "name": g,
                "apiGroup": "rbac.authorization.k8s.io"}));
        }
    }
    for sa in args.serviceaccounts() {
        for entry in sa.split(',').filter(|s| !s.is_empty()) {
            let (sa_ns, sa_name) = match entry.split_once(':') {
                Some((ns, n)) => (Some(ns.to_string()), n.to_string()),
                None => (ns.clone(), entry.to_string()),
            };
            let mut subject = json!({"kind": "ServiceAccount", "name": sa_name});
            if let Some(sa_ns) = sa_ns {
                subject["namespace"] = json!(sa_ns);
            }
            subjects.push(subject);
        }
    }
    if subjects.len() == existing_len {
        bail!("error: set subject requires --user/--group/--serviceaccount");
    }
    // Dedupe (existing entries keep their position/form).
    let mut deduped: Vec<Value> = Vec::new();
    for s in subjects {
        if !deduped.contains(&s) {
            deduped.push(s);
        }
    }
    Ok(json!({"subjects": deduped}))
}

fn set_serviceaccount_patch(def: &ResourceDef, service_account: &Option<String>) -> Value {
    let sa = service_account.clone().unwrap_or_default();
    if def.gvr.resource == "pods" {
        json!({"spec": {"serviceAccountName": sa}})
    } else if def.gvr.resource == "cronjobs" {
        json!({"spec": {"jobTemplate": {"spec": {"template": {"spec": {
            "serviceAccountName": sa
        }}}}}})
    } else {
        json!({"spec": {"template": {"spec": {
            "serviceAccountName": sa
        }}}})
    }
}

pub(crate) fn set_image(obj: &mut Value, pod_spec_ptr: &str, pairs: &[String]) -> Result<()> {
    for pair in pairs {
        let Some((container, image)) = pair.split_once('=') else {
            bail!("error: invalid set image update \"{pair}\" (CONTAINER=IMAGE)");
        };
        // #137: a named container that matches nothing (in
        // containers or initContainers) is an error, not a
        // silent rc=0 "image updated" that changed nothing.
        let mut matched = false;
        for list in ["containers", "initContainers"] {
            if let Some(containers) = obj
                .pointer_mut(&format!("{pod_spec_ptr}/{list}"))
                .and_then(|v| v.as_array_mut())
            {
                for c in containers.iter_mut() {
                    if container == "*" || crate::types::Container::parse(c).name == Some(container)
                    {
                        matched = true;
                        if let Some(obj) = c.as_object_mut() {
                            obj.insert("image".into(), Value::String(image.into()));
                        }
                    }
                }
            }
        }
        if container != "*" && !matched {
            bail!("error: unable to find container named \"{container}\"");
        }
    }
    Ok(())
}

fn set_env(
    args: &super::typed::SetCommand,
    obj: &mut Value,
    pod_spec_ptr: &str,
    pairs: &[String],
) -> Result<()> {
    set_env_from(args, obj, pod_spec_ptr)?;
    set_env_pairs(args, obj, pod_spec_ptr, pairs);
    Ok(())
}

fn set_env_from(
    args: &super::typed::SetCommand,
    obj: &mut Value,
    pod_spec_ptr: &str,
) -> Result<()> {
    if let Some(from) = args.from() {
        // --from=configmap/NAME | secret/NAME -> envFrom
        let (kind, source_name) = from.split_once('/').ok_or_else(|| {
            anyhow::anyhow!("error: --from must be configmap/NAME or secret/NAME")
        })?;
        let env_from = match kind {
            "configmap" | "cm" => {
                json!({"configMapRef": {"name": source_name}})
            }
            "secret" => json!({"secretRef": {"name": source_name}}),
            other => bail!("error: unsupported --from kind \"{other}\""),
        };
        if let Some(containers) = obj
            .pointer_mut(&format!("{pod_spec_ptr}/containers"))
            .and_then(|v| v.as_array_mut())
        {
            for c in containers.iter_mut() {
                if !container_selected(args.containers(), crate::types::Container::parse(c).name) {
                    continue;
                }
                if let Some(container_obj) = c.as_object_mut() {
                    let env_from_arr = container_obj.entry("envFrom").or_insert_with(|| json!([]));
                    if let Some(arr) = env_from_arr.as_array_mut()
                        && !arr.contains(&env_from)
                    {
                        arr.push(env_from.clone());
                    }
                }
            }
        }
    }
    Ok(())
}

fn set_env_pairs(
    args: &super::typed::SetCommand,
    obj: &mut Value,
    pod_spec_ptr: &str,
    pairs: &[String],
) {
    for pair in pairs {
        // KEY- removes the env var (kubectl set env).
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, Some(value)),
            None => (pair.trim_suffix('-'), None),
        };
        if let Some(containers) = obj
            .pointer_mut(&format!("{pod_spec_ptr}/containers"))
            .and_then(|v| v.as_array_mut())
        {
            for c in containers.iter_mut() {
                if !container_selected(args.containers(), crate::types::Container::parse(c).name) {
                    continue;
                }
                // Non-object container entry: skip, don't
                // panic on malformed cluster data (#66).
                let Some(container_obj) = c.as_object_mut() else {
                    continue;
                };
                let env = container_obj.entry("env").or_insert_with(|| json!([]));
                if let Some(arr) = env.as_array_mut() {
                    arr.retain(|e| crate::types::EnvVar::parse(e).name != Some(key));
                    if let Some(value) = value {
                        arr.push(json!({"name": key, "value": value}));
                    }
                }
            }
        }
    }
}

fn set_resources(args: &super::typed::SetCommand, obj: &mut Value, pod_spec_ptr: &str) {
    // --limits=cpu=500m,memory=512Mi --requests=...
    for (field, spec) in [("limits", args.limits()), ("requests", args.requests())] {
        if let Some(spec) = spec
            && let Some(containers) = obj
                .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                .and_then(|v| v.as_array_mut())
        {
            for c in containers.iter_mut() {
                if !c.is_object()
                    || !container_selected(
                        args.containers(),
                        crate::types::Container::parse(c).name,
                    )
                {
                    continue;
                }
                for pair in spec.split(',') {
                    if let Some((k, v)) = pair.split_once('=') {
                        c["resources"][field][k] = Value::String(v.into());
                    }
                }
            }
        }
    }
}

/// `set env --list [--resolve] [--all]`: print env, never patch.
/// Resolve/unsupported failures are errors (nonzero exit), not
/// a silent rc=0 (upstream kubectl#1934).
async fn set_env_list(
    opts: &GlobalOpts,
    args: &super::typed::SetCommand,
    client: &KubeClient,
    def: &ResourceDef,
    names: &[String],
    pairs: &[String],
) -> Result<()> {
    let ns = scope_ns(opts, client, def).map(|s| s.to_string());
    let mut objects = Vec::new();
    if names.is_empty() {
        objects = client.list(&def.gvr, ns.as_deref()).await?;
    } else {
        for name in names {
            objects.push(client.get(&def.gvr, ns.as_deref(), name).await?);
        }
    }
    if objects.is_empty() {
        bail!("error: no resources found");
    }
    for mut obj in objects {
        let pod_spec_ptr = pod_spec_pointer(&def.gvr.resource);
        let containers = obj
            .pointer(&format!("{pod_spec_ptr}/containers"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if containers.is_empty() {
            bail!(
                "error: {} \"{}\" has no pod template containers; set env --list is unsupported for this resource",
                def.kind.to_lowercase(),
                obj_name(&obj)
            );
        }
        set_validate_containers(args, &obj, pod_spec_ptr, obj_name(&obj))?;
        // Show pending changes without sending them.
        set_env(args, &mut obj, pod_spec_ptr, pairs)?;
        let containers = obj
            .pointer(&format!("{pod_spec_ptr}/containers"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for container in &containers {
            let cname = crate::types::Container::parse(container).name.unwrap_or("");
            if !container_selected(args.containers(), Some(cname)) {
                continue;
            }
            println!(
                "# {} {}/{}, container {}",
                def.kind.to_lowercase(),
                obj_namespace(&obj),
                obj_name(&obj),
                cname
            );
            if let Some(env_from) = container.get("envFrom").and_then(|v| v.as_array()) {
                for src in env_from {
                    println!("# envFrom {}", src);
                    if args.env_resolve() {
                        for (kind, key) in
                            [("configmaps", "configMapRef"), ("secrets", "secretRef")]
                        {
                            if let Some(name) = src
                                .pointer(&format!("/{key}/name"))
                                .and_then(|v| v.as_str())
                            {
                                let fetched = client
                                    .get(&Gvr::new("", "v1", kind), Some(obj_namespace(&obj)), name)
                                    .await?;
                                let data = fetched
                                    .get("data")
                                    .and_then(|v| v.as_object())
                                    .cloned()
                                    .unwrap_or_default();
                                for (k, v) in data {
                                    let v = if kind == "secrets" {
                                        v.as_str()
                                            .and_then(crate::util::base64_decode)
                                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                                            .unwrap_or_default()
                                    } else {
                                        v.as_str().unwrap_or_default().to_string()
                                    };
                                    println!("{k}={v}");
                                }
                            }
                        }
                    }
                }
            }
            if let Some(env) = container.get("env").and_then(|v| v.as_array()) {
                for entry in env {
                    let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    if let Some(value) = entry.get("value").and_then(|v| v.as_str()) {
                        println!("{name}={value}");
                    } else if args.env_resolve() {
                        let value = resolve_env_value(client, &obj, container, entry).await?;
                        println!("{name}={value}");
                    } else if let Some(from) = entry.get("valueFrom") {
                        println!("# {name} from {from}");
                    }
                }
            }
        }
    }
    Ok(())
}

async fn resolve_env_value(
    client: &KubeClient,
    obj: &Value,
    container: &Value,
    entry: &Value,
) -> Result<String> {
    let from = entry
        .get("valueFrom")
        .ok_or_else(|| anyhow::anyhow!("error: env var has no value or valueFrom"))?;
    if let Some(r) = from.get("configMapKeyRef") {
        let (name, key) = (
            r.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            r.get("key").and_then(|v| v.as_str()).unwrap_or(""),
        );
        let fetched = client
            .get(
                &Gvr::new("", "v1", "configmaps"),
                Some(obj_namespace(obj)),
                name,
            )
            .await?;
        return fetched
            .pointer(&format!(
                "/data/{}",
                key.replace('~', "~0").replace('/', "~1")
            ))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow::anyhow!("error: configmap {name} has no key {key}"));
    }
    if let Some(r) = from.get("secretKeyRef") {
        let (name, key) = (
            r.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            r.get("key").and_then(|v| v.as_str()).unwrap_or(""),
        );
        let fetched = client
            .get(
                &Gvr::new("", "v1", "secrets"),
                Some(obj_namespace(obj)),
                name,
            )
            .await?;
        let raw = fetched
            .pointer(&format!(
                "/data/{}",
                key.replace('~', "~0").replace('/', "~1")
            ))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("error: secret {name} has no key {key}"))?;
        let bytes = crate::util::base64_decode(raw)
            .ok_or_else(|| anyhow::anyhow!("error: secret {name} key {key} is not base64"))?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    if let Some(r) = from.get("fieldRef") {
        let path = r.get("fieldPath").and_then(|v| v.as_str()).unwrap_or("");
        // metadata.name/namespace, spec.nodeName, status.podIP, ...
        let ptr = format!("/{}", path.replace('.', "/"));
        return obj
            .pointer(&ptr)
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .ok_or_else(|| anyhow::anyhow!("error: fieldRef {path} not found"));
    }
    if let Some(r) = from.get("resourceFieldRef") {
        // Honor containerName (upstream kubectl#1920): the named
        // container may differ from the env-owning container.
        let resource = r.get("resource").and_then(|v| v.as_str()).unwrap_or("");
        let target = match r.get("containerName").and_then(|v| v.as_str()) {
            Some(want) => {
                let ptr = pod_spec_pointer_for_obj(obj);
                obj.pointer(&format!("{ptr}/containers"))
                    .and_then(|v| v.as_array())
                    .and_then(|cs| {
                        cs.iter()
                            .find(|c| crate::types::Container::parse(c).name == Some(want))
                            .cloned()
                    })
                    .ok_or_else(|| {
                        anyhow::anyhow!("error: resourceFieldRef container {want} not found")
                    })?
            }
            None => container.clone(),
        };
        let (kind, name) = resource.split_once('.').unwrap_or(("requests", resource));
        return target
            .pointer(&format!("/resources/{kind}/{name}"))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .ok_or_else(|| anyhow::anyhow!("error: resourceFieldRef {resource} not set"));
    }
    bail!("error: unsupported env valueFrom {from}")
}

fn pod_spec_pointer_for_obj(obj: &Value) -> &'static str {
    match obj.get("kind").and_then(|v| v.as_str()) {
        Some("Pod") => "/spec",
        Some("CronJob") => "/spec/jobTemplate/spec/template/spec",
        _ => "/spec/template/spec",
    }
}
