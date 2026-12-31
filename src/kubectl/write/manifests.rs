// SPDX-License-Identifier: Apache-2.0
//! Manifest loading and shared create/apply helpers (split from write.rs, #33).

use super::*;

/// Per-source manifest cap: a `-f` file/stdin/URL larger than
/// this is refused instead of buffered whole (kubectl parity for
/// real manifests, which are far smaller; CRD bundles included).
pub(super) const MANIFEST_MAX_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MANIFEST_MAX_SOURCES: usize = 10_000;

pub(super) fn read_manifest_capped(reader: impl std::io::Read, what: &str) -> Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    reader.take(MANIFEST_MAX_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MANIFEST_MAX_BYTES {
        bail!("error: manifest {what} exceeds {MANIFEST_MAX_BYTES} bytes");
    }
    String::from_utf8(buf).map_err(|_| anyhow::anyhow!("error: manifest {what} is not valid UTF-8"))
}

pub(super) fn is_manifest_url(file: &str) -> bool {
    file.starts_with("http://") || file.starts_with("https://")
}

/// Read one `-f` path: a directory contributes its
/// .yaml/.yml/.json files (sorted, recursively with `-R`), a
/// file contributes itself whatever its extension.
pub(super) fn read_manifest_path(
    path: &std::path::Path,
    recursive: bool,
    sources: &mut Vec<String>,
) -> Result<()> {
    if path.is_dir() {
        fn collect(
            dir: &std::path::Path,
            recursive: bool,
            depth: usize,
            out: &mut Vec<std::path::PathBuf>,
        ) -> Result<()> {
            // A symlinked directory cycle must not recurse
            // until the stack overflows.
            if depth > 32 {
                bail!("error: manifest directory nesting too deep (symlink cycle?)");
            }
            for entry in std::fs::read_dir(dir)?.filter_map(|e| e.ok()) {
                let entry_path = entry.path();
                if entry_path.is_dir() {
                    if recursive {
                        collect(&entry_path, recursive, depth + 1, out)?;
                    }
                } else if entry_path
                    .extension()
                    .map(|e| {
                        e.eq_ignore_ascii_case("yaml")
                            || e.eq_ignore_ascii_case("yml")
                            || e.eq_ignore_ascii_case("json")
                    })
                    .unwrap_or(false)
                {
                    out.push(entry_path);
                    if out.len() > MANIFEST_MAX_SOURCES {
                        bail!(
                            "error: manifest directory has more than {MANIFEST_MAX_SOURCES} files"
                        );
                    }
                }
            }
            Ok(())
        }
        let mut entries = Vec::new();
        collect(path, recursive, 0, &mut entries)?;
        entries.sort();
        for entry in entries {
            let what = entry.display().to_string();
            sources.push(read_manifest_capped(std::fs::File::open(&entry)?, &what)?);
        }
    } else {
        let what = path.display().to_string();
        sources.push(read_manifest_capped(std::fs::File::open(path)?, &what)?);
    }
    if sources.len() > MANIFEST_MAX_SOURCES {
        bail!("error: more than {MANIFEST_MAX_SOURCES} manifest sources");
    }
    Ok(())
}

