// SPDX-License-Identifier: Apache-2.0
//! Chart loading, prune/rollback, hook execution (split from helm_cmd.rs, #87).

use super::*;

pub(crate) async fn helm_load_chart_ref(
    chart_ref: &str,
    opts: &GlobalOpts,
) -> Result<crate::helm::Chart> {
    if chart_ref.starts_with("oci://") {
        let (insecure, ca, cert, key) = opts.typed.helm().chart_tls();
        let tls = tls_options_from(insecure, ca.as_deref(), cert.as_deref(), key.as_deref())?;
        return crate::helm::load_oci_chart(
            chart_ref,
            &crate::helm::OciOpts {
                version: opts.typed.helm().oci_version(),
                plain_http: opts.typed.helm().oci_plain_http(),
                username: opts.typed.helm().oci_username(),
                password: opts.typed.helm().oci_password(),
                devel: opts.typed.helm().oci_devel(),
                tls,
            },
        )
        .await;
    }
    let path = std::path::PathBuf::from(chart_ref);
    if tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return crate::helm::load_chart_async(path).await;
    }
    // repo/chart form: resolve from cached index, download tgz
    if let Some(chart) = helm_load_repo_chart(chart_ref, opts).await? {
        return Ok(chart);
    }
    crate::helm::load_chart_async(path).await
}

/// Stored repository entry from repositories.yaml: base URL
/// plus the credentials `helm repo add --username/--password`
/// saved (#117). Username without a password sends an empty
/// password, matching `repo add`/`repo update`.
fn stored_repo_entry(
    repos_text: &str,
    repo: &str,
) -> (
    String,
    Option<(String, String)>,
    Option<crate::types::HelmRepository>,
) {
    let repos: crate::types::HelmRepositoriesFile =
        crate::yaml::from_str(repos_text).unwrap_or_default();
    let Some(entry) = repos
        .repositories
        .iter()
        .find(|r| r.name.as_deref() == Some(repo))
    else {
        return (String::new(), None, None);
    };
    let auth = entry
        .username
        .as_ref()
        .map(|username| (username.clone(), entry.password.clone().unwrap_or_default()));
    (
        entry.url.clone().unwrap_or_default(),
        auth,
        Some(entry.clone()),
    )
}

/// Credentials for a repo chart download (#117): explicit
/// `--username/--password` flags win over stored repo
/// credentials, and neither is sent to a chart URL on another
/// origin than the repository (an index pointing at a CDN
/// mirror must not receive repo creds; `get_follow` also strips
/// Authorization on cross-origin redirects). Explicit flags
/// with no stored repository URL are for the chart URL itself.
fn repo_chart_auth(
    repo_url: &str,
    full_url: &str,
    flag_auth: Option<(String, String)>,
    stored_auth: Option<(String, String)>,
    pass_credentials_all: bool,
) -> Option<(String, String)> {
    let allowed = pass_credentials_all || repo_url.is_empty() || same_origin(repo_url, full_url);
    match flag_auth {
        Some(auth) if allowed => Some(auth),
        Some(_) => None,
        None => stored_auth.filter(|_| allowed && !repo_url.is_empty()),
    }
}

