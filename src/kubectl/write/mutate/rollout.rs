use super::*;

/// Parse `--timeout` as a Go duration (`5s`, `1m`, `1m30s`).
/// `default_secs` applies when the flag is absent; an explicit `0`
/// means no timeout (kubectl semantics). Invalid values error
/// instead of silently falling back.
pub(crate) fn parse_timeout_flag(
    opts: &GlobalOpts,
    default_secs: Option<f64>,
) -> Result<Option<std::time::Duration>> {
    let secs = match opts.typed.timeout() {
        Some(v) => crate::client::parse_duration_secs(v)
            .ok_or_else(|| anyhow::anyhow!("error: invalid --timeout value \"{v}\""))?,
        None => match default_secs {
            Some(secs) => secs,
            None => return Ok(None),
        },
    };
    if secs <= 0.0 {
        return Ok(None);
    }
    std::time::Duration::try_from_secs_f64(secs)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("error: invalid --timeout value"))
}

/// Await `fut`, but never past `deadline`: the kube-rs retry layer
/// retries 429/5xx with its own backoff, so without this a single
/// request (e.g. a PDB-refused eviction) can hang far past the
/// caller's `--timeout`.
pub(crate) async fn await_before_deadline<T>(
    deadline: Option<std::time::Instant>,
    timeout_msg: &str,
    fut: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    match deadline {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            tokio::time::timeout(remaining, fut)
                .await
                .map_err(|_| anyhow::anyhow!("{timeout_msg}"))?
        }
        None => fut.await,
    }
}

/// Why a rollout is not finished yet, or `None` when it is complete
/// (kubectl `rollout status` semantics, #60): the controller must
/// have observed the latest generation, all desired replicas must
/// be updated, no old replicas may remain, and all desired
/// replicas must be available/ready. Checking only
/// ready==updated==desired false-greens stuck rolling updates
/// (old pod available, new pod failing) in CI.
pub(crate) fn rollout_waiting_reason(kind: &str, obj: &Value) -> Option<String> {
    let deployment = crate::types::Deployment::parse(obj);
    let daemonset = crate::types::DaemonSet::parse(obj);
    let generation = deployment.metadata.generation.unwrap_or(0);
    let observed = if kind == "DaemonSet" {
        daemonset.status.observed_generation
    } else {
        deployment.status.observed_generation
    }
    .unwrap_or(0);
    if generation > observed {
        return Some("deployment spec update not yet observed...".into());
    }
    // #143: OnDelete rollouts complete manually; status must not
    // hang waiting for pods only a human delete will replace.
    let strategy_type = obj
        .pointer("/spec/updateStrategy/type")
        .and_then(|v| v.as_str());
    if matches!(kind, "StatefulSet" | "DaemonSet") && strategy_type == Some("OnDelete") {
        return None;
    }
    if kind == "StatefulSet" {
        let update_rev = obj
            .pointer("/status/updateRevision")
            .and_then(|v| v.as_str());
        let current_rev = obj
            .pointer("/status/currentRevision")
            .and_then(|v| v.as_str());
        if let (Some(u), Some(c)) = (update_rev, current_rev)
            && u != c
        {
            // Partitioned rollout: only replicas >= partition move;
            // once updatedReplicas reaches that count it is done
            // even though updateRevision != currentRevision.
            let desired = deployment.spec.replicas.unwrap_or(1);
            let partition = obj
                .pointer("/spec/updateStrategy/rollingUpdate/partition")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let want_updated = (desired - partition).max(0);
            let updated = deployment.status.updated_replicas.unwrap_or(0);
            let ready = deployment.status.ready_replicas.unwrap_or(0);
            if partition > 0 && updated >= want_updated && ready >= desired {
                return None;
            }
            return Some(format!(
                "waiting for statefulset rolling update to complete {updated} pods at revision {u}..."
            ));
        }
    }
    let (desired, replicas, updated, ready, available) = if kind == "DaemonSet" {
        let st = daemonset.status;
        (
            st.desired_number_scheduled.unwrap_or(0),
            st.current_number_scheduled.unwrap_or(0),
            st.updated_number_scheduled.unwrap_or(0),
            st.number_ready.unwrap_or(0),
            st.number_available.unwrap_or(0),
        )
    } else {
        let desired = deployment.spec.replicas.unwrap_or(1);
        let st = deployment.status;
        let ready = st.ready_replicas.unwrap_or(0);
        // StatefulSet availableReplicas is newer than readyReplicas;
        // fall back to ready when the field is absent entirely.
        let available = if kind == "StatefulSet" && st.available_replicas.is_none() {
            ready
        } else {
            st.available_replicas.unwrap_or(0)
        };
        (
            desired,
            st.replicas.unwrap_or(0),
            st.updated_replicas.unwrap_or(0),
            ready,
            available,
        )
    };
    if updated < desired {
        return Some(format!(
            "{updated} out of {desired} new replicas have been updated..."
        ));
    }
    if replicas > updated {
        return Some(format!(
            "{} old replicas are pending termination...",
            replicas - updated
        ));
    }
    if available < desired || ready < desired {
        return Some(format!(
            "{} of {desired} updated replicas are available...",
            available.min(ready)
        ));
    }
    None
}

