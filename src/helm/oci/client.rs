use super::*;

pub(crate) struct OciClient {
    pub(crate) host: String,
    pub(crate) base: String,
    pub(crate) repository: String,
    pub(crate) bearer: Option<String>,
    pub(crate) basic: Option<String>, // base64 user:pass
    pub(crate) plain_http: bool,
    pub(crate) tls: crate::http_client::TlsOptions,
    /// Token scope actions: "pull" or "pull,push" (#149).
    pub(crate) scope_actions: &'static str,
}

impl OciClient {
    pub(crate) async fn get(
        &mut self,
        url: &str,
        accept: &str,
        max_bytes: u64,
    ) -> Result<HttpResponse> {
        self.request("GET", url, accept, Vec::new(), None, max_bytes)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn request(
        &mut self,
        method: &str,
        url: &str,
        accept: &str,
        body: Vec<u8>,
        content_type: Option<&str>,
        max_bytes: u64,
    ) -> Result<HttpResponse> {
        let auth_header;
        let mut headers: Vec<(&str, &str)> = vec![("Accept", accept)];
        if let Some(content_type) = content_type {
            headers.push(("Content-Type", content_type));
        }
        if let Some(token) = &self.bearer {
            auth_header = format!("Bearer {token}");
            headers.push(("Authorization", &auth_header));
        } else if let Some(basic) = &self.basic {
            auth_header = format!("Basic {basic}");
            headers.push(("Authorization", &auth_header));
        }
        let resp = oci_http_request_vetted(
            method,
            url,
            &headers,
            body.clone(),
            max_bytes,
            self.plain_http,
            !self.plain_http,
            Some(&self.tls),
        )
        .await?;
        if resp.status != 401 {
            return Ok(resp);
        }
        // Anonymous (or basic-auth) token flow: parse WWW-Authenticate.
        let challenge = resp.header("www-authenticate").unwrap_or_default();
        let field = |name: &str| oci_challenge_field(&challenge, name);
        let Some(realm) = field("realm") else {
            return Ok(resp);
        };
        // A fragment in the realm would swallow the query params
        // appended below (and must never be sent on the wire).
        let mut token_url = realm.split('#').next().unwrap_or("").to_string();
        let mut params = Vec::new();
        if let Some(service) = field("service") {
            params.push(format!("service={}", url_query_escape(&service)));
        }
        let scope = field("scope")
            .unwrap_or_else(|| format!("repository:{}:{}", self.repository, self.scope_actions));
        params.push(format!("scope={}", url_query_escape(&scope)));
        token_url.push(if token_url.contains('?') { '&' } else { '?' });
        token_url.push_str(&params.join("&"));
        let mut token_headers: Vec<(&str, &str)> = Vec::new();
        let basic_header;
        // #70: never send registry credentials to an arbitrary
        // server-supplied realm host.
        if let Some(basic) = &self.basic
            && oci_realm_trusted(&self.host, &token_url)
        {
            basic_header = format!("Basic {basic}");
            token_headers.push(("Authorization", &basic_header));
        }
        oci_validate_url(&token_url, self.plain_http)?;
        // The realm is server-supplied: unless it is the registry
        // authority itself, vet its DNS answers even under
        // plain_http (a hostname resolving to loopback/LAN is
        // SSRF from a local-registry session).
        let block_private =
            !self.plain_http || !oci_same_authority(&self.host, self.plain_http, &token_url);
        // mTLS/--insecure/CA overrides are for the registry
        // origin; a cross-origin token realm gets default TLS.
        let realm_tls =
            oci_same_authority(&self.host, self.plain_http, &token_url).then_some(&self.tls);
        let token_resp = oci_http_get_vetted(
            &token_url,
            &token_headers,
            1024 * 1024,
            self.plain_http,
            block_private,
            realm_tls,
        )
        .await?;
        if token_resp.status != 200 {
            bail!(
                "Error: registry token request failed (HTTP {}) for {}",
                token_resp.status,
                self.repository
            );
        }
        let token_json: Value = serde_json::from_slice(&token_resp.body)
            .map_err(|e| anyhow::anyhow!("Error: parsing registry token response: {e}"))?;
        let token = crate::types::OciTokenResponse::parse(&token_json)
            .bearer()
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("Error: registry token response has no token"))?;
        let token = token.as_str();
        self.bearer = Some(token.to_string());
        let auth = format!("Bearer {token}");
        let mut retry_headers: Vec<(&str, &str)> =
            vec![("Accept", accept), ("Authorization", &auth)];
        if let Some(content_type) = content_type {
            retry_headers.push(("Content-Type", content_type));
        }
        oci_http_request_vetted(
            method,
            url,
            &retry_headers,
            body,
            max_bytes,
            self.plain_http,
            !self.plain_http,
            Some(&self.tls),
        )
        .await
    }

