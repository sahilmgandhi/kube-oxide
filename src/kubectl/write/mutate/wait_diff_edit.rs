use super::*;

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
