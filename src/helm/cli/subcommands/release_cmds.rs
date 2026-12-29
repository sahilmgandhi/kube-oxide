use super::*;

pub(crate) async fn helm_cmd_uninstall(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let release_name = args.first().cloned().unwrap_or_default();
    let client = connect(opts).await?;
    let releases = helm_releases(&client, Some(&namespace)).await?;
    let Some(latest) = helm_latest(&releases, &release_name) else {
        if opts.ignore_not_found {
            opts.emit(&format!("release \"{release_name}\" uninstalled"));
            return Ok(());
        }
        bail!("Error: uninstall: Release not loaded: {release_name}: release: not found");
    };
    // Union latest + last deployed: a failed newer revision
    // must not orphan objects only in the deployed manifest.
    let mut objects = helm_apply_manifests(&[("manifest".into(), latest.manifest().to_string())])?;
    if let Some(baseline) = helm_upgrade_baseline(&releases, &release_name)
        && baseline.version() != latest.version()
    {
        for object in helm_apply_manifests(&[("manifest".into(), baseline.manifest().to_string())])?
        {
            let key = object_key(&object, &namespace);
            if !objects.iter().any(|o| object_key(o, &namespace) == key) {
                objects.push(object);
            }
        }
    }
    if opts.dry_run.is_some() {
        opts.emit(&format!("release \"{release_name}\" uninstalled (dry run)"));
        return Ok(());
    }
    let release_namespace = latest
        .namespace
        .clone()
        .unwrap_or_else(|| namespace.clone());
    let hook_timeout = parse_timeout_secs(opts.typed.helm().timeout());
    if !opts.typed.helm().no_hooks() {
        helm_run_stored_hooks(
            &client,
            &latest,
            "pre-delete",
            &release_namespace,
            hook_timeout,
        )
        .await?;
    }
    let propagation = match opts.typed.helm().cascade().as_deref() {
        None | Some("background") => "Background",
        Some("foreground") => "Foreground",
        Some("orphan") => "Orphan",
        Some(other) => {
            bail!("Error: invalid --cascade value \"{other}\" (background|foreground|orphan)")
        }
    };
    let mut deleted: Vec<(crate::resource::Gvr, Option<String>, String)> = Vec::new();
    sort_uninstall_objects(&mut objects);
    for object in &objects {
        if resource_policy_keep(object) {
            continue;
        }
        {
            let def = def_for_object(&client, object).await?;
            let name = obj_name(object);
            let obj_ns = object_namespace(object, def.namespaced, &release_namespace);
            // Skip objects another release/operator owns now,
            // and ones already gone (#147).
            match get_existing(&client, &def, obj_ns.as_deref(), name).await {
                Ok(Some(live)) if verify_ownership(&live, &release_name, &release_namespace) => {
                    client
                        .delete_with_policy(&def.gvr, obj_ns.as_deref(), name, propagation)
                        .await?;
                    deleted.push((def.gvr.clone(), obj_ns, name.to_string()));
                }
                Ok(Some(_)) => {
                    eprintln!(
                        "warning: skipping delete of {}/{name}: not owned by release {release_name}",
                        object_kind(object)
                    );
                }
                Ok(None) => {}
                Err(e) => return Err(e),
            }
        }
    }
    if opts.typed.helm().wait() {
        // --wait: List+Watch each deleted object until gone,
        // not 500ms GET polling.
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(hook_timeout.max(1));
        let mut remaining = 0;
        for (gvr, obj_ns, name) in &deleted {
            let field = format!("metadata.name={name}");
            let met = client
                .watch_until(
                    gvr,
                    obj_ns.as_deref(),
                    None,
                    Some(&field),
                    Some(deadline),
                    |items| items.is_empty(),
                )
                .await?;
            if !met {
                remaining += 1;
            }
        }
        if remaining > 0 {
            bail!("Error: timed out waiting for {remaining} resource(s) to be deleted");
        }
    }
    if opts.typed.helm().keep_history() {
        let mut kept = latest.clone();
        kept.set_status("uninstalled");
        kept.set_info_description(
            opts.typed
                .helm()
                .description()
                .unwrap_or_else(|| "Uninstallation complete".into()),
        );
        helm_store_release(&client, &kept).await?;
    } else {
        for release in releases.iter().filter(|r| r.name() == release_name) {
            helm_delete_release(
                &client,
                &release_namespace,
                &release_name,
                release.version.unwrap_or(1),
            )
            .await?;
        }
    }
    if !opts.typed.helm().no_hooks() {
        helm_run_stored_hooks(
            &client,
            &latest,
            "post-delete",
            &release_namespace,
            hook_timeout,
        )
        .await?;
    }
    opts.emit(&format!("release \"{release_name}\" uninstalled"));
    Ok(())
}

