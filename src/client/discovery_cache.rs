use super::*;

/// Fresh cached discovery without connecting / exec auth (#75).
pub(crate) fn cached_discovery(cli: &Cli) -> Option<Vec<DiscoveredResource>> {
    // Identity overrides change which cluster/RBAC view
    // discovery reflects; the warm cache is keyed to the
    // kubeconfig context only, so never serve it here.
    if cli.server.is_some()
        || cli.token.is_some()
        || cli.token_file.is_some()
        || cli.impersonate.is_some()
        || !cli.impersonate_group.is_empty()
        || cli.impersonate_uid.is_some()
        || cli.client_certificate.is_some()
        || cli.client_key.is_some()
    {
        return None;
    }
    if std::env::var("KUBE_OXIDE_DISCOVERY_CACHE")
        .map(|v| matches!(v.as_str(), "off" | "0" | "false" | "no"))
        .unwrap_or(false)
    {
        return None;
    }
    let contexts = list_contexts(cli);
    let ctx_name = cli
        .context
        .clone()
        .or_else(|| contexts.iter().find(|c| c.current).map(|c| c.name.clone()))?;
    let ctx = contexts.iter().find(|c| c.name == ctx_name)?;
    // --cluster/--user override the context's identity for the
    // cache key/server lookup (#121).
    let cluster_name = cli.cluster.clone().unwrap_or_else(|| ctx.cluster.clone());
    let cache_context = match &cli.user {
        Some(user) => format!("{ctx_name}\u{1f}user={user}\u{1f}cluster={cluster_name}"),
        None if cli.cluster.is_some() => {
            format!("{ctx_name}\u{1f}cluster={cluster_name}")
        }
        None => ctx_name.clone(),
    };
    // cluster server from kubeconfig files (no exec)
    // First definition wins, like the merged kubeconfig connect()
    // uses; taking the last file's server would key the cache to a
    // different cluster than the one actually contacted.
    let mut server = None;
    'outer: for path in crate::util::kubeconfig_paths(cli.kubeconfig.as_deref()) {
        if let Ok(kc) = Kubeconfig::read_from(&path) {
            for cl in &kc.clusters {
                if cl.name == cluster_name {
                    server = cl.cluster.as_ref().and_then(|c| c.server.clone());
                    break 'outer;
                }
            }
        }
    }
    let server = server?;
    let path = discovery_cache_path(&server, &cache_context, cli.cache_dir.as_deref())?;
    let (fetched_at, resources) = read_discovery_cache(&path, &server, &cache_context)?;
    discovery_cache_fresh(fetched_at, now_unix_secs()).then_some(resources)
}

pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn discovery_cache_fresh(fetched_at: u64, now: u64) -> bool {
    fetched_at <= now && now - fetched_at < DISCOVERY_CACHE_TTL_SECS
}

/// Cache base dir, absolute paths only: a relative HOME or
/// KUBE_OXIDE_CACHE_DIR would resolve inside the cwd, where an
/// untrusted checkout can plant `.kube/cache/discovery/...`
/// entries (the filename/checksum are predictable, so the
/// private-mode read check is the only thing keeping a planted
/// mapping out — do not hand it a plantable location either).
pub(crate) fn discovery_cache_base(
    cache_dir: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    if let Some(dir) = cache_dir.filter(|d| !d.is_empty()) {
        let dir = std::path::PathBuf::from(dir);
        return dir.is_absolute().then_some(dir);
    }
    let home = std::path::PathBuf::from(home?);
    home.is_absolute()
        .then(|| home.join(".kube/cache/discovery"))
}

pub(crate) fn discovery_cache_path(
    cluster_url: &str,
    context: &str,
    cache_dir: Option<&str>,
) -> Option<std::path::PathBuf> {
    // `--cache-dir` (#126) is the cache root, like kubectl:
    // discovery entries live under `<cache-dir>/discovery`.
    // Absolute paths only, same plantable-location rule as
    // `discovery_cache_base`.
    let base = match cache_dir.filter(|d| !d.is_empty()) {
        Some(dir) => {
            let dir = std::path::PathBuf::from(dir);
            dir.is_absolute().then(|| dir.join("discovery"))?
        }
        None => discovery_cache_base(
            std::env::var_os("KUBE_OXIDE_CACHE_DIR"),
            std::env::var_os("HOME"),
        )?,
    };
    Some(base.join(discovery_cache_filename(cluster_url, context)))
}