/// Deployment ProgressDeadlineExceeded is a terminal failure,
/// not "keep waiting" (#143): rollout status exits non-zero.
pub(crate) fn rollout_status_error(kind: &str, obj: &Value) -> Option<String> {
    if kind != "Deployment" {
        return None;
    }
    let conds = obj.pointer("/status/conditions")?.as_array()?;
    conds.iter().find_map(|c| {
        (c.get("type").and_then(|v| v.as_str()) == Some("Progressing")
            && c.get("reason").and_then(|v| v.as_str()) == Some("ProgressDeadlineExceeded"))
        .then(|| {
            format!(
                "error: deployment exceeded its progress deadline{}",
                c.get("message")
                    .and_then(|v| v.as_str())
                    .map(|m| format!(": {}", crate::ui::clean_text(m)))
                    .unwrap_or_default()
            )
        })
    })
}

pub(crate) async fn cmd_rollout(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Rollout(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // Validate --timeout before connecting so a bad value fails fast.
    let timeout = parse_timeout_flag(opts, None)?;
    let client = connect(opts).await?;
    let sub = args.subcommand();
    let positional = args.args();
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to rollout.");
    }
    let (ty, names) = parse_type_names(positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    for name in &names {
        let ctx = RolloutCtx {
            opts,
            args,
            client: &client,
            def: &def,
            ns: &ns,
            sub,
            name,
            timeout,
        };
        if cmd_rollout_a(&ctx).await? || cmd_rollout_b(&ctx).await? || cmd_rollout_c(&ctx).await? {
            continue;
        }
        bail!("error: unknown rollout subcommand \"{sub}\"");
    }
    Ok(())
}

/// One rollout target shared by the subcommand groups; each
/// returns whether it handled `sub`.
struct RolloutCtx<'a> {
    opts: &'a GlobalOpts,
    args: &'a super::typed::RolloutCommand,
    client: &'a KubeClient,
    def: &'a ResourceDef,
    ns: &'a Option<String>,
    sub: &'a str,
    name: &'a str,
    timeout: Option<std::time::Duration>,
}

