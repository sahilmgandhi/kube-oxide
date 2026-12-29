use super::*;

pub(crate) async fn helm_cmd_install(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let (
        namespace,
        release_name,
        chart,
        client,
        baseline,
        revision,
        manifests,
        notes,
        config,
        operation,
    ) = helm_install_render(opts, sub, args, namespace).await?;
    let (hook_entries, manifest_text) = helm_install_manifest_parts(&chart.name, &manifests)?;
    if opts.dry_run.is_some() {
        opts.emit(&manifest_text);
        return Ok(());
    }
    // Past dry-run a client is guaranteed (offline is client
    // dry-run only).
    let client = client.expect("non-dry-run helm install has a client");
    let history_max = helm_history_max(opts)?;
    helm_install_prepare_namespace(opts, &client, &namespace).await?;
    let first_deployed = baseline
        .as_ref()
        .and_then(|r| r.info.as_ref())
        .and_then(|i| i.first_deployed.clone())
        .unwrap_or_else(crate::util::now_rfc3339);
    // Record `pending-install`/`pending-upgrade` before apply
    // (#148): a crash or failure leaves a visible record, and a
    // concurrent operation fails instead of racing. The final
    // status is an in-place update of this same revision.
    let mut release = crate::types::HelmRelease {
        name: Some(release_name.clone()),
        namespace: Some(namespace.clone()),
        version: Some(revision),
        info: Some(crate::types::HelmReleaseInfo {
            status: Some(format!("pending-{operation}")),
            description: Some(format!(
                "{} in progress",
                if operation == "install" {
                    "Install"
                } else {
                    "Upgrade"
                }
            )),
            first_deployed: Some(first_deployed),
            last_deployed: Some(crate::util::now_rfc3339()),
            // Upstream location; top-level `notes` below is
            // kept for older oxide readers.
            notes: Some(notes.clone()),
            ..Default::default()
        }),
        chart: Some(crate::types::HelmReleaseChart {
            metadata: Some(crate::types::ChartMeta {
                name: Some(chart.name.clone()),
                version: Some(chart.version.clone()),
                app_version: Some(chart.app_version.clone()),
                description: Some(chart.description.clone()),
                ..Default::default()
            }),
            values: Some(chart.values.clone()),
            templates: Some(
                chart
                    .templates
                    .iter()
                    .map(|(path, content)| crate::types::HelmChartFile {
                        name: Some(path.clone()),
                        data: Some(crate::helm::b64_encode(content.as_bytes())),
                        ..Default::default()
                    })
                    .collect(),
            ),
            ..Default::default()
        }),
        config: Some(config),
        manifest: Some(manifest_text),
        notes: Some(notes),
        hooks: Some(hook_entries),
        ..Default::default()
    };
    helm_create_release(&client, &release).await?;
    let apply_result = async {
        // CRDs were installed pre-render on fresh installs
        // (#149); upgrades skip crds/ like upstream.
        helm_install_apply(
            opts,
            &client,
            &namespace,
            &release_name,
            &manifests,
            &baseline,
            sub,
        )
        .await
    }
    .await;
    if let Err(error) = apply_result {
        // Failed revisions stay recorded (#148) so
        // `helm list --failed` / `helm uninstall` can see the
        // orphaned resources.
        release.set_status("failed");
        release.set_info_description(format!("{operation} failed: {error}"));
        release.set_last_deployed(crate::util::now_rfc3339());
        let _ = helm_store_release(&client, &release).await;
        return Err(error);
    }
    release.set_status("deployed");
    release.set_info_description(opts.typed.helm().description().unwrap_or_else(|| {
        if revision > 1 {
            "Upgrade complete".into()
        } else {
            "Install complete".into()
        }
    }));
    release.set_last_deployed(crate::util::now_rfc3339());
    helm_store_release(&client, &release).await?;
    // Supersede the previous deployed revision only now that
    // the new one is deployed.
    if let Some(mut prev) = baseline.clone()
        && prev.status() == "deployed"
    {
        prev.set_status("superseded");
        let _ = helm_store_release(&client, &prev).await;
    }
    helm_prune_history(&client, &namespace, &release_name, history_max).await?;
    opts.emit(&format!("NAME: {release_name}"));
    opts.emit(&format!("LAST DEPLOYED: {}", crate::util::now_rfc3339()));
    opts.emit(&format!("NAMESPACE: {namespace}"));
    opts.emit("STATUS: deployed");
    opts.emit(&format!("REVISION: {revision}"));
    let notes = release.notes();
    if !notes.trim().is_empty() {
        opts.emit(&format!("NOTES:\n{notes}"));
    }
    Ok(())
}

