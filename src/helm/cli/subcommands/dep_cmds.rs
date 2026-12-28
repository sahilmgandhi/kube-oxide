use super::*;

pub(crate) async fn helm_cmd_dependency(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    _namespace: &str,
) -> Result<()> {
    // The typed layer strips `dependency <action>`; the action
    // itself is still in opts.rest. (Reading it from args made
    // `dependency update ./chart` treat "./chart" as the action.)
    let action = opts.rest.get(1).map(|s| s.as_str()).unwrap_or("list");
    let chart_path = args.first().cloned().unwrap_or_else(|| ".".into());
    let chart_dir = std::path::PathBuf::from(&chart_path);
    if !chart_dir.is_dir() {
        bail!("Error: helm dependency requires a local chart directory: {chart_path}");
    }
    let chart = crate::helm::load_chart(&chart_dir)?;
    let deps = chart.meta().dependencies;
    match action {
        "list" => {
            let lock = read_chart_lock(&chart_dir)
                .map(|(deps, _)| deps)
                .unwrap_or_default();
            let rows: Vec<Vec<String>> = deps
                .iter()
                .map(|dep| {
                    let locked = lock
                        .iter()
                        .find(|entry| {
                            entry.name == dep.name.as_deref().unwrap_or("")
                                && entry.alias == dep.alias
                        })
                        .map(|entry| entry.version.clone());
                    vec![
                        dep_display_name(dep).to_string(),
                        locked.unwrap_or_else(|| dep.version.clone().unwrap_or_default()),
                        dep.repository.clone().unwrap_or_default(),
                        if dependency_present(&chart_dir, dep) {
                            "ok".into()
                        } else {
                            "missing".into()
                        },
                    ]
                })
                .collect();
            print_table(
                &[
                    "NAME".into(),
                    "VERSION".into(),
                    "REPOSITORY".into(),
                    "STATUS".into(),
                ],
                &rows,
                false,
            );
            Ok(())
        }
        "update" | "build" => {
            let dep_opts = parse_dependency_opts(&opts.rest)?;
            let mut visited = std::collections::HashSet::new();
            dependency_update_inner(&chart_dir, action == "build", 0, &mut visited, &dep_opts)
                .await?;
            Ok(())
        }
        other => bail!("Error: unknown command \"{other}\" for \"helm dependency\""),
    }
}

pub(crate) async fn helm_cmd_test(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let release_name = args.first().cloned().unwrap_or_default();
    let timeout_secs = parse_timeout_secs(opts.typed.helm().timeout());
    let show_logs = opts.typed.helm().test_logs();
    let client = connect(opts).await?;
    let releases = helm_releases(&client, Some(&namespace)).await?;
    let Some(release) = helm_latest(&releases, &release_name) else {
        bail!("Error: release: not found");
    };
    let tests: Vec<&crate::types::HelmHook> = release
        .hooks()
        .iter()
        .filter(|hook| {
            hook.events
                .iter()
                .any(|e| e == "test" || e == "test-success")
        })
        .collect();
    if tests.is_empty() {
        println!("No tests found for release {release_name}");
        return Ok(());
    }
    // Collect every test object first, sorted like hooks, then
    // run each to completion (#96): a failing/timed-out test
    // Pod must fail `helm test`, not exit 0 while still
    // ContainerCreating. Remaining tests still run so one
    // failure does not hide the others.
    let mut objects = Vec::new();
    for hook in tests {
        let manifest = hook.manifest.as_deref().unwrap_or("");
        objects.extend(helm_apply_manifests(&[(
            "test".into(),
            manifest.to_string(),
        )])?);
    }
    helm_test_filter_objects(opts, &mut objects)?;
    sort_apply_objects(&mut objects);
    let mut failures: Vec<String> = Vec::new();
    for mut object in objects {
        let def = def_for_object(&client, &object).await?;
        ensure_object_namespace(&mut object, def.namespaced, &namespace);
        let name = obj_name(&object).to_string();
        let kind = object_kind(&object).to_string();
        let obj_ns = object_namespace(&object, def.namespaced, &namespace);
        let policies = hook_delete_policies(&object);
        // Test pods are single-run: always clear a previous run
        // (upstream before-hook-creation is the test default).
        // CRD hooks are never deleted (#148).
        if hook_delete_allowed(&kind) {
            let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
        }
        for _ in 0..40 {
            if client
                .get(&def.gvr, obj_ns.as_deref(), &name)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        client.create(&def.gvr, obj_ns.as_deref(), object).await?;
        let outcome =
            helm_wait_hook(&client, &def, obj_ns.as_deref(), &name, &kind, timeout_secs).await;
        let succeeded = matches!(outcome, Ok(true));
        println!(
            "NAME: {name}\nSTATUS: {}",
            match &outcome {
                Ok(true) => "Succeeded",
                Ok(false) => "Failed",
                Err(_) => "Failed",
            }
        );
        if show_logs
            && kind == "Pod"
            && let Some(ns) = obj_ns.as_deref()
        {
            match client
                .pod_logs(ns, &name, None, Some(100_000), false, None)
                .await
            {
                Ok(logs) if !logs.is_empty() => {
                    print!("{}", crate::ui::clean_for_terminal(&logs));
                    if !logs.ends_with('\n') {
                        println!();
                    }
                }
                Ok(_) => {}
                Err(e) => eprintln!("warning: fetching logs for {name}: {e}"),
            }
        }
        let should_delete = if succeeded {
            policies.iter().any(|p| p == "hook-succeeded")
        } else {
            policies.iter().any(|p| p == "hook-failed")
        };
        if should_delete && hook_delete_allowed(&kind) {
            let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
        }
        match outcome {
            Ok(true) => {}
            Ok(false) => failures.push(format!("{kind}/{name} failed")),
            Err(e) => failures.push(format!("{kind}/{name}: {e}")),
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("Error: helm test failed: {}", failures.join("; "))
    }
}

fn helm_test_filter_objects(opts: &GlobalOpts, objects: &mut Vec<Value>) -> Result<()> {
    // --filter name=<test> (or label/annotation key=value):
    // only matching test objects run (#117).
    let filters: Vec<String> = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Test(a) => a.filter.clone(),
        _ => Vec::new(),
    };
    if !filters.is_empty() {
        objects.retain(|object| {
            filters.iter().any(|filter| {
                let Some((key, value)) = filter.split_once('=') else {
                    return obj_name(object) == filter;
                };
                if key == "name" {
                    obj_name(object) == value
                } else {
                    object
                        .pointer(&format!("/metadata/labels/{key}"))
                        .and_then(|v| v.as_str())
                        == Some(value)
                        || object
                            .pointer(&format!("/metadata/annotations/{key}"))
                            .and_then(|v| v.as_str())
                            == Some(value)
                }
            })
        });
        if objects.is_empty() {
            bail!("Error: no tests matched --filter");
        }
    }
    Ok(())
}
