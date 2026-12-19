//! OCI registry chart pull (oci://host/repo/chart[:tag]), split
//! from helm.rs (#87).

use super::{Chart, b64_encode, load_chart_bytes};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

// ---- OCI registry chart pull (oci://host/repo/chart[:tag]) ----

/// Options for pulling a chart from an OCI registry.
#[derive(Debug, Clone, Default)]
pub struct OciOpts {
    /// Chart version/tag (`--version`); overrides a `:tag` in the ref.
    pub version: Option<String>,
    /// Use plain HTTP instead of HTTPS (`--plain-http`); localhost
    /// registries default to HTTP like upstream Helm.
    pub plain_http: bool,
    pub username: Option<String>,
    pub password: Option<String>,
}

pub(crate) struct OciRef {
    pub(crate) host: String,
    pub(crate) repository: String,
    pub(crate) reference: Option<String>, // tag or sha256:digest
}

pub(crate) fn parse_oci_ref(chart_ref: &str) -> Result<OciRef> {
    let rest = chart_ref
        .strip_prefix("oci://")
        .ok_or_else(|| anyhow::anyhow!("Error: not an OCI reference: {chart_ref}"))?;
    let (host, path) = rest
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("Error: invalid OCI reference: {chart_ref}"))?;
    if host.is_empty() || path.is_empty() {
        bail!("Error: invalid OCI reference: {chart_ref}");
    }
    // Digest form: repo@sha256:<hex>
    if let Some((repo, digest)) = path.split_once('@') {
        if repo.is_empty() || !digest.starts_with("sha256:") {
            bail!("Error: invalid OCI digest reference: {chart_ref}");
        }
        return Ok(OciRef {
            host: host.to_string(),
            repository: repo.to_string(),
            reference: Some(digest.to_string()),
        });
    }
    // Tag form: repo:tag — the colon must be after the last slash so a
    // registry port (host:5000/repo) is not mistaken for a tag. The host
    // was already split off, so any colon in `path` after its last '/'
    // is a tag.
    let (repository, reference) = match path.rfind(':') {
        Some(idx) if idx > path.rfind('/').unwrap_or(0) => {
            (path[..idx].to_string(), Some(path[idx + 1..].to_string()))
        }
        _ => (path.to_string(), None),
    };
    if repository.is_empty()
        || repository
            .chars()
            .any(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || "._-/".contains(c)))
    {
        bail!("Error: invalid OCI repository in reference: {chart_ref}");
    }
    Ok(OciRef {
        host: host.to_string(),
        repository,
        reference,
    })
}

pub(crate) struct HttpResponse {
    status: u32,
    headers: String,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<String> {
        // Last occurrence wins: a proxy CONNECT block may precede the
        // real response headers.
        self.headers
            .lines()
            .rev()
            .filter_map(|line| line.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
    }
}

/// One HTTP GET via curl (same transport as chart/repo downloads).
/// Redirects are NOT followed; callers handle 3xx so credentials are
/// never forwarded to a redirect target (e.g. S3 blob storage).
/// Normalized host from a URL authority or bare `host[:port]`:
/// lowercased, brackets/port/trailing dot stripped. `None` for
/// userinfo (`@`), percent-encoding, or malformed authorities —
/// all classic SSRF-filter bypass shapes (#70).
pub(crate) fn oci_normalize_host(authority: &str) -> Option<String> {
    if authority.is_empty() || authority.contains(['@', '%', '\\', ' ', '\t', '\r', '\n', '\0']) {
        return None;
    }
    let host = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: [::1] or [::1]:5000
        let (inside, after) = rest.split_once(']')?;
        if !after.is_empty() && !after.starts_with(':') {
            return None;
        }
        inside
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

pub(crate) fn oci_url_host(url: &str) -> Option<String> {
    let authority = url.split("://").nth(1)?;
    let authority = authority.split(['/', '?', '#']).next().unwrap_or("");
    oci_normalize_host(authority)
}

/// Parse a host as an IP the way curl/inet_aton would, including
/// non-dotted-decimal IPv4 forms: single integer (`2130706433`),
/// hex (`0x7f000001`), octal (`0177.0.0.1`), shorthand (`127.1`,
/// `0`) (#80). `None` for ordinary hostnames.
pub(crate) fn oci_host_ip(host: &str) -> Option<std::net::IpAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Some(match ip {
            std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => std::net::IpAddr::V4(v4),
                None => ip,
            },
            v4 => v4,
        });
    }
    // inet_aton forms: 1-4 dot-separated numeric parts, each decimal,
    // octal (leading 0), or hex (0x). All parts must be numeric, so
    // `123.example.com` is a hostname, not an address.
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let mut values = Vec::new();
    for part in &parts {
        let value = if let Some(hex) = part.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).ok()?
        } else if part.len() > 1 && part.starts_with('0') {
            if !part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            u64::from_str_radix(part, 8).ok()?
        } else {
            if !part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()?
        };
        values.push(value);
    }
    let n = values.len();
    // Leading parts are single octets; the last part fills the rest.
    if values[..n - 1].iter().any(|v| *v > 0xff) {
        return None;
    }
    let last_bits = 8 * (5 - n) as u32;
    if values[n - 1] >= (1u64 << last_bits) {
        return None;
    }
    let mut addr: u32 = values[n - 1] as u32;
    for (i, v) in values[..n - 1].iter().enumerate() {
        addr |= (*v as u32) << (24 - 8 * i);
    }
    Some(std::net::IpAddr::V4(std::net::Ipv4Addr::from(addr)))
}

