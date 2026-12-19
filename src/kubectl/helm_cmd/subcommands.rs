// SPDX-License-Identifier: Apache-2.0
//! helm uninstall/list/history/status/get/package/create/pull/dependency/test (split from helm_cmd.rs, #87).

use super::*;

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_uninstall(
    opts: &GlobalOpts,
    sub: &str,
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

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_list(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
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

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_history(
    opts: &GlobalOpts,
    sub: &str,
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

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_status(
    opts: &GlobalOpts,
    sub: &str,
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

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_get(
    opts: &GlobalOpts,
    sub: &str,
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
                println!("---\n# Source: {}", hook.path.as_deref().unwrap_or(""));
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

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_package(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let chart_path = args.first().cloned().unwrap_or_default();
    let chart = helm_load_chart_ref(&chart_path, opts).await?;
    if !valid_name(&chart.name) || chart.version.contains('/') || chart.version.contains("..") {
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
    let file = std::fs::File::create(&out)?;
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.append_dir_all(&chart.name, &chart_path)?;
    tar.finish()?;
    println!("Successfully packaged chart and saved it to: {out}");
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_create(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let name = args.first().cloned().unwrap_or_default();
    if !valid_name(&name) {
        bail!("error: helm create NAME");
    }
    let dir = std::path::Path::new(&name);
    std::fs::create_dir_all(dir.join("templates/tests"))?;
    std::fs::create_dir_all(dir.join("charts"))?;
    std::fs::write(
        dir.join("Chart.yaml"),
        format!(
            "apiVersion: v2\nname: {name}\ndescription: A Helm chart for Kubernetes\ntype: application\nversion: 0.1.0\nappVersion: \"1.16.0\"\n"
        ),
    )?;
    std::fs::write(dir.join("values.yaml"), "replicaCount: 1\n")?;
    std::fs::write(
        dir.join("templates/configmap.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-config\ndata:\n  replicaCount: {{ .Values.replicaCount | quote }}\n",
    )?;
    std::fs::write(
        dir.join("templates/NOTES.txt"),
        "Thank you for installing {{ .Chart.Name }}.\n",
    )?;
    std::fs::write(dir.join(".helmignore"), ".DS_Store\n.git/\n*.swp\n")?;
    println!("Creating {name}");
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_pull(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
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
        let out = crate::fsutil::join_contained(std::path::Path::new(&dest), &chart.name)?;
        std::fs::create_dir_all(out.join("templates"))?;
        std::fs::write(out.join("Chart.yaml"), &chart.chart_yaml)?;
        std::fs::write(
            out.join("values.yaml"),
            crate::yaml::to_string(&chart.values).unwrap_or_default(),
        )?;
        for (path, content) in &chart.templates {
            let target = crate::fsutil::join_contained(&out, path)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(target, content)?;
        }
        println!("Untarred chart to {dest}");
    } else {
        let filename = format!("{}-{}.tgz", chart.name, chart.version);
        let out = format!("{}/{filename}", dest.trim_end_matches('/'));
        let file = std::fs::File::create(&out)?;
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        tar.append_dir_all(&chart.name, &chart.dir)?;
        tar.finish()?;
        println!("Downloaded chart to {out}");
    }
    Ok(())
}

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_dependency(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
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
                    let present = chart.dir.join("charts").join(name).exists();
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
                if !chart.dir.join("charts").join(name).exists() {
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

#[allow(unused_variables)]
pub(crate) async fn helm_cmd_test(
    opts: &GlobalOpts,
    sub: &str,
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
