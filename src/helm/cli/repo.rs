// SPDX-License-Identifier: Apache-2.0
//! helm repo/search, rollback, dirs (split from helm_cmd.rs, #87).

use super::*;

/// Repository URL safe to display: scheme, host, and path, with
/// any userinfo, query, or fragment stripped. Repo URLs are
/// commonly stored with embedded credentials
/// (`https://user:token@host/charts`); `helm repo list` output
/// ends up in terminal scrollback and CI logs.
pub(crate) fn display_repo_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "<url>".to_string();
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

pub(crate) use crate::fsutil::read_text_capped;

/// Helm dir resolution: `$HELM_<kind>_HOME` wins, else the XDG
/// base (or its `~` fallback) plus `helm`. `env_suffix` is the
/// extra component under an explicit env dir (cache only).
fn helm_dir(
    helm_env: &str,
    xdg_env: &str,
    home_fallback: &str,
    env_suffix: &str,
    xdg_suffix: &str,
) -> std::path::PathBuf {
    if let Ok(dir) = std::env::var(helm_env) {
        let dir = std::path::PathBuf::from(dir);
        return if env_suffix.is_empty() {
            dir
        } else {
            dir.join(env_suffix)
        };
    }
    // XDG bases must be absolute (spec); a relative XDG/HOME
    // would resolve inside the cwd, where a checkout can plant
    // repositories.yaml / index caches.
    let base = std::env::var(xdg_env)
        .map(std::path::PathBuf::from)
        .ok()
        .filter(|dir| dir.is_absolute())
        .or_else(|| crate::util::home_dir().map(|home| home.join(home_fallback)));
    match base {
        Some(base) => base.join(xdg_suffix),
        None => std::path::PathBuf::from("/nonexistent").join(xdg_suffix),
    }
}

pub(crate) fn helm_config_dir() -> std::path::PathBuf {
    helm_dir("HELM_CONFIG_HOME", "XDG_CONFIG_HOME", ".config", "", "helm")
}

/// `$HELM_CACHE_HOME` itself (parent of the repository cache
/// unless HELM_REPOSITORY_CACHE overrides that, #139).
pub(crate) fn helm_cache_home() -> std::path::PathBuf {
    helm_dir("HELM_CACHE_HOME", "XDG_CACHE_HOME", ".cache", "", "helm")
}

pub(crate) fn helm_cache_dir() -> std::path::PathBuf {
    helm_repository_cache_from(std::env::var("HELM_REPOSITORY_CACHE").ok().as_deref())
}

/// `HELM_REPOSITORY_CACHE` overrides the repository cache dir
/// directly (#139); otherwise it is `$HELM_CACHE_HOME/repository`.
fn helm_repository_cache_from(env: Option<&str>) -> std::path::PathBuf {
    match env.filter(|dir| !dir.is_empty()) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => helm_dir(
            "HELM_CACHE_HOME",
            "XDG_CACHE_HOME",
            ".cache",
            "repository",
            "helm/repository",
        ),
    }
}

/// `HELM_REPOSITORY_CONFIG` overrides the repositories.yaml
/// path directly (#139).
pub(crate) fn helm_repositories_file() -> std::path::PathBuf {
    helm_repositories_file_from(std::env::var("HELM_REPOSITORY_CONFIG").ok().as_deref())
}

fn helm_repositories_file_from(env: Option<&str>) -> std::path::PathBuf {
    match env.filter(|file| !file.is_empty()) {
        Some(file) => std::path::PathBuf::from(file),
        None => helm_config_dir().join("repositories.yaml"),
    }
}

pub(crate) fn helm_data_dir() -> std::path::PathBuf {
    helm_dir(
        "HELM_DATA_HOME",
        "XDG_DATA_HOME",
        ".local/share",
        "",
        "helm",
    )
}

/// Print list/search results as JSON or YAML per `-o`.
pub(crate) fn print_helm_items(opts: &GlobalOpts, items: Vec<Value>) -> Result<()> {
    if opts.output.as_deref() == Some("json") {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        print!("{}", crate::yaml::to_string(&Value::Array(items))?);
    }
    Ok(())
}

pub(crate) async fn cmd_helm_repo(opts: &GlobalOpts) -> Result<()> {
    let (sub, args) = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Repo(repo) => {
            (repo.subcommand().to_string(), repo.args().to_vec())
        }
        _ => unreachable!("dispatch"),
    };
    let file = helm_repositories_file();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut repos: crate::types::HelmRepositoriesFile = read_text_capped(&file, 16 * 1024 * 1024)
        .and_then(|t| crate::yaml::from_str(&t).ok())
        .unwrap_or_else(crate::types::HelmRepositoriesFile::fresh);
    if let Some(r) = helm_repo_a(opts, &sub, &args, &file, &mut repos).await {
        return r;
    }
    if let Some(r) = helm_repo_b(opts, &sub, &args, &file, &mut repos).await {
        return r;
    }
    if let Some(r) = helm_repo_c(opts, &sub, &args, &file, &mut repos).await {
        return r;
    }
    unreachable!("helm_repo dispatch")
}