pub(crate) async fn helm_cmd_list(
    opts: &GlobalOpts,
    _sub: &str,
    _args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let client = connect(opts).await?;
    let releases = helm_releases(
        &client,
        if opts.all_namespaces {
            None
        } else {
            Some(&namespace)
        },
    )
    .await?;
    // Key by (namespace, name): `list -A` deduplicating by name
    // alone dropped same-named releases in other namespaces (#115).
    let mut keys: Vec<(String, String)> = releases
        .iter()
        .filter_map(|r| r.name.clone().map(|name| (r.namespace().to_string(), name)))
        .collect();
    keys.sort();
    keys.dedup();
    let list_args = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::List(a) => Some(a.clone()),
        _ => None,
    };
    let mut rows = Vec::new();
    for (release_ns, name) in keys {
        if let Some(release) = releases
            .iter()
            .filter(|r| r.name() == name && r.namespace() == release_ns)
            .max_by_key(|r| r.version())
        {
            let meta = release.chart_metadata();
            rows.push(vec![
                name,
                release.namespace().to_string(),
                release.version.map(|v| v.to_string()).unwrap_or_default(),
                release.last_deployed().to_string(),
                release.status().to_string(),
                format!(
                    "{}-{}",
                    meta.map(|m| m.name()).unwrap_or(""),
                    meta.map(|m| m.version()).unwrap_or("")
                ),
                meta.map(|m| m.app_version()).unwrap_or("").to_string(),
            ]);
        }
    }
    helm_list_filter_rows(&list_args, &mut rows)?;
    if opts.typed.helm().short() {
        for row in &rows {
            println!("{}", row[0]);
        }
        return Ok(());
    }
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "name": row[0], "namespace": row[1],
                    "revision": row[2], "updated": row[3],
                    "status": row[4], "chart": row[5], "app_version": row[6],
                })
            })
            .collect();
        return print_helm_items(opts, items);
    }
    print_table(
        &[
            "NAME".into(),
            "NAMESPACE".into(),
            "REVISION".into(),
            "UPDATED".into(),
            "STATUS".into(),
            "CHART".into(),
            "APP VERSION".into(),
        ],
        &rows,
        false,
    );
    Ok(())
}