    /// GET following redirects without forwarding credentials.
    pub(crate) async fn get_follow(
        &mut self,
        url: &str,
        accept: &str,
        max_bytes: u64,
    ) -> Result<HttpResponse> {
        let mut resp = self.get(url, accept, max_bytes).await?;
        // Relative Locations resolve against the current hop, not
        // the original registry URL (a CDN hop redirecting
        // relatively must stay on the CDN).
        let mut current = url.to_string();
        // Once a chain leaves the registry authority it stays
        // vetted: an external hop must not redirect back into a
        // local registry at an arbitrary path.
        let mut left_registry = false;
        for _ in 0..5 {
            if !(300..400).contains(&resp.status) {
                return Ok(resp);
            }
            let Some(location) = resp.header("location") else {
                return Ok(resp);
            };
            // Registries also emit relative Location headers.
            let location = crate::http_client::resolve_redirect(&current, &location)?;
            // An HTTPS hop must never downgrade to HTTP, even
            // when the registry session allows plain HTTP for
            // its initial local-registry requests (#109).
            if current.to_ascii_lowercase().starts_with("https://")
                && location.to_ascii_lowercase().starts_with("http://")
            {
                bail!(
                    "Error: refusing OCI https->http redirect downgrade: {}",
                    crate::util::redact_url(&location)
                );
            }
            oci_validate_url(&location, self.plain_http)?;
            // Plain-http local registries may redirect within
            // themselves, never to another internal host/port
            // (SSRF to other loopback/LAN services).
            let same_authority = oci_same_authority(&self.host, self.plain_http, &location);
            if let Some(host) = oci_url_host(&location)
                && oci_host_is_internal(&host)
                && (!same_authority || left_registry)
            {
                bail!("Error: refusing OCI redirect to internal host: {host}");
            }
            if !same_authority {
                left_registry = true;
            }
            // Cross-authority hops also get private-DNS vetting:
            // a hostname resolving to loopback/LAN is the same
            // SSRF with a DNS name instead of a literal.
            let block_private = !self.plain_http || left_registry;
            resp = oci_http_get_vetted(
                &location,
                &[("Accept", accept)],
                max_bytes,
                self.plain_http,
                block_private,
                // Cross-authority hop: no registry mTLS cert,
                // no --insecure inheritance.
                same_authority.then_some(&self.tls),
            )
            .await?;
            current = location;
        }
        Ok(resp)
    }
}

pub(crate) const OCI_MANIFEST_ACCEPT: &str = "application/vnd.oci.image.manifest.v1+json, \
    application/vnd.oci.image.index.v1+json, \
    application/vnd.docker.distribution.manifest.v2+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.cncf.helm.chart.manifest.v1+json";

/// Verify `body` hashes to a `sha256:<hex>` digest reference.
/// A digest-pinned manifest (user `@sha256:...` or an index
/// entry) that is not checked is not pinned at all: a registry
/// or redirect target can substitute a different manifest whose
/// layer then verifies against itself.
pub(crate) fn oci_verify_digest(body: &[u8], digest: &str) -> Result<()> {
    let expected = digest
        .strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow::anyhow!("Error: unsupported OCI digest {digest}"))?
        .to_ascii_lowercase();
    let actual = crate::util::sha256_hex(body);
    if actual != expected {
        bail!("Error: OCI digest verification failed for {digest}");
    }
    Ok(())
}

/// Pull a chart from an OCI registry and load it.
pub async fn load_oci_chart(chart_ref: &str, opts: &OciOpts) -> Result<Chart> {
    let bytes = fetch_oci_chart_bytes(chart_ref, opts).await?;
    // Unpack from the verified in-memory layer bytes (#76), on
    // the blocking pool (#89).
    crate::helm::load_chart_bytes_async(bytes).await
}

