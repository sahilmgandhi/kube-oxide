//! OCI registry chart pull (oci://host/repo/chart[:tag]), split
//! from helm.rs (#87).

use super::{Chart, b64_encode};
use anyhow::{Result, bail};
use serde_json::{Value, json};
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

/// A tag (`v1.2.3`, max 128 chars) or `sha256:<64 hex>` digest.
/// Both are interpolated into credentialed request paths, so
/// traversal/query shapes are refused outright.
pub(crate) fn oci_validate_reference(reference: &str) -> Result<()> {
    if let Some(hex) = reference.strip_prefix("sha256:") {
        if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(());
        }
        bail!("Error: invalid OCI digest reference: {reference}");
    }
    let valid = !reference.is_empty()
        && reference.len() <= 128
        && reference
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && reference
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !valid {
        bail!("Error: invalid OCI tag reference: {reference}");
    }
    Ok(())
}

fn oci_validate_repository(repository: &str) -> Result<()> {
    // Each component: lowercase alnum start/end, `._-` inside.
    // Empty/`.`/`..` components would steer the credentialed
    // /v2/<repo>/... request to another path on the registry.
    let valid = !repository.is_empty()
        && repository.split('/').all(|component| {
            !component.is_empty()
                && component
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
                && component
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && component
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        });
    if !valid {
        bail!("Error: invalid OCI repository: {repository}");
    }
    Ok(())
}

pub(crate) fn oci_validate_host_port(host: &str) -> Result<()> {
    let Some(normalized) = oci_normalize_host(host) else {
        bail!("Error: invalid OCI registry host: {host}");
    };
    let port = if let Some(rest) = host.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            bail!("Error: invalid OCI registry host: {host}");
        };
        if inside.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("Error: invalid OCI registry host: {host}");
        }
        after.strip_prefix(':')
    } else {
        host.split_once(':').map(|(_, port)| port)
    };
    if let Some(port) = port
        && port.parse::<u16>().map(|p| p == 0).unwrap_or(true)
    {
        bail!("Error: invalid OCI registry port: {host}");
    }
    if normalized
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || ".-_:".contains(c)))
    {
        bail!("Error: invalid OCI registry host: {host}");
    }
    // Hostname labels: no empty labels (`a..b`) or leading/
    // trailing hyphens, which resolvers/TLS treat inconsistently.
    if normalized.parse::<std::net::IpAddr>().is_err()
        && normalized
            .split('.')
            .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        bail!("Error: invalid OCI registry host: {host}");
    }
    Ok(())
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
    oci_validate_host_port(host)?;
    // Digest form: repo@sha256:<hex>
    let (repository, reference) = if let Some((repo, digest)) = path.split_once('@') {
        (repo.to_string(), Some(digest.to_string()))
    } else {
        // Tag form: repo:tag — the colon must be after the last
        // slash so a registry port is not mistaken for a tag.
        match path.rfind(':') {
            Some(idx) if idx > path.rfind('/').unwrap_or(0) => {
                (path[..idx].to_string(), Some(path[idx + 1..].to_string()))
            }
            _ => (path.to_string(), None),
        }
    };
    oci_validate_repository(&repository)?;
    if let Some(reference) = &reference {
        oci_validate_reference(reference)?;
    }
    Ok(OciRef {
        host: host.to_string(),
        repository,
        reference,
    })
}

pub(crate) type HttpResponse = crate::http_client::Response;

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

