// SPDX-License-Identifier: Apache-2.0
//! Shared kubectl helpers: namespace scope, selectors, jsonpath,
//! table printing, and `--color` output.

use super::*;

/// Process-wide --color decision, set once at dispatch. Replaces the
/// old KUBECTL_OXIDE_COLOR env var: set_var inside the multi-threaded
/// Tokio runtime is UB (#66).
static COLOR_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_color_enabled(enabled: bool) {
    COLOR_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

const ANSI_RESET: &str = "\x1b[0m";
const ANSI_KEY: &str = "\x1b[1;36m";
const ANSI_STRING: &str = "\x1b[32m";
const ANSI_NUMBER: &str = "\x1b[33m";
const ANSI_LITERAL: &str = "\x1b[35m";

/// `--color=always` YAML: keys highlighted, text otherwise
/// byte-identical (stripping ANSI yields the input). Disabled
/// returns the input unchanged, so never/auto-piped stays plain.
pub(crate) fn colorize_yaml(text: &str, enabled: bool) -> String {
    if !enabled {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        if body.trim() == "---" {
            out.push_str(&format!("\x1b[2m{body}{ANSI_RESET}{newline}"));
            continue;
        }
        let indent_len = body.len() - body.trim_start().len();
        let (indent, rest) = body.split_at(indent_len);
        let (marker, rest) = match rest.strip_prefix("- ") {
            Some(rest) => ("- ", rest),
            None => ("", rest),
        };
        match rest.split_once(':') {
            Some((key, value))
                if !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_.-/".contains(c))
                    && (value.is_empty() || value.starts_with(' ')) =>
            {
                out.push_str(&format!(
                    "{indent}{marker}{ANSI_KEY}{key}{ANSI_RESET}:{value}{newline}"
                ));
            }
            _ => out.push_str(line),
        }
    }
    out
}

/// `--color=always` JSON: keys, strings, numbers and literals
/// highlighted with a string-aware scanner.
pub(crate) fn colorize_json(text: &str, enabled: bool) -> String {
    if !enabled {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 64);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let start = i;
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => i += 2,
                    '"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            let token: String = chars[start..i.min(chars.len())].iter().collect();
            // A string followed by `:` is a key.
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let color = if j < chars.len() && chars[j] == ':' {
                ANSI_KEY
            } else {
                ANSI_STRING
            };
            out.push_str(&format!("{color}{token}{ANSI_RESET}"));
        } else if c == '-' || c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || ".eE+-".contains(chars[i])) {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            out.push_str(&format!("{ANSI_NUMBER}{token}{ANSI_RESET}"));
        } else if c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            if matches!(token.as_str(), "true" | "false" | "null") {
                out.push_str(&format!("{ANSI_LITERAL}{token}{ANSI_RESET}"));
            } else {
                out.push_str(&token);
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// `--color=always` describe: the leading `Key:` of each line
/// highlighted; other lines unchanged.
pub(crate) fn colorize_describe_line(line: &str, enabled: bool) -> String {
    if !enabled {
        return line.to_string();
    }
    let indent_len = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(indent_len);
    if let Some((key, value)) = rest.split_once(':')
        && !key.is_empty()
        && key.len() <= 40
        && key
            .chars()
            .all(|c| c.is_ascii_alphabetic() || " /()-".contains(c))
        && key.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && (value.is_empty() || value.starts_with(' '))
    {
        return format!("{indent}{ANSI_KEY}{key}{ANSI_RESET}:{value}");
    }
    line.to_string()
}

pub(crate) fn color_enabled() -> bool {
    // no-color.org: empty NO_COLOR does not disable; explicit
    // --color=always (COLOR_ENABLED) wins over NO_COLOR (#75)
    COLOR_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Pick the discovered definition for a dynamic GVR. A qualified
/// `plural.group` name carries no version (resolve() guesses v1),
/// so match resource+group at whatever version discovery serves
/// first; an explicit `group/version/resource` must match exactly.
/// Either way the discovered scope/kind win over the assumed
/// namespaced/plural fallback.
pub(crate) fn pick_discovered(
    resource: &str,
    dynamic: &Gvr,
    discovered: &[(Gvr, bool, String)],
) -> Option<ResourceDef> {
    let qualified = resource.contains('.') && !resource.contains('/');
    discovered
        .iter()
        .find(|(gvr, _, _)| {
            if qualified {
                gvr.resource == dynamic.resource && gvr.group == dynamic.group
            } else {
                gvr == dynamic
            }
        })
        .map(|(gvr, namespaced, kind)| ResourceDef {
            kind: if kind.is_empty() {
                gvr.resource.clone()
            } else {
                kind.clone()
            },
            namespaced: *namespaced,
            aliases: &[],
            gvr: gvr.clone(),
        })
}

pub(crate) async fn resolve_def(client: &KubeClient, resource: &str) -> Result<ResourceDef> {
    if resource.is_empty() {
        bail!("error: You must specify the type of resource.");
    }
    match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => Ok(def),
        Some(Resolved::Dynamic(gvr)) => {
            // Scope/version are not knowable from the name alone:
            // a cluster-scoped CRD assumed namespaced would be
            // addressed under the context namespace (404 at best).
            let discovered = client.discover().await.unwrap_or_default();
            Ok(
                pick_discovered(resource, &gvr, &discovered).unwrap_or(ResourceDef {
                    kind: gvr.resource.clone(),
                    namespaced: true,
                    aliases: &[],
                    gvr,
                }),
            )
        }
        _ => {
            // Discovery fallback for CRDs and full names.
            let discovered = client.discover().await.unwrap_or_default();
            for (gvr, namespaced, kind) in &discovered {
                let (gvr, namespaced, kind) = (gvr.clone(), *namespaced, kind.clone());
                // `widgets.example.com` = plural.group
                let qualified = resource
                    .split_once('.')
                    .map(|(plural, group)| plural == gvr.resource && group == gvr.group)
                    .unwrap_or(false);
                if gvr.resource == resource || kind.eq_ignore_ascii_case(resource) || qualified {
                    return Ok(ResourceDef {
                        kind,
                        namespaced,
                        aliases: &[],
                        gvr,
                    });
                }
            }
            // CRD shortNames / singular names aren't in discovery.
            let crd_gvr = Gvr::new("apiextensions.k8s.io", "v1", "customresourcedefinitions");
            if let Ok(crds) = client.list(&crd_gvr, None).await {
                for crd in &crds {
                    let names = crd.pointer("/spec/names");
                    let plural = names
                        .and_then(|n| n.get("plural"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let group = crd
                        .pointer("/spec/group")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let hit = plural == resource
                        || format!("{plural}.{group}") == resource
                        || names
                            .and_then(|n| n.get("singular"))
                            .and_then(|v| v.as_str())
                            == Some(resource)
                        || names
                            .and_then(|n| n.get("shortNames"))
                            .and_then(|v| v.as_array())
                            .map(|ss| ss.iter().any(|s| s.as_str() == Some(resource)))
                            .unwrap_or(false);
                    if hit {
                        let version = crd
                            .pointer("/spec/versions")
                            .and_then(|v| v.as_array())
                            .and_then(|vs| {
                                vs.iter()
                                    .find(|v| {
                                        v.get("storage").and_then(|s| s.as_bool()) == Some(true)
                                    })
                                    .or_else(|| vs.first())
                            })
                            .and_then(|v| v.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("v1")
                            .to_string();
                        return Ok(ResourceDef {
                            kind: names
                                .and_then(|n| n.get("kind"))
                                .and_then(|v| v.as_str())
                                .unwrap_or(plural)
                                .to_string(),
                            namespaced: crd.pointer("/spec/scope").and_then(|v| v.as_str())
                                == Some("Namespaced"),
                            aliases: &[],
                            gvr: Gvr::new(group, &version, plural),
                        });
                    }
                }
            }
            bail!("error: the server doesn't have a resource type \"{resource}\"")
        }
    }
}

/// Namespace scope for a namespaced resource: explicit `-n` wins,
/// else the kubeconfig context's namespace (via the client), not a
/// hardcoded "default" — `kubectl config set-context --current
/// --namespace=prod` must affect delete/apply/exec/... alike.
pub(crate) fn scope_ns<'a>(
    opts: &'a GlobalOpts,
    client: &'a KubeClient,
    def: &ResourceDef,
) -> Option<&'a str> {
    if !def.namespaced || opts.all_namespaces {
        None
    } else {
        // An empty -n must never build `namespaces//...` paths:
        // effective_namespace filters it out.
        Some(effective_namespace(opts, client))
    }
}

/// Effective namespace: explicit -n, else context namespace,
/// else "default" — never empty.
pub(crate) fn effective_namespace<'a>(opts: &'a GlobalOpts, client: &'a KubeClient) -> &'a str {
    opts.namespace
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if client.default_namespace.is_empty() {
                "default"
            } else {
                &client.default_namespace
            }
        })
}

