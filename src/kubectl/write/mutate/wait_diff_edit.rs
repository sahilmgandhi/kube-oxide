use super::*;

/// Case-insensitive condition match gated on observedGeneration
/// (#146): a stale condition from a prior generation must not
/// false-green.
pub(crate) fn wait_condition_met(obj: &Value, cond: &str, want: &str) -> bool {
    let generation = obj
        .pointer("/metadata/generation")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let parsed = crate::types::StatusConditions::parse(obj);
    if parsed
        .status
        .observed_generation
        .is_some_and(|og| og < generation)
    {
        return false;
    }
    parsed.status.conditions.iter().flatten().any(|c| {
        c.observed_generation.is_none_or(|og| og >= generation)
            && c.type_.is_some_and(|t| t.eq_ignore_ascii_case(cond))
            && c.status.is_some_and(|st| st.eq_ignore_ascii_case(want))
    })
}

/// Split `--for=jsonpath=<expr>[=<value>]`: the value separator
/// is a single `=` outside braces/brackets/quotes, never the
/// `==` inside a filter (#146).
pub(crate) fn split_jsonpath_wait(expr: &str) -> (&str, Option<&str>) {
    let bytes = expr.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'"' | b'\'' if quote.is_none() => quote = Some(bytes[i]),
            b if Some(b) == quote => quote = None,
            b'{' | b'[' if quote.is_none() => depth += 1,
            b'}' | b']' if quote.is_none() => depth -= 1,
            b'=' if quote.is_none()
                && depth <= 0
                && bytes.get(i + 1) != Some(&b'=')
                && (i == 0 || bytes[i - 1] != b'=') =>
            {
                return (
                    &expr[..i],
                    Some(expr[i + 1..].trim_matches(|c| c == '"' || c == '\'')),
                );
            }
            _ => {}
        }
    }
    (expr, None)
}

pub(crate) fn validate_wait_for(condition: &str) -> Result<()> {
    if condition == "create"
        || condition == "delete"
        || condition.starts_with("condition=")
        || condition.starts_with("jsonpath=")
    {
        Ok(())
    } else {
        bail!("error: unrecognized condition: \"{condition}\"")
    }
}