async fn helm_install_render(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<(
    String,
    String,
    crate::helm::Chart,
    Option<KubeClient>,
    Option<crate::types::HelmRelease>,
    u64,
    Vec<(String, String)>,
    String,
    Value,
    &'static str,
)> {
    let namespace = namespace.to_string();
    let (release_name, chart_path) = if opts.typed.helm().generate_name() && args.len() == 1 {
        (generated_release_name(), args[0].clone())
    } else if args.len() >= 2 {
        (args[0].clone(), args[1].clone())
    } else {
        bail!("error: helm {sub} requires RELEASE CHART");
    };
    // Same fail-fast as template: bad local values input errors
    // before a remote chart is fetched.
    helm_values_precheck(opts)?;
    let chart = helm_load_chart_ref(&chart_path, opts).await?;
    // `--dry-run=client` renders offline: no kubeconfig needed
    // (lookup returns {}, like `helm template`). A real
    // install/upgrade or `--dry-run=server` still connects.
    let client = connect_optional_client_dry(opts).await?;
    if client.is_none() && sub == "upgrade" && !opts.typed.helm().install_flag() {
        bail!(
            "Error: \"{release_name}\" has no deployed releases \
             (offline --dry-run=client cannot load the existing release; \
             use --install or a kubeconfig)"
        );
    }
    if client.is_none() && opts.typed.helm().reuse_values() {
        bail!("Error: --reuse-values requires a cluster connection to load the existing release");
    }
    let existing = match &client {
        Some(client) => helm_releases(client, Some(&namespace)).await?,
        None => Vec::new(),
    };
    let latest = helm_latest(&existing, &release_name);
    // A pending latest revision means another operation is
    // already running against this release (#148).
    if let Some(latest) = &latest
        && helm_is_pending(latest.status())
    {
        bail!("Error: another operation (install/upgrade/rollback) is in progress");
    }
    if opts.typed.helm().reset_values()
        && (opts.typed.helm().reuse_values() || opts.typed.helm().reset_then_reuse_values())
    {
        bail!(
            "Error: --reset-values cannot be combined with --reuse-values/--reset-then-reuse-values"
        );
    }
    if sub == "install" && latest.is_some() && !opts.typed.helm().replace() {
        bail!("Error: cannot re-use a name that is still in use");
    }
    // Baseline is the last deployed revision (#148), so a
    // failed newer revision does not become the diff/prune/
    // values base.
    let baseline = helm_upgrade_baseline(&existing, &release_name);
    if sub == "upgrade" && baseline.is_none() && !opts.typed.helm().install_flag() {
        bail!("Error: \"{release_name}\" has no deployed releases");
    }
    let operation: &'static str = if sub == "upgrade" && baseline.is_some() {
        "upgrade"
    } else {
        "install"
    };
    let mode = if opts.typed.helm().reset_values() {
        HelmValuesMode::Reset
    } else if opts.typed.helm().reuse_values() {
        HelmValuesMode::Reuse
    } else if opts.typed.helm().reset_then_reuse_values() {
        HelmValuesMode::ResetThenReuse
    } else if operation == "upgrade" {
        HelmValuesMode::PlainUpgrade
    } else {
        HelmValuesMode::Fresh
    };
    let reuse = baseline.as_ref().map(|r| HelmReuse {
        mode,
        old_chart_values: r
            .chart
            .as_ref()
            .and_then(|c| c.values.clone())
            .unwrap_or_else(|| json!({})),
        old_config: r.config.clone().unwrap_or_else(|| json!({})),
    });
    let (values, config) = helm_values_async(opts.clone(), chart.clone(), reuse).await?;
    let revision = latest.as_ref().map(|r| r.version()).unwrap_or(0) + 1;
    // Live capabilities + CRDs before rendering (#149):
    // fresh installs install root+subchart CRDs first so
    // discovery (and .Capabilities) sees them; upgrades skip
    // crds/ unless --install is creating the release
    // (operation == "install" covers that).
    if let Some(client) = &client
        && opts.dry_run.as_deref() != Some("client")
    {
        if operation == "install" && opts.dry_run.is_none() {
            helm_install_crds(opts, client, &chart, &values).await?;
        }
        helm_refresh_live_capabilities(opts, client).await?;
    }
    // Client dry-run renders offline (`lookup` returns {});
    // a real install/upgrade or `--dry-run=server` resolves
    // lookups against the cluster, like Helm.
    let lookup = match (opts.dry_run.as_deref(), &client) {
        (None | Some("server"), Some(client)) => Some(helm_lookup_fn(client.clone())),
        _ => None,
    };
    let manifests = crate::helm::render_chart_opts_async_lookup(
        chart.clone(),
        release_name.clone(),
        namespace.clone(),
        values.clone(),
        revision,
        revision > 1,
        // Render templates/tests/* so test hooks are recorded
        // in release.hooks for `helm test` (#96); the apply
        // loop's hook_runs_for keeps them from executing here.
        true,
        lookup,
        false,
    )
    .await?;
    let manifests = helm_install_post_render(opts, manifests).await?;
    let notes = helm_install_notes(opts, &manifests);
    Ok((
        namespace,
        release_name,
        chart,
        client,
        baseline,
        revision,
        manifests,
        notes,
        config,
        operation,
    ))
}