/// Pull a chart archive from an OCI registry, returning the
/// digest-verified `.tgz` bytes (`helm dependency update` saves
/// them into `charts/`; `load_oci_chart` unpacks them).
pub(crate) async fn oci_client_for(parsed: &OciRef, opts: &OciOpts) -> OciClient {
    // Localhost defaults to plain HTTP like upstream, but
    // explicit TLS flags mean the user asked for TLS: never
    // downgrade those to cleartext Basic auth.
    let plain = opts.plain_http
        || (opts.tls.is_default()
            && oci_normalize_host(&parsed.host)
                .map(|h| {
                    h == "localhost"
                        || h.ends_with(".localhost")
                        || oci_host_ip(&h).map(|ip| ip.is_loopback()).unwrap_or(false)
                })
                .unwrap_or(false));
    let scheme = if plain { "http" } else { "https" };
    let host = oci_registry_host(&parsed.host);
    // Docker Hub official images live under library/ (#149).
    let repository = if host == "registry-1.docker.io" && !parsed.repository.contains('/') {
        format!("library/{}", parsed.repository)
    } else {
        parsed.repository.clone()
    };
    let basic = match (&opts.username, &opts.password) {
        (Some(user), Some(pass)) => Some(b64_encode(format!("{user}:{pass}").as_bytes())),
        _ => oci_stored_auth(&host, plain).await,
    };
    OciClient {
        base: format!("{scheme}://{host}/v2/{repository}"),
        host,
        repository,
        bearer: None,
        basic,
        plain_http: plain,
        tls: opts.tls.clone(),
        scope_actions: "pull",
    }
}

/// List tags for an OCI chart repository (dependency version
/// resolution against a range constraint).
pub async fn list_oci_tags(chart_ref: &str, opts: &OciOpts) -> Result<Vec<String>> {
    let parsed = parse_oci_ref(chart_ref)?;
    let mut client = oci_client_for(&parsed, opts).await;
    list_oci_tags_client(&mut client, chart_ref).await
}

