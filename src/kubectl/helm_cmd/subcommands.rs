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
        if opts.output.as_deref() == Some("json") {
            println!("{}", serde_json::to_string_pretty(&items)?);
        } else {
            print!("{}", crate::yaml::to_string(&Value::Array(items))?);
        }
        return Ok(());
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
        "manifest" => print!("{}", release.manifest()),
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
        "notes" => print!("{}", release.notes.as_deref().unwrap_or("")),
        "hooks" => {
            for hook in release.hooks() {
                println!(
                    "---\n# Source: {}",
                    clean_control(hook.path.as_deref().unwrap_or(""))
                );
                print!("{}", hook.manifest.as_deref().unwrap_or(""));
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

pub(crate) async fn helm_cmd_dependency(
    opts: &GlobalOpts,
    _sub: &str,
    args: &[String],
    _namespace: &str,
) -> Result<()> {
    let action = args.first().map(|s| s.as_str()).unwrap_or("list");
    let chart_path = args.get(1).cloned().unwrap_or_else(|| ".".into());
    let chart = helm_load_chart_ref(&chart_path, opts).await?;
    let deps = chart.meta().dependencies;
    match action {
        "list" => {
            let rows: Vec<Vec<String>> = deps
                .iter()
                .map(|dep| {
                    let name = dep.name.as_deref().unwrap_or("");
                    // Dependency names come from Chart.yaml; a
                    // name like ../../etc must not turn this into
                    // an existence check outside charts/.
                    let present = crate::fsutil::join_contained(&chart.dir.join("charts"), name)
                        .map(|p| p.exists())
                        .unwrap_or(false);
                    vec![
                        name.into(),
                        dep.version.clone().unwrap_or_default(),
                        dep.repository.clone().unwrap_or_default(),
                        if present {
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
            let mut missing = Vec::new();
            for dep in &deps {
                let name = dep.name.as_deref().unwrap_or("");
                let present = crate::fsutil::join_contained(&chart.dir.join("charts"), name)
                    .map(|p| p.exists())
                    .unwrap_or(false);
                if !present {
                    missing.push(name.to_string());
                }
            }
            if missing.is_empty() {
                println!("Saving 0 charts\nDeleting outdated charts");
                Ok(())
            } else {
                bail!(
                    "Error: dependencies missing in charts/: {} (remote dependency fetching not supported)",
                    missing.join(", ")
                )
            }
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
    let client = connect(opts).await?;
    let releases = helm_releases(&client, Some(&namespace)).await?;
    let Some(release) = helm_latest(&releases, &release_name) else {
        bail!("Error: release: not found");
    };
    let tests: Vec<&crate::types::HelmHook> = release
        .hooks()
        .iter()
        .filter(|hook| hook.events.iter().any(|e| e == "test"))
        .collect();
    if tests.is_empty() {
        println!("No tests found for release {release_name}");
        return Ok(());
    }
    for hook in tests {
        let manifest = hook.manifest.as_deref().unwrap_or("");
        for mut object in helm_apply_manifests(&[("test".into(), manifest.to_string())]) {
            let def = def_for_object(&client, &object).await?;
            ensure_object_namespace(&mut object, def.namespaced, &namespace);
            let name = obj_name(&object).to_string();
            let obj_ns = crate::types::KubeObject::parse(&object)
                .metadata
                .namespace
                .map(|s| s.to_string());
            let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
            client.create(&def.gvr, obj_ns.as_deref(), object).await?;
            println!("NAME: {name}\nSTATUS: created");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helm::{helmignore_ignored, parse_helmignore};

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
}
