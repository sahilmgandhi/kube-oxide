use super::*;

/// Rewrite the `name:` line of a Chart.yaml (alias installs).
pub(crate) fn rewrite_chart_name(chart_yaml: &str, name: &str) -> String {
    let mut done = false;
    chart_yaml
        .lines()
        .map(|line| {
            if !done && line.starts_with("name:") {
                done = true;
                format!("name: {name}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if chart_yaml.ends_with('\n') { "\n" } else { "" }
}

/// Save a downloaded dependency archive into `charts/`: as
/// `<name>-<version>.tgz` like Helm, or unpacked under the alias
/// (with Chart.yaml renamed) so values/condition keyed by the
/// alias resolve in the renderer.
pub(crate) fn save_dependency_archive(
    chart_dir: &std::path::Path,
    dep: &ResolvedDep,
    bytes: &[u8],
) -> Result<()> {
    // The archive must actually be the chart it claims to be.
    let chart = crate::helm::load_chart_bytes(bytes)?;
    if chart.name != dep.name {
        bail!(
            "Error: downloaded chart is {}, dependency expects {}",
            chart.name,
            dep.name
        );
    }
    if chart.version.trim_start_matches('v') != dep.version.trim_start_matches('v') {
        bail!(
            "Error: downloaded chart {} is version {}, dependency resolved {}",
            dep.name,
            chart.version,
            dep.version
        );
    }
    let charts_dir = crate::fsutil::ensure_contained_dir(chart_dir, "charts")?;
    match &dep.alias {
        None => {
            if !valid_name(&dep.name)
                || dep.version.contains(['/', '\\'])
                || dep.version.contains("..")
            {
                bail!("Error: invalid dependency name or version");
            }
            let filename = format!("{}-{}.tgz", dep.name, dep.version);
            crate::fsutil::write_contained(&charts_dir, &filename, bytes)?;
            // An unpacked copy of the same chart would shadow /
            // duplicate the archive; Helm replaces it.
            let unpacked = charts_dir.join(&dep.name);
            if unpacked.is_dir()
                && !std::fs::symlink_metadata(&unpacked)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
            {
                std::fs::remove_dir_all(&unpacked)?;
            }
            Ok(())
        }
        Some(alias) => {
            if !valid_name(alias) {
                bail!("Error: invalid dependency alias: {alias}");
            }
            let staging = crate::fsutil::private_temp_dir("helm-dep")?;
            let root = extract_tarball_root(bytes, &staging.path().join("extract"), "Chart.yaml")?;
            let chart_yaml = std::fs::read_to_string(root.join("Chart.yaml"))?;
            std::fs::write(
                root.join("Chart.yaml"),
                rewrite_chart_name(&chart_yaml, alias),
            )?;
            let dest = crate::fsutil::join_contained(&charts_dir, alias)?;
            if std::fs::symlink_metadata(&dest).is_ok() {
                if dest.is_dir()
                    && !std::fs::symlink_metadata(&dest)
                        .map(|m| m.file_type().is_symlink())
                        .unwrap_or(false)
                {
                    std::fs::remove_dir_all(&dest)?;
                } else {
                    std::fs::remove_file(&dest)?;
                }
            }
            copy_dir_tree(&root, &dest, false)
        }
    }
}

/// Fetch/copy one dependency into `chart_dir/charts/`.
pub(crate) async fn fetch_dependency(
    chart_dir: &std::path::Path,
    dep: &crate::types::ChartDependency,
    exact: Option<&str>,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    dep_opts: &DepOpts,
) -> Result<ResolvedDep> {
    let name = dep.name.clone().unwrap_or_default();
    if !valid_name(&name) {
        bail!("Error: invalid dependency name: {name}");
    }
    // The alias becomes a directory under charts/ (and is
    // remove_dir_all'd on replace): it must be one safe
    // component, not a nested path through a planted symlink.
    if let Some(alias) = &dep.alias
        && !valid_name(alias)
    {
        bail!("Error: invalid dependency alias: {alias}");
    }
    let constraint = dep.version.clone().unwrap_or_default();
    let repository = dep.repository.clone().unwrap_or_default();
    if repository.is_empty() {
        bail!("Error: dependency {name} has no repository");
    }
    // Local dependency: copy the chart directory (alias-renamed
    // when aliased), then update its own dependencies.
    if let Some(resolved) =
        fetch_dependency_local(chart_dir, dep, exact, depth, visited, dep_opts).await?
    {
        return Ok(resolved);
    }
    if let Some(resolved) = fetch_dependency_oci(
        chart_dir,
        dep,
        &name,
        &constraint,
        &repository,
        exact,
        dep_opts,
    )
    .await?
    {
        return Ok(resolved);
    }
    let mut repo = resolve_repo_url(&repository)?;
    // Flag credentials override repositories.yaml credentials.
    if let Some(auth) = dep_opts.flag_auth() {
        repo.auth = Some(auth);
    }
    println!(
        "Downloading {name} from repo {}",
        display_repository(&repository)
    );
    let (version, bytes) = download_repo_dependency(
        &repo,
        &name,
        &constraint,
        exact,
        dep_opts,
        &helm_cache_dir(),
    )
    .await?;
    let resolved = ResolvedDep {
        name,
        alias: dep.alias.clone(),
        version,
        repository,
    };
    save_dependency_archive(chart_dir, &resolved, &bytes)?;
    Ok(resolved)
}

async fn fetch_dependency_local(
    chart_dir: &std::path::Path,
    dep: &crate::types::ChartDependency,
    exact: Option<&str>,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    dep_opts: &DepOpts,
) -> Result<Option<ResolvedDep>> {
    // Same defaults the caller validated against.
    let name = dep.name.as_deref().unwrap_or_default();
    let constraint = dep.version.as_deref().unwrap_or_default();
    let repository = dep.repository.as_deref().unwrap_or_default();
    if let Some(local) = repository
        .strip_prefix("file://")
        .or_else(|| repository.strip_prefix("file:"))
    {
        let src = if std::path::Path::new(local).is_absolute() {
            std::path::PathBuf::from(local)
        } else {
            chart_dir.join(local)
        };
        let local_chart = crate::helm::load_chart(&src).map_err(|e| {
            anyhow::anyhow!("Error: local dependency {name} at {}: {e}", src.display())
        })?;
        if local_chart.name != name {
            bail!(
                "Error: local dependency at {} is {}, expected {name}",
                src.display(),
                local_chart.name
            );
        }
        if let Some(exact) = exact {
            if local_chart.version.trim_start_matches('v') != exact.trim_start_matches('v') {
                bail!(
                    "Error: local dependency {name} is version {}, Chart.lock wants {exact}",
                    local_chart.version
                );
            }
        } else if !constraint.is_empty()
            && constraint != "*"
            && !crate::helm::semver_satisfies(constraint, &local_chart.version)
        {
            bail!(
                "Error: local dependency {name} version {} does not satisfy {constraint}",
                local_chart.version
            );
        }
        let resolved = ResolvedDep {
            name: name.to_string(),
            alias: dep.alias.clone(),
            version: local_chart.version.clone(),
            repository: repository.to_string(),
        };
        let charts_dir = crate::fsutil::ensure_contained_dir(chart_dir, "charts")?;
        let dest = crate::fsutil::join_contained(&charts_dir, resolved.display_name())?;
        if std::fs::symlink_metadata(&dest).is_ok() {
            if dest.is_dir()
                && !std::fs::symlink_metadata(&dest)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
            {
                std::fs::remove_dir_all(&dest)?;
            } else {
                std::fs::remove_file(&dest)?;
            }
        }
        copy_dir_tree(&src, &dest, false)?;
        if let Some(alias) = &dep.alias {
            let chart_yaml = std::fs::read_to_string(dest.join("Chart.yaml"))?;
            std::fs::write(
                dest.join("Chart.yaml"),
                rewrite_chart_name(&chart_yaml, alias),
            )?;
        }
        if dep_opts.verify {
            println!(
                "Warning: --verify does not apply to local dependency {name}; \
                 skipping provenance check"
            );
        }
        // Nested local dependencies resolve relative to the copy.
        if depth < 5 && !local_chart.meta().dependencies.is_empty() {
            Box::pin(dependency_update_inner(
                &dest,
                false,
                depth + 1,
                visited,
                dep_opts,
            ))
            .await?;
        }
        return Ok(Some(resolved));
    }
    Ok(None)
}

async fn fetch_dependency_oci(
    chart_dir: &std::path::Path,
    dep: &crate::types::ChartDependency,
    name: &str,
    constraint: &str,
    repository: &str,
    exact: Option<&str>,
    dep_opts: &DepOpts,
) -> Result<Option<ResolvedDep>> {
    if let Some(oci_path) = repository.strip_prefix("oci://") {
        if dep_opts.verify {
            println!(
                "Warning: --verify does not apply to OCI dependency {name}; \
                 skipping provenance check"
            );
        }
        let chart_ref = format!("oci://{}/{name}", oci_path.trim_end_matches('/'));
        let version = match exact {
            Some(exact) => exact.to_string(),
            None if !constraint.is_empty()
                && !constraint.contains(['^', '~', '<', '>', '=', '*', 'x', ',', '|', ' ']) =>
            {
                constraint.to_string()
            }
            None => {
                let tags = crate::helm::list_oci_tags(
                    &chart_ref,
                    &crate::helm::OciOpts {
                        username: dep_opts.username.clone(),
                        password: dep_opts.password.clone(),
                        ..Default::default()
                    },
                )
                .await?;
                select_version(tags.iter().map(|t| t.as_str()), constraint, None).ok_or_else(
                    || anyhow::anyhow!("Error: no tag of {chart_ref} satisfies {constraint}"),
                )?
            }
        };
        println!(
            "Downloading {name} from repo {}",
            display_repository(repository)
        );
        let bytes = crate::helm::fetch_oci_chart_bytes(
            &chart_ref,
            &crate::helm::OciOpts {
                version: Some(version.clone()),
                username: dep_opts.username.clone(),
                password: dep_opts.password.clone(),
                ..Default::default()
            },
        )
        .await?;
        let resolved = ResolvedDep {
            name: name.to_string(),
            alias: dep.alias.clone(),
            version,
            repository: repository.to_string(),
        };
        save_dependency_archive(chart_dir, &resolved, &bytes)?;
        return Ok(Some(resolved));
    }
    Ok(None)
}

/// `dependency update` (resolve constraints, write Chart.lock)
/// and `dependency build` (exact Chart.lock versions; without a
/// lock it behaves as update, like Helm). Conditions/tags do not
/// affect fetching: Helm downloads every declared dependency.
pub(crate) async fn dependency_update_inner(
    chart_dir: &std::path::Path,
    build: bool,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    dep_opts: &DepOpts,
) -> Result<Vec<ResolvedDep>> {
    let canonical = std::fs::canonicalize(chart_dir).unwrap_or_else(|_| chart_dir.to_path_buf());
    if !visited.insert(canonical) {
        return Ok(Vec::new());
    }
    let chart = crate::helm::load_chart(chart_dir)?;
    let deps = chart.meta().dependencies;
    let previous = read_chart_lock(chart_dir);
    let previous_lock = previous.as_ref().map(|(deps, _)| deps.clone());
    let lock = if build { previous_lock.clone() } else { None };
    if build
        && let Some((_, Some(digest))) = &previous
        && *digest != chart_lock_digest(&deps)
    {
        bail!(
            "Error: Chart.lock is out of sync with Chart.yaml;              run helm dependency update"
        );
    }
    println!("Saving {} charts", deps.len());
    let mut resolved = Vec::new();
    for dep in &deps {
        let exact = match &lock {
            Some(lock) => {
                let entry = lock
                    .iter()
                    .find(|entry| {
                        entry.name == dep.name.as_deref().unwrap_or("")
                            && entry.alias == dep.alias
                            && entry.repository == dep.repository.as_deref().unwrap_or("")
                    })
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Error: Chart.lock is out of sync with Chart.yaml \
                             ({} missing); run helm dependency update",
                            dep_display_name(dep)
                        )
                    })?;
                let constraint = dep.version.as_deref().unwrap_or("");
                if !constraint.is_empty()
                    && constraint != "*"
                    && !crate::helm::semver_satisfies(constraint, &entry.version)
                {
                    bail!(
                        "Error: Chart.lock version {} for {} does not satisfy \
                         Chart.yaml constraint {constraint}; run helm dependency update",
                        entry.version,
                        dep_display_name(dep)
                    );
                }
                Some(entry.version.clone())
            }
            None => None,
        };
        resolved.push(
            fetch_dependency(chart_dir, dep, exact.as_deref(), depth, visited, dep_opts).await?,
        );
    }
    if !build || lock.is_none() {
        write_chart_lock(chart_dir, &deps, &resolved)?;
    }
    // Delete outdated archives from the previous lock that this
    // resolution replaced or dropped.
    println!("Deleting outdated charts");
    if let Some(previous) = &previous_lock {
        let charts_dir = chart_dir.join("charts");
        for old in previous {
            let still_current = resolved
                .iter()
                .any(|dep| dep.display_name() == old.display_name() && dep.version == old.version);
            if still_current {
                continue;
            }
            if let Some(archive) = outdated_archive_path(&charts_dir, old)
                && archive.is_file()
                && !std::fs::symlink_metadata(&archive)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
            {
                let _ = std::fs::remove_file(&archive);
            }
            // A dropped alias leaves its unpacked directory.
            if old.alias.is_some()
                && !resolved
                    .iter()
                    .any(|dep| dep.display_name() == old.display_name())
                && valid_name(old.display_name())
            {
                let dir = charts_dir.join(old.display_name());
                if dir.is_dir()
                    && !std::fs::symlink_metadata(&dir)
                        .map(|m| m.file_type().is_symlink())
                        .unwrap_or(false)
                {
                    let _ = std::fs::remove_dir_all(&dir);
                }
            }
        }
    }
    Ok(resolved)
}

pub(crate) fn dependency_present(
    chart_dir: &std::path::Path,
    dep: &crate::types::ChartDependency,
) -> bool {
    let display = dep_display_name(dep);
    let charts_dir = chart_dir.join("charts");
    // Unpacked dir (local/alias) or packaged <name>-<version>.tgz.
    // Names come from Chart.yaml; containment keeps a crafted
    // name from probing outside charts/.
    if crate::fsutil::join_contained(&charts_dir, display)
        .map(|p| p.is_dir())
        .unwrap_or(false)
    {
        return true;
    }
    if !valid_name(display) {
        return false;
    }
    std::fs::read_dir(&charts_dir)
        .map(|entries| {
            entries.flatten().any(|entry| {
                let file = entry.file_name().to_string_lossy().to_string();
                file.starts_with(&format!("{display}-"))
                    && (file.ends_with(".tgz") || file.ends_with(".tar.gz"))
            })
        })
        .unwrap_or(false)
}
