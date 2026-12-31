// SPDX-License-Identifier: Apache-2.0
//! Node/cluster commands: cordon/uncordon, drain, taint,
//! certificate approve/deny.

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
    let typed = crate::types::Pod::parse(pod);
    let phase = typed.status.phase.unwrap_or("");
    if matches!(phase, "Succeeded" | "Failed") {
        // Upstream evicts/deletes terminal pods so they do not
        // remain stuck on the drained node (#146).
        return DrainAction::Evict;
    }
    if typed
        .metadata
        .annotations
        .contains_key("kubernetes.io/config.mirror")
    {
        return DrainAction::Skip("mirror pod");
    }
    // The controller owner decides, not whichever reference is
    // listed first (a DaemonSet controller behind another owner
    // reference is still DaemonSet-managed).
    let owners = typed.metadata.owner_references.as_deref().unwrap_or(&[]);
    let controller = owners.iter().find(|o| o.controller);
    let owner_kind = controller.and_then(|o| o.kind).unwrap_or("");
    if owner_kind == "DaemonSet" {
        return if ignore_daemonsets {
            DrainAction::Skip("DaemonSet-managed")
        } else {
            DrainAction::Blocked(
                "DaemonSet-managed Pods (use --ignore-daemonsets to ignore)".into(),
            )
        };
    }
    let has_emptydir = typed
        .spec
        .volumes
        .iter()
        .flatten()
        .any(|v| v.empty_dir.is_some());
    if has_emptydir && !delete_emptydir_data {
        return DrainAction::Blocked(
            "Pods with local storage (use --delete-emptydir-data to override)".into(),
        );
    }
    // Any controller:true owner (incl. CRD controllers) counts
    // as managed, like upstream unreplicatedFilter (#146).
    if controller.is_none() && !force {
        return DrainAction::Blocked(
            "Pods not managed by a controller (use --force to override)".into(),
        );
    }
    DrainAction::Evict
}

/// Eviction refused by a PodDisruptionBudget surfaces as HTTP 429 /
/// TooManyRequests; drain must retry until the budget allows it (or
/// the drain timeout), not fail the whole drain.
pub(crate) fn is_pdb_block(error: &str) -> bool {
    // Match the Status code/reason, not a bare "429" that could
    // come from a pod name in the request path.
    error.contains("code: 429")
        || error.contains("TooManyRequests")
        || error.contains("disruption budget")
        || error.contains("PodDisruptionBudget")
}

/// Only an HTTP 404 means the pod is actually gone; any other GET
/// error (500/403/...) during drain's termination poll is a real
/// failure, not an eviction (#61).
pub(crate) fn is_not_found(error: &str) -> bool {
    error.contains("code: 404")
        || error.contains("reason: \"NotFound\"")
        || error.contains("(NotFound)")
}

/// One parsed `kubectl taint` argument (#67). Removal keeps the
/// effect when given: `key-` removes every taint with that key,
/// while `key:effect-` / `key=value:effect-` remove only the
/// key+effect pair (a taint's identity; the value is ignored).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TaintOp {
    Add {
        key: String,
        value: String,
        effect: String,
    },
    Remove {
        key: String,
        effect: Option<String>,
    },
}

pub(crate) fn parse_taint_arg(arg: &str) -> Result<TaintOp> {
    if let Some(stripped) = arg.strip_suffix('-') {
        let (kv, effect) = match stripped.split_once(':') {
            Some((kv, effect)) => (kv, Some(effect.to_string())),
            None => (stripped, None),
        };
        let key = kv.split('=').next().unwrap_or("");
        if key.is_empty()
            || effect
                .as_deref()
                .is_some_and(|e| !matches!(e, "NoSchedule" | "NoExecute" | "PreferNoSchedule"))
        {
            bail!("error: invalid taint spec: {arg}");
        }
        return Ok(TaintOp::Remove {
            key: key.to_string(),
            effect,
        });
    }
    let Some((kv, effect)) = arg.split_once(':') else {
        bail!("error: invalid taint spec: {arg}");
    };
    let (key, value) = kv.split_once('=').unwrap_or((kv, ""));
    if key.is_empty() || !matches!(effect, "NoSchedule" | "NoExecute" | "PreferNoSchedule") {
        bail!("error: invalid taint spec: {arg}");
    }
    Ok(TaintOp::Add {
        key: key.to_string(),
        value: value.to_string(),
        effect: effect.to_string(),
    })
}