/// `scope_ns` for the optional-client (client dry-run, no
/// kubeconfig) paths: no context namespace exists, so the
/// explicit `-n` or "default" applies.
pub(crate) fn scope_ns_optional(
    opts: &GlobalOpts,
    client: Option<&KubeClient>,
    def: &ResourceDef,
) -> Option<String> {
    if !def.namespaced || opts.all_namespaces {
        return None;
    }
    Some(match client {
        Some(client) => effective_namespace(opts, client).to_string(),
        None => opts
            .namespace
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".into()),
    })
}

/// `resolve_def` for optional-client paths: built-in registry
/// types resolve offline; anything needing discovery (CRDs)
/// errors clearly instead of guessing a plural/scope.
pub(crate) async fn resolve_def_optional(
    client: Option<&KubeClient>,
    resource: &str,
) -> Result<ResourceDef> {
    if let Some(client) = client {
        return resolve_def(client, resource).await;
    }
    if resource.is_empty() {
        bail!("error: You must specify the type of resource.");
    }
    match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => Ok(def),
        _ => bail!(
            "error: the server doesn't have a resource type \"{resource}\" (no kubeconfig for discovery; --dry-run=client can only preview built-in types offline)"
        ),
    }
}

/// Label selector match: k=v, k!=v, k, !k, k in (a,b), comma = AND.
/// Malformed selectors match nothing: kubectl rejects them, and a
/// delete/prune filter must never widen on a typo (e.g. an
/// unbalanced `app in (web` previously matched `app=web`).
pub fn selector_matches(selector: &str, labels: &Value) -> bool {
    let get = |k: &str| labels.get(k).and_then(|v| v.as_str());
    // Split on commas not inside parentheses; unbalanced parens
    // are malformed.
    let mut parts = Vec::new();
    let mut depth: i64 = 0;
    let mut cur = String::new();
    for c in selector.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(cur.clone());
                cur.clear();
                continue;
            }
            _ => {}
        }
        if depth < 0 {
            return false;
        }
        cur.push(c);
    }
    if depth != 0 {
        return false;
    }
    if !cur.trim().is_empty() || selector.trim_end().ends_with(',') {
        parts.push(cur);
    }
    // k8s label key: [dns-prefix/]name, name <= 63 chars, alnum
    // at both ends, [-_.] inside. Label value: <= 63, same shape
    // (empty value is allowed).
    let valid_name = |n: &str| {
        !n.is_empty()
            && n.len() <= 63
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && n.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
    };
    let valid_key = |k: &str| match k.split_once('/') {
        Some((prefix, name)) => {
            !prefix.is_empty()
                && prefix.len() <= 253
                && !prefix.contains('/')
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-.".contains(c))
                && prefix
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && prefix
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && valid_name(name)
        }
        None => valid_name(k),
    };
    let valid_value = |v: &str| v.is_empty() || valid_name(v);
    if parts.is_empty() {
        return selector.trim().is_empty();
    }
    parts.iter().all(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        for (op, negated) in [("notin", true), ("in", false)] {
            // `k in (a,b)`, `k in(a,b)`, `k notin (a)`.
            let marker = format!(" {op}");
            if let Some((k, rest)) = part.split_once(&marker) {
                let rest = rest.trim();
                if !rest.starts_with('(') {
                    continue;
                }
                let Some(inner) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else {
                    return false;
                };
                if !valid_key(k.trim()) {
                    return false;
                }
                let vals: Vec<&str> = inner.split(',').map(|s| s.trim()).collect();
                if vals.is_empty() || !vals.iter().all(|v| valid_value(v) && !v.is_empty()) {
                    return false;
                }
                return match get(k.trim()) {
                    Some(v) => vals.contains(&v) != negated,
                    None => negated,
                };
            }
        }
        if let Some((k, v)) = part.split_once("!=") {
            return valid_key(k.trim()) && valid_value(v.trim()) && get(k.trim()) != Some(v.trim());
        }
        if let Some((k, v)) = part.split_once("==").or_else(|| part.split_once('=')) {
            return valid_key(k.trim()) && valid_value(v.trim()) && get(k.trim()) == Some(v.trim());
        }
        if let Some(k) = part.strip_prefix('!') {
            return valid_key(k.trim()) && get(k.trim()).is_none();
        }
        valid_key(part) && get(part).is_some()
    })
}

