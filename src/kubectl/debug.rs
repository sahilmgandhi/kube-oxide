// SPDX-License-Identifier: Apache-2.0
//! kubectl::debug — split from the former monolithic kubectl.rs.

use super::*;
mod logs;
pub(crate) use logs::*;
mod port_forward;
pub(crate) use port_forward::*;
mod cp;
pub(crate) use cp::*;
mod proxy;
pub(crate) use proxy::*;
#[cfg(test)]
mod tests;

/// True once the ephemeral container has started (running or
/// already terminated); `waiting` (image pull / not yet known to
/// the kubelet) means attaching would fail "container not found"
/// (#132).
pub(crate) fn ephemeral_container_started(pod: &Value, name: &str) -> bool {
    pod.pointer("/status/ephemeralContainerStatuses")
        .and_then(|v| v.as_array())
        .is_some_and(|statuses| {
            statuses.iter().any(|status| {
                status.get("name").and_then(|v| v.as_str()) == Some(name)
                    && (status.pointer("/state/running").is_some()
                        || status.pointer("/state/terminated").is_some())
            })
        })
}

/// Strip fields Kubernetes rejects on Pod create from a
/// `--copy-to` clone: prior ephemeral containers cannot be set
/// on create (#132).
#[cfg(test)]
pub(crate) fn strip_debug_copy_forbidden(pod: &mut Value) {
    if let Some(spec) = pod.get_mut("spec").and_then(|s| s.as_object_mut()) {
        spec.remove("ephemeralContainers");
    }
}

/// Debug profiles (#144): only `sysadmin` is privileged.
pub(crate) fn debug_profile(args: &DebugArgs) -> Result<&str> {
    match args.profile.as_deref() {
        None => Ok("legacy"),
        Some(p @ ("legacy" | "general" | "baseline" | "restricted" | "sysadmin")) => Ok(p),
        Some(other) => bail!(
            "error: invalid --profile \"{other}\" (want legacy, general, baseline, restricted, or sysadmin)"
        ),
    }
}

/// securityContext for the debug container under a profile.
pub(crate) fn debug_security_context(profile: &str) -> Option<Value> {
    match profile {
        "sysadmin" => Some(json!({"privileged": true})),
        "baseline" | "restricted" => Some(json!({
            "allowPrivilegeEscalation": false,
            "capabilities": {"drop": ["ALL"]},
            "runAsNonRoot": true,
            "seccompProfile": {"type": "RuntimeDefault"},
        })),
        _ => None,
    }
}

/// Prepare a `--copy-to` clone (#144): labels always stripped
/// (Service/ReplicaSet selectors must not match the copy),
/// `spec.nodeName` cleared unless `--same-node`, and non-legacy
/// profiles also drop probes/annotations/initContainers.
pub(crate) fn prepare_debug_copy(pod: &mut Value, profile: &str, same_node: bool) {
    if let Some(meta) = pod.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        meta.remove("labels");
        if profile != "legacy" {
            meta.remove("annotations");
        }
    }
    if let Some(spec) = pod.get_mut("spec").and_then(|v| v.as_object_mut()) {
        spec.remove("ephemeralContainers");
        if !same_node {
            spec.remove("nodeName");
        }
        if profile != "legacy" {
            spec.remove("initContainers");
        }
    }
    if profile != "legacy"
        && let Some(containers) = pod
            .pointer_mut("/spec/containers")
            .and_then(|c| c.as_array_mut())
    {
        for c in containers {
            if let Some(obj) = c.as_object_mut() {
                obj.remove("livenessProbe");
                obj.remove("readinessProbe");
                obj.remove("startupProbe");
            }
        }
    }
}

/// Ephemeral container spec: `-c` names the new container,
/// only `--target` sets targetContainerName (#144).
pub(crate) fn ephemeral_container_spec(
    args: &DebugArgs,
    debug_name: &str,
    image: &str,
    command: &[String],
    profile: &str,
) -> Value {
    let mut ephemeral = json!({
        "name": debug_name,
        "image": image, "command": command,
        "stdin": args.stdin || args.tty, "tty": args.tty
    });
    if let Some(target) = &args.target {
        ephemeral["targetContainerName"] = json!(target);
    }
    if let Some(sc) = debug_security_context(profile) {
        ephemeral["securityContext"] = sc;
    }
    ephemeral
}

