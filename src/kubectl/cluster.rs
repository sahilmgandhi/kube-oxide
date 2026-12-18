// SPDX-License-Identifier: Apache-2.0
//! kubectl::cluster — split from the former monolithic kubectl.rs.

use super::*;

/// What `drain` should do with one pod on the node (kubectl drain
/// semantics): DaemonSet/mirror/terminal pods are skipped, emptyDir and
/// unmanaged pods need explicit opt-in flags.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DrainAction {
    Evict,
    Skip(&'static str),
    Blocked(String),
}

pub(crate) fn drain_pod_action(
    pod: &Value,
    ignore_daemonsets: bool,
    delete_emptydir_data: bool,
    force: bool,
) -> DrainAction {
    let phase = pod
        .pointer("/status/phase")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if matches!(phase, "Succeeded" | "Failed") {
        return DrainAction::Skip("terminal phase");
    }
    if pod
        .pointer("/metadata/annotations/kubernetes.io~1config.mirror")
        .is_some()
    {
        return DrainAction::Skip("mirror pod");
    }
    let owner_kind = pod
        .pointer("/metadata/ownerReferences/0/kind")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if owner_kind == "DaemonSet" {
        return if ignore_daemonsets {
            DrainAction::Skip("DaemonSet-managed")
        } else {
            DrainAction::Blocked(
                "DaemonSet-managed Pods (use --ignore-daemonsets to ignore)".into(),
            )
        };
    }
    let has_emptydir = pod
        .pointer("/spec/volumes")
        .and_then(|v| v.as_array())
        .map(|vols| vols.iter().any(|v| v.get("emptyDir").is_some()))
        .unwrap_or(false);
    if has_emptydir && !delete_emptydir_data {
        return DrainAction::Blocked(
            "Pods with local storage (use --delete-emptydir-data to override)".into(),
        );
    }
    if owner_kind.is_empty() && !force {
        return DrainAction::Blocked(
            "Pods not managed by ReplicationController, ReplicaSet, Job, DaemonSet or StatefulSet (use --force to override)"
                .into(),
        );
    }
    DrainAction::Evict
}

/// Eviction refused by a PodDisruptionBudget surfaces as HTTP 429 /
/// TooManyRequests; drain must retry until the budget allows it (or
/// the drain timeout), not fail the whole drain.
pub(crate) fn is_pdb_block(error: &str) -> bool {
    error.contains("429")
        || error.contains("TooManyRequests")
        || error.contains("disruption budget")
        || error.contains("PodDisruptionBudget")
}

/// Parse one `kubectl taint` argument: `key=value:effect` adds,
/// `key-` / `key=value:effect-` removes. Returns (key, Option<(value, effect)>).
pub(crate) fn parse_taint_arg(arg: &str) -> (String, Option<(String, String)>) {
    if let Some(stripped) = arg.strip_suffix('-') {
        let key = stripped.split(['=', ':']).next().unwrap_or("");
        return (key.to_string(), None);
    }
    match arg.split_once(':') {
        Some((kv, effect)) => {
            let (key, value) = kv.split_once('=').unwrap_or((kv, ""));
            (
                key.to_string(),
                Some((value.to_string(), effect.to_string())),
            )
        }
        None => (arg.to_string(), None),
    }
}

pub(crate) fn apply_taints(current: &mut Vec<Value>, taints: &[String]) {
    for taint in taints {
        let (key, add) = parse_taint_arg(taint);
        match add {
            None => current.retain(|t| t.get("key").and_then(|v| v.as_str()) != Some(&key)),
            Some((value, effect)) => {
                current.retain(|t| {
                    !(t.get("key").and_then(|v| v.as_str()) == Some(&key)
                        && t.get("effect").and_then(|v| v.as_str()) == Some(&effect))
                });
                current.push(json!({"key": key, "value": value, "effect": effect}));
            }
        }
    }
}