pub(crate) fn field_matches(selector: &str, obj: &Value) -> bool {
    selector.split(',').all(|part| {
        let part = part.trim();
        // Operators: !=, ==, = (value may itself contain '=').
        let (k, v, neg) = if let Some((k, v)) = part.split_once("!=") {
            (k, v, true)
        } else if let Some((k, v)) = part.split_once("==") {
            (k, v, false)
        } else if let Some((k, v)) = part.split_once('=') {
            (k, v, false)
        } else {
            return false; // malformed part matches nothing
        };
        // `metadata.name!=` would otherwise match every object in
        // a delete.
        if v.trim().is_empty() {
            return false;
        }
        let pointer = match k.trim() {
            "metadata.name" => "/metadata/name",
            "metadata.namespace" => "/metadata/namespace",
            "status.phase" => "/status/phase",
            "spec.nodeName" => "/spec/nodeName",
            "spec.restartPolicy" => "/spec/restartPolicy",
            "spec.serviceAccountName" => "/spec/serviceAccountName",
            "status.hostIP" => "/status/hostIP",
            "status.podIP" => "/status/podIP",
            "status.qosClass" => "/status/qosClass",
            _ => return false, // unknown key matches nothing
        };
        let actual = obj
            .pointer(pointer)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        (actual == v.trim()) != neg
    })
}

pub(crate) fn filter_objects(opts: &GlobalOpts, objects: Vec<Value>) -> Vec<Value> {
    objects
        .into_iter()
        .filter(|obj| {
            if let Some(sel) = &opts.selector {
                let labels = obj
                    .pointer("/metadata/labels")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !selector_matches(sel, &labels) {
                    return false;
                }
            }
            if let Some(fs) = &opts.field_selector
                && !field_matches(fs, obj)
            {
                return false;
            }
            true
        })
        .collect()
}

pub(crate) fn sort_objects(opts: &GlobalOpts, objects: &mut [Value]) {
    if let Some(sort_by) = &opts.sort_by {
        // `.metadata.creationTimestamp`, with `\.` for literal
        // dots in a key; pointer segments escape ~ and /.
        let mut segments: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut chars = sort_by.trim().trim_start_matches('.').chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                    }
                }
                '.' => segments.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            }
        }
        segments.push(cur);
        let path = segments
            .iter()
            .filter(|seg| !seg.is_empty())
            .map(|seg| format!("/{}", seg.replace('~', "~0").replace('/', "~1")))
            .collect::<String>();
        objects.sort_by(|a, b| {
            let av = a.pointer(&path).cloned().unwrap_or(Value::Null);
            let bv = b.pointer(&path).cloned().unwrap_or(Value::Null);
            match (&av, &bv) {
                (Value::Null, Value::Null) => std::cmp::Ordering::Equal,
                (Value::Null, _) => std::cmp::Ordering::Less,
                (_, Value::Null) => std::cmp::Ordering::Greater,
                // Numbers sort numerically (2 before 10), as
                // kubectl --sort-by does for numeric fields.
                (Value::Number(x), Value::Number(y)) => x
                    .as_f64()
                    .partial_cmp(&y.as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal),
                (Value::String(x), Value::String(y)) => x.cmp(y),
                (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
                _ => av.to_string().cmp(&bv.to_string()),
            }
        });
    } else {
        objects
            .sort_by(|a, b| (obj_namespace(a), obj_name(a)).cmp(&(obj_namespace(b), obj_name(b))));
    }
}

pub(crate) fn print_table(headers: &[String], rows: &[Vec<String>], no_headers: bool) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let render = |cells: &[String], is_header: bool| {
        let color = color_enabled();
        let cells: Vec<String> = cells
            .iter()
            .map(|c| {
                let clean = crate::ui::clean_text(c);
                if !color {
                    return clean;
                }
                if is_header {
                    return format!("\x1b[1;36m{clean}\x1b[0m");
                }
                match clean.as_str() {
                    "Running" | "Ready" | "Active" | "Bound" | "Available" | "deployed" => {
                        format!("\x1b[32m{clean}\x1b[0m")
                    }
                    "Pending" | "Terminating" | "ContainerCreating" | "WARN" => {
                        format!("\x1b[33m{clean}\x1b[0m")
                    }
                    "INFO" => format!("\x1b[36m{clean}\x1b[0m"),
                    s if s.contains("CrashLoop")
                        || s.contains("Error")
                        || s.contains("Failed")
                        || s.contains("NotReady") =>
                    {
                        format!("\x1b[31m{clean}\x1b[0m")
                    }
                    _ => clean,
                }
            })
            .collect();
        let visible: Vec<usize> = cells
            .iter()
            .map(|c| {
                // Width without ANSI color escapes.
                let mut n = 0;
                let mut chars = c.chars();
                while let Some(ch) = chars.next() {
                    if ch == '\x1b' {
                        for c2 in chars.by_ref() {
                            if c2 == 'm' {
                                break;
                            }
                        }
                    } else {
                        n += 1;
                    }
                }
                n
            })
            .collect();
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                line.push_str(cell);
            } else {
                line.push_str(cell);
                line.push_str(&" ".repeat(widths[i].saturating_sub(visible[i]) + 3));
            }
        }
        println!("{}", line.trim_end());
    };
    if !no_headers {
        render(headers, true);
    }
    for row in rows {
        render(row, false);
    }
}

pub(crate) fn join_strs(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

pub(crate) fn labels_string(obj: &Value) -> String {
    match obj.pointer("/metadata/labels").and_then(|v| v.as_object()) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(","),
        _ => "<none>".into(),
    }
}