fn helm_install_manifest_parts(
    chart_name: &str,
    manifests: &[(String, String)],
) -> Result<(Vec<crate::types::HelmHook>, String)> {
    let mut hook_entries: Vec<crate::types::HelmHook> = Vec::new();
    let mut manifest_parts: Vec<String> = Vec::new();
    for (path, rendered) in manifests {
        if path.ends_with("NOTES.txt") {
            continue;
        }
        // Classify per YAML document, not per file (#73): a
        // template mixing a regular resource and a hook
        // keeps the regular resource in the release manifest.
        for doc in split_manifest_docs(rendered) {
            if doc.trim().is_empty()
                || doc
                    .lines()
                    .all(|line| line.trim().is_empty() || line.trim().starts_with('#'))
            {
                continue;
            }
            let objects = helm_apply_manifests(&[(path.clone(), doc.clone())])?;
            let hook_object = objects
                .iter()
                .find(|o| object_annotation(o, "helm.sh/hook").is_some());
            if let Some(object) = hook_object {
                let events: Vec<String> = object_annotation(object, "helm.sh/hook")
                    .unwrap_or("")
                    .split(',')
                    .map(|e| e.trim().to_string())
                    .collect();
                hook_entries.push(crate::types::HelmHook {
                    name: Some(obj_name(object).to_string()),
                    kind: Some(object_kind(object).to_string()),
                    path: Some(path.clone()),
                    manifest: Some(doc.clone()),
                    events,
                    ..Default::default()
                });
            } else {
                manifest_parts.push(format!("---\n{}\n{doc}", source_comment(chart_name, path)));
            }
        }
    }
    let manifest_text = manifest_parts.join("\n");
    Ok((hook_entries, manifest_text))
}

/// Namespace creation must precede the pending release record
/// (stored in that namespace); CRD install runs after it, so a
/// CRD failure is recorded as a failed revision (#148).
async fn helm_install_prepare_namespace(
    opts: &GlobalOpts,
    client: &KubeClient,
    namespace: &str,
) -> Result<()> {
    if opts.typed.helm().create_namespace() {
        let def = resolve_def(client, "namespaces").await?;
        let _ = client
            .create(
                &def.gvr,
                None,
                json!({
                    "apiVersion": "v1", "kind": "Namespace",
                    "metadata": {"name": namespace}
                }),
            )
            .await;
    }
    Ok(())
}