/// `http::Uri` formats cluster URLs with a trailing `/`, raw
/// kubeconfig `server:` usually has none (#81) — normalize so the
/// warm-cache lookup and the writer agree on one identity.
pub(crate) fn normalize_cluster_url(cluster_url: &str) -> String {
    // Also strip userinfo/query/fragment: the cache file must
    // never persist credentials embedded in a kubeconfig
    // server URL (strip_url_userinfo keeps a pathless query).
    let url = cluster_url.split(['?', '#']).next().unwrap_or(cluster_url);
    crate::util::strip_url_userinfo(url.trim_end_matches('/'))
}

pub(crate) fn discovery_cache_filename(cluster_url: &str, context: &str) -> String {
    let cluster_url = normalize_cluster_url(cluster_url);
    let host: String = cluster_url
        .as_str()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    // Hash the full identity: sanitized hosts can collide, and the
    // same server under another context/user may serve different
    // (RBAC-filtered) discovery.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cluster_url.bytes().chain([0]).chain(context.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{host}-{hash:016x}.json")
}

/// Cache format v3: v1 entries had no integrity check and were
/// read through symlinks without a size cap, so they are not
/// trusted; v2 entries lack categories/singular names. An old
/// file simply misses and is rewritten on fetch.
pub(crate) const DISCOVERY_CACHE_VERSION: u64 = 3;
pub(crate) const DISCOVERY_CACHE_MAX_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const DISCOVERY_CACHE_MAX_RESOURCES: usize = 20_000;

/// Unkeyed checksum over the bound identity + entries: detects
/// corruption and partial edits. Deliberate tampering is kept
/// out by the private dir/file permissions and no-symlink read
/// below (a key stored beside the cache would add nothing).
/// Fields are charset-validated on read, so the separator bytes
/// cannot appear inside a field and blur boundaries.
pub(crate) fn discovery_cache_checksum(
    cluster_url: &str,
    context: &str,
    fetched_at: u64,
    resources: &[DiscoveredResource],
) -> String {
    let mut material = format!(
        "{}\x1f{context}\x1f{fetched_at}",
        normalize_cluster_url(cluster_url)
    );
    for r in resources {
        material.push_str(&format!(
            "\x1e{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}",
            r.gvr.group,
            r.gvr.version,
            r.gvr.resource,
            r.namespaced,
            r.kind,
            r.shortnames.join("\x1d"),
            r.verbs.join("\x1d"),
            r.categories.join("\x1d"),
            r.singular_name,
        ));
    }
    crate::util::sha256_hex(material.as_bytes())
}

pub(crate) fn write_discovery_cache(
    path: &std::path::Path,
    cluster_url: &str,
    context: &str,
    fetched_at: u64,
    resources: &[DiscoveredResource],
) -> Result<()> {
    let doc = DiscoveryCacheFile {
        version: DISCOVERY_CACHE_VERSION,
        cluster: normalize_cluster_url(cluster_url),
        context: context.to_string(),
        fetched_at,
        checksum: discovery_cache_checksum(cluster_url, context, fetched_at, resources),
        resources: resources
            .iter()
            .map(|r| DiscoveryCacheEntry {
                group: r.gvr.group.clone(),
                version: r.gvr.version.clone(),
                resource: r.gvr.resource.clone(),
                namespaced: r.namespaced,
                kind: r.kind.clone(),
                shortnames: r.shortnames.clone(),
                verbs: r.verbs.clone(),
                categories: r.categories.clone(),
                singular_name: r.singular_name.clone(),
            })
            .collect(),
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        // Private (0o700, symlink-refusing) cache dir: a
        // pre-planted symlinked or world-writable discovery dir
        // must not let another local user plant entries that map
        // resource names to attacker-chosen GVRs.
        crate::fsutil::ensure_private_dir(parent)?;
    }
    // Atomic private write: predictable tmp names + fs::write
    // would follow a pre-planted symlink in the cache dir.
    crate::fsutil::atomic_write_private(path, &serde_json::to_vec(&doc)?)
}

/// Read the cache file without following a symlink at the final
/// component, with a size cap, and only if neither the file nor
/// its directory grants group/other any access. Our writer only
/// leaves 0o700/0o600, so a looser mode (e.g. a planted 0o644
/// file in a 0o755 dir, checksum recomputed — it is unkeyed)
/// was not written by us for this user. Any doubt is a miss.
pub(crate) fn read_discovery_cache_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let meta = std::fs::symlink_metadata(parent).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() || !is_private_mode(&meta) {
            return None;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(crate::fsutil::O_NOFOLLOW);
    }
    #[cfg(all(
        unix,
        not(any(target_os = "linux", target_os = "android", target_os = "macos"))
    ))]
    if std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return None;
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > DISCOVERY_CACHE_MAX_BYTES || !is_private_mode(&meta) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(DISCOVERY_CACHE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= DISCOVERY_CACHE_MAX_BYTES).then_some(bytes)
}