fn helm_list_filter_rows(
    list_args: &Option<crate::kubectl::typed::HelmListArgs>,
    rows: &mut Vec<Vec<String>>,
) -> Result<()> {
    if let Some(a) = list_args {
        // Status selection: default deployed only; -a all;
        // explicit status flags select those statuses.
        let wanted: Vec<&str> = [
            (a.pending, "pending-install"),
            (a.pending, "pending-upgrade"),
            (a.pending, "pending-rollback"),
            (a.failed, "failed"),
            (a.deployed, "deployed"),
            (a.superseded, "superseded"),
            (a.uninstalled, "uninstalled"),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, status)| *status)
        .collect();
        if !a.all {
            if wanted.is_empty() {
                rows.retain(|row| row[4] == "deployed");
            } else {
                rows.retain(|row| wanted.contains(&row[4].as_str()));
            }
        }
        if let Some(filter) = &a.filter {
            let regex = crate::util::cached_regex(filter)
                .map_err(|e| anyhow::anyhow!("Error: invalid --filter regex: {e}"))?;
            rows.retain(|row| regex.is_match(&row[0]));
        }
        if a.date {
            rows.sort_by(|x, y| x[3].cmp(&y[3]));
        }
        if a.reverse {
            rows.reverse();
        }
        let offset: usize = match &a.offset {
            Some(v) => v
                .parse()
                .map_err(|_| anyhow::anyhow!("Error: invalid --offset value \"{v}\""))?,
            None => 0,
        };
        if offset > 0 {
            *rows = std::mem::take(rows).into_iter().skip(offset).collect();
        }
        if let Some(max) = &a.max {
            let max: usize = max
                .parse()
                .map_err(|_| anyhow::anyhow!("Error: invalid --max value \"{max}\""))?;
            if max > 0 {
                rows.truncate(max);
            }
        }
    }
    Ok(())
}

pub(crate) async fn helm_cmd_history(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let release_name = args.first().cloned().unwrap_or_default();
    let client = connect(opts).await?;
    let releases = helm_releases(&client, Some(&namespace)).await?;
    if !releases.iter().any(|r| r.name() == release_name) {
        bail!("Error: release: not found");
    }
    let history_max: Option<usize> = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::History(a) => match &a.max {
            Some(v) => Some(
                v.parse()
                    .map_err(|_| anyhow::anyhow!("Error: invalid --max value \"{v}\""))?,
            ),
            None => None,
        },
        _ => None,
    };
    let mut history: Vec<_> = releases
        .iter()
        .filter(|r| r.name() == release_name)
        .collect();
    history.sort_by_key(|r| r.version());
    if let Some(max) = history_max
        && max > 0
        && history.len() > max
    {
        history = history.split_off(history.len() - max);
    }
    let rows: Vec<Vec<String>> = history
        .iter()
        .map(|r| {
            let meta = r.chart_metadata();
            vec![
                r.version.map(|v| v.to_string()).unwrap_or_default(),
                r.last_deployed().to_string(),
                r.status().to_string(),
                format!(
                    "{}-{}",
                    meta.map(|m| m.name()).unwrap_or(""),
                    meta.map(|m| m.version()).unwrap_or("")
                ),
                meta.map(|m| m.app_version()).unwrap_or("").to_string(),
                r.description().to_string(),
            ]
        })
        .collect();
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "revision": row[0].parse::<u64>().unwrap_or(0),
                    "updated": row[1], "status": row[2], "chart": row[3],
                    "app_version": row[4], "description": row[5],
                })
            })
            .collect();
        return print_helm_items(opts, items);
    }
    print_table(
        &[
            "REVISION".into(),
            "UPDATED".into(),
            "STATUS".into(),
            "CHART".into(),
            "APP VERSION".into(),
            "DESCRIPTION".into(),
        ],
        &rows,
        false,
    );
    Ok(())
}

