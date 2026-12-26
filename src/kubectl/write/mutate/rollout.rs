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
            let mut last_reason: Option<String> = None;
            loop {
                let obj = await_before_deadline(
                    deadline,
                    "error: timed out waiting for the condition",
                    client.get(&def.gvr, ns.as_deref(), name),
                )
                .await?;
                match rollout_waiting_reason(&def.kind, &obj) {
                    None => {
                        println!(
                            "{}/{} successfully rolled out",
                            crate::ui::clean_text(&def.kind.to_lowercase()),
                            crate::ui::clean_text(name)
                        );
                        break;
                    }
                    Some(reason) => {
                        if last_reason.as_deref() != Some(&reason) {
                            println!(
                                "Waiting for {}/{name} rollout to finish: {reason}",
                                def.kind.to_lowercase()
                            );
                            last_reason = Some(reason);
                        }
                        if !watch {
                            break;
                        }
                        let sleep = match deadline {
                            Some(deadline) => {
                                let remaining =
                                    deadline.saturating_duration_since(std::time::Instant::now());
                                if remaining.is_zero() {
                                    bail!("error: timed out waiting for the condition");
                                }
                                remaining.min(std::time::Duration::from_secs(2))
                            }
                            None => std::time::Duration::from_secs(2),
                        };
                        tokio::time::sleep(sleep).await;
                    }
                }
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
            let rs_gvr = Gvr::new("apps", "v1", "replicasets");
            let sets = client
                .list(&rs_gvr, ns.as_deref())
                .await
                .unwrap_or_default();
            if args.revision().is_none() {
                println!("REVISION  CHANGE-CAUSE");
            }
            let owned_by = |rs: &Value| {
                crate::types::KubeObject::parse(rs)
                    .metadata
                    .owner_references
                    .iter()
                    .flatten()
                    .any(|o| o.name == Some(name))
            };
            let revision_of = |rs: &Value| {
                crate::types::KubeObject::parse(rs)
                    .metadata
                    .annotation("deployment.kubernetes.io/revision")
                    .and_then(|s| s.parse::<i64>().ok())
            };
            let mut revisions: Vec<(i64, String)> = sets
                .iter()
                .filter(|rs| owned_by(rs))
                .map(|rs| {
                    (
                        revision_of(rs).unwrap_or(0),
                        crate::types::KubeObject::parse(rs)
                            .metadata
                            .annotation("kubernetes.io/change-cause")
                            .unwrap_or("<none>")
                            .to_string(),
                    )
                })
                .collect();
            revisions.sort();
            if let Some(want) = args.revision() {
                // --revision N: show that revision's pod template.
                let want: i64 = want
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid --revision value \"{want}\""))?;
                let target = sets
                    .iter()
                    .find(|rs| owned_by(rs) && revision_of(rs) == Some(want))
                    .ok_or_else(|| {
                        anyhow::anyhow!("error: unable to find specified revision {want}")
                    })?;
                println!(
                    "{}/{} with revision #{want}",
                    def.kind.to_lowercase(),
                    crate::ui::clean_text(name)
                );
                println!("Pod Template:");
                let template = target
                    .pointer("/spec/template")
                    .cloned()
                    .unwrap_or(json!({}));
                print!("{}", crate::yaml::to_string(&template)?);
            } else {
                for (rev, cause) in revisions {
                    println!("{rev}         {}", crate::ui::clean_text(&cause));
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
            // Roll back to previous ReplicaSet template.
            let rs_gvr = Gvr::new("apps", "v1", "replicasets");
            let sets = client
                .list(&rs_gvr, ns.as_deref())
                .await
                .unwrap_or_default();
            let revision_of = |rs: &Value| {
                crate::types::KubeObject::parse(rs)
                    .metadata
                    .annotation("deployment.kubernetes.io/revision")
                    .and_then(|s| s.parse::<i64>().ok())
            };
            let mut owned: Vec<&Value> = sets
                .iter()
                .filter(|rs| {
                    crate::types::KubeObject::parse(rs)
                        .metadata
                        .owner_references
                        .iter()
                        .flatten()
                        .any(|o| o.name == Some(name))
                })
                .collect();
            owned.sort_by_key(|rs| revision_of(rs).unwrap_or(0));
            let target_rev = args.to_revision().and_then(|v| v.parse::<i64>().ok());
            let target = match target_rev {
                Some(rev) => owned.iter().find(|rs| revision_of(rs) == Some(rev)),
                None => owned.iter().rev().nth(1),
            }
            .ok_or_else(|| anyhow::anyhow!("error: no rollout history found"))?;
            let template = target
                .pointer("/spec/template")
                .cloned()
                .unwrap_or(json!({}));
            let patched = merge_patch_maybe_dry(
                opts,
                client,
                def,
                ns.as_deref(),
                name,
                json!({"spec": {"template": template}}),
                None,
            )
            .await?;
            result_line(def, &patched, &dry_verb(opts, "rolled back"), opts);
        }
        other => bail!("error: unknown rollout subcommand \"{other}\""),
    }
    Ok(true)
}