/// True for inet_aton IPv4 forms that are not strict dotted-decimal
/// (`2130706433`, `0x7f000001`, `0177.0.0.1`, `127.1`, `0`): curl
/// connects to the address while naive parsers see a hostname (#80).
pub(crate) fn oci_host_is_nonstandard_numeric(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_err()
        && matches!(oci_host_ip(host), Some(std::net::IpAddr::V4(_)))
}

/// Link-local / cloud-metadata hosts: blocked even under
/// `plain_http`, so a server-supplied realm/redirect cannot reach
/// IMDS from a local-registry session (#80).
pub(crate) fn oci_host_is_metadata(host: &str) -> bool {
    if host == "metadata.google.internal" {
        return true;
    }
    match oci_host_ip(host) {
        Some(std::net::IpAddr::V4(v4)) => v4.is_link_local(), // 169.254.0.0/16
        Some(std::net::IpAddr::V6(v6)) => {
            (v6.segments()[0] & 0xffc0) == 0xfe80 // fe80::/10
                || v6 == "fd00:ec2::254".parse::<std::net::Ipv6Addr>().unwrap()
        }
        None => false,
    }
}

/// Loopback / link-local / cloud-metadata hosts that must never be
/// reached via a server-supplied OCI URL (realm, redirect) (#70).
pub(crate) fn oci_host_is_internal(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host == "metadata.google.internal" {
        return true;
    }
    let Some(ip) = oci_host_ip(host) else {
        return false;
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()          // 127.0.0.0/8
                || v4.is_unspecified() // 0.0.0.0
                || v4.octets()[0] == 0 // 0.0.0.0/8 "this host"
                || v4.is_link_local() // 169.254.0.0/16 incl. IMDS/ECS
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // fe80::/10
                || v6 == "fd00:ec2::254".parse::<std::net::Ipv6Addr>().unwrap()
        }
    }
}

pub(crate) fn oci_validate_url(url: &str, plain_http: bool) -> Result<()> {
    if url.contains(['\r', '\n', '\0', ' ', '\t', '\\']) {
        bail!("Error: refusing malformed OCI URL");
    }
    let lower = url.to_ascii_lowercase();
    let ok = if plain_http {
        lower.starts_with("https://") || lower.starts_with("http://")
    } else {
        lower.starts_with("https://")
    };
    if !ok {
        bail!("Error: refusing non-HTTPS OCI URL: {url}");
    }
    let Some(host) = oci_url_host(url) else {
        bail!("Error: refusing OCI URL with malformed/userinfo host: {url}");
    };
    // #80: reject inet_aton shorthand/hex/octal IPv4 outright.
    if oci_host_is_nonstandard_numeric(&host) {
        bail!("Error: refusing OCI URL with nonstandard numeric host: {host}");
    }
    // #80: IMDS/link-local blocked even under plain_http.
    if oci_host_is_metadata(&host) {
        bail!("Error: refusing OCI URL to metadata host: {host}");
    }
    // Block obvious SSRF targets unless plain_http (local registry).
    if !plain_http && oci_host_is_internal(&host) {
        bail!("Error: refusing OCI URL to internal host: {host}");
    }
    Ok(())
}

