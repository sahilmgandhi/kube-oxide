// SPDX-License-Identifier: Apache-2.0
//! patch/scale/label/rollout/set/expose/run/autoscale/wait/diff/edit (split from write.rs, #33).

use super::*;

/// Positionals from rest, skipping flags and their values.
pub fn positionals(rest: &[String]) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-p",
        "--patch",
        "--set",
        "--set-string",
        "--set-json",
        "--set-file",
        "--set-literal",
        "--values",
        "--show-only",
        "--output-dir",
        "--kube-version",
        "--api-versions",
        "--destination",
        "-d",
        "--history-max",
        "--keyring",
        "--username",
        "--password",
        "--ca-file",
        "--cert-file",
        "--key-file",
        "--timeout",
        "--version",
        "--repo",
        "--type",
        "--replicas",
        "--port",
        "--target-port",
        "--name",
        "--manifest",
        "--archive",
        "--image",
        "--restart",
        "--min",
        "--max",
        "--cpu-percent",
        "--for",
        "--timeout",
        "--to-revision",
        "--grace-period",
        "--limits",
        "--requests",
        "--from-literal",
        "--from-file",
        "-c",
        "--container",
        "--tail",
        "--since",
        "--selector",
        "-l",
        "--field-selector",
        "--include",
        "--exclude",
        "--output",
        "-output",
        "--kubernetes-version",
        "-kubernetes-version",
        "--schema-location",
        "--api-version",
        "--cert",
        "--key",
        "--docker-server",
        "--docker-username",
        "--docker-password",
        "--docker-email",
        "--duration",
        "--address",
        "--include",
        "--exclude",
        "--from-env-file",
        "--tcp",
        "--external-name",
        "--clusterip",
        "--schedule",
        "--limits",
        "--requests",
        "--certificate-authority",
        "--tls-server-name",
        "--proxy-url",
        "--field-manager",
        "--api-group",
        "--verbs",
        "--categories",
        "--kustomize",
        "-k",
        "--cascade",
        "--description",
        "--node-port",
        "--from",
        "-d",
        "--patch-file",
        "--subresource",
        "--current-replicas",
        "--protocol",
        "--env",
        "--overrides",
        "--labels",
        "--group",
        "--serviceaccount",
        "--revision",
        "--since-time",
        "--limit-bytes",
        "--chunk-size",
        "--raw",
        "--audience",
        "--rule",
        "--class",
        "--annotation",
        "--verb",
        "--resource",
        "--resource-name",
        "--role",
        "--clusterrole",
        "--hard",
        "--value",
        "--preemption-policy",
        "--min-available",
        "--max-unavailable",
        "--copy-to",
        "--target",
        "--reject-paths",
        "--api-prefix",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" {
            out.extend_from_slice(&rest[i + 1..]);
            break;
        }
        if VALUE_FLAGS.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}

pub fn flag_value(rest: &[String], flag: &str) -> Option<String> {
    // pflag semantics: last occurrence wins.
    let mut result = None;
    let mut iter = rest.iter().take_while(|a| a.as_str() != "--");
    while let Some(arg) = iter.next() {
        if arg == flag {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
            result = Some(v.to_string());
        }
    }
    result
}