/// Apply taint adds/removals to a node's taint list. Adding a
/// key+effect that already exists with a different value fails
/// unless `overwrite` (kubectl requires `--overwrite`); re-adding
/// the identical taint is a no-op. On error `current` may be
/// partially updated — callers must not persist it.
pub(crate) fn apply_taints(
    current: &mut Vec<Value>,
    taints: &[String],
    overwrite: bool,
) -> Result<()> {
    for taint in taints {
        match parse_taint_arg(taint)? {
            TaintOp::Remove { key, effect } => current.retain(|t| {
                let t = crate::types::Taint::parse(t);
                t.key != Some(&key) || effect.as_deref().is_some_and(|e| t.effect != Some(e))
            }),
            TaintOp::Add { key, value, effect } => {
                let existing = current.iter_mut().find(|t| {
                    let t = crate::types::Taint::parse(t);
                    t.key == Some(&key) && t.effect == Some(&effect)
                });
                match existing {
                    Some(t) => {
                        let old = crate::types::Taint::parse(t).value.unwrap_or("");
                        if old == value {
                            continue;
                        }
                        if !overwrite {
                            bail!(
                                "error: '{key}' already has a taint with effect {effect} \
                                 (value {old}), and --overwrite is false"
                            );
                        }
                        t["value"] = Value::String(value);
                    }
                    None => current.push(json!({"key": key, "value": value, "effect": effect})),
                }
            }
        }
    }
    Ok(())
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
    if positionals(&opts.rest).is_empty() || positionals(&opts.rest).iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a node name.");
    }
    let client = connect(opts).await?;
    let def = resolve_def(&client, "nodes").await?;
    // Attempt every node; any failure makes the exit nonzero
    // even if other nodes succeeded.
    let mut first_err: Option<anyhow::Error> = None;
    for name in positionals(&opts.rest) {
        match merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            None,
            &name,
            json!({"spec": {"unschedulable": cordon}}),
            None,
        )
        .await
        {
            Ok(patched) => result_line(
                &def,
                &patched,
                &dry_verb(opts, if cordon { "cordoned" } else { "uncordoned" }),
                opts,
            ),
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

pub(crate) async fn cmd_drain(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Drain(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // `--timeout=5m` must parse as 300s (#61). kubectl's default
    // is 0 = no timeout; a hidden 120s cap would fail slow but
    // healthy drains (PDB waits, long termination grace). One
    // deadline is shared by every pod/node, not reset per pod.
    if positionals(&opts.rest).iter().any(|n| n.is_empty())
        || (positionals(&opts.rest).is_empty() && opts.selector.is_none())
    {
        bail!("error: You must specify a node name.");
    }
    if opts.field_selector.is_some() {
        bail!("error: --field-selector is not supported for drain");
    }
    let timeout = parse_timeout_flag(opts, None)?;
    let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
    let client = connect(opts).await?;
    let node_def = resolve_def(&client, "nodes").await?;
    let mut nodes = positionals(&opts.rest);
    if let Some(sel) = &opts.selector {
        // -l/--selector selects nodes (#146).
        let listed = client.list_label_selector(&node_def.gvr, None, sel).await?;
        let selected: Vec<String> = listed.iter().map(|o| obj_name(o).to_string()).collect();
        if nodes.is_empty() {
            nodes = selected;
        } else {
            nodes.retain(|n| selected.contains(n));
        }
        if nodes.is_empty() {
            bail!("error: no nodes match selector");
        }
    }
    for node in nodes {
        let to_evict = drain_preflight(opts, args, &client, &node_def, &node, deadline).await?;
        let evicted = drain_evict(opts, args, &client, &node, &to_evict, deadline).await?;
        // Wait for evicted pods to actually terminate, still under
        // the same shared deadline. Only HTTP 404 means gone; any
        // other error is a failure, not an eviction (#61).
        // --skip-wait-for-delete-timeout=N: give up waiting after
        // N seconds instead of failing the drain (#146).
        let skip_after = args
            .skip_wait_for_delete_timeout
            .as_deref()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|s| *s > 0)
            .map(std::time::Duration::from_secs);
        match skip_after {
            Some(d) => {
                // Only the skip timeout itself is forgiven; a
                // wait error inside it still fails the drain.
                if let Ok(result) =
                    tokio::time::timeout(d, drain_wait(opts, &client, &evicted, deadline)).await
                {
                    result?;
                }
            }
            None => drain_wait(opts, &client, &evicted, deadline).await?,
        }
        opts.emit(&format!(
            "node/{} {}",
            crate::ui::clean_text(&node),
            dry_verb(opts, "drained")
        ));
    }
    Ok(())
}

async fn drain_preflight(
    opts: &GlobalOpts,
    args: &super::typed::DrainArgs,
    client: &KubeClient,
    node_def: &ResourceDef,
    node: &str,
    deadline: Option<std::time::Instant>,
) -> Result<Vec<(String, String, String, String)>> {
    // Pre-flight (#61): classify every pod on the node before
    // cordoning or evicting anything, so a blocked pod (e.g.
    // unmanaged) cannot leave the node cordoned and
    // half-evicted.
    let pods = await_before_deadline(
        deadline,
        &format!("error: timed out draining node {node}"),
        client.list_field_selector(
            &Gvr::new("", "v1", "pods"),
            None,
            &format!("spec.nodeName={node}"),
        ),
    )
    .await?;
    let mut to_evict: Vec<(String, String, String, String)> = Vec::new();
    for pod in &pods {
        if let Some(sel) = &args.pod_selector {
            let labels = labels_value(&crate::types::KubeObject::parse(pod).metadata);
            if !selector_matches(sel, &labels) {
                continue;
            }
        }
        let ns = obj_namespace(pod).to_string();
        let name = obj_name(pod).to_string();
        match drain_pod_action(
            pod,
            args.ignore_daemonsets,
            args.delete_emptydir_data,
            args.force,
        ) {
            DrainAction::Skip(_) => {}
            DrainAction::Blocked(why) => bail!("error: {why}: {ns}/{name}"),
            DrainAction::Evict => to_evict.push((
                ns,
                name,
                pod.pointer("/metadata/uid")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                pod.pointer("/spec/nodeName")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            )),
        }
    }
    // Client dry-run sends no cordon patch at all; server
    // dry-run sends it with dryRun=All. Either way nothing is
    // actually cordoned or evicted below (#59).
    await_before_deadline(
        deadline,
        &format!("error: timed out draining node {node}"),
        merge_patch_maybe_dry(
            opts,
            client,
            node_def,
            None,
            node,
            json!({"spec": {"unschedulable": true}}),
            None,
        ),
    )
    .await?;
    opts.emit(&format!(
        "node/{} {}",
        crate::ui::clean_text(node),
        dry_verb(opts, "cordoned")
    ));
    Ok(to_evict)
}

async fn drain_evict(
    opts: &GlobalOpts,
    args: &super::typed::DrainArgs,
    client: &KubeClient,
    node: &str,
    to_evict: &[(String, String, String, String)],
    deadline: Option<std::time::Instant>,
) -> Result<Vec<(String, String, String, String)>> {
    let mut evicted: Vec<(String, String, String, String)> = Vec::new();
    for (ns, name, uid, node_name) in to_evict {
        if is_client_dry(opts) {
            opts.emit(&format!(
                "evicting pod {}/{} (dry run)",
                crate::ui::clean_text(ns),
                crate::ui::clean_text(name)
            ));
            continue;
        }
        if is_server_dry(opts) {
            // Dry eviction: apiserver/PDB validation only; the
            // pod keeps running, so there is nothing to wait
            // for and a PDB refusal is reported, not retried.
            await_before_deadline(
                deadline,
                &format!("error: timed out draining node {node}"),
                client.raw_request(
                    "POST",
                    &format!(
                        "/api/v1/namespaces/{}/pods/{}/eviction?dryRun=All",
                        crate::resource::encode_segment(ns),
                        crate::resource::encode_segment(name)
                    ),
                    Some(json!({
                        "kind": "Eviction",
                        "apiVersion": "policy/v1",
                        "metadata": {"name": name, "namespace": ns},
                        "deleteOptions": {"dryRun": ["All"]}
                    })),
                ),
            )
            .await?;
            opts.emit(&format!(
                "evicting pod {}/{} (dry run)",
                crate::ui::clean_text(ns),
                crate::ui::clean_text(name)
            ));
            continue;
        }
        evicted.push((
            ns.to_string(),
            name.to_string(),
            uid.to_string(),
            node_name.to_string(),
        ));
    }
    if is_client_dry(opts) || is_server_dry(opts) {
        return Ok(Vec::new());
    }
    // Concurrent eviction (#146): one PDB-blocked pod must not
    // stall eviction of the rest. PDB 429s retry per-pod under
    // the shared deadline.
    let grace = args
        .grace_period
        .as_deref()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|g| *g >= 0);
    let disable_eviction = args.disable_eviction;
    let results = futures::future::join_all(evicted.iter().map(|(ns, name, _, _)| async move {
        loop {
            let attempt = if disable_eviction {
                let mut body = json!({"kind": "DeleteOptions", "apiVersion": "v1"});
                if let Some(g) = grace {
                    body["gracePeriodSeconds"] = json!(g);
                }
                await_before_deadline(
                    deadline,
                    &format!("error: timed out draining node {node}"),
                    client.raw_request(
                        "DELETE",
                        &format!(
                            "/api/v1/namespaces/{}/pods/{}",
                            crate::resource::encode_segment(ns),
                            crate::resource::encode_segment(name)
                        ),
                        Some(body),
                    ),
                )
                .await
                .map(|_| ())
            } else {
                await_before_deadline(
                    deadline,
                    &format!(
                        "timed out waiting for PodDisruptionBudget to allow eviction of {ns}/{name}"
                    ),
                    client.evict_pod_grace(ns, name, grace),
                )
                .await
            };
            match attempt {
                Ok(()) => break Ok::<(), anyhow::Error>(()),
                Err(e) if is_not_found(&e.to_string()) => break Ok(()),
                Err(e) if is_pdb_block(&e.to_string()) && !disable_eviction => {
                    let sleep = match deadline {
                        Some(deadline) => {
                            let remaining =
                                deadline.saturating_duration_since(std::time::Instant::now());
                            if remaining.is_zero() {
                                break Err(anyhow::anyhow!(
                                    "timed out waiting for PodDisruptionBudget to allow eviction of {ns}/{name}"
                                ));
                            }
                            remaining.min(std::time::Duration::from_secs(5))
                        }
                        None => std::time::Duration::from_secs(5),
                    };
                    opts.emit(&format!(
                        "evicting pod {}/{} blocked by PodDisruptionBudget, retrying",
                        crate::ui::clean_text(ns),
                        crate::ui::clean_text(name)
                    ));
                    tokio::time::sleep(sleep).await;
                }
                Err(e) => break Err(e),
            }
        }
    }))
    .await;
    for ((ns, name, _, _), result) in evicted.iter().zip(results) {
        result?;
        opts.emit(&format!(
            "evicting pod {}/{}",
            crate::ui::clean_text(ns),
            crate::ui::clean_text(name)
        ));
    }
    Ok(evicted)
}