pub(crate) async fn helm_cmd_status(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let release_name = args.first().cloned().unwrap_or_default();
    let client = connect(opts).await?;
    let releases = helm_releases(&client, Some(&namespace)).await?;
    let release = match opts.typed.helm().revision() {
        Some(rev) => {
            let rev: u64 = rev
                .parse()
                .map_err(|_| anyhow::anyhow!("Error: invalid --revision value \"{rev}\""))?;
            releases
                .iter()
                .find(|r| r.name() == release_name && r.version() == rev)
                .cloned()
        }
        None => helm_latest(&releases, &release_name),
    };
    let Some(release) = release else {
        bail!("Error: release: not found");
    };
    let (show_desc, show_resources) = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Status(a) => (a.show_desc, a.show_resources),
        _ => (false, false),
    };
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let mut item = json!({
            "name": release_name,
            "info": {
                "status": release.status(),
                "description": release.description(),
                "notes": release.notes(),
                "last_deployed": release.last_deployed(),
            },
            "namespace": namespace,
            "version": release.version(),
        });
        if show_resources {
            item["manifest"] = json!(release.manifest());
        }
        if opts.output.as_deref() == Some("json") {
            println!("{}", serde_json::to_string_pretty(&item)?);
        } else {
            print!("{}", crate::yaml::to_string(&item)?);
        }
        return Ok(());
    }
    println!("NAME: {release_name}");
    println!("LAST DEPLOYED: {}", release.last_deployed());
    println!("NAMESPACE: {namespace}");
    println!("STATUS: {}", release.status());
    println!(
        "REVISION: {}",
        release.version.map(|v| v.to_string()).unwrap_or_default()
    );
    if show_desc || !release.description().is_empty() {
        println!(
            "DESCRIPTION: {}",
            crate::ui::clean_text(release.description())
        );
    }
    if show_resources {
        println!("RESOURCES:");
        print!("{}", crate::ui::clean_for_terminal(release.manifest()));
        if !release.manifest().ends_with('\n') {
            println!();
        }
    }
    if !release.notes().is_empty() {
        println!("NOTES:");
        print!("{}", crate::ui::clean_for_terminal(release.notes()));
        if !release.notes().ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

pub(crate) async fn helm_cmd_get(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let what = args.first().cloned().unwrap_or_default();
    let release_name = args.get(1).cloned().unwrap_or_default();
    let client = connect(opts).await?;
    let releases = helm_releases(&client, Some(&namespace)).await?;
    let release = match opts.typed.helm().revision() {
        Some(rev) => {
            let rev: u64 = rev
                .parse()
                .map_err(|_| anyhow::anyhow!("Error: invalid --revision value \"{rev}\""))?;
            releases
                .iter()
                .find(|r| r.name() == release_name && r.version() == rev)
                .cloned()
        }
        None => helm_latest(&releases, &release_name),
    };
    let Some(release) = release else {
        bail!("Error: release: not found");
    };
    match what.as_str() {
        "manifest" => print!("{}", crate::ui::clean_for_terminal(release.manifest())),
        "values" => {
            let config = release.config.clone().unwrap_or(json!({}));
            let shown = if opts.typed.helm().all() {
                let defaults = release
                    .chart
                    .as_ref()
                    .and_then(|c| c.values.clone())
                    .unwrap_or(json!({}));
                crate::helm::merge_values(&defaults, &config)
            } else {
                config
            };
            if opts.output.as_deref() == Some("json") {
                println!("{}", serde_json::to_string_pretty(&shown)?);
            } else {
                print!("{}", crate::yaml::to_string(&shown)?);
            }
        }
        "notes" => print!("{}", crate::ui::clean_for_terminal(release.notes())),
        "hooks" => {
            for hook in release.hooks() {
                println!(
                    "---\n# Source: {}",
                    clean_control(hook.path.as_deref().unwrap_or(""))
                );
                print!(
                    "{}",
                    crate::ui::clean_for_terminal(hook.manifest.as_deref().unwrap_or(""))
                );
            }
        }
        "metadata" => {
            let meta = release.chart_metadata();
            let metadata = json!({
                "name": release.name,
                "namespace": release.namespace,
                "version": release.version,
                "status": release.info.as_ref().and_then(|i| i.status.clone()),
                "chart": meta.and_then(|m| m.name.clone()),
                "chartVersion": meta.and_then(|m| m.version.clone()),
                "appVersion": meta.and_then(|m| m.app_version.clone()),
            });
            if opts.output.as_deref() == Some("json") {
                println!("{}", serde_json::to_string_pretty(&metadata)?);
            } else {
                print!("{}", crate::yaml::to_string(&metadata)?);
            }
        }
        "all" => {
            print!("{}", crate::yaml::to_string(&release)?);
        }
        _ => bail!("error: helm get manifest|values|notes|hooks|metadata|all RELEASE"),
    }
    Ok(())
}

/// Append a chart directory to a tar archive without following
/// symlinks. `tar::Builder::append_dir_all` follows symlinks by
/// default: a chart containing `linked.txt -> ~/.ssh/id_rsa` (or
/// a symlinked directory, or a symlink cycle) would package the
/// target's contents (or loop until the disk fills), and `.git/`
/// would be included wholesale. Skip symlinks, special files,
/// `.git`, and everything `.helmignore` (plus upstream defaults)
/// excludes; cap entry count and total size; and never include
/// the archive being written when the destination is inside the
/// chart.
pub(crate) fn append_chart_dir<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    chart_name: &str,
    src: &std::path::Path,
    exclude: Option<&std::path::Path>,
) -> Result<()> {
    append_chart_dir_overrides(tar, chart_name, src, exclude, None, None)
}