/// One path segment against a Go `filepath.Match` pattern:
/// `*`/`?` never cross `/` (segments have none), `[...]` is a
/// character class (`[^...]` negates, `a-z` ranges), `\` escapes
/// the next character. Malformed classes are an error, like
/// Go's ErrBadPattern.
pub(super) fn glob_segment_match(pattern: &str, name: &str) -> Result<bool> {
    fn class_match(pat: &[char], c: char) -> Result<Option<(bool, usize)>> {
        // pat starts just after '['; returns (matched, consumed
        // chars including the closing ']').
        let mut i = 0;
        let negate = pat.first() == Some(&'^');
        if negate {
            i += 1;
        }
        let mut matched = false;
        let mut first = true;
        loop {
            match pat.get(i) {
                None => return Ok(None),
                Some(']') if !first => {
                    return Ok(Some((matched != negate, i + 1)));
                }
                Some(&lo) => {
                    first = false;
                    if pat.get(i + 1) == Some(&'-') && pat.get(i + 2).is_some_and(|hi| *hi != ']') {
                        let hi = pat[i + 2];
                        if lo > hi {
                            return Ok(None);
                        }
                        matched |= (lo..=hi).contains(&c);
                        i += 3;
                    } else {
                        matched |= lo == c;
                        i += 1;
                    }
                }
            }
        }
    }
    // Memoized on (pattern, name) offsets: a pattern like
    // `*a*a*a*...` against a long filename must not branch
    // exponentially.
    fn go(
        pat: &[char],
        name: &[char],
        memo: &mut std::collections::HashMap<(usize, usize), bool>,
    ) -> Result<bool> {
        if let Some(hit) = memo.get(&(pat.len(), name.len())) {
            return Ok(*hit);
        }
        let result = (|| -> Result<bool> {
            let Some((&head, rest)) = pat.split_first() else {
                return Ok(name.is_empty());
            };
            match head {
                '*' => {
                    // Collapse consecutive stars; try every split.
                    let rest = rest
                        .iter()
                        .skip_while(|c| **c == '*')
                        .copied()
                        .collect::<Vec<_>>();
                    for skip in 0..=name.len() {
                        if go(&rest, &name[skip..], memo)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
                '?' => Ok(!name.is_empty() && go(rest, &name[1..], memo)?),
                '[' => {
                    if name.is_empty() {
                        // Still validate the class shape.
                        return match class_match(rest, '\0')? {
                            Some(_) => Ok(false),
                            None => bail!("error: syntax error in pattern"),
                        };
                    }
                    match class_match(rest, name[0])? {
                        Some((matched, consumed)) => {
                            Ok(matched && go(&rest[consumed..], &name[1..], memo)?)
                        }
                        None => bail!("error: syntax error in pattern"),
                    }
                }
                '\\' => match rest.split_first() {
                    Some((&escaped, rest)) => {
                        Ok(name.first() == Some(&escaped) && go(rest, &name[1..], memo)?)
                    }
                    None => bail!("error: syntax error in pattern"),
                },
                literal => Ok(name.first() == Some(&literal) && go(rest, &name[1..], memo)?),
            }
        })()?;
        memo.insert((pat.len(), name.len()), result);
        Ok(result)
    }
    go(
        &pattern.chars().collect::<Vec<_>>(),
        &name.chars().collect::<Vec<_>>(),
        &mut std::collections::HashMap::new(),
    )
}

pub(super) fn has_glob_meta(segment: &str) -> bool {
    segment.contains(['*', '?', '['])
}

/// Expand a `-f` glob pattern (`kubectl delete -f '*.json'`),
/// Go `filepath.Glob` semantics: meta segments match directory
/// entries (dotfiles included), matches are sorted, `**` is
/// just two stars (no recursion). No match is an error, never
/// a silent empty manifest set.
pub(super) fn expand_manifest_glob(pattern: &str) -> Result<Vec<std::path::PathBuf>> {
    let (mut current, segments) = if let Some(rest) = pattern.strip_prefix('/') {
        (
            vec![std::path::PathBuf::from("/")],
            rest.split('/').collect::<Vec<_>>(),
        )
    } else {
        (
            vec![std::path::PathBuf::from(".")],
            pattern.split('/').collect::<Vec<_>>(),
        )
    };
    for segment in segments {
        if segment.is_empty() || segment == "." {
            continue;
        }
        let mut next = Vec::new();
        if has_glob_meta(segment) {
            // Validate the segment even if no directory reads.
            glob_segment_match(segment, "")?;
            for dir in &current {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    continue;
                };
                let mut matched: Vec<std::path::PathBuf> = Vec::new();
                for entry in entries.filter_map(|e| e.ok()) {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if glob_segment_match(segment, &name)? {
                        matched.push(entry.path());
                    }
                }
                matched.sort();
                next.extend(matched);
            }
        } else {
            // Literal segment (unescape `\x`): join as-is.
            let literal: String = {
                let mut out = String::new();
                let mut chars = segment.chars();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        match chars.next() {
                            Some(escaped) => out.push(escaped),
                            None => bail!("error: syntax error in pattern"),
                        }
                    } else {
                        out.push(c);
                    }
                }
                out
            };
            for dir in &current {
                next.push(dir.join(&literal));
            }
        }
        if next.len() > MANIFEST_MAX_SOURCES {
            bail!("error: manifest glob matches more than {MANIFEST_MAX_SOURCES} paths");
        }
        current = next;
        if current.is_empty() {
            break;
        }
    }
    current.retain(|path| path.exists());
    current.sort();
    current.dedup();
    if current.is_empty() {
        bail!("error: the path \"{pattern}\" does not exist");
    }
    Ok(current)
}