pub(crate) async fn cmd_patch(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Patch(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let patch_text = match (&args.patch, &args.patch_file) {
        (Some(p), None) => p.clone(),
        (None, Some(path)) => {
            crate::fsutil::read_text_capped(std::path::Path::new(path), 16 * 1024 * 1024)
                .ok_or_else(|| anyhow::anyhow!("error: cannot read --patch-file {path}"))?
        }
        (Some(_), Some(_)) => {
            bail!("error: --patch and --patch-file cannot be specified together")
        }
        (None, None) => bail!("error: must specify --patch or --patch-file"),
    };
    let patch_type = args
        .patch_type
        .clone()
        .unwrap_or_else(|| "strategic".into());
    // An unknown --type must not silently become strategic-merge.
    let content_type = match patch_type.as_str() {
        "merge" => "application/merge-patch+json",
        "json" => "application/json-patch+json",
        "strategic" => "application/strategic-merge-patch+json",
        other => bail!("error: invalid --type value \"{other}\" (merge|json|strategic)"),
    };
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to patch.");
    }
    for name in names {
        if is_client_dry(opts) {
            if matches!(opts.output.as_deref(), Some("yaml" | "json")) {
                let mut obj = client.get(&def.gvr, ns.as_deref(), &name).await?;
                if let Ok(patch) = serde_json::from_str::<Value>(&patch_text) {
                    crate::kubectl::kustomize::strategic_merge(&mut obj, &patch);
                }
                print_objects(opts, &def, &[obj], true)?;
            } else {
                println!(
                    "{}/{} patched (dry run)",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(&name)
                );
            }
            continue;
        }
        // Server dry-run must reach the apiserver so invalid patches
        // (e.g. JSON Patch removing a missing path) fail validation.
        let mut path = def.gvr.object_path(ns.as_deref(), &name);
        if let Some(sub) = &args.subresource {
            if sub.is_empty() || !sub.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                bail!("error: invalid --subresource \"{sub}\"");
            }
            path = format!("{path}/{sub}");
        }
        let path = if is_server_dry(opts) {
            format!("{path}?dryRun=All")
        } else {
            path
        };
        let patched = client
            .patch_typed(&path, content_type, patch_text.clone().into_bytes())
            .await?;
        result_line(&def, &patched, &dry_verb(opts, "patched"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_scale(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Scale(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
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
        None => bail!("error: --replicas is required"),
    };
    let mut names = names;
    if names.is_empty() && opts.selector.is_some() {
        let objects = client.list(&def.gvr, ns.as_deref()).await?;
        names = filter_objects(opts, objects)
            .iter()
            .map(|o| obj_name(o).to_string())
            .collect();
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to scale.");
    }
    let current_replicas: Option<i64> = match &args.current_replicas {
        Some(v) => Some(
            v.parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --current-replicas value \"{v}\""))?,
        ),
        None => None,
    };
    for name in names {
        if let Some(want_current) = current_replicas {
            let current = client.get(&def.gvr, ns.as_deref(), &name).await?;
            let actual = current
                .pointer("/spec/replicas")
                .and_then(|v| v.as_i64())
                .unwrap_or(1);
            if actual != want_current {
                bail!(
                    "error: {}/{name} current replicas {actual} != --current-replicas {want_current}",
                    def.kind.to_lowercase()
                );
            }
        }
        let patched = merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            ns.as_deref(),
            &name,
            json!({"spec": {"replicas": replicas}}),
            None,
        )
        .await?;
        result_line(&def, &patched, &dry_verb(opts, "scaled"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_label_annotate(opts: &GlobalOpts, annotate: bool) -> Result<()> {
    let (positional, overwrite, all) = match &opts.typed {
        super::typed::TypedCommand::Label(a) => (&a.args, a.overwrite, a.all),
        super::typed::TypedCommand::Annotate(a) => (&a.args, a.overwrite, a.all),
        _ => unreachable!("dispatch"),
    };
    let client = connect(opts).await?;
    let (ty, rest) = parse_type_names(positional);
    // rest = names..., then k=v / k- pairs (contain = or end with -)
    let (mut names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    // -l/--all selects by label instead of naming (#122); the
    // names are resolved after def/ns below.
    let select_by_label = all || opts.selector.is_some();
    if names.is_empty() && !select_by_label {
        bail!("error: You must specify a resource name.");
    }
    if pairs.is_empty() {
        bail!(
            "error: at least one {} update is required",
            if annotate { "annotation" } else { "label" }
        );
    }
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    if names.is_empty() && select_by_label {
        let objects = client.list(&def.gvr, ns.as_deref()).await?;
        names = filter_objects(opts, objects)
            .iter()
            .map(|o| obj_name(o).to_string())
            .collect();
        if names.is_empty() {
            bail!("error: no resources found");
        }
    }
    if names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name.");
    }
    let field = if annotate { "annotations" } else { "labels" };
    let mut patch_map = serde_json::Map::new();
    for pair in &pairs {
        if let Some((k, v)) = pair.split_once('=') {
            patch_map.insert(k.into(), Value::String(v.into()));
        } else if let Some(k) = pair.strip_suffix('-') {
            patch_map.insert(k.into(), Value::Null);
        }
    }
    for name in names {
        let mut base = None;
        if !overwrite {
            let current = client.get(&def.gvr, ns.as_deref(), &name).await?;
            let existing = current.pointer(&format!("/metadata/{field}"));
            for (k, v) in &patch_map {
                if v.is_null() {
                    continue;
                }
                if let Some(old) = existing.and_then(|m| m.get(k)).and_then(|v| v.as_str())
                    && Some(old) != v.as_str()
                {
                    bail!("error: '{k}' already has a value ({old}), and --overwrite is false");
                }
            }
            base = Some(current);
        }
        let patched = merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            ns.as_deref(),
            &name,
            json!({"metadata": {field: patch_map.clone()}}),
            base,
        )
        .await?;
        result_line(
            &def,
            &patched,
            &dry_verb(opts, if annotate { "annotated" } else { "labeled" }),
            opts,
        );
    }
    Ok(())
}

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
    if names.is_empty() {
        bail!("error: You must specify a resource name.");
    }
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    for name in &names {
        let mut obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        // Pod spec location: spec.template.spec for workloads, spec for pods.
        let pod_spec_ptr = if def.gvr.resource == "pods" {
            "/spec"
        } else {
            "/spec/template/spec"
        };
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
        let mut custom_patch: Option<Value> = None;
        match sub {
            "selector" => {
                // set selector TYPE NAME 'app=web,tier=fe'
                let mut match_labels = serde_json::Map::new();
                for pair in &pairs {
                    for term in pair.split(',') {
                        if let Some((k, v)) = term.trim().split_once('=') {
                            match_labels.insert(k.trim().to_string(), json!(v.trim()));
                        }
                    }
                }
                if match_labels.is_empty() {
                    bail!("error: set selector requires a label selector");
                }
                let mut template_labels = obj
                    .pointer("/spec/template/metadata/labels")
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or_default();
                for (k, v) in &match_labels {
                    template_labels.insert(k.clone(), v.clone());
                }
                custom_patch = Some(json!({"spec": {
                    "selector": {"matchLabels": match_labels},
                    "template": {"metadata": {"labels": template_labels}}
                }}));
            }
            "subject" => {
                // set subject rolebinding NAME --user/--group/--serviceaccount
                let mut subjects = Vec::new();
                if let Some(user) = &opts.user {
                    for u in user.split(',').filter(|s| !s.is_empty()) {
                        subjects.push(json!({"kind": "User", "name": u,
                            "apiGroup": "rbac.authorization.k8s.io"}));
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
                if subjects.is_empty() {
                    bail!("error: set subject requires --user/--group/--serviceaccount");
                }
                custom_patch = Some(json!({"subjects": subjects}));
            }
            "serviceaccount" => {
                let sa = service_account.clone().unwrap_or_default();
                if def.gvr.resource == "pods" {
                    custom_patch = Some(json!({"spec": {"serviceAccountName": sa}}));
                } else {
                    custom_patch = Some(json!({"spec": {"template": {"spec": {
                        "serviceAccountName": sa
                    }}}}));
                }
            }
            "image" => {
                for pair in &pairs {
                    let Some((container, image)) = pair.split_once('=') else {
                        bail!("error: invalid set image update \"{pair}\" (CONTAINER=IMAGE)");
                    };
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            if (container == "*"
                                || crate::types::Container::parse(c).name == Some(container))
                                && let Some(obj) = c.as_object_mut()
                            {
                                obj.insert("image".into(), Value::String(image.into()));
                            }
                        }
                    }
                }
            }
            "env" => {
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
                            if !container_selected(
                                args.containers(),
                                crate::types::Container::parse(c).name,
                            ) {
                                continue;
                            }
                            if let Some(container_obj) = c.as_object_mut() {
                                let env_from_arr =
                                    container_obj.entry("envFrom").or_insert_with(|| json!([]));
                                if let Some(arr) = env_from_arr.as_array_mut()
                                    && !arr.contains(&env_from)
                                {
                                    arr.push(env_from.clone());
                                }
                            }
                        }
                    }
                }
                for pair in &pairs {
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
                            if !container_selected(
                                args.containers(),
                                crate::types::Container::parse(c).name,
                            ) {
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
            "resources" => {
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
            other => bail!(
                "error: unknown set subcommand \"{other}\" (image|env|resources|selector|subject|serviceaccount)"
            ),
        }
        let patch = if let Some(custom) = custom_patch {
            custom
        } else if def.gvr.resource == "pods" {
            json!({"spec": obj.get("spec").cloned().unwrap_or(json!({}))})
        } else {
            json!({"spec": {"template": {"spec": obj
                .pointer("/spec/template/spec")
                .cloned()
                .unwrap_or(json!({}))}}})
        };
        let replaced =
            merge_patch_maybe_dry(opts, &client, &def, ns.as_deref(), name, patch, Some(obj))
                .await?;
        result_line(
            &def,
            &replaced,
            &dry_verb(opts, &format!("{sub} updated")),
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_expose(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Expose(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let port: i64 = match &args.port {
        Some(v) => crate::kubectl::kustomize::parse_port(v, "--port")?,
        None => bail!("error: --port is required"),
    };
    // A named targetPort stays a string; an invalid numeric one
    // errors instead of silently becoming --port.
    let target_port: Value = match &args.target_port {
        Some(v) if v.chars().all(|c| c.is_ascii_digit()) => {
            json!(crate::kubectl::kustomize::parse_port(v, "--target-port")?)
        }
        Some(v) if !v.is_empty() => json!(v),
        _ => json!(port),
    };
    let svc_type = args
        .service_type
        .clone()
        .unwrap_or_else(|| "ClusterIP".into());
    if !matches!(
        svc_type.as_str(),
        "ClusterIP" | "NodePort" | "LoadBalancer" | "ExternalName"
    ) {
        bail!("error: invalid --type value \"{svc_type}\"");
    }
    if let Some(protocol) = &args.protocol
        && !matches!(protocol.as_str(), "TCP" | "UDP" | "SCTP")
    {
        bail!("error: invalid --protocol value \"{protocol}\" (TCP|UDP|SCTP)");
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to expose.");
    }
    for name in &names {
        let source = client.get(&def.gvr, ns.as_deref(), name).await?;
        let deployment = crate::types::Deployment::parse(&source);
        let template_labels = deployment
            .spec
            .template
            .as_ref()
            .and_then(|t| t.metadata.labels.as_ref());
        let selector_map = template_labels.or(deployment.metadata.labels.as_ref());
        let selector = match selector_map {
            Some(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| {
                        (
                            k.to_string(),
                            v.map(|v| Value::String(v.to_string()))
                                .unwrap_or(Value::Null),
                        )
                    })
                    .collect(),
            ),
            None => json!({}),
        };
        if selector.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            bail!("error: couldn't find selector for {name}; refusing to expose all pods");
        }
        let svc_name = args.name.clone().unwrap_or_else(|| name.clone());
        let svc = json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": {"name": svc_name, "labels": {"run": name}},
            "spec": {"type": svc_type, "selector": selector,
                     "ports": [{"port": port, "targetPort": target_port,
                                "protocol": args.protocol.clone().unwrap_or_else(|| "TCP".into())}]}
        });
        let svc_def = resolve_def(&client, "services").await?;
        let created = create_maybe_dry(opts, &client, &svc_def, ns.as_deref(), svc).await?;
        result_line(&svc_def, &created, &dry_verb(opts, "exposed"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_run(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Run(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let positional = &args.args;
    let name = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let image = args
        .image
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: --image is required"))?;
    if name.is_empty() || image.is_empty() {
        bail!("error: You must specify a pod name and --image.");
    }
    let restart = args.restart.clone().unwrap_or_else(|| "Always".into());
    if !matches!(restart.as_str(), "Always" | "OnFailure" | "Never") {
        bail!("error: invalid --restart value \"{restart}\" (Always|OnFailure|Never)");
    }
    let run_port: Option<i64> = match &args.port {
        Some(v) => Some(crate::kubectl::kustomize::parse_port(v, "--port")?),
        None => None,
    };
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    let mut container = json!({"name": name, "image": image});
    if !command.is_empty() {
        if args.command_only {
            container["command"] = json!(command);
        } else {
            container["args"] = json!(command);
        }
    }
    if let Some(port) = run_port {
        container["ports"] = json!([{"containerPort": port}]);
    }
    if args.stdin || args.tty {
        container["stdin"] = json!(true);
        container["stdinOnce"] = json!(true);
        container["tty"] = json!(args.tty);
    }
    if !args.env.is_empty() {
        let mut env = Vec::new();
        for pair in &args.env {
            for term in pair.split(',') {
                let (k, v) = term
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("error: invalid --env \"{term}\""))?;
                env.push(json!({"name": k, "value": v}));
            }
        }
        container["env"] = json!(env);
    }
    let mut labels = json!({"run": name});
    if let Some(spec) = &args.labels {
        for term in spec.split(',') {
            if let Some((k, v)) = term.trim().split_once('=') {
                labels[k.trim()] = json!(v.trim());
            }
        }
    }
    let mut pod = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "labels": labels},
        "spec": {"restartPolicy": restart, "containers": [container]}
    });
    if let Some(overrides) = &args.overrides {
        // --overrides is a JSON strategic-merge patch on the pod.
        let patch: Value = serde_json::from_str(overrides)
            .map_err(|e| anyhow::anyhow!("error: invalid --overrides JSON: {e}"))?;
        crate::kubectl::kustomize::strategic_merge(&mut pod, &patch);
    }
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), "pods").await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), pod).await?;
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
    if args.expose {
        let svc_port = run_port.unwrap_or(80);
        let svc = json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": {"name": name, "labels": {"run": name}},
            "spec": {"selector": {"run": name},
                     "ports": [{"port": svc_port, "targetPort": svc_port}]}
        });
        let svc_def = resolve_def_optional(client.as_ref(), "services").await?;
        let created_svc =
            create_maybe_dry_optional(opts, client.as_ref(), &svc_def, ns.as_deref(), svc).await?;
        result_line(
            &svc_def,
            &created_svc,
            if opts.dry_run.is_some() {
                "created (dry run)"
            } else {
                "created"
            },
            opts,
        );
    }
    if opts.dry_run.is_none()
        && let Some(client) = client.as_ref()
    {
        let ns_name = ns.clone().unwrap_or_else(|| "default".into());
        if args.stdin || args.tty {
            // Attach like `kubectl run -it`, retrying while the
            // pod starts; --rm deletes afterwards.
            let mut last_err = None;
            let mut attached_ok = false;
            for _ in 0..120 {
                match client
                    .attach_with(&ns_name, &name, Some(&name), true, args.tty)
                    .await
                {
                    Ok(attached) => {
                        let code = run_attached(attached, true, args.tty).await?;
                        attached_ok = true;
                        if args.rm {
                            let _ = client.delete(&def.gvr, ns.as_deref(), &name).await;
                            println!("pod \"{name}\" deleted");
                        }
                        if code != 0 {
                            return Err(crate::util::ExitError(code).into());
                        }
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e);
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                }
            }
            if !attached_ok && let Some(e) = last_err {
                return Err(e);
            }
        } else if args.rm {
            // --rm without attach: wait for a terminal phase,
            // then delete (kubectl run --rm semantics).
            loop {
                let obj = client.get(&def.gvr, ns.as_deref(), &name).await?;
                let phase = obj
                    .pointer("/status/phase")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if matches!(phase, "Succeeded" | "Failed") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            client.delete(&def.gvr, ns.as_deref(), &name).await?;
            println!("pod \"{name}\" deleted");
        }
    }
    Ok(())
}