pub(crate) async fn cmd_wait(opts: &GlobalOpts) -> Result<()> {
    // #146: --timeout=0 = single-shot check, negative = unbounded
    // (upstream wait semantics; other commands keep 0=no timeout).
    let raw_timeout = opts.typed.timeout().map(str::to_string);
    let timeout = if raw_timeout
        .as_deref()
        .is_some_and(|v| v.trim().starts_with('-'))
    {
        None
    } else if raw_timeout
        .as_deref()
        .and_then(crate::client::parse_duration_secs)
        == Some(0.0)
    {
        Some(std::time::Duration::ZERO)
    } else {
        parse_timeout_flag(opts, Some(30.0))?
    };
    let super::typed::TypedCommand::Wait(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    if let Some(c) = &args.for_condition {
        validate_wait_for(c)?;
    }
    let client = connect(opts).await?;
    let (ty, names0) = parse_type_names(&args.args);
    let mut names: Vec<(String, Option<String>)> = names0.into_iter().map(|n| (n, None)).collect();
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let selector_given = opts.selector.is_some() || opts.field_selector.is_some();
    let condition = args
        .for_condition
        .clone()
        .unwrap_or_else(|| "condition=Ready".into());
    validate_wait_for(&condition)?;
    let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
    if names.is_empty() && selector_given {
        // wait -l app=web: watch the selector until a match
        // appears (#121), selectors pushed to the apiserver.
        let mut found: Vec<(String, Option<String>)> = Vec::new();
        let field = opts.field_selector.clone();
        let met = client
            .watch_until(
                &def.gvr,
                ns.as_deref(),
                opts.selector.as_deref(),
                field.as_deref(),
                deadline,
                |items| {
                    let matched: Vec<Value> = items
                        .iter()
                        .filter(|o| !filter_objects(opts, vec![(*o).clone()]).is_empty())
                        .cloned()
                        .collect();
                    if matched.is_empty() {
                        return false;
                    }
                    found = matched
                        .iter()
                        .map(|o| {
                            (
                                obj_name(o).to_string(),
                                def.namespaced.then(|| obj_namespace(o).to_string()),
                            )
                        })
                        .collect();
                    true
                },
            )
            .await?;
        if !met {
            bail!(
                "error: timed out waiting for the condition on {}",
                def.kind.to_lowercase()
            );
        }
        names = found;
    }
    if names.is_empty() {
        bail!("error: You must specify a resource name to wait on.");
    }
    // List+Watch per named object, not 500ms GET polling.
    for (name, target_ns) in &names {
        let field = format!("metadata.name={name}");
        let condition = condition.clone();
        let mut missing = false;
        let mut first = true;
        let met = client
            .watch_until(
                &def.gvr,
                target_ns.as_deref().or(ns.as_deref()),
                None,
                Some(&field),
                deadline,
                |items| {
                    let was_first = first;
                    first = false;
                    match items.first() {
                        None => {
                            if condition == "delete" {
                                true
                            } else if condition == "create" {
                                false
                            } else if was_first {
                                // Named wait on a missing object
                                // errors at once, like upstream.
                                missing = true;
                                true
                            } else {
                                false
                            }
                        }
                        Some(obj) => {
                            if let Some(cond) = condition.strip_prefix("condition=") {
                                let (cond, want) = match cond.split_once('=') {
                                    Some((c, w)) => (c, w),
                                    None => (cond, "True"),
                                };
                                wait_condition_met(obj, cond, want)
                            } else if let Some(expr) = condition.strip_prefix("jsonpath=") {
                                match split_jsonpath_wait(expr) {
                                    (path, Some(want)) => {
                                        jsonpath(path, obj).first().map(|v| v.as_str())
                                            == Some(want)
                                    }
                                    (path, None) => !jsonpath(path, obj).is_empty(),
                                }
                            } else {
                                condition == "create"
                            }
                        }
                    }
                },
            )
            .await?;
        if missing {
            bail!("error: {} \"{name}\" not found", def.kind.to_lowercase());
        }
        if !met {
            bail!(
                "error: timed out waiting for the condition on {}/{}",
                def.kind.to_lowercase(),
                names
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    for (name, _) in &names {
        println!(
            "{}/{} condition met",
            crate::ui::clean_text(&def.kind.to_lowercase()),
            crate::ui::clean_text(name)
        );
    }
    Ok(())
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

/// Strip server-owned/noise fields before comparing LIVE vs
/// MERGED (#142): managedFields above all (upstream strips it),
/// plus uid/resourceVersion/etc. and the last-applied annotation
/// (the merged object's copy is the new manifest, live's is the
/// old one; the manifest content itself is what is compared).
pub(crate) fn normalize_diff_obj(value: &Value) -> Value {
    fn strip_nulls(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.retain(|_, v| !v.is_null());
                for v in map.values_mut() {
                    strip_nulls(v);
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    strip_nulls(v);
                }
            }
            _ => {}
        }
    }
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
            ann.remove(LAST_APPLIED_ANNOTATION);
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
    strip_nulls(&mut clean);
    clean
}

/// Real LCS unified diff with 3 lines of context (#142). The
/// old set-membership check hid any added/removed line whose
/// text appeared elsewhere (duplicate `protocol: TCP`).
pub(crate) fn unified_diff(live: &str, merged: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Op {
        Equal(usize, usize),
        Delete(usize),
        Add(usize),
    }
    let live_lines: Vec<&str> = live.lines().collect();
    let merged_lines: Vec<&str> = merged.lines().collect();
    let (n, m) = (live_lines.len(), merged_lines.len());
    let mut ops: Vec<Op> = Vec::new();
    if n.saturating_mul(m) > 25_000_000 {
        // Pathologically large: a whole-file replace hunk is
        // still a correct diff, unlike an O(n*m) table.
        ops.extend((0..n).map(Op::Delete));
        ops.extend((0..m).map(Op::Add));
    } else {
        // LCS lengths, flat (n+1) x (m+1).
        let width = m + 1;
        let mut lcs = vec![0u32; (n + 1) * width];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i * width + j] = if live_lines[i] == merged_lines[j] {
                    lcs[(i + 1) * width + j + 1] + 1
                } else {
                    lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if live_lines[i] == merged_lines[j] {
                ops.push(Op::Equal(i, j));
                i += 1;
                j += 1;
            } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
                ops.push(Op::Delete(i));
                i += 1;
            } else {
                ops.push(Op::Add(j));
                j += 1;
            }
        }
        ops.extend((i..n).map(Op::Delete));
        ops.extend((j..m).map(Op::Add));
    }
    if ops.iter().all(|op| matches!(op, Op::Equal(..))) {
        return String::new();
    }
    // Hunks: changes with up to 3 context lines; equal runs
    // longer than 6 split hunks.
    const CONTEXT: usize = 3;
    let mut out = String::new();
    let mut idx = 0;
    while idx < ops.len() {
        // Skip leading equals beyond context before first change.
        let first_change = ops[idx..]
            .iter()
            .position(|op| !matches!(op, Op::Equal(..)));
        let Some(first_change) = first_change else {
            break;
        };
        let start = idx + first_change.saturating_sub(CONTEXT);
        let mut end = idx + first_change;
        let mut last_change = end;
        while end < ops.len() {
            if matches!(ops[end], Op::Equal(..)) {
                if end - last_change > 2 * CONTEXT {
                    break;
                }
            } else {
                last_change = end;
            }
            end += 1;
        }
        let hunk_end = (last_change + 1 + CONTEXT).min(ops.len());
        let hunk = &ops[start..hunk_end];
        let live_start = hunk
            .iter()
            .find_map(|op| match op {
                Op::Equal(i, _) | Op::Delete(i) => Some(*i),
                Op::Add(_) => None,
            })
            .unwrap_or(n);
        let merged_start = hunk
            .iter()
            .find_map(|op| match op {
                Op::Equal(_, j) | Op::Add(j) => Some(*j),
                Op::Delete(_) => None,
            })
            .unwrap_or(m);
        let live_count = hunk
            .iter()
            .filter(|op| matches!(op, Op::Equal(..) | Op::Delete(_)))
            .count();
        let merged_count = hunk
            .iter()
            .filter(|op| matches!(op, Op::Equal(..) | Op::Add(_)))
            .count();
        let range = |start: usize, count: usize| {
            // Unified format: 0-count ranges start at the line
            // before; 1-count ranges omit the ",1".
            let start = if count == 0 { start } else { start + 1 };
            if count == 1 {
                format!("{start}")
            } else {
                format!("{start},{count}")
            }
        };
        out.push_str(&format!(
            "@@ -{} +{} @@\n",
            range(live_start, live_count),
            range(merged_start, merged_count)
        ));
        for op in hunk {
            match *op {
                Op::Equal(i, _) => {
                    out.push_str(&format!(" {}\n", crate::ui::clean_text(live_lines[i])))
                }
                Op::Delete(i) => {
                    out.push_str(&format!("-{}\n", crate::ui::clean_text(live_lines[i])))
                }
                Op::Add(j) => {
                    out.push_str(&format!("+{}\n", crate::ui::clean_text(merged_lines[j])))
                }
            }
        }
        idx = hunk_end;
    }
    out
}

/// `KUBECTL_EXTERNAL_DIFF`: run the command with live/merged
/// temp files (0o700 dir, 0o600 files: manifests may be
/// Secrets). Returns whether it reported differences (exit 1).
fn run_external_diff(command: &str, live_yaml: &str, merged_yaml: &str) -> Result<bool> {
    let mut parts = command.split_whitespace();
    let Some(program) = parts.next() else {
        bail!("error: KUBECTL_EXTERNAL_DIFF is empty");
    };
    let dir_guard = crate::fsutil::private_temp_dir("kubectl-oxide-diff")?;
    let live_file = dir_guard.path().join("live.yaml");
    let merged_file = dir_guard.path().join("merged.yaml");
    crate::fsutil::write_private_file(&live_file, live_yaml.as_bytes())?;
    crate::fsutil::write_private_file(&merged_file, merged_yaml.as_bytes())?;
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(&live_file)
        .arg(&merged_file)
        .env_remove("KUBE_OXIDE_TOKEN")
        .status()?;
    match status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => bail!("error: external diff command exited with {status}"),
    }
}