pub(crate) fn load_manifests(opts: &GlobalOpts) -> Result<Vec<Value>> {
    let mut sources: Vec<String> = Vec::new();
    for file in &opts.filename {
        if file == "-" {
            match &opts.stdin_manifest {
                Some(text) => sources.push(text.clone()),
                None => sources.push(read_manifest_capped(std::io::stdin(), "from stdin")?),
            }
        } else if is_manifest_url(file) {
            // Sync callers (conform) cannot fetch; async kubectl
            // paths use load_manifests_async. Never treat a URL
            // as a literal path (confusing ENOENT) or fetch it
            // without the SSRF-hardened client.
            bail!(
                "error: -f URL {} is not supported here (use a file or stdin)",
                crate::util::redact_url(file)
            );
        } else {
            let path = std::path::Path::new(file);
            let recursive = opts.typed.recursive();
            if path.exists() || !file.split('/').any(has_glob_meta) {
                // A literal path wins even when its name contains
                // glob characters (a file really named `cm[1].yaml`).
                read_manifest_path(path, recursive, &mut sources)?;
            } else {
                for matched in expand_manifest_glob(file)? {
                    read_manifest_path(&matched, recursive, &mut sources)?;
                }
            }
        }
        if sources.len() > MANIFEST_MAX_SOURCES {
            bail!("error: more than {MANIFEST_MAX_SOURCES} manifest sources");
        }
    }
    parse_manifest_sources(&sources)
}

/// Manifests for the filename-options commands: `-k DIR`
/// builds the kustomization, otherwise `-f` file/dir/URL/glob/
/// stdin. Conflicts were rejected at parse time; re-check here
/// for manually built opts.
pub(crate) async fn load_manifests_or_kustomize(opts: &GlobalOpts) -> Result<Vec<Value>> {
    match opts.typed.kustomize_dir() {
        Some(dir) => {
            let recursive_ok = matches!(opts.typed, super::typed::TypedCommand::Apply(_));
            validate_filename_options(opts, &[], recursive_ok)?;
            kustomize_build(std::path::Path::new(dir))
        }
        None => load_manifests_async(opts).await,
    }
}

/// `load_manifests` plus `-f http(s)://...` (upstream kubectl
/// filename semantics). Fetches go through the shared
/// SSRF-hardened client: userinfo/metadata hosts refused,
/// redirects re-vetted (no public->internal, no https->http
/// downgrade), body capped. The initial URL is user-specified,
/// so a private/localhost manifest server the user typed is
/// allowed, exactly like kubectl; nothing is fetched that the
/// user did not name.
pub(crate) async fn load_manifests_async(opts: &GlobalOpts) -> Result<Vec<Value>> {
    if !opts.filename.iter().any(|f| is_manifest_url(f)) {
        return load_manifests(opts);
    }
    let mut docs = Vec::new();
    for file in &opts.filename {
        if is_manifest_url(file) {
            let resp = crate::http_client::get_follow(
                file,
                &[],
                &crate::http_client::Options {
                    max_bytes: MANIFEST_MAX_BYTES,
                    timeout: std::time::Duration::from_secs(30),
                    allow_http: file.to_ascii_lowercase().starts_with("http://"),
                    block_private_dns: false,
                },
            )
            .await?;
            if resp.status != 200 {
                bail!(
                    "error: fetching manifest {}: HTTP {}",
                    crate::util::redact_url(file),
                    resp.status
                );
            }
            let text = String::from_utf8(resp.body).map_err(|_| {
                anyhow::anyhow!(
                    "error: manifest {} is not valid UTF-8",
                    crate::util::redact_url(file)
                )
            })?;
            docs.extend(parse_manifest_sources(&[text])?);
        } else {
            let mut single = opts.clone();
            single.filename = vec![file.clone()];
            docs.extend(load_manifests(&single)?);
        }
    }
    Ok(docs)
}