/// Tag listing following `Link: <...>; rel="next"` pagination
/// (#149), bounded and deduped.
async fn list_oci_tags_client(client: &mut OciClient, chart_ref: &str) -> Result<Vec<String>> {
    let mut tags: Vec<String> = Vec::new();
    let mut url = format!("{}/tags/list?n=1000", client.base);
    for _ in 0..100 {
        let resp = client
            .get_follow(&url, "application/json", 4 * 1024 * 1024)
            .await?;
        if resp.status != 200 {
            bail!(
                "Error: listing tags for {chart_ref} failed (HTTP {})",
                resp.status
            );
        }
        let json: Value = serde_json::from_slice(&resp.body).unwrap_or(json!({}));
        for tag in crate::types::OciTags::parse(&json).tags {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        let Some(next) = resp.header("link").and_then(|link| oci_link_next(&link)) else {
            return Ok(tags);
        };
        url = crate::http_client::resolve_redirect(&url, &next)?;
    }
    bail!("Error: listing tags for {chart_ref}: too many pages")
}

/// Extract the `rel="next"` target from an OCI Link header.
pub(crate) fn oci_link_next(link: &str) -> Option<String> {
    for part in link.split(',') {
        let part = part.trim();
        if part.contains("rel=\"next\"") || part.contains("rel=next") {
            let start = part.find('<')? + 1;
            let end = part[start..].find('>')? + start;
            return Some(part[start..end].to_string());
        }
    }
    None
}

/// Highest tag satisfying a SemVer constraint (#149).
pub(crate) fn oci_select_tag(tags: &[String], constraint: &str, devel: bool) -> Option<String> {
    let mut candidates: Vec<&String> = tags
        .iter()
        .filter(|tag| {
            let version = tag.trim_start_matches('v');
            let (_, _, _, prerelease, _) = crate::helm::parse_semver_parts(version);
            (devel || prerelease.is_empty() || constraint.contains('-'))
                && crate::helm::semver_satisfies_devel(constraint, version, devel)
        })
        .collect();
    candidates.sort_by(|a, b| {
        let key = |tag: &String| {
            let (major, minor, patch, prerelease, _) =
                crate::helm::parse_semver_parts(tag.trim_start_matches('v'));
            (major, minor, patch, prerelease.is_empty(), prerelease)
        };
        key(a).cmp(&key(b)).then(a.cmp(b))
    });
    candidates.pop().map(|tag| tag.to_string())
}

fn oci_version_is_constraint(version: &str) -> bool {
    version.contains(['^', '~', '<', '>', '=', '*', '|', ',', ' '])
        || version.ends_with(".x")
        || version.ends_with(".*")
}

pub async fn fetch_oci_chart_bytes(chart_ref: &str, opts: &OciOpts) -> Result<Vec<u8>> {
    let parsed = parse_oci_ref(chart_ref)?;
    let mut client = oci_client_for(&parsed, opts).await;
    // --version may be a SemVer constraint (#149): resolve it
    // against the (paginated) tag list; exact tags/digests and
    // non-SemVer tags keep working as literal references.
    let mut version = opts.version.clone();
    // Exact SemVer version: fetch /manifests/<version>
    // directly instead of paginating /tags/list (up to 100k
    // tags, and pull-only registries may deny tag listing).
    // Only constraints resolve against the tag list; if the
    // exact manifest 404s (e.g. registry tags are v-prefixed
    // while --version is not), fall back to tag resolution
    // below.
    let exact_version = version.as_ref().is_some_and(|want| {
        !want.starts_with("sha256:")
            && !oci_version_is_constraint(want)
            && crate::helm::valid_semver(want.trim_start_matches('v'))
    });
    if let Some(want) = &version
        && !want.starts_with("sha256:")
        && oci_version_is_constraint(want)
    {
        let tags = list_oci_tags_client(&mut client, chart_ref).await?;
        match oci_select_tag(&tags, want, opts.devel) {
            Some(tag) => version = Some(tag),
            None => {
                bail!("Error: no tag of {chart_ref} satisfies version {want}")
            }
        }
    }
    if let Some(version) = &version {
        oci_validate_reference(version)?;
    }
    let reference = match version.clone().or(parsed.reference) {
        Some(reference) => reference,
        None => {
            // No tag: pick the highest stable semver tag
            // (prereleases only with --devel), like `helm pull`.
            let tags = list_oci_tags_client(&mut client, chart_ref)
                .await
                .map_err(|e| anyhow::anyhow!("{e}; specify --version"))?;
            oci_select_tag(&tags, "*", opts.devel).ok_or_else(|| {
                anyhow::anyhow!("Error: no tags found for {chart_ref}; specify --version")
            })?
        }
    };
    // Fetch manifest; resolve an index/manifest-list to its first entry.
    let manifest = match fetch_oci_manifest(&mut client, chart_ref, &reference).await {
        Ok(manifest) => manifest,
        Err(e) if exact_version => {
            // Exact tag not present as written; resolve via
            // the tag list (v-prefix etc.) and retry once.
            let want = version.as_deref().unwrap_or(&reference);
            let Ok(tags) = list_oci_tags_client(&mut client, chart_ref).await else {
                return Err(e);
            };
            match oci_select_tag(&tags, want, opts.devel) {
                Some(tag) if tag != reference => {
                    fetch_oci_manifest(&mut client, chart_ref, &tag).await?
                }
                _ => return Err(e),
            }
        }
        Err(e) => return Err(e),
    };
    let layers = manifest.layers.unwrap_or_default();
    let layer = layers
        .iter()
        .find(|l| {
            l.media_type
                .as_deref()
                .map(|m| m.contains("helm.chart.content"))
                .unwrap_or(false)
        })
        .or_else(|| {
            layers.iter().find(|l| {
                l.media_type
                    .as_deref()
                    .map(|m| m.contains("tar+gzip") || m.contains("tar.gzip"))
                    .unwrap_or(false)
            })
        })
        .ok_or_else(|| {
            anyhow::anyhow!("Error: no Helm chart layer in OCI manifest for {chart_ref}")
        })?;
    let digest = layer
        .digest
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Error: OCI chart layer has no digest"))?
        .to_string();
    // #80: validate digest format BEFORE fetching with credentials,
    // so a hostile manifest cannot steer the request path.
    if digest
        .strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .is_none()
    {
        bail!("Error: unsupported OCI layer digest {digest} for {chart_ref}");
    }
    // A declared layer size over the cap (or mismatching the
    // downloaded body) is a hostile/broken manifest; check the
    // cheap declaration before spending the download.
    let declared_size = layer.size;
    if declared_size.is_some_and(|size| size > 100 * 1024 * 1024) {
        bail!("Error: OCI chart layer for {chart_ref} exceeds size limit");
    }
    let url = format!("{}/blobs/{digest}", client.base);
    let resp = client
        .get_follow(&url, "application/octet-stream", 100 * 1024 * 1024)
        .await?;
    if resp.status != 200 {
        bail!(
            "Error: downloading chart layer for {chart_ref} failed (HTTP {})",
            resp.status
        );
    }
    if declared_size.is_some_and(|size| size != resp.body.len() as u64) {
        bail!("Error: OCI chart layer size mismatch for {chart_ref}");
    }
    oci_verify_digest(&resp.body, &digest).map_err(|_| {
        anyhow::anyhow!("Error: chart layer digest verification failed for {chart_ref}")
    })?;
    Ok(resp.body)
}

async fn fetch_oci_manifest(
    client: &mut OciClient,
    chart_ref: &str,
    reference: &str,
) -> Result<crate::types::OciManifest> {
    let mut manifest_ref = reference.to_string();
    let mut visited_manifests = std::collections::HashSet::new();
    let manifest = loop {
        // #70: bound index resolution; a cycle A->B->A must not loop.
        if !visited_manifests.insert(manifest_ref.clone()) || visited_manifests.len() > 4 {
            bail!("Error: OCI manifest index cycle or too deep for {chart_ref}");
        }
        let url = format!("{}/manifests/{manifest_ref}", client.base);
        let resp = client
            .get_follow(&url, OCI_MANIFEST_ACCEPT, 16 * 1024 * 1024)
            .await?;
        if resp.status != 200 {
            // Registry-controlled body: strip terminal escapes
            // and cap the echo (the body cap is 16 MiB).
            let body = crate::ui::clean_text(&String::from_utf8_lossy(&resp.body));
            let body: String = body.trim().chars().take(512).collect();
            bail!(
                "Error: fetching manifest {chart_ref}:{reference} failed (HTTP {}): {body}",
                resp.status
            );
        }
        if manifest_ref.starts_with("sha256:") {
            oci_verify_digest(&resp.body, &manifest_ref)
                .map_err(|e| anyhow::anyhow!("{e} (manifest for {chart_ref})"))?;
        }
        let json: Value = serde_json::from_slice(&resp.body)
            .map_err(|e| anyhow::anyhow!("Error: parsing OCI manifest: {e}"))?;
        let parsed = crate::types::OciManifest::parse(&json);
        if let Some(manifests) = &parsed.manifests {
            let digest = manifests
                .iter()
                .find(|m| {
                    let attestation = m
                        .annotations
                        .get("vnd.docker.reference.type")
                        .and_then(|v| v.as_deref())
                        == Some("attestation-manifest");
                    let unknown_platform =
                        m.platform.as_ref().and_then(|p| p.architecture.as_deref())
                            == Some("unknown");
                    !attestation && !unknown_platform
                })
                .or_else(|| manifests.first())
                .and_then(|m| m.digest.as_deref())
                .ok_or_else(|| anyhow::anyhow!("Error: OCI index has no manifests"))?;
            let valid_digest = digest
                .strip_prefix("sha256:")
                .map(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
                .unwrap_or(false);
            if !valid_digest {
                bail!("Error: OCI index has invalid manifest digest {digest}");
            }
            manifest_ref = digest.to_string();
            continue;
        }
        break parsed;
    };
    Ok(manifest)
}

/// `helm push <chart.tgz> oci://host[/repo]` (#149): upload
/// config + chart layer blobs, then PUT the manifest tagged
/// with the chart version. Repository is `<repo>/<chart name>`
/// unless it already ends with the chart name. Returns the
/// pushed reference and manifest digest.
pub async fn push_oci_chart(
    chart_bytes: &[u8],
    chart_ref: &str,
    opts: &OciOpts,
) -> Result<(String, String)> {
    let chart = crate::helm::load_chart_bytes(chart_bytes)?;
    if !valid_oci_chart_name(&chart.name) || chart.version.is_empty() {
        bail!("Error: invalid chart name or version for push");
    }
    oci_validate_reference(&chart.version)?;
    let parsed = parse_oci_ref(chart_ref)?;
    if parsed.reference.is_some() {
        bail!("Error: helm push target must not carry a tag or digest: {chart_ref}");
    }
    let mut client = oci_client_for(&parsed, opts).await;
    client.scope_actions = "pull,push";
    if !client.repository.ends_with(&format!("/{}", chart.name)) && client.repository != chart.name
    {
        client.repository = format!("{}/{}", client.repository, chart.name);
        let scheme = if client.plain_http { "http" } else { "https" };
        client.base = format!("{scheme}://{}/v2/{}", client.host, client.repository);
    }
    // Config blob: chart metadata JSON, Helm's config media type.
    let meta = crate::types::ChartMeta::from_yaml(&chart.chart_yaml).unwrap_or_default();
    let config = serde_json::to_vec(&json!({
        "name": chart.name,
        "version": chart.version,
        "appVersion": chart.app_version,
        "description": chart.description,
        "apiVersion": meta.api_version.clone().unwrap_or_else(|| "v2".into()),
        "type": meta.type_.clone().unwrap_or_default(),
        "kubeVersion": meta.kube_version.clone().unwrap_or_default(),
    }))?;
    let config_digest = format!("sha256:{}", crate::util::sha256_hex(&config));
    let layer_digest = format!("sha256:{}", crate::util::sha256_hex(chart_bytes));
    oci_push_blob(&mut client, &config, &config_digest).await?;
    oci_push_blob(&mut client, chart_bytes, &layer_digest).await?;
    let manifest = serde_json::to_vec(&json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "artifactType": "application/vnd.cncf.helm.chart.config.v1+json",
        "config": {
            "mediaType": "application/vnd.cncf.helm.chart.config.v1+json",
            "digest": config_digest,
            "size": config.len(),
        },
        "layers": [{
            "mediaType": "application/vnd.cncf.helm.chart.content.v1.tar+gzip",
            "digest": layer_digest,
            "size": chart_bytes.len(),
            "annotations": {
                "org.opencontainers.image.title": format!("{}-{}.tgz", chart.name, chart.version),
            },
        }],
        "annotations": {
            "org.opencontainers.image.title": chart.name,
            "org.opencontainers.image.version": chart.version,
        },
    }))?;
    let manifest_digest = format!("sha256:{}", crate::util::sha256_hex(&manifest));
    let url = format!("{}/manifests/{}", client.base, chart.version);
    let resp = client
        .request(
            "PUT",
            &url,
            "application/json",
            manifest,
            Some("application/vnd.oci.image.manifest.v1+json"),
            4 * 1024 * 1024,
        )
        .await?;
    if resp.status != 201 && resp.status != 200 {
        bail!(
            "Error: pushing manifest for {chart_ref} failed (HTTP {})",
            resp.status
        );
    }
    Ok((
        format!(
            "oci://{}/{}:{}",
            client.host, client.repository, chart.version
        ),
        manifest_digest,
    ))
}

