// SPDX-License-Identifier: Apache-2.0
//! helm uninstall/list/history/status/get/package/create/pull/dependency/test (split from helm_cmd.rs, #87).

use super::*;
use crate::helm::HelmIgnore;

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
            println!("release \"{release_name}\" uninstalled");
            return Ok(());
        }
        bail!("Error: uninstall: Release not loaded: {release_name}: release: not found");
    };
    let objects = helm_apply_manifests(&[("manifest".into(), latest.manifest().to_string())]);
    if opts.dry_run.is_some() {
        println!("release \"{release_name}\" uninstalled (dry run)");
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
    for object in objects.iter().rev() {
        if resource_policy_keep(object) {
            continue;
        }
        if let Ok(def) = def_for_object(&client, object).await {
            let name = obj_name(object);
            let obj_ns = object_namespace(object, def.namespaced, &release_namespace);
            let _ = client.delete(&def.gvr, obj_ns.as_deref(), name).await;
        }
    }
    if opts.typed.helm().keep_history() {
        let mut kept = latest.clone();
        kept.set_status("uninstalled");
        kept.set_info_description("Uninstallation complete".into());
        helm_store_release(&client, &kept).await?;
    } else {
        let def = resolve_def(&client, "secrets").await?;
        for release in releases.iter().filter(|r| r.name() == release_name) {
            let version = release.version.unwrap_or(1);
            let _ = client
                .delete(
                    &def.gvr,
                    Some(&release_namespace),
                    &format!("sh.helm.release.v1.{release_name}.v{version}"),
                )
                .await;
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
    println!("release \"{release_name}\" uninstalled");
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
    let mut names: Vec<String> = releases.iter().filter_map(|r| r.name.clone()).collect();
    names.sort();
    names.dedup();
    if opts.typed.helm().short() {
        for name in &names {
            println!("{name}");
        }
        return Ok(());
    }
    let mut rows = Vec::new();
    for name in names {
        if let Some(release) = helm_latest(&releases, &name) {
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
    let rows: Vec<Vec<String>> = releases
        .iter()
        .filter(|r| r.name() == release_name)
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
    let Some(release) = helm_latest(&releases, &release_name) else {
        bail!("Error: release: not found");
    };
    println!("NAME: {release_name}");
    println!("LAST DEPLOYED: {}", release.last_deployed());
    println!("NAMESPACE: {namespace}");
    println!("STATUS: {}", release.status());
    println!(
        "REVISION: {}",
        release.version.map(|v| v.to_string()).unwrap_or_default()
    );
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
    let Some(release) = helm_latest(&releases, &release_name) else {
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
            print!("{}", crate::yaml::to_string(&shown)?);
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
            print!("{}", crate::yaml::to_string(&metadata)?);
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
    let exclude = exclude.and_then(|p| std::fs::canonicalize(p).ok());
    let ignore = HelmIgnore::load(src)?;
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
        let mut file = std::fs::File::open(path)?;
        tar.append_file(format!("{chart_name}/{rel}"), &mut file)?;
    }
    Ok(())
}

pub(crate) async fn helm_cmd_package(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    _namespace: &str,
) -> Result<()> {
    let chart_path = args.first().cloned().unwrap_or_default();
    let chart = helm_load_chart_ref(&chart_path, opts).await?;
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
    append_chart_dir(
        &mut tar,
        &chart.name,
        std::path::Path::new(&chart_path),
        Some(std::path::Path::new(&out)),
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
    let name = args.first().cloned().unwrap_or_default();
    if !valid_name(&name) {
        bail!("error: helm create NAME");
    }
    // A pre-planted symlink at ./<name> (or a symlinked file
    // inside an existing directory) must not redirect these
    // writes outside the new chart directory.
    let base = std::path::Path::new(".");
    crate::fsutil::ensure_contained_dir(base, &format!("{name}/templates/tests"))?;
    crate::fsutil::ensure_contained_dir(base, &format!("{name}/charts"))?;
    crate::fsutil::write_contained(
        base,
        &format!("{name}/Chart.yaml"),
        format!(
            "apiVersion: v2\nname: {name}\ndescription: A Helm chart for Kubernetes\ntype: application\nversion: 0.1.0\nappVersion: \"1.16.0\"\n"
        )
        .as_bytes(),
    )?;
    crate::fsutil::write_contained(base, &format!("{name}/values.yaml"), b"replicaCount: 1\n")?;
    crate::fsutil::write_contained(
        base,
        &format!("{name}/templates/configmap.yaml"),
        b"apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-config\ndata:\n  replicaCount: {{ .Values.replicaCount | quote }}\n",
    )?;
    crate::fsutil::write_contained(
        base,
        &format!("{name}/templates/NOTES.txt"),
        b"Thank you for installing {{ .Chart.Name }}.\n",
    )?;
    crate::fsutil::write_contained(
        base,
        &format!("{name}/.helmignore"),
        b".DS_Store\n.git/\n*.swp\n",
    )?;
    println!("Creating {name}");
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
    let dest = opts
        .typed
        .helm()
        .destination()
        .unwrap_or_else(|| ".".into());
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
    if opts.typed.helm().untar() {
        // Template paths and the chart name are chart-controlled,
        // and the destination may contain pre-planted symlinks:
        // write contained, refusing symlinked components.
        let dest_path = std::path::Path::new(&dest);
        crate::fsutil::ensure_contained_dir(dest_path, &format!("{}/templates", chart.name))?;
        crate::fsutil::write_contained(
            dest_path,
            &format!("{}/Chart.yaml", chart.name),
            chart.chart_yaml.as_bytes(),
        )?;
        crate::fsutil::write_contained(
            dest_path,
            &format!("{}/values.yaml", chart.name),
            crate::yaml::to_string(&chart.values)
                .unwrap_or_default()
                .as_bytes(),
        )?;
        for (path, content) in &chart.templates {
            crate::fsutil::write_contained(
                dest_path,
                &format!("{}/{path}", chart.name),
                content.as_bytes(),
            )?;
        }
        println!("Untarred chart to {dest}");
    } else {
        let filename = format!("{}-{}.tgz", chart.name, chart.version);
        let out = format!("{}/{filename}", dest.trim_end_matches('/'));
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

/// One resolved dependency (Chart.lock entry shape).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedDep {
    pub name: String,
    pub alias: Option<String>,
    pub version: String,
    pub repository: String,
}

impl ResolvedDep {
    fn display_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

fn dep_display_name(dep: &crate::types::ChartDependency) -> &str {
    dep.alias
        .as_deref()
        .unwrap_or_else(|| dep.name.as_deref().unwrap_or(""))
}

/// `<name>-<version>.tgz` under `charts/` for a Chart.lock entry.
/// Lock entries are chart-controlled: a version like
/// `x/../../../victim` must not turn outdated-archive cleanup
/// into deleting a `.tgz` outside the chart.
fn outdated_archive_path(
    charts_dir: &std::path::Path,
    old: &ResolvedDep,
) -> Option<std::path::PathBuf> {
    if !valid_name(&old.name)
        || old.version.is_empty()
        || old.version.contains(['/', '\\'])
        || old.version.contains("..")
    {
        return None;
    }
    crate::fsutil::join_contained(charts_dir, &format!("{}-{}.tgz", old.name, old.version)).ok()
}

/// Repository string safe to print: URLs lose userinfo/path/
/// query (chart-controlled, may carry credentials); `@name` /
/// `alias:name` forms print as-is, terminal-cleaned.
fn display_repository(repository: &str) -> String {
    if repository.contains("://") {
        crate::util::redact_url(repository)
    } else {
        crate::ui::clean_text(repository)
    }
}

/// Semver precedence key (core, release-beats-prerelease,
/// prerelease text) for picking the highest satisfying version.
fn version_sort_key(version: &str) -> (u64, u64, u64, bool, String) {
    let (major, minor, patch, prerelease, _) = crate::helm::parse_semver_parts(version);
    (major, minor, patch, prerelease.is_empty(), prerelease)
}

/// Highest version satisfying `constraint`, or the exact version
/// when `exact` is set. Prereleases only match a constraint that
/// mentions one (Masterminds/Helm behavior for ranges).
pub(crate) fn select_version<'a>(
    versions: impl IntoIterator<Item = &'a str>,
    constraint: &str,
    exact: Option<&str>,
) -> Option<String> {
    let mut candidates: Vec<&str> = versions
        .into_iter()
        .filter(|version| {
            if let Some(exact) = exact {
                return version.trim_start_matches('v') == exact.trim_start_matches('v');
            }
            if constraint.is_empty() || constraint == "*" {
                // Latest stable; prereleases need an explicit ask.
                return !version.contains('-');
            }
            let (_, _, _, prerelease, _) = crate::helm::parse_semver_parts(version);
            if !prerelease.is_empty() && !constraint.contains('-') {
                return false;
            }
            crate::helm::semver_satisfies(constraint, version)
        })
        .collect();
    candidates.sort_by(|a, b| version_sort_key(a).cmp(&version_sort_key(b)).then(a.cmp(b)));
    candidates.pop().map(|v| v.to_string())
}

/// Helm's Chart.lock digest: sha256 of the Go-JSON-marshaled
/// declared dependencies (chart.Dependency field order,
/// omitempty), so a lock we write is accepted by real Helm and
/// vice versa.
fn chart_lock_digest(deps: &[crate::types::ChartDependency]) -> String {
    let go_json_string = |value: &str| {
        serde_json::to_string(value)
            .unwrap_or_default()
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    };
    let entries: Vec<String> = deps
        .iter()
        .map(|dep| {
            let mut fields = vec![format!(
                "\"name\":{}",
                go_json_string(dep.name.as_deref().unwrap_or(""))
            )];
            if let Some(version) = &dep.version {
                fields.push(format!("\"version\":{}", go_json_string(version)));
            }
            if let Some(repository) = &dep.repository {
                fields.push(format!("\"repository\":{}", go_json_string(repository)));
            }
            if let Some(condition) = &dep.condition {
                fields.push(format!("\"condition\":{}", go_json_string(condition)));
            }
            if !dep.tags.is_empty() {
                let tags: Vec<String> = dep.tags.iter().map(|t| go_json_string(t)).collect();
                fields.push(format!("\"tags\":[{}]", tags.join(",")));
            }
            if let Some(import_values) = &dep.import_values {
                fields.push(format!(
                    "\"import-values\":{}",
                    serde_json::to_string(import_values).unwrap_or_default()
                ));
            }
            if let Some(alias) = &dep.alias {
                fields.push(format!("\"alias\":{}", go_json_string(alias)));
            }
            format!("{{{}}}", fields.join(","))
        })
        .collect();
    format!(
        "sha256:{}",
        sha256_hex(format!("[{}]", entries.join(",")).as_bytes())
    )
}

fn read_chart_lock(chart_dir: &std::path::Path) -> Option<(Vec<ResolvedDep>, Option<String>)> {
    let text = read_text_capped(&chart_dir.join("Chart.lock"), 16 * 1024 * 1024)?;
    let value: Value = crate::yaml::from_str(&text).ok()?;
    let digest = value
        .get("digest")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let deps = value.get("dependencies")?.as_array()?;
    Some((
        deps.iter()
            .filter_map(|dep| {
                Some(ResolvedDep {
                    name: dep.get("name")?.as_str()?.to_string(),
                    alias: dep
                        .get("alias")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string()),
                    version: match dep.get("version")? {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    },
                    repository: dep
                        .get("repository")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
            })
            .collect(),
        digest,
    ))
}

fn write_chart_lock(
    chart_dir: &std::path::Path,
    declared: &[crate::types::ChartDependency],
    resolved: &[ResolvedDep],
) -> Result<()> {
    let dependencies: Vec<Value> = resolved
        .iter()
        .map(|dep| {
            let mut entry = json!({
                "name": dep.name,
                "repository": dep.repository,
                "version": dep.version,
            });
            if let Some(alias) = &dep.alias {
                entry["alias"] = json!(alias);
            }
            entry
        })
        .collect();
    let lock = json!({
        "dependencies": dependencies,
        "digest": chart_lock_digest(declared),
        "generated": crate::util::now_rfc3339(),
    });
    crate::fsutil::atomic_write_private(
        &chart_dir.join("Chart.lock"),
        crate::yaml::to_string(&lock)?.as_bytes(),
    )?;
    Ok(())
}

/// `dependency update/build` flags (upstream Helm v3):
/// repository credentials, index-cache refresh control, and
/// provenance verification.
#[derive(Debug, Clone, Default)]
pub(crate) struct DepOpts {
    pub username: Option<String>,
    pub password: Option<String>,
    pub skip_refresh: bool,
    pub verify: bool,
    pub keyring: Option<std::path::PathBuf>,
}

impl DepOpts {
    fn flag_auth(&self) -> Option<(String, String)> {
        match (&self.username, &self.password) {
            (Some(username), Some(password)) => Some((username.clone(), password.clone())),
            _ => None,
        }
    }
}

/// Parse dependency flags from raw argv; validates the
/// username/password pairing and keyring existence up front.
pub(crate) fn parse_dependency_opts(rest: &[String]) -> Result<DepOpts> {
    let username = rest_flag(rest, &["--username"]);
    let password = rest_flag(rest, &["--password"]);
    if username.is_some() != password.is_some() {
        bail!("Error: --username and --password must be given together");
    }
    let keyring = resolve_keyring(rest_flag(rest, &["--keyring"]).as_deref())?;
    Ok(DepOpts {
        username,
        password,
        skip_refresh: rest_bool_flag(rest, &["--skip-refresh"]),
        verify: rest_bool_flag(rest, &["--verify"]),
        keyring,
    })
}

/// Same scheme+authority? Credentials are only sent to the
/// repository origin itself, never to a chart URL on another
/// host (CDN mirrors in the index must not receive repo creds).
pub(crate) fn same_origin(a: &str, b: &str) -> bool {
    let origin = |url: &str| {
        url.split_once("://").map(|(scheme, rest)| {
            let authority = rest.split('/').next().unwrap_or("");
            let authority = authority
                .rsplit_once('@')
                .map(|(_, host)| host)
                .unwrap_or(authority);
            format!(
                "{}://{}",
                scheme.to_ascii_lowercase(),
                authority.to_ascii_lowercase()
            )
        })
    };
    origin(a).is_some() && origin(a) == origin(b)
}

async fn fetch_bytes_auth(url: &str, auth: Option<&(String, String)>) -> Result<Vec<u8>> {
    let allow_http = helm_http_url_allowed(url);
    if repo_url_allows_http(url) && !allow_http {
        bail!(
            "Error: chart URL must be https: {} (plain http is allowed only for \
             loopback repositories, or set {}=1 for a private http repository)",
            crate::util::redact_url(url),
            HELM_ALLOW_PRIVATE_REPOS_ENV
        );
    }
    let authorization = auth.map(|(username, password)| {
        format!(
            "Basic {}",
            base64_encode(format!("{username}:{password}").as_bytes())
        )
    });
    let headers: Vec<(&str, &str)> = authorization
        .as_deref()
        .map(|value| vec![("Authorization", value)])
        .unwrap_or_default();
    let response = crate::http_client::get_follow(
        url,
        &headers,
        &crate::http_client::Options {
            max_bytes: 100 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(120),
            allow_http,
            block_private_dns: helm_block_private_dns_for(url),
        },
    )
    .await
    .map_err(|e| {
        anyhow::anyhow!(
            "Error: downloading {} failed: {e}{}",
            crate::util::redact_url(url),
            helm_private_dns_hint(&e)
        )
    })?;
    if response.status != 200 {
        bail!(
            "Error: downloading {} failed (HTTP {})",
            crate::util::redact_url(url),
            response.status
        );
    }
    Ok(response.body)
}

/// A resolved dependency chart repository.
struct RepoSource {
    url: String,
    /// Stored credentials from repositories.yaml, if any.
    auth: Option<(String, String)>,
    /// Repo name for the index cache (`@name` form only).
    name: Option<String>,
}

/// Resolve a dependency repository: `@name` / `alias:name`
/// from repositories.yaml, or a direct http(s) URL.
fn resolve_repo_url(repository: &str) -> Result<RepoSource> {
    if let Some(name) = repository
        .strip_prefix('@')
        .or_else(|| repository.strip_prefix("alias:"))
    {
        let repos_text = read_text_capped(
            &helm_config_dir().join("repositories.yaml"),
            16 * 1024 * 1024,
        )
        .unwrap_or_default();
        let repos: crate::types::HelmRepositoriesFile =
            crate::yaml::from_str(&repos_text).unwrap_or_default();
        let repo = repos
            .repositories
            .iter()
            .find(|r| r.name.as_deref() == Some(name))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Error: repository \"{name}\" not found; run helm repo add {name} <url>"
                )
            })?;
        let url = repo.url.clone().ok_or_else(|| {
            anyhow::anyhow!("Error: repository \"{name}\" has no URL in repositories.yaml")
        })?;
        // `helm repo add --username/--password` stores creds in
        // repositories.yaml; honor them for dependency fetches.
        let stored = match (
            repo.extra.get("username").and_then(Value::as_str),
            repo.extra.get("password").and_then(Value::as_str),
        ) {
            (Some(username), Some(password)) => Some((username.to_string(), password.to_string())),
            _ => None,
        };
        return Ok(RepoSource {
            url,
            auth: stored,
            name: Some(name.to_string()),
        });
    }
    if repository.starts_with("https://") || repository.starts_with("http://") {
        return Ok(RepoSource {
            url: repository.trim_end_matches('/').to_string(),
            auth: None,
            name: None,
        });
    }
    bail!(
        "Error: unsupported dependency repository: {}",
        crate::ui::clean_text(repository)
    )
}

/// Download `name` from a chart repository index, selecting the
/// highest version satisfying the constraint (or the exact
/// lock version). The index digest is required and verified.
async fn download_repo_dependency(
    repo: &RepoSource,
    name: &str,
    constraint: &str,
    exact: Option<&str>,
    dep_opts: &DepOpts,
    cache_dir: &std::path::Path,
) -> Result<(String, Vec<u8>)> {
    let (repo_url, repo_name, auth) = (repo.url.as_str(), repo.name.as_deref(), repo.auth.as_ref());
    // Index cache (`<repo>-index.yaml`, shared with `repo
    // add/update`): refresh fetches and rewrites it;
    // --skip-refresh reads it without touching the network for
    // the index (fetching only when no cache exists yet, and
    // then without writing it).
    let cache_path = repo_name
        .filter(|repo_name| valid_name(repo_name))
        .map(|repo_name| cache_dir.join(format!("{repo_name}-index.yaml")));
    let cached = if dep_opts.skip_refresh {
        cache_path
            .as_ref()
            .and_then(|path| read_text_capped(path, 64 * 1024 * 1024))
    } else {
        None
    };
    let index_text = match cached {
        Some(index_text) => index_text,
        None => {
            let index_text = fetch_text_auth(
                &format!("{}/index.yaml", repo_url.trim_end_matches('/')),
                auth,
            )
            .await?;
            if !dep_opts.skip_refresh
                && let Some(path) = &cache_path
            {
                let _ = std::fs::create_dir_all(cache_dir);
                let _ = crate::fsutil::atomic_write_private(path, index_text.as_bytes());
            }
            index_text
        }
    };
    let index: crate::types::HelmIndex =
        crate::types::from_yaml_lenient(&index_text).map_err(|_| {
            anyhow::anyhow!(
                "Error: repository index at {} is invalid YAML",
                crate::util::redact_url(repo_url)
            )
        })?;
    let entries = index.entries.get(name).ok_or_else(|| {
        anyhow::anyhow!(
            "Error: chart {name} not found in repository {}",
            crate::util::redact_url(repo_url)
        )
    })?;
    let versions: Vec<&str> = entries
        .iter()
        .filter_map(|e| e.version.as_deref())
        .collect();
    let version = select_version(versions, constraint, exact).ok_or_else(|| {
        anyhow::anyhow!(
            "Error: no version of {name} satisfies {} in repository {}",
            exact.unwrap_or(constraint),
            crate::util::redact_url(repo_url)
        )
    })?;
    let entry = entries
        .iter()
        .find(|e| e.version.as_deref() == Some(version.as_str()))
        .unwrap();
    let url = entry
        .urls
        .first()
        .ok_or_else(|| anyhow::anyhow!("Error: chart {name}-{version} has no download URL"))?;
    if let Some(oci_ref) = url.strip_prefix("oci://") {
        if dep_opts.verify {
            println!(
                "Warning: --verify does not apply to OCI dependency {name}; \
                 skipping provenance check"
            );
        }
        let bytes = crate::helm::fetch_oci_chart_bytes(
            &format!("oci://{oci_ref}"),
            &crate::helm::OciOpts {
                version: Some(version.clone()),
                username: dep_opts.username.clone(),
                password: dep_opts.password.clone(),
                ..Default::default()
            },
        )
        .await?;
        return Ok((version, bytes));
    }
    let full_url = if url.starts_with("http://") || url.starts_with("https://") {
        url.clone()
    } else {
        format!(
            "{}/{}",
            repo_url.trim_end_matches('/'),
            url.trim_start_matches('/')
        )
    };
    // Fail closed before downloading (#63): an index entry
    // without a valid sha256 digest must not fetch or save an
    // unverified chart. No opt-in exists; the caller writes
    // charts/ only after this returns Ok.
    let digest = match entry.digest.as_deref() {
        Some(digest) if digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()) => {
            digest.to_ascii_lowercase()
        }
        Some(_) => bail!("Error: chart index entry for {name}-{version} has an invalid digest"),
        None => bail!(
            "Error: chart index entry for {name}-{version} has no sha256 digest; \
             refusing to save an unverified chart"
        ),
    };
    // Repo credentials only go to the repo origin itself.
    let chart_auth = auth.filter(|_| same_origin(repo_url, &full_url));
    let bytes = fetch_bytes_auth(&full_url, chart_auth).await?;
    if sha256_hex(&bytes) != digest {
        bail!("Error: chart digest verification failed for {name}-{version}");
    }
    if dep_opts.verify {
        // Provenance sits beside the archive: <chart>.tgz.prov.
        let prov_url = format!("{full_url}.prov");
        let prov_bytes = fetch_bytes_auth(&prov_url, chart_auth).await.map_err(|e| {
            anyhow::anyhow!("Error: --verify: fetching provenance for {name}-{version} failed: {e}")
        })?;
        if prov_bytes.len() > 16 * 1024 * 1024 {
            bail!("Error: --verify: provenance file for {name}-{version} too large");
        }
        let prov_text = String::from_utf8(prov_bytes).map_err(|_| {
            anyhow::anyhow!("Error: --verify: provenance for {name}-{version} is not UTF-8")
        })?;
        let file_name = format!("{name}-{version}.tgz");
        let (signer, _, _) = verify_prov_bytes(
            &bytes,
            &file_name,
            &prov_text,
            None,
            dep_opts.keyring.as_deref(),
        )?;
        println!(
            "Verified {name}-{version}{}",
            if signer.is_empty() {
                String::new()
            } else {
                format!(" (signed by {signer})")
            }
        );
    }
    Ok((version, bytes))
}

/// Rewrite the `name:` line of a Chart.yaml (alias installs).
fn rewrite_chart_name(chart_yaml: &str, name: &str) -> String {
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
fn save_dependency_archive(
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
async fn fetch_dependency(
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
            && !crate::helm::semver_satisfies(&constraint, &local_chart.version)
        {
            bail!(
                "Error: local dependency {name} version {} does not satisfy {constraint}",
                local_chart.version
            );
        }
        let resolved = ResolvedDep {
            name: name.clone(),
            alias: dep.alias.clone(),
            version: local_chart.version.clone(),
            repository: repository.clone(),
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
        return Ok(resolved);
    }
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
                constraint.clone()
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
                select_version(tags.iter().map(|t| t.as_str()), &constraint, None).ok_or_else(
                    || anyhow::anyhow!("Error: no tag of {chart_ref} satisfies {constraint}"),
                )?
            }
        };
        println!(
            "Downloading {name} from repo {}",
            display_repository(&repository)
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
            name,
            alias: dep.alias.clone(),
            version,
            repository,
        };
        save_dependency_archive(chart_dir, &resolved, &bytes)?;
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

/// `dependency update` (resolve constraints, write Chart.lock)
/// and `dependency build` (exact Chart.lock versions; without a
/// lock it behaves as update, like Helm). Conditions/tags do not
/// affect fetching: Helm downloads every declared dependency.
async fn dependency_update_inner(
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

fn dependency_present(chart_dir: &std::path::Path, dep: &crate::types::ChartDependency) -> bool {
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
        )]));
    }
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
        let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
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
            match client.pod_logs(ns, &name, None, 100_000, false, None).await {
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
        if should_delete {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helm::{helmignore_ignored, parse_helmignore};

    #[tokio::test]
    async fn dependency_missing_digest_fails_closed_before_download() {
        // Local http repo index without a digest: dependency
        // download must error and never fetch the chart (#63),
        // so no file can be saved.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_paths = paths.clone();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                server_paths.lock().unwrap().push(path.clone());
                let body = if path.ends_with("/index.yaml") {
                    "apiVersion: v1\nentries:\n  sub:\n    - name: sub\n      version: 1.0.0\n      urls: [sub-1.0.0.tgz]\n".to_string()
                } else {
                    "chart-bytes".to_string()
                };
                let _ = sock
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        let repo = RepoSource {
            url: format!("http://{addr}"),
            auth: None,
            name: None,
        };
        let dep_opts = DepOpts {
            username: None,
            password: None,
            skip_refresh: false,
            verify: false,
            keyring: None,
        };
        let err = download_repo_dependency(
            &repo,
            "sub",
            "1.0.0",
            None,
            &dep_opts,
            std::path::Path::new("/nonexistent-cache"),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("no sha256 digest"), "{err}");
        let seen = paths.lock().unwrap().clone();
        assert_eq!(seen, ["/index.yaml"], "chart must not be fetched");
        server.abort();
    }

    #[test]
    fn dependency_opts_and_origin_scoping() {
        let rest = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let opts = parse_dependency_opts(&rest(&[
            "dependency",
            "update",
            "--username",
            "alice",
            "--password=s3cret",
            "--skip-refresh",
            "--verify",
        ]))
        .unwrap();
        assert_eq!(opts.flag_auth(), Some(("alice".into(), "s3cret".into())));
        assert!(opts.skip_refresh && opts.verify);
        // Unpaired credentials and missing keyring fail fast.
        assert!(parse_dependency_opts(&rest(&["--username", "alice"])).is_err());
        assert!(parse_dependency_opts(&rest(&["--password", "x"])).is_err());
        assert!(parse_dependency_opts(&rest(&["--keyring", "/nope/pubring.gpg"])).is_err());
        assert!(
            !parse_dependency_opts(&rest(&["--skip-refresh=false"]))
                .unwrap()
                .skip_refresh
        );
        // Credentials stay on the repo origin.
        assert!(same_origin(
            "https://charts.example.com/repo",
            "https://charts.example.com/repo/chart-1.0.0.tgz"
        ));
        assert!(!same_origin(
            "https://charts.example.com/repo",
            "https://cdn.example.net/chart-1.0.0.tgz"
        ));
        assert!(!same_origin(
            "https://charts.example.com/repo",
            "http://charts.example.com/repo/chart.tgz"
        ));
        assert!(!same_origin(
            "https://charts.example.com:8443/repo",
            "https://charts.example.com/repo/chart.tgz"
        ));
        // Chart.lock cleanup paths stay inside charts/: a crafted
        // name/version cannot delete a .tgz outside the chart.
        let charts = std::path::Path::new("/chart/charts");
        let dep = |name: &str, version: &str| ResolvedDep {
            name: name.into(),
            alias: None,
            version: version.into(),
            repository: String::new(),
        };
        assert_eq!(
            outdated_archive_path(charts, &dep("web", "1.2.3")),
            Some(charts.join("web-1.2.3.tgz"))
        );
        for (name, version) in [
            ("a", "x/../../../victim"),
            ("../a", "1.0.0"),
            ("a/b", "1.0.0"),
            ("a", "..\\..\\victim"),
            ("a", ""),
        ] {
            assert_eq!(
                outdated_archive_path(charts, &dep(name, version)),
                None,
                "{name} {version}"
            );
        }
        assert_eq!(
            display_repository("https://user:pass@charts.example.com/repo?token=x"),
            "https://charts.example.com"
        );
        assert_eq!(display_repository("@stable"), "@stable");
    }

    #[test]
    fn helmignore_pattern_semantics() {
        let patterns = parse_helmignore(
            "*.key\nsecrets/\n/values-prod.yaml\ndocs/*.md\n**/*.pem\n!keep.key\nbuild/**\n# comment\n\n",
        );
        let ignored = |rel: &str, is_dir: bool| helmignore_ignored(&patterns, rel, is_dir);
        // Basename pattern at any depth, negation re-includes.
        assert!(ignored("tls.key", false));
        assert!(ignored("templates/tls.key", false));
        assert!(!ignored("keep.key", false));
        assert!(!ignored("templates/keep.key", false));
        // Directory pattern excludes contents at any depth.
        assert!(ignored("secrets", true));
        assert!(ignored("secrets/token.txt", false));
        assert!(ignored("sub/secrets/token.txt", false));
        assert!(!ignored("secrets.txt", false));
        // Anchored to chart root.
        assert!(ignored("values-prod.yaml", false));
        assert!(!ignored("sub/values-prod.yaml", false));
        // Interior slash anchors; * does not cross segments.
        assert!(ignored("docs/readme.md", false));
        assert!(!ignored("docs/deep/readme.md", false));
        assert!(!ignored("other/docs/readme.md", false));
        // ** crosses segments, including zero.
        assert!(ignored("cert.pem", false));
        assert!(ignored("a/b/cert.pem", false));
        assert!(ignored("build", true));
        assert!(ignored("build/out.bin", false));
        assert!(!ignored("Chart.yaml", false));
        // Character classes and ?.
        let class = parse_helmignore("values-[0-9].yaml\nfile?.txt\n");
        assert!(helmignore_ignored(&class, "values-3.yaml", false));
        assert!(!helmignore_ignored(&class, "values-x.yaml", false));
        assert!(helmignore_ignored(&class, "file1.txt", false));
        assert!(!helmignore_ignored(&class, "file12.txt", false));
    }

    #[test]
    fn append_chart_dir_honors_helmignore() {
        let root = crate::fsutil::private_temp_dir("kube-oxide-pkg").unwrap();
        let chart = root.path().join("chart");
        std::fs::create_dir_all(chart.join("templates")).unwrap();
        std::fs::create_dir_all(chart.join("secrets")).unwrap();
        std::fs::write(chart.join("Chart.yaml"), "name: chart\n").unwrap();
        std::fs::write(chart.join("templates/cm.yaml"), "kind: ConfigMap\n").unwrap();
        std::fs::write(chart.join(".helmignore"), "*.key\nsecrets/\n!keep.key\n").unwrap();
        std::fs::write(chart.join("tls.key"), "SECRETKEY\n").unwrap();
        std::fs::write(chart.join("keep.key"), "keep\n").unwrap();
        std::fs::write(chart.join("secrets/token.txt"), "SECRETTOKEN\n").unwrap();
        std::fs::write(chart.join(".DS_Store"), "junk\n").unwrap();
        let mut bytes = Vec::new();
        {
            let mut tar = tar::Builder::new(&mut bytes);
            append_chart_dir(&mut tar, "chart", &chart, None).unwrap();
            tar.finish().unwrap();
        }
        let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
        let mut names = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            names.push(entry.path().unwrap().to_string_lossy().to_string());
            let mut content = String::new();
            use std::io::Read;
            entry.read_to_string(&mut content).unwrap();
            assert!(!content.contains("SECRET"), "{names:?}");
        }
        assert!(names.iter().any(|n| n == "chart/Chart.yaml"), "{names:?}");
        assert!(names.iter().any(|n| n == "chart/keep.key"), "{names:?}");
        assert!(
            names.iter().all(|n| !n.contains("tls.key")
                && !n.contains("secrets")
                && !n.contains(".helmignore")
                && !n.contains(".DS_Store")),
            "{names:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn append_chart_dir_skips_symlinks_and_git() {
        let root = crate::fsutil::private_temp_dir("kube-oxide-pkg").unwrap();
        let chart = root.path().join("chart");
        std::fs::create_dir_all(chart.join("templates")).unwrap();
        std::fs::create_dir_all(chart.join(".git")).unwrap();
        std::fs::write(chart.join("Chart.yaml"), "name: chart\n").unwrap();
        std::fs::write(chart.join("templates/cm.yaml"), "kind: ConfigMap\n").unwrap();
        std::fs::write(chart.join(".git/config"), "GITSECRET\n").unwrap();
        let outside = root.path().join("secret.txt");
        std::fs::write(&outside, "SECRET-OUTSIDE\n").unwrap();
        std::os::unix::fs::symlink(&outside, chart.join("linked.txt")).unwrap();
        std::os::unix::fs::symlink(root.path(), chart.join("loop")).unwrap();
        let mut bytes = Vec::new();
        {
            let mut tar = tar::Builder::new(&mut bytes);
            append_chart_dir(&mut tar, "chart", &chart, None).unwrap();
            tar.finish().unwrap();
        }
        let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
        let mut names = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            names.push(entry.path().unwrap().to_string_lossy().to_string());
            let mut content = String::new();
            use std::io::Read;
            entry.read_to_string(&mut content).unwrap();
            assert!(!content.contains("SECRET"), "{names:?}");
        }
        assert!(names.iter().any(|n| n == "chart/Chart.yaml"), "{names:?}");
        assert!(
            names
                .iter()
                .all(|n| !n.contains(".git") && !n.contains("linked")),
            "{names:?}"
        );
    }

    #[test]
    fn dependency_version_selection() {
        let versions = ["1.0.0", "1.2.0", "1.9.9", "2.0.0", "2.1.0-beta.1"];
        assert_eq!(
            select_version(versions, "^1.0.0", None).as_deref(),
            Some("1.9.9")
        );
        assert_eq!(
            select_version(versions, "~1.2.0", None).as_deref(),
            Some("1.2.0")
        );
        assert_eq!(
            select_version(versions, "*", None).as_deref(),
            Some("2.0.0"),
            "prerelease excluded from *"
        );
        assert_eq!(
            select_version(versions, ">=2.1.0-beta.1", None).as_deref(),
            Some("2.1.0-beta.1")
        );
        assert_eq!(
            select_version(versions, "^1.0.0", Some("1.2.0")).as_deref(),
            Some("1.2.0"),
            "lock version wins over constraint resolution"
        );
        assert_eq!(select_version(versions, "^3.0.0", None), None);
        assert_eq!(
            select_version(["v1.0.0", "v1.1.0"], "^1.0.0", None).as_deref(),
            Some("v1.1.0")
        );
    }

    #[test]
    fn chart_lock_roundtrip_and_rewrite_name() {
        let root = crate::fsutil::private_temp_dir("kube-oxide-dep").unwrap();
        let resolved = vec![
            ResolvedDep {
                name: "sub".into(),
                alias: None,
                version: "1.2.0".into(),
                repository: "https://charts.example.com".into(),
            },
            ResolvedDep {
                name: "sub".into(),
                alias: Some("sub2".into()),
                version: "1.2.0".into(),
                repository: "@repo".into(),
            },
        ];
        let declared = vec![crate::types::ChartDependency {
            name: Some("sub".into()),
            version: Some("^1.0.0".into()),
            repository: Some("https://charts.example.com".into()),
            ..Default::default()
        }];
        write_chart_lock(root.path(), &declared, &resolved).unwrap();
        let (read, digest) = read_chart_lock(root.path()).unwrap();
        assert_eq!(
            digest.as_deref(),
            Some(chart_lock_digest(&declared).as_str())
        );
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].version, "1.2.0");
        assert_eq!(read[1].alias.as_deref(), Some("sub2"));
        assert_eq!(
            rewrite_chart_name("apiVersion: v2\nname: sub\nversion: 1.0.0\n", "sub2"),
            "apiVersion: v2\nname: sub2\nversion: 1.0.0\n"
        );
    }
}
