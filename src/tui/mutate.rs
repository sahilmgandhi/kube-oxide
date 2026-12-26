// SPDX-License-Identifier: Apache-2.0
//! Mutations, bulk delete, plugins (split from tui.rs, #87).

use super::*;

pub(crate) async fn apply_mutation(app: &mut App, runtime: &mut Runtime, mutation: Mutation) {
    // Cronjob trigger/suspend honor marked rows (k9s #4254).
    if matches!(
        mutation,
        Mutation::TriggerCronJob | Mutation::ToggleSuspendCronJob
    ) && !app.marked.is_empty()
    {
        let objects = app.marked_objects();
        let count = objects.len();
        for obj in objects {
            apply_mutation_to(app, runtime, mutation.clone(), obj, false).await;
        }
        app.marked.clear();
        app.status = format!("{} {count} marked cronjobs", mutation.label());
        load(app, runtime).await;
        return;
    }
    let Some(obj) = app.target_obj() else {
        return;
    };
    apply_mutation_to(app, runtime, mutation, obj, true).await;
}

pub(crate) async fn apply_mutation_to(
    app: &mut App,
    runtime: &mut Runtime,
    mutation: Mutation,
    obj: serde_json::Value,
    reload: bool,
) {
    let ns = obj_namespace(&obj).to_string();
    let name = obj_name(&obj).to_string();
    let label = mutation.label();
    if runtime.demo {
        app.status = format!("{label} {ns}/{name} (demo)");
        return;
    }
    let Some(client) = runtime.client.clone() else {
        return;
    };
    let ns_opt = if app.def.namespaced {
        Some(ns.as_str())
    } else {
        None
    };
    let result: Result<String> = async {
        if let Some(r) = mutation_a(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_b(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_c(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_d(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        if let Some(r) = mutation_e(app, &client, ns_opt, &ns, &name, &obj, &mutation).await {
            return r;
        }
        unreachable!("mutation dispatch")
    }
    .await;
    match result {
        Ok(message) => app.status = message,
        Err(e) => app.error = Some(format!("{label} {name}: {e}")),
    }
    if reload {
        load(app, runtime).await;
    }
}

async fn mutation_a(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    _ns: &str,
    name: &str,
    _obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(
        mutation,
        Mutation::Restart | Mutation::Cordon(_) | Mutation::Drain | Mutation::Kill
    ) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::Restart => {
                let patch = restart_patch();
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!("restarting {name}"))
            }
            Mutation::Cordon(on) => {
                let patch = serde_json::json!({"spec": {"unschedulable": on}});
                client.merge_patch(&app.def.gvr, None, name, patch).await?;
                Ok(format!(
                    "{} {name}",
                    if *on { "cordoned" } else { "uncordoned" }
                ))
            }
            Mutation::Drain => {
                // Field-selector values cannot be escaped; a node
                // name carrying selector syntax must not widen
                // the eviction set.
                if name.is_empty()
                    || name
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace() || ",=()!".contains(c))
                {
                    anyhow::bail!("invalid node name for drain: {name:?}");
                }
                let patch = serde_json::json!({"spec": {"unschedulable": true}});
                client.merge_patch(&app.def.gvr, None, name, patch).await?;
                let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
                let pods = client
                    .list_field_selector(&pods_gvr, None, &format!("spec.nodeName={name}"))
                    .await?;
                let mut evicted = 0;
                let mut skipped = 0;
                for pod in &pods {
                    let pod_ns = obj_namespace(pod);
                    let pod_name = obj_name(pod);
                    let meta = crate::types::KubeObject::parse(pod).metadata;
                    let daemonset_owned = meta
                        .owner_references
                        .as_ref()
                        .map(|owners| owners.iter().any(|o| o.kind == Some("DaemonSet")))
                        .unwrap_or(false);
                    let mirror = meta.annotations.contains_key("kubernetes.io/config.mirror");
                    if daemonset_owned || mirror {
                        skipped += 1;
                        continue;
                    }
                    match client.evict_pod(pod_ns, pod_name).await {
                        Ok(()) => evicted += 1,
                        Err(_) => skipped += 1,
                    }
                }
                Ok(format!(
                    "draining {name}: evicted {evicted}, skipped {skipped}"
                ))
            }
            Mutation::Kill => {
                client.kill(&app.def.gvr, ns_opt, name).await?;
                Ok(format!("killed {name}"))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_b(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    ns: &str,
    name: &str,
    obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(
        mutation,
        Mutation::TriggerCronJob | Mutation::ToggleSuspendCronJob
    ) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::TriggerCronJob => {
                let template = obj
                    .pointer("/spec/jobTemplate")
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("cronjob has no jobTemplate"))?;
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let mut job = template;
                job["apiVersion"] = serde_json::json!("batch/v1");
                job["kind"] = serde_json::json!("Job");
                job["metadata"]["name"] =
                    serde_json::json!(crate::app::suffixed_name(name, &format!("-manual-{stamp}")));
                job["metadata"]["namespace"] = serde_json::json!(ns);
                if let Some(meta) = job.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("creationTimestamp");
                }
                let jobs_gvr = crate::resource::Gvr::new("batch", "v1", "jobs");
                let created = client.create(&jobs_gvr, Some(ns), job).await?;
                Ok(format!("triggered job {}", obj_name(&created)))
            }
            Mutation::ToggleSuspendCronJob => {
                let suspended = crate::types::CronJob::parse(obj).spec.suspend;
                let patch = serde_json::json!({"spec": {"suspend": !suspended}});
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!(
                    "{} {name}",
                    if suspended { "resumed" } else { "suspended" }
                ))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_c(
    _app: &App,
    client: &KubeClient,
    _ns_opt: Option<&str>,
    ns: &str,
    name: &str,
    obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(mutation, Mutation::RerunJob) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::RerunJob => {
                let mut job = obj.clone();
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if let Some(meta) = job.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.insert(
                        "name".into(),
                        serde_json::json!(crate::app::suffixed_name(
                            name,
                            &format!("-rerun-{stamp}"),
                        )),
                    );
                    for key in [
                        "uid",
                        "resourceVersion",
                        "creationTimestamp",
                        "managedFields",
                        "generation",
                    ] {
                        meta.remove(key);
                    }
                }
                if let Some(spec) = job.get_mut("spec").and_then(|s| s.as_object_mut()) {
                    spec.remove("selector");
                    if let Some(template_meta) = spec
                        .get_mut("template")
                        .and_then(|t| t.get_mut("metadata"))
                        .and_then(|m| m.as_object_mut())
                        && let Some(labels) = template_meta
                            .get_mut("labels")
                            .and_then(|l| l.as_object_mut())
                    {
                        labels.remove("controller-uid");
                        labels.remove("job-name");
                    }
                }
                if let Some(obj_map) = job.as_object_mut() {
                    obj_map.remove("status");
                }
                let jobs_gvr = crate::resource::Gvr::new("batch", "v1", "jobs");
                let created = client.create(&jobs_gvr, Some(ns), job).await?;
                Ok(format!("rerun as {}", obj_name(&created)))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_d(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    ns: &str,
    name: &str,
    _obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(mutation, Mutation::Rollback | Mutation::Label { .. }) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::Rollback => {
                // Find previous ReplicaSet for this deployment and restore
                // its pod template.
                let rs_gvr = crate::resource::Gvr::new("apps", "v1", "replicasets");
                let replicasets = client.list(&rs_gvr, Some(ns)).await?;
                let mut owned: Vec<&serde_json::Value> = replicasets
                    .iter()
                    .filter(|rs| {
                        crate::types::KubeObject::parse(rs)
                            .metadata
                            .owner_references
                            .map(|owners| {
                                owners
                                    .iter()
                                    .any(|o| o.kind == Some("Deployment") && o.name == Some(name))
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                owned.sort_by_key(|rs| {
                    crate::types::KubeObject::parse(rs)
                        .metadata
                        .annotation("deployment.kubernetes.io/revision")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0)
                });
                let previous = owned
                    .iter()
                    .rev()
                    .nth(1)
                    .ok_or_else(|| anyhow::anyhow!("no previous revision found"))?;
                let template = previous
                    .pointer("/spec/template")
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("previous RS has no template"))?;
                let patch = serde_json::json!({"spec": {"template": template}});
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!("rolled back {name}"))
            }
            Mutation::Label {
                key,
                value,
                annotate,
            } => {
                let field = if *annotate { "annotations" } else { "labels" };
                let patch = serde_json::json!({
                    "metadata": {field: {key.clone(): value.clone()}}
                });
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!(
                    "{} {name}: {key}={value}",
                    if *annotate { "annotated" } else { "labeled" }
                ))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn mutation_e(
    app: &App,
    client: &KubeClient,
    ns_opt: Option<&str>,
    _ns: &str,
    name: &str,
    obj: &serde_json::Value,
    mutation: &Mutation,
) -> Option<Result<String>> {
    if !matches!(mutation, Mutation::SetImage(_)) {
        return None;
    }
    let result: Result<String> = async {
        match mutation {
            Mutation::SetImage(spec) => {
                let (container, image) = spec
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("enter container=image"))?;
                let containers = obj
                    .pointer("/spec/template/spec/containers")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mut updated = containers.clone();
                let mut found = false;
                for c in updated.iter_mut() {
                    if crate::types::ObjectRef::parse(c).name == Some(container.trim()) {
                        c["image"] = serde_json::json!(image.trim());
                        found = true;
                    }
                }
                if !found {
                    anyhow::bail!("container {container} not found");
                }
                let patch = serde_json::json!({
                    "spec": {"template": {"spec": {"containers": updated}}}
                });
                client
                    .merge_patch(&app.def.gvr, ns_opt, name, patch)
                    .await?;
                Ok(format!("set {name} {container}={image}"))
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) async fn bulk_delete(app: &mut App, runtime: &mut Runtime) {
    let objects = app.marked_objects();
    let count = objects.len();
    if runtime.demo {
        let keys: Vec<String> = objects
            .iter()
            .map(|o| format!("{}/{}", obj_namespace(o), obj_name(o)))
            .collect();
        app.rows
            .retain(|o| !keys.contains(&format!("{}/{}", obj_namespace(o), obj_name(o))));
        app.marked.clear();
        app.status = format!("deleted {count} marked (demo)");
        return;
    }
    if let Some(client) = &runtime.client {
        let mut deleted = 0;
        for obj in &objects {
            let ns = obj_namespace(obj).to_string();
            let ns_opt = if app.def.namespaced {
                Some(ns.as_str())
            } else {
                None
            };
            if client
                .delete(&app.def.gvr, ns_opt, obj_name(obj))
                .await
                .is_ok()
            {
                deleted += 1;
            }
        }
        app.status = format!("deleted {deleted}/{count} marked");
    }
    app.marked.clear();
    load(app, runtime).await;
}

pub(crate) async fn run_plugin(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    idx: usize,
) -> Result<()> {
    let Some(plugin) = app.plugins.get(idx).cloned() else {
        return Ok(());
    };
    if app.readonly {
        app.status = "read-only mode: plugins disabled (they can mutate)".into();
        return Ok(());
    }
    let obj = app.target_obj();
    let name = obj
        .as_ref()
        .map(|o| obj_name(o).to_string())
        .unwrap_or_default();
    let namespace = obj
        .as_ref()
        .map(|o| obj_namespace(o).to_string())
        .unwrap_or_default();
    let image = obj
        .as_ref()
        .and_then(|o| {
            crate::types::Pod::parse(o)
                .spec
                .containers
                .as_ref()
                .and_then(|cs| cs.first())
                .and_then(|c| c.image)
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    // $POD/$CONTAINER/$CLUSTER/$COL-<column> (#124).
    let pod = if app.def.gvr.resource == "pods" || app.synthetic_context.is_some() {
        name.clone()
    } else {
        String::new()
    };
    let container = app
        .selected_synthetic()
        .filter(|_| app.special == Some(SpecialView::Containers))
        .and_then(|row| row.first().cloned())
        .or_else(|| {
            obj.as_ref().and_then(|o| {
                crate::types::Pod::parse(o)
                    .spec
                    .containers
                    .as_ref()
                    .and_then(|cs| cs.first())
                    .and_then(|c| c.name)
                    .map(str::to_string)
            })
        })
        .unwrap_or_default();
    let mut owned_vars: Vec<(String, String)> = vec![
        ("$RESOURCE_NAME".into(), app.def.gvr.resource.clone()),
        ("$NAMESPACE".into(), namespace.clone()),
        ("$CONTEXT".into(), app.context_name.clone()),
        ("$CLUSTER".into(), app.cluster_url.clone()),
        ("$FILTER".into(), app.filter.clone()),
        ("$IMAGE".into(), image.clone()),
        ("$POD".into(), pod.clone()),
        ("$CONTAINER".into(), container.clone()),
        ("$NAME".into(), name.clone()),
    ];
    // $COL-NAME etc: displayed column values for the row.
    let displayed = app.columns();
    let cells: Vec<String> = if let Some(row) = app.selected_synthetic() {
        row
    } else if let Some(obj) = &obj {
        let full = crate::resource::columns_for(&app.def, app.all_namespaces());
        let mut row = crate::resource::row_for(
            &app.def,
            obj,
            app.all_namespaces(),
            crate::resource::now_unix(),
        );
        if let Some((cpu, mem)) = app.metrics.get(&format!("{namespace}/{name}")) {
            for (col, val) in [("CPU", cpu), ("MEM", mem)] {
                if let Some(i) = full.iter().position(|c| *c == col)
                    && let Some(cell) = row.get_mut(i)
                {
                    *cell = val.clone();
                }
            }
        }
        displayed
            .iter()
            .map(|col| {
                full.iter()
                    .position(|c| c == col)
                    .and_then(|i| row.get(i).cloned())
                    .unwrap_or_default()
            })
            .collect()
    } else {
        Vec::new()
    };
    for (col, cell) in displayed.iter().zip(cells.iter()) {
        owned_vars.push((format!("$COL-{col}"), cell.clone()));
    }
    let vars: Vec<(&str, &str)> = owned_vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let substitute = |text: &str| substitute_plugin_vars(text, &vars);
    // `command: sh, args: [-c, "... $IMAGE ..."]` is the standard
    // k9s plugin shape: cluster-controlled values substituted
    // into the shell string must be quoted for the context they
    // land in, or a crafted image name is shell injection
    // (#110). Detection runs on substituted command/args and
    // sees through wrappers (`env`/`sudo`/`timeout`/`kubectl
    // exec ... -- sh -c ...`); only the shell script arg is
    // quoted, direct-exec args keep the verbatim value.
    let verbatim_args: Vec<String> = plugin.args.iter().map(|a| substitute(a)).collect();
    let script_indices = plugin_shell_script_indices(&substitute(&plugin.command), &verbatim_args);
    // Command-position substitution is quoted too: a crafted
    // value must not become an arbitrary executable path/name
    // with spaces or metacharacters (safe names/paths pass).
    let command = substitute_plugin_vars_shell(&plugin.command, &vars, true);
    let args: Vec<String> = plugin
        .args
        .iter()
        .enumerate()
        .map(|(i, a)| substitute_plugin_vars_shell(a, &vars, script_indices.contains(&i)))
        .collect();
    if plugin.background {
        let mut cmd = tokio::process::Command::new(&command);
        cmd.args(&args)
            .env_remove("KUBE_OXIDE_TOKEN")
            .env("NAME", &name)
            .env("NAMESPACE", &namespace)
            .env("CONTEXT", &app.context_name)
            .env("CLUSTER", &app.cluster_url)
            .env("POD", &pod)
            .env("CONTAINER", &container)
            .env("FILTER", &app.filter)
            .env("IMAGE", &image)
            .env("RESOURCE_NAME", &app.def.gvr.resource);
        match run_capped(cmd, Duration::from_secs(300)).await {
            Ok((_status, body)) => {
                app.show_text(format!("Plugin {}", plugin.name), &body);
            }
            Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
        }
        return Ok(());
    }
    // Foreground: suspend TUI, run attached, resume.
    disable_raw_mode()?;
    leave_screen(terminal)?;
    let status = tokio::process::Command::new(&command)
        .args(&args)
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("NAME", &name)
        .env("NAMESPACE", &namespace)
        .env("CONTEXT", &app.context_name)
        .env("CLUSTER", &app.cluster_url)
        .env("POD", &pod)
        .env("CONTAINER", &container)
        .env("FILTER", &app.filter)
        .env("IMAGE", &image)
        .env("RESOURCE_NAME", &app.def.gvr.resource)
        .status()
        .await;
    resume_terminal(terminal, app.mouse, true)?;
    match status {
        Ok(s) => app.status = format!("plugin {} exited {s}", plugin.name),
        Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
    }
    load(app, runtime).await;
    Ok(())
}

pub(crate) async fn list_or_demo(
    runtime: &Runtime,
    group: &str,
    version: &str,
    resource: &str,
    ns: Option<&str>,
) -> Vec<serde_json::Value> {
    let gvr = crate::resource::Gvr::new(group, version, resource);
    if runtime.demo {
        let mut items = demo::demo_objects(&gvr);
        if let Some(ns) = ns {
            items.retain(|o| obj_namespace(o) == ns);
        }
        return items;
    }
    match &runtime.client {
        Some(client) => client.list(&gvr, ns).await.unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Single-pass plugin variable substitution: inserted values are
/// never rescanned, so a cluster-controlled image/filter/context
/// containing `$NAME`/`$IMAGE` cannot trigger a second round of
/// substitution (chained `.replace()` calls could).
fn is_shell_name(token: &str) -> bool {
    let base = token.rsplit('/').next().unwrap_or(token);
    let base = base.trim_prefix('-');
    matches!(
        base,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash" | "fish" | "csh" | "tcsh"
    )
}

/// Scan shell options for `-c`: `Some(Some(i))` = script is
/// args[i] (attached `-cscript` counts as its own arg),
/// `Some(None)` = `-c` with no script arg, `None` = no `-c`
/// before the first operand (script file / `--`).
fn shell_c_script(args: &[String]) -> Option<Option<usize>> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            return None;
        }
        if matches!(
            arg.as_str(),
            "-o" | "+o" | "-O" | "+O" | "--rcfile" | "--init-file"
        ) {
            i += 2;
            continue;
        }
        if arg.len() > 1 && arg.starts_with('-') && !arg.starts_with("--") {
            if let Some(pos) = arg.find('c')
                && arg[1..pos].chars().all(|c| c.is_ascii_alphabetic())
            {
                return Some(if pos + 1 < arg.len() {
                    Some(i)
                } else {
                    args.get(i + 1).map(|_| i + 1)
                });
            }
            i += 1;
            continue;
        }
        if arg == "--command" {
            return Some(args.get(i + 1).map(|_| i + 1));
        }
        if arg.starts_with("--command=") {
            return Some(Some(i));
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        return None;
    }
    None
}

/// Find a shell `-c` invocation: direct (`sh -c script`),
/// through wrappers / remote-exec shapes (`env FOO=1 bash -c
/// script`, `sudo sh -c script`, `timeout 5 sh -c script`,
/// `busybox sh -c script`, `kubectl exec pod -- sh -c script`,
/// `docker run img sh -c script`), `su`/`runuser`/`sg`/
/// `flock -c script`, and remote-command wrappers whose
/// trailing args are joined and run by a shell (`ssh host
/// echo $IMAGE`, `watch echo $IMAGE`). Detection runs on the
/// substituted command/args, so a variable resolving to `sh`
/// or `-c` is still caught. Returns the script arg indices;
/// the outer `Option` distinguishes "shell with no script".
fn plugin_shell_invocation(command: &str, args: &[String]) -> Option<Vec<usize>> {
    // Interpreter program strings (`python3 -c`, `perl -e`,
    // `ruby -e`, `node -e`): a substituted cluster value is
    // code there exactly as in `sh -c`, so quote it the same
    // way. (Shell single-quote encoding inside a program
    // string is inert-or-syntax-error, never execution.)
    {
        let base = command.rsplit('/').next().unwrap_or(command);
        let base = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        if matches!(base, "python" | "perl" | "ruby" | "node" | "php" | "lua") {
            for (i, arg) in args.iter().enumerate() {
                if matches!(arg.as_str(), "-c" | "-e" | "--eval") {
                    return Some(args.get(i + 1).map(|_| i + 1).into_iter().collect());
                }
                if !arg.starts_with('-') {
                    break;
                }
            }
            return None;
        }
    }
    if is_shell_name(command) {
        return shell_c_script(args).map(|script| script.into_iter().collect());
    }
    let base = command.rsplit('/').next().unwrap_or(command);
    if matches!(base, "su" | "runuser" | "sg" | "flock") {
        for (i, arg) in args.iter().enumerate() {
            if arg.starts_with("--command=") {
                return Some(vec![i]);
            }
            if arg == "--command"
                || (arg.len() > 1
                    && arg.starts_with('-')
                    && !arg.starts_with("--")
                    && arg[1..].contains('c'))
            {
                return Some(args.get(i + 1).map(|_| i + 1).into_iter().collect());
            }
        }
        return None;
    }
    if matches!(base, "ssh" | "mosh") {
        // First operand is the host; everything after it is
        // joined with spaces and executed by the remote shell.
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                i += 1;
                break;
            }
            if arg.len() > 1 && arg.starts_with('-') {
                // Option cluster: a value-taking option at the
                // end of the cluster consumes the next arg.
                let cluster = &arg[1..];
                if cluster
                    .chars()
                    .last()
                    .is_some_and(|c| "bcDEeFIiJLlmOopQRSWw".contains(c))
                    && !cluster.contains('=')
                {
                    i += 1;
                }
                i += 1;
                continue;
            }
            break;
        }
        // i is the host (or past the end); remote command
        // words follow it.
        return if i + 1 < args.len() {
            Some((i + 1..args.len()).collect())
        } else {
            None
        };
    }
    if base == "watch" {
        // `watch cmd args...` runs the joined words via
        // `sh -c`, unless -x/--exec (direct exec).
        if args.iter().any(|a| a == "-x" || a == "--exec") {
            return None;
        }
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                i += 1;
                break;
            }
            if arg == "-n" || arg == "--interval" {
                i += 2;
                continue;
            }
            if arg.len() > 1 && arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        return if i < args.len() {
            Some((i..args.len()).collect())
        } else {
            None
        };
    }
    for (i, arg) in args.iter().enumerate() {
        if is_shell_name(arg)
            && let Some(script) = shell_c_script(&args[i + 1..])
        {
            return Some(script.map(|j| i + 1 + j).into_iter().collect());
        }
    }
    None
}

#[cfg(test)]
fn plugin_is_shell(command: &str, args: &[String]) -> bool {
    plugin_shell_invocation(command, args).is_some()
}

fn plugin_shell_script_indices(command: &str, args: &[String]) -> Vec<usize> {
    plugin_shell_invocation(command, args).unwrap_or_default()
}

#[cfg(test)]
fn plugin_shell_script_index(command: &str, args: &[String]) -> Option<usize> {
    plugin_shell_script_indices(command, args)
        .into_iter()
        .next()
}

fn shell_safe_value(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
        })
}

/// POSIX single-quote a value for embedding in a shell string.
/// Values made only of shell-safe characters pass through
/// unchanged, so `"$IMAGE"` / `$IMAGE` with a normal image ref
/// render exactly as before.
fn shell_quote_value(value: &str) -> String {
    if shell_safe_value(value) {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Encode a value as a `printf` octal command substitution:
/// no byte of the value appears literally, so it is inert in
/// contexts where single-quoting is not (arithmetic expansion
/// still expands `$()` inside quotes, backquote preprocessing
/// still terminates on a quoted backtick, an unquoted heredoc
/// still expands `$()` inside quotes).
fn shell_printf_encode(value: &str) -> String {
    let mut out = String::from("\"$(command printf '");
    for byte in value.bytes() {
        out.push_str(&format!("\\{byte:03o}"));
    }
    out.push_str("')\"");
    out
}

/// Shell lexical context at a substitution point (#110).
#[derive(Clone, PartialEq)]
enum ShellFrame {
    Normal,
    Single,
    AnsiSingle,
    Double,
    Backquote,
    CommandSub {
        paren_depth: usize,
    },
    ParamExp {
        brace_depth: usize,
    },
    Arithmetic {
        terminator: &'static str,
    },
    Comment,
    Heredoc {
        delimiter: String,
        quoted: bool,
        strip_tabs: bool,
        at_line_start: bool,
    },
}

/// Encode one substituted value for the shell context it lands
/// in. The old code single-quoted unconditionally, which is
/// inert unquoted but literal inside `"..."` / `'...'`, where
/// a crafted `$(...)` still executed. Now: safe values pass
/// through; unsafe values are single-quoted, closing and
/// reopening any surrounding quote so the quoting is real
/// (`echo "$IMAGE"` -> `echo ""'$(id)'""`); comment and
/// heredoc contexts get their own treatment (a newline ends
/// a comment, a delimiter line ends a heredoc).
fn shell_encode_value(value: &str, stack: &[ShellFrame], escaped: bool) -> String {
    match stack.last() {
        Some(ShellFrame::Comment) => {
            let in_backquote = stack.contains(&ShellFrame::Backquote);
            return value
                .chars()
                .map(|c| {
                    if c == '\n' || c == '\r' || (in_backquote && c == '`') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
        }
        Some(ShellFrame::Heredoc {
            delimiter,
            quoted,
            strip_tabs,
            ..
        }) => {
            let is_delimiter_line = |line: &str| {
                let line = if *strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                line == delimiter
            };
            let has_delimiter_line = value.lines().any(is_delimiter_line);
            let sanitize_delimiter_lines = |text: &str| -> String {
                text.split_inclusive('\n')
                    .map(|part| {
                        let line = part.trim_suffix('\n');
                        if is_delimiter_line(line) {
                            format!(" {part}")
                        } else {
                            part.to_string()
                        }
                    })
                    .collect()
            };
            if *quoted {
                // No expansion in a quoted heredoc: the value
                // is literal text, except a delimiter line in
                // it would end the heredoc early and the rest
                // would run as commands.
                return if has_delimiter_line {
                    sanitize_delimiter_lines(value)
                } else {
                    value.to_string()
                };
            }
            if escaped {
                // `\$IMAGE` in a heredoc: literal `$` already
                // emitted; escape the value's expansion chars.
                // Each enclosing backquote halves backslash
                // runs before the heredoc is read, so scale
                // the escapes to survive it (#127).
                let backquotes = stack
                    .iter()
                    .filter(|f| matches!(f, ShellFrame::Backquote))
                    .count();
                let esc = "\\".repeat(1 << backquotes.min(20));
                let escaped_value = value
                    .replace('\\', &format!("{esc}{esc}"))
                    .replace('$', &format!("{esc}$"))
                    .replace('`', &format!("{esc}`"));
                return if has_delimiter_line {
                    sanitize_delimiter_lines(&escaped_value)
                } else {
                    escaped_value
                };
            }
            if shell_safe_value(value) && !has_delimiter_line {
                return value.to_string();
            }
            return shell_printf_encode(value);
        }
        _ => {}
    }
    if shell_safe_value(value) {
        return value.to_string();
    }
    // Arithmetic expansion expands $() even inside quotes
    // unless a command substitution intervenes; backquote
    // preprocessing terminates on a backtick even inside
    // single quotes and rewrites \$ / \` / \\. A heredoc
    // inside backquotes is not tracked as a heredoc frame,
    // so a substitution there may land in a heredoc body
    // where single quotes are literal and `$(...)` in a
    // single-quoted value would still expand: printf-encode
    // every unsafe value inside backquotes.
    let arithmetic_active = stack
        .iter()
        .rev()
        .take_while(|f| !matches!(f, ShellFrame::CommandSub { .. } | ShellFrame::Backquote))
        .any(|f| matches!(f, ShellFrame::Arithmetic { .. }));
    let needs_printf =
        arithmetic_active || value.contains('\0') || stack.contains(&ShellFrame::Backquote);
    let core = if needs_printf {
        shell_printf_encode(value)
    } else {
        shell_quote_value(value)
    };
    match stack.last() {
        Some(ShellFrame::Single) => format!("'{core}'"),
        Some(ShellFrame::AnsiSingle) => format!("'{core}$'"),
        Some(ShellFrame::Double) => format!("\"{core}\""),
        _ => core,
    }
}

/// Match a plugin variable at the start of `text`: `$IMAGE`
/// or `${IMAGE}`. Longest token first (`$NAME` is a prefix of
/// `$NAMESPACE`). Returns (bytes consumed, value).
fn match_plugin_var<'a>(text: &str, vars: &[(&str, &'a str)]) -> Option<(usize, &'a str)> {
    if let Some(rest) = text.strip_prefix("${") {
        return vars
            .iter()
            .filter_map(|(token, value)| {
                let name = token.strip_prefix('$')?;
                rest.strip_prefix(name)
                    .and_then(|tail| tail.strip_prefix('}'))
                    .map(|_| (text.len() - tail_len(rest, name), *value))
            })
            .max_by_key(|(consumed, _)| *consumed);
    }
    vars.iter()
        .filter(|(token, _)| text.starts_with(token))
        .max_by_key(|(token, _)| token.len())
        .map(|(token, value)| (token.len(), *value))
}

fn tail_len(rest: &str, name: &str) -> usize {
    // Bytes after `${NAME}` in the original text.
    rest.len() - name.len() - 1
}

/// Parse a heredoc operator at the start of `text` (`<<EOF`,
/// `<<- 'EOF'`, `<<"EOF"`, `<<\EOF`): (bytes consumed,
/// delimiter, quoted, strip_tabs). `<<<` herestrings and
/// `<<(` process substitutions are not heredocs.
fn parse_heredoc_operator(text: &str) -> Option<(usize, String, bool, bool)> {
    let rest = text.strip_prefix("<<")?;
    if rest.starts_with('<') || rest.starts_with('(') {
        return None;
    }
    let (strip_tabs, rest) = match rest.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    let skipped = text.len() - rest.len();
    if let Some(quote) = rest.chars().next().filter(|c| *c == '\'' || *c == '"') {
        let inner = &rest[quote.len_utf8()..];
        let end = inner.find(quote)?;
        let delimiter = &inner[..end];
        if delimiter.is_empty() || delimiter.contains('\n') {
            return None;
        }
        return Some((
            skipped + quote.len_utf8() + end + quote.len_utf8(),
            delimiter.to_string(),
            true,
            strip_tabs,
        ));
    }
    let (quoted, rest) = match rest.strip_prefix('\\') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let word_len = rest
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_alphanumeric() || *c == '_' || (*i > 0 && *c == '.'))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let delimiter = &rest[..word_len];
    if !delimiter
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        return None;
    }
    Some((
        text.len() - rest.len() + word_len,
        delimiter.to_string(),
        quoted,
        strip_tabs,
    ))
}

fn substitute_plugin_vars(text: &str, vars: &[(&str, &str)]) -> String {
    substitute_plugin_vars_shell(text, vars, false)
}

fn substitute_plugin_vars_shell(text: &str, vars: &[(&str, &str)], shell: bool) -> String {
    if !shell {
        // Direct-exec argv: verbatim single-pass substitution.
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(pos) = rest.find('$') {
            out.push_str(&rest[..pos]);
            let tail = &rest[pos..];
            match match_plugin_var(tail, vars) {
                Some((consumed, value)) => {
                    out.push_str(value);
                    rest = &tail[consumed..];
                }
                None => {
                    out.push('$');
                    rest = &tail[1..];
                }
            }
        }
        out.push_str(rest);
        return out;
    }
    // Shell string: scan the template tracking lexical
    // context so each value is encoded for where it lands.
    let mut out = String::with_capacity(text.len());
    let mut stack: Vec<ShellFrame> = vec![ShellFrame::Normal];
    let mut pending_heredocs: std::collections::VecDeque<(String, bool, bool)> =
        std::collections::VecDeque::new();
    let mut i = 0usize;
    let mut in_word = false;
    'scan: while i < text.len() {
        let rest = &text[i..];
        // Heredoc delimiter line ends the body.
        if let Some(ShellFrame::Heredoc {
            delimiter,
            strip_tabs,
            at_line_start: true,
            ..
        }) = stack.last()
        {
            let line_end = rest.find('\n').unwrap_or(rest.len());
            let line = &rest[..line_end];
            let cmp = if *strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if cmp == delimiter {
                stack.pop();
                out.push_str(line);
                i += line_end;
                if i < text.len() {
                    out.push('\n');
                    i += 1;
                    if let Some((delimiter, quoted, strip_tabs)) = pending_heredocs.pop_front() {
                        stack.push(ShellFrame::Heredoc {
                            delimiter,
                            quoted,
                            strip_tabs,
                            at_line_start: true,
                        });
                    }
                }
                in_word = false;
                continue;
            }
        }
        // Plugin variable substitution.
        if rest.starts_with('$')
            && let Some((consumed, value)) = match_plugin_var(rest, vars)
        {
            out.push_str(&shell_encode_value(value, &stack, false));
            if let Some(ShellFrame::Heredoc { at_line_start, .. }) = stack.last_mut() {
                *at_line_start = out.ends_with('\n');
            }
            i += consumed;
            in_word = true;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        let frame = stack.last().cloned().unwrap();
        // `\$IMAGE`: literal `\`, then the encoded value.
        // Emit `\\` so the backslash cannot escape the
        // encoded value's opening quote / `\$` and let a
        // crafted value break out (#127); in a quoted
        // heredoc `\` is already literal, so keep it single.
        // Each enclosing backquote halves backslash runs
        // before the inner shell parses them, so double the
        // count per backquote level.
        // An unquoted heredoc copies backslashes one by one,
        // so handle a whole run before the variable there:
        // copying all but the last left an even run (`\\$`)
        // paired off against the encoded value's `\$`, and
        // a `$(...)` value executed. Round the run up to
        // even so it collapses to ceil(run / 2) literal
        // backslashes ahead of the escaped value.
        let run = if ch == '\\' && matches!(frame, ShellFrame::Heredoc { quoted: false, .. }) {
            rest.bytes().take_while(|b| *b == b'\\').count()
        } else if ch == '\\' {
            1
        } else {
            0
        };
        let after = &rest[run..];
        if ch == '\\'
            && !matches!(frame, ShellFrame::Single | ShellFrame::Comment)
            && after.starts_with('$')
            && let Some((consumed, value)) = match_plugin_var(after, vars)
        {
            let backquotes = stack
                .iter()
                .filter(|f| matches!(f, ShellFrame::Backquote))
                .count()
                .min(20);
            let count = if matches!(frame, ShellFrame::Heredoc { quoted: true, .. }) {
                1 << backquotes
            } else if matches!(frame, ShellFrame::Heredoc { quoted: false, .. }) {
                (run + run % 2) * (1 << backquotes)
            } else {
                1 << (backquotes + 1)
            };
            out.push_str(&"\\".repeat(count));
            out.push_str(&shell_encode_value(value, &stack, true));
            if let Some(ShellFrame::Heredoc { at_line_start, .. }) = stack.last_mut() {
                *at_line_start = out.ends_with('\n');
            }
            i += run + consumed;
            in_word = true;
            continue 'scan;
        }
        macro_rules! copy {
            ($n:expr) => {{
                out.push_str(&rest[..$n]);
                i += $n;
            }};
        }
        macro_rules! copy_char {
            () => {{
                out.push(ch);
                i += ch.len_utf8();
            }};
        }
        macro_rules! start_heredoc_body {
            () => {
                if let Some((delimiter, quoted, strip_tabs)) = pending_heredocs.pop_front() {
                    stack.push(ShellFrame::Heredoc {
                        delimiter,
                        quoted,
                        strip_tabs,
                        at_line_start: true,
                    });
                }
            };
        }
        match frame {
            ShellFrame::Comment => {
                copy_char!();
                if ch == '\n' {
                    stack.pop();
                    start_heredoc_body!();
                }
                in_word = false;
            }
            ShellFrame::Single => {
                copy_char!();
                if ch == '\'' {
                    stack.pop();
                }
                in_word = true;
            }
            ShellFrame::AnsiSingle => {
                if ch == '\\' && rest.len() > 1 {
                    let next = rest[1..].chars().next().unwrap();
                    copy!(1 + next.len_utf8());
                } else {
                    copy_char!();
                    if ch == '\'' {
                        stack.pop();
                    }
                }
                in_word = true;
            }
            ShellFrame::Double => {
                if ch == '\\'
                    && rest[1..]
                        .chars()
                        .next()
                        .is_some_and(|n| matches!(n, '$' | '`' | '"' | '\\' | '\n'))
                {
                    let next = rest[1..].chars().next().unwrap();
                    copy!(1 + next.len_utf8());
                } else if ch == '"' {
                    copy_char!();
                    stack.pop();
                } else if ch == '`' {
                    copy_char!();
                    stack.push(ShellFrame::Backquote);
                } else if rest.starts_with("$((") {
                    copy!(3);
                    stack.push(ShellFrame::Arithmetic { terminator: "))" });
                } else if rest.starts_with("$(") {
                    copy!(2);
                    stack.push(ShellFrame::CommandSub { paren_depth: 0 });
                } else if rest.starts_with("${") {
                    copy!(2);
                    stack.push(ShellFrame::ParamExp { brace_depth: 0 });
                } else {
                    copy_char!();
                }
                in_word = true;
            }
            ShellFrame::Heredoc { .. } => {
                copy_char!();
                if let Some(ShellFrame::Heredoc { at_line_start, .. }) = stack.last_mut() {
                    *at_line_start = ch == '\n';
                }
                in_word = ch != '\n';
            }
            ShellFrame::Backquote => {
                if ch == '\\'
                    && rest[1..]
                        .chars()
                        .next()
                        .is_some_and(|n| matches!(n, '$' | '`' | '\\'))
                {
                    let next = rest[1..].chars().next().unwrap();
                    copy!(1 + next.len_utf8());
                } else if ch == '`' {
                    copy_char!();
                    stack.pop();
                } else if ch == '\'' {
                    copy_char!();
                    stack.push(ShellFrame::Single);
                } else if ch == '"' {
                    copy_char!();
                    stack.push(ShellFrame::Double);
                } else if rest.starts_with("$((") {
                    copy!(3);
                    stack.push(ShellFrame::Arithmetic { terminator: "))" });
                } else if rest.starts_with("$(") {
                    copy!(2);
                    stack.push(ShellFrame::CommandSub { paren_depth: 0 });
                } else if rest.starts_with("${") {
                    copy!(2);
                    stack.push(ShellFrame::ParamExp { brace_depth: 0 });
                } else if ch == '\n' {
                    copy_char!();
                    start_heredoc_body!();
                    in_word = false;
                    continue;
                } else {
                    copy_char!();
                }
                in_word = true;
            }
            ShellFrame::Normal
            | ShellFrame::CommandSub { .. }
            | ShellFrame::ParamExp { .. }
            | ShellFrame::Arithmetic { .. } => {
                if let ShellFrame::Arithmetic { terminator } = frame
                    && rest.starts_with(terminator)
                {
                    copy!(terminator.len());
                    stack.pop();
                    in_word = true;
                    continue;
                }
                if let ShellFrame::ParamExp { brace_depth } = frame {
                    if ch == '{' {
                        copy_char!();
                        if let Some(ShellFrame::ParamExp { brace_depth }) = stack.last_mut() {
                            *brace_depth += 1;
                        }
                        in_word = true;
                        continue;
                    }
                    if ch == '}' {
                        copy_char!();
                        if brace_depth > 0 {
                            if let Some(ShellFrame::ParamExp { brace_depth }) = stack.last_mut() {
                                *brace_depth -= 1;
                            }
                        } else {
                            stack.pop();
                        }
                        in_word = true;
                        continue;
                    }
                }
                if let ShellFrame::CommandSub { paren_depth } = frame {
                    if ch == '(' {
                        copy_char!();
                        if let Some(ShellFrame::CommandSub { paren_depth }) = stack.last_mut() {
                            *paren_depth += 1;
                        }
                        in_word = true;
                        continue;
                    }
                    if ch == ')' {
                        copy_char!();
                        if paren_depth > 0 {
                            if let Some(ShellFrame::CommandSub { paren_depth }) = stack.last_mut() {
                                *paren_depth -= 1;
                            }
                        } else {
                            stack.pop();
                        }
                        in_word = true;
                        continue;
                    }
                }
                if ch == '\\' && rest.len() > 1 {
                    let next = rest[1..].chars().next().unwrap();
                    copy!(1 + next.len_utf8());
                    in_word = true;
                } else if ch == '\'' {
                    copy_char!();
                    stack.push(ShellFrame::Single);
                    in_word = true;
                } else if ch == '"' {
                    copy_char!();
                    stack.push(ShellFrame::Double);
                    in_word = true;
                } else if ch == '`' {
                    copy_char!();
                    stack.push(ShellFrame::Backquote);
                    in_word = true;
                } else if rest.starts_with("$'") {
                    copy!(2);
                    stack.push(ShellFrame::AnsiSingle);
                    in_word = true;
                } else if rest.starts_with("$\"") {
                    copy!(2);
                    stack.push(ShellFrame::Double);
                    in_word = true;
                } else if rest.starts_with("$((") {
                    copy!(3);
                    stack.push(ShellFrame::Arithmetic { terminator: "))" });
                    in_word = true;
                } else if rest.starts_with("$(") {
                    copy!(2);
                    stack.push(ShellFrame::CommandSub { paren_depth: 0 });
                    in_word = true;
                } else if rest.starts_with("${") {
                    copy!(2);
                    stack.push(ShellFrame::ParamExp { brace_depth: 0 });
                    in_word = true;
                } else if rest.starts_with("$[") {
                    copy!(2);
                    stack.push(ShellFrame::Arithmetic { terminator: "]" });
                    in_word = true;
                } else if rest.starts_with("((")
                    && !in_word
                    && matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. })
                {
                    copy!(2);
                    stack.push(ShellFrame::Arithmetic { terminator: "))" });
                    in_word = true;
                } else if rest.starts_with("<<")
                    && matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. })
                    && let Some((consumed, delimiter, quoted, strip_tabs)) =
                        parse_heredoc_operator(rest)
                {
                    copy!(consumed);
                    pending_heredocs.push_back((delimiter, quoted, strip_tabs));
                    in_word = false;
                } else if ch == '#'
                    && !in_word
                    && matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. })
                {
                    copy_char!();
                    stack.push(ShellFrame::Comment);
                    in_word = false;
                } else if ch == '\n' {
                    copy_char!();
                    if matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. }) {
                        start_heredoc_body!();
                    }
                    in_word = false;
                } else {
                    copy_char!();
                    in_word = !matches!(
                        ch,
                        ' ' | '\t' | '\r' | ';' | '|' | '&' | '(' | ')' | '<' | '>'
                    );
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod plugin_substitute_tests {
    use super::{
        plugin_is_shell, plugin_shell_script_index, substitute_plugin_vars,
        substitute_plugin_vars_shell,
    };

    #[test]
    fn substitution_is_single_pass() {
        let vars = [
            ("$NAMESPACE", "prod"),
            ("$NAME", "web"),
            ("$IMAGE", "$NAME/evil"),
            ("$FILTER", "$IMAGE"),
        ];
        assert_eq!(
            substitute_plugin_vars("$NAMESPACE/$NAME $IMAGE $FILTER $UNKNOWN", &vars),
            "prod/web $NAME/evil $IMAGE $UNKNOWN"
        );
    }

    #[test]
    fn shell_substitution_quotes_cluster_values() {
        // #110: a crafted image must not break out of the
        // plugin's `sh -c` string; normal refs pass through.
        let vars = [
            ("$IMAGE", "repo/app:1.2.3"),
            ("$NAME", "x; rm -rf / #"),
            ("$FILTER", "$(id)"),
            ("$NAMESPACE", "a'b"),
        ];
        assert_eq!(
            substitute_plugin_vars_shell("run $IMAGE $NAME $FILTER $NAMESPACE", &vars, true),
            "run repo/app:1.2.3 'x; rm -rf / #' '$(id)' 'a'\\''b'"
        );
        // Direct-exec args stay verbatim.
        assert_eq!(
            substitute_plugin_vars_shell("run $NAME", &vars, false),
            "run x; rm -rf / #"
        );
        assert!(plugin_is_shell("sh", &["-c".into(), "echo $IMAGE".into()]));
        assert!(plugin_is_shell("/bin/bash", &["-ec".into(), "echo".into()]));
        assert!(!plugin_is_shell("dive", &["$IMAGE".into()]));
        assert!(!plugin_is_shell("sh", &["script.sh".into()]));
    }
    #[test]
    fn shell_substitution_quoted_contexts() {
        // #110 exact repro: single-quoting inside double
        // quotes is literal there, so `$(echo PWNED)` ran.
        // Values are now quoted for their actual context by
        // closing/reopening the surrounding quote.
        let vars = [("$IMAGE", "$(echo PWNED)")];
        let sub = |template: &str| substitute_plugin_vars_shell(template, &vars, true);
        assert_eq!(sub("echo \"$IMAGE\""), "echo \"\"'$(echo PWNED)'\"\"");
        assert_eq!(sub("echo '$IMAGE'"), "echo '''$(echo PWNED)'''");
        assert_eq!(
            sub("echo \"pre-$IMAGE-post\""),
            "echo \"pre-\"'$(echo PWNED)'\"-post\""
        );
        assert_eq!(sub("echo ${IMAGE}"), "echo '$(echo PWNED)'");
        assert_eq!(sub("echo \"${IMAGE}\""), "echo \"\"'$(echo PWNED)'\"\"");
        // Safe values render exactly as before in any context.
        let vars = [("$IMAGE", "repo/app:1.2.3")];
        let sub = |template: &str| substitute_plugin_vars_shell(template, &vars, true);
        assert_eq!(
            sub("echo \"$IMAGE\" '$IMAGE' $IMAGE"),
            "echo \"repo/app:1.2.3\" 'repo/app:1.2.3' repo/app:1.2.3"
        );
        // Comment: a newline in the value must not end the
        // comment and run the rest.
        let vars = [("$IMAGE", "x\necho PWNED")];
        assert_eq!(
            substitute_plugin_vars_shell("# $IMAGE\necho ok", &vars, true),
            "# x echo PWNED\necho ok"
        );
        // Heredoc body expands $() even inside quotes: the
        // value is printf-encoded, never literal. A delimiter
        // line in the value cannot end the heredoc early.
        let out = substitute_plugin_vars_shell(
            "cat <<EOF\n$IMAGE\nEOF",
            &[("$IMAGE", "$(echo PWNED)\nEOF\necho PWNED2")],
            true,
        );
        assert!(!out.contains("$(echo PWNED)"), "{out}");
        assert!(out.contains("command printf"), "{out}");
        // Quoted heredoc: literal value, delimiter line defused.
        let out = substitute_plugin_vars_shell(
            "cat <<'EOF'\n$IMAGE\nEOF",
            &[("$IMAGE", "x\nEOF\necho PWNED")],
            true,
        );
        assert_eq!(out, "cat <<'EOF'\nx\n EOF\necho PWNED\nEOF");
    }

    #[test]
    fn shell_detection_sees_through_wrappers() {
        // #110: wrappers and remote-exec shapes hid the shell
        // from detection, leaving the script arg unquoted.
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for (command, argv, script) in [
            ("sh", vec!["-c", "echo $IMAGE"], 1),
            ("csh", vec!["-c", "echo $IMAGE"], 1),
            ("tcsh", vec!["-c", "echo $IMAGE"], 1),
            ("python3", vec!["-c", "print('$IMAGE')"], 1),
            ("perl", vec!["-e", "print $IMAGE"], 1),
            ("node", vec!["-e", "console.log('$IMAGE')"], 1),
            ("/bin/bash", vec!["-ec", "echo $IMAGE"], 1),
            ("env", vec!["FOO=1", "bash", "-c", "echo $IMAGE"], 3),
            ("/usr/bin/env", vec!["-i", "sh", "-c", "echo $IMAGE"], 3),
            ("sudo", vec!["-u", "root", "sh", "-c", "echo $IMAGE"], 4),
            ("timeout", vec!["5", "sh", "-c", "echo $IMAGE"], 3),
            ("busybox", vec!["sh", "-c", "echo $IMAGE"], 2),
            (
                "kubectl",
                vec!["exec", "pod", "--", "sh", "-c", "echo $IMAGE"],
                5,
            ),
            ("docker", vec!["run", "img", "bash", "-c", "echo $IMAGE"], 4),
            ("su", vec!["-c", "echo $IMAGE", "root"], 1),
            ("flock", vec!["/tmp/lock", "-c", "echo $IMAGE"], 2),
            ("ssh", vec!["-p", "2222", "host", "echo", "$IMAGE"], 3),
            ("ssh", vec!["host", "echo $IMAGE"], 1),
            ("watch", vec!["-n", "2", "echo", "$IMAGE"], 2),
            // Variable resolving to the shell / to -c (detection
            // runs on substituted command/args in run_plugin).
            ("sh", vec!["-c", "echo $IMAGE", "$NAME"], 1),
        ] {
            assert_eq!(
                plugin_shell_script_index(command, &args(&argv)),
                Some(script),
                "{command} {argv:?}"
            );
            assert!(plugin_is_shell(command, &args(&argv)), "{command} {argv:?}");
        }
        assert_eq!(plugin_shell_script_index("dive", &args(&["$IMAGE"])), None);
        assert_eq!(plugin_shell_script_index("sh", &args(&["script.sh"])), None);
        assert_eq!(
            plugin_shell_script_index("sh", &args(&["script.sh", "-c", "echo"])),
            None
        );
        assert!(!plugin_is_shell("dive", &args(&["$IMAGE"])));
    }

    #[cfg(unix)]
    #[test]
    fn shell_substitution_executes_literally() {
        // End-to-end with a real shell: crafted values print
        // literally in every context, never execute.
        let evil = "$(echo PWNED); echo PWNED2 # `echo PWNED3` \" ' \\ $HOME";
        let vars = [("$IMAGE", evil)];
        for template in [
            "echo $IMAGE",
            "echo \"$IMAGE\"",
            "echo '$IMAGE'",
            "echo \"pre-$IMAGE-post\"",
            "echo `echo \"$IMAGE\"`",
            "echo \"$(echo \"$IMAGE\")\"",
            "cat <<EOF\n$IMAGE\nEOF",
            // #127: a backslash before the variable must not
            // escape the encoded value's opening quote / `\$`.
            "echo \\$IMAGE",
            "echo \"\\$IMAGE\"",
            "cat <<EOF\n\\$IMAGE\nEOF",
            // Backquote preprocessing halves `\\` to `\`, so
            // these need twice the backslashes again.
            "echo `echo \\$IMAGE`",
            "echo `echo \"\\$IMAGE\"`",
            "echo `cat <<EOF\n\\$IMAGE\nEOF\n`",
        ] {
            let script = substitute_plugin_vars_shell(template, &vars, true);
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            assert!(
                stdout.contains(evil),
                "{template} -> {script} -> {stdout:?} {:?}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !stdout
                    .lines()
                    .any(|line| line == "PWNED" || line == "PWNED2"),
                "{template} -> {script} -> {stdout:?}"
            );
        }
        // #127 exact repro value: `\$IMAGE` printed the quote
        // and ran the rest. The backslash and value must come
        // out literally, in quoted heredocs too (where `\` is
        // already literal and must not be doubled).
        let vars = [("$IMAGE", "; echo PWNED #")];
        for template in [
            "echo \\$IMAGE",
            "echo \"\\$IMAGE\"",
            "cat <<EOF\n\\$IMAGE\nEOF",
            "cat <<'EOF'\n\\$IMAGE\nEOF",
            "echo `echo \\$IMAGE`",
            "echo `echo \"\\$IMAGE\"`",
        ] {
            let script = substitute_plugin_vars_shell(template, &vars, true);
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            assert_eq!(
                stdout,
                "\\; echo PWNED #\n",
                "{template} -> {script} -> {:?}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        // #127 residual: an even backslash run before the
        // variable in an unquoted heredoc (`\\$IMAGE`) left
        // the escaped value's `\$` paired off, so a value
        // starting with `$(...)` still executed. The run
        // must be handled as a whole: printed backslashes
        // are ceil(run / 2), value literal, no PWNED line.
        let vars = [("$IMAGE", "$(echo PWNED)")];
        for (template, expected) in [
            ("cat <<EOF\n\\$IMAGE\nEOF", "\\$(echo PWNED)\n"),
            ("cat <<EOF\n\\\\$IMAGE\nEOF", "\\$(echo PWNED)\n"),
            ("cat <<EOF\n\\\\\\$IMAGE\nEOF", "\\\\$(echo PWNED)\n"),
            ("cat <<EOF\n\\\\\\\\$IMAGE\nEOF", "\\\\$(echo PWNED)\n"),
            ("cat <<'EOF'\n\\\\$IMAGE\nEOF", "\\\\$(echo PWNED)\n"),
        ] {
            let script = substitute_plugin_vars_shell(template, &vars, true);
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            assert!(
                !stdout.lines().any(|line| line == "PWNED"),
                "{template} -> {script} -> {stdout:?}"
            );
            assert_eq!(
                stdout,
                expected,
                "{template} -> {script} -> {:?}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        // Same even run in a heredoc inside backquotes,
        // which is not tracked as a heredoc frame: the
        // value must still not execute.
        let template = "echo `cat <<EOF\n\\\\$IMAGE\nEOF\n`";
        let script = substitute_plugin_vars_shell(template, &vars, true);
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(
            stdout.contains("$(echo PWNED)") && !stdout.lines().any(|line| line == "PWNED"),
            "{template} -> {script} -> {stdout:?} {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