async fn helm_install_crds(
    opts: &GlobalOpts,
    client: &KubeClient,
    chart: &crate::helm::Chart,
    values: &Value,
) -> Result<()> {
    if opts.typed.helm().skip_crds() {
        return Ok(());
    }
    for crd_text in &crate::helm::chart_crds(chart, values)? {
        for object in helm_apply_manifests(&[("crd".into(), crd_text.clone())])? {
            if let Ok(def) = def_for_object(client, &object).await {
                let name = obj_name(&object).to_string();
                let exists = client.get(&def.gvr, None, &name).await.is_ok();
                if crd_action(exists) == "create" {
                    client.create(&def.gvr, None, object).await?;
                }
                helm_wait_crd_established(client, &def, &name).await?;
            }
        }
    }
    Ok(())
}

async fn helm_install_apply(
    opts: &GlobalOpts,
    client: &KubeClient,
    namespace: &str,
    release_name: &str,
    manifests: &[(String, String)],
    baseline: &Option<crate::types::HelmRelease>,
    sub: &str,
) -> Result<()> {
    // --atomic implies --wait; on apply failure or wait
    // timeout the release is rolled back (install: delete
    // what was created; upgrade: restore the previous
    // revision) instead of being left half-applied.
    let atomic = opts.typed.helm().atomic();
    let mut created: Vec<Value> = Vec::new();
    let mut apply_ctx = HelmApplyCtx {
        opts,
        client,
        namespace,
        release_name,
        manifests,
        baseline,
        sub,
        created: &mut created,
        atomic,
    };
    let apply_and_wait = helm_install_apply_and_wait(&mut apply_ctx);
    if let Err(error) = apply_and_wait.await {
        if opts.typed.helm().cleanup_on_fail() && !atomic {
            // Delete what this attempt created.
            for object in created.iter().rev() {
                if resource_policy_keep(object) {
                    continue;
                }
                if let Ok(def) = def_for_object(client, object).await {
                    let obj_ns = object_namespace(object, def.namespaced, namespace);
                    if let Ok(Some(live)) =
                        get_existing(client, &def, obj_ns.as_deref(), obj_name(object)).await
                        && verify_ownership(&live, release_name, namespace)
                    {
                        let _ = client
                            .delete(&def.gvr, obj_ns.as_deref(), obj_name(object))
                            .await;
                    }
                }
            }
        }
        if atomic {
            let previous = if sub == "upgrade" {
                baseline.as_ref()
            } else {
                None
            };
            if let Err(rollback_error) = helm_atomic_rollback(
                client,
                &created,
                previous,
                &helm_install_manifest_parts("", manifests)?.1,
                release_name,
                namespace,
            )
            .await
            {
                bail!("{error} (atomic rollback also failed: {rollback_error})");
            }
        }
        return Err(error);
    }
    Ok(())
}

/// One install/upgrade apply pass: release identity, rendered
/// manifests, and the created-object log atomic rollback reads.
struct HelmApplyCtx<'a> {
    opts: &'a GlobalOpts,
    client: &'a KubeClient,
    namespace: &'a str,
    release_name: &'a str,
    manifests: &'a [(String, String)],
    baseline: &'a Option<crate::types::HelmRelease>,
    sub: &'a str,
    created: &'a mut Vec<Value>,
    atomic: bool,
}