async fn drain_wait(
    opts: &GlobalOpts,
    client: &KubeClient,
    evicted: &[(String, String, String, String)],
    deadline: Option<std::time::Instant>,
) -> Result<()> {
    // List+Watch per pod instead of 500ms GET polling.
    for (ns, name, uid, node_name) in evicted {
        let field = format!("metadata.name={name}");
        let (uid, node_name) = (uid.clone(), node_name.clone());
        let met = client
            .watch_until(
                &Gvr::new("", "v1", "pods"),
                Some(ns),
                None,
                Some(&field),
                deadline,
                |items| match items.first() {
                    None => true,
                    Some(pod) => {
                        (!uid.is_empty()
                            && pod.pointer("/metadata/uid").and_then(|v| v.as_str())
                                != Some(uid.as_str()))
                            || (!node_name.is_empty()
                                && pod.pointer("/spec/nodeName").and_then(|v| v.as_str())
                                    != Some(node_name.as_str()))
                            || {
                                let pod = crate::types::Pod::parse(pod);
                                pod.metadata.deletion_timestamp.is_some()
                                    && matches!(pod.status.phase, Some("Succeeded" | "Failed"))
                            }
                    }
                },
            )
            .await?;
        if !met {
            bail!("error: timed out waiting for pod {ns}/{name} to terminate");
        }
        opts.emit(&format!("pod/{} evicted", crate::ui::clean_text(name)));
    }
    Ok(())
}