/// jsonpath: {.metadata.name}, {.items[*].metadata.name},
/// {.status.conditions[?(@.type=="Ready")].status},
/// {.metadata.annotations['note']}, escaped dots
/// {.metadata.annotations.kubectl\.kubernetes\.io/last-applied-configuration},
/// {range .items[*]}{.metadata.name}{"\n"}{end}
pub fn jsonpath(expr: &str, value: &Value) -> Vec<String> {
    // Filter/range nesting recurses; cap it so a malformed
    // expression cannot overflow the stack.
    if expr.matches("[?(").count() > 32 || expr.matches("{range").count() > 32 {
        return Vec::new();
    }
    fn eval_path(path: &str, value: &Value) -> Vec<Value> {
        // Split on unescaped dots outside brackets/quotes.
        // `..` is recursive descent, kept as its own segment.
        let mut segments: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut chars = path.chars().peekable();
        let mut depth = 0usize;
        let mut quote: Option<char> = None;
        while let Some(c) = chars.next() {
            match c {
                '\\' if depth == 0 && quote.is_none() => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                '\'' | '"' if depth > 0 => {
                    if quote == Some(c) {
                        quote = None;
                    } else if quote.is_none() {
                        quote = Some(c);
                    }
                    cur.push(c);
                }
                '[' if quote.is_none() => {
                    depth += 1;
                    cur.push(c);
                }
                ']' if quote.is_none() => {
                    depth = depth.saturating_sub(1);
                    cur.push(c);
                }
                '.' if depth == 0 && quote.is_none() && chars.peek() == Some(&'.') => {
                    chars.next();
                    if !cur.is_empty() {
                        segments.push(std::mem::take(&mut cur));
                    }
                    segments.push("..".to_string());
                }
                '.' if depth == 0 && quote.is_none() => {
                    segments.push(std::mem::take(&mut cur));
                }
                _ => cur.push(c),
            }
        }
        segments.push(cur);
        // Closing bracket respecting quoted keys: ['a]b'].
        let bracket_close = |rest: &str| -> Option<usize> {
            let mut quote: Option<u8> = None;
            let mut depth = 0usize;
            for (i, b) in rest.bytes().enumerate() {
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'\'' || b == b'"' => quote = Some(b),
                    None if b == b'[' => depth += 1,
                    None if b == b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    None => {}
                }
            }
            None
        };
        let mut current: Vec<Value> = vec![value.clone()];
        for segment in segments.iter().filter(|s| !s.is_empty()) {
            if segment == ".." {
                // Recursive descent: every node in the subtree,
                // so the next segment matches at any depth.
                fn walk(value: &Value, out: &mut Vec<Value>) {
                    out.push(value.clone());
                    match value {
                        Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
                        Value::Object(map) => map.values().for_each(|v| walk(v, out)),
                        _ => {}
                    }
                }
                let mut next = Vec::new();
                for item in &current {
                    walk(item, &mut next);
                }
                current = next;
                continue;
            }
            let mut next = Vec::new();
            // A segment may be `field`, `field[...]`, `[...]` or `*`,
            // with repeated brackets: items[0]['key'].
            let (field, mut rest) = match segment.find('[') {
                Some(i) => (&segment[..i], &segment[i..]),
                None => (segment.as_str(), ""),
            };
            if !field.is_empty() {
                for item in &current {
                    if field == "*" {
                        match item {
                            Value::Array(arr) => next.extend(arr.iter().cloned()),
                            Value::Object(map) => next.extend(map.values().cloned()),
                            _ => {}
                        }
                    } else if let Some(v) = item.get(field) {
                        next.push(v.clone());
                    }
                }
                current = next;
                next = Vec::new();
            }
            while rest.starts_with('[') {
                let Some(close) = bracket_close(rest) else {
                    break;
                };
                let bracket = rest[1..close].trim();
                rest = &rest[close + 1..];
                for item in &current {
                    apply_bracket(bracket, item, &mut next);
                }
                current = next;
                next = Vec::new();
            }
        }
        current
    }
    fn apply_bracket(bracket: &str, item: &Value, next: &mut Vec<Value>) {
        if bracket == "*" {
            match item {
                Value::Array(arr) => next.extend(arr.iter().cloned()),
                Value::Object(map) => next.extend(map.values().cloned()),
                _ => {}
            }
            return;
        }
        if let Some(filter) = bracket.strip_prefix("?(").and_then(|f| f.strip_suffix(')')) {
            let filter = filter.trim().trim_start_matches('@');
            // Operator outside quotes: ==, !=, <=, >=, <, >, =~.
            let mut found: Option<(usize, &'static str)> = None;
            let bytes = filter.as_bytes();
            let mut quote: Option<u8> = None;
            let mut i = 0;
            while i < bytes.len() {
                match quote {
                    Some(q) if bytes[i] == q => quote = None,
                    Some(_) => {}
                    None if bytes[i] == b'\'' || bytes[i] == b'"' => quote = Some(bytes[i]),
                    None => {
                        for op in ["==", "!=", "<=", ">=", "=~", "<", ">"] {
                            if filter[i..].starts_with(op) {
                                found = Some((i, op));
                                break;
                            }
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                }
                i += 1;
            }
            let (fpath, op, want) = match found {
                Some((i, op)) => (
                    &filter[..i],
                    op,
                    Some(filter[i + op.len()..].trim().to_string()),
                ),
                None => (filter, "", None),
            };
            let want = want.map(|w| {
                w.trim()
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| {
                        w.trim()
                            .strip_prefix('\'')
                            .and_then(|s| s.strip_suffix('\''))
                    })
                    .unwrap_or(w.trim())
                    .to_string()
            });
            let entries: Vec<Value> = match item {
                Value::Array(arr) => arr.clone(),
                Value::Object(map) => map.values().cloned().collect(),
                _ => Vec::new(),
            };
            for entry in entries {
                let fpath = fpath.trim();
                let fpath = fpath.strip_prefix('.').unwrap_or(fpath);
                let got = if fpath.is_empty() {
                    vec![entry.clone()]
                } else {
                    eval_path(fpath, &entry)
                };
                let compare = |g: &Value, w: &str| -> Option<std::cmp::Ordering> {
                    if let (Some(x), Ok(y)) = (g.as_f64(), w.parse::<f64>()) {
                        return x.partial_cmp(&y);
                    }
                    let text = g
                        .as_str()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| g.to_string());
                    Some(text.as_str().cmp(w))
                };
                let matched = match (op, &want) {
                    ("", _) => !got.is_empty(),
                    ("=~", Some(w)) => crate::util::cached_regex(w)
                        .map(|re| {
                            got.iter()
                                .any(|g| re.is_match(g.as_str().unwrap_or(&g.to_string())))
                        })
                        .unwrap_or(false),
                    (_, Some(w)) => {
                        use std::cmp::Ordering;
                        // A missing field matches nothing, not even !=.
                        !got.is_empty()
                            && got.iter().any(|g| match (op, compare(g, w)) {
                                ("==", Some(Ordering::Equal)) => true,
                                ("!=", Some(o)) => o != Ordering::Equal,
                                ("<", Some(Ordering::Less)) => true,
                                ("<=", Some(o)) => o != Ordering::Greater,
                                (">", Some(Ordering::Greater)) => true,
                                (">=", Some(o)) => o != Ordering::Less,
                                _ => false,
                            })
                    }
                    _ => false,
                };
                if matched {
                    next.push(entry);
                }
            }
            return;
        }
        // Union: [0,2] / ['a','b'] (commas outside quotes).
        let mut parts: Vec<&str> = Vec::new();
        {
            let mut quote: Option<u8> = None;
            let mut start = 0;
            for (i, b) in bracket.bytes().enumerate() {
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'\'' || b == b'"' => quote = Some(b),
                    None if b == b',' => {
                        parts.push(&bracket[start..i]);
                        start = i + 1;
                    }
                    None => {}
                }
            }
            parts.push(&bracket[start..]);
        }
        if parts.len() > 1 {
            for part in parts {
                apply_bracket(part.trim(), item, next);
            }
            return;
        }
        // Slice: [start:end] / [start:] / [:end] / [::step],
        // negative bounds count from the end.
        if bracket.contains(':') {
            if let Some(arr) = item.as_array() {
                let fields: Vec<&str> = bracket.split(':').collect();
                let bound = |text: Option<&&str>, default: i64| -> i64 {
                    text.map(|t| t.trim())
                        .filter(|t| !t.is_empty())
                        .and_then(|t| t.parse::<i64>().ok())
                        .map(|n| if n < 0 { arr.len() as i64 + n } else { n })
                        .unwrap_or(default)
                };
                let step = fields
                    .get(2)
                    .map(|t| t.trim())
                    .filter(|t| !t.is_empty())
                    .and_then(|t| t.parse::<i64>().ok())
                    .unwrap_or(1);
                if step == 0 {
                    return;
                }
                let (start, end) = if step > 0 {
                    (
                        bound(fields.first(), 0).clamp(0, arr.len() as i64),
                        bound(fields.get(1), arr.len() as i64).clamp(0, arr.len() as i64),
                    )
                } else {
                    (
                        bound(fields.first(), arr.len() as i64 - 1).clamp(-1, arr.len() as i64 - 1),
                        bound(fields.get(1), -1).clamp(-1, arr.len() as i64 - 1),
                    )
                };
                let mut i = start;
                while (step > 0 && i < end) || (step < 0 && i > end) {
                    if i >= 0 && (i as usize) < arr.len() {
                        next.push(arr[i as usize].clone());
                    }
                    i += step;
                }
            }
            return;
        }
        if let Ok(idx) = bracket.parse::<i64>() {
            if let Some(arr) = item.as_array() {
                let idx = if idx < 0 { arr.len() as i64 + idx } else { idx };
                if idx >= 0 && (idx as usize) < arr.len() {
                    next.push(arr[idx as usize].clone());
                }
            }
            return;
        }
        let key = bracket
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                bracket
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(bracket);
        if let Some(v) = item.get(key) {
            next.push(v.clone());
        }
    }
    let expr = expr.trim();
    // {range <path>}...{end}
    if let Some(rest) = expr.strip_prefix("{range ")
        && let Some((path, body)) = rest.split_once('}')
    {
        let body = body.strip_suffix("{end}").unwrap_or(body);
        let mut out = Vec::new();
        for item in eval_path(
            path.trim()
                .strip_prefix('.')
                .filter(|_| !path.trim().starts_with(".."))
                .unwrap_or(path.trim()),
            value,
        ) {
            out.extend(jsonpath(body, &item));
        }
        return out;
    }
    // Multiple {..} blocks with literal text between them.
    if expr.matches('{').count() > 1 || (expr.starts_with('{') && !expr.ends_with('}')) {
        let mut out = String::new();
        let mut rest = expr;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                break;
            };
            let inner = &rest[start + 1..start + end];
            if let Some(lit) = inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                out.push_str(&lit.replace("\\n", "\n").replace("\\t", "\t"));
            } else {
                out.push_str(&jsonpath(&format!("{{{inner}}}"), value).join(" "));
            }
            rest = &rest[start + end + 1..];
        }
        out.push_str(rest);
        return vec![out];
    }
    let path = expr.trim_start_matches('{').trim_end_matches('}');
    if let Some(lit) = path.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return vec![lit.replace("\\n", "\n").replace("\\t", "\t")];
    }
    eval_path(
        path.trim()
            .strip_prefix('.')
            .filter(|_| !path.trim().starts_with(".."))
            .unwrap_or(path.trim()),
        value,
    )
    .iter()
    .map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
    .collect()
}