async fn helm_install_apply_and_wait(ctx: &mut HelmApplyCtx<'_>) -> Result<()> {
    let (opts, client, namespace, release_name) =
        (ctx.opts, ctx.client, ctx.namespace, ctx.release_name);
    let (manifests, baseline, sub, atomic) = (ctx.manifests, ctx.baseline, ctx.sub, ctx.atomic);
    let created = &mut *ctx.created;
    let mut apply_objects = helm_apply_manifests(manifests)?;
    let operation = if baseline.is_none() { "install" } else { sub };
    sort_apply_objects(&mut apply_objects);
    apply_objects.sort_by_key(|o| hook_phase_for(o, Some(operation)));
    // Previous revision objects: 3-way patch originals, and
    // the set exempt from newly-added ownership checks (#147).
    let previous_objects = baseline
        .as_ref()
        .map(|prev| manifest_object_map(prev.manifest(), namespace))
        .transpose()?
        .unwrap_or_default();
    // `hook-succeeded` cleanup is deferred to phase end
    // (pre-hooks -> resources -> post-hooks), reverse order,
    // so a later hook in the phase can still read objects an
    // earlier hook created (#148).
    let mut hook_cleanups: Vec<HookCleanup> = Vec::new();
    let mut post_hooks: Vec<Value> = Vec::new();
    let mut current_phase = 0u8;
    for mut object in apply_objects {
        if !hook_runs_for(&object, operation) {
            continue;
        }
        let phase = hook_phase_for(&object, Some(operation));
        if phase == 2 {
            // Post hooks run after resources, --wait, and prune.
            post_hooks.push(object);
            continue;
        }
        if phase != current_phase {
            helm_flush_hook_cleanups(client, &mut hook_cleanups).await;
            current_phase = phase;
        }
        if !hook_events(&object).is_empty() {
            if opts.typed.helm().no_hooks() {
                continue;
            }
            let timeout = parse_timeout_secs(opts.typed.helm().timeout());
            hook_cleanups.push(helm_run_one_hook(client, object, namespace, timeout).await?);
            continue;
        }
        let def = def_for_object(client, &object).await?;
        ensure_object_namespace(&mut object, def.namespaced, namespace);
        stamp_ownership(&mut object, release_name, namespace);
        let name = obj_name(&object).to_string();
        let obj_ns = object_namespace(&object, def.namespaced, namespace);
        match get_existing(client, &def, obj_ns.as_deref(), &name).await? {
            Some(existing_obj) => {
                // Ownership (#147): install, and newly added
                // objects on upgrade, must not silently take
                // over objects another release/operator owns.
                let previous = previous_objects.get(&object_key(&object, namespace));
                // The release Namespace itself is exempt: it
                // may have just been made by --create-namespace.
                let own_namespace = object_kind(&object) == "Namespace" && name == namespace;
                if previous.is_none() && !own_namespace && !opts.typed.helm().take_ownership() {
                    check_ownership(&existing_obj, release_name, namespace)
                        .map_err(|e| anyhow::anyhow!("Error: {e}"))?;
                }
                if opts.typed.helm().force() {
                    // --force: delete and recreate.
                    client.delete(&def.gvr, obj_ns.as_deref(), &name).await?;
                    for _ in 0..60 {
                        if client
                            .get(&def.gvr, obj_ns.as_deref(), &name)
                            .await
                            .is_err()
                        {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                    client
                        .create(&def.gvr, obj_ns.as_deref(), object.clone())
                        .await?;
                    // Pre-existing object: cleanup-on-fail must
                    // not delete it (it was not created here).
                } else {
                    helm_patch_existing(
                        client,
                        &def,
                        obj_ns.as_deref(),
                        &name,
                        &object,
                        previous,
                        &existing_obj,
                    )
                    .await?;
                }
            }
            None => {
                client
                    .create(&def.gvr, obj_ns.as_deref(), object.clone())
                    .await?;
                // Hooks are not tracked as part of the
                // release, so atomic rollback leaves
                // them to their delete policy.
                if hook_events(&object).is_empty() {
                    created.push(object.clone());
                }
            }
        }
    }
    helm_flush_hook_cleanups(client, &mut hook_cleanups).await;
    helm_install_wait(opts, client, namespace, manifests, atomic).await?;
    if let Some(prev) = baseline {
        helm_prune(client, prev.manifest(), manifests, namespace, release_name).await?;
    }
    for object in post_hooks {
        if opts.typed.helm().no_hooks() {
            continue;
        }
        let timeout = parse_timeout_secs(opts.typed.helm().timeout());
        hook_cleanups.push(helm_run_one_hook(client, object, namespace, timeout).await?);
    }
    helm_flush_hook_cleanups(client, &mut hook_cleanups).await;
    Ok(())
}

async fn helm_install_post_render(
    opts: &GlobalOpts,
    manifests: Vec<(String, String)>,
) -> Result<Vec<(String, String)>> {
    let mut manifests = manifests;
    if let Some(renderer) = opts.typed.helm().post_renderer() {
        // --post-renderer CMD: rendered manifest on stdin,
        // replacement manifest on stdout.
        let input = manifests
            .iter()
            .filter(|(path, _)| !path.ends_with("NOTES.txt"))
            .map(|(_, content)| content.clone())
            .collect::<Vec<_>>()
            .join("\n---\n");
        let mut parts = renderer.split_whitespace();
        let program = parts.next().unwrap_or_default().to_string();
        if program.is_empty() {
            bail!("Error: --post-renderer requires a command");
        }
        let renderer_args: Vec<String> = parts.map(|s| s.to_string()).collect();
        let output =
            tokio::task::spawn_blocking(move || -> anyhow::Result<std::process::Output> {
                use std::io::Write;
                let mut child = std::process::Command::new(&program)
                    .args(&renderer_args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::inherit())
                    .spawn()?;
                // Write stdin on a side thread while wait_with_output
                // drains stdout: writing >64KiB first deadlocks when
                // the renderer echoes as it reads.
                let writer = child
                    .stdin
                    .take()
                    .map(|mut stdin| std::thread::spawn(move || stdin.write_all(input.as_bytes())));
                let output = child.wait_with_output()?;
                if let Some(writer) = writer {
                    writer
                        .join()
                        .map_err(|_| anyhow::anyhow!("post-renderer writer panicked"))??;
                }
                Ok(output)
            })
            .await
            .map_err(|e| anyhow::anyhow!("Error: post-renderer task: {e}"))?
            .map_err(|e| anyhow::anyhow!("Error: running post-renderer: {e}"))?;
        if !output.status.success() {
            bail!("Error: post-renderer exited with status {}", output.status);
        }
        let rendered = String::from_utf8_lossy(&output.stdout).to_string();
        let notes_entry: Vec<(String, String)> = manifests
            .iter()
            .filter(|(path, _)| path.ends_with("NOTES.txt"))
            .cloned()
            .collect();
        manifests = vec![("post-renderer.yaml".into(), rendered)];
        manifests.extend(notes_entry);
    }
    Ok(manifests)
}

fn helm_install_notes(opts: &GlobalOpts, manifests: &[(String, String)]) -> String {
    if opts.typed.helm().render_subchart_notes() {
        manifests
            .iter()
            .filter(|(path, _)| path.ends_with("NOTES.txt"))
            .map(|(_, content)| content.clone())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        manifests
            .iter()
            .find(|(path, _)| path.ends_with("NOTES.txt"))
            .map(|(_, content)| content.clone())
            .unwrap_or_default()
    }
}

async fn helm_install_wait(
    opts: &GlobalOpts,
    client: &KubeClient,
    namespace: &str,
    manifests: &[(String, String)],
    atomic: bool,
) -> Result<()> {
    let wait = wait_enabled(opts.typed.helm().wait(), atomic);
    let wait_for_jobs = opts.typed.helm().wait_for_jobs();
    if !wait && !wait_for_jobs {
        return Ok(());
    }
    let timeout = parse_timeout_secs(opts.typed.helm().timeout());
    let deadline = std::time::Instant::now()
        .checked_add(std::time::Duration::from_secs(timeout))
        .unwrap_or_else(std::time::Instant::now);
    // Parse manifests + resolve defs once; each poll re-GETs
    // only still-pending objects (was: full YAML re-parse,
    // per-object discovery and GET of every object every 2s).
    let mut pending: Vec<(crate::resource::Gvr, Option<String>, String)> = Vec::new();
    for object in helm_apply_manifests(manifests)? {
        if !hook_events(&object).is_empty() {
            continue;
        }
        // --wait-for-jobs alone waits only for Jobs;
        // --wait/--atomic check every kind (#147).
        if !wait && object_kind(&object) != "Job" {
            continue;
        }
        let def = def_for_object(client, &object).await?;
        let obj_ns = object_namespace(&object, def.namespaced, namespace);
        pending.push((def.gvr, obj_ns, obj_name(&object).to_string()));
    }
    loop {
        let mut still: Vec<(crate::resource::Gvr, Option<String>, String)> = Vec::new();
        for (gvr, obj_ns, name) in pending {
            let live = client.get(&gvr, obj_ns.as_deref(), &name).await?;
            match resource_readiness(&live, wait_for_jobs) {
                Readiness::Ready => {}
                Readiness::NotReady => still.push((gvr, obj_ns, name)),
                Readiness::Failed(message) => bail!("Error: {message}"),
            }
        }
        if still.is_empty() {
            break;
        }
        pending = still;
        if std::time::Instant::now() > deadline {
            bail!("Error: timed out waiting for the condition");
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    Ok(())
}