async fn cmd_rollout_a(ctx: &RolloutCtx<'_>) -> Result<bool> {
    let (opts, client, def, ns) = (ctx.opts, ctx.client, ctx.def, ctx.ns);
    let (sub, name, timeout) = (ctx.sub, ctx.name, ctx.timeout);
    match sub {
        "status" => {
            // kubectl defaults --watch=true for rollout status;
            // only an explicit --watch=false prints once (#60).
            let watch = !opts.watch_set || opts.watch;
            let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
            if !watch {
                let obj = await_before_deadline(
                    deadline,
                    "error: timed out waiting for the condition",
                    client.get(&def.gvr, ns.as_deref(), name),
                )
                .await?;
                if let Some(err) = rollout_status_error(&def.kind, &obj) {
                    bail!("{err}");
                }
                match rollout_waiting_reason(&def.kind, &obj) {
                    None => println!(
                        "{}/{} successfully rolled out",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(name)
                    ),
                    Some(reason) => println!(
                        "Waiting for {}/{name} rollout to finish: {reason}",
                        def.kind.to_lowercase()
                    ),
                }
            } else {
                // List+Watch, not 2s GET polling.
                let field = format!("metadata.name={name}");
                let kind = def.kind.clone();
                let mut last_reason: Option<String> = None;
                let mut status_err: Option<String> = None;
                let mut seen = false;
                let met = client
                    .watch_until(
                        &def.gvr,
                        ns.as_deref(),
                        None,
                        Some(&field),
                        deadline,
                        |items| match items.first() {
                            None => seen, // deleted mid-rollout: stop, error below
                            Some(obj) => {
                                seen = true;
                                if let Some(err) = rollout_status_error(&kind, obj) {
                                    status_err = Some(err);
                                    return true;
                                }
                                match rollout_waiting_reason(&kind, obj) {
                                    None => true,
                                    Some(reason) => {
                                        if last_reason.as_deref() != Some(&reason) {
                                            println!(
                                                "Waiting for {}/{name} rollout to finish: {reason}",
                                                kind.to_lowercase()
                                            );
                                            last_reason = Some(reason);
                                        }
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
                    bail!("error: timed out waiting for the condition");
                }
                println!(
                    "{}/{} successfully rolled out",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(name)
                );
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

async fn cmd_rollout_b(ctx: &RolloutCtx<'_>) -> Result<bool> {
    let (opts, args, client, def, ns) = (ctx.opts, ctx.args, ctx.client, ctx.def, ctx.ns);
    let (sub, name) = (ctx.sub, ctx.name);
    match sub {
        "history" => {
            let revisions = rollout_revisions(client, def, ns.as_deref(), name).await?;
            if args.revision().is_none() {
                println!("REVISION  CHANGE-CAUSE");
            }
            if let Some(want) = args.revision() {
                let want: i64 = want
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid --revision value \"{want}\""))?;
                let target = revisions.iter().find(|r| r.0 == want).ok_or_else(|| {
                    anyhow::anyhow!("error: unable to find specified revision {want}")
                })?;
                println!(
                    "{}/{} with revision #{want}",
                    def.kind.to_lowercase(),
                    crate::ui::clean_text(name)
                );
                println!("Pod Template:");
                print!("{}", crate::yaml::to_string(&target.2)?);
            } else {
                for (rev, cause, _) in &revisions {
                    println!("{rev}         {}", crate::ui::clean_text(cause));
                }
            }
        }
        "restart" => {
            let now = crate::util::now_rfc3339();
            let patched = merge_patch_maybe_dry(
                opts,
                client,
                def,
                ns.as_deref(),
                name,
                json!({"spec": {"template": {"metadata": {"annotations": {
                    "kubectl.kubernetes.io/restartedAt": now
                }}}}}),
                None,
            )
            .await?;
            result_line(def, &patched, &dry_verb(opts, "restarted"), opts);
        }
        "pause" | "resume" => {
            let patched = merge_patch_maybe_dry(
                opts,
                client,
                def,
                ns.as_deref(),
                name,
                json!({"spec": {"paused": sub == "pause"}}),
                None,
            )
            .await?;
            result_line(
                def,
                &patched,
                &dry_verb(opts, if sub == "pause" { "paused" } else { "resumed" }),
                opts,
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}

async fn cmd_rollout_c(ctx: &RolloutCtx<'_>) -> Result<bool> {
    let (opts, args, client, def) = (ctx.opts, ctx.args, ctx.client, ctx.def);
    let (ns, sub, name) = (ctx.ns, ctx.sub, ctx.name);
    match sub {
        "undo" => {
            // #143: invalid --to-revision errors (was silently
            // "previous"); paused deployments cannot roll back.
            let target_rev =
                match args.to_revision() {
                    Some(v) => Some(v.parse::<i64>().map_err(|_| {
                        anyhow::anyhow!("error: invalid --to-revision value \"{v}\"")
                    })?),
                    None => None,
                };
            let current = client.get(&def.gvr, ns.as_deref(), name).await?;
            if current.pointer("/spec/paused").and_then(|v| v.as_bool()) == Some(true) {
                bail!("error: cannot rollback a paused deployment");
            }
            let revisions = rollout_revisions(client, def, ns.as_deref(), name).await?;
            let target = match target_rev {
                Some(rev) => revisions.iter().find(|r| r.0 == rev),
                None => revisions.iter().rev().nth(1),
            }
            .ok_or_else(|| anyhow::anyhow!("error: no rollout history found"))?;
            let mut template = target.2.clone();
            // Strip pod-template-hash and replace (not merge) the
            // template so fields added in the broken revision do
            // not survive the rollback (#143).
            if let Some(labels) = template
                .pointer_mut("/metadata/labels")
                .and_then(|v| v.as_object_mut())
            {
                labels.remove("pod-template-hash");
            }
            let patch = json!([{"op": "replace", "path": "/spec/template", "value": template}]);
            let patched = if super::super::is_client_dry(opts) {
                let mut obj = current;
                crate::kubectl::kustomize::apply_json6902(&mut obj, &patch);
                obj
            } else {
                let path = def.gvr.object_path(ns.as_deref(), name);
                let path = if super::super::is_server_dry(opts) {
                    format!("{path}?dryRun=All")
                } else {
                    path
                };
                client
                    .patch_typed(
                        &path,
                        "application/json-patch+json",
                        serde_json::to_vec(&patch)?,
                    )
                    .await?
            };
            result_line(def, &patched, &dry_verb(opts, "rolled back"), opts);
        }
        other => bail!("error: unknown rollout subcommand \"{other}\""),
    }
    Ok(true)
}

/// (revision, change-cause, pod template) for Deployment
/// ReplicaSets and StatefulSet/DaemonSet ControllerRevisions
/// (#143), sorted by revision.
pub(crate) async fn rollout_revisions(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
) -> Result<Vec<(i64, String, Value)>> {
    let (resource, template_ptr) = match def.kind.as_str() {
        "StatefulSet" | "DaemonSet" => ("controllerrevisions", "/data/spec/template"),
        _ => ("replicasets", "/spec/template"),
    };
    let gvr = Gvr::new("apps", "v1", resource);
    let items = client.list(&gvr, ns).await?;
    let mut revisions: Vec<(i64, String, Value)> = items
        .iter()
        .filter(|item| {
            crate::types::KubeObject::parse(item)
                .metadata
                .owner_references
                .iter()
                .flatten()
                .any(|o| o.name == Some(name) && o.kind.map(|k| k == def.kind).unwrap_or(true))
        })
        .map(|item| {
            let meta = crate::types::KubeObject::parse(item).metadata;
            let revision = item
                .get("revision")
                .and_then(|v| v.as_i64())
                .or_else(|| {
                    meta.annotation("deployment.kubernetes.io/revision")
                        .and_then(|s| s.parse::<i64>().ok())
                })
                .unwrap_or(0);
            (
                revision,
                meta.annotation("kubernetes.io/change-cause")
                    .unwrap_or("<none>")
                    .to_string(),
                item.pointer(template_ptr).cloned().unwrap_or(json!({})),
            )
        })
        .collect();
    revisions.sort_by_key(|r| r.0);
    Ok(revisions)
}
