use super::*;

pub(crate) struct OciClient {
    pub(crate) host: String,
    pub(crate) base: String,
    pub(crate) repository: String,
    pub(crate) bearer: Option<String>,
    pub(crate) basic: Option<String>, // base64 user:pass
    pub(crate) plain_http: bool,
}

impl OciClient {
    pub(crate) async fn get(
        &mut self,
        url: &str,
        accept: &str,
        max_bytes: u64,
    ) -> Result<HttpResponse> {
        let auth_header;
        let mut headers: Vec<(&str, &str)> = vec![("Accept", accept)];
        if let Some(token) = &self.bearer {
            auth_header = format!("Bearer {token}");
            headers.push(("Authorization", &auth_header));
        } else if let Some(basic) = &self.basic {
            auth_header = format!("Basic {basic}");
            headers.push(("Authorization", &auth_header));
        }
        let resp = oci_http_get_proto(url, &headers, max_bytes, self.plain_http).await?;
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
        let scope =
            field("scope").unwrap_or_else(|| format!("repository:{}:pull", self.repository));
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
        let token_resp = oci_http_get_vetted(
            &token_url,
            &token_headers,
            1024 * 1024,
            self.plain_http,
            block_private,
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
        oci_http_get_proto(
            url,
            &[("Accept", accept), ("Authorization", &auth)],
            max_bytes,
            self.plain_http,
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
    let plain = opts.plain_http
        || oci_normalize_host(&parsed.host)
            .map(|h| {
                h == "localhost"
                    || h.ends_with(".localhost")
                    || oci_host_ip(&h).map(|ip| ip.is_loopback()).unwrap_or(false)
            })
            .unwrap_or(false);
    let scheme = if plain { "http" } else { "https" };
    let basic = match (&opts.username, &opts.password) {
        (Some(user), Some(pass)) => Some(b64_encode(format!("{user}:{pass}").as_bytes())),
        _ => oci_stored_auth(&parsed.host, plain).await,
    };
    OciClient {
        host: parsed.host.clone(),
        base: format!("{scheme}://{}/v2/{}", parsed.host, parsed.repository),
        repository: parsed.repository.clone(),
        bearer: None,
        basic,
        plain_http: plain,
    }
}

/// List tags for an OCI chart repository (dependency version
/// resolution against a range constraint).
pub async fn list_oci_tags(chart_ref: &str, opts: &OciOpts) -> Result<Vec<String>> {
    let parsed = parse_oci_ref(chart_ref)?;
    let mut client = oci_client_for(&parsed, opts).await;
    let url = format!("{}/tags/list?n=1000", client.base);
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
    Ok(crate::types::OciTags::parse(&json).tags)
}

pub async fn fetch_oci_chart_bytes(chart_ref: &str, opts: &OciOpts) -> Result<Vec<u8>> {
    let parsed = parse_oci_ref(chart_ref)?;
    let mut client = oci_client_for(&parsed, opts).await;
    if let Some(version) = &opts.version {
        oci_validate_reference(version)?;
    }
    let reference = match opts.version.clone().or(parsed.reference) {
        Some(reference) => reference,
        None => {
            // No tag: pick the highest semver-ish tag, like `helm pull`
            // resolving the latest chart version.
            let url = format!("{}/tags/list?n=1000", client.base);
            let resp = client
                .get_follow(&url, "application/json", 4 * 1024 * 1024)
                .await?;
            if resp.status != 200 {
                bail!(
                    "Error: listing tags for {chart_ref} failed (HTTP {}); specify --version",
                    resp.status
                );
            }
            let json: Value = serde_json::from_slice(&resp.body).unwrap_or(json!({}));
            let mut tags: Vec<String> = crate::types::OciTags::parse(&json).tags;
            // Skip attestation/signature tags (sha256-*.sig etc.).
            tags.retain(|tag| {
                let tag = tag.trim_start_matches('v');
                tag.contains('.') && tag.chars().all(|c| c.is_ascii_digit() || c == '.')
            });
            let semver_key = |tag: &str| -> Vec<u64> {
                tag.trim_start_matches('v')
                    .split(['.', '-'])
                    .map(|part| part.parse().unwrap_or(0))
                    .collect()
            };
            tags.sort_by(|a, b| semver_key(a).cmp(&semver_key(b)).then(a.cmp(b)));
            tags.pop().ok_or_else(|| {
                anyhow::anyhow!("Error: no tags found for {chart_ref}; specify --version")
            })?
        }
    };
    // Fetch manifest; resolve an index/manifest-list to its first entry.
    let manifest = fetch_oci_manifest(&mut client, chart_ref, &reference).await?;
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
