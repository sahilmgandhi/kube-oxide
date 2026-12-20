// SPDX-License-Identifier: Apache-2.0
//! Mutating commands: create/apply/delete/edit/patch/replace/
//! scale/rollout/set/expose/run/autoscale/wait/diff/label/annotate.

use super::*;

/// Per-source manifest cap: a `-f` file/stdin/URL larger than
/// this is refused instead of buffered whole (kubectl parity for
/// real manifests, which are far smaller; CRD bundles included).
const MANIFEST_MAX_BYTES: u64 = 32 * 1024 * 1024;
const MANIFEST_MAX_SOURCES: usize = 10_000;

fn read_manifest_capped(reader: impl std::io::Read, what: &str) -> Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    reader.take(MANIFEST_MAX_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MANIFEST_MAX_BYTES {
        bail!("error: manifest {what} exceeds {MANIFEST_MAX_BYTES} bytes");
    }
    String::from_utf8(buf).map_err(|_| anyhow::anyhow!("error: manifest {what} is not valid UTF-8"))
}

fn is_manifest_url(file: &str) -> bool {
    file.starts_with("http://") || file.starts_with("https://")
}

/// Read one `-f` path: a directory contributes its
/// .yaml/.yml/.json files (sorted, recursively with `-R`), a
/// file contributes itself whatever its extension.
fn read_manifest_path(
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
fn glob_segment_match(pattern: &str, name: &str) -> Result<bool> {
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

fn has_glob_meta(segment: &str) -> bool {
    segment.contains(['*', '?', '['])
}

/// Expand a `-f` glob pattern (`kubectl delete -f '*.json'`),
/// Go `filepath.Glob` semantics: meta segments match directory
/// entries (dotfiles included), matches are sorted, `**` is
/// just two stars (no recursion). No match is an error, never
/// a silent empty manifest set.
fn expand_manifest_glob(pattern: &str) -> Result<Vec<std::path::PathBuf>> {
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
            sources.push(read_manifest_capped(std::io::stdin(), "from stdin")?);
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

fn parse_manifest_sources(sources: &[String]) -> Result<Vec<Value>> {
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
            let kind = value.get("kind").and_then(|v| v.as_str()).unwrap_or("");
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
    let kind = obj
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("error: object has no kind"))?;
    let api_version = obj
        .get("apiVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("v1");
    let (group, version) = match api_version.split_once('/') {
        Some((g, v)) => (g.to_string(), v.to_string()),
        None => (String::new(), api_version.to_string()),
    };
    for def in registry() {
        if def.kind == kind && def.gvr.group == group && def.gvr.version == version {
            return Ok(def);
        }
    }
    let discovered = client.discover().await.unwrap_or_default();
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
    obj.pointer("/metadata/namespace")
        .and_then(|v| v.as_str())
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
            let kind = obj
                .get("kind")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("error: object has no kind"))?;
            let api_version = obj
                .get("apiVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("v1");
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
    obj.pointer("/metadata/namespace")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| opts.namespace.clone())
        .or_else(|| {
            Some(
                client
                    .map(|c| c.default_namespace.clone())
                    .filter(|s| !s.is_empty())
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
        && let Some(manifest_ns) = obj
            .pointer("/metadata/namespace")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        && manifest_ns != flag_ns
    {
        bail!(
            "error: the namespace from the provided object \"{manifest_ns}\" does not match the namespace \"{flag_ns}\""
        );
    }
    Ok(())
}

pub(crate) fn result_line(def: &ResourceDef, obj: &Value, verb: &str, opts: &GlobalOpts) {
    // Kind/name can come from discovery or a malformed object:
    // never let them inject terminal escapes into result lines.
    let kind = crate::ui::clean_text(&def.kind.to_lowercase());
    let name = crate::ui::clean_text(obj_name(obj));
    match opts.output.as_deref() {
        Some("name") => println!("{kind}/{name}"),
        Some("json") => println!("{}", serde_json::to_string_pretty(obj).unwrap_or_default()),
        Some("yaml") => {
            use std::sync::atomic::{AtomicBool, Ordering};
            static PRINTED: AtomicBool = AtomicBool::new(false);
            if PRINTED.swap(true, Ordering::Relaxed) {
                println!("---");
            }
            print!("{}", crate::yaml::to_string(obj).unwrap_or_default())
        }
        _ => println!("{kind}/{name} {verb}"),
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

pub(crate) async fn cmd_create(opts: &GlobalOpts) -> Result<()> {
    // create -f, plus generators: namespace/configmap/secret/serviceaccount
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    if args.kind.is_some() && !opts.filename.is_empty() {
        bail!("error: -f/--filename cannot be specified with a create generator");
    }
    if let Some(kind) = &args.kind {
        match kind.as_str() {
            "namespace" | "ns" => {
                let name = opts.rest.get(1).cloned().unwrap_or_default();
                if name.is_empty() {
                    bail!("error: You must specify a namespace name.");
                }
                let client = connect_optional_client_dry(opts).await?;
                let obj = json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":name}});
                let def = resolve_def_optional(client.as_ref(), "namespaces").await?;
                let created =
                    create_maybe_dry_optional(opts, client.as_ref(), &def, None, obj).await?;
                result_line(
                    &def,
                    &created,
                    if opts.dry_run.is_some() {
                        "created (dry run)"
                    } else {
                        "created"
                    },
                    opts,
                );
                return Ok(());
            }
            "configmap" | "cm" | "secret" | "serviceaccount" | "sa" => {
                return cmd_create_generator(opts, kind).await;
            }
            "deployment" | "deploy" | "job" | "cronjob" | "cj" | "service" | "svc" => {
                return cmd_create_workload(opts, kind).await;
            }
            "token" => {
                let sa = opts.rest.get(1).cloned().unwrap_or_default();
                if sa.is_empty() {
                    bail!("error: You must specify a service account name.");
                }
                let duration = parse_token_duration(args.duration.as_deref())?;
                let client = connect(opts).await?;
                let ns = effective_namespace(opts, &client);
                let body = json!({
                    "apiVersion": "authentication.k8s.io/v1", "kind": "TokenRequest",
                    "spec": {"expirationSeconds": duration}
                });
                let resp = client
                    .raw_request(
                        "POST",
                        &format!(
                            "/api/v1/namespaces/{}/serviceaccounts/{}/token",
                            crate::resource::encode_segment(ns),
                            crate::resource::encode_segment(&sa)
                        ),
                        Some(body),
                    )
                    .await?;
                println!(
                    "{}",
                    resp.pointer("/status/token")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                );
                return Ok(());
            }
            other => bail!("error: unknown create type \"{other}\""),
        }
    }
    let manifests = load_manifests_async(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to create");
    }
    // --dry-run=client previews with no kubeconfig at all.
    let client = connect_optional_client_dry(opts).await?;
    // Preflight every manifest before creating any.
    let mut prepared = Vec::new();
    for obj in manifests {
        let def = def_for_object_optional(client.as_ref(), &obj).await?;
        check_manifest_namespace(opts, &def, &obj)?;
        let ns = object_ns_optional(opts, client.as_ref(), &def, &obj);
        prepared.push((def, ns, obj));
    }
    for (def, ns, mut obj) in prepared {
        if let Some(ns) = &ns {
            if !obj.get("metadata").is_some_and(|m| m.is_object()) {
                obj["metadata"] = json!({});
            }
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let created =
            create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), obj).await?;
        result_line(
            &def,
            &created,
            if opts.dry_run.is_some() {
                "created (dry run)"
            } else {
                "created"
            },
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_create_generator(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // create secret generic|tls|docker-registry NAME ...
    let (subtype, name_idx) = if kind == "secret"
        && matches!(
            opts.rest.get(1).map(|s| s.as_str()),
            Some("generic" | "tls" | "docker-registry")
        ) {
        (opts.rest[1].clone(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    if name.is_empty() {
        bail!("error: You must specify a name.");
    }
    let mut data = serde_json::Map::new();
    for source in &args.sources {
        match source {
            super::typed::CreateSource::Literal(lit) => {
                // A literal without '=' (or with an empty key) is
                // an error, not silently dropped data.
                match lit.split_once('=') {
                    Some((k, v)) if !k.is_empty() => {
                        data.insert(k.into(), Value::String(v.into()));
                    }
                    _ => bail!("error: invalid --from-literal value \"{lit}\" (key=value)"),
                }
            }
            super::typed::CreateSource::File(file) => {
                let (key, path) = match file.split_once('=') {
                    Some((k, p)) => (k.to_string(), p.to_string()),
                    None => (
                        std::path::Path::new(file)
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        file.clone(),
                    ),
                };
                data.insert(key, Value::String(std::fs::read_to_string(path)?));
            }
            super::typed::CreateSource::EnvFile(file) => {
                for line in std::fs::read_to_string(file)?.lines() {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    if let Some((k, v)) = line.split_once('=') {
                        let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                        data.insert(k.trim().into(), Value::String(v.into()));
                    }
                }
            }
        }
    }
    let (resource, obj) = match kind {
        "configmap" | "cm" => (
            "configmaps",
            json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":name},"data":data}),
        ),
        "secret" => {
            let (secret_type, raw): (&str, serde_json::Map<String, Value>) = match subtype.as_str()
            {
                "tls" => {
                    let cert = args
                        .cert
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("error: --cert is required"))?;
                    let key = args
                        .key
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("error: --key is required"))?;
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        "tls.crt".into(),
                        Value::String(std::fs::read_to_string(cert)?),
                    );
                    raw.insert(
                        "tls.key".into(),
                        Value::String(std::fs::read_to_string(key)?),
                    );
                    ("kubernetes.io/tls", raw)
                }
                "docker-registry" => {
                    let server = args.docker_server.clone().unwrap_or_default();
                    let username = args.docker_username.clone().unwrap_or_default();
                    let password = args.docker_password.clone().unwrap_or_default();
                    let email = args.docker_email.clone().unwrap_or_default();
                    let auth = base64_encode(format!("{username}:{password}").as_bytes());
                    let config = json!({"auths": {server: {
                            "username": username, "password": password,
                            "email": email, "auth": auth}}});
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        ".dockerconfigjson".into(),
                        Value::String(config.to_string()),
                    );
                    ("kubernetes.io/dockerconfigjson", raw)
                }
                _ => ("Opaque", data),
            };
            let encoded: serde_json::Map<String, Value> = raw
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        Value::String(base64_encode(v.as_str().unwrap_or("").as_bytes())),
                    )
                })
                .collect();
            (
                "secrets",
                json!({"apiVersion":"v1","kind":"Secret","metadata":{"name":name},"type":secret_type,"data":encoded}),
            )
        }
        _ => (
            "serviceaccounts",
            json!({"apiVersion":"v1","kind":"ServiceAccount","metadata":{"name":name}}),
        ),
    };
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), resource).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), obj).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

pub(crate) async fn cmd_apply(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Apply(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let server_side = args.server_side;
    let prune = args.prune;
    if prune
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: --prune requires a non-empty -l/--selector");
    }
    if !args.args.is_empty() {
        bail!("error: unexpected argument \"{}\"", args.args[0]);
    }
    let manifests = load_manifests_or_kustomize(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to apply");
    }
    // Argument/manifest validation above runs before connecting;
    // --dry-run=client previews with no kubeconfig at all.
    let client = connect_optional_client_dry(opts).await?;
    if prune && client.is_none() {
        bail!(
            "error: --prune requires a cluster connection (cannot list objects to prune offline)"
        );
    }
    fn require_client(client: &Option<KubeClient>) -> Result<&KubeClient> {
        client.as_ref().ok_or_else(|| {
            anyhow::anyhow!("error: no kubeconfig available (only --dry-run=client works offline)")
        })
    }
    // Preflight every manifest before mutating any: a bad kind,
    // missing name, namespace mismatch, or non-object annotations
    // in document N must not leave documents 1..N applied.
    let mut prepared: Vec<(ResourceDef, Option<String>, Value)> = Vec::new();
    for obj in &manifests {
        let def = def_for_object_optional(client.as_ref(), obj).await?;
        check_manifest_namespace(opts, &def, obj)?;
        if obj_name(obj).is_empty() {
            bail!(
                "error: {} object has no metadata.name",
                obj.get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("manifest")
            );
        }
        if let Some(annotations) = obj.pointer("/metadata/annotations")
            && !annotations.is_object()
        {
            bail!("error: manifest metadata.annotations is not an object");
        }
        let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
        prepared.push((def, ns, obj.clone()));
    }
    for (def, ns, mut obj) in prepared {
        let def = &def;
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if opts.dry_run.as_deref() == Some("server") {
            let fm = args
                .field_manager
                .clone()
                .unwrap_or_else(|| "kubectl-oxide".into());
            let path = format!(
                "{}?fieldManager={}&dryRun=All",
                def.gvr.object_path(ns.as_deref(), &name),
                crate::resource::encode_segment(&fm)
            );
            let applied = require_client(&client)?
                .patch_typed(
                    &path,
                    "application/apply-patch+yaml",
                    crate::yaml::to_string(&obj)?.into_bytes(),
                )
                .await?;
            result_line(def, &applied, "configured (dry run)", opts);
            continue;
        }
        if opts.dry_run.is_some() {
            result_line(def, &obj, "configured (dry run)", opts);
            continue;
        }
        let client = require_client(&client)?;
        let existing = client.get(&def.gvr, ns.as_deref(), &name).await.ok();
        if server_side {
            let force = if args.force_conflicts {
                "&force=true"
            } else {
                ""
            };
            let fm = args
                .field_manager
                .clone()
                .unwrap_or_else(|| "kubectl-oxide".into());
            let path = format!(
                "{}?fieldManager={}{force}",
                def.gvr.object_path(ns.as_deref(), &name),
                crate::resource::encode_segment(&fm)
            );
            let applied = client
                .patch_typed(
                    &path,
                    "application/apply-patch+yaml",
                    crate::yaml::to_string(&obj)?.into_bytes(),
                )
                .await?;
            result_line(
                def,
                &applied,
                if existing.is_some() {
                    "configured"
                } else {
                    "created"
                },
                opts,
            );
            continue;
        }
        // Client-side apply: three-way merge against the
        // last-applied-configuration annotation, like kubectl.
        let manifest_json = serde_json::to_string(&obj)?;
        if !obj.get("metadata").map(|m| m.is_object()).unwrap_or(false) {
            obj["metadata"] = json!({});
        }
        if !obj
            .pointer("/metadata/annotations")
            .map(|a| a.is_object())
            .unwrap_or(false)
        {
            obj["metadata"]["annotations"] = json!({});
        }
        obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
            Value::String(manifest_json);
        match existing {
            None => {
                let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
                result_line(def, &created, "created", opts);
            }
            Some(current) => {
                let original: Value = current
                    .pointer(
                        "/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration",
                    )
                    .and_then(|v| v.as_str())
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or(json!({}));
                let mut patch = three_way_patch(&original, &obj, &current);
                // Never patch server-owned fields.
                if let Some(meta) = patch.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    for key in [
                        "uid",
                        "resourceVersion",
                        "creationTimestamp",
                        "generation",
                        "managedFields",
                    ] {
                        meta.remove(key);
                    }
                }
                if let Some(map) = patch.as_object_mut() {
                    map.remove("status");
                }
                let patched = client
                    .merge_patch(&def.gvr, ns.as_deref(), &name, patch)
                    .await?;
                result_line(def, &patched, "configured", opts);
            }
        }
    }
    if prune {
        prune_applied(require_client(&client)?, opts, &manifests).await?;
    }
    Ok(())
}

/// Prune allowlist by group+resource: a CRD that happens to be
/// named `deployments` in another group is not a Deployment and
/// must not be pruned.
pub(crate) fn prune_allowlisted(gvr: &Gvr) -> bool {
    matches!(
        (gvr.group.as_str(), gvr.resource.as_str()),
        (
            "",
            "configmaps" | "services" | "persistentvolumeclaims" | "serviceaccounts"
        ) | (
            "apps",
            "deployments" | "daemonsets" | "statefulsets" | "replicasets"
        ) | ("batch", "jobs" | "cronjobs")
            | ("networking.k8s.io", "ingresses" | "networkpolicies")
            | ("rbac.authorization.k8s.io", "roles" | "rolebindings")
            | ("autoscaling", "horizontalpodautoscalers")
            | ("policy", "poddisruptionbudgets")
    )
}

pub(crate) async fn prune_applied(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<()> {
    // Delete objects matching the selector whose kind/name/namespace
    // is not in the applied set, per resource type present.
    // Prune scope is each applied object's own namespace, never
    // the -n/context namespace alone: manifests pinned to prod
    // must not prune selector matches in default. Distinct
    // group/version/resource triples are distinct kinds even when
    // the plural collides.
    let mut kinds: Vec<(ResourceDef, Option<String>)> = Vec::new();
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for manifest in manifests {
        if let Ok(def) = def_for_object(client, manifest).await {
            let ns = object_ns(opts, client, &def, manifest);
            keep.insert(format!(
                "{}/{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                ns.clone().unwrap_or_default(),
                obj_name(manifest)
            ));
            if !kinds.iter().any(|(k, kns)| k.gvr == def.gvr && *kns == ns) {
                kinds.push((def, ns));
            }
        }
    }
    for (def, ns) in kinds {
        if !prune_allowlisted(&def.gvr) {
            eprintln!(
                "warning: skipping prune for {} (not in allowlist)",
                def.gvr.resource
            );
            continue;
        }
        let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
        for obj in objects {
            let key = format!(
                "{}/{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            if !keep.contains(&key) {
                let delete_ns = if def.namespaced {
                    Some(obj_namespace(&obj))
                } else {
                    None
                };
                if is_client_dry(opts) {
                    println!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                } else if is_server_dry(opts) {
                    client
                        .raw_request(
                            "DELETE",
                            &format!(
                                "{}?dryRun=All",
                                def.gvr.object_path(delete_ns, obj_name(&obj))
                            ),
                            Some(json!({
                                "kind": "DeleteOptions", "apiVersion": "v1",
                                "propagationPolicy": "Background", "dryRun": ["All"]
                            })),
                        )
                        .await?;
                    println!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                } else {
                    client.delete(&def.gvr, delete_ns, obj_name(&obj)).await?;
                    println!(
                        "{}/{} pruned",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn cmd_replace(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Replace(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let manifests = load_manifests_async(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to replace");
    }
    let client = connect_optional_client_dry(opts).await?;
    let force = args.force;
    // Preflight every manifest before replacing any (a nameless
    // or unknown-kind document N must not leave 1..N replaced,
    // and --force must never delete an unnamed object).
    let mut prepared: Vec<(ResourceDef, Option<String>, Value)> = Vec::new();
    for obj in &manifests {
        let def = def_for_object_optional(client.as_ref(), obj).await?;
        check_manifest_namespace(opts, &def, obj)?;
        if obj_name(obj).is_empty() {
            bail!(
                "error: {} object has no metadata.name",
                obj.get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("manifest")
            );
        }
        let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
        prepared.push((def, ns, obj.clone()));
    }
    for (def, ns, mut obj) in prepared {
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if is_client_dry(opts) {
            result_line(&def, &obj, "replaced (dry run)", opts);
            continue;
        }
        // Non-client-dry paths always have a client
        // (connect_optional_client_dry guarantees it).
        let Some(client) = client.as_ref() else {
            bail!("error: no kubeconfig available (only --dry-run=client works offline)");
        };
        // Server dry-run validates via a dry PUT even for --force:
        // a dry delete+create would either persist nothing to create
        // against or fail AlreadyExists on the live object.
        if force && !is_server_dry(opts) {
            let _ = client.delete(&def.gvr, ns.as_deref(), &name).await;
            let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
            result_line(&def, &created, "replaced", opts);
            continue;
        }
        if let Ok(existing) = client.get(&def.gvr, ns.as_deref(), &name).await
            && let Some(rv) = existing.pointer("/metadata/resourceVersion")
        {
            obj["metadata"]["resourceVersion"] = rv.clone();
        }
        let replaced = replace_maybe_dry(opts, client, &def, ns.as_deref(), &name, obj).await?;
        result_line(&def, &replaced, &dry_verb(opts, "replaced"), opts);
    }
    Ok(())
}

/// Namespace for deleting one listed object (#67): cluster-scoped
/// objects have no namespace — `Some("")` would build
/// `/namespaces//<resource>/<name>` and 404. Namespaced objects use
/// their own namespace (correct under `-A`), falling back to the
/// requested scope if the object somehow omits it.
pub(crate) fn delete_target_namespace(
    def: &ResourceDef,
    obj: &Value,
    fallback: Option<&str>,
) -> Option<String> {
    if !def.namespaced {
        return None;
    }
    let ns = obj_namespace(obj);
    if ns.is_empty() {
        fallback.map(|s| s.to_string())
    } else {
        Some(ns.to_string())
    }
}

/// `--grace-period` must be a non-negative integer and must be
/// honored on a real delete, not silently dropped (only the
/// server-dry-run path used to send it). `--force` means grace 0.
pub(crate) fn parse_delete_grace(grace: Option<&str>, force: bool) -> Result<Option<i64>> {
    let parsed = match grace {
        Some(value) => {
            let secs: i64 = value
                .parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --grace-period value \"{value}\""))?;
            if secs < 0 {
                bail!("error: --grace-period must be >= 0");
            }
            Some(secs)
        }
        None => None,
    };
    Ok(if force { Some(0) } else { parsed })
}

/// Group delete positionals by type: `pod a b`, `pod/a svc/b`,
/// `pod,svc` (with --all/selector), and mixes. A bare token after
/// a type is a name of that type; a `type/name` token switches type.
pub(crate) fn delete_positional_groups(positional: &[String]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for arg in positional {
        if let Some((ty, name)) = arg.split_once('/') {
            if let Some(existing) = groups.iter_mut().find(|(t, _)| t == ty) {
                existing.1.push(name.to_string());
            } else {
                groups.push((ty.to_string(), vec![name.to_string()]));
            }
        } else if arg.contains(',') && groups.is_empty() {
            for ty in arg.split(',').filter(|t| !t.is_empty()) {
                groups.push((ty.to_string(), Vec::new()));
            }
        } else if let Some(last) = groups.last_mut() {
            last.1.push(arg.clone());
        } else {
            groups.push((arg.clone(), Vec::new()));
        }
    }
    groups
}

/// `-o` formats that print the deleted object itself (upstream
/// delete: json|yaml|name|go-template|jsonpath|custom-columns,
/// no wide). Anything else is rejected before any mutation,
/// even for manually built opts that bypassed parse validation.
pub(crate) fn delete_output_needs_object(output: Option<&str>) -> Result<bool> {
    match output {
        None | Some("name") => Ok(false),
        Some("json" | "yaml") => Ok(true),
        Some(other)
            if [
                "jsonpath=",
                "jsonpath-as-json=",
                "go-template=",
                "go-template-file=",
                "custom-columns=",
                "custom-columns-file=",
            ]
            .iter()
            .any(|prefix| other.starts_with(prefix) && other.len() > prefix.len()) =>
        {
            Ok(true)
        }
        Some(other) => bail!("error: output format \"{other}\" not recognized for delete"),
    }
}

/// Fetch the live object for delete -o printing. Ok(None) is an
/// --ignore-not-found miss (skip the delete entirely).
async fn fetch_delete_object(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    ignore_not_found: bool,
) -> Result<Option<Value>> {
    match client.get(&def.gvr, ns, name).await {
        Ok(obj) => Ok(Some(obj)),
        Err(e)
            if ignore_not_found
                && (format!("{e}").contains("not found") || is_not_found(&format!("{e}"))) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// `--cascade` value -> DeleteOptions propagationPolicy.
/// Default (and bare `--cascade`) is background, upstream.
pub(crate) fn delete_propagation_policy(cascade: Option<&str>) -> Result<&'static str> {
    match cascade {
        None | Some("background") => Ok("Background"),
        Some("foreground") => Ok("Foreground"),
        Some("orphan") => Ok("Orphan"),
        Some(other) => {
            bail!("error: invalid --cascade value \"{other}\" (background|foreground|orphan)")
        }
    }
}

/// Effective `--wait` timeout: an explicit positive `--timeout`
/// bounds the wait; absent/`0` is upstream's "wait (nearly)
/// forever" (168h), not an immediate return.
pub(crate) fn delete_wait_timeout(timeout: Option<&str>) -> Result<std::time::Duration> {
    let secs = match timeout {
        Some(value) => crate::client::parse_duration_secs(value)
            .ok_or_else(|| anyhow::anyhow!("error: invalid --timeout value \"{value}\""))?,
        None => 0.0,
    };
    if secs <= 0.0 {
        return Ok(std::time::Duration::from_secs(168 * 3600));
    }
    std::time::Duration::try_from_secs_f64(secs)
        .map_err(|_| anyhow::anyhow!("error: invalid --timeout value"))
}

/// `--wait` (default true): poll each deleted object until it
/// is gone (NotFound, or recreated under a different UID),
/// like upstream's IsDeleted wait. A Forbidden/MethodNotAllowed
/// poll does not fail the delete (upstream: the caller may
/// delete without being allowed to watch the result); any
/// other poll error does. Timeout names the first survivor.
async fn wait_for_deleted(
    client: &KubeClient,
    targets: &[(ResourceDef, Option<String>, String, String)],
    timeout: std::time::Duration,
) -> Result<()> {
    let deadline = std::time::Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(std::time::Instant::now);
    let mut remaining: Vec<&(ResourceDef, Option<String>, String, String)> =
        targets.iter().collect();
    loop {
        let mut still: Vec<&(ResourceDef, Option<String>, String, String)> = Vec::new();
        for target in remaining {
            let (def, ns, name, uid) = target;
            let delete_ns = ns.as_deref().filter(|s| !s.is_empty());
            match client.get(&def.gvr, delete_ns, name).await {
                Ok(obj) => {
                    let live_uid = obj
                        .pointer("/metadata/uid")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if uid.is_empty() || live_uid.is_empty() || live_uid == uid {
                        still.push(target);
                    }
                    // Different UID: the deleted object is gone
                    // and a new one took the name.
                }
                Err(e) => {
                    let msg = format!("{e}");
                    if msg.contains("NotFound")
                        || msg.contains("code: 404")
                        || msg.contains("404 Not Found")
                        || msg.contains("Forbidden")
                        || msg.contains("code: 403")
                        || msg.contains("MethodNotAllowed")
                        || msg.contains("code: 405")
                    {
                        // Gone, or not allowed to observe it.
                    } else {
                        return Err(e);
                    }
                }
            }
        }
        remaining = still;
        if remaining.is_empty() {
            return Ok(());
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            let (def, _, name, _) = remaining[0];
            bail!(
                "error: timed out waiting for the condition on {}/{}",
                def.kind.to_lowercase(),
                crate::ui::clean_text(name)
            );
        }
        tokio::time::sleep(
            std::time::Duration::from_millis(500).min(deadline.saturating_duration_since(now)),
        )
        .await;
    }
}

pub(crate) async fn cmd_delete(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Delete(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // Validate before connecting/deleting anything: an invalid
    // -o must never delete first and fail at print time.
    let needs_object = delete_output_needs_object(opts.output.as_deref())?;
    let grace = parse_delete_grace(args.grace_period.as_deref(), args.force)?;
    let propagation_policy = delete_propagation_policy(args.cascade.as_deref())?;
    let wait_timeout = delete_wait_timeout(args.timeout.as_deref())?;
    // --wait defaults true upstream; dry runs never wait.
    let wait = args.wait.unwrap_or(true) && opts.dry_run.is_none();
    let manifest_source = !opts.filename.is_empty() || args.kustomize.is_some();
    let positional = positionals(&opts.rest);
    let has_selector = opts
        .selector
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        || opts
            .field_selector
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
    if manifest_source && !positional.is_empty() {
        bail!("error: -f/--filename and resource names cannot be specified together");
    }
    if manifest_source && has_selector {
        bail!("error: -f/--filename and a selector cannot be specified together");
    }
    if manifest_source && args.all {
        bail!("error: --all and -f/--filename cannot be specified together");
    }
    // Named/-f client dry-run previews offline; selector/--all
    // listing still needs a cluster (checked below).
    let client = connect_optional_client_dry(opts).await?;
    let ignore_not_found = opts.ignore_not_found;
    // (def, namespace, name, already-known object). The object is
    // retained for -o json/yaml/...: selector/--all targets come
    // from a list, -f targets from the manifest; named targets
    // are fetched before deleting (below), like upstream.
    let mut targets: Vec<(ResourceDef, Option<String>, String, Option<Value>)> = Vec::new();
    if manifest_source {
        let manifests = load_manifests_or_kustomize(opts).await?;
        if manifests.is_empty() {
            bail!("error: no objects passed to delete");
        }
        for obj in &manifests {
            let def = def_for_object_optional(client.as_ref(), obj).await?;
            check_manifest_namespace(opts, &def, obj)?;
            if obj_name(obj).is_empty() {
                bail!(
                    "error: {} object has no metadata.name",
                    obj.get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("manifest")
                );
            }
            let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
            targets.push((def, ns, obj_name(obj).to_string(), Some(obj.clone())));
        }
    } else if !positional.is_empty() {
        for (ty, names) in delete_positional_groups(&positional) {
            let def = resolve_def_optional(client.as_ref(), &ty).await?;
            let ns = scope_ns_optional(opts, client.as_ref(), &def);
            if names.is_empty() {
                // kubectl requires --all or a selector; never delete
                // a whole collection on a bare `delete <type>`.
                if !has_selector && !args.all {
                    bail!(
                        "error: resource(s) were provided, but no name, label selector, or --all flag specified"
                    );
                }
                let Some(client) = client.as_ref() else {
                    bail!(
                        "error: --all/selector delete requires a cluster connection (cannot list objects offline)"
                    );
                };
                let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
                for obj in objects {
                    targets.push((
                        def.clone(),
                        delete_target_namespace(&def, &obj, ns.as_deref()),
                        obj_name(&obj).to_string(),
                        Some(obj),
                    ));
                }
            } else {
                if args.all {
                    bail!("error: --all and resource names cannot be specified together");
                }
                if has_selector {
                    // Ignoring the selector would delete the named
                    // objects even when they do not match it.
                    bail!("error: a selector and resource names cannot be specified together");
                }
                for name in names {
                    if name.is_empty() {
                        bail!("error: resource name must not be empty");
                    }
                    targets.push((def.clone(), ns.clone(), name, None));
                }
            }
        }
    }
    if targets.is_empty() {
        // #75: delete <type> -l <no-match> prints No resources found, exit 0
        if opts.selector.is_some() || opts.field_selector.is_some() || args.all {
            if needs_object {
                // Upstream prints an empty List for -o json/yaml.
                print_objects_mixed(opts, &[], false)?;
            } else if opts.output.as_deref() != Some("name") {
                println!("No resources found");
            }
            return Ok(());
        }
        bail!("error: You must specify the type of resource to delete.");
    }
    let single = targets.len() == 1;
    let mut deleted: Vec<(ResourceDef, Value)> = Vec::new();
    // (def, namespace, name, uid) actually deleted, for --wait.
    let mut wait_targets: Vec<(ResourceDef, Option<String>, String, String)> = Vec::new();
    for (def, ns, name, known) in targets {
        // Resolve the object to print before mutating: a failed
        // fetch must not leave a deleted-but-unreported object.
        // Live object when a client exists (named and -f alike;
        // the manifest is not the live object); selector/--all
        // targets already carry the listed object, and offline
        // client dry-run previews the manifest / a stub identity.
        let object = if needs_object {
            let fetched = match (&known, client.as_ref()) {
                (Some(_), Some(client)) if manifest_source => Some(
                    fetch_delete_object(client, &def, ns.as_deref(), &name, ignore_not_found).await,
                ),
                (Some(obj), _) => Some(Ok(Some(obj.clone()))),
                (None, Some(client)) => Some(
                    fetch_delete_object(client, &def, ns.as_deref(), &name, ignore_not_found).await,
                ),
                (None, None) => None,
            };
            match fetched {
                Some(Ok(Some(obj))) => Some(obj),
                Some(Ok(None)) => continue,
                Some(Err(e)) => {
                    if !deleted.is_empty() {
                        let _ = print_objects_mixed(opts, &deleted, single);
                    }
                    return Err(e);
                }
                None => {
                    let mut stub = json!({
                        "apiVersion": if def.gvr.group.is_empty() {
                            def.gvr.version.clone()
                        } else {
                            format!("{}/{}", def.gvr.group, def.gvr.version)
                        },
                        "kind": def.kind,
                        "metadata": { "name": name },
                    });
                    if let Some(ns) = &ns {
                        stub["metadata"]["namespace"] = Value::String(ns.clone());
                    }
                    Some(stub)
                }
            }
        } else {
            None
        };
        if is_client_dry(opts) {
            if needs_object {
                deleted.push((def, object.unwrap()));
            } else if opts.output.as_deref() == Some("name") {
                println!(
                    "{}/{}",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(&name)
                );
            } else {
                println!(
                    "{}/{} deleted (dry run)",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(&name)
                );
            }
            continue;
        }
        let Some(client) = client.as_ref() else {
            bail!("error: no kubeconfig available (only --dry-run=client works offline)");
        };
        // UID of the object being deleted (live object when
        // fetched/listed, else the DELETE response below), so
        // --wait can tell "gone" from "recreated".
        let known_uid = object
            .as_ref()
            .or(known.as_ref())
            .and_then(|obj| obj.pointer("/metadata/uid"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let result = {
            let mut body = json!({
                "kind": "DeleteOptions",
                "apiVersion": "v1",
                "propagationPolicy": propagation_policy,
            });
            if let Some(secs) = grace {
                body["gracePeriodSeconds"] = json!(secs);
            }
            if is_server_dry(opts) {
                body["dryRun"] = json!(["All"]);
            }
            // Cluster-scoped targets collected via list may carry an
            // empty namespace; never emit `namespaces//`.
            let delete_ns = ns.as_deref().filter(|s| !s.is_empty());
            let path = def.gvr.object_path(delete_ns, &name);
            let path = if is_server_dry(opts) {
                format!("{path}?dryRun=All")
            } else {
                path
            };
            client.raw_request("DELETE", &path, Some(body)).await
        };
        match result {
            Ok(response) => {
                if wait {
                    // Status details.uid, or the returned object's
                    // metadata.uid when deletion is still pending.
                    let uid = if known_uid.is_empty() {
                        response
                            .pointer("/details/uid")
                            .or_else(|| response.pointer("/metadata/uid"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string()
                    } else {
                        known_uid
                    };
                    wait_targets.push((def.clone(), ns.clone(), name.clone(), uid));
                }
                if needs_object {
                    deleted.push((def, object.unwrap()));
                } else if opts.output.as_deref() == Some("name") {
                    println!(
                        "{}/{}",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(&name)
                    );
                } else {
                    println!(
                        "{}/{} {}",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(&name),
                        dry_verb(opts, "deleted")
                    );
                }
            }
            Err(e) => {
                if ignore_not_found
                    && (format!("{e}").contains("not found") || is_not_found(&format!("{e}")))
                {
                    continue;
                }
                // Report what was already deleted before failing.
                if needs_object && !deleted.is_empty() {
                    let _ = print_objects_mixed(opts, &deleted, single);
                }
                return Err(e);
            }
        }
    }
    if needs_object && !deleted.is_empty() {
        print_objects_mixed(opts, &deleted, single)?;
    }
    // Upstream prints each deletion, then waits for all of them
    // to be gone (finalizers included) unless --wait=false.
    if wait
        && !wait_targets.is_empty()
        && let Some(client) = client.as_ref()
    {
        wait_for_deleted(client, &wait_targets, wait_timeout).await?;
    }
    Ok(())
}

/// Positionals from rest, skipping flags and their values.
pub fn positionals(rest: &[String]) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-p",
        "--patch",
        "--set",
        "--set-string",
        "--set-json",
        "--set-file",
        "--set-literal",
        "--values",
        "--show-only",
        "--output-dir",
        "--kube-version",
        "--api-versions",
        "--destination",
        "-d",
        "--history-max",
        "--keyring",
        "--username",
        "--password",
        "--ca-file",
        "--cert-file",
        "--key-file",
        "--timeout",
        "--version",
        "--repo",
        "--type",
        "--replicas",
        "--port",
        "--target-port",
        "--name",
        "--image",
        "--restart",
        "--min",
        "--max",
        "--cpu-percent",
        "--for",
        "--timeout",
        "--to-revision",
        "--grace-period",
        "--limits",
        "--requests",
        "--from-literal",
        "--from-file",
        "-c",
        "--container",
        "--tail",
        "--since",
        "--selector",
        "-l",
        "--field-selector",
        "--include",
        "--exclude",
        "--output",
        "-output",
        "--kubernetes-version",
        "-kubernetes-version",
        "--schema-location",
        "--api-version",
        "--cert",
        "--key",
        "--docker-server",
        "--docker-username",
        "--docker-password",
        "--docker-email",
        "--duration",
        "--address",
        "--include",
        "--exclude",
        "--from-env-file",
        "--tcp",
        "--external-name",
        "--clusterip",
        "--schedule",
        "--limits",
        "--requests",
        "--certificate-authority",
        "--tls-server-name",
        "--proxy-url",
        "--field-manager",
        "--api-group",
        "--verbs",
        "--categories",
        "--kustomize",
        "-k",
        "--cascade",
        "--description",
        "--node-port",
        "--from",
        "-d",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" {
            out.extend_from_slice(&rest[i + 1..]);
            break;
        }
        if VALUE_FLAGS.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}

pub fn flag_value(rest: &[String], flag: &str) -> Option<String> {
    // pflag semantics: last occurrence wins.
    let mut result = None;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
            result = Some(v.to_string());
        }
    }
    result
}

pub(crate) async fn cmd_patch(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Patch(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let patch_text = args
        .patch
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: must specify --patch"))?;
    let patch_type = args
        .patch_type
        .clone()
        .unwrap_or_else(|| "strategic".into());
    // An unknown --type must not silently become strategic-merge.
    let content_type = match patch_type.as_str() {
        "merge" => "application/merge-patch+json",
        "json" => "application/json-patch+json",
        "strategic" => "application/strategic-merge-patch+json",
        other => bail!("error: invalid --type value \"{other}\" (merge|json|strategic)"),
    };
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to patch.");
    }
    for name in names {
        if is_client_dry(opts) {
            if matches!(opts.output.as_deref(), Some("yaml" | "json")) {
                let mut obj = client.get(&def.gvr, ns.as_deref(), &name).await?;
                if let Ok(patch) = serde_json::from_str::<Value>(&patch_text) {
                    crate::kubectl::kustomize::strategic_merge(&mut obj, &patch);
                }
                print_objects(opts, &def, &[obj], true)?;
            } else {
                println!(
                    "{}/{} patched (dry run)",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(&name)
                );
            }
            continue;
        }
        // Server dry-run must reach the apiserver so invalid patches
        // (e.g. JSON Patch removing a missing path) fail validation.
        let path = if is_server_dry(opts) {
            format!("{}?dryRun=All", def.gvr.object_path(ns.as_deref(), &name))
        } else {
            def.gvr.object_path(ns.as_deref(), &name)
        };
        let patched = client
            .patch_typed(&path, content_type, patch_text.clone().into_bytes())
            .await?;
        result_line(&def, &patched, &dry_verb(opts, "patched"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_scale(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Scale(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let replicas: i64 = match &args.replicas {
        Some(v) => {
            let n: i64 = v
                .parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --replicas value \"{v}\""))?;
            if n < 0 {
                bail!("error: --replicas must be >= 0");
            }
            n
        }
        None => bail!("error: --replicas is required"),
    };
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to scale.");
    }
    for name in names {
        let patched = merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            ns.as_deref(),
            &name,
            json!({"spec": {"replicas": replicas}}),
            None,
        )
        .await?;
        result_line(&def, &patched, &dry_verb(opts, "scaled"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_label_annotate(opts: &GlobalOpts, annotate: bool) -> Result<()> {
    let (positional, overwrite) = match &opts.typed {
        super::typed::TypedCommand::Label(a) => (&a.args, a.overwrite),
        super::typed::TypedCommand::Annotate(a) => (&a.args, a.overwrite),
        _ => unreachable!("dispatch"),
    };
    let client = connect(opts).await?;
    let (ty, rest) = parse_type_names(positional);
    // rest = names..., then k=v / k- pairs (contain = or end with -)
    let (names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name.");
    }
    if pairs.is_empty() {
        bail!(
            "error: at least one {} update is required",
            if annotate { "annotation" } else { "label" }
        );
    }
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let field = if annotate { "annotations" } else { "labels" };
    let mut patch_map = serde_json::Map::new();
    for pair in &pairs {
        if let Some((k, v)) = pair.split_once('=') {
            patch_map.insert(k.into(), Value::String(v.into()));
        } else if let Some(k) = pair.strip_suffix('-') {
            patch_map.insert(k.into(), Value::Null);
        }
    }
    for name in names {
        let mut base = None;
        if !overwrite {
            let current = client.get(&def.gvr, ns.as_deref(), &name).await?;
            let existing = current.pointer(&format!("/metadata/{field}"));
            for (k, v) in &patch_map {
                if v.is_null() {
                    continue;
                }
                if let Some(old) = existing.and_then(|m| m.get(k)).and_then(|v| v.as_str())
                    && Some(old) != v.as_str()
                {
                    bail!("error: '{k}' already has a value ({old}), and --overwrite is false");
                }
            }
            base = Some(current);
        }
        let patched = merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            ns.as_deref(),
            &name,
            json!({"metadata": {field: patch_map.clone()}}),
            base,
        )
        .await?;
        result_line(
            &def,
            &patched,
            &dry_verb(opts, if annotate { "annotated" } else { "labeled" }),
            opts,
        );
    }
    Ok(())
}

/// Parse `--timeout` as a Go duration (`5s`, `1m`, `1m30s`).
/// `default_secs` applies when the flag is absent; an explicit `0`
/// means no timeout (kubectl semantics). Invalid values error
/// instead of silently falling back.
pub(crate) fn parse_timeout_flag(
    opts: &GlobalOpts,
    default_secs: Option<f64>,
) -> Result<Option<std::time::Duration>> {
    let secs = match opts.typed.timeout() {
        Some(v) => crate::client::parse_duration_secs(v)
            .ok_or_else(|| anyhow::anyhow!("error: invalid --timeout value \"{v}\""))?,
        None => match default_secs {
            Some(secs) => secs,
            None => return Ok(None),
        },
    };
    if secs <= 0.0 {
        return Ok(None);
    }
    std::time::Duration::try_from_secs_f64(secs)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("error: invalid --timeout value"))
}

/// Await `fut`, but never past `deadline`: the kube-rs retry layer
/// retries 429/5xx with its own backoff, so without this a single
/// request (e.g. a PDB-refused eviction) can hang far past the
/// caller's `--timeout`.
pub(crate) async fn await_before_deadline<T>(
    deadline: Option<std::time::Instant>,
    timeout_msg: &str,
    fut: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    match deadline {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            tokio::time::timeout(remaining, fut)
                .await
                .map_err(|_| anyhow::anyhow!("{timeout_msg}"))?
        }
        None => fut.await,
    }
}

/// Why a rollout is not finished yet, or `None` when it is complete
/// (kubectl `rollout status` semantics, #60): the controller must
/// have observed the latest generation, all desired replicas must
/// be updated, no old replicas may remain, and all desired
/// replicas must be available/ready. Checking only
/// ready==updated==desired false-greens stuck rolling updates
/// (old pod available, new pod failing) in CI.
pub(crate) fn rollout_waiting_reason(kind: &str, obj: &Value) -> Option<String> {
    let field = |path: &str| obj.pointer(path).and_then(|v| v.as_i64()).unwrap_or(0);
    let generation = field("/metadata/generation");
    let observed = field("/status/observedGeneration");
    if generation > observed {
        return Some("deployment spec update not yet observed...".into());
    }
    let (desired, replicas, updated, ready, available) = if kind == "DaemonSet" {
        (
            field("/status/desiredNumberScheduled"),
            field("/status/currentNumberScheduled"),
            field("/status/updatedNumberScheduled"),
            field("/status/numberReady"),
            field("/status/numberAvailable"),
        )
    } else {
        let desired = obj
            .pointer("/spec/replicas")
            .and_then(|v| v.as_i64())
            .unwrap_or(1);
        let ready = field("/status/readyReplicas");
        // StatefulSet availableReplicas is newer than readyReplicas;
        // fall back to ready when the field is absent entirely.
        let available =
            if kind == "StatefulSet" && obj.pointer("/status/availableReplicas").is_none() {
                ready
            } else {
                field("/status/availableReplicas")
            };
        (
            desired,
            field("/status/replicas"),
            field("/status/updatedReplicas"),
            ready,
            available,
        )
    };
    if updated < desired {
        return Some(format!(
            "{updated} out of {desired} new replicas have been updated..."
        ));
    }
    if replicas > updated {
        return Some(format!(
            "{} old replicas are pending termination...",
            replicas - updated
        ));
    }
    if available < desired || ready < desired {
        return Some(format!(
            "{} of {desired} updated replicas are available...",
            available.min(ready)
        ));
    }
    None
}

pub(crate) async fn cmd_rollout(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Rollout(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // Validate --timeout before connecting so a bad value fails fast.
    let timeout = parse_timeout_flag(opts, None)?;
    let client = connect(opts).await?;
    let sub = args.subcommand();
    let positional = args.args();
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to rollout.");
    }
    let (ty, names) = parse_type_names(positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    for name in &names {
        match sub {
            "status" => {
                // kubectl defaults --watch=true for rollout status;
                // only an explicit --watch=false prints once (#60).
                let watch = !opts.watch_set || opts.watch;
                let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
                let mut last_reason: Option<String> = None;
                loop {
                    let obj = await_before_deadline(
                        deadline,
                        "error: timed out waiting for the condition",
                        client.get(&def.gvr, ns.as_deref(), name),
                    )
                    .await?;
                    match rollout_waiting_reason(&def.kind, &obj) {
                        None => {
                            println!(
                                "{}/{} successfully rolled out",
                                crate::ui::clean_text(&def.kind.to_lowercase()),
                                crate::ui::clean_text(name)
                            );
                            break;
                        }
                        Some(reason) => {
                            if last_reason.as_deref() != Some(&reason) {
                                println!(
                                    "Waiting for {}/{name} rollout to finish: {reason}",
                                    def.kind.to_lowercase()
                                );
                                last_reason = Some(reason);
                            }
                            if !watch {
                                break;
                            }
                            let sleep = match deadline {
                                Some(deadline) => {
                                    let remaining = deadline
                                        .saturating_duration_since(std::time::Instant::now());
                                    if remaining.is_zero() {
                                        bail!("error: timed out waiting for the condition");
                                    }
                                    remaining.min(std::time::Duration::from_secs(2))
                                }
                                None => std::time::Duration::from_secs(2),
                            };
                            tokio::time::sleep(sleep).await;
                        }
                    }
                }
            }
            "history" => {
                let rs_gvr = Gvr::new("apps", "v1", "replicasets");
                let sets = client
                    .list(&rs_gvr, ns.as_deref())
                    .await
                    .unwrap_or_default();
                println!("REVISION  CHANGE-CAUSE");
                let mut revisions: Vec<(i64, String)> = sets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .map(|rs| {
                        (
                            rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0),
                            rs.pointer("/metadata/annotations/kubernetes.io~1change-cause")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                        )
                    })
                    .collect();
                revisions.sort();
                for (rev, cause) in revisions {
                    println!("{rev}         {}", crate::ui::clean_text(&cause));
                }
            }
            "restart" => {
                let now = crate::util::now_rfc3339();
                let patched = merge_patch_maybe_dry(
                    opts,
                    &client,
                    &def,
                    ns.as_deref(),
                    name,
                    json!({"spec": {"template": {"metadata": {"annotations": {
                        "kubectl.kubernetes.io/restartedAt": now
                    }}}}}),
                    None,
                )
                .await?;
                result_line(&def, &patched, &dry_verb(opts, "restarted"), opts);
            }
            "pause" | "resume" => {
                let patched = merge_patch_maybe_dry(
                    opts,
                    &client,
                    &def,
                    ns.as_deref(),
                    name,
                    json!({"spec": {"paused": sub == "pause"}}),
                    None,
                )
                .await?;
                result_line(
                    &def,
                    &patched,
                    &dry_verb(opts, if sub == "pause" { "paused" } else { "resumed" }),
                    opts,
                );
            }
            "undo" => {
                // Roll back to previous ReplicaSet template.
                let rs_gvr = Gvr::new("apps", "v1", "replicasets");
                let sets = client
                    .list(&rs_gvr, ns.as_deref())
                    .await
                    .unwrap_or_default();
                let mut owned: Vec<&Value> = sets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                owned.sort_by_key(|rs| {
                    rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(0)
                });
                let target_rev = args.to_revision().and_then(|v| v.parse::<i64>().ok());
                let target = match target_rev {
                    Some(rev) => owned.iter().find(|rs| {
                        rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<i64>().ok())
                            == Some(rev)
                    }),
                    None => owned.iter().rev().nth(1),
                }
                .ok_or_else(|| anyhow::anyhow!("error: no rollout history found"))?;
                let template = target
                    .pointer("/spec/template")
                    .cloned()
                    .unwrap_or(json!({}));
                let patched = merge_patch_maybe_dry(
                    opts,
                    &client,
                    &def,
                    ns.as_deref(),
                    name,
                    json!({"spec": {"template": template}}),
                    None,
                )
                .await?;
                result_line(&def, &patched, &dry_verb(opts, "rolled back"), opts);
            }
            other => bail!("error: unknown rollout subcommand \"{other}\""),
        }
    }
    Ok(())
}

pub(crate) async fn cmd_set(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Set(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let sub = args.subcommand();
    let positional = args.args();
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to set.");
    }
    let (ty, rest) = parse_type_names(positional);
    let (names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    for name in &names {
        let mut obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        // Pod spec location: spec.template.spec for workloads, spec for pods.
        let pod_spec_ptr = if def.gvr.resource == "pods" {
            "/spec"
        } else {
            "/spec/template/spec"
        };
        match sub {
            "image" => {
                for pair in &pairs {
                    let Some((container, image)) = pair.split_once('=') else {
                        bail!("error: invalid set image update \"{pair}\" (CONTAINER=IMAGE)");
                    };
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            if (container == "*"
                                || c.get("name").and_then(|v| v.as_str()) == Some(container))
                                && let Some(obj) = c.as_object_mut()
                            {
                                obj.insert("image".into(), Value::String(image.into()));
                            }
                        }
                    }
                }
            }
            "env" => {
                for pair in &pairs {
                    // KEY- removes the env var (kubectl set env).
                    let (key, value) = match pair.split_once('=') {
                        Some((key, value)) => (key, Some(value)),
                        None => (pair.strip_suffix('-').unwrap_or(pair), None),
                    };
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            // Non-object container entry: skip, don't
                            // panic on malformed cluster data (#66).
                            let Some(container_obj) = c.as_object_mut() else {
                                continue;
                            };
                            let env = container_obj.entry("env").or_insert_with(|| json!([]));
                            if let Some(arr) = env.as_array_mut() {
                                arr.retain(|e| e.get("name").and_then(|v| v.as_str()) != Some(key));
                                if let Some(value) = value {
                                    arr.push(json!({"name": key, "value": value}));
                                }
                            }
                        }
                    }
                }
            }
            "resources" => {
                // --limits=cpu=500m,memory=512Mi --requests=...
                for (field, spec) in [("limits", args.limits()), ("requests", args.requests())] {
                    if let Some(spec) = spec
                        && let Some(containers) = obj
                            .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                            .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            if !c.is_object() {
                                continue;
                            }
                            for pair in spec.split(',') {
                                if let Some((k, v)) = pair.split_once('=') {
                                    c["resources"][field][k] = Value::String(v.into());
                                }
                            }
                        }
                    }
                }
            }
            other => bail!("error: unknown set subcommand \"{other}\" (image|env|resources)"),
        }
        let patch = if def.gvr.resource == "pods" {
            json!({"spec": obj.get("spec").cloned().unwrap_or(json!({}))})
        } else {
            json!({"spec": {"template": {"spec": obj
                .pointer("/spec/template/spec")
                .cloned()
                .unwrap_or(json!({}))}}})
        };
        let replaced =
            merge_patch_maybe_dry(opts, &client, &def, ns.as_deref(), name, patch, Some(obj))
                .await?;
        result_line(
            &def,
            &replaced,
            &dry_verb(opts, &format!("{sub} updated")),
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_expose(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Expose(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let port: i64 = match &args.port {
        Some(v) => crate::kubectl::kustomize::parse_port(v, "--port")?,
        None => bail!("error: --port is required"),
    };
    // A named targetPort stays a string; an invalid numeric one
    // errors instead of silently becoming --port.
    let target_port: Value = match &args.target_port {
        Some(v) if v.chars().all(|c| c.is_ascii_digit()) => {
            json!(crate::kubectl::kustomize::parse_port(v, "--target-port")?)
        }
        Some(v) if !v.is_empty() => json!(v),
        _ => json!(port),
    };
    let svc_type = args
        .service_type
        .clone()
        .unwrap_or_else(|| "ClusterIP".into());
    if !matches!(
        svc_type.as_str(),
        "ClusterIP" | "NodePort" | "LoadBalancer" | "ExternalName"
    ) {
        bail!("error: invalid --type value \"{svc_type}\"");
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to expose.");
    }
    for name in &names {
        let source = client.get(&def.gvr, ns.as_deref(), name).await?;
        let selector = source
            .pointer("/spec/template/metadata/labels")
            .or_else(|| source.pointer("/metadata/labels"))
            .cloned()
            .unwrap_or(json!({}));
        if selector.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            bail!("error: couldn't find selector for {name}; refusing to expose all pods");
        }
        let svc_name = args.name.clone().unwrap_or_else(|| name.clone());
        let svc = json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": {"name": svc_name, "labels": {"run": name}},
            "spec": {"type": svc_type, "selector": selector,
                     "ports": [{"port": port, "targetPort": target_port}]}
        });
        let svc_def = resolve_def(&client, "services").await?;
        let created = create_maybe_dry(opts, &client, &svc_def, ns.as_deref(), svc).await?;
        result_line(&svc_def, &created, &dry_verb(opts, "exposed"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_run(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Run(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let positional = &args.args;
    let name = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let image = args
        .image
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: --image is required"))?;
    if name.is_empty() || image.is_empty() {
        bail!("error: You must specify a pod name and --image.");
    }
    let restart = args.restart.clone().unwrap_or_else(|| "Always".into());
    if !matches!(restart.as_str(), "Always" | "OnFailure" | "Never") {
        bail!("error: invalid --restart value \"{restart}\" (Always|OnFailure|Never)");
    }
    let run_port: Option<i64> = match &args.port {
        Some(v) => Some(crate::kubectl::kustomize::parse_port(v, "--port")?),
        None => None,
    };
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    let mut container = json!({"name": name, "image": image});
    if !command.is_empty() {
        if args.command_only {
            container["command"] = json!(command);
        } else {
            container["args"] = json!(command);
        }
    }
    if let Some(port) = run_port {
        container["ports"] = json!([{"containerPort": port}]);
    }
    let pod = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "labels": {"run": name}},
        "spec": {"restartPolicy": restart, "containers": [container]}
    });
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), "pods").await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), pod).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

pub(crate) async fn cmd_autoscale(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Autoscale(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let (ty, names) = parse_type_names(&args.args);
    let parse_nonneg = |value: &Option<String>, flag: &str, default: Option<i64>| -> Result<i64> {
        match value {
            Some(v) => {
                let n: i64 = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid {flag} value \"{v}\""))?;
                if n < 0 {
                    bail!("error: {flag} must be >= 0");
                }
                Ok(n)
            }
            None => default.ok_or_else(|| anyhow::anyhow!("error: {flag} is required")),
        }
    };
    let min = parse_nonneg(&args.min, "--min", Some(1))?;
    let max = parse_nonneg(&args.max, "--max", None)?;
    let cpu = parse_nonneg(&args.cpu_percent, "--cpu-percent", Some(80))?;
    if max == 0 || min > max {
        bail!("error: --max must be >= 1 and >= --min");
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to autoscale.");
    }
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), &ty).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    for name in &names {
        let hpa = json!({
            "apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler",
            "metadata": {"name": args.name.clone().unwrap_or_else(|| name.clone())},
            "spec": {
                "scaleTargetRef": {"apiVersion": format!("{}/{}", def.gvr.group, def.gvr.version).trim_start_matches('/').to_string(),
                                   "kind": def.kind, "name": name},
                "minReplicas": min, "maxReplicas": max,
                "metrics": [{"type": "Resource", "resource": {"name": "cpu",
                    "target": {"type": "Utilization", "averageUtilization": cpu}}}]
            }
        });
        let hpa_def = resolve_def_optional(client.as_ref(), "hpa").await?;
        let created =
            create_maybe_dry_optional(opts, client.as_ref(), &hpa_def, ns.as_deref(), hpa).await?;
        result_line(&hpa_def, &created, &dry_verb(opts, "autoscaled"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_wait(opts: &GlobalOpts) -> Result<()> {
    // #79: invalid --timeout errors (was silently 30s); 0 = no timeout.
    let timeout = parse_timeout_flag(opts, Some(30.0))?;
    let super::typed::TypedCommand::Wait(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    if names.is_empty() {
        bail!("error: You must specify a resource name to wait on.");
    }
    let condition = args
        .for_condition
        .clone()
        .unwrap_or_else(|| "condition=Ready".into());
    let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
    loop {
        let mut all_met = true;
        for name in &names {
            let obj = match client.get(&def.gvr, ns.as_deref(), name).await {
                Ok(obj) => obj,
                Err(_) if condition == "delete" => continue,
                Err(e) => return Err(e),
            };
            let met = if let Some(cond) = condition.strip_prefix("condition=") {
                let (cond, want) = match cond.split_once('=') {
                    Some((c, w)) => (c, w),
                    None => (cond, "True"),
                };
                obj.pointer("/status/conditions")
                    .and_then(|v| v.as_array())
                    .map(|conds| {
                        conds.iter().any(|c| {
                            c.get("type").and_then(|v| v.as_str()) == Some(cond)
                                && c.get("status").and_then(|v| v.as_str()) == Some(want)
                        })
                    })
                    .unwrap_or(false)
            } else if let Some(expr) = condition.strip_prefix("jsonpath=") {
                // --for=jsonpath='{.status.phase}'=Running
                match expr.rsplit_once('=') {
                    Some((path, want)) => {
                        jsonpath(path, &obj).first().map(|v| v.as_str()) == Some(want)
                    }
                    None => !jsonpath(expr, &obj).is_empty(),
                }
            } else {
                false // delete: get succeeded, so not deleted yet
            };
            if !met {
                all_met = false;
            }
        }
        if all_met {
            for name in &names {
                println!(
                    "{}/{} condition met",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(name)
                );
            }
            return Ok(());
        }
        if deadline.is_some_and(|d| std::time::Instant::now() > d) {
            bail!(
                "error: timed out waiting for the condition on {}/{:?}",
                def.kind.to_lowercase(),
                names
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

pub(crate) async fn cmd_diff(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Diff(_args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let mut exit = 0;
    fn normalize(value: &Value) -> Value {
        let mut clean = value.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|m| m.as_object_mut()) {
            for key in [
                "managedFields",
                "uid",
                "creationTimestamp",
                "generation",
                "resourceVersion",
                "selfLink",
            ] {
                meta.remove(key);
            }
            if let Some(ann) = meta.get_mut("annotations").and_then(|a| a.as_object_mut()) {
                ann.remove("kubectl.kubernetes.io/last-applied-configuration");
                ann.remove("deployment.kubernetes.io/revision");
            }
            for key in ["annotations", "labels"] {
                if meta
                    .get(key)
                    .and_then(|v| v.as_object())
                    .map(|m| m.is_empty())
                    .unwrap_or(false)
                {
                    meta.remove(key);
                }
            }
        }
        if let Some(map) = clean.as_object_mut() {
            map.remove("status");
        }
        clean
    }
    for obj in load_manifests_async(opts).await? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &client, &def, &obj);
        let name = obj_name(&obj).to_string();
        let live = client.get(&def.gvr, ns.as_deref(), &name).await.ok();
        let live_yaml = live
            .as_ref()
            .map(|v| crate::yaml::to_string(&normalize(v)).unwrap_or_default())
            .unwrap_or_default();
        let mut desired = normalize(&obj);
        if let Some(ns) = &ns {
            desired["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let desired_yaml = crate::yaml::to_string(&desired)?;
        if live_yaml == desired_yaml {
            continue;
        }
        exit = 1;
        println!(
            "diff -u -N {}/{name} {}/{name}",
            def.kind.to_lowercase(),
            def.kind.to_lowercase()
        );
        // Simple line diff.
        let live_lines: Vec<&str> = live_yaml.lines().collect();
        let desired_lines: Vec<&str> = desired_yaml.lines().collect();
        for line in &live_lines {
            if !desired_lines.contains(line) {
                if opts.color {
                    println!("\x1b[31m-{}\x1b[0m", crate::ui::clean_text(line));
                } else {
                    println!("-{}", crate::ui::clean_text(line));
                }
            }
        }
        for line in &desired_lines {
            if !live_lines.contains(line) {
                if opts.color {
                    println!("\x1b[32m+{}\x1b[0m", crate::ui::clean_text(line));
                } else {
                    println!("+{}", crate::ui::clean_text(line));
                }
            }
        }
    }
    if exit != 0 {
        return Err(crate::util::ExitError(exit).into());
    }
    Ok(())
}
pub(crate) async fn cmd_edit(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Edit(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let editor = std::env::var("KUBE_EDITOR")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    for name in &names {
        let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        let mut clean = obj.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|v| v.as_object_mut()) {
            meta.remove("managedFields");
        }
        // 0o700 random dir + 0o600 create_new file from the start:
        // edited YAML may be a Secret, no world-readable window (#65).
        let dir_guard = crate::fsutil::private_temp_dir("kubectl-oxide-edit")?;
        let file = dir_guard.path().join("edit.yaml");
        crate::fsutil::write_private_file(&file, crate::yaml::to_string(&clean)?.as_bytes())?;
        let mut editor_parts = editor.split_whitespace();
        let editor_bin = editor_parts.next().unwrap_or("vi");
        let editor_args: Vec<&str> = editor_parts.collect();
        let status = std::process::Command::new(editor_bin)
            .args(&editor_args)
            .arg(&file)
            .env_remove("KUBE_OXIDE_TOKEN")
            .status();
        let edited_text = std::fs::read_to_string(&file);
        drop(dir_guard);
        let status = status?;
        if !status.success() {
            bail!("error: editor exited with {status}");
        }
        let edited: Value = crate::yaml::from_str(&edited_text?)?;
        if edited == clean {
            println!("Edit cancelled, no changes made.");
            continue;
        }
        let replaced = client
            .replace(&def.gvr, ns.as_deref(), name, edited)
            .await?;
        result_line(&def, &replaced, "edited", opts);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(namespaced: bool) -> ResourceDef {
        ResourceDef {
            gvr: Gvr::new("rbac.authorization.k8s.io", "v1", "clusterroles"),
            kind: "ClusterRole".into(),
            namespaced,
            aliases: &[],
        }
    }

    #[test]
    fn delete_target_namespace_cluster_scoped_is_none() {
        // #67: `delete clusterrole -l ...` / `--all` must not send
        // DELETE .../namespaces//clusterroles/<name>.
        let obj = json!({"metadata": {"name": "audit"}});
        assert_eq!(delete_target_namespace(&def(false), &obj, None), None);
        assert_eq!(
            delete_target_namespace(&def(false), &obj, Some("default")),
            None
        );
        // Even a stray namespace on the object is ignored.
        let obj = json!({"metadata": {"name": "audit", "namespace": "kube-system"}});
        assert_eq!(delete_target_namespace(&def(false), &obj, None), None);
    }

    #[test]
    fn delete_target_namespace_namespaced_uses_object_namespace() {
        let obj = json!({"metadata": {"name": "web", "namespace": "prod"}});
        // Under -A the fallback scope is None; the object's own
        // namespace wins.
        assert_eq!(
            delete_target_namespace(&def(true), &obj, None).as_deref(),
            Some("prod")
        );
        let obj = json!({"metadata": {"name": "web"}});
        assert_eq!(
            delete_target_namespace(&def(true), &obj, Some("staging")).as_deref(),
            Some("staging")
        );
        let obj = json!({"metadata": {"name": "web", "namespace": ""}});
        assert_eq!(
            delete_target_namespace(&def(true), &obj, Some("staging")).as_deref(),
            Some("staging")
        );
    }

    #[test]
    fn delete_grace_and_positional_groups() {
        assert_eq!(parse_delete_grace(None, false).unwrap(), None);
        assert_eq!(parse_delete_grace(Some("30"), false).unwrap(), Some(30));
        assert_eq!(parse_delete_grace(Some("30"), true).unwrap(), Some(0));
        assert!(parse_delete_grace(Some("banana"), false).is_err());
        assert!(parse_delete_grace(Some("-1"), false).is_err());
        // --cascade mapping/default; --timeout 0/absent waits
        // (nearly) forever upstream, positive bounds the wait.
        assert_eq!(delete_propagation_policy(None).unwrap(), "Background");
        assert_eq!(
            delete_propagation_policy(Some("foreground")).unwrap(),
            "Foreground"
        );
        assert_eq!(delete_propagation_policy(Some("orphan")).unwrap(), "Orphan");
        assert!(delete_propagation_policy(Some("true")).is_err());
        assert_eq!(
            delete_wait_timeout(None).unwrap(),
            std::time::Duration::from_secs(168 * 3600)
        );
        assert_eq!(
            delete_wait_timeout(Some("0")).unwrap(),
            std::time::Duration::from_secs(168 * 3600)
        );
        assert_eq!(
            delete_wait_timeout(Some("5s")).unwrap(),
            std::time::Duration::from_secs(5)
        );
        assert!(delete_wait_timeout(Some("banana")).is_err());
        let groups = |args: &[&str]| {
            delete_positional_groups(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            groups(&["pod", "a", "b"]),
            [("pod".into(), vec!["a".into(), "b".into()])]
        );
        // `delete pod/a svc/b` must not delete a pod named "svc/b".
        assert_eq!(
            groups(&["pod/a", "svc/b", "pod/c"]),
            [
                ("pod".into(), vec!["a".into(), "c".into()]),
                ("svc".into(), vec!["b".into()]),
            ]
        );
        assert_eq!(
            groups(&["pod,svc"]),
            [("pod".into(), vec![]), ("svc".into(), vec![])]
        );
        // Space-form value flags are not positionals (apply
        // --field-manager mgr / -k dir used to bail as unexpected).
        assert_eq!(
            positionals(&[
                "--field-manager".into(),
                "mgr".into(),
                "-k".into(),
                "dir".into(),
            ]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn token_duration_and_prune_allowlist() {
        assert_eq!(parse_token_duration(None).unwrap(), 3600);
        assert_eq!(parse_token_duration(Some("2h")).unwrap(), 7200);
        assert!(parse_token_duration(Some("banana")).is_err());
        assert!(parse_token_duration(Some("0")).is_err());
        assert!(parse_token_duration(Some("-5m")).is_err());
        assert!(prune_allowlisted(&Gvr::new("apps", "v1", "deployments")));
        assert!(prune_allowlisted(&Gvr::new("", "v1", "configmaps")));
        // Same plural, foreign group: not pruneable.
        assert!(!prune_allowlisted(&Gvr::new(
            "example.com",
            "v1",
            "deployments"
        )));
        assert!(!prune_allowlisted(&Gvr::new("", "v1", "secrets")));
        assert!(!prune_allowlisted(&Gvr::new("", "v1", "namespaces")));
    }

    #[test]
    fn manifest_namespace_mismatch_rejected() {
        let def = def(true);
        let obj = json!({"metadata": {"name": "web", "namespace": "prod"}});
        let opts = GlobalOpts {
            namespace: Some("staging".into()),
            ..Default::default()
        };
        assert!(check_manifest_namespace(&opts, &def, &obj).is_err());
        let opts = GlobalOpts {
            namespace: Some("prod".into()),
            ..Default::default()
        };
        assert!(check_manifest_namespace(&opts, &def, &obj).is_ok());
        // No -n: manifest namespace wins over context, no error.
        assert!(check_manifest_namespace(&GlobalOpts::default(), &def, &obj).is_ok());
    }

    #[test]
    fn dry_run_classification_and_merge_preview() {
        // #59: client (and legacy true) never mutates; server must
        // reach the apiserver with dryRun=All.
        let opts = |v: Option<&str>| GlobalOpts {
            dry_run: v.map(|s| s.to_string()),
            ..Default::default()
        };
        assert!(is_client_dry(&opts(Some("client"))));
        assert!(is_client_dry(&opts(Some("true"))));
        assert!(!is_client_dry(&opts(Some("server"))));
        assert!(is_server_dry(&opts(Some("server"))));
        assert!(!is_server_dry(&opts(None)));
        assert_eq!(
            dry_verb(&opts(Some("client")), "scaled"),
            "scaled (dry run)"
        );
        assert_eq!(dry_verb(&opts(None), "scaled"), "scaled");
        // Client preview applies the merge patch locally, incl.
        // null-deletes (label/annotation removal).
        let mut obj = json!({"metadata": {"name": "cm", "labels": {"a": "1", "b": "2"}},
                             "spec": {"replicas": 1}});
        apply_merge_patch(
            &mut obj,
            &json!({"metadata": {"labels": {"a": null, "c": "3"}},
                    "spec": {"replicas": 3}}),
        );
        assert_eq!(obj.pointer("/metadata/labels/a"), None);
        assert_eq!(obj.pointer("/metadata/labels/b").unwrap(), "2");
        assert_eq!(obj.pointer("/metadata/labels/c").unwrap(), "3");
        assert_eq!(obj.pointer("/spec/replicas").unwrap(), 3);
    }

    fn deploy(status: Value) -> Value {
        json!({
            "metadata": {"name": "web", "generation": 2},
            "spec": {"replicas": 1},
            "status": status,
        })
    }

    #[test]
    fn rollout_status_complete_only_when_fully_available() {
        // #60 repro 1: new pod failing readiness (0/1 ready).
        let stalled = deploy(json!({
            "observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 0, "availableReplicas": 0,
        }));
        assert!(rollout_waiting_reason("Deployment", &stalled).is_some());
        // #60 repro 2: old pod available, new pod failing
        // (replicas=2, updated=1, ready=available=desired=1) must
        // not report success.
        let stuck_update = deploy(json!({
            "observedGeneration": 2, "replicas": 2, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 1,
        }));
        let reason = rollout_waiting_reason("Deployment", &stuck_update).unwrap();
        assert!(
            reason.contains("old replicas are pending termination"),
            "{reason}"
        );
        // Generation not yet observed.
        let unobserved = deploy(json!({
            "observedGeneration": 1, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 1,
        }));
        assert!(rollout_waiting_reason("Deployment", &unobserved).is_some());
        // Available lags ready (minReadySeconds).
        let unavailable = deploy(json!({
            "observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 0,
        }));
        assert!(rollout_waiting_reason("Deployment", &unavailable).is_some());
        // Genuinely complete, and scaled to zero.
        let done = deploy(json!({
            "observedGeneration": 2, "replicas": 1, "updatedReplicas": 1,
            "readyReplicas": 1, "availableReplicas": 1,
        }));
        assert_eq!(rollout_waiting_reason("Deployment", &done), None);
        let mut zero = deploy(json!({"observedGeneration": 2}));
        zero["spec"]["replicas"] = json!(0);
        assert_eq!(rollout_waiting_reason("Deployment", &zero), None);
    }

    #[test]
    fn rollout_status_watches_by_default_and_parses_timeout() {
        let parse = |args: &[&str]| {
            parse_args_for(
                "rollout",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap()
        };
        // Unset --watch: status watches (watch_set distinguishes
        // unset from explicit --watch=false).
        let opts = parse(&["status", "deploy/web", "--timeout=1m"]);
        assert!(!opts.watch_set && !opts.watch);
        assert_eq!(
            parse_timeout_flag(&opts, None).unwrap(),
            Some(std::time::Duration::from_secs(60))
        );
        let opts = parse(&["status", "deploy/web", "--watch=false"]);
        assert!(opts.watch_set && !opts.watch);
        let opts = parse(&["status", "deploy/web", "-w"]);
        assert!(opts.watch_set && opts.watch);
        // Explicit 0 = no timeout; invalid errors instead of 0.
        let opts = parse(&["status", "deploy/web", "--timeout=0"]);
        assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
        // Invalid --timeout is rejected at parse time.
        assert!(
            parse_args_for(
                "rollout",
                &[
                    "status".into(),
                    "deploy/web".into(),
                    "--timeout=banana".into()
                ]
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn client_dry_run_without_kubeconfig() {
        // No kubeconfig is required for client dry-run previews
        // of built-in types (create/apply/run/delete by name).
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-dry-run-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("cm.yaml");
        std::fs::write(
            &manifest,
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm1\ndata: {a: b}\n",
        )
        .unwrap();
        let manifest = manifest.to_string_lossy().to_string();
        // Isolate from the developer's real kubeconfig (#99):
        // an empty temp kubeconfig, so no host exec plugin
        // (e.g. aws SSO) runs during the test.
        let empty_kubeconfig = dir.join("kubeconfig");
        std::fs::write(&empty_kubeconfig, "").unwrap();
        let empty_kubeconfig = empty_kubeconfig.to_string_lossy().to_string();
        let opts = |cmd: &str, args: &[&str]| {
            let mut opts =
                parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                    .unwrap();
            opts.kubeconfig = Some(empty_kubeconfig.clone());
            opts
        };
        cmd_create(&opts(
            "create",
            &["--dry-run=client", "-f", &manifest, "-o", "yaml"],
        ))
        .await
        .unwrap();
        cmd_apply(&opts("apply", &["--dry-run=client", "-f", &manifest]))
            .await
            .unwrap();
        cmd_replace(&opts("replace", &["--dry-run=client", "-f", &manifest]))
            .await
            .unwrap();
        cmd_create(&opts(
            "create",
            &[
                "configmap",
                "cm2",
                "--from-literal=a=b",
                "--dry-run=client",
                "-o",
                "yaml",
            ],
        ))
        .await
        .unwrap();
        cmd_create(&opts(
            "create",
            &[
                "deployment",
                "web",
                "--image=nginx",
                "--dry-run=client",
                "-o",
                "yaml",
            ],
        ))
        .await
        .unwrap();
        cmd_create(&opts("create", &["namespace", "prod", "--dry-run=client"]))
            .await
            .unwrap();
        cmd_run(&opts(
            "run",
            &["web", "--image=nginx", "--dry-run=client", "-o", "yaml"],
        ))
        .await
        .unwrap();
        cmd_delete(&opts("delete", &["configmap/cm1", "--dry-run=client"]))
            .await
            .unwrap();
        // An explicit nonexistent kubeconfig is still an error,
        // not a silent offline preview.
        let mut bad = opts("create", &["--dry-run=client", "-f", &manifest]);
        bad.kubeconfig = Some(dir.join("nope").to_string_lossy().to_string());
        assert!(cmd_create(&bad).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_output_formats_validated_before_mutation() {
        assert!(!delete_output_needs_object(None).unwrap());
        assert!(!delete_output_needs_object(Some("name")).unwrap());
        for fmt in [
            "json",
            "yaml",
            "jsonpath={.metadata.name}",
            "go-template={{.metadata.name}}",
            "custom-columns=NAME:.metadata.name",
        ] {
            assert!(delete_output_needs_object(Some(fmt)).unwrap(), "{fmt}");
        }
        // wide/bogus/empty-template are errors, never a delete
        // followed by a print failure.
        for fmt in ["wide", "bogus", "jsonpath=", ""] {
            assert!(delete_output_needs_object(Some(fmt)).is_err(), "{fmt}");
        }
    }

    #[test]
    fn load_manifests_list_flattening_and_recursive_dir() {
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-manifests-{}-{}",
            std::process::id(),
            now_unix()
        ));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            dir.join("list.yaml"),
            "apiVersion: v1\nkind: List\nitems:\n- kind: ConfigMap\n  metadata: {name: a}\n- apiVersion: v1\n  kind: Secret\n  metadata: {name: b}\n---\napiVersion: apps/v1\nkind: DeploymentList\nitems:\n- metadata: {name: web}\n",
        )
        .unwrap();
        std::fs::write(
            sub.join("cm.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: nested}\n",
        )
        .unwrap();
        let opts = |args: &[&str]| {
            parse_args_for(
                "get",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap()
        };
        let dir_s = dir.to_string_lossy().to_string();
        // Non-recursive: only the top-level file, List flattened
        // with apiVersion/kind inherited by items.
        let docs = load_manifests(&opts(&["-f", &dir_s])).unwrap();
        assert_eq!(docs.len(), 3);
        assert_eq!(docs[0]["apiVersion"], "v1");
        assert_eq!(docs[2]["kind"], "Deployment");
        assert_eq!(docs[2]["apiVersion"], "apps/v1");
        // -R recurses into sub/.
        let docs = load_manifests(&opts(&["-f", &dir_s, "-R"])).unwrap();
        assert_eq!(docs.len(), 4);
        // Glob patterns in -f (kubectl delete -f '*.json'):
        // sorted matches, meta in any segment, classes, no-match
        // and bad-pattern errors, literal bracketed filename wins.
        std::fs::write(
            dir.join("cm[1].yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: bracketed}\n",
        )
        .unwrap();
        let glob = format!("{dir_s}/*.yaml");
        let docs = load_manifests(&opts(&["-f", &glob])).unwrap();
        let names: Vec<&str> = docs
            .iter()
            .map(|d| d["metadata"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bracketed", "a", "b", "web"], "sorted glob");
        let glob = format!("{dir_s}/sub/*.yaml");
        let docs = load_manifests(&opts(&["-f", &glob])).unwrap();
        assert_eq!(docs[0]["metadata"]["name"], "nested");
        let glob = format!("{dir_s}/cm[[]1[]].yaml");
        let docs = load_manifests(&opts(&["-f", &glob])).unwrap();
        assert_eq!(docs[0]["metadata"]["name"], "bracketed");
        let literal = format!("{dir_s}/cm[1].yaml");
        let docs = load_manifests(&opts(&["-f", &literal])).unwrap();
        assert_eq!(docs[0]["metadata"]["name"], "bracketed");
        let glob = format!("{dir_s}/*.json");
        let err = load_manifests(&opts(&["-f", &glob]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not exist"), "{err}");
        let glob = format!("{dir_s}/[bad.yaml");
        assert!(load_manifests(&opts(&["-f", &glob])).is_err());
        assert!(glob_segment_match("cm-?.yaml", "cm-a.yaml").unwrap());
        assert!(!glob_segment_match("cm-?.yaml", "cm-ab.yaml").unwrap());
        assert!(glob_segment_match("[^a]m.yaml", "cm.yaml").unwrap());
        assert!(!glob_segment_match("[^a]m.yaml", "am.yaml").unwrap());
        // A URL in the sync loader is a clear error, not ENOENT
        // on a literal path.
        let err = load_manifests(&opts(&["-f", "https://example.com/cm.yaml"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not supported"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn load_manifests_url_and_delete_dry_run_output() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: from-url}\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let url = format!("http://{addr}/cm.yaml");
        let opts = parse_args_for(
            "get",
            &[
                "-f".to_string(),
                url.clone(),
                "-o".to_string(),
                "json".to_string(),
            ],
        )
        .unwrap();
        let docs = load_manifests_async(&opts).await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0]["metadata"]["name"], "from-url");
        // Delete client dry-run previews every -o format offline
        // (named stub + manifest object), and -o wide is refused.
        let parse = |args: &[&str]| {
            parse_args_for(
                "delete",
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap()
        };
        for fmt in ["name", "json", "yaml", "jsonpath={.metadata.name}"] {
            cmd_delete(&parse(&["configmap/cm1", "--dry-run=client", "-o", fmt]))
                .await
                .unwrap();
        }
        let mut bad = parse(&["configmap/cm1", "--dry-run=client"]);
        bad.output = Some("wide".into());
        assert!(cmd_delete(&bad).await.is_err());
    }
}