pub(crate) fn append_chart_dir_overrides<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    chart_name: &str,
    src: &std::path::Path,
    exclude: Option<&std::path::Path>,
    version_override: Option<&str>,
    app_version_override: Option<&str>,
) -> Result<()> {
    let exclude = exclude.and_then(|p| std::fs::canonicalize(p).ok());
    let ignore = HelmIgnore::load(src)?;
    let collected = collect_chart_entries(src, &ignore)?;
    let included_files: Vec<&(String, std::path::PathBuf, bool)> = collected
        .iter()
        .filter(|(rel, path, is_dir)| {
            !is_dir
                && !ignore.is_ignored(rel, false)
                && exclude
                    .as_ref()
                    .is_none_or(|ex| std::fs::canonicalize(path).ok().as_ref() != Some(ex))
        })
        .collect();
    let mut total = 0u64;
    for (_, path, _) in &included_files {
        total = total.saturating_add(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
        if total > 512 * 1024 * 1024 {
            bail!("error: chart too large to package");
        }
    }
    tar.append_dir(chart_name, src)?;
    // Emit directories that are included themselves or hold an
    // included file (re-included under an excluded parent),
    // parents before children.
    let mut dirs: Vec<&(String, std::path::PathBuf, bool)> = collected
        .iter()
        .filter(|(rel, _, is_dir)| {
            *is_dir
                && (!ignore.is_ignored(rel, true)
                    || included_files
                        .iter()
                        .any(|(file_rel, _, _)| file_rel.starts_with(&format!("{rel}/"))))
        })
        .collect();
    dirs.sort_by(|a, b| {
        a.0.matches('/')
            .count()
            .cmp(&b.0.matches('/').count())
            .then(a.0.cmp(&b.0))
    });
    for (rel, path, _) in dirs {
        tar.append_dir(format!("{chart_name}/{rel}"), path)?;
    }
    let mut files = included_files;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel, path, _) in files {
        if rel == "Chart.yaml" && (version_override.is_some() || app_version_override.is_some()) {
            // package --version/--app-version rewrite Chart.yaml.
            let text = std::fs::read_to_string(path)?;
            let mut meta: Value = crate::yaml::from_str(&text)?;
            if let Some(version) = version_override {
                meta["version"] = json!(version);
            }
            if let Some(app_version) = app_version_override {
                meta["appVersion"] = json!(app_version);
            }
            let bytes = crate::yaml::to_string(&meta)?.into_bytes();
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("{chart_name}/{rel}"), bytes.as_slice())?;
            continue;
        }
        let mut file = std::fs::File::open(path)?;
        tar.append_file(format!("{chart_name}/{rel}"), &mut file)?;
    }
    Ok(())
}