pub(crate) async fn cmd_debug(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Debug(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod or node."))?;
    let image = args.image.clone().unwrap_or_else(|| "busybox:1.37".into());
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    let command = if command.is_empty() {
        vec!["sh".into()]
    } else {
        command
    };
    if let Some(node) = target.strip_prefix("node/") {
        return debug_node(opts, &client, args, node, image, command).await;
    }
    debug_profile(args)?;
    let (ns, pod_name) = resolve_pod(&client, opts, &target).await?;
    // -c/--container names the new debug container (#144).
    let debug_name = args
        .container
        .clone()
        .unwrap_or_else(|| format!("debugger-{}", now_unix() % 100000));
    // --copy-to: clone the pod with an added debug container
    // instead of an ephemeral container (#122).
    if args.copy_to.is_some() {
        return debug_copy(&client, args, &ns, &pod_name, &debug_name, image, command).await;
    }
    debug_ephemeral(&client, args, &ns, &pod_name, &debug_name, image, command).await
}

type DebugArgs = super::typed::DebugArgs;

/// Wait briefly for the pod to report Running, then attach
/// honoring -i/-t (#118).
async fn debug_wait_attach(
    client: &KubeClient,
    def: &ResourceDef,
    args: &DebugArgs,
    ns: &str,
    pod: &str,
    container: &str,
) -> Result<()> {
    for _ in 0..60 {
        if let Ok(p) = client.get(&def.gvr, Some(ns), pod).await
            && p.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let attached = client
        .attach_with(ns, pod, Some(container), args.stdin || args.tty, args.tty)
        .await?;
    let code = run_attached(attached, args.stdin || args.tty, args.tty).await?;
    if code != 0 {
        return Err(crate::util::ExitError(code).into());
    }
    Ok(())
}

async fn debug_node(
    opts: &GlobalOpts,
    client: &KubeClient,
    args: &DebugArgs,
    node: &str,
    image: String,
    command: Vec<String>,
) -> Result<()> {
    if node.is_empty() {
        // An empty nodeName would let the scheduler place this
        // privileged host pod on any node.
        bail!("error: You must specify a node name.");
    }
    // Node debug pod like kubectl debug node/X, in the
    // -n/context namespace (not hardcoded default).
    let def = resolve_def(client, "pods").await?;
    let ns = scope_ns(opts, client, &def)
        .unwrap_or("default")
        .to_string();
    let profile = debug_profile(args)?;
    let container_name = args.container.clone().unwrap_or_else(|| "debugger".into());
    let name = format!("node-debugger-{}-{:x}", node, now_unix() % 0xffffff);
    let mut container = json!({"name": container_name, "image": image,
        "command": command, "stdin": args.stdin || args.tty, "tty": args.tty,
        "volumeMounts": [{"name": "host-root", "mountPath": "/host"}]});
    // Privileged only under --profile=sysadmin (#144).
    if let Some(sc) = debug_security_context(profile) {
        container["securityContext"] = sc;
    }
    let pod = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "namespace": ns},
        "spec": {
            "hostNetwork": true, "hostPID": true, "hostIPC": true,
            "nodeName": node, "restartPolicy": "Never",
            "tolerations": [{"operator": "Exists"}],
            "containers": [container],
            "volumes": [{"name": "host-root", "hostPath": {"path": "/"}}]
        }
    });
    client.create(&def.gvr, Some(&ns), pod).await?;
    println!("Creating debugging pod {name} with container {container_name} on node {node}.");
    if args.stdin || args.tty {
        debug_wait_attach(client, &def, args, &ns, &name, &container_name).await?;
    } else {
        println!("Attach with: kubectl-oxide attach {name} -n {ns} -it");
    }
    println!("Delete when done: kubectl-oxide delete pod {name} -n {ns}");
    Ok(())
}