pub(crate) fn parse_manifest_sources(sources: &[String]) -> Result<Vec<Value>> {
    let mut docs = Vec::new();
    for source in sources {
        for value in crate::yaml::from_str_multiple::<Value>(source)? {
            if value.is_null() {
                continue;
            }
            if !value.is_object() {
                bail!("error: manifest document is not an object");
            }
            if let Some(metadata) = value.get("metadata")
                && !metadata.is_object()
            {
                bail!("error: manifest metadata is not an object");
            }
            // List / PodList / ...: flatten items, inheriting
            // apiVersion (and kind for typed lists) the items
            // omit, as kubectl's builder does.
            let kind = crate::types::KubeObject::parse(&value).kind.unwrap_or("");
            if kind == "List" || kind.strip_suffix("List").is_some_and(|k| !k.is_empty()) {
                match value.get("items").and_then(|v| v.as_array()) {
                    Some(items) => {
                        for item in items {
                            let mut item = item.clone();
                            if item.is_object() {
                                if item.get("apiVersion").is_none()
                                    && let Some(api) = value.get("apiVersion")
                                {
                                    item["apiVersion"] = api.clone();
                                }
                                if item.get("kind").is_none()
                                    && let Some(item_kind) = kind.strip_suffix("List")
                                    && !item_kind.is_empty()
                                {
                                    item["kind"] = Value::String(item_kind.to_string());
                                }
                            }
                            docs.push(item);
                        }
                    }
                    None if kind == "List" => {
                        bail!("error: manifest List has no items array")
                    }
                    // A real object whose kind merely ends in
                    // List and has no items: keep it as-is.
                    None => docs.push(value),
                }
            } else {
                docs.push(value);
            }
        }
    }
    // Validate every flattened document (List items included)
    // before any caller mutates: a non-string metadata.namespace
    // used to be ignored, silently retargeting the object to the
    // flag/context namespace.
    for doc in &docs {
        if !doc.is_object() {
            bail!("error: manifest document is not an object");
        }
        for field in ["kind", "apiVersion"] {
            if let Some(v) = doc.get(field)
                && !v.is_string()
            {
                bail!("error: manifest {field} is not a string");
            }
        }
        if let Some(metadata) = doc.get("metadata") {
            if !metadata.is_object() {
                bail!("error: manifest metadata is not an object");
            }
            for field in ["name", "namespace", "generateName"] {
                if let Some(v) = metadata.get(field)
                    && !v.is_string()
                {
                    bail!("error: manifest metadata.{field} is not a string");
                }
            }
        }
    }
    Ok(docs)
}

pub(crate) async fn def_for_object(client: &KubeClient, obj: &Value) -> Result<ResourceDef> {
    let identity = crate::types::KubeObject::parse(obj);
    let kind = identity
        .kind
        .ok_or_else(|| anyhow::anyhow!("error: object has no kind"))?;
    let api_version = identity.api_version.unwrap_or("v1");
    let (group, version) = match api_version.split_once('/') {
        Some((g, v)) => (g.to_string(), v.to_string()),
        None => (String::new(), api_version.to_string()),
    };
    for def in registry() {
        if def.kind == kind && def.gvr.group == group && def.gvr.version == version {
            return Ok(def);
        }
    }
    // Cached discovery first; a miss may be a just-installed
    // CRD, so retry once fresh before erroring.
    for fresh in [false, true] {
        let discovered = if fresh {
            client.discover_fresh().await.unwrap_or_default()
        } else {
            client.discover().await.unwrap_or_default()
        };
        for (gvr, namespaced, k) in discovered {
            if k == kind && gvr.group == group && gvr.version == version {
                return Ok(ResourceDef {
                    kind: k,
                    namespaced,
                    aliases: &[],
                    gvr,
                });
            }
        }
    }
    bail!("error: no matches for kind \"{kind}\" in version \"{api_version}\"")
}