fn collect_chart_entries(
    src: &std::path::Path,
    ignore: &HelmIgnore,
) -> Result<Vec<(String, std::path::PathBuf, bool)>> {
    let has_negation = ignore.has_negation();
    // Collect first, then emit: a negation can re-include a file
    // under an excluded directory, so exclusion is decided per
    // entry after the walk, not by pruning (pruning still applies
    // when no negation could re-include anything below).
    // (chart-relative path, filesystem path, is_dir)
    let mut collected: Vec<(String, std::path::PathBuf, bool)> = Vec::new();
    let mut entries = 0usize;
    // (directory to walk, chart-relative prefix)
    let mut stack: Vec<(std::path::PathBuf, String)> = vec![(src.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let mut children: Vec<_> = std::fs::read_dir(&dir)?.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            entries += 1;
            if entries > 100_000 {
                bail!("error: chart has too many files to package");
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let path = entry.path();
            if file_type.is_dir() {
                let ignored = ignore.is_ignored(&rel, true);
                collected.push((rel.clone(), path.clone(), true));
                if !ignored || has_negation {
                    stack.push((path, rel));
                }
            } else if file_type.is_file() {
                collected.push((rel, path, false));
            }
            // Special files (FIFO/device/socket) are skipped:
            // opening one could block or read unboundedly.
        }
    }
    Ok(collected)
}

pub(crate) async fn helm_cmd_package(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    _namespace: &str,
) -> Result<()> {
    let chart_path = args.first().cloned().unwrap_or_default();
    let (version_override, app_version_override, dependency_update) = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Package(a) => (
            a.version.clone(),
            a.app_version.clone(),
            a.dependency_update,
        ),
        _ => (None, None, false),
    };
    if dependency_update {
        let chart_dir = std::path::PathBuf::from(&chart_path);
        if !chart_dir.is_dir() {
            bail!("Error: --dependency-update requires a local chart directory");
        }
        let dep_opts = parse_dependency_opts(&[])?;
        let mut visited = std::collections::HashSet::new();
        dependency_update_inner(&chart_dir, false, 0, &mut visited, &dep_opts).await?;
    }
    let mut chart = helm_load_chart_ref(&chart_path, opts).await?;
    if let Some(version) = &version_override {
        chart.version = version.clone();
    }
    if let Some(app_version) = &app_version_override {
        chart.app_version = app_version.clone();
    }
    if !valid_name(&chart.name)
        || chart.version.is_empty()
        || chart.version.contains(['/', '\\'])
        || chart.version.contains("..")
    {
        bail!("error: invalid chart name or version");
    }
    let filename = format!("{}-{}.tgz", chart.name, chart.version);
    let out = match opts.typed.helm().destination() {
        Some(dir) => {
            std::fs::create_dir_all(&dir)?;
            format!("{}/{filename}", dir.trim_end_matches('/'))
        }
        None => filename,
    };
    let file = crate::fsutil::create_file_no_follow(std::path::Path::new(&out))?;
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    append_chart_dir_overrides(
        &mut tar,
        &chart.name,
        std::path::Path::new(&chart_path),
        Some(std::path::Path::new(&out)),
        version_override.as_deref(),
        app_version_override.as_deref(),
    )?;
    tar.finish()?;
    println!("Successfully packaged chart and saved it to: {out}");
    Ok(())
}