pub(crate) async fn cmd_autoscale(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Autoscale(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let (ty, names) = parse_type_names(&args.args);
    let parse_nonneg = |value: &Option<String>, flag: &str, default: Option<i64>| -> Result<i64> {
        match value {
            Some(v) => {
                let n: i64 = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid {flag} value \"{v}\""))?;
                if n < 0 {
                    bail!("error: {flag} must be >= 0");
                }
                Ok(n)
            }
            None => default.ok_or_else(|| anyhow::anyhow!("error: {flag} is required")),
        }
    };
    let min = parse_nonneg(&args.min, "--min", Some(1))?;
    let max = parse_nonneg(&args.max, "--max", None)?;
    let cpu = parse_nonneg(&args.cpu_percent, "--cpu-percent", Some(80))?;
    if max == 0 || min > max {
        bail!("error: --max must be >= 1 and >= --min");
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to autoscale.");
    }
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), &ty).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    for name in &names {
        let hpa = json!({
            "apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler",
            "metadata": {"name": args.name.clone().unwrap_or_else(|| name.clone())},
            "spec": {
                "scaleTargetRef": {"apiVersion": format!("{}/{}", def.gvr.group, def.gvr.version).trim_start_matches('/').to_string(),
                                   "kind": def.kind, "name": name},
                "minReplicas": min, "maxReplicas": max,
                "metrics": [{"type": "Resource", "resource": {"name": "cpu",
                    "target": {"type": "Utilization", "averageUtilization": cpu}}}]
            }
        });
        let hpa_def = resolve_def_optional(client.as_ref(), "hpa").await?;
        let created =
            create_maybe_dry_optional(opts, client.as_ref(), &hpa_def, ns.as_deref(), hpa).await?;
        result_line(&hpa_def, &created, &dry_verb(opts, "autoscaled"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_wait(opts: &GlobalOpts) -> Result<()> {
    // #79: invalid --timeout errors (was silently 30s); 0 = no timeout.
    let timeout = parse_timeout_flag(opts, Some(30.0))?;
    let super::typed::TypedCommand::Wait(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, mut names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let selector_given = opts.selector.is_some() || opts.field_selector.is_some();
    let condition = args
        .for_condition
        .clone()
        .unwrap_or_else(|| "condition=Ready".into());
    let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
    loop {
        if names.is_empty() && selector_given {
            // wait -l app=web --for=condition=Ready: resolve the
            // selector each round so --for=create also waits for
            // a matching object to appear (#121).
            let objects = client.list(&def.gvr, ns.as_deref()).await?;
            names = filter_objects(opts, objects)
                .iter()
                .map(|o| obj_name(o).to_string())
                .collect();
        }
        if names.is_empty() {
            if !selector_given {
                bail!("error: You must specify a resource name to wait on.");
            }
            if deadline.is_some_and(|d| std::time::Instant::now() > d) {
                bail!(
                    "error: timed out waiting for the condition on {}",
                    def.kind.to_lowercase()
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            continue;
        }
        let mut all_met = true;
        for name in &names {
            let obj = match client.get(&def.gvr, ns.as_deref(), name).await {
                Ok(obj) => obj,
                Err(e)
                    if (condition == "delete" || condition == "create")
                        && (e.to_string().contains("NotFound")
                            || e.to_string().contains("404")) =>
                {
                    if condition == "delete" {
                        continue;
                    }
                    all_met = false;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let met = if let Some(cond) = condition.strip_prefix("condition=") {
                let (cond, want) = match cond.split_once('=') {
                    Some((c, w)) => (c, w),
                    None => (cond, "True"),
                };
                crate::types::StatusConditions::parse(&obj)
                    .status
                    .conditions
                    .iter()
                    .flatten()
                    .any(|c| c.type_ == Some(cond) && c.status == Some(want))
            } else if let Some(expr) = condition.strip_prefix("jsonpath=") {
                // --for=jsonpath='{.status.phase}'=Running
                match expr.rsplit_once('=') {
                    Some((path, want)) => {
                        jsonpath(path, &obj).first().map(|v| v.as_str()) == Some(want)
                    }
                    None => !jsonpath(expr, &obj).is_empty(),
                }
            } else if condition == "create" {
                true // get succeeded: it exists
            } else {
                false // delete: get succeeded, so not deleted yet
            };
            if !met {
                all_met = false;
            }
        }
        if all_met {
            for name in &names {
                println!(
                    "{}/{} condition met",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(name)
                );
            }
            return Ok(());
        }
        if deadline.is_some_and(|d| std::time::Instant::now() > d) {
            bail!(
                "error: timed out waiting for the condition on {}/{}",
                def.kind.to_lowercase(),
                names.join(", ")
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

pub(crate) async fn cmd_diff(opts: &GlobalOpts) -> Result<()> {
    // Exit 1 = differences found; errors exit >1 so CI can tell
    // them apart (#121).
    match cmd_diff_inner(opts).await {
        Ok(()) => Ok(()),
        Err(e) if crate::util::exit_code_of(&e) == Some(1) => Err(e),
        Err(e) => {
            eprintln!(
                "{}",
                crate::ui::clean_lines(&crate::util::format_api_error(&e.to_string()))
            );
            Err(crate::util::ExitError(2).into())
        }
    }
}

async fn cmd_diff_inner(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Diff(_args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let mut exit = 0;
    fn normalize(value: &Value) -> Value {
        let mut clean = value.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|m| m.as_object_mut()) {
            for key in [
                "managedFields",
                "uid",
                "creationTimestamp",
                "generation",
                "resourceVersion",
                "selfLink",
            ] {
                meta.remove(key);
            }
            if let Some(ann) = meta.get_mut("annotations").and_then(|a| a.as_object_mut()) {
                ann.remove("kubectl.kubernetes.io/last-applied-configuration");
                ann.remove("deployment.kubernetes.io/revision");
            }
            for key in ["annotations", "labels"] {
                if meta
                    .get(key)
                    .and_then(|v| v.as_object())
                    .map(|m| m.is_empty())
                    .unwrap_or(false)
                {
                    meta.remove(key);
                }
            }
        }
        if let Some(map) = clean.as_object_mut() {
            map.remove("status");
        }
        clean
    }
    for obj in load_manifests_or_kustomize(opts).await? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &client, &def, &obj);
        let name = obj_name(&obj).to_string();
        let live = match client.get(&def.gvr, ns.as_deref(), &name).await {
            Ok(obj) => Some(obj),
            Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => None,
            Err(e) => return Err(e),
        };
        let live_yaml = live
            .as_ref()
            .map(|v| crate::yaml::to_string(&normalize(v)).unwrap_or_default())
            .unwrap_or_default();
        let mut desired = normalize(&obj);
        if let Some(ns) = &ns {
            desired["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let desired_yaml = crate::yaml::to_string(&desired)?;
        if live_yaml == desired_yaml {
            continue;
        }
        exit = 1;
        println!(
            "diff -u -N {}/{name} {}/{name}",
            def.kind.to_lowercase(),
            def.kind.to_lowercase()
        );
        // Simple line diff.
        let live_lines: Vec<&str> = live_yaml.lines().collect();
        let desired_lines: Vec<&str> = desired_yaml.lines().collect();
        for line in &live_lines {
            if !desired_lines.contains(line) {
                if opts.color {
                    println!("\x1b[31m-{}\x1b[0m", crate::ui::clean_text(line));
                } else {
                    println!("-{}", crate::ui::clean_text(line));
                }
            }
        }
        for line in &desired_lines {
            if !live_lines.contains(line) {
                if opts.color {
                    println!("\x1b[32m+{}\x1b[0m", crate::ui::clean_text(line));
                } else {
                    println!("+{}", crate::ui::clean_text(line));
                }
            }
        }
    }
    if exit != 0 {
        return Err(crate::util::ExitError(exit).into());
    }
    Ok(())
}
pub(crate) async fn cmd_edit(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Edit(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let editor = std::env::var("KUBE_EDITOR")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    for name in &names {
        let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        let mut clean = obj.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|v| v.as_object_mut()) {
            meta.remove("managedFields");
        }
        // 0o700 random dir + 0o600 create_new file from the start:
        // edited YAML may be a Secret, no world-readable window (#65).
        let dir_guard = crate::fsutil::private_temp_dir("kubectl-oxide-edit")?;
        let file = dir_guard.path().join("edit.yaml");
        crate::fsutil::write_private_file(&file, crate::yaml::to_string(&clean)?.as_bytes())?;
        let mut editor_parts = editor.split_whitespace();
        let editor_bin = editor_parts.next().unwrap_or("vi");
        let editor_args: Vec<&str> = editor_parts.collect();
        let status = std::process::Command::new(editor_bin)
            .args(&editor_args)
            .arg(&file)
            .env_remove("KUBE_OXIDE_TOKEN")
            .status();
        // Capped, FIFO-safe read-back like the TUI edit path:
        // a swapped symlink/FIFO/huge file must not hang/OOM.
        let edited_text = crate::fsutil::read_text_capped(&file, 4 * 1024 * 1024)
            .ok_or_else(|| anyhow::anyhow!("error: edited file unreadable or over 4 MiB"));
        drop(dir_guard);
        let status = status?;
        if !status.success() {
            bail!("error: editor exited with {status}");
        }
        let edited: Value = crate::yaml::from_str(&edited_text?)?;
        if edited == clean {
            println!("Edit cancelled, no changes made.");
            continue;
        }
        let replaced = client
            .replace(&def.gvr, ns.as_deref(), name, edited)
            .await?;
        result_line(&def, &replaced, "edited", opts);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_flag_defaults() {
        let opts = GlobalOpts::default();
        assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
        assert_eq!(
            parse_timeout_flag(&opts, Some(5.0)).unwrap(),
            Some(std::time::Duration::from_secs(5))
        );
        // Non-positive default means "no timeout", not an error.
        assert_eq!(parse_timeout_flag(&opts, Some(0.0)).unwrap(), None);
    }
}