/// May registry Basic credentials be sent to this token realm?
/// Only the registry host itself or a sibling under the same
/// registrable domain (registry-1.docker.io -> auth.docker.io).
/// Anything else gets an anonymous token request (#70).
pub(crate) fn oci_realm_trusted(registry_host: &str, realm_url: &str) -> bool {
    let (Some(registry), Some(realm)) =
        (oci_normalize_host(registry_host), oci_url_host(realm_url))
    else {
        return false;
    };
    if registry == realm {
        return true;
    }
    // #80: multi-tenant public suffixes — a sibling subdomain is a
    // different tenant, so only the exact host (above) is trusted.
    const MULTI_TENANT: &[&str] = &[
        "azurecr.io",
        "gcr.io",
        "pkg.dev",
        "ocir.io",
        "amazonaws.com",
        "googleapis.com",
        "cloudfront.net",
        "digitaloceanspaces.com",
        "linodeobjects.com",
        "blob.core.windows.net",
        "cloudapp.azure.com",
        "azurewebsites.net",
        "herokuapp.com",
        "github.io",
        "gitlab.io",
        "netlify.app",
        "vercel.app",
        "fly.dev",
        "workers.dev",
        "r2.dev",
    ];
    let multi_tenant = |host: &str| {
        MULTI_TENANT
            .iter()
            .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
    };
    if multi_tenant(&registry) || multi_tenant(&realm) {
        return false;
    }
    // IP literals have no registrable domain.
    if registry.parse::<std::net::IpAddr>().is_ok() || realm.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    fn registrable(host: &str) -> Option<String> {
        let labels: Vec<&str> = host.split('.').collect();
        if labels.len() < 2 {
            return None;
        }
        // Common two-level public suffixes: registrable is 3 labels.
        const TWO_LEVEL: &[&str] = &[
            "co.uk", "org.uk", "com.au", "net.au", "co.jp", "com.br", "com.cn", "co.in", "com.mx",
            "co.nz", "co.za", "com.sg",
        ];
        let last2 = labels[labels.len() - 2..].join(".");
        let take = if TWO_LEVEL.contains(&last2.as_str()) {
            3
        } else {
            2
        };
        (labels.len() >= take).then(|| labels[labels.len() - take..].join("."))
    }
    match (registrable(&registry), registrable(&realm)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

pub(crate) fn oci_http_get_proto(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    plain_http: bool,
) -> Result<HttpResponse> {
    oci_validate_url(url, plain_http)?;
    // #70: curl -K reads newline-delimited directives; a header
    // name/value with CR/LF/NUL would inject arbitrary config.
    for (name, value) in headers {
        if name.is_empty()
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            || value.contains(['\r', '\n', '\0'])
        {
            bail!("Error: refusing OCI request with malformed header");
        }
    }
    // Private random dir: header/body files can carry auth material
    // and must not be predictable or shared (#65).
    let dir_guard = crate::fsutil::private_temp_dir("helm-oci")?;
    let header_file = dir_guard.path().join("headers");
    let body_file = dir_guard.path().join("body");
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "-sS",
        "--max-time",
        "120",
        "--max-filesize",
        &max_bytes.to_string(),
        "-D",
        &header_file.to_string_lossy(),
        "-o",
        &body_file.to_string_lossy(),
        "-w",
        "%{http_code}",
    ]);
    // Headers (incl. Authorization) via curl config on stdin, never argv
    // (visible in ps / /proc/<pid>/cmdline).
    cmd.args([
        "--proto",
        if plain_http { "=https,http" } else { "=https" },
        "-K",
        "-",
    ]);
    cmd.args(["--", url]);
    cmd.env_remove("KUBE_OXIDE_TOKEN");
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("Error: running curl for {url}: {e}"))?;
    {
        let mut stdin = child.stdin.take().unwrap();
        for (name, value) in headers {
            let esc = value.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = writeln!(stdin, "header = \"{name}: {esc}\"");
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| anyhow::anyhow!("Error: running curl for {url}: {e}"))?;
    if !output.status.success() {
        bail!(
            "Error: fetching {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let status: u32 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    let headers = std::fs::read_to_string(&header_file).unwrap_or_default();
    let body = std::fs::read(&body_file).unwrap_or_default();
    drop(dir_guard);
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

pub(crate) fn url_query_escape(value: &str) -> String {
    value
        .chars()
        .flat_map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => vec![c],
            _ => format!("%{:02X}", c as u32).chars().collect(),
        })
        .collect()
}

/// Stored registry credentials from `helm registry login`
/// (~/.config/helm/registry/config.json, Docker config format).
pub(crate) fn oci_stored_auth(host: &str) -> Option<String> {
    let config_home = std::env::var("HELM_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_default();
            PathBuf::from(home).join(".config/helm")
        });
    let text = std::fs::read_to_string(config_home.join("registry/config.json")).ok()?;
    let config: Value = serde_json::from_str(&text).ok()?;
    let auths = config.get("auths")?.as_object()?;
    for key in [host, &format!("https://{host}"), &format!("http://{host}")] {
        if let Some(auth) = auths
            .get(key)
            .and_then(|v| v.get("auth"))
            .and_then(|v| v.as_str())
        {
            return Some(auth.to_string());
        }
    }
    None
}

