use super::*;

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
];
const MULTI_TENANT_B: &[&str] = &[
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

pub(crate) fn oci_is_multi_tenant_suffix(host: &str) -> bool {
    MULTI_TENANT
        .iter()
        .chain(MULTI_TENANT_B.iter())
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

/// Number of trailing labels that form the public suffix of
/// `host` (PSL algorithm, curated): wildcard suffixes
/// (`*.sch.uk`, `*.kawasaki.jp`, `*.bd`), ccTLD second-level
/// suffixes (`co.uk`, `com.au`, `gob.mx`, state/province
/// suffixes under `.us`/`.cn`/`.in`), CentralNic-style private
/// suffixes (`uk.com`, `com.de`), else just the TLD.
pub(crate) fn oci_public_suffix_labels(host: &str) -> usize {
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
pub(crate) fn oci_registrable_domain(host: &str) -> Option<String> {
    let labels: Vec<&str> = host.split('.').collect();
    let take = oci_public_suffix_labels(host) + 1;
    (labels.len() >= take).then(|| labels[labels.len() - take..].join("."))
}

/// Well-known auth host for a registry whose token realm is on
/// a different registrable domain than the registry host.
pub(crate) fn oci_well_known_auth_host(registry: &str, realm: &str) -> bool {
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