pub(crate) fn object_ns(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    obj: &Value,
) -> Option<String> {
    if !def.namespaced {
        return None;
    }
    crate::types::KubeObject::parse(obj)
        .metadata
        .namespace
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| opts.namespace.clone())
        .or_else(|| {
            Some(if client.default_namespace.is_empty() {
                "default".into()
            } else {
                client.default_namespace.clone()
            })
        })
}

/// `def_for_object` for optional-client (client dry-run, no
/// kubeconfig) paths: registry kinds resolve offline, CRD kinds
/// need discovery and error clearly.
pub(crate) async fn def_for_object_optional(
    client: Option<&KubeClient>,
    obj: &Value,
) -> Result<ResourceDef> {
    match client {
        Some(client) => def_for_object(client, obj).await,
        None => {
            let identity = crate::types::KubeObject::parse(obj);
            let kind = identity
                .kind
                .ok_or_else(|| anyhow::anyhow!("error: object has no kind"))?;
            let api_version = identity.api_version.unwrap_or("v1");
            let (group, version) = match api_version.split_once('/') {
                Some((g, v)) => (g, v),
                None => ("", api_version),
            };
            registry()
                .into_iter()
                .find(|def| def.kind == kind && def.gvr.group == group && def.gvr.version == version)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "error: no matches for kind \"{kind}\" in version \"{api_version}\" (no kubeconfig for discovery; --dry-run=client can only preview built-in types offline)"
                    )
                })
        }
    }
}

/// `object_ns` for optional-client paths.
pub(crate) fn object_ns_optional(
    opts: &GlobalOpts,
    client: Option<&KubeClient>,
    def: &ResourceDef,
    obj: &Value,
) -> Option<String> {
    if !def.namespaced {
        return None;
    }
    crate::types::KubeObject::parse(obj)
        .metadata
        .namespace
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| opts.namespace.clone())
        .or_else(|| {
            Some(
                client
                    .map(|c| c.default_namespace.clone())
                    .filter(|s| !s.is_empty())
                    .or_else(|| dry_run_context_namespace(opts))
                    .unwrap_or_else(|| "default".into()),
            )
        })
}

/// kubectl refuses `-n X` with a manifest pinned to namespace Y
/// instead of silently applying/deleting in Y.
pub(crate) fn check_manifest_namespace(
    opts: &GlobalOpts,
    def: &ResourceDef,
    obj: &Value,
) -> Result<()> {
    if def.namespaced
        && let Some(flag_ns) = opts.namespace.as_deref()
        && let Some(manifest_ns) = crate::types::KubeObject::parse(obj)
            .metadata
            .namespace
            .filter(|s| !s.is_empty())
        && manifest_ns != flag_ns
    {
        bail!(
            "error: the namespace from the provided object \"{manifest_ns}\" does not match the namespace \"{flag_ns}\""
        );
    }
    Ok(())
}

/// `deployment.apps/web created (dry run)` (#137): non-core
/// kinds are group-qualified like upstream result lines.
pub(crate) fn result_line_text(
    def: &ResourceDef,
    obj: &Value,
    verb: &str,
    output: Option<&str>,
) -> Option<String> {
    // Kind/name can come from discovery or a malformed object:
    // never let them inject terminal escapes into result lines.
    let kind = crate::ui::clean_text(&qualified_kind(def));
    let name = crate::ui::clean_text(obj_name(obj));
    match output {
        Some("name") => Some(format!("{kind}/{name}")),
        Some("json" | "yaml" | "kyaml") => None,
        _ => Some(format!("{kind}/{name} {verb}")),
    }
}