pub(crate) fn list_value(objects: &[Value]) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "List",
        "items": objects,
        "metadata": {"resourceVersion": ""},
    })
}

/// Document for json/yaml output over mixed kinds: the object
/// itself for a single result, else a v1 List (kubectl get/delete
/// -f with several objects). managedFields are stripped unless
/// --show-managed-fields, matching `print_objects`.
pub(crate) fn mixed_document(opts: &GlobalOpts, objects: &[Value], single: bool) -> Value {
    let objects: Vec<Value> = if opts.show_managed_fields {
        objects.to_vec()
    } else {
        objects
            .iter()
            .map(|obj| {
                let mut obj = obj.clone();
                if let Some(meta) = obj.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("managedFields");
                }
                obj
            })
            .collect()
    };
    if single && objects.len() == 1 {
        objects.into_iter().next().unwrap()
    } else {
        list_value(&objects)
    }
}

/// `kind/name` lines for mixed kinds (`-o name`): each object's
/// own kind, never the first type's.
pub(crate) fn mixed_name_lines(items: &[(ResourceDef, Value)]) -> Vec<String> {
    items
        .iter()
        .map(|(def, obj)| {
            format!(
                "{}/{}",
                crate::ui::clean_text(&def.kind.to_lowercase()),
                crate::ui::clean_text(obj_name(obj))
            )
        })
        .collect()
}

/// Print objects of possibly several kinds (get/delete -f,
/// delete by selector across types). Table/wide output groups by
/// kind in first-appearance order; every other format is one
/// document/stream over all objects.
pub(crate) fn print_objects_mixed(
    opts: &GlobalOpts,
    items: &[(ResourceDef, Value)],
    single: bool,
) -> Result<()> {
    if items.is_empty() {
        // Keep print_objects' empty semantics (empty List for
        // json/yaml, "No resources found" for tables, nothing
        // for a named --ignore-not-found miss).
        let def = ResourceDef {
            gvr: Gvr::new("", "v1", "pods"),
            kind: "Pod".into(),
            namespaced: true,
            aliases: &[],
        };
        return print_objects(opts, &def, &[], single);
    }
    // List items from the server often omit kind/apiVersion;
    // kubectl's printer fills them from the mapping.
    let objects: Vec<Value> = items
        .iter()
        .map(|(def, obj)| {
            let mut obj = obj.clone();
            if obj.get("kind").is_none() {
                obj["kind"] = Value::String(def.kind.clone());
            }
            if obj.get("apiVersion").is_none() {
                obj["apiVersion"] = Value::String(if def.gvr.group.is_empty() {
                    def.gvr.version.clone()
                } else {
                    format!("{}/{}", def.gvr.group, def.gvr.version)
                });
            }
            obj
        })
        .collect();
    match opts.output.as_deref() {
        Some("json") => {
            println!(
                "{}",
                colorize_json(
                    &serde_json::to_string_pretty(&mixed_document(opts, &objects, single))?,
                    color_enabled()
                )
            );
            Ok(())
        }
        Some("yaml") => {
            print!(
                "{}",
                colorize_yaml(
                    &crate::yaml::to_string(&mixed_document(opts, &objects, single))?,
                    color_enabled()
                )
            );
            Ok(())
        }
        Some("name") => {
            for line in mixed_name_lines(items) {
                println!("{line}");
            }
            Ok(())
        }
        None | Some("wide") => {
            // Group by GVR+kind, first-appearance order.
            let mut groups: Vec<(ResourceDef, Vec<Value>)> = Vec::new();
            for (def, obj) in items {
                if let Some((_, group)) = groups
                    .iter_mut()
                    .find(|(d, _)| d.gvr == def.gvr && d.kind == def.kind)
                {
                    group.push(obj.clone());
                } else {
                    groups.push((def.clone(), vec![obj.clone()]));
                }
            }
            let multiple = groups.len() > 1;
            for (i, (def, group)) in groups.iter().enumerate() {
                if i > 0 {
                    println!();
                }
                let mut group = group.clone();
                sort_objects(opts, &mut group);
                if multiple && opts.output.is_none() {
                    // kubectl prefixes NAME with kind/ for
                    // several types in one invocation.
                    for obj in &mut group {
                        if let Some(name) = obj
                            .pointer_mut("/metadata/name")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                        {
                            obj["metadata"]["name"] =
                                Value::String(format!("{}/{name}", def.kind.to_lowercase()));
                        }
                    }
                }
                print_objects(opts, def, &group, false)?;
            }
            Ok(())
        }
        // jsonpath/go-template/custom-columns operate on the
        // objects themselves; the def only feeds name/table.
        _ => print_objects(opts, &items[0].0, &objects, single),
    }
}