pub(crate) fn csr_condition(approve: bool, now: &str) -> Value {
    json!({
        "type": if approve { "Approved" } else { "Denied" },
        "status": "True",
        "reason": if approve { "KubectlApprove" } else { "KubectlDeny" },
        "message": format!("This CSR was {} by kubectl-oxide", if approve { "approve" } else { "deny" }),
        "lastUpdateTime": now,
    })
}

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
        let timeout_secs = opts
            .flag("--timeout")
            .and_then(|v| v.trim_end_matches('s').parse::<u64>().ok())
            .unwrap_or(120);
        for pod in pods {
            let ns = obj_namespace(&pod).to_string();
            let name = obj_name(&pod).to_string();
            match drain_pod_action(
                &pod,
                opts.has("--ignore-daemonsets"),
                opts.has("--delete-emptydir-data"),
                opts.has("--force"),
            ) {
                DrainAction::Skip(_) => continue,
                DrainAction::Blocked(why) => bail!("error: {why}: {ns}/{name}"),
                DrainAction::Evict => {}
            }
            // PDB refusals (429) are retried until the budget allows
            // the eviction or the drain timeout expires.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
            loop {
                match client.evict_pod(&ns, &name).await {
                    Ok(()) => break,
                    Err(e) if is_pdb_block(&e.to_string()) => {
                        if std::time::Instant::now() > deadline {
                            bail!(
                                "error: timed out waiting for PodDisruptionBudget to allow eviction of {ns}/{name}: {e}"
                            );
                        }
                        println!(
                            "evicting pod {ns}/{name} blocked by PodDisruptionBudget, retrying"
                        );
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                    Err(e) => return Err(e),
                }
            }
            println!("evicting pod {ns}/{name}");
            evicted.push((ns, name));
        }
        // Wait for evicted pods to actually terminate.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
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
        apply_taints(&mut current, &taints);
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
        let condition = csr_condition(sub == "approve", &chrono_now());
        csr["status"]["conditions"] = json!([condition]);
        let path =
            format!("/apis/certificates.k8s.io/v1/certificatesigningrequests/{name}/approval");
        let updated = client.raw_request("PUT", &path, Some(csr)).await?;
        result_line(&def, &updated, &format!("{sub}d"), opts);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pod(owner: Option<&str>, phase: &str) -> Value {
        let mut p = json!({"metadata": {"name": "p", "namespace": "default"},
                           "status": {"phase": phase}, "spec": {}});
        if let Some(kind) = owner {
            p["metadata"]["ownerReferences"] = json!([{"kind": kind, "name": "o"}]);
        }
        p
    }

    #[test]
    fn drain_skips_daemonset_mirror_and_terminal() {
        let ds = pod(Some("DaemonSet"), "Running");
        assert_eq!(
            drain_pod_action(&ds, true, false, false),
            DrainAction::Skip("DaemonSet-managed")
        );
        assert!(matches!(
            drain_pod_action(&ds, false, false, false),
            DrainAction::Blocked(_)
        ));
        let mut mirror = pod(None, "Running");
        mirror["metadata"]["annotations"] = json!({"kubernetes.io/config.mirror": "x"});
        assert_eq!(
            drain_pod_action(&mirror, false, false, false),
            DrainAction::Skip("mirror pod")
        );
        assert_eq!(
            drain_pod_action(&pod(Some("ReplicaSet"), "Succeeded"), false, false, false),
            DrainAction::Skip("terminal phase")
        );
        assert_eq!(
            drain_pod_action(&pod(Some("ReplicaSet"), "Failed"), false, false, false),
            DrainAction::Skip("terminal phase")
        );
    }

    #[test]
    fn drain_emptydir_and_unmanaged_need_flags() {
        let mut p = pod(Some("StatefulSet"), "Running");
        p["spec"]["volumes"] = json!([{"name": "scratch", "emptyDir": {}}]);
        assert!(matches!(
            drain_pod_action(&p, false, false, false),
            DrainAction::Blocked(_)
        ));
        assert_eq!(drain_pod_action(&p, false, true, false), DrainAction::Evict);
        let bare = pod(None, "Running");
        assert!(matches!(
            drain_pod_action(&bare, false, false, false),
            DrainAction::Blocked(_)
        ));
        assert_eq!(
            drain_pod_action(&bare, false, false, true),
            DrainAction::Evict
        );
        assert_eq!(
            drain_pod_action(&pod(Some("ReplicaSet"), "Running"), false, false, false),
            DrainAction::Evict
        );
    }

    #[test]
    fn pdb_block_detection() {
        assert!(is_pdb_block("ApiError: 429 TooManyRequests"));
        assert!(is_pdb_block(
            "Cannot evict pod as it would violate the pod's disruption budget."
        ));
        assert!(!is_pdb_block("pods \"x\" not found"));
        assert!(!is_pdb_block("connection refused"));
    }

    #[test]
    fn taint_add_update_remove() {
        let mut current = vec![json!({"key": "dedicated", "value": "gpu", "effect": "NoSchedule"})];
        apply_taints(
            &mut current,
            &[
                "dedicated=cpu:NoSchedule".into(),
                "spot=true:NoExecute".into(),
            ],
        );
        assert_eq!(current.len(), 2);
        assert_eq!(current[0]["value"], "cpu"); // same key+effect replaced
        apply_taints(&mut current, &["spot-".into()]);
        assert_eq!(current.len(), 1);
        apply_taints(&mut current, &["dedicated=cpu:NoSchedule-".into()]);
        assert!(current.is_empty());
        assert_eq!(
            parse_taint_arg("k=v:NoSchedule"),
            ("k".into(), Some(("v".into(), "NoSchedule".into())))
        );
        assert_eq!(parse_taint_arg("k-"), ("k".into(), None));
    }

    #[test]
    fn csr_approve_and_deny_conditions() {
        let a = csr_condition(true, "2026-12-18T00:00:00Z");
        assert_eq!(a["type"], "Approved");
        assert_eq!(a["reason"], "KubectlApprove");
        let d = csr_condition(false, "2026-12-18T00:00:00Z");
        assert_eq!(d["type"], "Denied");
        assert_eq!(d["status"], "True");
    }
}