pub(crate) fn result_line(def: &ResourceDef, obj: &Value, verb: &str, opts: &GlobalOpts) {
    if let Some(line) = result_line_text(def, obj, verb, opts.output.as_deref()) {
        opts.emit(&line);
        return;
    }
    match opts.output.as_deref() {
        Some("json") => opts.emit(&serde_json::to_string_pretty(obj).unwrap_or_default()),
        Some(o @ ("yaml" | "kyaml")) => {
            use std::sync::atomic::{AtomicBool, Ordering};
            static PRINTED: AtomicBool = AtomicBool::new(false);
            if PRINTED.swap(true, Ordering::Relaxed) {
                opts.emit("---");
            }
            match &opts.capture {
                Some(sink) => sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_str(&crate::yaml::to_output(o, obj).unwrap_or_default()),
                None => print!("{}", crate::yaml::to_output(o, obj).unwrap_or_default()),
            }
        }
        _ => unreachable!("result_line_text covers non-json/yaml"),
    }
}

pub(crate) async fn create_maybe_dry(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    mut obj: Value,
) -> Result<Value> {
    if let Some(ns) = ns {
        obj["metadata"]["namespace"] = Value::String(ns.to_string());
    }
    match opts.dry_run.as_deref() {
        Some("server") => {
            client
                .raw_request(
                    "POST",
                    &format!("{}?dryRun=All", def.gvr.collection_path(ns)),
                    Some(obj),
                )
                .await
        }
        Some(_) => Ok(obj),
        None => client.create(&def.gvr, ns, obj).await,
    }
}

/// `create_maybe_dry` for optional-client paths: client dry-run
/// previews the object as-is with no server at all.
pub(crate) async fn create_maybe_dry_optional(
    opts: &GlobalOpts,
    client: Option<&KubeClient>,
    def: &ResourceDef,
    ns: Option<&str>,
    mut obj: Value,
) -> Result<Value> {
    if is_client_dry(opts) {
        if let Some(ns) = ns {
            if !obj.get("metadata").is_some_and(|m| m.is_object()) {
                obj["metadata"] = json!({});
            }
            obj["metadata"]["namespace"] = Value::String(ns.to_string());
        }
        return Ok(obj);
    }
    let client = client.ok_or_else(|| {
        anyhow::anyhow!("error: no kubeconfig available (only --dry-run=client works offline)")
    })?;
    create_maybe_dry(opts, client, def, ns, obj).await
}

/// `--dry-run=client` (and legacy `=true`): preview only, never send
/// a mutating request. `--dry-run=server`: send the mutation with
/// `dryRun=All` so the apiserver validates without persisting (#59).
pub(crate) fn is_client_dry(opts: &GlobalOpts) -> bool {
    matches!(opts.dry_run.as_deref(), Some("client" | "true"))
}

pub(crate) fn is_server_dry(opts: &GlobalOpts) -> bool {
    opts.dry_run.as_deref() == Some("server")
}

pub(crate) fn dry_verb(opts: &GlobalOpts, verb: &str) -> String {
    if opts.dry_run.is_some() {
        format!("{verb} (dry run)")
    } else {
        verb.to_string()
    }
}

/// Apply a JSON merge patch (RFC 7386) locally for client dry-run
/// previews: objects merge recursively, `null` deletes a key.
pub(crate) fn apply_merge_patch(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                if value.is_null() {
                    base_map.remove(key);
                } else {
                    apply_merge_patch(
                        base_map.entry(key.clone()).or_insert_with(|| json!({})),
                        value,
                    );
                }
            }
        }
        (base, patch) => *base = patch.clone(),
    }
}

