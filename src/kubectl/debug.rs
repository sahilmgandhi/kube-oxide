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
pub(crate) fn strip_debug_copy_forbidden(pod: &mut Value) {
    if let Some(spec) = pod.get_mut("spec").and_then(|s| s.as_object_mut()) {
        spec.remove("ephemeralContainers");
    }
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
        if node.is_empty() {
            // An empty nodeName would let the scheduler place this
            // privileged host pod on any node.
            bail!("error: You must specify a node name.");
        }
        // Node debug pod like kubectl debug node/X, in the
        // -n/context namespace (not hardcoded default).
        let def = resolve_def(&client, "pods").await?;
        let ns = scope_ns(opts, &client, &def)
            .unwrap_or("default")
            .to_string();
        let name = format!("node-debugger-{}-{:x}", node, now_unix() % 0xffffff);
        let pod = json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": name, "namespace": ns},
            "spec": {
                "hostNetwork": true, "hostPID": true, "hostIPC": true,
                "nodeName": node, "restartPolicy": "Never",
                "tolerations": [{"operator": "Exists"}],
                "containers": [{"name": "debugger", "image": image,
                    "command": command, "stdin": args.stdin || args.tty, "tty": args.tty,
                    "securityContext": {"privileged": true},
                    "volumeMounts": [{"name": "host-root", "mountPath": "/host"}]}],
                "volumes": [{"name": "host-root", "hostPath": {"path": "/"}}]
            }
        });
        client.create(&def.gvr, Some(&ns), pod).await?;
        println!("Creating debugging pod {name} with container debugger on node {node}.");
        if args.stdin || args.tty {
            // Wait briefly for the pod to start, then attach
            // honoring -i/-t (#118).
            for _ in 0..60 {
                if let Ok(p) = client.get(&def.gvr, Some(&ns), &name).await
                    && p.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let attached = client
                .attach_with(
                    &ns,
                    &name,
                    Some("debugger"),
                    args.stdin || args.tty,
                    args.tty,
                )
                .await?;
            let code = run_attached(attached, args.stdin || args.tty, args.tty).await?;
            if code != 0 {
                return Err(crate::util::ExitError(code).into());
            }
        } else {
            println!("Attach with: kubectl-oxide attach {name} -n {ns} -it");
        }
        println!("Delete when done: kubectl-oxide delete pod {name} -n {ns}");
        return Ok(());
    }
    let (ns, pod_name) = resolve_pod(&client, opts, &target).await?;
    let debug_name = format!("debugger-{}", now_unix() % 100000);
    // --copy-to: clone the pod with an added debug container
    // instead of an ephemeral container (#122).
    if let Some(copy_to) = &args.copy_to {
        let def = resolve_def(&client, "pods").await?;
        let mut pod = client.get(&def.gvr, Some(&ns), &pod_name).await?;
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
        strip_debug_copy_forbidden(&mut pod);
        if args.share_processes {
            pod["spec"]["shareProcessNamespace"] = json!(true);
        }
        let container = json!({
            "name": debug_name, "image": image, "command": command,
            "stdin": args.stdin || args.tty, "tty": args.tty,
        });
        match pod
            .pointer_mut("/spec/containers")
            .and_then(|c| c.as_array_mut())
        {
            Some(containers) => containers.push(container),
            None => pod["spec"]["containers"] = json!([container]),
        }
        client.create(&def.gvr, Some(&ns), pod).await?;
        println!("Creating debugging pod {copy_to} with container {debug_name}.");
        if args.stdin || args.tty {
            for _ in 0..60 {
                if let Ok(p) = client.get(&def.gvr, Some(&ns), copy_to).await
                    && p.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let attached = client
                .attach_with(
                    &ns,
                    copy_to,
                    Some(&debug_name),
                    args.stdin || args.tty,
                    args.tty,
                )
                .await?;
            let code = run_attached(attached, args.stdin || args.tty, args.tty).await?;
            if code != 0 {
                return Err(crate::util::ExitError(code).into());
            }
        }
        return Ok(());
    }
    // Ephemeral container on a pod.
    let mut ephemeral = json!({
        "name": debug_name,
        "image": image, "command": command,
        "stdin": args.stdin || args.tty, "tty": args.tty
    });
    // -c/--target selects the container whose namespaces to share.
    if let Some(target_container) = args.target.clone().or_else(|| args.container.clone()) {
        ephemeral["targetContainerName"] = json!(target_container);
    }
    let patch = json!({"spec": {"ephemeralContainers": [ephemeral]}});
    let path = format!(
        "/api/v1/namespaces/{}/pods/{}/ephemeralcontainers",
        crate::resource::encode_segment(&ns),
        crate::resource::encode_segment(&pod_name)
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
        // Wait for the kubelet to start the ephemeral container
        // before attaching: attaching immediately races it and
        // fails "container debugger-... not found" (#132).
        let def = resolve_def(&client, "pods").await?;
        for _ in 0..60 {
            if let Ok(pod) = client.get(&def.gvr, Some(&ns), &pod_name).await
                && ephemeral_container_started(&pod, &debug_name)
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
                    &ns,
                    &pod_name,
                    Some(&debug_name),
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
    }
    Ok(())
}