async fn helm_repo_a(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    file: &std::path::Path,
    repos: &mut crate::types::HelmRepositoriesFile,
) -> Option<Result<()>> {
    if !matches!(sub, "add") {
        return None;
    }
    let result: Result<()> = async {
        match sub {
        "add" => {
            if args.len() < 2 {
                bail!("error: helm repo add NAME URL");
            }
            let (name, url) = (args[0].clone(), args[1].clone());
            if !valid_name(&name) {
                bail!("error: invalid repository name");
            }
            let existing_url = repos
                .repositories
                .iter()
                .find(|r| r.name.as_deref() == Some(&name))
                .and_then(|r| r.url.clone());
            if let Some(existing) = existing_url {
                if existing != url && !opts.typed.helm().force_update() {
                    bail!(
                        "Error: repository name ({name}) already exists, please specify a different name"
                    );
                }
                if existing == url {
                    println!("\"{name}\" already exists with the same configuration, skipping");
                    return Ok(());
                }
            }
            let (username, password, plain_http, ca_file, cert_file, key_file, insecure, pass_all) =
                match opts.typed.helm() {
                    crate::kubectl::typed::HelmCommand::Repo(
                        crate::kubectl::typed::HelmRepoCommand::Add(a),
                    ) => (
                        a.username.clone(),
                        a.password.clone(),
                        a.plain_http,
                        a.ca_file.clone(),
                        a.cert_file.clone(),
                        a.key_file.clone(),
                        a.insecure_skip_tls_verify,
                        a.pass_credentials_all,
                    ),
                    _ => (None, None, false, None, None, None, false, false),
                };
            let tls = tls_options_from(
                insecure,
                ca_file.as_deref(),
                cert_file.as_deref(),
                key_file.as_deref(),
            )?;
            if plain_http && !repo_url_allows_http(&url) {
                bail!("Error: --plain-http requires an http:// repository URL");
            }
            let auth = match (&username, &password) {
                (Some(u), Some(p)) => Some((u.clone(), p.clone())),
                (Some(u), None) => Some((u.clone(), String::new())),
                _ => None,
            };
            let cache = helm_cache_dir();
            std::fs::create_dir_all(&cache)?;
            let index = fetch_index_cached(
                Some(&cache.join(format!("{name}-index.yaml"))),
                &format!("{}/index.yaml", url.trim_end_matches('/')),
                auth.as_ref(),
                Some(&tls),
                pass_all,
            )
            .await?;
            let _: Value = crate::yaml::from_str(&index).map_err(|_| {
                anyhow::anyhow!(
                    "Error: looks like \"{}\" is not a valid chart repository",
                    crate::util::redact_url(&url)
                )
            })?;
            // repositories: null / {} in an existing file reads
            // as an empty list in the typed struct (#66).
            repos
                .repositories
                .retain(|r| r.name.as_deref() != Some(&name));
            let mut entry = crate::types::HelmRepository {
                name: Some(name.clone()),
                url: Some(url.clone()),
                ca_file: ca_file.clone(),
                cert_file: cert_file.clone(),
                key_file: key_file.clone(),
                insecure_skip_tls_verify: insecure,
                pass_credentials_all: pass_all,
                username: username.clone(),
                password: password.clone(),
                ..Default::default()
            };
            if plain_http {
                entry
                    .extra
                    .insert("plainHttp".into(), Value::Bool(true));
            }
            repos.repositories.push(entry);
            repos.generated = Some(crate::util::now_rfc3339());
            crate::fsutil::atomic_write_private(file, crate::yaml::to_string(&repos)?.as_bytes())?;
            println!("\"{name}\" has been added to your repositories");
            Ok(())
        }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn helm_repo_b(
    opts: &GlobalOpts,
    sub: &str,
    _args: &[String],
    _file: &std::path::Path,
    repos: &mut crate::types::HelmRepositoriesFile,
) -> Option<Result<()>> {
    if !matches!(sub, "list") {
        return None;
    }
    let result: Result<()> = async {
        match sub {
            "list" => {
                let rows: Vec<Vec<String>> = repos
                    .repositories
                    .iter()
                    .map(|r| {
                        vec![
                            r.name.clone().unwrap_or_default(),
                            display_repo_url(r.url.as_deref().unwrap_or_default()),
                        ]
                    })
                    .collect();
                if rows.is_empty() {
                    bail!("Error: no repositories to show");
                }
                if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
                    let items: Vec<Value> = rows
                        .iter()
                        .map(|row| json!({"name": row[0], "url": row[1]}))
                        .collect();
                    return print_helm_items(opts, items);
                }
                print_table(&["NAME".into(), "URL".into()], &rows, false);
                Ok(())
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn helm_repo_c(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    file: &std::path::Path,
    repos: &mut crate::types::HelmRepositoriesFile,
) -> Option<Result<()>> {
    let result = match sub {
        "update" => helm_repo_update(args, repos).await,
        "index" => helm_repo_index(opts, args),
        "remove" => helm_repo_remove(args, file, repos),
        _ => return None,
    };
    Some(result)
}

async fn helm_repo_update(
    args: &[String],
    repos: &crate::types::HelmRepositoriesFile,
) -> Result<()> {
    let cache = helm_cache_dir();
    std::fs::create_dir_all(&cache)?;
    println!("Hang tight while we grab the latest from your chart repositories...");
    {
        for repo in &repos.repositories {
            let name = repo.name.as_deref().unwrap_or("");
            if !args.is_empty() && !args.iter().any(|want| want == name) {
                continue;
            }
            let url = repo.url.as_deref().unwrap_or("");
            // Name comes from repositories.yaml (may be
            // crafted/shared): never let it traverse out
            // of the cache dir on write.
            if !valid_name(name) {
                println!("...Skipping repository with invalid name \"{name}\"");
                continue;
            }
            let auth = match (&repo.username, &repo.password) {
                (Some(u), Some(p)) => Some((u.clone(), p.clone())),
                (Some(u), None) => Some((u.clone(), String::new())),
                _ => None,
            };
            let tls = match repo_entry_tls(repo) {
                Ok(tls) => tls,
                Err(e) => {
                    println!(
                        "...Unable to get an update from the \"{name}\" chart repository:\n\t{e}"
                    );
                    continue;
                }
            };
            match fetch_index_cached(
                Some(&cache.join(format!("{name}-index.yaml"))),
                &format!("{}/index.yaml", url.trim_end_matches('/')),
                auth.as_ref(),
                Some(&tls),
                repo.pass_credentials_all,
            )
            .await
            {
                Ok(_) => {
                    println!("...Successfully got an update from the \"{name}\" chart repository");
                }
                Err(e) => println!(
                    "...Unable to get an update from the \"{name}\" chart repository:\n\t{e}"
                ),
            }
        }
    }
    println!("Update Complete. ⎈Happy Helming!⎈");
    Ok(())
}

fn helm_repo_index(opts: &GlobalOpts, args: &[String]) -> Result<()> {
    // helm repo index DIR [--url URL] [--merge FILE]
    let dir = args.first().cloned().unwrap_or_else(|| ".".into());
    let (url_base, merge) = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Repo(
            crate::kubectl::typed::HelmRepoCommand::Index(a),
        ) => (a.url.clone(), a.merge.clone()),
        _ => (None, None),
    };
    let mut entries: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    if let Some(merge_path) = &merge {
        let text = read_text_capped(std::path::Path::new(merge_path), 64 * 1024 * 1024)
            .ok_or_else(|| anyhow::anyhow!("Error: cannot read --merge {merge_path}"))?;
        let existing: Value = crate::yaml::from_str(&text)?;
        if let Some(map) = existing.get("entries").and_then(|v| v.as_object()) {
            for (name, versions) in map {
                if let Some(versions) = versions.as_array() {
                    entries.insert(name.clone(), versions.clone());
                }
            }
        }
    }
    let mut found = 0usize;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        let filename = entry.file_name().to_string_lossy().to_string();
        if !(filename.ends_with(".tgz") || filename.ends_with(".tar.gz")) {
            continue;
        }
        let bytes = match crate::fsutil::read_bytes_capped(&path, 512 * 1024 * 1024) {
            Some(bytes) => bytes,
            None => continue,
        };
        let chart = crate::helm::load_chart_bytes(&bytes)?;
        let digest = crate::util::sha256_hex(&bytes);
        let url = match &url_base {
            Some(base) => {
                format!("{}/{filename}", base.trim_end_matches('/'))
            }
            None => filename.clone(),
        };
        let mut item = json!({
            "apiVersion": "v2",
            "name": chart.name,
            "version": chart.version,
            "appVersion": chart.app_version,
            "description": chart.description,
            "digest": digest,
            "urls": [url],
            "created": crate::util::now_rfc3339(),
        });
        if item["appVersion"] == json!("") {
            item.as_object_mut().map(|m| m.remove("appVersion"));
        }
        entries
            .entry(chart.name.clone())
            .or_default()
            .retain(|v| v.get("version").and_then(|x| x.as_str()) != Some(chart.version.as_str()));
        entries.entry(chart.name.clone()).or_default().push(item);
        found += 1;
    }
    let index = json!({
        "apiVersion": "v1",
        "entries": entries,
        "generated": crate::util::now_rfc3339(),
    });
    let out = std::path::Path::new(&dir).join("index.yaml");
    crate::fsutil::atomic_write_private(&out, crate::yaml::to_string(&index)?.as_bytes())?;
    println!(
        "Indexed {found} chart(s) in {}",
        crate::ui::clean_text(&out.display().to_string())
    );
    Ok(())
}

fn helm_repo_remove(
    args: &[String],
    file: &std::path::Path,
    repos: &mut crate::types::HelmRepositoriesFile,
) -> Result<()> {
    for name in args {
        let exists = repos
            .repositories
            .iter()
            .any(|r| r.name.as_deref() == Some(name.as_str()));
        if !exists {
            bail!("Error: no repo named \"{name}\" found");
        }
    }
    repos.repositories.retain(|r| {
        !args
            .iter()
            .any(|name| r.name.as_deref() == Some(name.as_str()))
    });
    repos.generated = Some(crate::util::now_rfc3339());
    crate::fsutil::atomic_write_private(file, crate::yaml::to_string(&repos)?.as_bytes())?;
    for name in args {
        println!("\"{name}\" has been removed from your repositories");
    }
    Ok(())
}

/// Roll a release back to `target` revision (0 = previous),
/// running pre/post-rollback hooks unless `no_hooks`. Shared by
/// `helm-oxide rollback` and the k9s-oxide TUI (#83: no external
/// `helm` binary).
#[derive(Default)]
pub(crate) struct RollbackOpts {
    pub hook_timeout: u64,
    pub no_hooks: bool,
    pub dry_run: bool,
    pub wait: bool,
    pub force: bool,
}

pub(crate) async fn helm_rollback_release(
    client: &crate::client::KubeClient,
    namespace: &str,
    release_name: &str,
    target: u64,
    opts: RollbackOpts,
) -> Result<()> {
    let RollbackOpts {
        hook_timeout,
        no_hooks,
        dry_run,
        wait,
        force,
    } = opts;
    let releases = helm_releases(client, Some(namespace)).await?;
    let Some(latest) = helm_latest(&releases, release_name) else {
        bail!("Error: release: not found");
    };
    if helm_is_pending(latest.status()) {
        bail!("Error: another operation (install/upgrade/rollback) is in progress");
    }
    let revision = latest.version.unwrap_or(1);
    // Target 0 = previous deployed/superseded revision, not a
    // newer failed one (#148).
    let target = if target == 0 {
        releases
            .iter()
            .filter(|r| {
                r.name() == release_name
                    && r.version() < revision
                    && matches!(r.status(), "deployed" | "superseded")
            })
            .map(|r| r.version())
            .max()
            .unwrap_or(0)
    } else {
        target
    };
    let Some(mut rolled) = releases
        .iter()
        .find(|r| r.name() == release_name && r.version == Some(target))
        .cloned()
    else {
        bail!("Error: release: not found");
    };
    if dry_run {
        // Validate target manifest parses; mutate nothing.
        helm_apply_manifests(&[("manifest".into(), rolled.manifest().to_string())])?;
        println!("Rollback to {target} (dry run)");
        return Ok(());
    }
    // Record `pending-rollback` before hooks/apply (#148);
    // failure updates it to `failed`, success to `deployed`.
    rolled.version = Some(revision + 1);
    rolled.set_status("pending-rollback");
    rolled.set_info_description(format!("Rollback to {target} in progress"));
    rolled.set_last_deployed(crate::util::now_rfc3339());
    helm_create_release(client, &rolled).await?;
    let result = helm_rollback_apply(
        client,
        namespace,
        release_name,
        &latest,
        &rolled,
        RollbackOpts {
            hook_timeout,
            no_hooks,
            dry_run: false,
            wait,
            force,
        },
    )
    .await;
    if let Err(error) = result {
        rolled.set_status("failed");
        rolled.set_info_description(format!("rollback failed: {error}"));
        rolled.set_last_deployed(crate::util::now_rfc3339());
        let _ = helm_store_release(client, &rolled).await;
        return Err(error);
    }
    // Supersede the previously deployed revision (which may
    // not be `latest` when that revision failed).
    if let Some(mut prev) = helm_upgrade_baseline(&releases, release_name)
        && prev.status() == "deployed"
    {
        prev.set_status("superseded");
        let _ = helm_store_release(client, &prev).await;
    }
    rolled.set_status("deployed");
    rolled.set_info_description(format!("Rollback to {target}"));
    rolled.set_last_deployed(crate::util::now_rfc3339());
    helm_store_release(client, &rolled).await?;
    Ok(())
}

async fn helm_rollback_apply(
    client: &crate::client::KubeClient,
    namespace: &str,
    release_name: &str,
    latest: &crate::types::HelmRelease,
    rolled: &crate::types::HelmRelease,
    opts: RollbackOpts,
) -> Result<()> {
    let RollbackOpts {
        hook_timeout,
        no_hooks,
        wait,
        force,
        ..
    } = opts;
    // pre/post-rollback hooks from the target revision (#82).
    if !no_hooks {
        helm_run_stored_hooks(client, rolled, "pre-rollback", namespace, hook_timeout).await?;
    }
    let manifest = rolled.manifest().to_string();
    let current_objects = manifest_object_map(latest.manifest(), namespace)?;
    let mut rollback_objects = helm_apply_manifests(&[("manifest".into(), manifest.clone())])?;
    sort_apply_objects(&mut rollback_objects);
    for mut object in rollback_objects {
        let def = def_for_object(client, &object).await?;
        ensure_object_namespace(&mut object, def.namespaced, namespace);
        stamp_ownership(&mut object, release_name, namespace);
        let name = obj_name(&object).to_string();
        let obj_ns = object_namespace(&object, def.namespaced, namespace);
        match get_existing(client, &def, obj_ns.as_deref(), &name).await? {
            Some(_existing_obj) if force => {
                client.delete(&def.gvr, obj_ns.as_deref(), &name).await?;
                client
                    .create(&def.gvr, obj_ns.as_deref(), object.clone())
                    .await?;
            }
            Some(existing_obj) => {
                let original = current_objects.get(&object_key(&object, namespace));
                helm_patch_existing(
                    client,
                    &def,
                    obj_ns.as_deref(),
                    &name,
                    &object,
                    original,
                    &existing_obj,
                )
                .await?;
            }
            None => {
                client
                    .create(&def.gvr, obj_ns.as_deref(), object.clone())
                    .await?;
            }
        }
    }
    if wait {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(hook_timeout.max(1));
        loop {
            let mut ready = true;
            for object in helm_apply_manifests(&[("manifest".into(), manifest.clone())])? {
                if !hook_events(&object).is_empty() {
                    continue;
                }
                let def = def_for_object(client, &object).await?;
                let obj_ns = object_namespace(&object, def.namespaced, namespace);
                let live = client
                    .get(&def.gvr, obj_ns.as_deref(), obj_name(&object))
                    .await?;
                match resource_readiness(&live, false) {
                    Readiness::Ready => {}
                    Readiness::NotReady => ready = false,
                    Readiness::Failed(message) => bail!("Error: {message}"),
                }
            }
            if ready {
                break;
            }
            if std::time::Instant::now() > deadline {
                bail!("Error: timed out waiting for the condition");
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }
    let current_manifest = latest.manifest().to_string();
    helm_prune(
        client,
        &current_manifest,
        &[("manifest".into(), manifest.clone())],
        namespace,
        release_name,
    )
    .await?;
    if !no_hooks {
        helm_run_stored_hooks(client, rolled, "post-rollback", namespace, hook_timeout).await?;
    }
    Ok(())
}

/// Opt-in for chart repositories on private/loopback addresses
/// (internal ChartMuseum/Harbor, local dev repos). Default off:
/// repo index and chart downloads refuse hosts resolving to
/// internal addresses, so a public index (or a rebinding DNS
/// answer) cannot steer the download at LAN/loopback services.
/// The opt-in only covers the initial URL — redirects leaving
/// that origin stay private-DNS vetted in `http_client`.
pub(crate) const HELM_ALLOW_PRIVATE_REPOS_ENV: &str = "KUBE_OXIDE_HELM_ALLOW_PRIVATE_REPOS";

pub(crate) fn helm_allow_private_repos_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

pub(crate) fn helm_block_private_dns() -> bool {
    !helm_allow_private_repos_from(std::env::var(HELM_ALLOW_PRIVATE_REPOS_ENV).ok().as_deref())
}

/// Host part of a URL (no userinfo/port/brackets), lowercased.
pub(crate) fn helm_url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

pub(crate) fn helm_host_is_loopback(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host
            .split('.')
            .collect::<Vec<_>>()
            .first()
            .is_some_and(|first| *first == "127")
            && host.split('.').count() == 4
            && host.split('.').all(|part| part.parse::<u8>().is_ok())
}

/// Plain-http chart downloads are allowed only to loopback
/// (local dev repo, #20) or with the private-repo opt-in.
/// Public http chart URLs stay rejected; https is unaffected.
pub(crate) fn helm_http_url_allowed(url: &str) -> bool {
    repo_url_allows_http(url)
        && (helm_url_host(url).is_some_and(|host| helm_host_is_loopback(&host))
            || !helm_block_private_dns())
}

/// Private-DNS vetting for a download URL: the opt-in, or an
/// explicitly plain-http loopback URL (the local repo case),
/// exempts the initial URL. Https loopback/private stays
/// blocked by default; redirects leaving the origin are
/// still vetted inside `http_client`.
pub(crate) fn helm_block_private_dns_for(url: &str) -> bool {
    helm_block_private_dns() && !helm_http_url_allowed(url)
}

/// Append the opt-in hint when a download was refused for
/// resolving to an internal address, so a legitimate private
/// repo is one env var away instead of a mystery failure.
pub(crate) fn helm_private_dns_hint(error: &anyhow::Error) -> &'static str {
    if helm_block_private_dns() && error.to_string().contains("internal") {
        " (private/loopback chart repositories are blocked by default; \
         set KUBE_OXIDE_HELM_ALLOW_PRIVATE_REPOS=1 to allow them)"
    } else {
        ""
    }
}

/// Plain HTTP is allowed only for an explicitly `http://` repo
/// URL. Scheme names are case-insensitive, so `HTTPS://` must
/// not fall into the http-capable bucket and let a redirect
/// downgrade it; unknown schemes fail closed in the client.
pub(crate) fn repo_url_allows_http(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
}

// Used by tests; production paths pass credentials explicitly.
#[allow(dead_code)]
pub(crate) async fn fetch_text(url: &str) -> Result<String> {
    fetch_text_auth(url, None).await
}

/// `fetch_text` with optional Basic credentials (dependency
/// `--username/--password` or repositories.yaml creds).
/// `get_follow` strips Authorization on cross-origin redirects,
/// so credentials never follow to another host.
/// Build TLS options from repositories.yaml / flag file paths
/// (#149). Files are read+validated before any network I/O.
pub(crate) fn tls_options_from(
    insecure: bool,
    ca_file: Option<&str>,
    cert_file: Option<&str>,
    key_file: Option<&str>,
) -> Result<crate::http_client::TlsOptions> {
    let tls = crate::http_client::TlsOptions {
        insecure,
        ca_pem: ca_file.map(|f| read_tls_file("--ca-file", f)).transpose()?,
        cert_pem: cert_file
            .map(|f| read_tls_file("--cert-file", f))
            .transpose()?,
        key_pem: key_file
            .map(|f| read_tls_file("--key-file", f))
            .transpose()?,
    };
    crate::http_client::validate_tls_options(&tls)?;
    Ok(tls)
}

/// TLS options stored on a repositories.yaml entry (#149).
pub(crate) fn repo_entry_tls(
    entry: &crate::types::HelmRepository,
) -> Result<crate::http_client::TlsOptions> {
    tls_options_from(
        entry.insecure_skip_tls_verify,
        entry.ca_file.as_deref(),
        entry.cert_file.as_deref(),
        entry.key_file.as_deref(),
    )
}

pub(crate) async fn fetch_text_auth(url: &str, auth: Option<&(String, String)>) -> Result<String> {
    fetch_text_auth_tls(url, auth, None, false).await
}

/// `fetch_text_auth` with repository TLS options and
/// `pass_credentials_all` (#149).
pub(crate) async fn fetch_text_auth_tls(
    url: &str,
    auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
) -> Result<String> {
    let response = fetch_response_auth_tls(url, auth, tls, pass_credentials_all, &[]).await?;
    if response.status != 200 {
        bail!(
            "error: fetching {}: HTTP {}",
            crate::util::redact_url(url),
            response.status
        );
    }
    Ok(String::from_utf8_lossy_owned(response.body))
}

pub(crate) async fn fetch_response_auth_tls(
    url: &str,
    auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
    extra_headers: &[(&str, &str)],
) -> Result<crate::http_client::Response> {
    let authorization = auth.map(|(username, password)| {
        format!(
            "Basic {}",
            base64_encode(format!("{username}:{password}").as_bytes())
        )
    });
    let mut headers: Vec<(&str, &str)> = authorization
        .as_deref()
        .map(|value| vec![("Authorization", value)])
        .unwrap_or_default();
    headers.extend_from_slice(extra_headers);
    crate::http_client::get_follow_with_tls(
        url,
        &headers,
        &crate::http_client::Options {
            max_bytes: 64 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(30),
            allow_http: repo_url_allows_http(url),
            block_private_dns: helm_block_private_dns_for(url),
        },
        tls,
        pass_credentials_all,
    )
    .await
    .map_err(|e| {
        anyhow::anyhow!(
            "error: fetching {}: {e}{}",
            crate::util::redact_url(url),
            helm_private_dns_hint(&e)
        )
    })
}

/// Identity a cached index/validators belong to: URL plus a
/// hash of credentials and TLS identity, so validators are
/// never replayed under different credentials.
pub(crate) fn repo_fetch_identity(
    url: &str,
    auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
) -> String {
    let mut material = format!("{url}\0{pass_credentials_all}\0").into_bytes();
    if let Some((user, pass)) = auth {
        material.extend_from_slice(user.as_bytes());
        material.push(0);
        material.extend_from_slice(pass.as_bytes());
    }
    material.push(0);
    if let Some(tls) = tls {
        material.push(u8::from(tls.insecure));
        for part in [&tls.ca_pem, &tls.cert_pem, &tls.key_pem] {
            if let Some(bytes) = part {
                material.extend_from_slice(bytes);
            }
            material.push(0);
        }
    }
    crate::util::sha256_hex(&material)
}

fn validators_path(cache_path: &std::path::Path) -> std::path::PathBuf {
    cache_path.with_extension("yaml.validators.json")
}

/// A validator is replayed as a request header on the next
/// fetch, so only store/replay values that are safe header
/// values: bounded, visible ASCII (plus space/tab). A server
/// (or a planted validators file) returning control bytes
/// would otherwise poison the cache — every later fetch
/// fails header validation until the cache is deleted.
fn sane_validator(value: Option<String>) -> Option<String> {
    value.filter(|v| {
        !v.is_empty()
            && v.len() <= 1024
            && v.bytes().all(|b| b == b'\t' || (0x20..0x7f).contains(&b))
    })
}

/// Fetch a repo index with ETag/Last-Modified revalidation
/// against the on-disk cache: 304 reuses the cached index
/// instead of re-downloading megabytes per repo/dep. Writes
/// cache + validators on 200 when `cache_path` is given.
pub(crate) async fn fetch_index_cached(
    cache_path: Option<&std::path::Path>,
    url: &str,
    auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
) -> Result<String> {
    let identity = repo_fetch_identity(url, auth, tls, pass_credentials_all);
    let cached = cache_path.and_then(|path| read_text_capped(path, 64 * 1024 * 1024));
    let mut extra: Vec<(&str, &str)> = Vec::new();
    let mut etag = None;
    let mut last_modified = None;
    if cached.is_some()
        && let Some(path) = cache_path
        && let Some(text) = read_text_capped(&validators_path(path), 64 * 1024)
        && let Ok(v) = serde_json::from_str::<Value>(&text)
        && v.get("identity").and_then(Value::as_str) == Some(identity.as_str())
    {
        etag = sane_validator(v.get("etag").and_then(Value::as_str).map(str::to_string));
        last_modified = sane_validator(
            v.get("last_modified")
                .and_then(Value::as_str)
                .map(str::to_string),
        );
    }
    if let Some(etag) = &etag {
        extra.push(("If-None-Match", etag));
    }
    if let Some(lm) = &last_modified {
        extra.push(("If-Modified-Since", lm));
    }
    let sent_validators = !extra.is_empty();
    let response = fetch_response_auth_tls(url, auth, tls, pass_credentials_all, &extra).await?;
    if response.status == 304 {
        // Only a solicited 304 (validators sent, identity
        // matched) may resurrect the cache. An unsolicited
        // 304 — repo URL/credentials changed, or a hostile /
        // misconfigured server — must not pin the index that
        // happens to sit at this cache path.
        if sent_validators && let Some(cached) = cached {
            return Ok(cached);
        }
        bail!(
            "error: fetching {}: HTTP 304 without a cached index",
            crate::util::redact_url(url)
        );
    }
    if response.status != 200 {
        bail!(
            "error: fetching {}: HTTP {}",
            crate::util::redact_url(url),
            response.status
        );
    }
    let new_etag = sane_validator(response.header("etag"));
    let new_last_modified = sane_validator(response.header("last-modified"));
    let text = String::from_utf8_lossy_owned(response.body);
    if let Some(path) = cache_path {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = crate::fsutil::atomic_write_private(path, text.as_bytes());
        let validators = serde_json::json!({
            "identity": identity,
            "etag": new_etag,
            "last_modified": new_last_modified,
        });
        let _ = crate::fsutil::atomic_write_private(
            &validators_path(path),
            validators.to_string().as_bytes(),
        );
    }
    Ok(text)
}

/// Content-addressed chart archive cache: bytes are only ever
/// returned after sha256 verification against `digest`, and
/// only verified bytes are stored.
fn valid_sha256_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn chart_cache_get(cache_dir: &std::path::Path, digest: &str) -> Option<Vec<u8>> {
    // The digest becomes a path component; callers validate
    // it today, but the cache must not trust that (a future
    // caller passing an index-controlled string would get
    // path traversal out of the cache dir).
    if !valid_sha256_digest(digest) {
        return None;
    }
    let path = cache_dir.join(format!("charts/sha256-{}.tgz", digest.to_ascii_lowercase()));
    let bytes = crate::fsutil::read_bytes_capped(&path, 100 * 1024 * 1024)?;
    (crate::util::sha256_hex(&bytes) == digest.to_ascii_lowercase()).then_some(bytes)
}

pub(crate) fn chart_cache_put(cache_dir: &std::path::Path, digest: &str, bytes: &[u8]) {
    if !valid_sha256_digest(digest) || crate::util::sha256_hex(bytes) != digest.to_ascii_lowercase()
    {
        return;
    }
    let path = cache_dir.join(format!("charts/sha256-{}.tgz", digest.to_ascii_lowercase()));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::fsutil::atomic_write_private(&path, bytes);
}

/// `helm search repo <keyword>` matching (#139): the keyword
/// matches the full `<repo>/<chart>` name (so
/// `jetstack/cert-manager` and `jetstack/` find charts), and
/// substring search also matches descriptions. Regexp search
/// is case-sensitive against the full name.
fn search_repo_matches(
    repo: &str,
    chart: &str,
    descriptions: &[&str],
    keyword_lower: &str,
    regex: Option<&regex::Regex>,
) -> bool {
    let full_name = format!("{repo}/{chart}");
    if let Some(regex) = regex {
        return regex.is_match(&full_name);
    }
    keyword_lower.is_empty()
        || full_name.to_lowercase().contains(keyword_lower)
        || descriptions
            .iter()
            .any(|desc| desc.to_lowercase().contains(keyword_lower))
}

pub(crate) async fn cmd_helm_search(opts: &GlobalOpts) -> Result<()> {
    if opts.rest.get(1).map(|s| s.as_str()) == Some("hub") {
        let keyword = opts
            .typed
            .helm()
            .args()
            .first()
            .cloned()
            .unwrap_or_default();
        return helm_search_hub(opts, &keyword).await;
    }
    let raw_keyword = opts
        .typed
        .helm()
        .args()
        .first()
        .cloned()
        .unwrap_or_default();
    let (all_versions, version_filter, use_regexp, devel) = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::SearchRepo(a) => {
            (a.versions, a.version.clone(), a.regexp, a.devel)
        }
        _ => (false, None, false, false),
    };
    let rows = helm_search_repo_rows(
        &raw_keyword,
        all_versions,
        version_filter.as_deref(),
        use_regexp,
        devel,
    )?;
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "name": row[0], "chart_version": row[1],
                    "app_version": row[2], "description": row[3],
                })
            })
            .collect();
        return print_helm_items(opts, items);
    }
    if rows.is_empty() {
        println!("No results found");
        return Ok(());
    }
    print_table(
        &[
            "NAME".into(),
            "CHART VERSION".into(),
            "APP VERSION".into(),
            "DESCRIPTION".into(),
        ],
        &rows,
        false,
    );
    Ok(())
}

