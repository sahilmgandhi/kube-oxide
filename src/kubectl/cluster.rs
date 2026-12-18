// SPDX-License-Identifier: Apache-2.0
//! kubectl::cluster — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) async fn cmd_cordon(opts: &GlobalOpts, cordon: bool) -> Result<()> {
    let client = connect(opts).await?;
    let def = resolve_def(&client, "nodes").await?;
    for name in positionals(&opts.rest) {
        let patched = client
            .merge_patch(
                &def.gvr,
                None,
                &name,
                json!({"spec": {"unschedulable": cordon}}),
            )
            .await?;
        result_line(
            &def,
            &patched,
            if cordon { "cordoned" } else { "uncordoned" },
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_drain(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let node_def = resolve_def(&client, "nodes").await?;
    for node in positionals(&opts.rest) {
        client
            .merge_patch(
                &node_def.gvr,
                None,
                &node,
                json!({"spec": {"unschedulable": true}}),
            )
            .await?;
        println!("node/{node} cordoned");
        let mut evicted: Vec<(String, String)> = Vec::new();
        let pods = client
            .list_field_selector(
                &Gvr::new("", "v1", "pods"),
                None,
                &format!("spec.nodeName={node}"),
            )
            .await?;
        for pod in pods {
            let ns = obj_namespace(&pod).to_string();
            let name = obj_name(&pod).to_string();
            let owner_kind = pod
                .pointer("/metadata/ownerReferences/0/kind")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if owner_kind == "DaemonSet" && !opts.has("--ignore-daemonsets") {
                bail!(
                    "error: DaemonSet-managed Pods (use --ignore-daemonsets to ignore): {ns}/{name}"
                );
            }
            if owner_kind == "DaemonSet" {
                continue;
            }
            client.evict_pod(&ns, &name).await?;
            println!("evicting pod {ns}/{name}");
            evicted.push((ns, name));
        }
        // Wait for evicted pods to actually terminate.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        for (ns, name) in &evicted {
            loop {
                match client
                    .get(&Gvr::new("", "v1", "pods"), Some(ns), name)
                    .await
                {
                    Err(_) => break,
                    Ok(pod)
                        if pod.pointer("/metadata/deletionTimestamp").is_some()
                            && pod.pointer("/status/phase").and_then(|v| v.as_str())
                                == Some("Succeeded") =>
                    {
                        break;
                    }
                    Ok(_) => {
                        if std::time::Instant::now() > deadline {
                            bail!("error: timed out waiting for pod {ns}/{name} to terminate");
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                }
            }
            println!("pod/{name} evicted");
        }
        println!("node/{node} drained");
    }
    Ok(())
}

pub(crate) async fn cmd_taint(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let def = resolve_def(&client, "nodes").await?;
    let mut positional = positionals(&opts.rest);
    if positional.first().map(|s| s.as_str()) == Some("nodes")
        || positional.first().map(|s| s.as_str()) == Some("node")
    {
        positional.remove(0);
    }
    let (nodes, taints): (Vec<String>, Vec<String>) = positional
        .into_iter()
        .partition(|a| !a.contains('=') && !a.contains(':') && !a.ends_with('-'));
    for node in &nodes {
        let mut obj = client.get(&def.gvr, None, node).await?;
        let mut current: Vec<Value> = obj
            .pointer("/spec/taints")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for taint in &taints {
            if let Some(stripped) = taint.strip_suffix('-') {
                // key- or key=value:effect- removal forms
                let key = stripped.split(['=', ':']).next().unwrap_or("");
                current.retain(|t| t.get("key").and_then(|v| v.as_str()) != Some(key));
            } else if let Some((kv, effect)) = taint.split_once(':') {
                let (key, value) = kv.split_once('=').unwrap_or((kv, ""));
                current.retain(|t| {
                    !(t.get("key").and_then(|v| v.as_str()) == Some(key)
                        && t.get("effect").and_then(|v| v.as_str()) == Some(effect))
                });
                current.push(json!({"key": key, "value": value, "effect": effect}));
            }
        }
        obj["spec"]["taints"] = json!(current);
        let replaced = client.replace(&def.gvr, None, node, obj).await?;
        result_line(&def, &replaced, "tainted", opts);
    }
    Ok(())
}

pub(crate) async fn cmd_certificate(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let sub = opts.rest.first().cloned().unwrap_or_default();
    if sub != "approve" && sub != "deny" {
        bail!("error: certificate subcommands: approve, deny");
    }
    let def = resolve_def(&client, "certificatesigningrequests").await?;
    for name in positionals(opts.rest.get(1..).unwrap_or(&[])) {
        let mut csr = client.get(&def.gvr, None, &name).await?;
        let condition = json!({
            "type": if sub == "approve" { "Approved" } else { "Denied" },
            "status": "True",
            "reason": if sub == "approve" { "KubectlApprove" } else { "KubectlDeny" },
            "message": format!("This CSR was {} by kubectl-oxide", sub),
            "lastUpdateTime": chrono_now(),
        });
        csr["status"]["conditions"] = json!([condition]);
        let path =
            format!("/apis/certificates.k8s.io/v1/certificatesigningrequests/{name}/approval");
        let updated = client.raw_request("PUT", &path, Some(csr)).await?;
        result_line(&def, &updated, &format!("{sub}d"), opts);
    }
    Ok(())
}