async fn cmd_diff_inner(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Diff(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let field_manager = apply_field_manager(args.field_manager.as_deref());
    let external_diff = std::env::var("KUBECTL_EXTERNAL_DIFF")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut exit = 0;
    for mut obj in load_manifests_or_kustomize(opts).await? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &client, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if name.is_empty() {
            bail!("error: {} object has no metadata.name", def.kind);
        }
        let live = get_existing(&client, &def, ns.as_deref(), &name).await?;
        // MERGED via server-side dry-run (#142): apiserver
        // defaults, mutating webhooks, and unmodified live
        // fields then match LIVE, so an unchanged manifest
        // diffs empty instead of exiting 1 on defaulted fields.
        let merged = if args.server_side {
            server_side_apply(
                &client,
                &def,
                ns.as_deref(),
                &name,
                &obj,
                &field_manager,
                args.force_conflicts,
                true,
            )
            .await?
        } else {
            let prepared = prepare_client_apply_obj(&obj)?;
            match &live {
                Some(current) => {
                    let patch = client_apply_patch(&prepared, current);
                    if patch.as_object().map(|m| m.is_empty()).unwrap_or(false) {
                        let mut merged = current.clone();
                        apply_strategic_patch(&mut merged, &patch);
                        merged
                    } else {
                        send_client_apply_patch(
                            &client,
                            &def,
                            ns.as_deref(),
                            &name,
                            current,
                            &patch,
                            &field_manager,
                            true,
                        )
                        .await?
                    }
                }
                None => {
                    create_client_apply(
                        &client,
                        &def,
                        ns.as_deref(),
                        prepared,
                        &field_manager,
                        true,
                    )
                    .await?
                }
            }
        };
        let live_yaml = live
            .as_ref()
            .map(|v| crate::yaml::to_string(&normalize_diff_obj(v)).unwrap_or_default())
            .unwrap_or_default();
        let merged_yaml = crate::yaml::to_string(&normalize_diff_obj(&merged))?;
        if live_yaml == merged_yaml {
            continue;
        }
        if let Some(command) = &external_diff {
            if run_external_diff(command, &live_yaml, &merged_yaml)? {
                exit = 1;
            }
            continue;
        }
        exit = 1;
        let label = format!("{}/{name}", def.kind.to_lowercase());
        println!("diff -u -N {label} {label}");
        println!("--- {label}");
        println!("+++ {label}");
        for line in unified_diff(&live_yaml, &merged_yaml).lines() {
            if opts.color && line.starts_with('-') {
                println!("\x1b[31m{line}\x1b[0m");
            } else if opts.color && line.starts_with('+') {
                println!("\x1b[32m{line}\x1b[0m");
            } else {
                println!("{line}");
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