/// `helm search repo` rows from the cached indexes (CLI
/// prints them, MCP returns them in-process).
pub(crate) fn helm_search_repo_rows(
    raw_keyword: &str,
    all_versions: bool,
    version_filter: Option<&str>,
    use_regexp: bool,
    devel: bool,
) -> Result<Vec<Vec<String>>> {
    let keyword = raw_keyword.to_lowercase();
    // --regexp is case-sensitive: do not lowercase it (#139).
    let keyword_regex = if use_regexp && !raw_keyword.is_empty() {
        Some(
            crate::util::cached_regex(raw_keyword)
                .map_err(|e| anyhow::anyhow!("Error: invalid search regexp: {e}"))?,
        )
    } else {
        None
    };
    let cache = helm_cache_dir();
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&cache) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(repo) = name.strip_suffix("-index.yaml") else {
                continue;
            };
            let Some(text) = read_text_capped(&entry.path(), 64 * 1024 * 1024) else {
                continue;
            };
            let Ok(index) = crate::yaml::from_str::<crate::types::HelmIndex>(&text) else {
                continue;
            };
            for (chart, versions) in &index.entries {
                let descriptions: Vec<&str> = versions
                    .iter()
                    .filter_map(|entry| entry.description.as_deref())
                    .collect();
                let matches = search_repo_matches(
                    repo,
                    chart,
                    &descriptions,
                    &keyword,
                    keyword_regex.as_ref(),
                );
                if !matches {
                    continue;
                }
                let mut matched: Vec<Vec<String>> = versions
                    .iter()
                    .filter_map(|entry| {
                        let version = entry.version.clone().unwrap_or_default();
                        if !devel && version_filter.is_none() && version.contains('-') {
                            return None;
                        }
                        if let Some(want) = version_filter
                            && !crate::helm::semver_satisfies(want, &version)
                        {
                            return None;
                        }
                        Some(vec![
                            format!("{repo}/{chart}"),
                            version,
                            entry.app_version.clone().unwrap_or_default(),
                            entry.description.clone().unwrap_or_default(),
                        ])
                    })
                    .collect();
                matched.sort_by(|a, b| {
                    version_sort_key(&b[1])
                        .cmp(&version_sort_key(&a[1]))
                        .then(b[1].cmp(&a[1]))
                });
                if !all_versions && version_filter.is_none() {
                    matched.truncate(1);
                }
                rows.extend(matched);
            }
        }
    }
    rows.sort();
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[cfg(not(feature = "fips"))]
    async fn index_etag_revalidation_and_chart_digest_cache() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for response in [
                "HTTP/1.1 200 OK\r\nETag: \"abc\"\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                "HTTP/1.1 304 Not Modified\r\nETag: \"abc\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                // Unsolicited 304 under different credentials.
                "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ] {
                let (mut sock, _) = server.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).to_string());
                sock.write_all(response.as_bytes()).await.unwrap();
            }
            seen
        });
        let dir = std::env::temp_dir().join(format!("kube-oxide-etag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("r-index.yaml");
        let url = format!("http://127.0.0.1:{port}/index.yaml");
        assert_eq!(
            fetch_index_cached(Some(&cache), &url, None, None, false)
                .await
                .unwrap(),
            "hello"
        );
        assert_eq!(
            fetch_index_cached(Some(&cache), &url, None, None, false)
                .await
                .unwrap(),
            "hello"
        );
        // Different credentials = different identity: no
        // validators are sent, and the unsolicited 304 must
        // not resurrect the cached index.
        let other_auth = ("alice".to_string(), "secret".to_string());
        assert!(
            fetch_index_cached(Some(&cache), &url, Some(&other_auth), None, false)
                .await
                .is_err()
        );
        let seen = task.await.unwrap();
        assert!(
            seen[1]
                .to_ascii_lowercase()
                .contains("if-none-match: \"abc\""),
            "{}",
            seen[1]
        );
        assert!(
            !seen[2].to_ascii_lowercase().contains("if-none-match"),
            "{}",
            seen[2]
        );
        // Digest cache: verified bytes round-trip, corrupt miss.
        let digest = crate::util::sha256_hex(b"chart-bytes");
        chart_cache_put(&dir, &digest, b"chart-bytes");
        assert_eq!(chart_cache_get(&dir, &digest).unwrap(), b"chart-bytes");
        std::fs::write(dir.join(format!("charts/sha256-{digest}.tgz")), b"evil").unwrap();
        assert!(chart_cache_get(&dir, &digest).is_none());
        // A non-digest must never become a cache path.
        assert!(chart_cache_get(&dir, "../../etc/passwd").is_none());
        chart_cache_put(&dir, "../escape", b"chart-bytes");
        assert!(!dir.join("escape").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_139_search_and_repository_env() {
        // Full <repo>/<chart> substring matching.
        for keyword in ["jetstack/cert-manager", "jetstack/", "cert-manager", ""] {
            assert!(
                search_repo_matches("jetstack", "cert-manager", &[], keyword, None),
                "{keyword}"
            );
        }
        assert!(!search_repo_matches(
            "jetstack",
            "cert-manager",
            &[],
            "nginx",
            None
        ));
        // Description substring matching.
        assert!(search_repo_matches(
            "jetstack",
            "cert-manager",
            &["TLS certificates"],
            "tls",
            None
        ));
        // Case-sensitive regexp against the full name.
        let re = crate::util::cached_regex("^jetstack/cert-.*$").unwrap();
        assert!(search_repo_matches(
            "jetstack",
            "cert-manager",
            &[],
            "",
            Some(&re)
        ));
        let re = crate::util::cached_regex("^Jetstack/").unwrap();
        assert!(!search_repo_matches(
            "jetstack",
            "cert-manager",
            &[],
            "",
            Some(&re)
        ));
        // HELM_REPOSITORY_CONFIG / HELM_REPOSITORY_CACHE.
        assert_eq!(
            helm_repositories_file_from(Some("/tmp/r/repositories.yaml")),
            std::path::PathBuf::from("/tmp/r/repositories.yaml")
        );
        assert_eq!(
            helm_repository_cache_from(Some("/tmp/r/cache")),
            std::path::PathBuf::from("/tmp/r/cache")
        );
        assert!(helm_repositories_file_from(None).ends_with("repositories.yaml"));
        assert!(helm_repository_cache_from(Some("")).ends_with("repository"));
    }

    #[test]
    fn private_repo_opt_in_parsing() {
        for yes in ["1", "true", "TRUE", " yes "] {
            assert!(helm_allow_private_repos_from(Some(yes)), "{yes}");
        }
        for no in [None, Some(""), Some("0"), Some("false"), Some("off")] {
            assert!(!helm_allow_private_repos_from(no), "{no:?}");
        }
    }

    #[tokio::test]
    async fn repo_index_fetch_blocks_private_by_default() {
        if !helm_block_private_dns() {
            return; // developer opted in via env; nothing to assert
        }
        // Https loopback/private is refused before any
        // connection, with the opt-in hint. Plain-http
        // loopback is the local dev repo case (#20): it is
        // attempted (connection refused here), not blocked.
        for url in [
            "https://127.0.0.1:1/index.yaml",
            "https://localhost:1/index.yaml",
        ] {
            let err = fetch_text(url).await.unwrap_err().to_string();
            assert!(err.contains("internal"), "{url}: {err}");
            assert!(err.contains(HELM_ALLOW_PRIVATE_REPOS_ENV), "{url}: {err}");
        }
        // Plain-http loopback is attempted, not blocked as
        // internal (FIPS builds reject plain HTTP first, #112).
        #[cfg(not(feature = "fips"))]
        {
            let err = fetch_text("http://127.0.0.1:1/index.yaml")
                .await
                .unwrap_err()
                .to_string();
            assert!(!err.contains("internal"), "{err}");
        }
    }

    #[test]
    fn http_loopback_policy() {
        for url in [
            "http://127.0.0.1:8080/index.yaml",
            "http://127.5.0.9/charts/app.tgz",
            "http://localhost:8080/index.yaml",
            "http://dev.localhost/index.yaml",
            "http://[::1]:8080/index.yaml",
            "HTTP://LOCALHOST/index.yaml",
        ] {
            assert!(helm_http_url_allowed(url), "{url}");
            assert!(!helm_block_private_dns_for(url), "{url}");
        }
        if helm_block_private_dns() {
            for url in [
                "http://charts.example.com/app.tgz",
                "http://192.168.1.10/app.tgz",
                "http://10.0.0.5/app.tgz",
                "https://127.0.0.1/index.yaml",
                "https://localhost/index.yaml",
            ] {
                assert!(!helm_http_url_allowed(url), "{url}");
                assert!(helm_block_private_dns_for(url), "{url}");
            }
        }
        assert_eq!(
            helm_url_host("http://user:pass@127.0.0.1:8080/x").as_deref(),
            Some("127.0.0.1")
        );
    }

    #[tokio::test]
    #[cfg(not(feature = "fips"))]
    async fn http_loopback_repo_index_fetch_works() {
        // Local http repo (#20): index fetch over loopback
        // plain http succeeds without the private opt-in.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = "apiVersion: v1\nentries: {}\n";
            let _ = sock
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        });
        let text = fetch_text(&format!("http://{addr}/index.yaml"))
            .await
            .unwrap();
        assert!(text.contains("entries"), "{text}");
        server.await.unwrap();
    }

    #[test]
    fn repo_url_scheme_case_cannot_downgrade() {
        // Scheme names are case-insensitive: an `HTTPS://` repo
        // must not be treated as plain-HTTP-capable (its redirect
        // to http:// would then be followed).
        assert!(!repo_url_allows_http(
            "HTTPS://charts.example.com/index.yaml"
        ));
        assert!(!repo_url_allows_http(
            "Https://charts.example.com/index.yaml"
        ));
        assert!(repo_url_allows_http("http://charts.example.com/index.yaml"));
        assert!(repo_url_allows_http("HTTP://charts.example.com/index.yaml"));
        assert!(!repo_url_allows_http("ftp://charts.example.com/index.yaml"));
    }

    #[test]
    fn validators_must_be_safe_header_values() {
        assert_eq!(
            sane_validator(Some("\"abc\"".into())).as_deref(),
            Some("\"abc\"")
        );
        assert_eq!(sane_validator(Some("a\r\nInjected: x".into())), None);
        assert_eq!(sane_validator(Some("a\u{7f}b".into())), None);
        assert_eq!(sane_validator(Some("x".repeat(1025))), None);
        assert_eq!(sane_validator(Some(String::new())), None);
        assert_eq!(sane_validator(None), None);
    }

    #[test]
    fn display_repo_url_strips_credentials() {
        assert_eq!(
            display_repo_url("https://user:token@charts.example.com/stable?sig=abc#x"),
            "https://charts.example.com/stable"
        );
        assert_eq!(
            display_repo_url("https://charts.example.com/stable"),
            "https://charts.example.com/stable"
        );
    }

    #[cfg(not(feature = "fips"))]
    #[tokio::test]
    async fn cov_helm_repo_add_list_update_remove() {
        // Tiny index server.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                use std::io::{Read, Write};
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = "apiVersion: v1\nentries:\n  mychart:\n  - name: mychart\n    version: 0.1.0\n    urls: [mychart-0.1.0.tgz]\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/yaml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let root = crate::fsutil::private_temp_dir("helm-repo-cov").unwrap();
        let file = root.path().join("repositories.yaml");
        let mut repos = crate::types::HelmRepositoriesFile::fresh();
        let opts = crate::kubectl::parse_args_for(
            "helm",
            &[
                "repo".into(),
                "add".into(),
                "x".into(),
                "https://example.com".into(),
            ],
        )
        .unwrap();
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let url = format!("http://127.0.0.1:{port}/charts");
        helm_repo_a(&opts, "add", &args(&["local", &url]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        // Same again skips; different url without force errors.
        helm_repo_a(&opts, "add", &args(&["local", &url]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        assert!(
            helm_repo_a(
                &opts,
                "add",
                &args(&["local", "https://example.com"]),
                &file,
                &mut repos
            )
            .await
            .unwrap()
            .is_err()
        );
        helm_repo_b(&opts, "list", &args(&[]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        let mut json_opts = opts.clone();
        json_opts.output = Some("json".into());
        helm_repo_b(&json_opts, "list", &args(&[]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        helm_repo_c(&opts, "update", &args(&[]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        helm_repo_c(&opts, "update", &args(&["local"]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        // Index a local chart dir.
        let chart = root.path().join("mychart");
        std::fs::create_dir_all(&chart).unwrap();
        std::fs::write(
            chart.join("Chart.yaml"),
            "apiVersion: v2\nname: mychart\nversion: 0.1.0\n",
        )
        .unwrap();
        let _ = helm_repo_c(
            &opts,
            "index",
            &args(&[&root.path().display().to_string()]),
            &file,
            &mut repos,
        )
        .await;
        helm_repo_c(&opts, "remove", &args(&["local"]), &file, &mut repos)
            .await
            .unwrap()
            .unwrap();
        assert!(
            helm_repo_b(&opts, "list", &args(&[]), &file, &mut repos)
                .await
                .unwrap()
                .is_err()
        );
    }
}