pub(crate) async fn cmd_taint(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Taint(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let mut positional = positionals(&opts.rest);
    // #143: validate resource type; `node/name` form unwraps.
    if let Some(first) = positional.first().cloned() {
        if let Some((ty, name)) = first.split_once('/') {
            if !matches!(ty, "node" | "nodes" | "no") {
                bail!("error: taint is only supported for nodes, got \"{ty}\"");
            }
            positional[0] = name.to_string();
        } else if matches!(first.as_str(), "node" | "nodes" | "no") {
            positional.remove(0);
        } else if crate::resource::registry().iter().any(|d| {
            d.kind != "Node"
                && !matches!(first.as_str(), "node" | "nodes" | "no")
                && (d.gvr.resource == first
                    || d.kind.eq_ignore_ascii_case(&first)
                    || d.aliases.contains(&first.as_str()))
        }) {
            bail!("error: taint is only supported for nodes, got \"{first}\"");
        }
    }
    let (mut nodes, taints): (Vec<String>, Vec<String>) = positional
        .into_iter()
        .partition(|a| !a.contains('=') && !a.contains(':') && !a.ends_with('-'));
    let select = args.all || opts.selector.is_some();
    if nodes.is_empty() && !select {
        bail!("error: You must specify a node name.");
    }
    if !nodes.is_empty() && select {
        bail!("error: --all/selector and node names cannot be specified together");
    }
    if taints.is_empty() {
        bail!("error: at least one taint update is required");
    }
    validate_taint_ops(&taints)?;
    let client = connect(opts).await?;
    let def = resolve_def(&client, "nodes").await?;
    if nodes.is_empty() {
        let objects = list_filtered(opts, &client, &def, None).await?;
        nodes = objects.iter().map(|o| obj_name(o).to_string()).collect();
        if nodes.is_empty() {
            bail!("error: no resources found");
        }
    }
    for node in &nodes {
        if node.is_empty() {
            bail!("error: You must specify a node name.");
        }
        let obj = client.get(&def.gvr, None, node).await?;
        let original: Vec<Value> = obj
            .pointer("/spec/taints")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut current = original.clone();
        apply_taints(&mut current, &taints, args.overwrite)?;
        // #143: strategic-merge PATCH spec.taints, not full PUT
        // (kubelet races / patch-only RBAC).
        let patch = taint_patch(&original, &current);
        let patched = if is_client_dry(opts) {
            let mut preview = obj;
            crate::kubectl::kustomize::strategic_merge(&mut preview, &patch);
            preview
        } else {
            let path = def.gvr.object_path(None, node);
            let path = if is_server_dry(opts) {
                format!("{path}?dryRun=All")
            } else {
                path
            };
            client
                .patch_typed(
                    &path,
                    "application/strategic-merge-patch+json",
                    serde_json::to_vec(&patch)?,
                )
                .await?
        };
        result_line(&def, &patched, &dry_verb(opts, "tainted"), opts);
    }
    Ok(())
}

/// Strategic-merge patch for spec.taints: the new list plus
/// `$patch: delete` entries for removed taints (a plain list
/// would merge and keep removals alive).
pub(crate) fn taint_patch(original: &[Value], current: &[Value]) -> Value {
    let key_effect = |t: &Value| {
        let parsed = crate::types::Taint::parse(t);
        (
            parsed.key.unwrap_or("").to_string(),
            parsed.effect.unwrap_or("").to_string(),
        )
    };
    let mut list = current.to_vec();
    for old in original {
        if !current.iter().any(|c| key_effect(c) == key_effect(old)) {
            let (key, effect) = key_effect(old);
            list.push(json!({"key": key, "effect": effect, "$patch": "delete"}));
        }
    }
    json!({"spec": {"taints": list}})
}

/// Reject conflicting add+remove of the same taint key/effect
/// in one invocation (#143), and validate every spec up front.
pub(crate) fn validate_taint_ops(taints: &[String]) -> Result<()> {
    let ops: Vec<TaintOp> = taints
        .iter()
        .map(|t| parse_taint_arg(t))
        .collect::<Result<_>>()?;
    for op in &ops {
        if let TaintOp::Add { key, effect, .. } = op
            && ops.iter().any(|other| {
                matches!(other, TaintOp::Remove { key: rk, effect: re }
                    if rk == key && re.as_deref().map(|e| e == effect).unwrap_or(true))
            })
        {
            bail!("error: conflicting taint add and remove for key \"{key}\"");
        }
    }
    Ok(())
}

pub(crate) async fn cmd_certificate(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Certificate(cert) = &opts.typed else {
        unreachable!("dispatch")
    };
    if cert.args().is_empty() || cert.args().iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a certificate signing request name.");
    }
    let client = connect(opts).await?;
    let sub = cert.subcommand();
    let def = resolve_def(&client, "certificatesigningrequests").await?;
    for name in cert.args() {
        let mut csr = client.get(&def.gvr, None, name).await?;
        let condition = csr_condition(sub == "approve", &crate::util::now_rfc3339());
        csr["status"]["conditions"] = json!([condition]);
        let verb = if sub == "approve" {
            "approved"
        } else {
            "denied"
        };
        if is_client_dry(opts) {
            result_line(&def, &csr, &dry_verb(opts, verb), opts);
            continue;
        }
        let path = format!(
            "/apis/certificates.k8s.io/v1/certificatesigningrequests/{}/approval{}",
            crate::resource::encode_segment(name),
            if is_server_dry(opts) {
                "?dryRun=All"
            } else {
                ""
            }
        );
        let updated = client.raw_request("PUT", &path, Some(csr)).await?;
        result_line(&def, &updated, &dry_verb(opts, verb), opts);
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
            p["metadata"]["ownerReferences"] =
                json!([{"kind": kind, "name": "o", "controller": true}]);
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
        // Terminal pods are evicted/deleted, not skipped (#146).
        assert_eq!(
            drain_pod_action(&pod(Some("ReplicaSet"), "Succeeded"), false, false, false),
            DrainAction::Evict
        );
        assert_eq!(
            drain_pod_action(&pod(Some("ReplicaSet"), "Failed"), false, false, false),
            DrainAction::Evict
        );
    }

    #[test]
    fn drain_controller_owner_decides_not_first_reference() {
        let mut p = pod(Some("ReplicaSet"), "Running");
        p["metadata"]["ownerReferences"] = json!([
            {"kind": "ReplicaSet", "name": "rs"},
            {"kind": "DaemonSet", "name": "ds", "controller": true},
        ]);
        assert_eq!(
            drain_pod_action(&p, true, false, false),
            DrainAction::Skip("DaemonSet-managed")
        );
        assert!(matches!(
            drain_pod_action(&p, false, false, false),
            DrainAction::Blocked(_)
        ));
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
        // Any controller:true owner counts, incl. CRD
        // controllers (#146); non-controller refs do not.
        for kind in ["Rollout", "Cluster", "Widget"] {
            assert_eq!(
                drain_pod_action(&pod(Some(kind), "Running"), false, false, false),
                DrainAction::Evict,
                "{kind}"
            );
        }
        let mut non_controller = pod(Some("ReplicaSet"), "Running");
        non_controller["metadata"]["ownerReferences"] =
            json!([{"kind": "ReplicaSet", "name": "rs"}]);
        assert!(matches!(
            drain_pod_action(&non_controller, false, false, false),
            DrainAction::Blocked(_)
        ));
        assert!(parse_taint_arg("k=v:Banana").is_err());
        assert!(parse_taint_arg("k:Banana-").is_err());
        assert!(parse_taint_arg("k=v:PreferNoSchedule").is_ok());
    }

    #[test]
    fn pdb_block_detection() {
        assert!(is_pdb_block("ApiError: 429 TooManyRequests"));
        assert!(is_pdb_block(
            "Cannot evict pod as it would violate the pod's disruption budget."
        ));
        assert!(!is_pdb_block("pods \"x\" not found"));
        assert!(!is_pdb_block("connection refused"));
        // A pod name containing 429 in the path is not a PDB block.
        assert!(!is_pdb_block(
            "/api/v1/namespaces/default/pods/web-429/eviction: code: 500"
        ));
        assert!(is_pdb_block(
            "Status { reason: \"TooManyRequests\", code: 429 }"
        ));
    }

    #[test]
    fn drain_not_found_and_timeout_parse() {
        // #61: only 404 ends the termination poll.
        assert!(is_not_found("Status { reason: \"NotFound\", code: 404 }"));
        assert!(!is_not_found("Status { reason: \"Forbidden\", code: 403 }"));
        assert!(!is_not_found(
            "/api/v1/namespaces/default/pods/web-404: code: 500"
        ));
        // --timeout=5m is 300s, not the 120s fallback.
        let opts = parse_args_for("drain", &["node1".into(), "--timeout=5m".into()]).unwrap();
        assert_eq!(
            parse_timeout_flag(&opts, Some(120.0)).unwrap(),
            Some(std::time::Duration::from_secs(300))
        );
        // No --timeout: kubectl default is no timeout, not 120s.
        let opts = parse_args_for("drain", &["node1".into()]).unwrap();
        assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
        // Invalid --timeout is a usage error at parse time,
        // before any kubeconfig/cluster contact.
        assert!(parse_args_for("drain", &["node1".into(), "--timeout=banana".into()]).is_err());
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
            true,
        )
        .unwrap();
        assert_eq!(current.len(), 2);
        assert_eq!(current[0]["value"], "cpu"); // same key+effect replaced
        apply_taints(&mut current, &["spot-".into()], false).unwrap();
        assert_eq!(current.len(), 1);
        apply_taints(&mut current, &["dedicated=cpu:NoSchedule-".into()], false).unwrap();
        assert!(current.is_empty());
        assert_eq!(
            parse_taint_arg("k=v:NoSchedule").unwrap(),
            TaintOp::Add {
                key: "k".into(),
                value: "v".into(),
                effect: "NoSchedule".into(),
            }
        );
        assert_eq!(
            parse_taint_arg("k-").unwrap(),
            TaintOp::Remove {
                key: "k".into(),
                effect: None,
            }
        );
        assert_eq!(
            parse_taint_arg("k:NoSchedule-").unwrap(),
            TaintOp::Remove {
                key: "k".into(),
                effect: Some("NoSchedule".into()),
            }
        );
        assert!(parse_taint_arg("k=v").is_err());
    }

    #[test]
    fn taint_remove_by_effect_keeps_other_effects() {
        // #67 repro A: removing dedicated:NoSchedule must keep
        // dedicated=gpu:NoExecute.
        let mut current = vec![
            json!({"key": "dedicated", "value": "gpu", "effect": "NoSchedule"}),
            json!({"key": "dedicated", "value": "gpu", "effect": "NoExecute"}),
            json!({"key": "spot", "value": "true", "effect": "NoSchedule"}),
        ];
        apply_taints(&mut current, &["dedicated:NoSchedule-".into()], false).unwrap();
        assert_eq!(
            current,
            vec![
                json!({"key": "dedicated", "value": "gpu", "effect": "NoExecute"}),
                json!({"key": "spot", "value": "true", "effect": "NoSchedule"}),
            ]
        );
        // key=value:effect- likewise matches key+effect only.
        apply_taints(&mut current, &["dedicated=other:NoExecute-".into()], false).unwrap();
        assert_eq!(current.len(), 1);
        // Bare key- still removes every effect for that key.
        let mut current = vec![
            json!({"key": "dedicated", "value": "gpu", "effect": "NoSchedule"}),
            json!({"key": "dedicated", "value": "gpu", "effect": "NoExecute"}),
        ];
        apply_taints(&mut current, &["dedicated-".into()], false).unwrap();
        assert!(current.is_empty());
    }

    #[test]
    fn taint_overwrite_requires_flag() {
        // #67 repro B: k=val1:NoSchedule + k=val2:NoSchedule
        // without --overwrite fails; with it, replaces.
        let mut current = vec![json!({"key": "k", "value": "val1", "effect": "NoSchedule"})];
        let err = apply_taints(&mut current, &["k=val2:NoSchedule".into()], false).unwrap_err();
        assert!(err.to_string().contains("--overwrite"), "{err}");
        assert_eq!(current[0]["value"], "val1");
        // Identical re-add and a different effect need no flag.
        apply_taints(&mut current, &["k=val1:NoSchedule".into()], false).unwrap();
        apply_taints(&mut current, &["k=val2:NoExecute".into()], false).unwrap();
        assert_eq!(current.len(), 2);
        apply_taints(&mut current, &["k=val2:NoSchedule".into()], true).unwrap();
        assert_eq!(current[0]["value"], "val2");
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

    #[test]
    fn taint_conflicts_and_type_143() {
        assert!(validate_taint_ops(&["k=v:NoSchedule".into(), "k:NoSchedule-".into()]).is_err());
        assert!(validate_taint_ops(&["k=v:NoSchedule".into(), "k-".into()]).is_err());
        assert!(validate_taint_ops(&["k=v:NoSchedule".into(), "k:NoExecute-".into()]).is_ok());
        // Wrong resource type rejected at parse validation.
        assert!(
            parse_args_for(
                "taint",
                &["pod".into(), "web".into(), "k=v:NoSchedule".into()]
            )
            .is_err()
        );
        // Selector form needs no node name.
        assert!(
            parse_args_for(
                "taint",
                &[
                    "nodes".into(),
                    "-l".into(),
                    "role=gpu".into(),
                    "k=v:NoSchedule".into()
                ]
            )
            .is_ok()
        );
        assert!(
            parse_args_for(
                "taint",
                &["nodes".into(), "--all".into(), "k=v:NoSchedule".into()]
            )
            .is_ok()
        );
        let patch = taint_patch(
            &[json!({"key": "k", "value": "v", "effect": "NoSchedule"})],
            &[],
        );
        assert_eq!(patch["spec"]["taints"][0]["$patch"], "delete");
    }
}
