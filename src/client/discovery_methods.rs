use super::*;

impl KubeClient {
    pub async fn server_version(&self) -> Result<String> {
        let doc = self.request_json(Method::GET, "/version", None).await?;
        Ok(VersionInfo::parse(&doc)
            .git_version
            .unwrap_or("unknown")
            .to_string())
    }

    /// API discovery: every (gvr, namespaced, kind) the apiserver serves.
    /// Used to resolve CRDs and anything outside the built-in registry.
    /// All served group-versions (kubectl api-versions), including
    /// non-preferred versions and groups with no listable resources.
    pub async fn api_versions(&self) -> Result<Vec<String>> {
        let mut out = vec!["v1".to_string()];
        let doc = self.request_json(Method::GET, "/apis", None).await?;
        for group in ApiGroupList::parse(&doc).groups {
            let name = group.name.unwrap_or("");
            for version in &group.versions {
                if let Some(v) = version.version {
                    out.push(format!("{name}/{v}"));
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Listable resources only, as (gvr, namespaced, kind): what
    /// resolve/tree/TUI callers can actually list. Non-listable
    /// create-only resources are in `discover_resources`.
    pub async fn discover(&self) -> Result<Vec<(Gvr, bool, String)>> {
        Ok(listable(self.discover_resources().await?))
    }

    /// `discover` bypassing the in-memory cache (kind-miss retry).
    pub async fn discover_fresh(&self) -> Result<Vec<(Gvr, bool, String)>> {
        Ok(listable(self.discover_resources_fresh().await?))
    }

    /// Every served resource at each group's preferred version,
    /// including non-listable create-only ones (`bindings`,
    /// `tokenreviews`, ...) with their shortnames (#54).
    ///
    /// One aggregated-discovery request when the server supports
    /// it; otherwise the legacy per-group walk. No disk cache —
    /// see `discover_resources_cached`.
    pub async fn discover_resources(&self) -> Result<Vec<DiscoveredResource>> {
        if let Ok(guard) = self.discovery_mem.lock()
            && let Some((at, resources)) = &*guard
            && at.elapsed() < std::time::Duration::from_secs(60)
        {
            return Ok(resources.clone());
        }
        self.discover_resources_fresh().await
    }

    /// Uncached discovery; also refreshes the in-memory cache.
    pub async fn discover_resources_fresh(&self) -> Result<Vec<DiscoveredResource>> {
        let resources = self.discover_resources_uncached().await?;
        if !resources.is_empty()
            && let Ok(mut guard) = self.discovery_mem.lock()
        {
            *guard = Some((std::time::Instant::now(), resources.clone()));
        }
        Ok(resources)
    }

    async fn discover_resources_uncached(&self) -> Result<Vec<DiscoveredResource>> {
        if let Ok(doc) = self
            .request_json_accept(Method::GET, "/apis", None, AGGREGATED_DISCOVERY_ACCEPT)
            .await
        {
            let mut out = parse_aggregated_discovery(&doc);
            if !out.is_empty() {
                if !out.iter().any(|r| r.gvr.group.is_empty()) {
                    // Some servers serve core only at /api.
                    if let Ok(core) = self
                        .request_json_accept(Method::GET, "/api", None, AGGREGATED_DISCOVERY_ACCEPT)
                        .await
                    {
                        out.extend(parse_aggregated_discovery(&core));
                    }
                }
                if !out.iter().any(|r| r.gvr.group.is_empty())
                    && let Ok(doc) = self.request_json(Method::GET, "/api/v1", None).await
                {
                    collect_discovery(&doc, "", "v1", &mut out);
                }
                dedupe_discovered(&mut out);
                return Ok(out);
            }
        }
        self.discover_legacy().await
    }

    /// `discover_resources` behind the on-disk discovery cache
    /// (`~/.kube/cache/discovery/`, 10-minute TTL like kubectl).
    /// `use_cache=false` (`api-resources --cached=false`) always
    /// refetches. A stale cache entry is served when the refetch
    /// fails, so `api-resources` still works against a dead cluster.
    /// `--cache-dir` / `KUBE_OXIDE_CACHE_DIR` override the cache
    /// directory;
    /// `KUBE_OXIDE_DISCOVERY_CACHE=off` disables the cache.
    pub async fn discover_resources_cached(
        &self,
        use_cache: bool,
    ) -> Result<Vec<DiscoveredResource>> {
        let disabled = std::env::var("KUBE_OXIDE_DISCOVERY_CACHE")
            .map(|v| matches!(v.as_str(), "off" | "0" | "false" | "no"))
            .unwrap_or(false);
        if !use_cache || disabled {
            return self.discover_resources_fresh().await;
        }
        let Some(path) = discovery_cache_path(
            &self.cluster_url,
            &self.discovery_cache_context,
            self.cache_dir.as_deref(),
        ) else {
            return self.discover_resources().await;
        };
        let cached = read_discovery_cache(&path, &self.cluster_url, &self.context_name);
        if let Some((fetched_at, resources)) = &cached
            && discovery_cache_fresh(*fetched_at, now_unix_secs())
        {
            return Ok(resources.clone());
        }
        match self.discover_resources_fresh().await {
            Ok(resources) => {
                let _ = write_discovery_cache(
                    &path,
                    &self.cluster_url,
                    &self.discovery_cache_context,
                    now_unix_secs(),
                    &resources,
                );
                Ok(resources)
            }
            Err(e) => match cached {
                Some((fetched_at, resources))
                    if fetched_at <= now_unix_secs()
                        && now_unix_secs() - fetched_at <= DISCOVERY_CACHE_MAX_STALE_SECS =>
                {
                    Ok(resources)
                }
                _ => Err(e),
            },
        }
    }

    /// Legacy discovery: `/api/v1` plus one request per group at
    /// its preferred version. Kept for servers without aggregated
    /// discovery; includes non-listable resources and shortnames.
    pub(crate) async fn discover_legacy(&self) -> Result<Vec<DiscoveredResource>> {
        let mut out = Vec::new();
        // Core group.
        if let Ok(doc) = self.request_json(Method::GET, "/api/v1", None).await {
            collect_discovery(&doc, "", "v1", &mut out);
        }
        // Named groups: all versions, preferred first (#75).
        // Requests run concurrently; results are folded in
        // group/version order so dedupe semantics are unchanged
        // (was strictly sequential per group x version).
        let doc = self.request_json(Method::GET, "/apis", None).await?;
        let mut jobs: Vec<(String, String, String)> = Vec::new();
        for group in ApiGroupList::parse(&doc).groups {
            let name = group.name.unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let mut versions: Vec<String> = Vec::new();
            if let Some(pref) = group
                .preferred_version
                .as_ref()
                .and_then(|pref| pref.version)
            {
                versions.push(pref.to_string());
            }
            for v in &group.versions {
                if let Some(ver) = v.version
                    && !versions.iter().any(|x| x == ver)
                {
                    versions.push(ver.to_string());
                }
            }
            for version in versions {
                let path = format!(
                    "/apis/{}/{}",
                    encode_segment(name),
                    encode_segment(&version)
                );
                jobs.push((name.to_string(), version, path));
            }
        }
        let docs = futures::future::join_all(
            jobs.iter()
                .map(|(_, _, path)| self.request_json(Method::GET, path, None)),
        )
        .await;
        let mut seen_by_group: std::collections::HashMap<
            String,
            std::collections::HashSet<String>,
        > = Default::default();
        for ((name, version, _), doc) in jobs.iter().zip(docs) {
            let Ok(doc) = doc else { continue };
            let seen_res = seen_by_group.entry(name.clone()).or_insert_with(|| {
                out.iter()
                    .filter(|r| &r.gvr.group == name)
                    .map(|r| r.gvr.resource.clone())
                    .collect()
            });
            let mut tmp = Vec::new();
            collect_discovery(&doc, name, version, &mut tmp);
            for r in tmp {
                if seen_res.insert(r.gvr.resource.clone()) {
                    out.push(r);
                }
            }
        }
        dedupe_discovered(&mut out);
        Ok(out)
    }
}

fn listable(resources: Vec<DiscoveredResource>) -> Vec<(Gvr, bool, String)> {
    resources
        .into_iter()
        .filter(|r| r.verbs.iter().any(|v| v == "list"))
        .map(|r| (r.gvr, r.namespaced, r.kind))
        .collect()
}