/// Client-rendered kubectl table columns. The server Table
/// is preferred when available; this fallback must match
/// upstream, notably CRDs: `NAME CREATED AT` (the shared
/// k9s columns keep GROUP/VERSIONS/SCOPE/AGE).
pub(crate) fn kubectl_table_columns(def: &ResourceDef, all_ns: bool) -> Vec<String> {
    if def.gvr.resource == "customresourcedefinitions" {
        return vec!["NAME".into(), "CREATED AT".into()];
    }
    columns_for(def, all_ns)
        .iter()
        .filter(|c| **c != "CPU" && **c != "MEM")
        .map(|c| c.to_string())
        .collect()
}

pub(crate) fn print_objects(
    opts: &GlobalOpts,
    def: &ResourceDef,
    objects: &[Value],
    single: bool,
) -> Result<()> {
    // Named get of a missing object with --ignore-not-found prints
    // nothing in any format, not even an empty List (#81).
    if single && objects.is_empty() && opts.ignore_not_found {
        return Ok(());
    }
    let output = opts.output.as_deref().unwrap_or("");
    let stripped: Vec<Value>;
    let objects: &[Value] = if opts.show_managed_fields || !matches!(output, "json" | "yaml") {
        objects
    } else {
        stripped = objects
            .iter()
            .map(|obj| {
                let mut obj = obj.clone();
                if let Some(meta) = obj.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("managedFields");
                }
                obj
            })
            .collect();
        &stripped
    };
    match output {
        "json" => {
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            println!(
                "{}",
                colorize_json(&serde_json::to_string_pretty(&value)?, color_enabled())
            );
        }
        "yaml" => {
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            print!(
                "{}",
                colorize_yaml(&crate::yaml::to_string(&value)?, color_enabled())
            );
        }
        "name" => {
            for obj in objects {
                // Kind, not plural-minus-s: ingresses -> ingress,
                // not "ingresse".
                println!(
                    "{}/{}",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(obj_name(obj))
                );
            }
        }
        "wide" | "" => {
            let all_ns = opts.all_namespaces && def.namespaced;
            let mut cols: Vec<String> = kubectl_table_columns(def, all_ns);
            if output == "wide" {
                match def.gvr.resource.as_str() {
                    "pods" => cols.extend([
                        "IP".into(),
                        "NODE".into(),
                        "NOMINATED NODE".into(),
                        "READINESS GATES".into(),
                    ]),
                    "nodes" => cols.extend([
                        "INTERNAL-IP".into(),
                        "EXTERNAL-IP".into(),
                        "OS-IMAGE".into(),
                        "KERNEL-VERSION".into(),
                        "CONTAINER-RUNTIME".into(),
                    ]),
                    "services" => cols.push("SELECTOR".into()),
                    _ => {}
                }
            }
            if opts.show_labels {
                cols.push("LABELS".into());
            }
            let now = now_unix();
            let full_cols = columns_for(def, all_ns);
            let mut rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    let full = row_for(def, obj, all_ns, now);
                    let row: Vec<String> = cols
                        .iter()
                        .map(|col| match col.as_str() {
                            "IP" => obj
                                .pointer("/status/podIP")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "NODE" => obj
                                .pointer("/spec/nodeName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "INTERNAL-IP" => obj
                                .pointer("/status/addresses")
                                .and_then(|v| v.as_array())
                                .and_then(|addrs| {
                                    addrs.iter().find(|a| {
                                        a.get("type").and_then(|t| t.as_str()) == Some("InternalIP")
                                    })
                                })
                                .and_then(|a| a.get("address"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "EXTERNAL-IP" => obj
                                .pointer("/status/addresses")
                                .and_then(|v| v.as_array())
                                .and_then(|addrs| {
                                    addrs.iter().find(|a| {
                                        a.get("type").and_then(|t| t.as_str()) == Some("ExternalIP")
                                    })
                                })
                                .and_then(|a| a.get("address"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "KERNEL-VERSION" => obj
                                .pointer("/status/nodeInfo/kernelVersion")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "CONTAINER-RUNTIME" => obj
                                .pointer("/status/nodeInfo/containerRuntimeVersion")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "OS-IMAGE" => obj
                                .pointer("/status/nodeInfo/osImage")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "SELECTOR" => match obj.pointer("/spec/selector") {
                                Some(Value::Object(map)) => map
                                    .iter()
                                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                                    .collect::<Vec<_>>()
                                    .join(","),
                                _ => "<none>".into(),
                            },
                            "CREATED AT" => obj
                                .pointer("/metadata/creationTimestamp")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "NOMINATED NODE" => obj
                                .pointer("/status/nominatedNodeName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "READINESS GATES" => "<none>".into(),
                            "LABELS" => labels_string(obj),
                            _ => full_cols
                                .iter()
                                .position(|c| c == col)
                                .and_then(|idx| full.get(idx).cloned())
                                .unwrap_or_default(),
                        })
                        .collect();
                    row
                })
                .collect();
            if def.gvr.resource == "pods" {
                // kubectl counts native sidecars in READY, shows
                // Completed (not Succeeded) and restart age.
                for (obj, row) in objects.iter().zip(rows.iter_mut()) {
                    let sidecars: Vec<&str> = obj
                        .pointer("/spec/initContainers")
                        .and_then(|v| v.as_array())
                        .map(|cs| {
                            cs.iter()
                                .filter(|c| {
                                    c.get("restartPolicy").and_then(|v| v.as_str())
                                        == Some("Always")
                                })
                                .filter_map(|c| c.get("name").and_then(|v| v.as_str()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let total = obj
                        .pointer("/spec/containers")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0)
                        + sidecars.len();
                    let ready_of = |ptr: &str, only: Option<&Vec<&str>>| -> usize {
                        obj.pointer(ptr)
                            .and_then(|v| v.as_array())
                            .map(|ss| {
                                ss.iter()
                                    .filter(|s| {
                                        only.map(|names| {
                                            s.get("name")
                                                .and_then(|v| v.as_str())
                                                .map(|n| names.contains(&n))
                                                .unwrap_or(false)
                                        })
                                        .unwrap_or(true)
                                            && s.get("ready").and_then(|v| v.as_bool())
                                                == Some(true)
                                    })
                                    .count()
                            })
                            .unwrap_or(0)
                    };
                    let ready = ready_of("/status/containerStatuses", None)
                        + ready_of("/status/initContainerStatuses", Some(&sidecars));
                    let mut restarts: i64 = 0;
                    let mut last_restart: Option<i64> = None;
                    for ptr in ["/status/containerStatuses", "/status/initContainerStatuses"] {
                        if let Some(ss) = obj.pointer(ptr).and_then(|v| v.as_array()) {
                            for s in ss {
                                restarts +=
                                    s.get("restartCount").and_then(|v| v.as_i64()).unwrap_or(0);
                                if let Some(ts) = s
                                    .pointer("/lastState/terminated/finishedAt")
                                    .and_then(|v| v.as_str())
                                    .and_then(crate::resource::parse_rfc3339_unix)
                                {
                                    last_restart = Some(last_restart.map_or(ts, |p| p.max(ts)));
                                }
                            }
                        }
                    }
                    for (col, cell) in cols.iter().zip(row.iter_mut()) {
                        match col.as_str() {
                            "READY" => *cell = format!("{ready}/{total}"),
                            "STATUS" if cell == "Succeeded" => *cell = "Completed".into(),
                            "RESTARTS" => {
                                *cell = match (restarts, last_restart) {
                                    (r, Some(ts)) if r > 0 => format!(
                                        "{r} ({} ago)",
                                        crate::resource::format_age(now - ts)
                                    ),
                                    (r, _) => r.to_string(),
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            if objects.is_empty() && !opts.no_headers {
                let ns_msg = if opts.all_namespaces {
                    "No resources found".to_string()
                } else {
                    format!(
                        "No resources found in {} namespace.",
                        opts.namespace.as_deref().unwrap_or("default")
                    )
                };
                eprintln!("{}", crate::ui::clean_text(&ns_msg));
                return Ok(());
            }
            print_table(&cols, &rows, opts.no_headers);
        }
        other if other.starts_with("jsonpath=") => {
            let expr = &other["jsonpath=".len()..];
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            let parts = jsonpath(expr, &value);
            // Range output already carries its own separators/newlines.
            if parts.iter().any(|p| p.contains('\n')) {
                print!("{}", crate::ui::clean_for_terminal(&parts.join("")));
            } else {
                print!("{}", crate::ui::clean_for_terminal(&parts.join(" ")));
            }
        }
        other if other.starts_with("jsonpath-as-json=") => {
            let expr = &other["jsonpath-as-json=".len()..];
            let value = list_value(objects);
            println!("{}", json!(jsonpath(expr, &value)));
        }
        other if other.starts_with("go-template=") || other.starts_with("go-template-file=") => {
            let template = match other.strip_prefix("go-template-file=") {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading go-template file {path}: {e}"))?,
                None => other["go-template=".len()..].to_string(),
            };
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            print!(
                "{}",
                crate::ui::clean_for_terminal(&go_template(&template, &value)?)
            );
        }
        other
            if other.starts_with("custom-columns=")
                || other.starts_with("custom-columns-file=") =>
        {
            let mut headers = Vec::new();
            let mut paths = Vec::new();
            if let Some(path) = other.strip_prefix("custom-columns-file=") {
                // kubectl file form: a header line, then a line
                // of jsonpath column definitions.
                let text = std::fs::read_to_string(path).map_err(|e| {
                    anyhow::anyhow!("error: reading custom-columns file {path}: {e}")
                })?;
                let mut lines = text.lines().filter(|l| !l.trim().is_empty());
                headers = lines
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .map(String::from)
                    .collect();
                paths = lines
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .map(String::from)
                    .collect();
                if headers.is_empty() || headers.len() != paths.len() {
                    bail!(
                        "error: custom-columns file {path} must have a header line and a matching column-definition line"
                    );
                }
            } else {
                let spec = &other["custom-columns=".len()..];
                for pair in spec.split(',') {
                    if let Some((name, path)) = pair.split_once(':') {
                        headers.push(name.to_string());
                        paths.push(path.to_string());
                    }
                }
            }
            let rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    paths
                        .iter()
                        .map(|p| {
                            let vals = jsonpath(&format!("{{{p}}}"), obj);
                            if vals.is_empty() {
                                "<none>".into()
                            } else {
                                vals.join(",")
                            }
                        })
                        .collect()
                })
                .collect();
            print_table(&headers, &rows, opts.no_headers);
        }
        other => bail!("error: output format \"{other}\" not recognized"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_always_yaml_json_describe() {
        let strip = |s: &str| {
            let mut out = String::new();
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    for c2 in chars.by_ref() {
                        if c2 == 'm' {
                            break;
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            out
        };
        let yaml = "apiVersion: v1\nkind: Pod\nmetadata:\n  name: web\n  labels:\n    app: web\n---\nkind: Service\n";
        let colored = colorize_yaml(yaml, true);
        assert!(colored.contains("\x1b["), "{colored:?}");
        assert_eq!(strip(&colored), yaml);
        assert_eq!(colorize_yaml(yaml, false), yaml);
        let json = "{\n  \"kind\": \"Pod\",\n  \"replicas\": 3,\n  \"ready\": true,\n  \"note\": \"a: b \\\"q\\\"\"\n}";
        let colored = colorize_json(json, true);
        assert!(colored.contains("\x1b["), "{colored:?}");
        assert_eq!(strip(&colored), json);
        assert_eq!(colorize_json(json, false), json);
        let line = "Name:         web-abc";
        let colored = colorize_describe_line(line, true);
        assert!(colored.contains("\x1b["), "{colored:?}");
        assert_eq!(strip(&colored), line);
        assert_eq!(colorize_describe_line(line, false), line);
        assert!(colorize_describe_line("Events:", true).contains("\x1b["));
    }

    #[test]
    fn kubectl_crd_columns_name_created_at() {
        let def = ResourceDef {
            gvr: Gvr::new("apiextensions.k8s.io", "v1", "customresourcedefinitions"),
            kind: "CustomResourceDefinition".into(),
            namespaced: false,
            aliases: &[],
        };
        assert_eq!(kubectl_table_columns(&def, false), ["NAME", "CREATED AT"]);
        // Shared k9s columns unchanged.
        assert!(columns_for(&def, false).contains(&"GROUP"));
    }

    #[test]
    fn adversarial_jsonpath_selector_sort() {
        let obj = json!({"items": [
            {"metadata": {"name": "a", "labels": {"app": "web"}}, "spec": {"replicas": 2}},
            {"metadata": {"name": "b"}, "spec": {"replicas": 10}},
            {"metadata": {"name": "c"}, "spec": {"replicas": 1}}
        ], "metadata": {"annotations": {"a]b": "hit"}}});
        assert_eq!(jsonpath("{.items[0:2].metadata.name}", &obj), ["a", "b"]);
        assert_eq!(jsonpath("{.items[-1].metadata.name}", &obj), ["c"]);
        assert_eq!(jsonpath("{.items[0,2].metadata.name}", &obj), ["a", "c"]);
        assert_eq!(
            jsonpath("{.items[?(@.spec.replicas>1)].metadata.name}", &obj),
            ["a", "b"]
        );
        assert_eq!(
            jsonpath("{.items[?(@.spec.replicas<=2)].metadata.name}", &obj),
            ["a", "c"]
        );
        assert_eq!(
            jsonpath(
                r#"{.items[?(@.metadata.name=~"^[ab]$")].metadata.name}"#,
                &obj
            ),
            ["a", "b"]
        );
        assert_eq!(jsonpath("{..name}", &obj), ["a", "b", "c"]);
        assert_eq!(jsonpath("{.metadata.annotations['a]b']}", &obj), ["hit"]);
        // Field selector == and wider allowlist.
        let pod = json!({"metadata": {"name": "web", "namespace": "prod"},
            "status": {"phase": "Running"}, "spec": {"nodeName": "n1"}});
        assert!(field_matches("metadata.name==web", &pod));
        assert!(field_matches("status.phase!=Pending", &pod));
        assert!(!field_matches("metadata.name!=web", &pod));
        // Numeric sort-by.
        let mut objs = obj["items"].as_array().unwrap().clone();
        let opts = GlobalOpts {
            sort_by: Some(".spec.replicas".into()),
            ..Default::default()
        };
        sort_objects(&opts, &mut objs);
        let names: Vec<&str> = objs.iter().map(obj_name).collect();
        assert_eq!(names, ["c", "a", "b"]);
        // Label prefix must be lowercase DNS.
        let labels = json!({"Example.com/app": "web", "example.com/app": "web"});
        assert!(!selector_matches("Example.com/app=web", &labels));
        assert!(selector_matches("example.com/app=web", &labels));
    }

    #[test]
    fn selectors() {
        let labels = serde_json::json!({"app":"web","tier":"fe"});
        assert!(selector_matches("app=web", &labels));
        assert!(selector_matches("app!=db,tier", &labels));
        assert!(!selector_matches("app=db", &labels));
        let obj = serde_json::json!({"metadata":{"name":"x"}});
        assert!(field_matches("metadata.name=x", &obj));
        assert!(!field_matches("metadata.name=y", &obj));
        // Malformed selectors match nothing (delete/prune safety).
        for bad in [
            "app in (web",
            "app in web)",
            "app in ()",
            "app in (web,,api)",
            "app=web,",
            "app=web=extra",
            "a/b/c=web",
            "app-=web",
            "app in (web))",
        ] {
            assert!(!selector_matches(bad, &labels), "{bad}");
        }
        assert!(selector_matches("app in (web,api)", &labels));
        assert!(selector_matches("app in(web,api)", &labels));
        assert!(selector_matches("app notin (api)", &labels));
        assert!(!selector_matches("app notin (web)", &labels));
        assert!(selector_matches(
            "example.com/app=web",
            &serde_json::json!({"example.com/app":"web"})
        ));
        assert!(!field_matches("metadata.name!=", &obj));
        assert!(!field_matches("metadata.name=x=y", &obj));
    }

    #[test]
    fn jsonpath_filter_not_equal_and_discovered_scope() {
        let doc = serde_json::json!({"items":[
            {"name":"a","port":80},
            {"name":"b","port":443},
            {"name":"c"}
        ]});
        assert_eq!(
            jsonpath("{.items[?(@.port!=80)].name}", &doc),
            ["b".to_string()]
        );
        assert_eq!(
            jsonpath("{.items[?(@.port==80)].name}", &doc),
            ["a".to_string()]
        );
        // Qualified plural.group resolves to the served version and
        // cluster scope, not the assumed v1/namespaced.
        let discovered = vec![(
            Gvr::new("example.com", "v2", "widgets"),
            false,
            "Widget".to_string(),
        )];
        let def = pick_discovered(
            "widgets.example.com",
            &Gvr::new("example.com", "v1", "widgets"),
            &discovered,
        )
        .unwrap();
        assert_eq!(def.gvr.version, "v2");
        assert!(!def.namespaced);
        assert_eq!(def.kind, "Widget");
        // Explicit GVR must match exactly.
        assert!(
            pick_discovered(
                "example.com/v1/widgets",
                &Gvr::new("example.com", "v1", "widgets"),
                &discovered
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn scope_ns_uses_context_namespace() {
        // Context namespace=prod (client default), no -n: scope is
        // prod, not hardcoded "default". Explicit -n and -A win.
        let client = KubeClient::from_url("http://127.0.0.1:9", "prod").unwrap();
        let def = ResourceDef {
            gvr: Gvr::new("", "v1", "pods"),
            kind: "Pod".into(),
            namespaced: true,
            aliases: &[],
        };
        let opts = GlobalOpts::default();
        assert_eq!(scope_ns(&opts, &client, &def), Some("prod"));
        let opts = GlobalOpts {
            namespace: Some("staging".into()),
            ..Default::default()
        };
        assert_eq!(scope_ns(&opts, &client, &def), Some("staging"));
        let opts = GlobalOpts {
            all_namespaces: true,
            ..Default::default()
        };
        assert_eq!(scope_ns(&opts, &client, &def), None);
    }

    #[test]
    fn mixed_objects_name_and_document() {
        let pod = ResourceDef {
            gvr: Gvr::new("", "v1", "pods"),
            kind: "Pod".into(),
            namespaced: true,
            aliases: &[],
        };
        let svc = ResourceDef {
            gvr: Gvr::new("", "v1", "services"),
            kind: "Service".into(),
            namespaced: true,
            aliases: &[],
        };
        let items = vec![
            (
                pod,
                json!({"kind": "Pod", "metadata": {"name": "web", "managedFields": [{}]}}),
            ),
            (svc, json!({"kind": "Service", "metadata": {"name": "web"}})),
        ];
        assert_eq!(mixed_name_lines(&items), ["pod/web", "service/web"]);
        let objects: Vec<Value> = items.iter().map(|(_, o)| o.clone()).collect();
        let doc = mixed_document(&GlobalOpts::default(), &objects, false);
        assert_eq!(doc["kind"], "List");
        assert_eq!(doc["items"].as_array().unwrap().len(), 2);
        // managedFields stripped by default, kept on request.
        assert!(doc["items"][0]["metadata"].get("managedFields").is_none());
        let opts = GlobalOpts {
            show_managed_fields: true,
            ..Default::default()
        };
        let doc = mixed_document(&opts, &objects[..1], true);
        assert_eq!(doc["kind"], "Pod");
        assert!(doc["metadata"].get("managedFields").is_some());
    }
}