/// Extract `name="value"` from a WWW-Authenticate challenge,
/// matching `name` only at a parameter boundary (start, or after
/// whitespace/comma/semicolon) so `xrealm=` cannot spoof `realm=`
/// (#80).
pub(crate) fn oci_challenge_field(challenge: &str, name: &str) -> Option<String> {
    let bytes = challenge.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip to a parameter boundary.
        if i > 0 && !matches!(bytes[i - 1], b' ' | b'\t' | b',' | b';') {
            i += 1;
            continue;
        }
        let rest = &challenge[i..];
        if let Some(after_name) = rest.strip_prefix(name) {
            let after_name = after_name.trim_start_matches([' ', '\t']);
            if let Some(quoted) = after_name.strip_prefix('=') {
                let quoted = quoted.trim_start_matches([' ', '\t']);
                if let Some(value) = quoted.strip_prefix('"') {
                    let end = value.find('"')?;
                    return Some(value[..end].to_string());
                }
            }
        }
        i += 1;
    }
    None
}

pub(crate) struct OciClient {
    host: String,
    base: String,
    repository: String,
    bearer: Option<String>,
    basic: Option<String>, // base64 user:pass
    plain_http: bool,
}

impl OciClient {
    fn get(&mut self, url: &str, accept: &str, max_bytes: u64) -> Result<HttpResponse> {
        let auth_header;
        let mut headers: Vec<(&str, &str)> = vec![("Accept", accept)];
        if let Some(token) = &self.bearer {
            auth_header = format!("Bearer {token}");
            headers.push(("Authorization", &auth_header));
        } else if let Some(basic) = &self.basic {
            auth_header = format!("Basic {basic}");
            headers.push(("Authorization", &auth_header));
        }
        let resp = oci_http_get_proto(url, &headers, max_bytes, self.plain_http)?;
        if resp.status != 401 {
            return Ok(resp);
        }
        // Anonymous (or basic-auth) token flow: parse WWW-Authenticate.
        let challenge = resp.header("www-authenticate").unwrap_or_default();
        let field = |name: &str| oci_challenge_field(&challenge, name);
        let Some(realm) = field("realm") else {
            return Ok(resp);
        };
        let mut token_url = realm;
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
        let token_resp =
            oci_http_get_proto(&token_url, &token_headers, 1024 * 1024, self.plain_http)?;
        if token_resp.status != 200 {
            bail!(
                "Error: registry token request failed (HTTP {}) for {}",
                token_resp.status,
                self.repository
            );
        }
        let token_json: Value = serde_json::from_slice(&token_resp.body)
            .map_err(|e| anyhow::anyhow!("Error: parsing registry token response: {e}"))?;
        let token = token_json
            .get("token")
            .or_else(|| token_json.get("access_token"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Error: registry token response has no token"))?;
        self.bearer = Some(token.to_string());
        let auth = format!("Bearer {token}");
        oci_http_get_proto(
            url,
            &[("Accept", accept), ("Authorization", &auth)],
            max_bytes,
            self.plain_http,
        )
    }

    /// GET following redirects without forwarding credentials.
    fn get_follow(&mut self, url: &str, accept: &str, max_bytes: u64) -> Result<HttpResponse> {
        let mut resp = self.get(url, accept, max_bytes)?;
        for _ in 0..5 {
            if !(300..400).contains(&resp.status) {
                return Ok(resp);
            }
            let Some(location) = resp.header("location") else {
                return Ok(resp);
            };
            oci_validate_url(&location, self.plain_http)?;
            resp =
                oci_http_get_proto(&location, &[("Accept", accept)], max_bytes, self.plain_http)?;
        }
        Ok(resp)
    }
}

const OCI_MANIFEST_ACCEPT: &str = "application/vnd.oci.image.manifest.v1+json, \
    application/vnd.oci.image.index.v1+json, \
    application/vnd.docker.distribution.manifest.v2+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.cncf.helm.chart.manifest.v1+json";

/// Pull a chart from an OCI registry and load it.
pub fn load_oci_chart(chart_ref: &str, opts: &OciOpts) -> Result<Chart> {
    let parsed = parse_oci_ref(chart_ref)?;
    let plain = opts.plain_http
        || oci_normalize_host(&parsed.host)
            .map(|h| {
                h == "localhost"
                    || h.ends_with(".localhost")
                    || h.parse::<std::net::IpAddr>()
                        .map(|ip| ip.is_loopback())
                        .unwrap_or(false)
            })
            .unwrap_or(false);
    let scheme = if plain { "http" } else { "https" };
    let basic = match (&opts.username, &opts.password) {
        (Some(user), Some(pass)) => Some(b64_encode(format!("{user}:{pass}").as_bytes())),
        _ => oci_stored_auth(&parsed.host),
    };
    let mut client = OciClient {
        host: parsed.host.clone(),
        base: format!("{scheme}://{}/v2/{}", parsed.host, parsed.repository),
        repository: parsed.repository.clone(),
        bearer: None,
        basic,
        plain_http: plain,
    };
    let reference = match opts.version.clone().or(parsed.reference) {
        Some(reference) => reference,
        None => {
            // No tag: pick the highest semver-ish tag, like `helm pull`
            // resolving the latest chart version.
            let url = format!("{}/tags/list?n=1000", client.base);
            let resp = client.get(&url, "application/json", 4 * 1024 * 1024)?;
            if resp.status != 200 {
                bail!(
                    "Error: listing tags for {chart_ref} failed (HTTP {}); specify --version",
                    resp.status
                );
            }
            let json: Value = serde_json::from_slice(&resp.body).unwrap_or(json!({}));
            let mut tags: Vec<String> = json
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|tags| {
                    tags.iter()
                        .filter_map(|t| t.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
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
    let mut manifest_ref = reference.clone();
    let mut visited_manifests = std::collections::HashSet::new();
    let manifest = loop {
        // #70: bound index resolution; a cycle A->B->A must not loop.
        if !visited_manifests.insert(manifest_ref.clone()) || visited_manifests.len() > 4 {
            bail!("Error: OCI manifest index cycle or too deep for {chart_ref}");
        }
        let url = format!("{}/manifests/{manifest_ref}", client.base);
        let resp = client.get(&url, OCI_MANIFEST_ACCEPT, 16 * 1024 * 1024)?;
        if resp.status != 200 {
            bail!(
                "Error: fetching manifest {chart_ref}:{reference} failed (HTTP {}): {}",
                resp.status,
                String::from_utf8_lossy(&resp.body).trim()
            );
        }
        let json: Value = serde_json::from_slice(&resp.body)
            .map_err(|e| anyhow::anyhow!("Error: parsing OCI manifest: {e}"))?;
        if let Some(manifests) = json.get("manifests").and_then(|v| v.as_array()) {
            let digest = manifests
                .first()
                .and_then(|m| m.get("digest"))
                .and_then(|v| v.as_str())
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
        break json;
    };
    let layers = manifest
        .get("layers")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let layer = layers
        .iter()
        .find(|l| {
            l.get("mediaType")
                .and_then(|v| v.as_str())
                .map(|m| m.contains("helm.chart.content"))
                .unwrap_or(false)
        })
        .or_else(|| {
            layers.iter().find(|l| {
                l.get("mediaType")
                    .and_then(|v| v.as_str())
                    .map(|m| m.contains("tar+gzip") || m.contains("tar.gzip"))
                    .unwrap_or(false)
            })
        })
        .ok_or_else(|| {
            anyhow::anyhow!("Error: no Helm chart layer in OCI manifest for {chart_ref}")
        })?;
    let digest = layer
        .get("digest")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Error: OCI chart layer has no digest"))?
        .to_string();
    // #80: validate digest format BEFORE fetching with credentials,
    // so a hostile manifest cannot steer the request path.
    let expected = digest
        .strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| {
            anyhow::anyhow!("Error: unsupported OCI layer digest {digest} for {chart_ref}")
        })?
        .to_ascii_lowercase();
    let url = format!("{}/blobs/{digest}", client.base);
    let resp = client.get_follow(&url, "application/octet-stream", 100 * 1024 * 1024)?;
    if resp.status != 200 {
        bail!(
            "Error: downloading chart layer for {chart_ref} failed (HTTP {})",
            resp.status
        );
    }
    {
        use sha2::Digest;
        let actual: String = sha2::Sha256::digest(&resp.body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if actual != expected {
            bail!("Error: chart layer digest verification failed for {chart_ref}");
        }
    }
    // Unpack from the verified in-memory layer bytes (#76).
    load_chart_bytes(&resp.body)
}