#[cfg(unix)]
pub(crate) fn is_private_mode(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
pub(crate) fn is_private_mode(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Strict field shapes for a cached entry. Anything outside the
/// shapes real discovery produces (path separators, control
/// characters, oversized strings) rejects the whole document:
/// silently dropping malformed entries would let a tampered
/// file keep the entries the tamperer wants trusted.
pub(crate) fn valid_cached_group(group: &str) -> bool {
    group.is_empty()
        || (group.len() <= 253
            && group.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    && label
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric())
                    && label
                        .chars()
                        .last()
                        .is_some_and(|c| c.is_ascii_alphanumeric())
            }))
}

pub(crate) fn valid_cached_name(value: &str, max_len: usize, extra: &str) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(c))
        && value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn valid_cached_kind(kind: &str) -> bool {
    kind.is_empty()
        || (kind.len() <= 128
            && kind.chars().all(|c| c.is_ascii_alphanumeric())
            && kind.chars().next().is_some_and(|c| c.is_ascii_alphabetic()))
}

pub(crate) fn parse_cached_resource(entry: &DiscoveryCacheEntry) -> Option<DiscoveredResource> {
    // Strict shapes (see valid_cached_*): the typed parse
    // already rejected wrong-typed/missing fields; list caps
    // and charsets are checked here, whole-document reject.
    if entry.shortnames.len() > 32
        || entry.verbs.len() > 32
        || entry.categories.len() > 32
        || !valid_cached_group(&entry.group)
        || !valid_cached_name(&entry.version, 63, "")
        || !valid_cached_name(&entry.resource, 128, "-")
        || !valid_cached_kind(&entry.kind)
        || entry.verbs.is_empty()
        || !entry
            .shortnames
            .iter()
            .all(|s| valid_cached_name(s, 63, "-"))
        || !entry
            .categories
            .iter()
            .all(|s| valid_cached_name(s, 63, "-"))
        || !(entry.singular_name.is_empty() || valid_cached_name(&entry.singular_name, 128, "-"))
        || !entry
            .verbs
            .iter()
            .all(|v| !v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_lowercase()))
    {
        return None;
    }
    Some(DiscoveredResource {
        gvr: Gvr::new(&entry.group, &entry.version, &entry.resource),
        namespaced: entry.namespaced,
        kind: entry.kind.clone(),
        shortnames: entry.shortnames.clone(),
        verbs: entry.verbs.clone(),
        categories: entry.categories.clone(),
        singular_name: entry.singular_name.clone(),
    })
}

pub(crate) fn read_discovery_cache(
    path: &std::path::Path,
    cluster_url: &str,
    context: &str,
) -> Option<(u64, Vec<DiscoveredResource>)> {
    let bytes = read_discovery_cache_bytes(path)?;
    // Strict typed parse: a wrong-typed or missing field
    // rejects the whole document, like the old `?` walk.
    let doc: DiscoveryCacheFile = serde_json::from_slice(&bytes).ok()?;
    if doc.version != DISCOVERY_CACHE_VERSION
        || normalize_cluster_url(&doc.cluster) != normalize_cluster_url(cluster_url)
        || doc.context != context
    {
        return None;
    }
    let fetched_at = doc.fetched_at;
    // A future-dated entry would become "fresh" later and pin
    // its mapping; allow only small clock skew.
    if fetched_at == 0 || fetched_at > now_unix_secs().saturating_add(300) {
        return None;
    }
    if doc.resources.is_empty() || doc.resources.len() > DISCOVERY_CACHE_MAX_RESOURCES {
        return None;
    }
    let resources = doc
        .resources
        .iter()
        .map(parse_cached_resource)
        .collect::<Option<Vec<_>>>()?;
    let mut seen = std::collections::HashSet::new();
    if !resources
        .iter()
        .all(|r| seen.insert((&r.gvr.group, &r.gvr.version, &r.gvr.resource)))
    {
        return None;
    }
    if doc.checksum != discovery_cache_checksum(cluster_url, context, fetched_at, &resources) {
        return None;
    }
    Some((fetched_at, resources))
}