pub(crate) async fn helm_cmd_create(
    _opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    _namespace: &str,
) -> Result<()> {
    // `helm create sub/mychart` creates the chart at that path
    // with the basename as the chart name (#115).
    let raw = args.first().cloned().unwrap_or_default();
    let trimmed = raw.trim_end_matches('/');
    let path = std::path::Path::new(trimmed);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if trimmed.is_empty()
        || !valid_name(&name)
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("error: helm create NAME");
    }
    // Absolute paths: parent must exist; anchor writes there
    // with the chart name as the contained relative dir.
    let (base_owned, dir_owned);
    let (base, dir): (&std::path::Path, &str) = if path.is_absolute() {
        let parent = path.parent().unwrap_or(std::path::Path::new("/"));
        if !parent.is_dir() {
            bail!("error: helm create NAME");
        }
        base_owned = parent.to_path_buf();
        dir_owned = name.clone();
        (&base_owned, &dir_owned)
    } else {
        base_owned = std::path::PathBuf::from(".");
        dir_owned = trimmed.trim_prefix("./").to_string();
        (&base_owned, &dir_owned)
    };
    // A pre-planted symlink at ./<dir> (or a symlinked file
    // inside an existing directory) must not redirect these
    // writes outside the new chart directory.
    crate::fsutil::ensure_contained_dir(base, &format!("{dir}/templates/tests"))?;
    crate::fsutil::ensure_contained_dir(base, &format!("{dir}/charts"))?;
    crate::fsutil::write_contained(
        base,
        &format!("{dir}/Chart.yaml"),
        format!(
            "apiVersion: v2\nname: {name}\ndescription: A Helm chart for Kubernetes\ntype: application\nversion: 0.1.0\nappVersion: \"1.16.0\"\n"
        )
        .as_bytes(),
    )?;
    crate::fsutil::write_contained(base, &format!("{dir}/values.yaml"), b"replicaCount: 1\n")?;
    crate::fsutil::write_contained(
        base,
        &format!("{dir}/templates/configmap.yaml"),
        b"apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-config\ndata:\n  replicaCount: {{ .Values.replicaCount | quote }}\n",
    )?;
    crate::fsutil::write_contained(
        base,
        &format!("{dir}/templates/NOTES.txt"),
        b"Thank you for installing {{ .Chart.Name }}.\n",
    )?;
    crate::fsutil::write_contained(
        base,
        &format!("{dir}/.helmignore"),
        b".DS_Store\n.git/\n*.swp\n",
    )?;
    println!("Creating {dir}");
    Ok(())
}

pub(crate) async fn helm_cmd_pull(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    _namespace: &str,
) -> Result<()> {
    let chart_ref = args.first().cloned().unwrap_or_default();
    let chart = helm_load_chart_ref(&chart_ref, opts).await?;
    let untardir = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Pull(a) => a.untardir.clone(),
        _ => None,
    };
    let dest = untardir.clone().unwrap_or_else(|| {
        opts.typed
            .helm()
            .destination()
            .unwrap_or_else(|| ".".into())
    });
    // Chart name/version are chart-controlled; they become file
    // paths below, so validate like `helm package` does.
    if !valid_name(&chart.name)
        || chart.version.is_empty()
        || chart.version.contains(['/', '\\'])
        || chart.version.contains("..")
    {
        bail!("error: invalid chart name or version");
    }
    std::fs::create_dir_all(&dest)?;
    if opts.typed.helm().untar() || untardir.is_some() {
        // Extract the whole chart directory verbatim (crds/,
        // charts/, values.schema.json, .helmignore, README, and
        // every other file), not just Chart.yaml/values/templates
        // (#115: traefik lost all 26 CRDs). Chart-controlled paths
        // and pre-planted destination symlinks are refused by the
        // contained writes; source symlinks are not followed.
        let dest_path = std::path::Path::new(&dest);
        copy_chart_dir(dest_path, &chart.name, &chart.dir)?;
        println!("Untarred chart to {dest}");
    } else {
        let filename = format!("{}-{}.tgz", chart.name, chart.version);
        let out = format!("{}/{filename}", dest.trim_end_matches('/'));
        if let Some(bytes) = &chart.archive_bytes {
            // Verbatim archive: re-archiving changes SHA-256
            // and breaks `helm verify` provenance.
            let mut file = crate::fsutil::create_file_no_follow(std::path::Path::new(&out))?;
            use std::io::Write;
            file.write_all(bytes)?;
            println!("Downloaded chart to {out}");
            return Ok(());
        }
        let file = crate::fsutil::create_file_no_follow(std::path::Path::new(&out))?;
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        append_chart_dir(
            &mut tar,
            &chart.name,
            &chart.dir,
            Some(std::path::Path::new(&out)),
        )?;
        tar.finish()?;
        println!("Downloaded chart to {out}");
    }
    Ok(())
}