async fn helm_load_repo_chart(
    chart_ref: &str,
    opts: &GlobalOpts,
) -> Result<Option<crate::helm::Chart>> {
    if let Some((repo, chart_name)) = chart_ref.split_once('/')
        && valid_name(repo)
        && valid_name(chart_name)
    {
        let cache = helm_cache_dir();
        let index_text =
            read_text_capped(&cache.join(format!("{repo}-index.yaml")), 64 * 1024 * 1024)
                .ok_or_else(|| {
                    anyhow::anyhow!("Error: repo \"{repo}\" not found; run helm repo add/update")
                })?;
        let index: crate::types::HelmIndex = crate::types::from_yaml_lenient(&index_text)
            .map_err(|_| anyhow::anyhow!("Error: repo \"{repo}\" index is invalid YAML"))?;
        let want_version = opts.typed.helm().oci_version();
        let devel = opts.typed.helm().oci_devel();
        let versions = index
            .entries
            .get(chart_name)
            .ok_or_else(|| anyhow::anyhow!("Error: chart \"{chart_ref}\" not found"))?;
        // Highest version satisfying --version (exact or SemVer
        // constraint), prereleases only with --devel or an
        // explicit prerelease constraint (#149).
        let picked = select_version_devel(
            versions.iter().filter_map(|v| v.version.as_deref()),
            want_version.as_deref().unwrap_or("*"),
            None,
            devel,
        )
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Error: no version of {chart_ref} satisfies {}",
                want_version.as_deref().unwrap_or("*")
            )
        })?;
        let entry = versions
            .iter()
            .find(|v| v.version.as_deref() == Some(picked.as_str()))
            .ok_or_else(|| anyhow::anyhow!("Error: chart \"{chart_ref}\" not found"))?;
        let url = entry
            .urls
            .first()
            .map(String::as_str)
            .ok_or_else(|| anyhow::anyhow!("Error: chart has no download URL"))?;
        // Repository URL + stored credentials from
        // repositories.yaml (#117): needed for relative chart
        // URLs and for authenticating the download itself,
        // whether the index URL is relative or absolute.
        let repos_text =
            read_text_capped(&helm_repositories_file(), 16 * 1024 * 1024).unwrap_or_default();
        let (repo_url, stored_auth, stored_entry) = stored_repo_entry(&repos_text, repo);
        let full_url = if url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            || url
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        {
            url.to_string()
        } else {
            format!(
                "{}/{}",
                repo_url.trim_end_matches('/'),
                url.trim_start_matches('/')
            )
        };
        let flag_auth = opts.typed.helm().oci_username().map(|username| {
            (
                username,
                opts.typed.helm().oci_password().unwrap_or_default(),
            )
        });
        let pass_all = opts.typed.helm().pass_credentials_all()
            || stored_entry
                .as_ref()
                .is_some_and(|entry| entry.pass_credentials_all);
        let auth = repo_chart_auth(&repo_url, &full_url, flag_auth, stored_auth, pass_all);
        // Flag TLS files win over repositories.yaml (#149).
        let (flag_insecure, flag_ca, flag_cert, flag_key) = opts.typed.helm().chart_tls();
        let stored = stored_entry.as_ref();
        let tls = tls_options_from(
            flag_insecure || stored.is_some_and(|e| e.insecure_skip_tls_verify),
            flag_ca
                .as_deref()
                .or(stored.and_then(|e| e.ca_file.as_deref())),
            flag_cert
                .as_deref()
                .or(stored.and_then(|e| e.cert_file.as_deref())),
            flag_key
                .as_deref()
                .or(stored.and_then(|e| e.key_file.as_deref())),
        )?;
        let allow_http = helm_http_url_allowed(&full_url);
        if !full_url
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
            && !allow_http
        {
            bail!(
                "Error: chart URL must be https (plain http is allowed only for \
                 loopback repositories, or set {HELM_ALLOW_PRIVATE_REPOS_ENV}=1 \
                 for a private http repository): {}",
                crate::util::redact_url(&full_url)
            );
        }
        // Validate the digest shape before fetching: an index
        // entry without one must not trigger a request at all.
        let digest = entry
            .digest
            .as_deref()
            .filter(|d| d.len() == 64 && d.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Error: chart index entry for {chart_ref} has no valid sha256 digest"
                )
            })?
            .to_string();
        let bytes = helm_load_repo_download(
            chart_ref,
            &full_url,
            allow_http,
            &digest,
            auth.as_ref(),
            Some(&tls),
            pass_all,
            &helm_cache_dir(),
        )
        .await?;
        let (verify, keyring) = opts.typed.helm().chart_verify();
        if verify {
            // Provenance beside the archive (#149), same
            // auth/TLS/credential rules as the chart itself.
            let prov_url = format!("{full_url}.prov");
            let prov_bytes = fetch_bytes_auth_tls(&prov_url, auth.as_ref(), Some(&tls), pass_all)
                .await
                .map_err(|e| anyhow::anyhow!("Error: --verify: fetching provenance failed: {e}"))?;
            let prov_text = String::from_utf8(prov_bytes)
                .map_err(|_| anyhow::anyhow!("Error: --verify: provenance is not UTF-8"))?;
            let file_name = format!("{chart_name}-{picked}.tgz");
            let (signer, _, _) = verify_prov_bytes(
                &bytes,
                &file_name,
                &prov_text,
                None,
                keyring.as_deref().map(std::path::Path::new),
            )?;
            println!(
                "Verified {chart_name}-{picked}{}",
                if signer.is_empty() {
                    String::new()
                } else {
                    format!(" (signed by {signer})")
                }
            );
        }
        return Ok(Some(crate::helm::load_chart_bytes_async(bytes).await?));
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
async fn helm_load_repo_download(
    chart_ref: &str,
    full_url: &str,
    allow_http: bool,
    digest: &str,
    auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
    cache_dir: &std::path::Path,
) -> Result<Vec<u8>> {
    // In-process download (#83); digest verified below
    // before unpacking from the in-memory buffer. Stored repo
    // credentials (#117) go out as Basic auth; get_follow
    // strips Authorization on cross-origin redirects.
    if let Some(bytes) = chart_cache_get(cache_dir, digest) {
        return Ok(bytes);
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
    let response = crate::http_client::get_follow_with_tls(
        full_url,
        &headers,
        &crate::http_client::Options {
            max_bytes: 100 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(120),
            allow_http,
            // The chart URL comes from the repo index, which
            // is server-controlled: refuse private/loopback
            // targets (DNS rebinding / SSRF) unless the user
            // opted in to private repositories, or the URL
            // is plain-http loopback (local dev repo).
            block_private_dns: helm_block_private_dns_for(full_url),
        },
        tls,
        pass_credentials_all,
    )
    .await
    .map_err(|e| {
        anyhow::anyhow!(
            "Error: downloading chart {chart_ref} failed: {e}{}",
            helm_private_dns_hint(&e)
        )
    })?;
    if response.status != 200 {
        bail!(
            "Error: downloading chart {chart_ref} failed (HTTP {})",
            response.status
        );
    }
    let bytes = response.body;
    let actual = sha256_hex(&bytes);
    if actual != digest.to_lowercase() {
        bail!("Error: chart digest verification failed for {chart_ref}");
    }
    chart_cache_put(cache_dir, digest, &bytes);
    Ok(bytes)
}

pub(crate) fn context_namespace(opts: &GlobalOpts) -> Option<String> {
    let path = crate::util::kubeconfig_paths(opts.kubeconfig.as_deref())
        .into_iter()
        .next()
        .unwrap_or_default();
    let text = read_text_capped(std::path::Path::new(&path), 16 * 1024 * 1024)?;
    let config: crate::types::Kubeconfig = crate::yaml::from_str(&text).ok()?;
    let current = opts.context.clone().or(config.current_context)?;
    config
        .contexts
        .iter()
        .find(|c| c.name.as_deref() == Some(current.as_str()))?
        .context
        .as_ref()?
        .namespace
        .clone()
}

/// Update an existing object with a 3-way merge patch (#147)
/// instead of a full PUT: live-only fields (Service
/// clusterIP/nodePort, HPA replicas, webhook injections)
/// survive, and unchanged immutable fields are a no-op.
/// `original` is the previous release's manifest object, when
/// known. An empty patch sends nothing.
pub(crate) async fn helm_patch_existing(
    client: &crate::client::KubeClient,
    def: &crate::resource::ResourceDef,
    ns: Option<&str>,
    name: &str,
    object: &Value,
    original: Option<&Value>,
    live: &Value,
) -> Result<()> {
    let patch = helm_three_way_patch(original, object, live);
    if patch.as_object().is_some_and(|m| m.is_empty()) {
        return Ok(());
    }
    send_client_apply_patch(client, def, ns, name, live, &patch, "helm", false).await?;
    Ok(())
}

/// Previous-manifest objects by identity key, for 3-way patch
/// originals and newly-added-resource ownership checks (#147).
pub(crate) fn manifest_object_map(
    manifest: &str,
    namespace: &str,
) -> Result<std::collections::HashMap<String, Value>> {
    Ok(
        helm_apply_manifests(&[("manifest".into(), manifest.to_string())])?
            .into_iter()
            .filter(|object| hook_events(object).is_empty())
            .map(|object| (object_key(&object, namespace), object))
            .collect(),
    )
}

pub(crate) async fn helm_prune(
    client: &crate::client::KubeClient,
    old_manifest: &str,
    new_manifests: &[(String, String)],
    namespace: &str,
    release_name: &str,
) -> Result<()> {
    let key = |object: &Value| {
        let object = crate::types::KubeObject::parse(object);
        format!(
            "{}/{}/{}",
            object.kind.unwrap_or(""),
            object.metadata.namespace.unwrap_or(namespace),
            object.metadata.name.unwrap_or("")
        )
    };
    let new_keys: std::collections::HashSet<String> = helm_apply_manifests(new_manifests)?
        .iter()
        .map(&key)
        .collect();
    let mut objects = helm_apply_manifests(&[("manifest".into(), old_manifest.to_string())])?;
    sort_uninstall_objects(&mut objects);
    for object in objects {
        if new_keys.contains(&key(&object)) || resource_policy_keep(&object) {
            continue;
        }
        let def = def_for_object(client, &object).await?;
        let typed = crate::types::KubeObject::parse(&object);
        let name = typed.metadata.name.unwrap_or("");
        let obj_ns = typed.metadata.namespace.or(if def.namespaced {
            Some(namespace)
        } else {
            None
        });
        // Never prune an object another release/operator
        // owns now (#147).
        if let Some(live) = get_existing(client, &def, obj_ns, name).await?
            && verify_ownership(&live, release_name, namespace)
        {
            client.delete(&def.gvr, obj_ns, name).await?;
        }
    }
    Ok(())
}

/// Undo a failed `--atomic` install/upgrade. With no previous
/// revision (install), the objects created by this run are deleted.
/// With a previous revision (upgrade), its manifest is re-applied
/// to restore the prior state and created objects that were not in
/// it are deleted. Best effort: every step is attempted and the
/// first error is returned.
pub(crate) async fn helm_atomic_rollback(
    client: &crate::client::KubeClient,
    created: &[Value],
    previous: Option<&crate::types::HelmRelease>,
    current_manifest: &str,
    release_name: &str,
    namespace: &str,
) -> Result<()> {
    let current_objects = manifest_object_map(current_manifest, namespace)?;
    let previous_objects = previous
        .map(|prev| helm_apply_manifests(&[("manifest".into(), prev.manifest().to_string())]))
        .transpose()?;
    let mut first_error: Option<anyhow::Error> = None;
    if let Some(objects) = &previous_objects {
        for mut object in objects.iter().cloned() {
            if !hook_events(&object).is_empty() {
                continue;
            }
            let result = async {
                let def = def_for_object(client, &object).await?;
                ensure_object_namespace(&mut object, def.namespaced, namespace);
                stamp_ownership(&mut object, release_name, namespace);
                let name = obj_name(&object).to_string();
                let obj_ns = object_namespace(&object, def.namespaced, namespace);
                match get_existing(client, &def, obj_ns.as_deref(), &name).await? {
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
                        client.create(&def.gvr, obj_ns.as_deref(), object).await?;
                    }
                }
                Ok::<(), anyhow::Error>(())
            }
            .await;
            if let Err(error) = result
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
    }
    for object in rollback_deletions(created, previous_objects.as_deref(), namespace) {
        let result = async {
            let def = def_for_object(client, &object).await?;
            let name = obj_name(&object);
            let obj_ns = object_namespace(&object, def.namespaced, namespace);
            // Only delete what this release owns (#147); a
            // just-created object was stamped on create, but a
            // racing takeover must not be deleted.
            match get_existing(client, &def, obj_ns.as_deref(), name).await? {
                Some(live) if verify_ownership(&live, release_name, namespace) => {
                    client.delete(&def.gvr, obj_ns.as_deref(), name).await
                }
                _ => Ok(()),
            }
        }
        .await;
        if let Err(error) = result
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Wait for a hook Job/Pod to complete; other kinds succeed on create.
/// Returns Ok(true)=succeeded, Ok(false)=failed.
pub(crate) async fn helm_wait_hook(
    client: &crate::client::KubeClient,
    def: &crate::resource::ResourceDef,
    ns: Option<&str>,
    name: &str,
    kind: &str,
    timeout_secs: u64,
) -> Result<bool> {
    if kind != "Job" && kind != "Pod" {
        return Ok(true);
    }
    let deadline = std::time::Instant::now()
        .checked_add(std::time::Duration::from_secs(timeout_secs.max(1)))
        .unwrap_or_else(std::time::Instant::now);
    loop {
        let live = client.get(&def.gvr, ns, name).await?;
        let done = if kind == "Job" {
            job_hook_outcome(&live)
        } else {
            match crate::types::Pod::parse(&live).status.phase {
                Some("Succeeded") => Some(true),
                Some("Failed") => Some(false),
                _ => None,
            }
        };
        if let Some(ok) = done {
            return Ok(ok);
        }
        if std::time::Instant::now() > deadline {
            bail!("Error: timed out waiting for hook {kind}/{name}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Apply one hook object and wait for completion.
/// `before-hook-creation` (the default policy, #148) and
/// `hook-failed` deletions happen here; `hook-succeeded`
/// cleanup is returned to the caller, which deletes only
/// after the whole phase completes, in reverse order (#148).
/// CRD hooks are never deleted.
pub(crate) async fn helm_run_one_hook(
    client: &crate::client::KubeClient,
    mut object: Value,
    namespace: &str,
    timeout_secs: u64,
) -> Result<HookCleanup> {
    let def = def_for_object(client, &object).await?;
    ensure_object_namespace(&mut object, def.namespaced, namespace);
    let name = obj_name(&object).to_string();
    let kind = object_kind(&object).to_string();
    let obj_ns = object_namespace(&object, def.namespaced, namespace);
    let policies = hook_delete_policies(&object);
    if hook_delete_allowed(&kind) && policies.iter().any(|p| p == "before-hook-creation") {
        let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
        // wait briefly for deletion so recreate does not conflict
        for _ in 0..20 {
            if client
                .get(&def.gvr, obj_ns.as_deref(), &name)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    match get_existing(client, &def, obj_ns.as_deref(), &name).await? {
        Some(existing) => {
            // Jobs are immutable; delete+recreate existing hook jobs.
            if kind == "Job" {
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
                client
                    .create(&def.gvr, obj_ns.as_deref(), object.clone())
                    .await?;
            } else {
                helm_patch_existing(
                    client,
                    &def,
                    obj_ns.as_deref(),
                    &name,
                    &object,
                    None,
                    &existing,
                )
                .await?;
            }
        }
        None => {
            client
                .create(&def.gvr, obj_ns.as_deref(), object.clone())
                .await?;
        }
    }
    let succeeded =
        helm_wait_hook(client, &def, obj_ns.as_deref(), &name, &kind, timeout_secs).await?;
    if !succeeded {
        if hook_delete_allowed(&kind) && policies.iter().any(|p| p == "hook-failed") {
            let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
        }
        bail!("Error: hook {kind}/{name} failed");
    }
    Ok(HookCleanup {
        gvr: def.gvr.clone(),
        namespace: obj_ns,
        name,
        kind,
        policies,
    })
}

/// Delete a completed phase's `hook-succeeded` hooks in
/// reverse order (#148).
pub(crate) async fn helm_flush_hook_cleanups(
    client: &crate::client::KubeClient,
    cleanups: &mut Vec<HookCleanup>,
) {
    for cleanup in hook_succeeded_deletions(cleanups) {
        let _ = client
            .delete(&cleanup.gvr, cleanup.namespace.as_deref(), &cleanup.name)
            .await;
    }
    cleanups.clear();
}

/// Run stored hooks for an operation (e.g. pre-delete/post-delete).
pub(crate) async fn helm_run_stored_hooks(
    client: &crate::client::KubeClient,
    release: &crate::types::HelmRelease,
    operation: &str,
    namespace: &str,
    timeout_secs: u64,
) -> Result<()> {
    let mut objects = Vec::new();
    for hook in release.hooks() {
        if !hook.events.iter().any(|e| e == operation) {
            continue;
        }
        if let Some(manifest) = &hook.manifest {
            objects.extend(helm_apply_manifests(&[(
                "hook".into(),
                manifest.to_string(),
            )])?);
        }
    }
    sort_apply_objects(&mut objects);
    let mut cleanups = Vec::new();
    for object in objects {
        // manifest may contain multiple docs; only run matching hooks
        if hook_events(&object).iter().any(|e| e == operation) {
            cleanups.push(helm_run_one_hook(client, object, namespace, timeout_secs).await?);
        }
    }
    helm_flush_hook_cleanups(client, &mut cleanups).await;
    Ok(())
}

/// Wait for a CRD to become Established so discovery can serve it.
pub(crate) async fn helm_wait_crd_established(
    client: &crate::client::KubeClient,
    def: &crate::resource::ResourceDef,
    name: &str,
) -> Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Ok(live) = client.get(&def.gvr, None, name).await {
            let established = crate::types::CustomResourceDefinition::parse(&live)
                .status
                .established();
            if established {
                return Ok(());
            }
        }
        if std::time::Instant::now() > deadline {
            bail!("Error: timed out waiting for CRD {name} to become Established");
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_namespace_from_kubeconfig() {
        let dir = std::env::temp_dir().join(format!("helm-ctx-ns-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config");
        std::fs::write(
            &path,
            "apiVersion: v1\nkind: Config\ncurrent-context: prod\ncontexts:\n- name: prod\n  context: {cluster: c, user: u, namespace: team-a}\n- name: dev\n  context: {cluster: c, user: u}\n",
        )
        .unwrap();
        let mut opts = GlobalOpts {
            kubeconfig: Some(path.display().to_string()),
            ..Default::default()
        };
        assert_eq!(context_namespace(&opts).as_deref(), Some("team-a"));
        // Explicit context without a namespace: none.
        opts.context = Some("dev".into());
        assert_eq!(context_namespace(&opts), None);
        // Missing kubeconfig: none, not an error.
        opts.kubeconfig = Some(dir.join("missing").display().to_string());
        assert_eq!(context_namespace(&opts), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn stored_repo_credentials_used_for_chart_download() {
        // #117: repo add --username/--password stores creds in
        // repositories.yaml; pull/template/install chart
        // downloads must send them (same origin only).
        let text = "apiVersion: v1\nrepositories:\n- name: priv\n  url: https://charts.example.com/stable\n  username: alice\n  password: secret\n- name: useronly\n  url: https://charts.example.com/other\n  username: bob\n";
        let (url, auth, _) = stored_repo_entry(text, "priv");
        assert_eq!(url, "https://charts.example.com/stable");
        assert_eq!(auth, Some(("alice".into(), "secret".into())));
        // Same origin (relative URL resolved against repo, or
        // absolute same-origin URL): creds sent.
        assert_eq!(
            repo_chart_auth(
                &url,
                "https://charts.example.com/stable/app-1.tgz",
                None,
                auth.clone(),
                false
            ),
            auth
        );
        // Cross-origin chart URL (CDN mirror in the index):
        // stored creds must not leak there.
        assert_eq!(
            repo_chart_auth(
                &url,
                "https://cdn.example.net/app-1.tgz",
                None,
                auth.clone(),
                false
            ),
            None
        );
        // Explicit flags win over stored creds.
        let flag = Some(("carol".into(), "hunter2".into()));
        assert_eq!(
            repo_chart_auth(
                &url,
                "https://charts.example.com/app.tgz",
                flag.clone(),
                auth,
                false
            ),
            flag
        );
        // Username-only entry sends an empty password, like
        // repo add/update; unknown repo has no entry.
        let (_, auth, _) = stored_repo_entry(text, "useronly");
        assert_eq!(auth, Some(("bob".into(), String::new())));
        assert_eq!(stored_repo_entry(text, "missing").0, String::new());
    }

    #[tokio::test]
    #[cfg(not(feature = "fips"))]
    async fn repo_chart_download_sends_basic_auth() {
        // #117 exact shape: a 401 repo that accepts the stored
        // credentials; without them the download fails.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Minimal chart tgz the loader accepts.
        let chart_yaml = b"apiVersion: v2\nname: app\nversion: 1.0.0\n";
        let mut tar_bytes = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(chart_yaml.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, "app/Chart.yaml", &chart_yaml[..])
                .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let digest = sha256_hex(&tar_bytes);
        let expected = format!("Basic {}", base64_encode(b"alice:secret"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_seen = seen.clone();
        let served = tar_bytes.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let auth = request
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("authorization")
                                .then(|| value.trim().to_string())
                        })
                    })
                    .unwrap_or_default();
                server_seen.lock().unwrap().push(auth.clone());
                if auth == expected {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        served.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&served).await;
                } else {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                }
            }
        });
        let url = format!("http://{addr}/app-1.0.0.tgz");
        let cache_dir =
            std::env::temp_dir().join(format!("kube-oxide-chart-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache_dir);
        let err = helm_load_repo_download(
            "priv/app", &url, true, &digest, None, None, false, &cache_dir,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("401"), "{err}");
        let auth = ("alice".to_string(), "secret".to_string());
        let bytes = helm_load_repo_download(
            "priv/app",
            &url,
            true,
            &digest,
            Some(&auth),
            None,
            false,
            &cache_dir,
        )
        .await
        .unwrap();
        assert_eq!(bytes, tar_bytes);
        server.await.unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen[0], "");
        assert_eq!(seen[1], format!("Basic {}", base64_encode(b"alice:secret")));
        // Verified bytes now serve from the digest cache.
        let cached = helm_load_repo_download(
            "priv/app", &url, true, &digest, None, None, false, &cache_dir,
        )
        .await
        .unwrap();
        assert_eq!(cached, tar_bytes);
        let _ = std::fs::remove_dir_all(&cache_dir);
    }
    #[test]
    fn issue_149_repo_version_devel_and_pass_credentials() {
        // --version exact/constraint picks that version, not the
        // first index entry; prereleases need --devel.
        let versions = ["2.0.0-rc.1", "2.0.0", "1.5.0", "1.0.0"];
        assert_eq!(
            select_version_devel(versions, "1.0.0", None, false).as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            select_version_devel(versions, "^1.0.0", None, false).as_deref(),
            Some("1.5.0")
        );
        assert_eq!(
            select_version_devel(versions, "*", None, false).as_deref(),
            Some("2.0.0")
        );
        assert_eq!(
            select_version_devel(["2.0.0-rc.1", "1.0.0"], "*", None, false).as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            select_version_devel(["2.0.0-rc.1", "1.0.0"], "*", None, true).as_deref(),
            Some("2.0.0-rc.1")
        );
        assert_eq!(
            select_version_devel(versions, "2.0.0-rc.1", None, false).as_deref(),
            Some("2.0.0-rc.1")
        );
        // pass_credentials_all forwards stored creds cross-origin.
        let auth = Some(("alice".into(), "secret".into()));
        assert_eq!(
            repo_chart_auth(
                "https://charts.example.com",
                "https://cdn.example.net/app.tgz",
                None,
                auth.clone(),
                true
            ),
            auth
        );
        // repositories.yaml TLS fields parse and persist.
        let text = "apiVersion: v1\nrepositories:\n- name: corp\n  url: https://charts.corp.example\n  caFile: /etc/corp-ca.pem\n  certFile: /etc/cert.pem\n  keyFile: /etc/key.pem\n  insecure_skip_tls_verify: true\n  pass_credentials_all: true\n";
        let (_, _, entry) = stored_repo_entry(text, "corp");
        let entry = entry.unwrap();
        assert_eq!(entry.ca_file.as_deref(), Some("/etc/corp-ca.pem"));
        assert_eq!(entry.cert_file.as_deref(), Some("/etc/cert.pem"));
        assert_eq!(entry.key_file.as_deref(), Some("/etc/key.pem"));
        assert!(entry.insecure_skip_tls_verify);
        assert!(entry.pass_credentials_all);
        let round = crate::yaml::to_string(&entry).unwrap();
        assert!(round.contains("caFile: /etc/corp-ca.pem"), "{round}");
        assert!(round.contains("pass_credentials_all: true"), "{round}");
    }

    #[tokio::test]
    async fn cov2_hooks_atomic_and_prune() {
        let m = crate::coverage_tests::mock();
        let client = crate::client::KubeClient::from_url(&m.url, "default").unwrap();
        // ConfigMap hook: succeeds on create/patch, no waiting.
        let cm = serde_json::json!({"apiVersion":"v1","kind":"ConfigMap",
            "metadata":{"name":"hook-cm","namespace":"default",
                "annotations":{"helm.sh/hook":"pre-install","helm.sh/hook-delete-policy":"hook-succeeded"}},
            "data":{"k":"v"}});
        let mut cleanups = vec![helm_run_one_hook(&client, cm, "default", 5).await.unwrap()];
        helm_flush_hook_cleanups(&client, &mut cleanups).await;
        assert!(cleanups.is_empty());
        // Pod hook: mock pod phase is Succeeded.
        let pod = serde_json::json!({"apiVersion":"v1","kind":"Pod",
            "metadata":{"name":"hook-pod","namespace":"default",
                "annotations":{"helm.sh/hook":"test"}},
            "spec":{"restartPolicy":"Never","containers":[{"name":"t","image":"busybox"}]}});
        let _ = helm_run_one_hook(&client, pod, "default", 5).await.unwrap();
        // wait_hook on other kinds is immediate.
        let def = crate::resource::resolve("configmaps", &[])
            .and_then(|r| match r {
                crate::resource::Resolved::Resource(d) => Some(d),
                _ => None,
            })
            .unwrap();
        assert!(
            helm_wait_hook(&client, &def, Some("default"), "cfg", "ConfigMap", 1)
                .await
                .unwrap()
        );
        // Atomic rollback: previous manifest re-applied, created deleted.
        let previous: crate::types::HelmRelease = serde_json::from_value(serde_json::json!({
            "name":"web","namespace":"default","version":1,
            "info":{"status":"deployed"},
            "chart":{"metadata":{"name":"mychart","version":"0.1.0"}},
            "manifest":"apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg\n  namespace: default\ndata: {k: old}\n",
            "hooks":[]})).unwrap();
        let created = vec![serde_json::json!({"apiVersion":"v1","kind":"ConfigMap",
            "metadata":{"name":"cfg","namespace":"default",
                "labels":{"app.kubernetes.io/managed-by":"Helm"},
                "annotations":{"meta.helm.sh/release-name":"web","meta.helm.sh/release-namespace":"default"}},
            "data":{"k":"new"}})];
        helm_atomic_rollback(&client, &created, Some(&previous),
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: cfg, namespace: default}\ndata: {k: new}\n",
            "web", "default").await.unwrap();
        helm_atomic_rollback(&client, &created, None, "", "web", "default")
            .await
            .unwrap();
        // Prune objects absent from the new manifest.
        helm_prune(&client, "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: cfg, namespace: default}\ndata: {k: old}\n", &[("manifest".into(), String::new())], "default", "web").await.unwrap();
        // Stored hooks for an operation.
        let with_hooks: crate::types::HelmRelease = serde_json::from_value(serde_json::json!({
            "name":"web","namespace":"default","version":1,
            "info":{"status":"deployed"},
            "chart":{"metadata":{"name":"mychart","version":"0.1.0"}},
            "manifest":"",
            "hooks":[{"name":"pre-delete","events":["pre-delete"],
                "manifest":"apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: hook-cm\n  namespace: default\n  annotations: {helm.sh/hook: pre-delete}\ndata: {k: v}\n"}]})).unwrap();
        helm_run_stored_hooks(&client, &with_hooks, "pre-delete", "default", 5)
            .await
            .unwrap();
        helm_run_stored_hooks(&client, &with_hooks, "post-delete", "default", 5)
            .await
            .unwrap();
    }
}