/// Merge-patch honoring `--dry-run`: client previews locally (on
/// `base` when the caller already fetched the object, else a minimal
/// synthetic object), server sends `PATCH ...?dryRun=All`.
pub(crate) async fn merge_patch_maybe_dry(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    patch: Value,
    base: Option<Value>,
) -> Result<Value> {
    if is_client_dry(opts) {
        let api_version = if def.gvr.group.is_empty() {
            def.gvr.version.clone()
        } else {
            format!("{}/{}", def.gvr.group, def.gvr.version)
        };
        let mut obj = base.unwrap_or_else(|| {
            let mut metadata = json!({"name": name});
            if let Some(ns) = ns {
                metadata["namespace"] = Value::String(ns.to_string());
            }
            json!({"apiVersion": api_version, "kind": def.kind, "metadata": metadata})
        });
        apply_merge_patch(&mut obj, &patch);
        return Ok(obj);
    }
    if is_server_dry(opts) {
        return client
            .patch_typed(
                &format!("{}?dryRun=All", def.gvr.object_path(ns, name)),
                "application/merge-patch+json",
                serde_json::to_vec(&patch)?,
            )
            .await;
    }
    client.merge_patch(&def.gvr, ns, name, patch).await
}

/// Replace (PUT) honoring `--dry-run`: client returns the object
/// untouched, server sends `PUT ...?dryRun=All`.
pub(crate) async fn replace_maybe_dry(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    obj: Value,
) -> Result<Value> {
    if is_client_dry(opts) {
        return Ok(obj);
    }
    if is_server_dry(opts) {
        return client
            .raw_request(
                "PUT",
                &format!("{}?dryRun=All", def.gvr.object_path(ns, name)),
                Some(obj),
            )
            .await;
    }
    client.replace(&def.gvr, ns, name, obj).await
}

/// `create token --duration`: invalid/zero durations error
/// instead of silently minting a default 1h token.
pub(crate) fn parse_token_duration(duration: Option<&str>) -> Result<i64> {
    match duration {
        None => Ok(3600),
        Some(v) => {
            let secs = crate::client::parse_duration_secs(v)
                .ok_or_else(|| anyhow::anyhow!("error: invalid --duration value \"{v}\""))?;
            if secs < 1.0 {
                bail!("error: --duration must be at least 1s");
            }
            Ok(secs as i64)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_patch_recurses_and_null_deletes() {
        let mut base = json!({"a": {"x": 1, "y": 2}, "b": 3});
        apply_merge_patch(&mut base, &json!({"a": {"y": null, "z": 4}, "b": [1]}));
        assert_eq!(base, json!({"a": {"x": 1, "z": 4}, "b": [1]}));
    }

    #[test]
    fn result_line_qualifies_group_137() {
        let def = ResourceDef {
            gvr: Gvr::new("apps", "v1", "deployments"),
            kind: "Deployment".into(),
            namespaced: true,
            aliases: &[],
        };
        let obj = json!({"metadata": {"name": "web"}});
        assert_eq!(
            result_line_text(&def, &obj, "created (dry run)", None).as_deref(),
            Some("deployment.apps/web created (dry run)")
        );
        assert_eq!(
            result_line_text(&def, &obj, "created", Some("name")).as_deref(),
            Some("deployment.apps/web")
        );
    }

    #[test]
    fn dry_run_verbs() {
        let mut opts = GlobalOpts::default();
        assert!(!is_client_dry(&opts) && !is_server_dry(&opts));
        assert_eq!(dry_verb(&opts, "created"), "created");
        opts.dry_run = Some("client".into());
        assert!(is_client_dry(&opts) && !is_server_dry(&opts));
        assert_eq!(dry_verb(&opts, "created"), "created (dry run)");
        opts.dry_run = Some("server".into());
        assert!(is_server_dry(&opts) && !is_client_dry(&opts));
    }

    #[test]
    fn token_duration_bounds() {
        assert_eq!(parse_token_duration(None).unwrap(), 3600);
        assert_eq!(parse_token_duration(Some("90s")).unwrap(), 90);
        assert!(parse_token_duration(Some("0s")).is_err());
        assert!(parse_token_duration(Some("soon")).is_err());
    }
}