/// `helm push <chart.tgz> oci://host[/repo]` (#149).
pub(crate) async fn helm_cmd_push(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    let (chart_path, target) = match args {
        [chart, target] => (chart.clone(), target.clone()),
        _ => bail!("error: helm push CHART.tgz oci://HOST[/REPO]"),
    };
    if !target.starts_with("oci://") {
        bail!("Error: helm push target must be an oci:// reference: {target}");
    }
    let bytes =
        crate::fsutil::read_bytes_capped(std::path::Path::new(&chart_path), 512 * 1024 * 1024)
            .ok_or_else(|| anyhow::anyhow!("Error: cannot read chart archive {chart_path}"))?;
    let (insecure, ca, cert, key) = opts.typed.helm().chart_tls();
    let tls = tls_options_from(insecure, ca.as_deref(), cert.as_deref(), key.as_deref())?;
    let (reference, digest) = crate::helm::push_oci_chart(
        &bytes,
        &target,
        &crate::helm::OciOpts {
            plain_http: opts.typed.helm().oci_plain_http(),
            tls,
            ..Default::default()
        },
    )
    .await?;
    println!("Pushed: {reference}");
    println!("Digest: {digest}");
    Ok(())
}

/// Copy a chart directory tree into `dest/<chart_name>/`
/// verbatim (binary files included), skipping symlinks, special
/// files, and `.git`, with entry/size caps.
pub(crate) fn copy_chart_dir(
    dest: &std::path::Path,
    chart_name: &str,
    src: &std::path::Path,
) -> Result<()> {
    crate::fsutil::ensure_contained_dir(dest, chart_name)?;
    let mut entries = 0usize;
    let mut total = 0u64;
    let mut stack: Vec<(std::path::PathBuf, String)> = vec![(src.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let mut children: Vec<_> = std::fs::read_dir(&dir)?.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            entries += 1;
            if entries > 100_000 {
                bail!("error: chart has too many files to untar");
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let path = entry.path();
            if file_type.is_dir() {
                crate::fsutil::ensure_contained_dir(dest, &format!("{chart_name}/{rel}"))?;
                stack.push((path, rel));
            } else if file_type.is_file() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                total = total.saturating_add(size);
                if total > 512 * 1024 * 1024 {
                    bail!("error: chart too large to untar");
                }
                let bytes = std::fs::read(&path)?;
                crate::fsutil::write_contained(dest, &format!("{chart_name}/{rel}"), &bytes)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_untar_copy_preserves_whole_chart_tree() {
        // #115: pull --untar dropped crds/, charts/, schema,
        // .helmignore, README and binary files.
        let src = crate::fsutil::private_temp_dir("kube-oxide-pull-src").unwrap();
        let dest = crate::fsutil::private_temp_dir("kube-oxide-pull-dest").unwrap();
        let write = |rel: &str, bytes: &[u8]| {
            let path = src.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        write("Chart.yaml", b"name: app\n");
        write("templates/cm.yaml", b"kind: ConfigMap\n");
        write("crds/crd.yaml", b"kind: CustomResourceDefinition\n");
        write("charts/sub-1.0.0.tgz", &[0x1f, 0x8b, 0x00, 0xff]);
        write("values.schema.json", b"{}\n");
        write(".helmignore", b"*.key\n");
        write("README.md", b"# app\n");
        copy_chart_dir(dest.path(), "app", src.path()).unwrap();
        for rel in [
            "Chart.yaml",
            "templates/cm.yaml",
            "crds/crd.yaml",
            "values.schema.json",
            ".helmignore",
            "README.md",
        ] {
            assert!(dest.path().join("app").join(rel).is_file(), "{rel}");
        }
        assert_eq!(
            std::fs::read(dest.path().join("app/charts/sub-1.0.0.tgz")).unwrap(),
            vec![0x1f, 0x8b, 0x00, 0xff]
        );
    }
}