async fn debug_copy(
    client: &KubeClient,
    args: &DebugArgs,
    ns: &str,
    pod_name: &str,
    debug_name: &str,
    image: String,
    command: Vec<String>,
) -> Result<()> {
    let copy_to = args.copy_to.as_deref().unwrap_or_default();
    let def = resolve_def(client, "pods").await?;
    let mut pod = client.get(&def.gvr, Some(ns), pod_name).await?;
    if let Some(map) = pod.as_object_mut() {
        map.remove("status");
    }
    if let Some(meta) = pod.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        for key in [
            "resourceVersion",
            "uid",
            "creationTimestamp",
            "managedFields",
            "ownerReferences",
            "generateName",
            "deletionTimestamp",
        ] {
            meta.remove(key);
        }
        meta.insert("name".into(), json!(copy_to));
        meta.insert("namespace".into(), json!(ns));
    }
    let profile = debug_profile(args)?;
    prepare_debug_copy(&mut pod, profile, args.same_node);
    if args.share_processes || profile == "sysadmin" {
        pod["spec"]["shareProcessNamespace"] = json!(true);
    }
    let mut container = json!({
        "name": debug_name, "image": image, "command": command,
        "stdin": args.stdin || args.tty, "tty": args.tty,
    });
    if let Some(sc) = debug_security_context(profile) {
        container["securityContext"] = sc;
    }
    match pod
        .pointer_mut("/spec/containers")
        .and_then(|c| c.as_array_mut())
    {
        Some(containers) => containers.push(container),
        None => pod["spec"]["containers"] = json!([container]),
    }
    client.create(&def.gvr, Some(ns), pod).await?;
    println!("Creating debugging pod {copy_to} with container {debug_name}.");
    if args.stdin || args.tty {
        debug_wait_attach(client, &def, args, ns, copy_to, debug_name).await?;
    }
    Ok(())
}

async fn debug_ephemeral(
    client: &KubeClient,
    args: &DebugArgs,
    ns: &str,
    pod_name: &str,
    debug_name: &str,
    image: String,
    command: Vec<String>,
) -> Result<()> {
    let profile = debug_profile(args)?;
    let ephemeral = ephemeral_container_spec(args, debug_name, &image, &command, profile);
    let patch = json!({"spec": {"ephemeralContainers": [ephemeral]}});
    let path = format!(
        "/api/v1/namespaces/{}/pods/{}/ephemeralcontainers",
        crate::resource::encode_segment(ns),
        crate::resource::encode_segment(pod_name)
    );
    client
        .patch_typed(
            &path,
            "application/strategic-merge-patch+json",
            serde_json::to_vec(&patch)?,
        )
        .await?;
    println!(
        "Targeting container \"{debug_name}\". If you don't see a command prompt, try pressing enter."
    );
    if args.stdin || args.tty {
        debug_ephemeral_attach(client, args, ns, pod_name, debug_name).await?;
    }
    Ok(())
}

async fn debug_ephemeral_attach(
    client: &KubeClient,
    args: &DebugArgs,
    ns: &str,
    pod_name: &str,
    debug_name: &str,
) -> Result<()> {
    // Wait for the kubelet to start the ephemeral container
    // before attaching: attaching immediately races it and
    // fails "container debugger-... not found" (#132).
    let def = resolve_def(client, "pods").await?;
    for _ in 0..60 {
        if let Ok(pod) = client.get(&def.gvr, Some(ns), pod_name).await
            && ephemeral_container_started(&pod, debug_name)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    // Attach, honoring -i/-t; retry while it starts (#118).
    let mut last_err = None;
    for _ in 0..60 {
        match client
            .attach_with(
                ns,
                pod_name,
                Some(debug_name),
                args.stdin || args.tty,
                args.tty,
            )
            .await
        {
            Ok(attached) => {
                let code = run_attached(attached, args.stdin || args.tty, args.tty).await?;
                if code != 0 {
                    return Err(crate::util::ExitError(code).into());
                }
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }
    }
    if let Some(e) = last_err {
        return Err(e);
    }
    Ok(())
}