/// Parse a host as an IP the way inet_aton would, including
/// non-dotted-decimal IPv4 forms: single integer (`2130706433`),
/// hex (`0x7f000001`), octal (`0177.0.0.1`), shorthand (`127.1`,
/// `0`) (#80). `None` for ordinary hostnames.
pub(crate) fn oci_host_ip(host: &str) -> Option<std::net::IpAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        // Mapped/compatible/translated/NAT64 forms classify as
        // the embedded IPv4 (`[::127.0.0.1]` reaches loopback).
        return Some(crate::http_client::normalize_ip(ip));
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
        let value = if part.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")) {
            let hex = &part[2..];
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
    if matches!(
        host,
        "metadata.google.internal" | "metadata" | "instance-data"
    ) {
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
    if host == "localhost" || host.ends_with(".localhost") || oci_host_is_metadata(host) {
        return true;
    }
    // Shared classifier with the HTTP layer (loopback/private/
    // link-local/CGNAT/ULA/reserved/embedded-IPv4 forms).
    oci_host_ip(host).is_some_and(crate::http_client::ip_is_internal)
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
        bail!(
            "Error: refusing non-HTTPS OCI URL: {}",
            crate::util::redact_url(url)
        );
    }
    let Some(host) = oci_url_host(url) else {
        bail!(
            "Error: refusing OCI URL with malformed/userinfo host: {}",
            crate::util::redact_url(url)
        );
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
/// Explicit or scheme-default port of a URL / host[:port].
fn oci_authority_port(authority: &str, default: u16) -> Option<u16> {
    let port = if let Some(rest) = authority.strip_prefix('[') {
        let (_, after) = rest.split_once(']')?;
        after.strip_prefix(':')
    } else {
        authority.split_once(':').map(|(_, port)| port)
    };
    match port {
        Some(port) => port.parse().ok().filter(|p| *p != 0),
        None => Some(default),
    }
}

/// Private / multi-tenant public suffixes: the label under one
/// of these is a different tenant/operator, so registry
/// credentials may only go to the exact same host, never a
/// sibling. This is the private section of the Public Suffix
/// List in spirit, curated for hosting/registry/storage/CDN
/// suffixes (no PSL crate is vendored and the full list is
/// ~10k entries); anything missed still has to pass the
/// registrable-domain check below, and exact-host realms are
/// always allowed. Failing closed here only costs an anonymous
/// token request, never a credential leak.
fn oci_is_multi_tenant_suffix(host: &str) -> bool {
    const MULTI_TENANT: &[&str] = &[
        // Registries / artifact hosts, tenant per subdomain.
        "azurecr.io",
        "gcr.io",
        "pkg.dev",
        "ocir.io",
        "jfrog.io",
        "artifactoryonline.com",
        "packagecloud.io",
        "gemfury.com",
        "ecr.aws",
        // Cloud tenant suffixes.
        "amazonaws.com",
        "on.aws",
        "cloudfront.net",
        "amplifyapp.com",
        "elasticbeanstalk.com",
        "googleapis.com",
        "googleusercontent.com",
        "appspot.com",
        "run.app",
        "web.app",
        "firebaseapp.com",
        "firebaseio.com",
        "cloudfunctions.net",
        "azure.com",
        "windows.net",
        "core.windows.net",
        "cloudapp.azure.com",
        "azurewebsites.net",
        "azurecontainer.io",
        "azurestaticapps.net",
        "azure-api.net",
        "azureedge.net",
        "azurefd.net",
        "trafficmanager.net",
        "cloudapp.net",
        "digitaloceanspaces.com",
        "ondigitalocean.app",
        "linodeobjects.com",
        "vultrusercontent.com",
        "vultrobjects.com",
        // App hosting / PaaS / tunnels / dynamic DNS.
        "herokuapp.com",
        "herokudns.com",
        "netlify.app",
        "netlify.com",
        "vercel.app",
        "now.sh",
        "pages.dev",
        "workers.dev",
        "r2.dev",
        "trycloudflare.com",
        "cfargotunnel.com",
        "cloudflarestorage.com",
        "firebasestorage.app",
        "github.dev",
        "gitpod.io",
        "hf.space",
        "streamlit.app",
        "cloudflareaccess.com",
        "fly.dev",
        "fly.io",
        "render.com",
        "onrender.com",
        "railway.app",
        "up.railway.app",
        "koyeb.app",
        "zeabur.app",
        "cyclic.app",
        "deta.app",
        "deta.dev",
        "glitch.me",
        "repl.co",
        "replit.dev",
        "replit.app",
        "deno.dev",
        "deno.net",
        "surge.sh",
        "ngrok.io",
        "ngrok.app",
        "ngrok-free.app",
        "loca.lt",
        "serveo.net",
        "localhost.run",
        "tunnelmole.net",
        "pinggy.link",
        "duckdns.org",
        "no-ip.com",
        "no-ip.org",
        "dynu.com",
        "afraid.org",
        "dyndns.org",
        "homeip.net",
        // Pages / blogs / site builders, tenant per subdomain.
        "github.io",
        "gitlab.io",
        "bitbucket.io",
        "codeberg.page",
        "pages.sr.ht",
        "sourceforge.net",
        "blogspot.com",
        "wordpress.com",
        "tumblr.com",
        "typepad.com",
        "livejournal.com",
        "dreamhosters.com",
        "pantheonsite.io",
        "platform.sh",
        "wpengine.com",
        "kinsta.cloud",
        "myshopify.com",
        "squarespace.com",
        "wixsite.com",
        "weebly.com",
        "strikingly.com",
        "cargo.site",
        "framer.website",
        "webflow.io",
        "notion.site",
        "gitbook.io",
        "readthedocs.io",
        "rtfd.io",
        "neocities.org",
        "bearblog.dev",
        "micro.blog",
        "write.as",
        "omg.lol",
        "ghost.io",
        "substack.com",
        "beehiiv.com",
        // SaaS tenants.
        "atlassian.net",
        "jira.com",
        "zendesk.com",
        "freshdesk.com",
        "salesforce.com",
        "force.com",
        "service-now.com",
        "slack.com",
        "auth0.com",
        "okta.com",
        "onelogin.com",
        "supabase.co",
        "supabase.in",
        "convex.cloud",
        "convex.site",
        "clerk.accounts.dev",
        "odoo.com",
        "bubbleapps.io",
        "softr.app",
        "glide.page",
        "adalo.com",
        "pythonanywhere.com",
        "alwaysdata.net",
        // CDN customer suffixes.
        "b-cdn.net",
        "fastly.net",
        "akamaiedge.net",
        "edgekey.net",
        "akamaized.net",
        "stackpathcdn.com",
        "edgecastcdn.net",
        "bunnycdn.com",
        "gcdn.co",
    ];
    MULTI_TENANT
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

/// Number of trailing labels that form the public suffix of
/// `host` (PSL algorithm, curated): wildcard suffixes
/// (`*.sch.uk`, `*.kawasaki.jp`, `*.bd`), ccTLD second-level
/// suffixes (`co.uk`, `com.au`, `gob.mx`, state/province
/// suffixes under `.us`/`.cn`/`.in`), CentralNic-style private
/// suffixes (`uk.com`, `com.de`), else just the TLD.
fn oci_public_suffix_labels(host: &str) -> usize {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return labels.len();
    }
    let last2 = labels[labels.len() - 2..].join(".");
    // Wildcard public suffixes: `<label>.sch.uk` itself is a
    // public suffix, so the registrable domain is 4 labels.
    const WILDCARD: &[&str] = &[
        "sch.uk",
        "kawasaki.jp",
        "kitakyushu.jp",
        "kobe.jp",
        "nagoya.jp",
        "sapporo.jp",
        "sendai.jp",
        "yokohama.jp",
    ];
    if WILDCARD.contains(&last2.as_str()) {
        return 3;
    }
    // US locality suffixes: k12/cc/lib/dst.<state>.us.
    if labels.len() >= 4
        && labels[labels.len() - 1] == "us"
        && labels[labels.len() - 2].len() == 2
        && matches!(labels[labels.len() - 3], "k12" | "cc" | "lib" | "dst")
    {
        return 3;
    }
    // Wildcard ccTLDs: every second-level label is a suffix.
    const WILDCARD_TLD: &[&str] = &["bd", "ck", "er", "fk", "gu", "kh", "mm", "np", "pg", "sb"];
    if WILDCARD_TLD.contains(&labels[labels.len() - 1]) {
        return 2;
    }
    // Curated two-level suffixes the generic rule below misses.
    const TWO_LEVEL: &[&str] = &[
        "asn.au",
        "csiro.au",
        "id.au",
        "co.com",
        "com.de",
        "com.se",
        "de.com",
        "eu.com",
        "gb.com",
        "gb.net",
        "hu.com",
        "jpn.com",
        "kr.com",
        "no.com",
        "qc.com",
        "ru.com",
        "sa.com",
        "se.com",
        "uk.com",
        "uk.net",
        "us.com",
        "uy.com",
        "za.com",
        "ar.com",
        "br.com",
        "cn.com",
        "gr.com",
        "in.net",
        "mex.com",
        "ae.org",
        "africa.com",
        "cd.com",
        "bg.com",
        "nhs.uk",
        "police.uk",
        "mod.uk",
        "parliament.uk",
        "ltd.uk",
        "plc.uk",
        "govt.nz",
        "health.nz",
        "iwi.nz",
        "maori.nz",
        "mil.nz",
        "parliament.nz",
        "cri.nz",
        "geek.nz",
        "gen.nz",
        "kiwi.nz",
        "school.nz",
        "nsw.au",
        "vic.au",
        "qld.au",
        "sa.au",
        "wa.au",
        "tas.au",
        "nt.au",
        "act.au",
    ];
    if TWO_LEVEL.contains(&last2.as_str()) {
        return 2;
    }
    // Generic ccSLD: <known second-level label>.<ccTLD>, plus
    // state/province codes under .us/.cn/.in. Where such a
    // name is in fact one registrant's domain (com.de), this
    // fails closed: a sibling realm gets no credentials.
    const CC_SLD: &[&str] = &[
        "ac", "ad", "av", "bel", "biz", "co", "com", "desa", "dr", "ed", "edu", "firm", "gen",
        "go", "gob", "gov", "govt", "gr", "ind", "info", "int", "lg", "me", "mil", "my", "name",
        "ne", "net", "nom", "or", "org", "pe", "pol", "ponpes", "pro", "sch", "school", "sc",
        "tsk", "web",
    ];
    let tld = labels[labels.len() - 1];
    let sld = labels[labels.len() - 2];
    if tld.len() == 2
        && (CC_SLD.contains(&sld) || (matches!(tld, "us" | "cn" | "in") && sld.len() == 2))
    {
        return 2;
    }
    1
}

/// Registrable domain (public suffix + one label), or `None`
/// when `host` is itself a public suffix / single label.
fn oci_registrable_domain(host: &str) -> Option<String> {
    let labels: Vec<&str> = host.split('.').collect();
    let take = oci_public_suffix_labels(host) + 1;
    (labels.len() >= take).then(|| labels[labels.len() - take..].join("."))
}

/// Well-known auth host for a registry whose token realm is on
/// a different registrable domain than the registry host.
fn oci_well_known_auth_host(registry: &str, realm: &str) -> bool {
    matches!(
        registry,
        "docker.io"
            | "index.docker.io"
            | "registry.docker.io"
            | "registry-1.docker.io"
            | "hub.docker.com"
            | "registry.hub.docker.com"
    ) && realm == "auth.docker.io"
}

pub(crate) fn oci_realm_trusted(registry_host: &str, realm_url: &str) -> bool {
    let (Some(registry), Some(realm)) =
        (oci_normalize_host(registry_host), oci_url_host(realm_url))
    else {
        return false;
    };
    // Port must match too: a same-domain realm on another port
    // is a different service and must not receive credentials.
    // A registry without an explicit port means the scheme
    // default, so the realm must use its own scheme default.
    let realm_authority = realm_url
        .split("://")
        .nth(1)
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    let realm_default = if realm_url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        443
    } else {
        80
    };
    let (Some(registry_port), Some(realm_port)) = (
        oci_authority_port(registry_host, realm_default),
        oci_authority_port(realm_authority, realm_default),
    ) else {
        return false;
    };
    if registry_port != realm_port {
        return false;
    }
    if registry == realm || oci_well_known_auth_host(&registry, &realm) {
        return true;
    }
    // Multi-tenant public suffixes: a sibling subdomain is a
    // different tenant, so only the exact host (above) is
    // trusted, even under the same tenant label.
    if oci_is_multi_tenant_suffix(&registry) || oci_is_multi_tenant_suffix(&realm) {
        return false;
    }
    // IP literals have no registrable domain.
    if registry.parse::<std::net::IpAddr>().is_ok() || realm.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    match (
        oci_registrable_domain(&registry),
        oci_registrable_domain(&realm),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

pub(crate) async fn oci_http_get_proto(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    plain_http: bool,
) -> Result<HttpResponse> {
    oci_http_get_vetted(url, headers, max_bytes, plain_http, !plain_http).await
}

/// Like `oci_http_get_proto`, but the caller decides private-DNS
/// vetting: server-supplied URLs (redirect hops, token realms)
/// that leave the registry origin are vetted even under
/// `plain_http`, so a hostname resolving to loopback/LAN cannot
/// be reached from a local-registry session.
pub(crate) async fn oci_http_get_vetted(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    plain_http: bool,
    block_private_dns: bool,
) -> Result<HttpResponse> {
    oci_validate_url(url, plain_http)?;
    for (name, value) in headers {
        if name.is_empty()
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            || value.contains(['\r', '\n', '\0'])
        {
            bail!("Error: refusing OCI request with malformed header");
        }
    }
    // In-process hyper/rustls (#83): redirects are NOT followed
    // here; callers handle 3xx so credentials are never forwarded
    // to a redirect target (e.g. S3 blob storage).
    crate::http_client::get(
        url,
        headers,
        &crate::http_client::Options {
            max_bytes,
            timeout: std::time::Duration::from_secs(120),
            allow_http: plain_http,
            block_private_dns,
        },
    )
    .await
}

pub(crate) fn url_query_escape(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Stored registry credentials from `helm registry login`
/// (~/.config/helm/registry/config.json, Docker config format).
/// Scheme is part of what the user logged in to: an
/// `https://`-keyed credential must not go over plain HTTP
/// (and vice versa), and a bare-host key (what
/// `helm registry login <host>` writes, with no scheme) must
/// not go over plain HTTP either, except to loopback/localhost
/// where plain HTTP is the local-registry login shape.
pub(crate) async fn oci_stored_auth(host: &str, plain_http: bool) -> Option<String> {
    // No absolute HOME: do not read registry credentials from
    // a cwd-relative `.config/helm` a checkout could plant.
    let config_home = match std::env::var("HELM_CONFIG_HOME") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => crate::util::home_dir()?.join(".config/helm"),
    };
    // Capped read: the config lives in a user-writable dir and
    // a planted/huge file must not be buffered whole.
    let file = tokio::fs::File::open(config_home.join("registry/config.json"))
        .await
        .ok()?;
    if file.metadata().await.map(|m| m.len()).unwrap_or(u64::MAX) > 16 * 1024 * 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    use tokio::io::AsyncReadExt;
    file.take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    let config: Value = serde_json::from_slice(&bytes).ok()?;
    oci_stored_auth_from(&config, host, plain_http)
}

fn oci_stored_auth_from(config: &Value, host: &str, plain_http: bool) -> Option<String> {
    let auths = config.get("auths")?.as_object()?;
    let target_host = oci_normalize_host(host)?;
    let default_port = if plain_http { 80 } else { 443 };
    let target_port = oci_authority_port(host, default_port)?;
    let loopback = target_host == "localhost"
        || target_host.ends_with(".localhost")
        || oci_host_ip(&target_host).is_some_and(|ip| ip.is_loopback());
    // Scheme-keyed entries beat bare-host entries; within a
    // class the first match wins (keys are unique authorities
    // after normalization in any config Helm writes).
    let mut best: Option<(u8, String)> = None;
    for (key, entry) in auths {
        let Some(auth) = entry
            .get("auth")
            .and_then(|v| v.as_str())
            .filter(|auth| !auth.is_empty())
        else {
            continue;
        };
        let (priority, authority) = if let Some((scheme, rest)) = key.split_once("://") {
            let scheme_ok = if plain_http {
                scheme.eq_ignore_ascii_case("http")
            } else {
                scheme.eq_ignore_ascii_case("https")
            };
            if !scheme_ok {
                continue;
            }
            let (authority, path) = match rest.split_once('/') {
                Some((authority, path)) => (authority, path),
                None => (rest, ""),
            };
            if !path.is_empty() {
                continue;
            }
            (2, authority)
        } else {
            // Bare host: no scheme was recorded at login, so
            // only HTTPS (or loopback plain HTTP) may use it.
            if plain_http && !loopback {
                continue;
            }
            let (authority, path) = match key.split_once('/') {
                Some((authority, path)) => (authority, path),
                None => (key.as_str(), ""),
            };
            if !path.is_empty() {
                continue;
            }
            (1, authority)
        };
        if oci_normalize_host(authority).as_deref() != Some(target_host.as_str()) {
            continue;
        }
        if oci_authority_port(authority, default_port) != Some(target_port) {
            continue;
        }
        if best.as_ref().is_none_or(|(p, _)| priority > *p) {
            best = Some((priority, auth.to_string()));
        }
    }
    best.map(|(_, auth)| auth)
}

/// Extract `name="value"` from a WWW-Authenticate challenge,
/// matching `name` only at a parameter boundary (start, or after
/// whitespace/comma/semicolon) so `xrealm=` cannot spoof `realm=`
/// (#80).
pub(crate) fn oci_challenge_field(challenge: &str, name: &str) -> Option<String> {
    // Scan parameters, skipping quoted strings so a value like
    // error="x realm=\"https://evil\"" cannot spoof a field.
    // Parameter names are case-insensitive (RFC 9110).
    let bytes = challenge.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        let at_boundary = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b',' | b';');
        if at_boundary {
            let rest = &challenge[i..];
            if rest.len() > name.len()
                && rest
                    .get(..name.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
                && !rest[name.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let after = rest[name.len()..].trim_start_matches([' ', '\t']);
                if let Some(quoted) = after.strip_prefix('=') {
                    let quoted = quoted.trim_start_matches([' ', '\t']);
                    if let Some(value) = quoted.strip_prefix('"') {
                        let mut out = String::new();
                        let mut chars = value.chars();
                        loop {
                            match chars.next()? {
                                '\\' => out.push(chars.next()?),
                                '"' => return Some(out),
                                c => out.push(c),
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Is `url` on the registry's own scheme://host:port authority?
/// Server-supplied URLs (realms, redirects) on any other
/// authority get private-DNS vetting even in plain-http
/// local-registry mode. Scheme and each side's own default port
/// matter: a plain-http registry on `127.0.0.1` (port 80) must
/// not treat `https://127.0.0.1/...` (port 443, a different
/// service) as itself.
fn oci_same_authority(registry_host: &str, plain_http: bool, url: &str) -> bool {
    let (Some(registry), Some(host)) = (oci_normalize_host(registry_host), oci_url_host(url))
    else {
        return false;
    };
    if registry != host {
        return false;
    }
    let url_https = url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if url_https == plain_http {
        return false;
    }
    let authority = url
        .split("://")
        .nth(1)
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    oci_authority_port(registry_host, if plain_http { 80 } else { 443 })
        == oci_authority_port(authority, if url_https { 443 } else { 80 })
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
    async fn get(&mut self, url: &str, accept: &str, max_bytes: u64) -> Result<HttpResponse> {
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
        .await
    }

    /// GET following redirects without forwarding credentials.
    async fn get_follow(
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

const OCI_MANIFEST_ACCEPT: &str = "application/vnd.oci.image.manifest.v1+json, \
    application/vnd.oci.image.index.v1+json, \
    application/vnd.docker.distribution.manifest.v2+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.cncf.helm.chart.manifest.v1+json";

/// Verify `body` hashes to a `sha256:<hex>` digest reference.
/// A digest-pinned manifest (user `@sha256:...` or an index
/// entry) that is not checked is not pinned at all: a registry
/// or redirect target can substitute a different manifest whose
/// layer then verifies against itself.
fn oci_verify_digest(body: &[u8], digest: &str) -> Result<()> {
    let expected = digest
        .strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow::anyhow!("Error: unsupported OCI digest {digest}"))?
        .to_ascii_lowercase();
    use sha2::Digest;
    let actual: String = sha2::Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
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
    super::load_chart_bytes_async(bytes).await
}

/// Pull a chart archive from an OCI registry, returning the
/// digest-verified `.tgz` bytes (`helm dependency update` saves
/// them into `charts/`; `load_oci_chart` unpacks them).
async fn oci_client_for(parsed: &OciRef, opts: &OciOpts) -> OciClient {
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
    Ok(json
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|tags| {
            tags.iter()
                .filter_map(|t| t.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default())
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
        if let Some(manifests) = json.get("manifests").and_then(|v| v.as_array()) {
            let digest = manifests
                .iter()
                .find(|m| {
                    let attestation = m
                        .get("annotations")
                        .and_then(|a| a.get("vnd.docker.reference.type"))
                        .and_then(|v| v.as_str())
                        == Some("attestation-manifest");
                    let unknown_platform = m
                        .get("platform")
                        .and_then(|p| p.get("architecture"))
                        .and_then(|v| v.as_str())
                        == Some("unknown");
                    !attestation && !unknown_platform
                })
                .or_else(|| manifests.first())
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
    let declared_size = layer.get("size").and_then(|v| v.as_u64());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oci_ref_parsing_and_escaping() {
        let r = parse_oci_ref("oci://registry.example.com:5000/team/chart:1.2.3").unwrap();
        assert_eq!(r.host, "registry.example.com:5000");
        assert_eq!(r.repository, "team/chart");
        assert_eq!(r.reference.as_deref(), Some("1.2.3"));
        let r = parse_oci_ref("oci://ghcr.io/team/chart").unwrap();
        assert_eq!(r.reference, None);
        assert!(parse_oci_ref("https://ghcr.io/team/chart").is_err());
        assert!(parse_oci_ref("oci://ghcr.io/Team/Chart").is_err());
        assert_eq!(url_query_escape("a b/c"), "a%20b%2Fc");
        assert_eq!(
            oci_challenge_field(
                "Bearer realm=\"https://auth.example/token\", service=\"reg\"",
                "service"
            )
            .as_deref(),
            Some("reg")
        );
    }

    #[test]
    fn digest_and_stored_auth_and_authority() {
        // sha256("abc")
        let digest = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(oci_verify_digest(b"abc", digest).is_ok());
        assert!(oci_verify_digest(b"evil", digest).is_err());
        assert!(oci_verify_digest(b"abc", "sha256:xyz").is_err());

        let config = json!({"auths": {
            "https://reg.example.com": {"auth": "aHR0cHM="},
            "http://plain.example.com": {"auth": "cGxhaW4="},
            "bare.example.com": {"auth": "YmFyZQ=="},
            "localhost:5000": {"auth": "bG9jYWw="},
            "127.0.0.1:5000": {"auth": "bG9vcA=="},
            "[::1]:5000": {"auth": "djY="},
            "https://secure.example.com:443": {"auth": "c2VjdXJl"},
        }});
        // https-keyed credential is not sent over plain HTTP.
        assert_eq!(
            oci_stored_auth_from(&config, "reg.example.com", false).as_deref(),
            Some("aHR0cHM=")
        );
        assert_eq!(oci_stored_auth_from(&config, "reg.example.com", true), None);
        // http-keyed credential is explicit plain-HTTP login: it
        // is used over HTTP, never upgraded to an HTTPS request
        // the user did not log in to.
        assert_eq!(
            oci_stored_auth_from(&config, "plain.example.com", true).as_deref(),
            Some("cGxhaW4=")
        );
        assert_eq!(
            oci_stored_auth_from(&config, "plain.example.com", false),
            None
        );
        // Bare-host keys (what `helm registry login <host>`
        // writes) carry no scheme, so they must not leak over
        // plain HTTP to a non-loopback host; HTTPS is fine.
        assert_eq!(
            oci_stored_auth_from(&config, "bare.example.com", false).as_deref(),
            Some("YmFyZQ==")
        );
        assert_eq!(
            oci_stored_auth_from(&config, "bare.example.com", true),
            None
        );
        assert_eq!(
            oci_stored_auth_from(&config, "bare.example.com:5000", true),
            None
        );
        // Loopback/localhost bare keys are the local-registry
        // login shape and stay usable over plain HTTP.
        for (host, auth) in [
            ("localhost:5000", "bG9jYWw="),
            ("127.0.0.1:5000", "bG9vcA=="),
            ("[::1]:5000", "djY="),
        ] {
            assert_eq!(
                oci_stored_auth_from(&config, host, true).as_deref(),
                Some(auth),
                "{host}"
            );
        }
        // Default-port spelling differences still match.
        assert_eq!(
            oci_stored_auth_from(&config, "secure.example.com", false).as_deref(),
            Some("c2VjdXJl")
        );

        assert!(oci_same_authority(
            "localhost:5000",
            true,
            "http://localhost:5000/token"
        ));
        assert!(!oci_same_authority(
            "localhost:5000",
            true,
            "http://localhost:2375/token"
        ));
        assert!(oci_same_authority(
            "reg.example.com",
            false,
            "https://reg.example.com/token"
        ));
        assert!(!oci_same_authority(
            "reg.example.com",
            false,
            "https://auth.example.com/token"
        ));
        // Scheme/default-port confusion: plain-http registry on
        // 127.0.0.1:80 is not the https service on 127.0.0.1:443.
        assert!(!oci_same_authority(
            "127.0.0.1",
            true,
            "https://127.0.0.1/admin"
        ));
        assert!(oci_same_authority(
            "127.0.0.1",
            true,
            "http://127.0.0.1:80/token"
        ));

        // Embedded-IPv4 literals are internal even in plain mode.
        assert!(oci_host_is_internal("::127.0.0.1"));
        assert!(oci_host_is_internal("64:ff9b::7f00:1"));
        assert!(oci_host_is_metadata("64:ff9b::a9fe:a9fe"));
        // Embedded-IPv4 literal forms are refused outright, even
        // in plain-http mode (use the dotted-quad form instead).
        assert!(oci_validate_url("http://[::127.0.0.1]:2375/", true).is_err());
        assert!(oci_validate_url("http://metadata/latest", true).is_err());
        assert!(parse_oci_ref("oci://a..b/team/chart").is_err());
        assert!(parse_oci_ref("oci://-bad.example.com/team/chart").is_err());
    }

    #[test]
    fn realm_trust_public_suffix_gaps() {
        // Two-level public suffixes and multi-tenant hosts where a
        // sibling subdomain is a different operator: registry
        // credentials must not follow the realm there.
        for (registry, realm) in [
            ("registry.example.co.il", "https://auth.evil.co.il/token"),
            ("registry.example.org.au", "https://auth.evil.org.au/token"),
            ("registry.example.com.tw", "https://auth.evil.com.tw/token"),
            ("myreg.ngrok.io", "https://evil.ngrok.io/token"),
            ("myreg.onrender.com", "https://evil.onrender.com/token"),
            ("myreg.myshopify.com", "https://evil.myshopify.com/token"),
            ("myreg.blogspot.com", "https://evil.blogspot.com/token"),
            ("myreg.bitbucket.io", "https://evil.bitbucket.io/token"),
            ("myreg.supabase.co", "https://evil.supabase.co/token"),
            ("myreg.duckdns.org", "https://evil.duckdns.org/token"),
            // Private/multi-tenant suffixes: each tenant label is
            // a different operator.
            ("victim.github.io", "https://evil.github.io/token"),
            (
                "registry.victim.github.io",
                "https://auth.evil.github.io/token",
            ),
            (
                "victim.s3.amazonaws.com",
                "https://evil.s3.amazonaws.com/token",
            ),
            (
                "victim.s3.us-east-1.amazonaws.com",
                "https://evil.s3.us-east-1.amazonaws.com/token",
            ),
            (
                "111.dkr.ecr.us-east-1.amazonaws.com",
                "https://222.dkr.ecr.us-east-1.amazonaws.com/token",
            ),
            ("victim.appspot.com", "https://evil.appspot.com/token"),
            ("victim.herokuapp.com", "https://evil.herokuapp.com/token"),
            (
                "victim.azurewebsites.net",
                "https://evil.azurewebsites.net/token",
            ),
            ("victim.cloudfront.net", "https://evil.cloudfront.net/token"),
            ("victim.netlify.app", "https://evil.netlify.app/token"),
            ("victim.vercel.app", "https://evil.vercel.app/token"),
            ("victim.pages.dev", "https://evil.pages.dev/token"),
            ("victim.workers.dev", "https://evil.workers.dev/token"),
            ("victim.r2.dev", "https://evil.r2.dev/token"),
            (
                "victim.firebaseapp.com",
                "https://evil.firebaseapp.com/token",
            ),
            ("victim.web.app", "https://evil.web.app/token"),
            ("victim.blogspot.com", "https://evil.blogspot.com/token"),
            ("victim.wordpress.com", "https://evil.wordpress.com/token"),
            ("victim.gitlab.io", "https://evil.gitlab.io/token"),
            ("victim.readthedocs.io", "https://evil.readthedocs.io/token"),
            ("victim.ngrok.io", "https://evil.ngrok.io/token"),
            ("victim.tumblr.com", "https://evil.tumblr.com/token"),
            ("victim.neocities.org", "https://evil.neocities.org/token"),
            (
                "victim.pythonanywhere.com",
                "https://evil.pythonanywhere.com/token",
            ),
            ("victim.b-cdn.net", "https://evil.b-cdn.net/token"),
            (
                "victim.azurestaticapps.net",
                "https://evil.azurestaticapps.net/token",
            ),
            ("victim.amplifyapp.com", "https://evil.amplifyapp.com/token"),
            (
                "victim.elasticbeanstalk.com",
                "https://evil.elasticbeanstalk.com/token",
            ),
            // ccTLD second-level public suffixes, incl. ones the
            // old hand list missed, and wildcard suffixes.
            ("registry.example.co.uk", "https://auth.evil.co.uk/token"),
            ("registry.evil.co.uk", "https://auth.victim.co.uk/token"),
            ("registry.example.com.au", "https://auth.evil.com.au/token"),
            ("registry.example.co.jp", "https://auth.evil.co.jp/token"),
            ("registry.example.com.br", "https://auth.evil.com.br/token"),
            ("registry.example.co.nz", "https://auth.evil.co.nz/token"),
            ("registry.example.com.tr", "https://auth.evil.com.tr/token"),
            ("registry.example.org.pl", "https://auth.evil.org.pl/token"),
            ("registry.example.gob.mx", "https://auth.evil.gob.mx/token"),
            ("registry.example.sch.uk", "https://auth.evil.sch.uk/token"),
            ("registry.school.sch.uk", "https://auth.other.sch.uk/token"),
            (
                "registry.example.kawasaki.jp",
                "https://auth.evil.kawasaki.jp/token",
            ),
            ("registry.example.com.bd", "https://auth.evil.com.bd/token"),
            ("registry.victim.bd", "https://auth.evil.bd/token"),
            (
                "registry.example.k12.ca.us",
                "https://auth.evil.k12.ca.us/token",
            ),
            // Storage/workspace tenant suffixes: one label per
            // account, so a sibling is a different operator.
            (
                "victim.r2.cloudflarestorage.com",
                "https://evil.r2.cloudflarestorage.com/token",
            ),
            (
                "victim.firebasestorage.app",
                "https://evil.firebasestorage.app/token",
            ),
            ("victim.github.dev", "https://evil.github.dev/token"),
            ("victim.gitpod.io", "https://evil.gitpod.io/token"),
            ("victim.hf.space", "https://evil.hf.space/token"),
            ("victim.streamlit.app", "https://evil.streamlit.app/token"),
            // A public suffix itself is not a registrable domain.
            ("github.io", "https://evil.github.io/token"),
            ("example.co.uk", "https://co.uk/token"),
        ] {
            assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
        }
        // Same registrable domain under a two-level suffix is fine.
        assert!(oci_realm_trusted(
            "registry.example.co.il",
            "https://auth.example.co.il/token"
        ));
        assert!(oci_realm_trusted(
            "registry.example.co.uk",
            "https://auth.example.co.uk/token"
        ));
        assert!(oci_realm_trusted(
            "registry.example.com",
            "https://auth.example.com/token"
        ));
        // Exact tenant host and well-known Docker auth host.
        assert!(oci_realm_trusted(
            "victim.github.io",
            "https://victim.github.io/token"
        ));
        assert!(oci_realm_trusted(
            "registry.hub.docker.com",
            "https://auth.docker.io/token"
        ));
        assert!(oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io/token"
        ));
    }

    fn loopback_direct() -> bool {
        let proxied = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
            .iter()
            .any(|name| std::env::var(name).is_ok_and(|v| !v.trim().is_empty()));
        if !proxied {
            return true;
        }
        ["NO_PROXY", "no_proxy"].iter().any(|name| {
            std::env::var(name).is_ok_and(|v| v.split(',').any(|e| e.trim() == "127.0.0.1"))
        })
    }

    /// Serve `responses` in order on loopback, recording request paths.
    async fn serve(
        responses: Vec<String>,
    ) -> (
        u16,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = paths.clone();
        let task = tokio::spawn(async move {
            for response in responses {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                recorded
                    .lock()
                    .unwrap()
                    .push(request.split_whitespace().nth(1).unwrap_or("").to_string());
                let _ = sock.write_all(response.as_bytes()).await;
            }
        });
        (port, paths, task)
    }

    fn http_response(status: &str, extra_headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn manifest_digest_reference_is_verified() {
        if !loopback_direct() {
            return;
        }
        // Pulling by digest pins the manifest: a registry (or a
        // plain-http intermediary) returning different bytes must
        // not be able to substitute another chart.
        let (port, _paths, task) =
            serve(vec![http_response("200 OK", "", r#"{"layers":[]}"#)]).await;
        let digest = "a".repeat(64);
        let result = load_oci_chart(
            &format!("oci://127.0.0.1:{port}/team/chart@sha256:{digest}"),
            &OciOpts::default(),
        )
        .await;
        task.await.unwrap();
        let err = result.unwrap_err().to_string();
        assert!(err.contains("digest verification"), "{err}");
    }

    #[tokio::test]
    async fn redirect_relative_resolves_against_current_url() {
        if !loopback_direct() {
            return;
        }
        let (port, paths, task) = serve(vec![
            http_response("302 Found", "Location: /other/step\r\n", ""),
            http_response("302 Found", "Location: final\r\n", ""),
            http_response("200 OK", "", r#"{"layers":[]}"#),
        ])
        .await;
        let _ = load_oci_chart(
            &format!("oci://127.0.0.1:{port}/team/chart:1.0.0"),
            &OciOpts::default(),
        )
        .await;
        task.await.unwrap();
        assert_eq!(
            *paths.lock().unwrap(),
            vec![
                "/v2/team/chart/manifests/1.0.0",
                "/other/step",
                "/other/final"
            ]
        );
    }

    #[tokio::test]
    async fn realm_to_other_loopback_port_not_contacted() {
        if !loopback_direct() {
            return;
        }
        // A plain-http local registry must not steer even an
        // anonymous token request at another loopback service.
        let (target_port, target_paths, target_task) =
            serve(vec![http_response("200 OK", "", r#"{"token":"x"}"#)]).await;
        let challenge = format!(
            "WWW-Authenticate: Bearer realm=\"http://127.0.0.1:{target_port}/token\",service=\"reg\"\r\n"
        );
        let (port, _paths, task) = serve(vec![
            http_response("401 Unauthorized", &challenge, ""),
            http_response("200 OK", "", r#"{"layers":[]}"#),
        ])
        .await;
        let opts = OciOpts {
            username: Some("user".into()),
            password: Some("pass".into()),
            ..Default::default()
        };
        let _ = load_oci_chart(&format!("oci://127.0.0.1:{port}/team/chart:1.0.0"), &opts).await;
        task.abort();
        target_task.abort();
        assert!(
            target_paths.lock().unwrap().is_empty(),
            "token realm on another loopback port was contacted"
        );
    }
}