fn valid_oci_chart_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

/// Upload one blob if absent: HEAD, then POST upload session
/// and PUT with digest (monolithic).
async fn oci_push_blob(client: &mut OciClient, bytes: &[u8], digest: &str) -> Result<()> {
    let head_url = format!("{}/blobs/{digest}", client.base);
    let resp = client
        .request("HEAD", &head_url, "*/*", Vec::new(), None, 1024 * 1024)
        .await?;
    if resp.status == 200 {
        return Ok(());
    }
    let post_url = format!("{}/blobs/uploads/", client.base);
    let resp = client
        .request(
            "POST",
            &post_url,
            "application/json",
            Vec::new(),
            None,
            4 * 1024 * 1024,
        )
        .await?;
    if resp.status != 202 && resp.status != 201 {
        bail!("Error: starting blob upload failed (HTTP {})", resp.status);
    }
    let location = resp
        .header("location")
        .ok_or_else(|| anyhow::anyhow!("Error: blob upload response has no Location"))?;
    let mut put_url = crate::http_client::resolve_redirect(&post_url, &location)?;
    // Upload Location is server-supplied: same SSRF rules as
    // redirects (no internal/metadata targets, no downgrade).
    oci_validate_url(&put_url, client.plain_http)?;
    if let Some(host) = oci_url_host(&put_url)
        && oci_host_is_internal(&host)
        && !oci_same_authority(&client.host, client.plain_http, &put_url)
    {
        bail!("Error: refusing blob upload to internal host: {host}");
    }
    put_url.push(if put_url.contains('?') { '&' } else { '?' });
    put_url.push_str(&format!("digest={digest}"));
    // Cross-authority upload URLs (S3 presigned) must not get
    // registry credentials; same-authority keeps auth via the
    // normal request path.
    let resp = if oci_same_authority(&client.host, client.plain_http, &put_url) {
        client
            .request(
                "PUT",
                &put_url,
                "application/json",
                bytes.to_vec(),
                Some("application/octet-stream"),
                4 * 1024 * 1024,
            )
            .await?
    } else {
        oci_http_request_vetted(
            "PUT",
            &put_url,
            &[("Content-Type", "application/octet-stream")],
            bytes.to_vec(),
            4 * 1024 * 1024,
            client.plain_http,
            true,
            None, // cross-authority: no registry TLS overrides
        )
        .await?
    };
    if resp.status != 201 && resp.status != 200 && resp.status != 202 {
        bail!("Error: uploading blob failed (HTTP {})", resp.status);
    }
    Ok(())
}
