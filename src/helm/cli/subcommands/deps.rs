use super::*;

/// One resolved dependency (Chart.lock entry shape).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedDep {
    pub name: String,
    pub alias: Option<String>,
    pub version: String,
    pub repository: String,
}

impl ResolvedDep {
    pub(crate) fn display_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

pub(crate) fn dep_display_name(dep: &crate::types::ChartDependency) -> &str {
    dep.alias
        .as_deref()
        .unwrap_or_else(|| dep.name.as_deref().unwrap_or(""))
}

/// `<name>-<version>.tgz` under `charts/` for a Chart.lock entry.
/// Lock entries are chart-controlled: a version like
/// `x/../../../victim` must not turn outdated-archive cleanup
/// into deleting a `.tgz` outside the chart.
pub(crate) fn outdated_archive_path(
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
pub(crate) fn display_repository(repository: &str) -> String {
    if repository.contains("://") {
        crate::util::redact_url(repository)
    } else {
        crate::ui::clean_text(repository)
    }
}

/// Semver precedence key (core, release-beats-prerelease,
/// prerelease text) for picking the highest satisfying version.
pub(crate) fn version_sort_key(version: &str) -> (u64, u64, u64, bool, String) {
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
    select_version_devel(versions, constraint, exact, false)
}

/// `select_version` with `--devel` (#149): prereleases are
/// eligible even when the constraint does not mention one.
pub(crate) fn select_version_devel<'a>(
    versions: impl IntoIterator<Item = &'a str>,
    constraint: &str,
    exact: Option<&str>,
    devel: bool,
) -> Option<String> {
    let mut candidates: Vec<&str> = versions
        .into_iter()
        .filter(|version| {
            if let Some(exact) = exact {
                return version.trim_start_matches('v') == exact.trim_start_matches('v');
            }
            if constraint.is_empty() || constraint == "*" {
                // Latest stable; prereleases need --devel.
                return devel || !version.contains('-');
            }
            let (_, _, _, prerelease, _) = crate::helm::parse_semver_parts(version);
            if !devel && !prerelease.is_empty() && !constraint.contains('-') {
                return false;
            }
            crate::helm::semver_satisfies_devel(constraint, version, devel)
        })
        .collect();
    candidates.sort_by(|a, b| version_sort_key(a).cmp(&version_sort_key(b)).then(a.cmp(b)));
    candidates.pop().map(|v| v.to_string())
}

/// Helm's Chart.lock digest: sha256 of the Go-JSON-marshaled
/// declared dependencies (chart.Dependency field order,
/// omitempty), so a lock we write is accepted by real Helm and
/// vice versa.
pub(crate) fn chart_lock_digest(deps: &[crate::types::ChartDependency]) -> String {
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

pub(crate) fn read_chart_lock(
    chart_dir: &std::path::Path,
) -> Option<(Vec<ResolvedDep>, Option<String>)> {
    let text = read_text_capped(&chart_dir.join("Chart.lock"), 16 * 1024 * 1024)?;
    let lock: crate::types::ChartLock = crate::types::from_yaml_lenient(&text).ok()?;
    let deps = lock.dependencies?;
    Some((
        deps.into_iter()
            .filter_map(|dep| {
                Some(ResolvedDep {
                    name: dep.name?,
                    alias: dep.alias,
                    version: dep.version?,
                    repository: dep.repository.unwrap_or_default(),
                })
            })
            .collect(),
        lock.digest,
    ))
}

pub(crate) fn write_chart_lock(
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
    pub(crate) fn flag_auth(&self) -> Option<(String, String)> {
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
            // Authority ends at path, query, or fragment: a
            // `?@host` suffix is query text, not userinfo, and
            // must not spoof the origin credentials go to.
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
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

/// Chart/provenance download with repository TLS options and
/// `pass_credentials_all` (#149).
pub(crate) async fn fetch_bytes_auth_tls(
    url: &str,
    auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
) -> Result<Vec<u8>> {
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
    let response = crate::http_client::get_follow_with_tls(
        url,
        &headers,
        &crate::http_client::Options {
            max_bytes: 100 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(120),
            allow_http,
            block_private_dns: helm_block_private_dns_for(url),
        },
        tls,
        pass_credentials_all,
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
pub(crate) struct RepoSource {
    pub(crate) url: String,
    /// Stored credentials from repositories.yaml, if any.
    pub(crate) auth: Option<(String, String)>,
    /// Repo name for the index cache (`@name` form only).
    pub(crate) name: Option<String>,
    /// repositories.yaml TLS options (#149).
    pub(crate) tls: crate::http_client::TlsOptions,
    pub(crate) pass_credentials_all: bool,
}

/// Resolve a dependency repository: `@name` / `alias:name`
/// from repositories.yaml, or a direct http(s) URL.
pub(crate) fn resolve_repo_url(repository: &str) -> Result<RepoSource> {
    if let Some(name) = repository
        .strip_prefix('@')
        .or_else(|| repository.strip_prefix("alias:"))
    {
        let repos_text =
            read_text_capped(&helm_repositories_file(), 16 * 1024 * 1024).unwrap_or_default();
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
        let stored = match (repo.username.as_deref(), repo.password.as_deref()) {
            (Some(username), Some(password)) => Some((username.to_string(), password.to_string())),
            _ => None,
        };
        return Ok(RepoSource {
            url,
            auth: stored,
            name: Some(name.to_string()),
            tls: repo_entry_tls(repo)?,
            pass_credentials_all: repo.pass_credentials_all,
        });
    }
    if repository.starts_with("https://") || repository.starts_with("http://") {
        return Ok(RepoSource {
            url: repository.trim_end_matches('/').to_string(),
            auth: None,
            name: None,
            tls: Default::default(),
            pass_credentials_all: false,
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
pub(crate) async fn download_repo_dependency(
    repo: &RepoSource,
    name: &str,
    constraint: &str,
    exact: Option<&str>,
    dep_opts: &DepOpts,
    cache_dir: &std::path::Path,
) -> Result<(String, Vec<u8>)> {
    let (repo_url, auth) = (repo.url.as_str(), repo.auth.as_ref());
    // Index cache (`<repo>-index.yaml`, shared with `repo
    // add/update`): refresh fetches and rewrites it;
    // --skip-refresh reads it without touching the network for
    // the index (fetching only when no cache exists yet, and
    // then without writing it).
    let (version, url, digest) =
        download_repo_index(repo, name, constraint, exact, dep_opts, cache_dir).await?;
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
    let digest = match digest.as_deref() {
        Some(digest) if digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()) => {
            digest.to_ascii_lowercase()
        }
        Some(_) => bail!("Error: chart index entry for {name}-{version} has an invalid digest"),
        None => bail!(
            "Error: chart index entry for {name}-{version} has no sha256 digest; \
             refusing to save an unverified chart"
        ),
    };
    // Repo credentials only go to the repo origin itself,
    // unless pass_credentials_all is configured (#149).
    let chart_auth = auth.filter(|_| repo.pass_credentials_all || same_origin(repo_url, &full_url));
    let bytes = match chart_cache_get(cache_dir, &digest) {
        Some(bytes) => bytes,
        None => {
            let bytes = fetch_bytes_auth_tls(
                &full_url,
                chart_auth,
                Some(&repo.tls),
                repo.pass_credentials_all,
            )
            .await?;
            if sha256_hex(&bytes) == digest {
                chart_cache_put(cache_dir, &digest, &bytes);
            }
            bytes
        }
    };
    if sha256_hex(&bytes) != digest {
        bail!("Error: chart digest verification failed for {name}-{version}");
    }
    download_repo_verify(
        dep_opts,
        name,
        &version,
        &bytes,
        &full_url,
        chart_auth,
        Some(&repo.tls),
        repo.pass_credentials_all,
    )
    .await?;
    Ok((version, bytes))
}

async fn download_repo_index(
    repo: &RepoSource,
    name: &str,
    constraint: &str,
    exact: Option<&str>,
    dep_opts: &DepOpts,
    cache_dir: &std::path::Path,
) -> Result<(String, String, Option<String>)> {
    let (repo_url, repo_name, auth) = (repo.url.as_str(), repo.name.as_deref(), repo.auth.as_ref());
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
            // Dedupe within this process: 20 deps on one repo
            // fetch its index once (then ETag-revalidate across
            // processes via fetch_index_cached).
            static INDEX_MEMO: std::sync::OnceLock<
                std::sync::Mutex<std::collections::HashMap<String, String>>,
            > = std::sync::OnceLock::new();
            let memo = INDEX_MEMO.get_or_init(Default::default);
            let index_url = format!("{}/index.yaml", repo_url.trim_end_matches('/'));
            let identity =
                repo_fetch_identity(&index_url, auth, Some(&repo.tls), repo.pass_credentials_all);
            if let Some(hit) = memo
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&identity)
                .cloned()
            {
                hit
            } else {
                let index_text = fetch_index_cached(
                    (!dep_opts.skip_refresh)
                        .then_some(cache_path.as_deref())
                        .flatten(),
                    &index_url,
                    auth,
                    Some(&repo.tls),
                    repo.pass_credentials_all,
                )
                .await?;
                memo.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(identity, index_text.clone());
                index_text
            }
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
    Ok((version, url.clone(), entry.digest.clone()))
}

#[allow(clippy::too_many_arguments)]
async fn download_repo_verify(
    dep_opts: &DepOpts,
    name: &str,
    version: &str,
    bytes: &[u8],
    full_url: &str,
    chart_auth: Option<&(String, String)>,
    tls: Option<&crate::http_client::TlsOptions>,
    pass_credentials_all: bool,
) -> Result<()> {
    if dep_opts.verify {
        // Provenance sits beside the archive: <chart>.tgz.prov.
        let prov_url = format!("{full_url}.prov");
        let prov_bytes = fetch_bytes_auth_tls(&prov_url, chart_auth, tls, pass_credentials_all)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "Error: --verify: fetching provenance for {name}-{version} failed: {e}"
                )
            })?;
        if prov_bytes.len() > 16 * 1024 * 1024 {
            bail!("Error: --verify: provenance file for {name}-{version} too large");
        }
        let prov_text = String::from_utf8(prov_bytes).map_err(|_| {
            anyhow::anyhow!("Error: --verify: provenance for {name}-{version} is not UTF-8")
        })?;
        let file_name = format!("{name}-{version}.tgz");
        let (signer, _, _) = verify_prov_bytes(
            bytes,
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
    Ok(())
}
