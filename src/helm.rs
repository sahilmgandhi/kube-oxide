// Helm-compatible chart rendering and release management.
// Releases stored as Secrets labeled owner=helm, like Helm v3,
// payload base64(gzip(base64(json))) compatible with `helm list`
// readers (including this crate's TUI helm view).

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) mod crypto;
pub mod oci;
pub use crypto::decode_release_payload;
#[allow(unused_imports)]
pub(crate) use crypto::*;
#[allow(unused_imports)]
pub(crate) use oci::*;
pub use oci::{OciOpts, load_oci_chart};

#[derive(Debug, Clone, Default)]
pub struct Chart {
    pub name: String,
    pub version: String,
    pub app_version: String,
    pub description: String,
    pub chart_yaml: String,
    pub readme: String,
    pub values_schema: Option<Value>,
    pub values: Value,
    pub templates: Vec<(String, String)>, // path, content
    pub crds: Vec<String>,
    files: Vec<(String, String)>,
    pub dir: PathBuf,
    /// Unpacked-archive temp dir, removed when the last Chart clone
    /// drops (#65: predictable /tmp chart dirs leaked forever).
    pub temp_dir: Option<std::sync::Arc<crate::fsutil::TempDir>>,
}

/// Load a chart from verified in-memory .tgz bytes (#76: unpack
/// directly from the buffer whose digest was checked, never
/// re-opening a path that could have been swapped).
pub fn load_chart_bytes(bytes: &[u8]) -> Result<Chart> {
    {
        let tmp_guard = crate::fsutil::private_temp_dir("helm-chart")?;
        let tmp = tmp_guard.path().to_path_buf();
        let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        let mut tar = tar::Archive::new(gz);
        for entry in tar.entries()? {
            let mut entry = entry?;
            let entry_path = entry.path()?.to_path_buf();
            if entry_path.is_absolute() || entry_path.components().any(|c| c.as_os_str() == "..") {
                bail!("error: unsafe path in chart archive");
            }
            let kind = entry.header().entry_type();
            if kind.is_symlink() || kind.is_hard_link() {
                bail!("error: links not allowed in chart archive");
            }
            entry.unpack_in(&tmp)?;
        }
        // chart root is the single top-level dir
        let mut roots: Vec<PathBuf> = std::fs::read_dir(&tmp)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        roots.sort();
        if let Some(root) = roots.first() {
            let mut chart = load_chart(root)?;
            chart.temp_dir = Some(std::sync::Arc::new(tmp_guard));
            return Ok(chart);
        }
        bail!("error: no chart found in archive");
    }
}

pub fn load_chart(path: &Path) -> Result<Chart> {
    if path.extension().map(|e| e == "tgz").unwrap_or(false)
        || path.to_string_lossy().ends_with(".tar.gz")
    {
        return load_chart_bytes(&std::fs::read(path)?);
    }
    let chart_yaml = path.join("Chart.yaml");
    let text = std::fs::read_to_string(&chart_yaml)
        .map_err(|e| anyhow::anyhow!("error: loading chart {}: {e}", path.display()))?;
    let meta: Value = crate::yaml::from_str(&text)?;
    let get = |k: &str| {
        meta.get(k)
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    let values = match std::fs::read_to_string(path.join("values.yaml")) {
        Ok(text) => crate::yaml::from_str(&text).unwrap_or(json!({})),
        Err(_) => json!({}),
    };
    let mut templates = Vec::new();
    collect_files(&path.join("templates"), path, &mut templates);
    templates.sort();
    let mut crds = Vec::new();
    let mut crd_files = Vec::new();
    collect_files(&path.join("crds"), path, &mut crd_files);
    for (_, content) in crd_files {
        crds.push(content);
    }
    let mut files = Vec::new();
    collect_chart_files(path, &mut files);
    let readme = std::fs::read_to_string(path.join("README.md")).unwrap_or_default();
    let values_schema = std::fs::read_to_string(path.join("values.schema.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    Ok(Chart {
        chart_yaml: text,
        readme,
        values_schema,
        name: get("name"),
        version: get("version"),
        app_version: get("appVersion"),
        description: get("description"),
        values,
        templates,
        crds,
        files,
        dir: path.to_path_buf(),
        temp_dir: None,
    })
}

/// .Files contents: everything except templates/ and charts/
/// (those are loaded separately; re-reading them doubled chart IO).
fn collect_chart_files(root: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "templates" || name == "charts" || name == ".git" {
            continue;
        }
        let path = entry.path();
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        if path.is_dir() {
            collect_files_depth(&path, root, out, 1);
        } else if let Ok(content) = std::fs::read_to_string(&path) {
            out.push((name.to_string_lossy().to_string(), content));
        }
    }
}

fn collect_files(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    collect_files_depth(dir, root, out, 0);
}

fn collect_files_depth(dir: &Path, root: &Path, out: &mut Vec<(String, String)>, depth: usize) {
    if depth > 16 || out.len() > 10000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        // never follow symlinks out of the chart
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        if path.is_dir() {
            collect_files_depth(&path, root, out, depth + 1);
        } else if let Ok(content) = std::fs::read_to_string(&path) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            out.push((rel, content));
        }
    }
}

pub fn merge_values(base: &Value, overlay: &Value) -> Value {
    match (base, overlay) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = a.clone();
            for (key, value) in b {
                if value.is_null() {
                    out.remove(key);
                    continue;
                }
                let merged = match out.get(key) {
                    Some(existing) => merge_values(existing, value),
                    None => value.clone(),
                };
                out.insert(key.clone(), merged);
            }
            Value::Object(out)
        }
        (_, overlay) => overlay.clone(),
    }
}

pub fn set_value(values: &mut Value, path: &str, raw: &str) {
    let parsed: Value = crate::yaml::from_str(raw).unwrap_or(Value::String(raw.into()));
    set_value_parsed(values, path, parsed);
}

pub fn set_value_parsed(values: &mut Value, path: &str, parsed: Value) {
    // Path segments: `a.b[0].c`, `a[0][1]`; null deletes the key.
    #[derive(Clone)]
    enum Seg {
        Key(String),
        Idx(usize),
    }
    let mut segs = Vec::new();
    for part in path.split('.') {
        let mut rest = part;
        if let Some(open) = rest.find('[') {
            if open > 0 {
                segs.push(Seg::Key(rest[..open].to_string()));
            }
            rest = &rest[open..];
            while rest.starts_with('[') {
                let Some(close) = rest.find(']') else { break };
                if let Ok(i) = rest[1..close].parse::<usize>() {
                    segs.push(Seg::Idx(i));
                }
                rest = &rest[close + 1..];
            }
            if !rest.is_empty() {
                segs.push(Seg::Key(rest.to_string()));
            }
        } else if !part.is_empty() {
            segs.push(Seg::Key(part.to_string()));
        }
    }
    if segs.is_empty() {
        return;
    }
    fn ensure(cur: &mut Value, seg: &Seg) {
        match seg {
            Seg::Key(_) if !cur.is_object() => *cur = json!({}),
            Seg::Idx(_) if !cur.is_array() => *cur = json!([]),
            _ => {}
        }
    }
    let mut cur = values;
    for (i, seg) in segs.iter().enumerate() {
        let last = i + 1 == segs.len();
        ensure(cur, seg);
        match seg {
            Seg::Key(key) => {
                let obj = cur.as_object_mut().unwrap();
                if last {
                    obj.insert(key.clone(), parsed.clone());
                    return;
                }
                cur = obj.entry(key.clone()).or_insert(json!({}));
            }
            Seg::Idx(idx) => {
                let arr = cur.as_array_mut().unwrap();
                while arr.len() <= *idx {
                    arr.push(Value::Null);
                }
                if last {
                    arr[*idx] = parsed.clone();
                    return;
                }
                cur = &mut arr[*idx];
            }
        }
    }
}

// ---- Go template subset ----

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Action(String),
    If {
        cond: String,
        then: Vec<Node>,
        els: Vec<Node>,
    },
    Range {
        expr: String,
        body: Vec<Node>,
        els: Vec<Node>,
    },
    With {
        expr: String,
        body: Vec<Node>,
        els: Vec<Node>,
    },
    Define {
        name: String,
        body: Vec<Node>,
    },
}

fn find_action_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    let mut in_raw = false;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'`' if !in_string => in_raw = !in_raw,
            b'"' if !in_raw => {
                let mut backslashes = 0;
                let mut j = i;
                while j > 0 && bytes[j - 1] == b'\\' {
                    backslashes += 1;
                    j -= 1;
                }
                if backslashes % 2 == 0 {
                    in_string = !in_string;
                }
            }
            b'}' if !in_string && !in_raw && bytes[i + 1] == b'}' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn tokenize(template: &str) -> Vec<(bool, String, bool, bool)> {
    // (is_action, content, trim_left, trim_right)
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            out.push((false, rest[..start].to_string(), false, false));
        }
        let after = &rest[start + 2..];
        let trim_left = after.starts_with('-');
        let after = after.strip_prefix('-').unwrap_or(after);
        // Comment action: {{/* ... */}}, {{- /* ... {{- if }} ... */ -}}.
        // The body may contain whole actions (bitnami helpers document
        // usage inside comments), so it ends at the first `*/`
        // followed by an optional trim marker and `}}`, not at the
        // first `}}`.
        let probe = after.trim_start_matches([' ', '\t']);
        if let Some(comment) = probe.strip_prefix("/*")
            && let Some(close) = comment.find("*/")
        {
            let tail = comment[close + 2..].trim_start_matches([' ', '\t', '\r', '\n']);
            let (trim_right, tail) = match tail.strip_prefix('-') {
                Some(tail) => (true, tail),
                None => (false, tail),
            };
            if let Some(tail) = tail.strip_prefix("}}") {
                out.push((true, "/* */".to_string(), trim_left, trim_right));
                rest = if trim_right {
                    tail.trim_start_matches([' ', '\t', '\r', '\n'])
                } else {
                    tail
                };
                continue;
            }
        }
        let Some(end) = find_action_end(after) else {
            out.push((false, rest[start..].to_string(), false, false));
            return out;
        };
        let mut action = &after[..end];
        let trim_right = action.ends_with('-');
        if trim_right {
            action = &action[..action.len() - 1];
        }
        out.push((true, action.trim().to_string(), trim_left, trim_right));
        rest = &after[end + 2..];
        if trim_right {
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        }
    }
    if !rest.is_empty() {
        out.push((false, rest.to_string(), false, false));
    }
    // apply trim_left to preceding text
    for i in 0..out.len() {
        if out[i].0 && out[i].2 && i > 0 && !out[i - 1].0 {
            let trimmed = out[i - 1].1.trim_end().to_string();
            out[i - 1].1 = trimmed;
        }
    }
    out
}

/// Split a leading Go-template keyword from its argument. The
/// keyword need not be followed by whitespace: `{{with.Values.x}}`,
/// `{{if.Values.x}}` and `{{else if.Values.x}}` are valid, while a
/// function whose name merely starts with a keyword (`withValue`)
/// is not one.
fn keyword_split<'a>(content: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = content.strip_prefix(keyword)?;
    match rest.chars().next() {
        None => Some(rest),
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => None,
        Some(_) => Some(rest.trim_start()),
    }
}

fn parse_else(
    tokens: &[(bool, String, bool, bool)],
    pos: &mut usize,
    terminator: Option<String>,
) -> Vec<Node> {
    let Some(term) = terminator.as_deref() else {
        return Vec::new();
    };
    let Some(rest) = keyword_split(term, "else") else {
        return Vec::new();
    };
    if let Some(cond) = keyword_split(rest, "if") {
        let cond = cond.to_string();
        let (then, term2) = parse_nodes(tokens, pos);
        let els = parse_else(tokens, pos, term2);
        vec![Node::If { cond, then, els }]
    } else {
        let (els, _) = parse_nodes(tokens, pos);
        els
    }
}

fn parse_nodes(
    tokens: &[(bool, String, bool, bool)],
    pos: &mut usize,
) -> (Vec<Node>, Option<String>) {
    let mut nodes = Vec::new();
    while *pos < tokens.len() {
        let (is_action, content, _, _) = &tokens[*pos];
        if !is_action {
            nodes.push(Node::Text(content.clone()));
            *pos += 1;
            continue;
        }
        if keyword_split(content, "end").is_some() || keyword_split(content, "else").is_some() {
            *pos += 1;
            return (nodes, Some(content.clone()));
        }
        let block = ["if", "range", "with"]
            .into_iter()
            .find_map(|keyword| keyword_split(content, keyword).map(|rest| (keyword, rest)));
        if let Some((keyword, expr)) = block {
            let expr = expr.to_string();
            *pos += 1;
            let (body, terminator) = parse_nodes(tokens, pos);
            let els = parse_else(tokens, pos, terminator);
            nodes.push(match keyword {
                "if" => Node::If {
                    cond: expr,
                    then: body,
                    els,
                },
                "range" => Node::Range { expr, body, els },
                _ => Node::With { expr, body, els },
            });
        } else if let Some(rest) = keyword_split(content, "define") {
            let name = rest.trim().trim_matches('"').to_string();
            *pos += 1;
            let (body, _) = parse_nodes(tokens, pos);
            nodes.push(Node::Define { name, body });
        } else if let Some(rest) = keyword_split(content, "block") {
            // {{block "name" pipeline}}body{{end}}: define + execute.
            let parts = split_args(rest);
            let name = parts
                .first()
                .map(|part| part.trim_matches('"').to_string())
                .unwrap_or_default();
            let pipeline = parts.get(1).copied().unwrap_or(".");
            *pos += 1;
            let (body, _) = parse_nodes(tokens, pos);
            nodes.push(Node::Define {
                name: name.clone(),
                body,
            });
            nodes.push(Node::Action(format!("include \"{name}\" {pipeline}")));
        } else if let Some(rest) = keyword_split(content, "template") {
            // Normalize {{template"name" .}} for split_args.
            nodes.push(Node::Action(format!("template {rest}")));
            *pos += 1;
        } else {
            nodes.push(Node::Action(content.clone()));
            *pos += 1;
        }
    }
    (nodes, None)
}

thread_local! {
    static FLOW: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; // 1=break 2=continue
    static VARS: std::cell::RefCell<std::collections::BTreeMap<String, Value>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

fn set_var(name: &str, value: Value) {
    VARS.with(|v| v.borrow_mut().insert(name.to_string(), value));
}

fn take_var(name: &str) -> Option<Value> {
    VARS.with(|v| v.borrow_mut().remove(name))
}

fn restore_var(name: &str, value: Option<Value>) {
    VARS.with(|v| match value {
        Some(value) => {
            v.borrow_mut().insert(name.to_string(), value);
        }
        None => {
            v.borrow_mut().remove(name);
        }
    });
}

fn declared_var(expr: &str) -> Option<String> {
    let (var, _) = expr.split_once(":=")?;
    let var = var.trim();
    if var.starts_with('$') && !var.contains(char::is_whitespace) && !var.contains(',') {
        Some(var.to_string())
    } else {
        None
    }
}

fn get_var(name: &str) -> Option<Value> {
    VARS.with(|v| v.borrow().get(name).cloned())
}

// ---------------------------------------------------------------------
// Dict aliasing.
//
// Go maps are reference types: `$e := $d; set $e "k" v` mutates $d,
// a dict passed to `include` can be mutated via `.`, and a range item
// shares storage with the ranged list. serde_json::Value clones, so
// instead we track alias groups over absolute paths ("$d", "$d.sub",
// "$list[0]", "$.Values.x"). Mutating functions (set/unset/merge*)
// write their result back to the destination path and every
// equivalent path (same group, or an alias substituted for a prefix).
// `.` is resolved through a ctx-path stack pushed by with/range/
// include/tpl, and root mutations ($.Values...) land in ROOT_OVERRIDE
// so later lookups and later template files see them.
// ---------------------------------------------------------------------

thread_local! {
    static ALIASES: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static CTX_PATH: std::cell::RefCell<Vec<Option<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static ROOT_OVERRIDE: std::cell::RefCell<Option<Rc<Value>>> =
        const { std::cell::RefCell::new(None) };
    static WRITE_LOG: std::cell::RefCell<Vec<(String, Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static DECLARED: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Variable names saved by each enclosing include/tpl frame, so
    /// nested-include mutations replay frame by frame to the caller.
    static SAVED_FRAMES: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static RENDER_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SYNTHETIC: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn ctx_path() -> Option<String> {
    CTX_PATH.with(|c| c.borrow().last().cloned().flatten())
}

fn join_field(base: &str, key: &str) -> String {
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        format!("{base}.{key}")
    } else {
        format!("{base}[{}]", serde_json::to_string(key).unwrap_or_default())
    }
}

/// Canonical absolute path for a template path expression, if it has
/// one: `$d.sub`, `$.Values.x`, `.` / `.sub` via the ctx stack.
fn strip_outer_parens(expr: &str) -> &str {
    let expr = expr.trim();
    if expr.starts_with('(') && expr.ends_with(')') && expr.len() >= 2 {
        let mut depth = 0i32;
        let mut in_string = false;
        for (i, c) in expr.char_indices() {
            match c {
                '"' => in_string = !in_string,
                '(' if !in_string => depth += 1,
                ')' if !in_string => {
                    depth -= 1;
                    if depth == 0 && i != expr.len() - 1 {
                        return expr;
                    }
                }
                _ => {}
            }
        }
        if depth == 0 {
            return expr[1..expr.len() - 1].trim();
        }
    }
    expr
}

/// Index of the `)` matching the `(` at the start of `expr`,
/// ignoring parentheses inside quoted/raw strings.
fn matching_paren(expr: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut in_raw = false;
    let mut prev_backslash = false;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string => in_raw = !in_raw,
            '"' if !in_raw && !prev_backslash => in_string = !in_string,
            '(' if !in_string && !in_raw => depth += 1,
            ')' if !in_string && !in_raw => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        prev_backslash = c == '\\' && !prev_backslash;
    }
    None
}

fn canonical_path(expr: &str) -> Option<String> {
    let expr = strip_outer_parens(expr);
    if expr == "$" {
        return Some("$".into());
    }
    if let Some(rest) = expr.strip_prefix("$.") {
        if valid_field_path(rest) {
            return Some(format!("$.{rest}"));
        }
        return None;
    }
    if expr.starts_with('$') {
        let (var, rest) = match expr.split_once('.') {
            Some((var, rest)) => (var, Some(rest)),
            None => (expr, None),
        };
        if var.len() < 2
            || !var[1..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return None;
        }
        return match rest {
            None => Some(var.to_string()),
            Some(rest) if valid_field_path(rest) => Some(format!("{var}.{rest}")),
            _ => None,
        };
    }
    if expr == "." {
        return ctx_path();
    }
    if let Some(rest) = expr.strip_prefix('.')
        && valid_field_path(rest)
    {
        return ctx_path().map(|base| format!("{base}.{rest}"));
    }
    None
}

fn valid_field_path(rest: &str) -> bool {
    !rest.is_empty()
        && rest
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

fn literal_string(expr: &str) -> Option<String> {
    let expr = expr.trim();
    if expr.len() >= 2 && expr.starts_with('"') && expr.ends_with('"') {
        Some(unescape_go_string(&expr[1..expr.len() - 1]))
    } else if expr.len() >= 2 && expr.starts_with('`') && expr.ends_with('`') {
        Some(expr[1..expr.len() - 1].to_string())
    } else {
        None
    }
}

/// The existing dict/list an expression evaluates to (same storage in
/// Go), if statically known: paths, get/index/first, and the
/// destination of set/unset/merge (which return their destination).
fn resolve_alias_expr(expr: &str) -> Option<String> {
    let expr = strip_outer_parens(expr);
    if let Some(path) = canonical_path(expr) {
        return Some(path);
    }
    let stages = split_pipeline(expr);
    if stages.len() > 1 {
        // `$_ := $src | mergeOverwrite $d` evaluates to $d.
        let parts = split_args(stages[stages.len() - 1].trim());
        if matches!(
            parts.first().copied(),
            Some("set" | "unset" | "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite")
        ) {
            return parts.get(1).and_then(|d| resolve_alias_expr(d));
        }
        return None;
    }
    let parts = split_args(expr);
    match parts.first().copied() {
        Some("get") if parts.len() >= 3 => {
            let base = resolve_alias_expr(parts[1])?;
            let key = literal_string(parts[2])?;
            Some(join_field(&base, &key))
        }
        Some("index") if parts.len() >= 3 => {
            let mut base = resolve_alias_expr(parts[1])?;
            for key in &parts[2..] {
                if let Some(s) = literal_string(key) {
                    base = join_field(&base, &s);
                } else if let Ok(i) = key.parse::<usize>() {
                    base = format!("{base}[{i}]");
                } else {
                    return None;
                }
            }
            Some(base)
        }
        Some("first" | "mustFirst") if parts.len() >= 2 => {
            Some(format!("{}[0]", resolve_alias_expr(parts[1])?))
        }
        Some("set" | "unset" | "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite")
            if parts.len() >= 2 =>
        {
            resolve_alias_expr(parts[1])
        }
        _ => None,
    }
}

fn register_alias(a: &str, b: &str) {
    if a == b {
        return;
    }
    ALIASES.with(|groups| {
        let mut groups = groups.borrow_mut();
        let mut merged = std::collections::BTreeSet::new();
        merged.insert(a.to_string());
        merged.insert(b.to_string());
        groups.retain(|g| {
            if g.contains(a) || g.contains(b) {
                merged.extend(g.iter().cloned());
                false
            } else {
                true
            }
        });
        groups.push(merged);
    });
}

fn remove_alias_paths(pred: impl Fn(&str) -> bool) {
    ALIASES.with(|groups| {
        let mut groups = groups.borrow_mut();
        for group in groups.iter_mut() {
            group.retain(|p| !pred(p));
        }
        groups.retain(|g| g.len() > 1);
    });
}

/// A variable is being (re)bound to a fresh value: its old aliases
/// (and aliases of its fields) no longer describe the same storage.
fn break_var_aliases(var: &str) {
    remove_alias_paths(|p| {
        p == var
            || p.strip_prefix(var)
                .map(|rest| rest.starts_with('.') || rest.starts_with('['))
                .unwrap_or(false)
    });
}

/// All paths equivalent to `path` under the alias groups, including
/// substituting an alias for any prefix: $e.sub ~ $d.sub ~ $f.
fn equivalent_paths(path: &str) -> Vec<String> {
    let mut out = vec![path.to_string()];
    let mut seen = std::collections::BTreeSet::from([path.to_string()]);
    let mut queue = vec![path.to_string()];
    while let Some(cur) = queue.pop() {
        let groups = ALIASES.with(|g| g.borrow().clone());
        for group in &groups {
            for member in group {
                let suffix = if cur == *member {
                    Some("")
                } else {
                    cur.strip_prefix(member.as_str())
                        .filter(|rest| rest.starts_with('.') || rest.starts_with('['))
                };
                if let Some(suffix) = suffix {
                    for other in group {
                        let equiv = format!("{other}{suffix}");
                        if seen.insert(equiv.clone()) {
                            out.push(equiv.clone());
                            queue.push(equiv);
                        }
                    }
                }
            }
        }
        if out.len() > 256 {
            break;
        }
    }
    out
}

/// Replacing dest[key] detaches aliases of the old dest.key storage.
fn detach_child(dest: &str, key: &str) {
    let child = join_field(dest, key);
    let equivs: std::collections::BTreeSet<String> = equivalent_paths(&child).into_iter().collect();
    remove_alias_paths(|p| equivs.contains(p));
}

enum Seg {
    Field(String),
    Index(usize),
}

fn parse_abs(path: &str) -> Option<(Option<String>, Vec<Seg>)> {
    // (None = root $, Some(var) = variable)
    let (root, mut rest) = if path == "$" {
        (None, "")
    } else if let Some(rest) = path.strip_prefix("$.") {
        (None, rest)
    } else if path.starts_with('$') {
        let end = path.find(['.', '[']).unwrap_or(path.len());
        (Some(path[..end].to_string()), &path[end..])
    } else {
        return None;
    };
    let mut segs = Vec::new();
    if !rest.is_empty() && !rest.starts_with('.') && !rest.starts_with('[') {
        // "$.Values" stripped to "Values"
        let end = rest.find(['.', '[']).unwrap_or(rest.len());
        segs.push(Seg::Field(rest[..end].to_string()));
        rest = &rest[end..];
    }
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(['.', '[']).unwrap_or(after.len());
            if end == 0 {
                return None;
            }
            segs.push(Seg::Field(after[..end].to_string()));
            rest = &after[end..];
        } else if rest.starts_with('[') {
            let close = rest.find(']')?;
            let inner = &rest[1..close];
            if let Ok(i) = inner.parse::<usize>() {
                segs.push(Seg::Index(i));
            } else {
                segs.push(Seg::Field(literal_string(inner)?));
            }
            rest = &rest[close + 1..];
        } else {
            return None;
        }
    }
    Some((root, segs))
}

fn read_path(path: &str) -> Option<Value> {
    let (root, segs) = parse_abs(path)?;
    match root {
        None => ROOT_OVERRIDE.with(|r| {
            let slot = r.borrow();
            let mut cur: &Value = slot.as_ref()?;
            for seg in &segs {
                cur = match seg {
                    Seg::Field(f) => cur.get(f)?,
                    Seg::Index(i) => cur.get(*i)?,
                };
            }
            Some(cur.clone())
        }),
        Some(var) => VARS.with(|v| {
            let vars = v.borrow();
            let mut cur: &Value = vars.get(&var)?;
            for seg in &segs {
                cur = match seg {
                    Seg::Field(f) => cur.get(f)?,
                    Seg::Index(i) => cur.get(*i)?,
                };
            }
            Some(cur.clone())
        }),
    }
}

/// Read `$.a.b.c` (rest = "a.b.c") from the root override without
/// cloning the whole root (the .Values hot path).
fn read_root_fields(rest: &str) -> Option<Value> {
    ROOT_OVERRIDE.with(|r| {
        let slot = r.borrow();
        let mut cur: &Value = slot.as_ref()?;
        for part in rest.split('.').filter(|p| !p.is_empty()) {
            cur = cur.get(part)?;
        }
        Some(cur.clone())
    })
}

fn write_into(cur: &mut Value, segs: &[Seg], value: Value) {
    if segs.is_empty() {
        *cur = value;
        return;
    }
    match &segs[0] {
        Seg::Field(f) => {
            if !cur.is_object() {
                *cur = json!({});
            }
            let entry = cur
                .as_object_mut()
                .unwrap()
                .entry(f.clone())
                .or_insert(Value::Null);
            write_into(entry, &segs[1..], value);
        }
        Seg::Index(i) => {
            if !cur.is_array() {
                *cur = json!([]);
            }
            let arr = cur.as_array_mut().unwrap();
            while arr.len() <= *i {
                arr.push(Value::Null);
            }
            write_into(&mut arr[*i], &segs[1..], value);
        }
    }
}

fn write_path(path: &str, value: Value) {
    let Some((root, segs)) = parse_abs(path) else {
        return;
    };
    match root {
        None => ROOT_OVERRIDE.with(|r| {
            let mut slot = r.borrow_mut();
            let rc = slot.get_or_insert_with(|| Rc::new(json!({})));
            write_into(Rc::make_mut(rc), &segs, value.clone());
        }),
        Some(var) => {
            let mut cur = get_var(&var).unwrap_or(Value::Null);
            write_into(&mut cur, &segs, value.clone());
            set_var(&var, cur);
        }
    }
    WRITE_LOG.with(|log| log.borrow_mut().push((path.to_string(), value)));
}

/// Write a mutated dict to its destination and every alias of it.
fn propagate_write(dest: &str, value: &Value) {
    for path in equivalent_paths(dest) {
        write_path(&path, value.clone());
    }
}

fn declare_var(name: &str, value: Value) {
    DECLARED.with(|frames| {
        if let Some(frame) = frames.borrow_mut().last_mut() {
            frame.insert(name.to_string());
        }
    });
    set_var(name, value);
}

/// Bind $var to the already-evaluated value of `expr`, recording
/// aliasing ($e := $d, $e := get $d "sub") and containment
/// ($o := dict "inner" $d) so later mutations propagate.
fn assign_var(var: &str, expr: &str, value: Value, declare: bool) {
    let alias = resolve_alias_expr(expr);
    if alias.as_deref() != Some(var) {
        break_var_aliases(var);
    }
    if declare {
        declare_var(var, value.clone());
    } else {
        set_var(var, value.clone());
    }
    if let Some(alias) = alias
        && alias != var
    {
        register_alias(var, &alias);
    }
    register_containment(var, expr, &value);
}

fn register_containment(base: &str, expr: &str, value: &Value) {
    let expr = strip_outer_parens(expr);
    if split_pipeline(expr).len() > 1 {
        return;
    }
    let parts = split_args(expr);
    match parts.first().copied() {
        Some("dict") => {
            let mut iter = parts[1..].iter();
            while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                let Some(key) = literal_string(k) else {
                    continue;
                };
                let child = join_field(base, &key);
                if let Some(alias) = resolve_alias_expr(v) {
                    register_alias(&child, &alias);
                }
                let child_value = value.get(&key).cloned().unwrap_or(Value::Null);
                register_containment(&child, v, &child_value);
            }
        }
        Some("list" | "tuple") => {
            for (i, v) in parts[1..].iter().enumerate() {
                let child = format!("{base}[{i}]");
                if let Some(alias) = resolve_alias_expr(v) {
                    register_alias(&child, &alias);
                }
                let child_value = value.get(i).cloned().unwrap_or(Value::Null);
                register_containment(&child, v, &child_value);
            }
        }
        Some("append" | "mustAppend" | "push" | "mustPush") if parts.len() >= 3 => {
            let len = value.as_array().map(|a| a.len()).unwrap_or(0);
            if len == 0 {
                return;
            }
            if let Some(list) = resolve_alias_expr(parts[1]) {
                for i in 0..len - 1 {
                    register_alias(&format!("{base}[{i}]"), &format!("{list}[{i}]"));
                }
            }
            if let Some(alias) = resolve_alias_expr(parts[2]) {
                register_alias(&format!("{base}[{}]", len - 1), &alias);
            }
        }
        _ => {}
    }
}

/// Absolute path for a new dot context. Computed dicts/lists get a
/// synthetic variable so containment aliasing still works; caller
/// must clean it up with `cleanup_synthetic`.
fn ctx_for(expr: &str, value: &Value) -> (Option<String>, Option<String>) {
    if let Some(path) = canonical_path(expr) {
        return (Some(path), None);
    }
    if value.is_object() || value.is_array() {
        let n = SYNTHETIC.with(|s| {
            let v = s.get() + 1;
            s.set(v);
            v
        });
        let name = format!("$__ctx{n}");
        set_var(&name, value.clone());
        register_containment(&name, expr, value);
        return (Some(name.clone()), Some(name));
    }
    (None, None)
}

fn cleanup_synthetic(name: &Option<String>) {
    if let Some(name) = name {
        break_var_aliases(name);
        take_var(name);
    }
}

/// include/tpl run with a fresh variable scope. Mutations of caller
/// storage (via dot/aliases) are logged and replayed into the
/// caller's scope afterwards; define-local declarations are not.
fn begin_frame() -> (BTreeMap<String, Value>, usize) {
    DECLARED.with(|frames| frames.borrow_mut().push(Default::default()));
    let saved = VARS.with(|v| std::mem::take(&mut *v.borrow_mut()));
    SAVED_FRAMES.with(|frames| frames.borrow_mut().push(saved.keys().cloned().collect()));
    let mark = WRITE_LOG.with(|log| log.borrow().len());
    (saved, mark)
}

fn end_frame(saved: BTreeMap<String, Value>, mark: usize) {
    let declared = DECLARED
        .with(|frames| frames.borrow_mut().pop())
        .unwrap_or_default();
    let entries: Vec<(String, Value)> = WRITE_LOG.with(|log| {
        let mut log = log.borrow_mut();
        let start = mark.min(log.len());
        log.drain(start..).collect()
    });
    VARS.with(|v| *v.borrow_mut() = saved);
    if entries.is_empty() {
        SAVED_FRAMES.with(|frames| {
            frames.borrow_mut().pop();
        });
        return;
    }
    let known: std::collections::BTreeSet<String> = SAVED_FRAMES.with(|frames| {
        frames
            .borrow()
            .iter()
            .flat_map(|f| f.iter().cloned())
            .collect()
    });
    SAVED_FRAMES.with(|frames| {
        frames.borrow_mut().pop();
    });
    for (path, value) in entries {
        let Some((Some(var), _)) = parse_abs(&path) else {
            continue; // root writes already landed in ROOT_OVERRIDE
        };
        if known.contains(&var) && !declared.contains(&var) {
            write_path(&path, value);
        }
    }
}

pub struct Renderer {
    /// Named templates; RefCell so a `define`/`block` encountered
    /// while rendering (e.g. inside tpl) registers like Go's.
    defines: std::cell::RefCell<BTreeMap<String, Rc<Vec<Node>>>>,
    /// Pre-parsed template files (#30): include-by-path used to
    /// re-tokenize/re-parse on every call (ingress-nginx hot path).
    /// Rc so rendering a file / including it never clones the AST;
    /// the chart-name-prefixed and bare keys share one parse.
    parsed_files: BTreeMap<String, Rc<Vec<Node>>>,
    /// AST cache for tpl/render of repeated template strings.
    ast_cache: std::cell::RefCell<std::collections::HashMap<u64, Rc<Vec<Node>>>>,
    /// Root context after template mutations ($.Values...), shared
    /// across template files of one chart like Helm's values map.
    /// Rc: handing the root to each template file is a refcount
    /// bump, not a deep clone of the whole values tree.
    root_override: std::cell::RefCell<Option<Rc<Value>>>,
}

/// Is `subchart_name` disabled by a `condition:` (or `tags:`) entry
/// in the parent chart's dependencies, given parent values (#72)?
/// `condition` is a comma-separated list of value paths; the first
/// path that resolves to a boolean decides, paths that do not exist
/// are skipped (`condition: nonexistent.flag,sub.enabled`).
pub fn dependency_disabled(chart: &Chart, subchart_name: &str, values: &Value) -> bool {
    let meta: Value = crate::yaml::from_str(&chart.chart_yaml).unwrap_or(json!({}));
    let Some(deps) = meta.get("dependencies").and_then(|v| v.as_array()) else {
        return false;
    };
    for dep in deps {
        let name = dep.get("name").and_then(|v| v.as_str());
        let alias = dep.get("alias").and_then(|v| v.as_str());
        if name != Some(subchart_name) && alias != Some(subchart_name) {
            continue;
        }
        if let Some(condition) = dep.get("condition").and_then(|v| v.as_str()) {
            for path in condition.split(',') {
                let mut cur = values;
                let mut found = true;
                for part in path.trim().split('.') {
                    match cur.get(part) {
                        Some(next) => cur = next,
                        None => {
                            found = false;
                            break;
                        }
                    }
                }
                if found && let Some(enabled) = cur.as_bool() {
                    return !enabled;
                }
            }
        }
        if let Some(tags) = dep.get("tags").and_then(|v| v.as_array()) {
            // Helm tags: a dependency runs when any of its tags is
            // true, and is disabled when every named tag is false.
            let states: Vec<bool> = tags
                .iter()
                .filter_map(|tag| tag.as_str())
                .filter_map(|tag| {
                    values
                        .pointer(&format!("/tags/{tag}"))
                        .and_then(|v| v.as_bool())
                })
                .collect();
            if !states.is_empty() && states.iter().all(|enabled| !enabled) {
                return true;
            }
        }
    }
    false
}

impl Renderer {
    pub fn new(chart: &Chart) -> Self {
        Self::new_with_values(chart, &chart.values)
    }

    pub fn new_with_values(chart: &Chart, values: &Value) -> Self {
        let mut files = BTreeMap::new();
        Self::collect_files(chart, values, &mut files, 0);
        // Parse each unique template body once: collect_files keys
        // every file twice (bare + chart-prefixed) for include lookup.
        let mut by_content: std::collections::HashMap<u64, Rc<Vec<Node>>> =
            std::collections::HashMap::new();
        let mut parsed_files: BTreeMap<String, Rc<Vec<Node>>> = BTreeMap::new();
        for (path, content) in &files {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            content.hash(&mut hasher);
            let key = hasher.finish();
            let nodes = by_content.entry(key).or_insert_with(|| {
                let tokens = tokenize(content);
                let mut pos = 0;
                Rc::new(parse_nodes(&tokens, &mut pos).0)
            });
            parsed_files.insert(path.clone(), Rc::clone(nodes));
        }
        // Defines come from the already-parsed files (previously every
        // template was tokenized/parsed a second time here). Deeper
        // paths (subcharts) first so parent defines win collisions,
        // matching collect_defines' subchart-then-parent order.
        let mut defines: BTreeMap<String, Rc<Vec<Node>>> = BTreeMap::new();
        let mut paths: Vec<&String> = parsed_files.keys().collect();
        paths.sort_by_key(|path| std::cmp::Reverse(path.matches('/').count()));
        for path in paths {
            let nodes = &parsed_files[path];
            for node in nodes.iter() {
                if let Node::Define { name, body } = node {
                    defines.insert(name.clone(), Rc::new(body.clone()));
                }
            }
        }
        Self {
            defines: std::cell::RefCell::new(defines),
            parsed_files,
            ast_cache: Default::default(),
            root_override: Default::default(),
        }
    }

    fn collect_files(
        chart: &Chart,
        values: &Value,
        files: &mut BTreeMap<String, String>,
        depth: usize,
    ) {
        if depth > 10 {
            return;
        }
        for (path, content) in &chart.templates {
            files.insert(format!("{}/{}", chart.name, path), content.clone());
            // Bare paths belong to the outermost chart that has them:
            // a subchart's templates/deployment.yaml (or _helpers.tpl)
            // must not overwrite the parent's (#72).
            files.entry(path.clone()).or_insert_with(|| content.clone());
        }
        let charts_dir = chart.dir.join("charts");
        if let Ok(entries) = std::fs::read_dir(&charts_dir) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.join("Chart.yaml").exists())
                .collect();
            subdirs.sort();
            for subdir in subdirs {
                if let Ok(subchart) = load_chart(&subdir) {
                    // Disabled subcharts contribute no defines either:
                    // their _helpers.tpl must not shadow the parent's.
                    if dependency_disabled(chart, &subchart.name, values) {
                        continue;
                    }
                    let sub_values = merge_values(
                        &subchart.values,
                        values.get(&subchart.name).unwrap_or(&json!({})),
                    );
                    Self::collect_files(&subchart, &sub_values, files, depth + 1);
                }
            }
        }
    }

    pub fn render(&self, template: &str, ctx: &Value) -> Result<String> {
        self.render_inner(template, ctx, Some("$".into()))
    }

    /// Render a pre-parsed template file by path (render_chart hot
    /// path: no template hashing, no AST clone).
    fn render_file(&self, path: &str, ctx: &Value) -> Option<Result<String>> {
        let nodes = Rc::clone(self.parsed_files.get(path)?);
        Some(self.render_nodes_top(&nodes, ctx, Some("$".into())))
    }

    fn render_inner(&self, template: &str, ctx: &Value, ctx_abs: Option<String>) -> Result<String> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        template.hash(&mut hasher);
        let key = hasher.finish();
        let cached = self.ast_cache.borrow().get(&key).cloned();
        let nodes = match cached {
            Some(nodes) => nodes,
            None => {
                let tokens = tokenize(template);
                let mut pos = 0;
                let nodes = Rc::new(parse_nodes(&tokens, &mut pos).0);
                self.ast_cache.borrow_mut().insert(key, Rc::clone(&nodes));
                nodes
            }
        };
        self.render_nodes_top(&nodes, ctx, ctx_abs)
    }

    fn render_nodes_top(
        &self,
        nodes: &[Node],
        ctx: &Value,
        ctx_abs: Option<String>,
    ) -> Result<String> {
        let mut out = String::new();
        let depth = RENDER_DEPTH.with(|d| {
            let v = d.get() + 1;
            d.set(v);
            v
        });
        let top = depth == 1;
        if top {
            ALIASES.with(|a| a.borrow_mut().clear());
            CTX_PATH.with(|c| c.borrow_mut().clear());
            WRITE_LOG.with(|l| l.borrow_mut().clear());
            DECLARED.with(|d| d.borrow_mut().clear());
            SAVED_FRAMES.with(|f| f.borrow_mut().clear());
        }
        // Top-level: reuse the chart root so $.Values mutations from
        // earlier template files persist. Nested (tpl): the passed
        // context is the new root, restored afterwards. Rc-shared:
        // per-file cost is a refcount bump, not a values deep clone;
        // mutation copy-on-writes via Rc::make_mut in write_path.
        let effective: Rc<Value> = if top {
            self.root_override
                .borrow()
                .clone()
                .unwrap_or_else(|| Rc::new(ctx.clone()))
        } else {
            Rc::new(ctx.clone())
        };
        let saved_root = ROOT_OVERRIDE.with(|r| r.borrow_mut().replace(Rc::clone(&effective)));
        // variables are scoped to one template file; save/restore for tpl
        let (saved, mark) = begin_frame();
        if !top {
            // tpl: $ is the passed context, alias of the caller's path
            if let Some(abs) = &ctx_abs
                && abs != "$"
            {
                register_alias("$", abs);
            }
        }
        CTX_PATH.with(|c| c.borrow_mut().push(ctx_abs));
        let result = self.render_nodes(nodes, &effective, &effective, &mut out);
        CTX_PATH.with(|c| {
            c.borrow_mut().pop();
        });
        if top {
            let mutated = ROOT_OVERRIDE.with(|r| r.borrow().clone());
            *self.root_override.borrow_mut() = mutated;
            VARS.with(|v| *v.borrow_mut() = saved);
            DECLARED.with(|d| {
                d.borrow_mut().pop();
            });
            SAVED_FRAMES.with(|f| {
                f.borrow_mut().pop();
            });
        } else {
            remove_alias_paths(|p| p == "$");
            end_frame(saved, mark);
        }
        ROOT_OVERRIDE.with(|r| *r.borrow_mut() = saved_root);
        RENDER_DEPTH.with(|d| d.set(d.get() - 1));
        result?;
        Ok(out)
    }

    fn render_nodes(
        &self,
        nodes: &[Node],
        ctx: &Value,
        root: &Value,
        out: &mut String,
    ) -> Result<()> {
        for node in nodes {
            if FLOW.with(|f| f.get()) != 0 {
                return Ok(());
            }
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Define { name, body } => {
                    self.defines
                        .borrow_mut()
                        .insert(name.clone(), Rc::new(body.clone()));
                }
                Node::Action(action) => {
                    if action == "break" {
                        FLOW.with(|f| f.set(1));
                        return Ok(());
                    }
                    if action == "continue" {
                        FLOW.with(|f| f.set(2));
                        return Ok(());
                    }
                    if action.starts_with("/*") {
                        continue;
                    }
                    if let Some((var, expr)) = action.split_once(":=") {
                        let var = var.trim();
                        if var.starts_with('$') {
                            let value = self.eval(expr.trim(), ctx, root)?;
                            assign_var(var, expr.trim(), value, true);
                            continue;
                        }
                    }
                    // reassignment: $d = expr (Go templates; not ==)
                    if let Some((var, expr)) = action.split_once('=') {
                        let var = var.trim();
                        if var.starts_with('$')
                            && !var.contains('.')
                            && !var.contains(char::is_whitespace)
                            && !expr.starts_with('=')
                        {
                            let value = self.eval(expr.trim(), ctx, root)?;
                            assign_var(var, expr.trim(), value, false);
                            continue;
                        }
                    }
                    let value = self.eval(action, ctx, root)?;
                    out.push_str(&value_to_string(&value));
                }
                Node::If { cond, then, els } => {
                    let shadowed = declared_var(cond).map(|v| {
                        let old = take_var(&v);
                        (v, old)
                    });
                    let value = self.eval_decl(cond, ctx, root)?;
                    let result = if truthy(&value) {
                        self.render_nodes(then, ctx, root, out)
                    } else {
                        self.render_nodes(els, ctx, root, out)
                    };
                    if let Some((var, old)) = shadowed {
                        break_var_aliases(&var);
                        restore_var(&var, old);
                    }
                    result?;
                }
                Node::Range { expr, body, els } => {
                    let (range_vars, range_expr) = match expr.split_once(":=") {
                        Some((vars, rest)) => (
                            vars.split(',')
                                .map(|v| v.trim().to_string())
                                .collect::<Vec<_>>(),
                            rest.trim().to_string(),
                        ),
                        None => (Vec::new(), expr.clone()),
                    };
                    let value = self.eval(&range_expr, ctx, root)?;
                    // Item storage: $list[i] / $.Values.items[i] /
                    // $map.key, so set $item / set . propagates.
                    let (base, synthetic) = if value.is_array() || value.is_object() {
                        ctx_for(&range_expr, &value)
                    } else {
                        (None, None)
                    };
                    let items: Vec<(Value, Value, Option<String>)> = match &value {
                        Value::Number(n) => (0..n.as_i64().unwrap_or(0).clamp(0, 100000))
                            .map(|i| (json!(i), json!(i), None))
                            .collect(),
                        Value::Array(items) => items
                            .iter()
                            .enumerate()
                            .map(|(i, v)| {
                                (
                                    json!(i),
                                    v.clone(),
                                    base.as_ref().map(|b| format!("{b}[{i}]")),
                                )
                            })
                            .collect(),
                        Value::Object(map) => map
                            .iter()
                            .map(|(k, v)| {
                                (
                                    Value::String(k.clone()),
                                    v.clone(),
                                    base.as_ref().map(|b| join_field(b, k)),
                                )
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let mut result = Ok(());
                    if items.is_empty() {
                        result = self.render_nodes(els, ctx, root, out);
                    }
                    for (key, item, item_abs) in &items {
                        if result.is_err() {
                            break;
                        }
                        // fresh copy: an earlier iteration may have
                        // mutated this item through an alias
                        let item = item_abs
                            .as_ref()
                            .and_then(|abs| read_path(abs))
                            .unwrap_or_else(|| item.clone());
                        if range_vars.len() == 2 {
                            break_var_aliases(&range_vars[0]);
                            declare_var(&range_vars[0], key.clone());
                            break_var_aliases(&range_vars[1]);
                            declare_var(&range_vars[1], item.clone());
                            if let Some(abs) = item_abs {
                                register_alias(&range_vars[1], abs);
                            }
                        } else if range_vars.len() == 1 {
                            // Go templates: one variable is the element
                            // value, not the index/key (#72).
                            break_var_aliases(&range_vars[0]);
                            declare_var(&range_vars[0], item.clone());
                            if let Some(abs) = item_abs {
                                register_alias(&range_vars[0], abs);
                            }
                        }
                        CTX_PATH.with(|c| c.borrow_mut().push(item_abs.clone()));
                        result = self.render_nodes(body, &item, root, out);
                        CTX_PATH.with(|c| {
                            c.borrow_mut().pop();
                        });
                        let flow = FLOW.with(|f| f.replace(0));
                        if flow == 1 {
                            break;
                        }
                    }
                    cleanup_synthetic(&synthetic);
                    result?;
                }
                Node::With { expr, body, els } => {
                    let shadowed = declared_var(expr).map(|v| {
                        let old = take_var(&v);
                        (v, old)
                    });
                    let value = self.eval_decl(expr, ctx, root)?;
                    let result = if truthy(&value) {
                        let inner_expr = match expr.split_once(":=") {
                            Some((_, rest)) => rest.trim(),
                            None => expr.trim(),
                        };
                        let (abs, synthetic) = ctx_for(inner_expr, &value);
                        CTX_PATH.with(|c| c.borrow_mut().push(abs));
                        let result = self.render_nodes(body, &value, root, out);
                        CTX_PATH.with(|c| {
                            c.borrow_mut().pop();
                        });
                        cleanup_synthetic(&synthetic);
                        result
                    } else {
                        self.render_nodes(els, ctx, root, out)
                    };
                    if let Some((var, old)) = shadowed {
                        break_var_aliases(&var);
                        restore_var(&var, old);
                    }
                    result?;
                }
            }
        }
        Ok(())
    }

    fn eval_decl(&self, expr: &str, ctx: &Value, root: &Value) -> Result<Value> {
        if let Some((var, rest)) = expr.split_once(":=") {
            let var = var.trim();
            if var.starts_with('$') && !var.contains(char::is_whitespace) {
                let value = self.eval(rest.trim(), ctx, root)?;
                assign_var(var, rest.trim(), value.clone(), true);
                return Ok(value);
            }
        }
        self.eval(expr, ctx, root)
    }

    fn eval(&self, expr: &str, ctx: &Value, root: &Value) -> Result<Value> {
        let expr = expr.trim();
        if expr.starts_with('(') {
            // (expr), (expr).field.subfield, and either form as the
            // head of a pipeline: (randAlphaNum 8)|b64enc|quote,
            // (tpl .Values.x .)|default "fallback",
            // (include "labels" .)|nindent 10 (bitnami affinities;
            // dropping the stages rendered matchLabels: null).
            if let Some(close) = matching_paren(expr) {
                let mut cur = self.eval(&expr[1..close], ctx, root)?;
                let mut rest = expr[close + 1..].trim_start();
                // Optional .field chain directly after the paren.
                while let Some(field) = rest.strip_prefix('.') {
                    let len = field
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(field.len());
                    if len == 0 {
                        break;
                    }
                    cur = cur.get(&field[..len]).cloned().unwrap_or(Value::Null);
                    rest = field[len..].trim_start();
                }
                if rest.is_empty() {
                    return Ok(cur);
                }
                if let Some(stages) = rest.strip_prefix('|') {
                    for stage in split_pipeline(stages) {
                        let stage = stage.trim();
                        if !stage.is_empty() {
                            cur = self.eval_call(stage, ctx, root, Some(cur))?;
                        }
                    }
                    return Ok(cur);
                }
                bail!("error: unexpected {rest:?} after parenthesized pipeline");
            }
        }
        // pipeline: a | b | c (left to right)
        if !expr.contains('|') {
            return self.eval_call(expr, ctx, root, None);
        }
        let stages = split_pipeline(expr);
        if stages.len() > 1 {
            let mut value = self.eval(stages[0].trim(), ctx, root)?;
            for stage in &stages[1..] {
                value = self.eval_call(stage.trim(), ctx, root, Some(value))?;
            }
            return Ok(value);
        }
        self.eval_call(expr, ctx, root, None)
    }

    fn render_include(
        &self,
        name: &str,
        inner_ctx: &Value,
        ctx_expr: &str,
        root: &Value,
    ) -> Result<String> {
        let body = match self.defines.borrow().get(name) {
            Some(body) => Rc::clone(body),
            None => match self.parsed_files.get(name) {
                Some(body) => Rc::clone(body),
                None => bail!("error: template \"{name}\" not defined"),
            },
        };
        thread_local! {
            static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        let depth = DEPTH.with(|d| {
            let v = d.get() + 1;
            d.set(v);
            v
        });
        if depth > 50 {
            DEPTH.with(|d| d.set(d.get() - 1));
            bail!("error: template include depth exceeded");
        }
        let mut out = String::new();
        let (saved, mark) = begin_frame();
        let (abs, synthetic) = ctx_for(ctx_expr, inner_ctx);
        CTX_PATH.with(|c| c.borrow_mut().push(abs));
        let result = self.render_nodes(&body, inner_ctx, root, &mut out);
        CTX_PATH.with(|c| {
            c.borrow_mut().pop();
        });
        cleanup_synthetic(&synthetic);
        end_frame(saved, mark);
        DEPTH.with(|d| d.set(d.get() - 1));
        result?;
        Ok(out)
    }

    fn eval_call(
        &self,
        expr: &str,
        ctx: &Value,
        root: &Value,
        piped: Option<Value>,
    ) -> Result<Value> {
        let parts = split_args(expr);
        if parts.is_empty() {
            return Ok(piped.unwrap_or(Value::Null));
        }
        let head = parts[0];
        // include/template hot path: `include "name" .` must not
        // deep-clone the whole root context as an evaluated arg
        // (ingress-nginx does this ~200 times per render).
        if matches!(head, "include" | "template") && piped.is_none() && parts.len() >= 2 {
            let name = value_to_string(&self.eval_atom(parts[1], ctx, root)?);
            let ctx_expr = parts.get(2).copied().unwrap_or(".");
            let owned;
            let inner_ctx: &Value = match ctx_expr {
                "." => ctx,
                "$" => root,
                other => {
                    owned = self.eval_atom(other, ctx, root)?;
                    &owned
                }
            };
            return Ok(Value::String(
                self.render_include(&name, inner_ctx, ctx_expr, root)?,
            ));
        }
        let args: Vec<Value> = parts[1..]
            .iter()
            .map(|a| self.eval_atom(a, ctx, root))
            .collect::<Result<_>>()?;
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        // pipeline value is the last argument: `2 | set $d "b"`,
        // `$src | mergeOverwrite $dest`. Only materialize the cloned
        // arg list for heads that read it (args can hold big dicts).
        let needs_eff = matches!(
            head,
            "merge"
                | "mustMerge"
                | "mustMergeOverwrite"
                | "mergeOverwrite"
                | "set"
                | "unset"
                | "regexMatch"
                | "mustRegexMatch"
                | "regexReplaceAll"
                | "mustRegexReplaceAll"
                | "regexReplaceAllLiteral"
                | "mustRegexReplaceAllLiteral"
                | "regexFind"
                | "mustRegexFind"
                | "regexFindAll"
                | "mustRegexFindAll"
                | "regexSplit"
                | "mustRegexSplit"
                | "slice"
                | "mustSlice"
                | "dig"
                | "squote"
                | "dateInZone"
                | "htmlDateInZone"
                | "dateModify"
                | "mustDateModify"
                | ".Capabilities.APIVersions.Has"
                | ".Files.Glob"
                | ".Files.Lines"
                | "print"
                | "println"
                | "cat"
                | "printf"
        );
        let mut eff_args: Vec<Value> = if needs_eff { args.clone() } else { Vec::new() };
        if needs_eff && let Some(piped_value) = &piped {
            eff_args.push(piped_value.clone());
        }
        let last = piped
            .clone()
            .unwrap_or_else(|| arg(args.len().saturating_sub(1)));
        let result = match head {
            "quote" => Ok(Value::String(format!(
                "\"{}\"",
                value_to_string(&last)
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n")
            ))),
            "upper" => Ok(Value::String(value_to_string(&last).to_uppercase())),
            "lower" => Ok(Value::String(value_to_string(&last).to_lowercase())),
            "trim" => Ok(Value::String(value_to_string(&last).trim().to_string())),
            "title" => Ok(Value::String(
                value_to_string(&last)
                    .split_whitespace()
                    .map(|word| {
                        let mut chars = word.chars();
                        match chars.next() {
                            Some(first) => {
                                first.to_uppercase().collect::<String>()
                                    + &chars.as_str().to_lowercase()
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            )),
            "trunc" => {
                let n = arg(0).as_i64().unwrap_or(0).clamp(-10000, 10000);
                let s = value_to_string(&last);
                let chars: Vec<char> = s.chars().collect();
                let taken: String = if n >= 0 {
                    chars.iter().take(n as usize).collect()
                } else {
                    chars
                        .iter()
                        .skip(chars.len().saturating_sub((-n) as usize))
                        .collect()
                };
                Ok(Value::String(taken))
            }
            "trimSuffix" => Ok(Value::String(
                value_to_string(&last)
                    .strip_suffix(&value_to_string(&arg(0)))
                    .unwrap_or(&value_to_string(&last))
                    .to_string(),
            )),
            "trimPrefix" => Ok(Value::String(
                value_to_string(&last)
                    .strip_prefix(&value_to_string(&arg(0)))
                    .unwrap_or(&value_to_string(&last))
                    .to_string(),
            )),
            "replace" => Ok(Value::String(
                value_to_string(&last)
                    .replace(&value_to_string(&arg(0)), &value_to_string(&arg(1))),
            )),
            "contains" => Ok(Value::Bool(
                value_to_string(&last).contains(&value_to_string(&arg(0))),
            )),
            "default" => Ok(if truthy(&last) { last } else { arg(0) }),
            "required" => {
                if truthy(&last) {
                    Ok(last)
                } else {
                    bail!("error: {}", value_to_string(&arg(0)))
                }
            }
            "printf" => Ok(Value::String(printf(
                &value_to_string(&arg(0)),
                if eff_args.len() > 1 {
                    &eff_args[1..]
                } else {
                    &[]
                },
            ))),
            "toYaml" | "mustToYaml" => Ok(Value::String(
                crate::yaml::to_string(&last)
                    .unwrap_or_default()
                    .trim_end()
                    .to_string(),
            )),
            "toJson" | "mustToJson" => Ok(Value::String(last.to_string())),
            "nindent" => {
                let n = (arg(0).as_u64().unwrap_or(0) as usize).min(200);
                let pad = " ".repeat(n);
                Ok(Value::String(format!(
                    "\n{pad}{}",
                    value_to_string(&last).replace('\n', &format!("\n{pad}"))
                )))
            }
            "indent" => {
                let n = (arg(0).as_u64().unwrap_or(0) as usize).min(200);
                let pad = " ".repeat(n);
                Ok(Value::String(format!(
                    "{pad}{}",
                    value_to_string(&last).replace('\n', &format!("\n{pad}"))
                )))
            }
            "b64enc" => Ok(Value::String(b64_encode(value_to_string(&last).as_bytes()))),
            "index" => {
                let mut cur = arg(0);
                for key in &args[1..] {
                    cur = match key {
                        Value::Number(n) => cur
                            .get(n.as_u64().unwrap_or(0) as usize)
                            .cloned()
                            .unwrap_or(Value::Null),
                        Value::String(s) => cur.get(s).cloned().unwrap_or(Value::Null),
                        _ => Value::Null,
                    };
                }
                Ok(cur)
            }
            "dict" => {
                let mut map = serde_json::Map::new();
                let mut iter = args.iter();
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    map.insert(value_to_string(k), v.clone());
                }
                Ok(Value::Object(map))
            }
            "list" | "tuple" => Ok(Value::Array(args.clone())),
            "gt" => Ok(Value::Bool(
                arg(0).as_f64().unwrap_or(0.0) > last.as_f64().unwrap_or(0.0),
            )),
            "lt" => Ok(Value::Bool(
                arg(0).as_f64().unwrap_or(0.0) < last.as_f64().unwrap_or(0.0),
            )),
            "ge" => Ok(Value::Bool(
                arg(0).as_f64().unwrap_or(0.0) >= last.as_f64().unwrap_or(0.0),
            )),
            "le" => Ok(Value::Bool(
                arg(0).as_f64().unwrap_or(0.0) <= last.as_f64().unwrap_or(0.0),
            )),
            "fail" => bail!("error: {}", value_to_string(&arg(0))),
            "sha256sum" => {
                use sha2::Digest;
                Ok(Value::String(
                    sha2::Sha256::digest(value_to_string(&last).as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                ))
            }
            "merge" | "mustMerge" | "mustMergeOverwrite" | "mergeOverwrite" => {
                if eff_args.is_empty() || !eff_args.iter().all(Value::is_object) {
                    bail!("error: {head} requires dict arguments");
                }
                if head.contains("Overwrite") {
                    let mut out = eff_args[0].clone();
                    for overlay in &eff_args[1..] {
                        out = merge_values(&out, overlay);
                    }
                    Ok(out)
                } else {
                    // Sprig merge: destination (first) wins.
                    let mut out = json!({});
                    for overlay in eff_args[1..].iter().rev() {
                        out = merge_values(&out, overlay);
                    }
                    Ok(merge_values(&out, &eff_args[0]))
                }
            }
            "deepCopy" | "mustDeepCopy" => Ok(last.clone()),
            "kindIs" => Ok(Value::Bool(match value_to_string(&arg(0)).as_str() {
                "map" => last.is_object(),
                "slice" => last.is_array(),
                "string" => last.is_string(),
                "bool" => last.is_boolean(),
                "int" | "int64" | "float64" => last.is_number(),
                _ => false,
            })),
            "kindOf" => Ok(Value::String(
                match &last {
                    Value::Object(_) => "map",
                    Value::Array(_) => "slice",
                    Value::String(_) => "string",
                    Value::Bool(_) => "bool",
                    Value::Number(_) => "float64",
                    Value::Null => "invalid",
                }
                .into(),
            )),
            "hasKey" => {
                let (dict, key) = if piped.is_some() {
                    (last.clone(), arg(0))
                } else {
                    (arg(0), arg(1))
                };
                Ok(Value::Bool(dict.get(value_to_string(&key)).is_some()))
            }
            "keys" => Ok(Value::Array(
                last.as_object()
                    .map(|o| o.keys().map(|k| Value::String(k.clone())).collect())
                    .unwrap_or_default(),
            )),
            "values" => Ok(Value::Array(
                last.as_object()
                    .map(|o| o.values().cloned().collect())
                    .unwrap_or_default(),
            )),
            "get" => {
                let (dict, key) = if piped.is_some() {
                    (last.clone(), arg(0))
                } else {
                    (arg(0), arg(1))
                };
                Ok(dict
                    .get(value_to_string(&key))
                    .cloned()
                    .unwrap_or(Value::String(String::new())))
            }
            "set" => {
                if eff_args.len() != 3 || !eff_args[0].is_object() || !eff_args[1].is_string() {
                    bail!("error: set requires a dict, a string key, and a value");
                }
                let mut out = eff_args[0].clone();
                if let Some(obj) = out.as_object_mut() {
                    obj.insert(value_to_string(&eff_args[1]), eff_args[2].clone());
                }
                Ok(out)
            }
            "unset" => {
                if eff_args.len() != 2 || !eff_args[0].is_object() || !eff_args[1].is_string() {
                    bail!("error: unset requires a dict and a string key");
                }
                let mut out = eff_args[0].clone();
                if let Some(obj) = out.as_object_mut() {
                    obj.remove(&value_to_string(&eff_args[1]));
                }
                Ok(out)
            }
            "semverCompare" => {
                let constraint = value_to_string(&arg(0));
                let version = value_to_string(&last);
                Ok(Value::Bool(semver_satisfies(&constraint, &version)))
            }
            "tpl" => {
                let template = value_to_string(&arg(0));
                let inner_ctx = if args.len() > 1 { arg(1) } else { ctx.clone() };
                let ctx_expr = parts.get(2).copied().unwrap_or(".");
                let (abs, synthetic) = ctx_for(ctx_expr, &inner_ctx);
                let result = self.render_inner(&template, &inner_ctx, abs);
                cleanup_synthetic(&synthetic);
                Ok(Value::String(result?))
            }
            "randAlphaNum" | "randAlpha" | "randNumeric" => {
                let n = arg(0).as_u64().unwrap_or(0).min(1024) as usize;
                let charset: &[u8] = if head == "randNumeric" {
                    b"0123456789"
                } else if head == "randAlpha" {
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
                } else {
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
                };
                let mut bytes = vec![0u8; n];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                Ok(Value::String(
                    bytes
                        .iter()
                        .map(|b| charset[*b as usize % charset.len()] as char)
                        .collect(),
                ))
            }
            "uuidv4" => {
                let mut bytes = [0u8; 16];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                bytes[6] = (bytes[6] & 0x0f) | 0x40;
                bytes[8] = (bytes[8] & 0x3f) | 0x80;
                Ok(Value::String(format!(
                    "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                    bytes[0],
                    bytes[1],
                    bytes[2],
                    bytes[3],
                    bytes[4],
                    bytes[5],
                    bytes[6],
                    bytes[7],
                    bytes[8],
                    bytes[9],
                    bytes[10],
                    bytes[11],
                    bytes[12],
                    bytes[13],
                    bytes[14],
                    bytes[15]
                )))
            }
            "now" => Ok(Value::String(now_rfc3339())),
            "lookup" => Ok(json!({})), // offline template: Helm returns empty dict
            "toToml" | "toPrettyJson" | "toRawJson" => Ok(Value::String(last.to_string())),
            "fromYaml" | "mustFromYaml" => {
                Ok(crate::yaml::from_str(&value_to_string(&last)).unwrap_or(json!({})))
            }
            // Piped value is the last argument (#72):
            // `{{ .Values.foo | print | quote }}`.
            "print" => Ok(Value::String(
                eff_args
                    .iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join(""),
            )),
            "println" => Ok(Value::String(format!(
                "{}\n",
                eff_args
                    .iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join(" ")
            ))),
            "cat" => Ok(Value::String(
                eff_args
                    .iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            )),
            "add" | "add1" => Ok(json!(
                args.iter().filter_map(|a| a.as_i64()).sum::<i64>()
                    + if head == "add1" { 1 } else { 0 }
            )),
            "sub" => Ok(json!(
                arg(0).as_i64().unwrap_or(0) - arg(1).as_i64().unwrap_or(0)
            )),
            "mul" => Ok(json!(
                args.iter().filter_map(|a| a.as_i64()).product::<i64>()
            )),
            "div" => Ok(json!(
                arg(0).as_i64().unwrap_or(0) / arg(1).as_i64().unwrap_or(1).max(1)
            )),
            "int" | "int64" => {
                Ok(json!(last.as_i64().unwrap_or_else(|| {
                    value_to_string(&last).parse().unwrap_or(0)
                })))
            }
            "float64" => Ok(json!(last.as_f64().unwrap_or(0.0))),
            "toString" => Ok(Value::String(value_to_string(&last))),
            "ternary" => Ok(if truthy(&last) { arg(0) } else { arg(1) }),
            "empty" => Ok(Value::Bool(!truthy(&last))),
            "coalesce" => Ok(args
                .iter()
                .chain(piped.iter())
                .find(|a| truthy(a))
                .cloned()
                .unwrap_or(Value::Null)),
            "join" => Ok(Value::String(
                last.as_array()
                    .map(|a| {
                        a.iter()
                            .map(value_to_string)
                            .collect::<Vec<_>>()
                            .join(&value_to_string(&arg(0)))
                    })
                    .unwrap_or_default(),
            )),
            "splitList" => Ok(Value::Array(
                value_to_string(&last)
                    .split(&value_to_string(&arg(0)))
                    .map(|s| Value::String(s.to_string()))
                    .collect(),
            )),
            "has" | "mustHas" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.contains(&arg(0)))
                    .unwrap_or(false),
            )),
            "first" | "mustFirst" => Ok(last
                .as_array()
                .and_then(|a| a.first().cloned())
                .unwrap_or(Value::Null)),
            "last" | "mustLast" => Ok(last
                .as_array()
                .and_then(|a| a.last().cloned())
                .unwrap_or(Value::Null)),
            "append" | "mustAppend" | "push" | "mustPush" => {
                let (list, item) = if piped.is_some() {
                    (last.clone(), arg(0))
                } else {
                    (arg(0), arg(1))
                };
                let mut out = list.as_array().cloned().unwrap_or_default();
                out.push(item);
                Ok(Value::Array(out))
            }
            "regexMatch" | "mustRegexMatch" => Ok(Value::Bool(
                crate::util::cached_regex(&re2_to_rust(&value_to_string(&arg(0))))
                    .map(|r| r.is_match(&value_to_string(&last)))
                    .unwrap_or(false),
            )),
            "regexReplaceAll"
            | "mustRegexReplaceAll"
            | "regexReplaceAllLiteral"
            | "mustRegexReplaceAllLiteral" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                let repl = value_to_string(&eff_args.get(2).cloned().unwrap_or(Value::Null));
                Ok(Value::String(
                    crate::util::cached_regex(&pattern)
                        .map(|r| {
                            if head.contains("Literal") {
                                r.replace_all(&source, regex::NoExpand(repl.as_str()))
                                    .to_string()
                            } else {
                                r.replace_all(&source, repl.as_str()).to_string()
                            }
                        })
                        .unwrap_or(source),
                ))
            }
            "regexQuoteMeta" => Ok(Value::String(regex::escape(&value_to_string(&last)))),
            "omit" => {
                let mut out = arg(0);
                if let Some(obj) = out.as_object_mut() {
                    for key in &args[1..] {
                        obj.remove(&value_to_string(key));
                    }
                }
                Ok(out)
            }
            "pick" => {
                let mut map = serde_json::Map::new();
                for key in &args[1..] {
                    let key = value_to_string(key);
                    if let Some(value) = arg(0).get(&key) {
                        map.insert(key, value.clone());
                    }
                }
                Ok(Value::Object(map))
            }
            "pluck" => {
                let key = value_to_string(&arg(0));
                Ok(Value::Array(
                    args[1..]
                        .iter()
                        .filter_map(|dict| dict.get(&key).cloned())
                        .collect(),
                ))
            }
            "dig" => {
                let mut cur = last.clone();
                let key_count = args.len().saturating_sub(2);
                for key in &args[..key_count] {
                    cur = cur
                        .get(value_to_string(key))
                        .cloned()
                        .unwrap_or(Value::Null);
                }
                Ok(if cur.is_null() {
                    args.get(key_count).cloned().unwrap_or(Value::Null)
                } else {
                    cur
                })
            }
            "b64dec" => Ok(Value::String(
                String::from_utf8_lossy(&b64_decode(&value_to_string(&last))).to_string(),
            )),
            "sha1sum" => Ok(Value::String(sha1_hex(value_to_string(&last).as_bytes()))),
            "urlquery" => Ok(Value::String(value_to_string(&last))),
            "nospace" => Ok(Value::String(
                value_to_string(&last).replace(char::is_whitespace, ""),
            )),
            "initials" => Ok(Value::String(
                value_to_string(&last)
                    .split_whitespace()
                    .filter_map(|w| w.chars().next())
                    .collect(),
            )),
            "abbrev" => {
                let max = arg(0).as_u64().unwrap_or(0) as usize;
                let s = value_to_string(&last);
                Ok(Value::String(if s.len() > max && max > 3 {
                    format!("{}...", s.chars().take(max - 3).collect::<String>())
                } else {
                    s
                }))
            }
            "split" | "splitn" => {
                let sep = value_to_string(&arg(0));
                let text = value_to_string(&last);
                let parts: Vec<&str> = if head == "splitn" {
                    let n = arg(1).as_u64().unwrap_or(0) as usize;
                    if n == 0 {
                        Vec::new()
                    } else {
                        text.splitn(n, &sep).collect()
                    }
                } else {
                    text.split(&sep).collect()
                };
                let mut map = serde_json::Map::new();
                for (i, part) in parts.iter().enumerate() {
                    map.insert(format!("_{i}"), Value::String(part.to_string()));
                }
                Ok(Value::Object(map))
            }
            "regexSplit" | "mustRegexSplit" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                let n = eff_args.get(2).and_then(|v| v.as_i64()).unwrap_or(-1);
                Ok(Value::Array(
                    crate::util::cached_regex(&pattern)
                        .map(|r| {
                            let parts: Vec<&str> = if n > 0 {
                                r.splitn(&source, n as usize).collect()
                            } else {
                                r.split(&source).collect()
                            };
                            parts
                                .into_iter()
                                .map(|s| Value::String(s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default(),
                ))
            }
            "regexFind" | "mustRegexFind" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(last.clone()));
                Ok(Value::String(
                    crate::util::cached_regex(&pattern)
                        .ok()
                        .and_then(|r| r.find(&source).map(|m| m.as_str().to_string()))
                        .unwrap_or_default(),
                ))
            }
            "regexFindAll" | "mustRegexFindAll" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                let n = eff_args.get(2).and_then(|v| v.as_i64()).unwrap_or(-1);
                Ok(Value::Array(
                    crate::util::cached_regex(&pattern)
                        .map(|r| {
                            let mut found: Vec<Value> = r
                                .find_iter(&source)
                                .map(|m| Value::String(m.as_str().to_string()))
                                .collect();
                            if n >= 0 {
                                found.truncate(n as usize);
                            }
                            found
                        })
                        .unwrap_or_default(),
                ))
            }
            "snakecase" => Ok(Value::String(words_of(&value_to_string(&last)).join("_"))),
            "camelcase" => Ok(Value::String(
                words_of(&value_to_string(&last))
                    .iter()
                    .map(|w| {
                        let mut chars = w.chars();
                        match chars.next() {
                            Some(first) => {
                                first.to_uppercase().collect::<String>() + chars.as_str()
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(""),
            )),
            "kebabcase" => Ok(Value::String(words_of(&value_to_string(&last)).join("-"))),
            "swapcase" => Ok(Value::String(
                value_to_string(&last)
                    .chars()
                    .map(|c| {
                        if c.is_uppercase() {
                            c.to_lowercase().next().unwrap_or(c)
                        } else {
                            c.to_uppercase().next().unwrap_or(c)
                        }
                    })
                    .collect(),
            )),
            "untitle" => Ok(Value::String(value_to_string(&last).to_lowercase())),
            "repeat" => Ok(Value::String(
                value_to_string(&last).repeat(arg(0).as_u64().unwrap_or(0).min(1000) as usize),
            )),
            "substr" => {
                let start = arg(0).as_u64().unwrap_or(0) as usize;
                let end = arg(1).as_u64().unwrap_or(0) as usize;
                let s = value_to_string(&last);
                Ok(Value::String(
                    s.chars()
                        .skip(start)
                        .take(end.saturating_sub(start))
                        .collect(),
                ))
            }
            "concat" => {
                let mut out = Vec::new();
                for arg in &args {
                    if let Some(items) = arg.as_array() {
                        out.extend(items.clone());
                    }
                }
                if let Some(items) = piped.as_ref().and_then(|v| v.as_array()) {
                    out.extend(items.clone());
                }
                Ok(Value::Array(out))
            }
            "uniq" | "mustUniq" => {
                let mut out: Vec<Value> = Vec::new();
                for item in last.as_array().cloned().unwrap_or_default() {
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
                Ok(Value::Array(out))
            }
            "compact" | "mustCompact" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().filter(|v| truthy(v)).cloned().collect())
                    .unwrap_or_default(),
            )),
            "sortAlpha" => {
                let mut items: Vec<String> = last
                    .as_array()
                    .map(|a| a.iter().map(value_to_string).collect())
                    .unwrap_or_default();
                items.sort();
                Ok(Value::Array(items.into_iter().map(Value::String).collect()))
            }
            "without" | "mustWithout" => Ok(Value::Array(
                arg(0)
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|v| !args[1..].contains(v))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
            "rest" | "mustRest" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().skip(1).cloned().collect())
                    .unwrap_or_default(),
            )),
            "initial" | "mustInitial" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().take(a.len().saturating_sub(1)).cloned().collect())
                    .unwrap_or_default(),
            )),
            "reverse" | "mustReverse" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().rev().cloned().collect())
                    .unwrap_or_default(),
            )),
            "mustToPrettyJson" | "mustToRawJson" => Ok(Value::String(last.to_string())),
            "fromJson" | "mustFromJson" => {
                Ok(serde_json::from_str(&value_to_string(&last)).unwrap_or(json!({})))
            }
            "fromYamlArray" | "mustFromYamlArray" => {
                Ok(crate::yaml::from_str(&value_to_string(&last)).unwrap_or(json!([])))
            }
            "typeIs" | "typeIsLike" => Ok(Value::Bool({
                let want = value_to_string(&arg(0));
                let got = match &last {
                    Value::Object(_) => "map[string]interface {}",
                    Value::Array(_) => "[]interface {}",
                    Value::String(_) => "string",
                    Value::Bool(_) => "bool",
                    Value::Number(n) if n.is_i64() || n.is_u64() => "int64",
                    Value::Number(_) => "float64",
                    Value::Null => "<nil>",
                };
                want == got
                    || (head == "typeIsLike"
                        && (want.starts_with("map") && last.is_object()
                            || want.starts_with("[]") && last.is_array()))
                    || want == "map" && last.is_object()
                    || want == "slice" && last.is_array()
            })),
            "typeOf" => Ok(Value::String(
                match &last {
                    Value::Object(_) => "map[string]interface {}",
                    Value::Array(_) => "[]interface {}",
                    Value::String(_) => "string",
                    Value::Bool(_) => "bool",
                    Value::Number(n) if n.is_i64() || n.is_u64() => "int64",
                    Value::Number(_) => "float64",
                    Value::Null => "<nil>",
                }
                .into(),
            )),
            "prepend" | "mustPrepend" => {
                let (list, item) = if piped.is_some() {
                    (last.clone(), arg(0))
                } else {
                    (arg(0), arg(1))
                };
                let mut out = vec![item];
                out.extend(list.as_array().cloned().unwrap_or_default());
                Ok(Value::Array(out))
            }
            "slice" | "mustSlice" => {
                let list = eff_args.first().cloned().unwrap_or(Value::Null);
                let items = list.as_array().cloned().unwrap_or_default();
                let start = eff_args.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let end = eff_args
                    .get(2)
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize)
                    .unwrap_or(items.len());
                Ok(Value::Array(
                    items
                        .into_iter()
                        .skip(start)
                        .take(end.saturating_sub(start))
                        .collect(),
                ))
            }
            "chunk" | "mustChunk" => {
                let size = (arg(0).as_u64().unwrap_or(1) as usize).max(1);
                Ok(Value::Array(
                    last.as_array()
                        .map(|a| a.chunks(size).map(|c| Value::Array(c.to_vec())).collect())
                        .unwrap_or_default(),
                ))
            }
            "toStrings" => Ok(Value::Array(
                last.as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| Value::String(value_to_string(v)))
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
            "all" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().all(truthy))
                    .unwrap_or_else(|| truthy(&last)),
            )),
            "any" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().any(truthy))
                    .unwrap_or_else(|| truthy(&last)),
            )),
            "deepEqual" => Ok(Value::Bool(arg(0) == last)),
            "squote" => Ok(Value::String(format!(
                "'{}'",
                eff_args
                    .iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join("' '")
            ))),
            "plural" => Ok(Value::String(if arg(0).as_i64() == Some(1) {
                value_to_string(&arg(1))
            } else {
                value_to_string(&arg(2))
            })),
            "wrap" => {
                let width = (arg(0).as_u64().unwrap_or(80) as usize).max(1);
                let mut lines = Vec::new();
                let mut line = String::new();
                for word in value_to_string(&last).split_whitespace() {
                    if !line.is_empty() && line.len() + 1 + word.len() > width {
                        lines.push(std::mem::take(&mut line));
                    }
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(word);
                }
                if !line.is_empty() {
                    lines.push(line);
                }
                Ok(Value::String(lines.join("\n")))
            }
            "wrapWith" => {
                let width = (arg(0).as_u64().unwrap_or(80) as usize).max(1);
                let wrapped = value_to_string(&last)
                    .chars()
                    .collect::<Vec<_>>()
                    .chunks(width)
                    .map(|c| c.iter().collect::<String>())
                    .collect::<Vec<_>>()
                    .join(&value_to_string(&arg(1)));
                Ok(Value::String(wrapped))
            }
            "shuffle" => {
                let mut chars: Vec<char> = value_to_string(&last).chars().collect();
                let mut seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(1);
                for i in (1..chars.len()).rev() {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    chars.swap(i, (seed >> 33) as usize % (i + 1));
                }
                Ok(Value::String(chars.into_iter().collect()))
            }
            "mod" => {
                let divisor = arg(1).as_i64().unwrap_or(0);
                if divisor == 0 {
                    bail!("error: mod by zero");
                }
                Ok(json!(arg(0).as_i64().unwrap_or(0) % divisor))
            }
            "floor" => Ok(json!(last.as_f64().unwrap_or(0.0).floor())),
            "ceil" => Ok(json!(last.as_f64().unwrap_or(0.0).ceil())),
            "round" => {
                let places = arg(0).as_i64().unwrap_or(0);
                let factor = 10f64.powi(places as i32);
                Ok(json!(
                    (last.as_f64().unwrap_or(0.0) * factor).round() / factor
                ))
            }
            "atoi" => Ok(json!(value_to_string(&last).parse::<i64>().unwrap_or(0))),
            "fromJsonArray" | "mustFromJsonArray" => {
                Ok(serde_json::from_str(&value_to_string(&last)).unwrap_or(json!([])))
            }
            "b32enc" => Ok(Value::String(b32_encode(value_to_string(&last).as_bytes()))),
            "b32dec" => Ok(Value::String(
                String::from_utf8_lossy(&b32_decode(&value_to_string(&last))).to_string(),
            )),
            "md5sum" => Ok(Value::String(md5_hex(value_to_string(&last).as_bytes()))),
            "sha512sum" => {
                use sha2::Digest;
                Ok(Value::String(
                    sha2::Sha512::digest(value_to_string(&last).as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                ))
            }
            "adler32sum" => {
                let (mut a, mut b) = (1u32, 0u32);
                for byte in value_to_string(&last).bytes() {
                    a = (a + byte as u32) % 65521;
                    b = (b + a) % 65521;
                }
                Ok(Value::String(format!("{}", (b << 16) | a)))
            }
            "randAscii" => {
                let n = arg(0).as_u64().unwrap_or(0).min(1024) as usize;
                let mut bytes = vec![0u8; n];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                Ok(Value::String(
                    bytes.iter().map(|b| (b'!' + b % 94) as char).collect(),
                ))
            }
            "randBytes" => {
                let n = arg(0).as_u64().unwrap_or(0).min(1024) as usize;
                let mut bytes = vec![0u8; n];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                Ok(Value::String(b64_encode(&bytes)))
            }
            "semver" => {
                let (major, minor, patch) = parse_semver(&value_to_string(&last));
                Ok(json!({
                    "Major": major, "Minor": minor, "Patch": patch,
                    "Prerelease": "", "Metadata": "",
                    "Original": value_to_string(&last),
                }))
            }
            "base" | "osBase" => Ok(Value::String(
                value_to_string(&last)
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string(),
            )),
            "dir" | "osDir" => {
                let path = value_to_string(&last);
                Ok(Value::String(
                    match path.trim_end_matches('/').rsplit_once('/') {
                        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
                        Some(_) => "/".into(),
                        None => ".".into(),
                    },
                ))
            }
            "ext" | "osExt" => {
                let path = value_to_string(&last);
                let name = path.rsplit('/').next().unwrap_or("");
                Ok(Value::String(match name.rfind('.') {
                    Some(i) => name[i..].to_string(),
                    None => String::new(),
                }))
            }
            "clean" | "osClean" => {
                let path = value_to_string(&last);
                let absolute = path.starts_with('/');
                let mut parts: Vec<&str> = Vec::new();
                for part in path.split('/') {
                    match part {
                        "" | "." => {}
                        ".." => {
                            if parts.last().map(|p| *p != "..").unwrap_or(false) {
                                parts.pop();
                            } else if !absolute {
                                parts.push("..");
                            }
                        }
                        other => parts.push(other),
                    }
                }
                let joined = parts.join("/");
                Ok(Value::String(if absolute {
                    format!("/{joined}")
                } else if joined.is_empty() {
                    ".".into()
                } else {
                    joined
                }))
            }
            "isAbs" | "osIsAbs" => Ok(Value::Bool(value_to_string(&last).starts_with('/'))),
            "urlParse" => {
                let url = value_to_string(&last);
                let (scheme, rest) = url.split_once("://").unwrap_or(("", url.as_str()));
                let (host, path) = match rest.find('/') {
                    Some(i) => (&rest[..i], &rest[i..]),
                    None => (rest, ""),
                };
                let (path, query) = path.split_once('?').unwrap_or((path, ""));
                Ok(json!({
                    "scheme": scheme, "host": host, "hostname": host.split(':').next().unwrap_or(""),
                    "path": path, "query": query, "opaque": "", "fragment": "",
                }))
            }
            "urlJoin" => {
                let dict = last.clone();
                let get = |k: &str| {
                    dict.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let mut url = format!("{}://{}{}", get("scheme"), get("host"), get("path"));
                if !get("query").is_empty() {
                    url.push('?');
                    url.push_str(&get("query"));
                }
                Ok(Value::String(url))
            }
            "htpasswd" => bail!("error: htpasswd not supported"),
            "getHostByName" => Ok(Value::String(value_to_string(&last))),
            "date" => Ok(Value::String(format_go_date(
                &value_to_string(&arg(0)),
                &value_to_string(&last),
            ))),
            "dateInZone" => Ok(Value::String(format_go_date(
                &value_to_string(&arg(0)),
                &value_to_string(&eff_args.get(1).cloned().unwrap_or(last.clone())),
            ))),
            "htmlDate" => Ok(Value::String(format_go_date(
                "2006-01-02",
                &value_to_string(&last),
            ))),
            "htmlDateInZone" => Ok(Value::String(format_go_date(
                "2006-01-02",
                &value_to_string(&eff_args.first().cloned().unwrap_or(last.clone())),
            ))),
            "dateModify" | "mustDateModify" => {
                // Returns the (unmodified) date; offset arithmetic is a
                // documented gap, but the value stays a real date.
                Ok(eff_args.get(1).cloned().unwrap_or(last.clone()))
            }
            "toDate" | "mustToDate" => Ok(Value::String(value_to_string(&last))),
            "duration" | "durationSec" => {
                let secs = value_to_string(&last).parse::<i64>().unwrap_or(0);
                Ok(Value::String(format_duration(secs)))
            }
            "durationRound" => Ok(Value::String(value_to_string(&last))),
            "ago" | "unixEpoch" => Ok(json!(0)),
            "genPrivateKey" => Ok(Value::String(gen_private_key(&value_to_string(&arg(0)))?)),
            "genCA" => gen_self_signed(
                &value_to_string(&arg(0)),
                &Value::Null,
                &Value::Null,
                &arg(1),
                true,
                None,
            ),
            "genCAWithKey" => gen_self_signed(
                &value_to_string(&arg(0)),
                &Value::Null,
                &Value::Null,
                &arg(1),
                true,
                Some(&value_to_string(&arg(2))),
            ),
            "genSelfSignedCert" => gen_self_signed(
                &value_to_string(&arg(0)),
                &arg(1),
                &arg(2),
                &arg(3),
                false,
                None,
            ),
            "genSelfSignedCertWithKey" => gen_self_signed(
                &value_to_string(&arg(0)),
                &arg(1),
                &arg(2),
                &arg(3),
                false,
                Some(&value_to_string(&arg(4))),
            ),
            "genSignedCert" => gen_signed(
                &value_to_string(&arg(0)),
                &arg(1),
                &arg(2),
                &arg(3),
                &arg(4),
                None,
            ),
            "genSignedCertWithKey" => gen_signed(
                &value_to_string(&arg(0)),
                &arg(1),
                &arg(2),
                &arg(3),
                &arg(4),
                Some(&value_to_string(&arg(5))),
            ),
            "buildCustomCert" => {
                let cert =
                    String::from_utf8_lossy(&b64_decode(&value_to_string(&arg(0)))).to_string();
                let key =
                    String::from_utf8_lossy(&b64_decode(&value_to_string(&arg(1)))).to_string();
                if cert.is_empty() || key.is_empty() {
                    bail!("error: buildCustomCert requires base64-encoded cert and key PEM");
                }
                Ok(cert_dict(cert, key))
            }
            "derivePassword" => {
                bail!("error: function not supported")
            }
            "until" => Ok(Value::Array(
                (0..arg(0).as_i64().unwrap_or(0).clamp(0, 10000))
                    .map(|i| json!(i))
                    .collect(),
            )),
            "untilStep" => {
                let start = arg(0).as_i64().unwrap_or(0);
                let stop = arg(1).as_i64().unwrap_or(0);
                let step = arg(2).as_i64().unwrap_or(1).max(1);
                let mut out = Vec::new();
                let mut i = start;
                while i < stop && out.len() < 10000 {
                    out.push(json!(i));
                    i += step;
                }
                Ok(Value::Array(out))
            }
            "seq" => Ok(Value::String(
                (1..=arg(0).as_i64().unwrap_or(0).clamp(0, 1000))
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            )),
            "trimAll" => Ok(Value::String(
                value_to_string(&last)
                    .trim_matches(|c| value_to_string(&arg(0)).contains(c))
                    .to_string(),
            )),
            "len" => Ok(json!(match &last {
                Value::Array(a) => a.len(),
                Value::Object(o) => o.len(),
                Value::String(s) => s.len(),
                _ => 0,
            })),
            "eq" => Ok(Value::Bool(arg(0) == last)),
            "ne" => Ok(Value::Bool(arg(0) != last)),
            "not" => Ok(Value::Bool(!truthy(&last))),
            // Go: `and` returns its first empty argument (or the
            // last), `or` its first non-empty argument (or the
            // last); the piped value is the final argument.
            "and" => Ok(args
                .iter()
                .chain(piped.iter())
                .find(|a| !truthy(a))
                .cloned()
                .unwrap_or_else(|| last.clone())),
            "or" => Ok(args
                .iter()
                .chain(piped.iter())
                .find(|a| truthy(a))
                .cloned()
                .unwrap_or_else(|| last.clone())),
            "include" | "template" => {
                let name = value_to_string(&arg(0));
                let inner_ctx = if args.len() > 1 { arg(1) } else { ctx.clone() };
                let ctx_expr = parts.get(2).copied().unwrap_or(".");
                Ok(Value::String(
                    self.render_include(&name, &inner_ctx, ctx_expr, root)?,
                ))
            }
            ".Capabilities.APIVersions.Has" => {
                let want = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let found = root
                    .pointer("/Capabilities/APIVersions")
                    .and_then(|v| v.as_array())
                    .map(|versions| versions.iter().any(|v| v.as_str() == Some(want.as_str())))
                    .unwrap_or(false);
                Ok(Value::Bool(found))
            }
            ".Files.Get" | ".Files.GetBytes" => Ok(root
                .get("Files")
                .and_then(|f| f.get(value_to_string(&arg(0))))
                .cloned()
                .unwrap_or(Value::String(String::new()))),
            ".Files.Glob" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let mut map = serde_json::Map::new();
                if let Some(files) = root.get("Files").and_then(|f| f.as_object()) {
                    for (path, content) in files {
                        if glob_match_path(&pattern, path) {
                            map.insert(path.clone(), content.clone());
                        }
                    }
                }
                Ok(Value::Object(map))
            }
            ".Files.Lines" => {
                let path = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let content = root
                    .get("Files")
                    .and_then(|f| f.get(&path))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                Ok(Value::Array(
                    content
                        .lines()
                        .map(|l| Value::String(l.to_string()))
                        .collect(),
                ))
            }
            ".Files.AsSecrets" | ".Files.AsConfig" => {
                let mut map = serde_json::Map::new();
                if let Some(files) = last.as_object() {
                    for (path, content) in files {
                        let name = path.rsplit('/').next().unwrap_or(path);
                        let value = if head.ends_with("AsSecrets") {
                            b64_encode(value_to_string(content).as_bytes())
                        } else {
                            value_to_string(content)
                        };
                        map.insert(name.to_string(), Value::String(value));
                    }
                }
                Ok(Value::Object(map))
            }
            _ if head.starts_with('.') || head.starts_with('$') => Ok(lookup(head, ctx, root)),
            _ if parts.len() == 1 && piped.is_none() => {
                // Bare word that is not a literal/zero-arg function is an
                // unknown function in Go templates, not a string.
                if is_bare_literal(head) {
                    self.eval_atom(head, ctx, root)
                } else {
                    bail!("error: function \"{head}\" not defined")
                }
            }
            _ => bail!("error: function \"{head}\" not defined"),
        };
        // sprig set/unset/merge mutate the destination dict in Go.
        // Write the result back to the destination path ($d, $d.sub,
        // ., .Values, $.Values, get/index destinations) and every
        // alias of it, so $e := $d / include / range-item mutations
        // are visible through all names for the same storage.
        if matches!(
            head,
            "set" | "unset" | "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite"
        ) && let (Some(dest_text), Ok(value)) = (parts.get(1), &result)
            && let Some(dest) = resolve_alias_expr(dest_text)
        {
            match head {
                "set" | "unset" => {
                    if eff_args.len() >= 2 {
                        detach_child(&dest, &value_to_string(&eff_args[1]));
                    }
                }
                _ => {
                    // merge: replaced child keys detach their
                    // aliases (dest-wins merge keeps existing)
                    let dest_wins = !head.contains("Overwrite");
                    for source in eff_args.iter().skip(1) {
                        if let Some(obj) = source.as_object() {
                            for key in obj.keys() {
                                if dest_wins && eff_args[0].get(key).is_some() {
                                    continue;
                                }
                                detach_child(&dest, key);
                            }
                        }
                    }
                }
            }
            propagate_write(&dest, value);
        }
        result
    }

    fn eval_atom(&self, atom: &str, ctx: &Value, root: &Value) -> Result<Value> {
        let atom = atom.trim();
        if atom.starts_with('(') {
            // (expr), (expr).field, (pipeline | stage): eval handles
            // all three; bitnami fips uses `get (.fips) .tech` and
            // `(.global).defaultFips` as arguments.
            return self.eval(atom, ctx, root);
        }
        if atom.len() >= 2 && atom.starts_with('"') && atom.ends_with('"') {
            return Ok(Value::String(unescape_go_string(&atom[1..atom.len() - 1])));
        }
        if atom.len() >= 2 && atom.starts_with('`') && atom.ends_with('`') {
            return Ok(Value::String(atom[1..atom.len() - 1].to_string()));
        }
        if atom.starts_with('.') || atom.starts_with('$') {
            return Ok(lookup(atom, ctx, root));
        }
        if let Ok(n) = atom.parse::<i64>() {
            return Ok(json!(n));
        }
        if let Ok(f) = atom.parse::<f64>() {
            return Ok(json!(f));
        }
        match atom {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            "nil" => Ok(Value::Null),
            "dict" => Ok(json!({})),
            "list" | "tuple" => Ok(json!([])),
            _ => Ok(Value::String(atom.to_string())),
        }
    }
}

fn words_of(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur).to_lowercase());
            }
            continue;
        }
        let boundary = c.is_uppercase()
            && !cur.is_empty()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_ascii_digit()
                || (chars[i - 1].is_uppercase()
                    && chars.get(i + 1).map(|n| n.is_lowercase()).unwrap_or(false)));
        if boundary {
            words.push(std::mem::take(&mut cur).to_lowercase());
        }
        cur.push(*c);
    }
    if !cur.is_empty() {
        words.push(cur.to_lowercase());
    }
    words
}

fn format_duration(secs: i64) -> String {
    if secs == 0 {
        return "0s".into();
    }
    let sign = if secs < 0 { "-" } else { "" };
    let secs = secs.unsigned_abs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let mut out = sign.to_string();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if s > 0 || out.is_empty() || out == "-" {
        out.push_str(&format!("{s}s"));
    }
    out
}

fn format_go_date(layout: &str, date: &str) -> String {
    // date is RFC3339 (now) or YYYY-MM-DD[THH:MM:SS]
    let digits: Vec<i64> = date
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    let get = |i: usize, fallback: i64| digits.get(i).copied().unwrap_or(fallback);
    let (y, mo, d) = (get(0, 2026), get(1, 1), get(2, 1));
    let (hh, mi, ss) = (get(3, 0), get(4, 0), get(5, 0));
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    // days since epoch -> weekday (1970-01-01 was Thursday)
    let days = {
        let (yy, mm) = if mo <= 2 { (y - 1, mo + 12) } else { (y, mo) };
        365 * yy + yy / 4 - yy / 100 + yy / 400 + (153 * (mm - 3) + 2) / 5 + d - 719469
    };
    let weekday = DAYS[((days % 7 + 7 + 4) % 7) as usize];
    let month = MONTHS[(mo.clamp(1, 12) - 1) as usize];
    let hour12 = match hh % 12 {
        0 => 12,
        h => h,
    };
    let tokens: [(&str, String); 16] = [
        ("January", month.into()),
        ("Monday", weekday.into()),
        ("2006", format!("{y:04}")),
        ("Jan", month[..3].into()),
        ("Mon", weekday[..3].into()),
        ("MST", "UTC".into()),
        ("06", format!("{:02}", y % 100)),
        ("01", format!("{mo:02}")),
        ("02", format!("{d:02}")),
        ("15", format!("{hh:02}")),
        ("03", format!("{hour12:02}")),
        ("04", format!("{mi:02}")),
        ("05", format!("{ss:02}")),
        ("PM", if hh < 12 { "AM".into() } else { "PM".into() }),
        ("pm", if hh < 12 { "am".into() } else { "pm".into() }),
        ("_2", format!("{d:2}")),
    ];
    let mut out = String::new();
    let mut rest = layout;
    while !rest.is_empty() {
        if let Some((token, value)) = tokens.iter().find(|(token, _)| rest.starts_with(token)) {
            out.push_str(value);
            rest = &rest[token.len()..];
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn is_bare_literal(atom: &str) -> bool {
    matches!(atom, "true" | "false" | "nil" | "dict" | "list" | "tuple")
        || atom.parse::<i64>().is_ok()
        || atom.parse::<f64>().is_ok()
        || (atom.len() >= 2
            && ((atom.starts_with('"') && atom.ends_with('"'))
                || (atom.starts_with('`') && atom.ends_with('`'))))
}

fn unescape_go_string(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('a') => out.push('\u{7}'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('v') => out.push('\u{b}'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn glob_match_path(pattern: &str, path: &str) -> bool {
    // * matches within a segment, ** across segments, ? one char.
    fn inner(pat: &[u8], text: &[u8]) -> bool {
        if pat.is_empty() {
            return text.is_empty();
        }
        if pat.starts_with(b"**") {
            let rest = if pat.len() > 2 && pat[2] == b'/' {
                &pat[3..]
            } else {
                &pat[2..]
            };
            return (0..=text.len()).any(|i| inner(rest, &text[i..]));
        }
        if pat[0] == b'*' {
            return (0..=text.len())
                .take_while(|&i| i == 0 || text[i - 1] != b'/')
                .any(|i| inner(&pat[1..], &text[i..]));
        }
        if text.is_empty() {
            return false;
        }
        if pat[0] == b'?' || pat[0] == text[0] {
            return inner(&pat[1..], &text[1..]);
        }
        false
    }
    inner(pattern.as_bytes(), path.as_bytes())
}

fn split_pipeline(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut depth = 0i32;
    let mut start = 0;
    let mut prev_backslash = false;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string => in_raw = !in_raw,
            '"' if !in_raw && !prev_backslash => in_string = !in_string,
            '(' if !in_string && !in_raw => depth += 1,
            ')' if !in_string && !in_raw => depth -= 1,
            '|' if !in_string && !in_raw && depth == 0 => {
                out.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        prev_backslash = c == '\\' && !prev_backslash;
    }
    out.push(&expr[start..]);
    out
}

/// Split a template call into whitespace-separated atoms at paren
/// depth 0. Zero-copy slices of `expr` (was Vec<String> per eval).
fn split_args(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut depth = 0i32;
    let mut prev_backslash = false;
    let mut start: Option<usize> = None;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string => in_raw = !in_raw,
            '"' if !in_raw && !prev_backslash => in_string = !in_string,
            '(' if !in_string && !in_raw => depth += 1,
            ')' if !in_string && !in_raw => depth -= 1,
            ' ' | '\t' | '\n' | '\r' if !in_string && !in_raw && depth == 0 => {
                if let Some(s) = start.take() {
                    out.push(&expr[s..i]);
                }
                prev_backslash = false;
                continue;
            }
            _ => {}
        }
        if start.is_none() {
            start = Some(i);
        }
        prev_backslash = c == '\\' && !prev_backslash;
    }
    if let Some(s) = start {
        out.push(&expr[s..]);
    }
    out
}

fn lookup(path: &str, ctx: &Value, root: &Value) -> Value {
    // Fast paths traverse by reference and clone only the leaf.
    // (Previously every .Values access deep-cloned the whole root.)
    if let Some(rest) = path.strip_prefix("$.") {
        if let Some(value) = read_root_fields(rest) {
            return value;
        }
    } else if path == "$" {
        if let Some(value) = read_root_fields("") {
            return value;
        }
        return root.clone();
    } else if path == "." || path.starts_with('.') {
        // Dot may have been mutated through an alias since the ctx
        // snapshot was taken; read current storage when we know it.
        match ctx_path().as_deref() {
            Some("$") => {
                if let Some(value) = read_root_fields(path.trim_start_matches('.')) {
                    return value;
                }
            }
            Some(abs) => {
                let full = if path == "." {
                    abs.to_string()
                } else {
                    format!("{abs}{path}")
                };
                if let Some(value) = read_path(&full) {
                    return value;
                }
            }
            None => {}
        }
        if path == "." {
            return ctx.clone();
        }
        let mut cur = ctx;
        for part in path
            .trim_start_matches('.')
            .split('.')
            .filter(|p| !p.is_empty())
        {
            match cur.get(part) {
                Some(value) => cur = value,
                None => return Value::Null,
            }
        }
        return cur.clone();
    }
    if path.starts_with('$') {
        let (var, rest) = match path.split_once('.') {
            Some((var, rest)) => (var, rest),
            None => (path, ""),
        };
        return VARS.with(|v| {
            let vars = v.borrow();
            let Some(mut cur) = vars.get(var) else {
                return Value::Null;
            };
            for part in rest.split('.').filter(|p| !p.is_empty()) {
                match cur.get(part) {
                    Some(value) => cur = value,
                    None => return Value::Null,
                }
            }
            cur.clone()
        });
    }
    Value::Null
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn re2_to_rust(pat: &str) -> String {
    // RE2 allows unescaped '-' after class escapes like [\w-\.]; Rust rejects.
    pat.replace(r"\w-", r"\w\-")
        .replace(r"\d-", r"\d\-")
        .replace(r"\s-", r"\s\-")
}
pub fn value_to_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn printf(format: &str, args: &[Value]) -> String {
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    let mut idx = 0;
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('%') => out.push('%'),
                Some(_) => {
                    if let Some(arg) = args.get(idx) {
                        out.push_str(&value_to_string(arg));
                    }
                    idx += 1;
                }
                None => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn b64_encode(data: &[u8]) -> String {
    crate::util::base64_encode(data)
}

pub fn b64_decode(text: &str) -> Vec<u8> {
    crate::util::base64_decode_lenient(text)
}

fn b32_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = match chunk.len() {
            1 => 2,
            2 => 4,
            3 => 5,
            4 => 7,
            _ => 8,
        };
        for i in 0..8 {
            if i < chars {
                out.push(TABLE[((n >> (35 - 5 * i)) & 31) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn b32_decode(text: &str) -> Vec<u8> {
    let mut bits = 0u64;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            b'=' => break,
            _ => continue,
        };
        bits = (bits << 5) | value as u64;
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// helm-oxide CLI entry point.
pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run_helm(args).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(template: &str) -> Result<String> {
        render_with_defines(template, &[])
    }

    fn render_with_defines(template: &str, defines: &[(&str, &str)]) -> Result<String> {
        let mut map = BTreeMap::new();
        for (name, body) in defines {
            let tokens = tokenize(body);
            let mut pos = 0;
            map.insert(name.to_string(), Rc::new(parse_nodes(&tokens, &mut pos).0));
        }
        let renderer = Renderer {
            defines: std::cell::RefCell::new(map),
            parsed_files: BTreeMap::new(),
            ast_cache: Default::default(),
            root_override: Default::default(),
        };
        renderer.render(
            template,
            &json!({"Values": {
                "d": {"a": 1},
                "emptyMap": {},
                "items": [{"name": "a"}, {"name": "b"}],
            }}),
        )
    }

    #[test]
    fn dict_aliasing_var_include_and_range() {
        // $e := $d shares storage
        assert_eq!(
            render(r#"{{- $d := dict }}{{- $e := $d }}{{- $_ := set $e "b" 2 }}{{$d.b}}"#).unwrap(),
            "2"
        );
        // nested alias both directions, transitive chain
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := $d }}{{- $f := $e.sub }}{{- $_ := set $f "b" 1 }}{{$d.sub.b}}"#
            )
            .unwrap(),
            "1"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := get $d "sub" }}{{- $_ := set $d.sub "b" 2 }}{{$e.b}}"#
            )
            .unwrap(),
            "2"
        );
        // containment: dict holding $d
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $o := dict "inner" $d }}{{- $_ := set $o.inner "b" 3 }}{{$d.b}}"#
            )
            .unwrap(),
            "3"
        );
        // include argument mutated via dot (incl. nested include)
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "mutate" $d }}{{$d.k}}"#,
                &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "outer" $d }}{{$d.k}}"#,
                &[
                    ("outer", r#"{{- include "mutate" . }}"#),
                    ("mutate", r#"{{- $_ := set . "k" "v" }}"#),
                ],
            )
            .unwrap(),
            "v"
        );
        // include of .Values subdict and dict literal containing $d
        assert_eq!(
            render_with_defines(
                r#"{{- include "mutate" .Values.d }}{{ .Values.d.k }}"#,
                &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "mutateInner" (dict "inner" $d) }}{{$d.k}}"#,
                &[("mutateInner", r#"{{- $_ := set .inner "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        // define-local shadowing does not leak into the caller
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict "k" "outer" }}{{- include "shadow" $d }}{{$d.k}}"#,
                &[(
                    "shadow",
                    r#"{{- $d := dict }}{{- $_ := set $d "k" "inner" }}"#,
                )],
            )
            .unwrap(),
            "outer"
        );
        // range item and range dot share storage with the list
        assert_eq!(
            render(
                r#"{{- $list := list (dict) (dict) }}{{- range $i, $item := $list }}{{- $_ := set $item "seen" true }}{{- end }}{{(index $list 1).seen}}"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            render(
                r#"{{- $list := list (dict) }}{{- range $list }}{{- $_ := set . "seen" true }}{{- end }}{{(index $list 0).seen}}"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            render(
                r#"{{- range $i, $item := .Values.items }}{{- $_ := set $item "seen" true }}{{- end }}{{(index .Values.items 0).seen}}"#
            )
            .unwrap(),
            "true"
        );
        // with dot / with variable
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 }}{{- with $d }}{{- $_ := set . "b" 2 }}{{ end }}{{$d.b}}"#
            )
            .unwrap(),
            "2"
        );
        // merge/unset through an alias
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 }}{{- $e := $d }}{{- $_ := mergeOverwrite $e (dict "b" 2) }}{{$d.b}}"#
            )
            .unwrap(),
            "2"
        );
        // deepCopy and reassignment break aliasing; replacing a
        // parent key detaches the old child alias
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $e := deepCopy $d }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $e := $d }}{{- $e = dict }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := $d.sub }}{{- $_ := set $d "sub" (dict "x" 1) }}{{- $_ := set $e "b" 2 }}{{$d.sub.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        // .Values mutation visible later in the same template
        assert_eq!(
            render(r#"{{- $_ := set .Values.d "z" 9 }}{{ .Values.d.z }}"#).unwrap(),
            "9"
        );
    }

    #[test]
    fn set_mutates_nested_and_parenthesized_destinations() {
        assert_eq!(
            render(r#"{{- $d := dict "sub" (dict) -}}{{- $_ := set $d.sub "b" 2 -}}{{$d.sub.b}}"#)
                .unwrap(),
            "2"
        );
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $_ := set ($d) "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }

    #[test]
    fn piped_value_and_source_forms_mutate() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $_ := 2 | set $d "b" -}}{{$d.b}}"#).unwrap(),
            "2"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 -}}{{- $s := dict "b" 2 -}}{{- $_ := $s | mergeOverwrite $d -}}{{$d.a}}-{{$d.b}}"#
            )
            .unwrap(),
            "1-2"
        );
        assert_eq!(
            render(r#"{{- $d := dict "b" 2 -}}{{- $_ := "b" | unset $d -}}{{$d.b}}"#).unwrap(),
            ""
        );
    }

    #[test]
    fn malformed_set_unset_merge_error_instead_of_silent_null() {
        assert!(render(r#"{{- $d := dict -}}{{- $_ := set $d -}}"#).is_err());
        assert!(render(r#"{{- $s := "x" -}}{{- $_ := set $s "b" 2 -}}"#).is_err());
        assert!(render(r#"{{- $d := dict -}}{{- $_ := unset $d -}}"#).is_err());
        assert!(render(r#"{{- $_ := mergeOverwrite "x" (dict) -}}"#).is_err());
    }

    #[test]
    fn issue19_template_regressions() {
        assert_eq!(
            render(r#"{{- list "x" "y" "x" | mustUniq | join "," }}"#).unwrap(),
            "x,y"
        );
        assert!(render(r#"{{- list "x" | nosuchfn }}"#).is_err());
        assert_eq!(
            render(r#"{{ .Values.emptyMap | default dict | kindOf }}"#).unwrap(),
            "map"
        );
        assert_eq!(render(r#"{{ coalesce nil "" "ok" }}"#).unwrap(), "ok");
        assert_eq!(
            render(r#"{{ if nil }}yes{{ else }}no{{ end }}"#).unwrap(),
            "no"
        );
        assert_eq!(
            render(r#"{{ lookup "v1" "ConfigMap" "default" "x" | toJson }}"#).unwrap(),
            "{}"
        );
        assert_eq!(render(r#"{{ "a\nb" | quote }}"#).unwrap(), r#""a\nb""#);
        assert_eq!(
            render(r#"{{ fromJson "{\"k\":[1,2]}" | toJson }}"#).unwrap(),
            r#"{"k":[1,2]}"#
        );
        assert_eq!(
            render(r#"{{ regexReplaceAll "[0-9]+" "a1b22c" "X" }}"#).unwrap(),
            "aXbXc"
        );
        assert_eq!(
            render(r#"{{ regexSplit "[,;]" "a,b;c" -1 | join "|" }}"#).unwrap(),
            "a|b|c"
        );
        assert_eq!(render(r#"{{ snakecase "fooBar" }}"#).unwrap(), "foo_bar");
        assert_eq!(render(r#"{{ camelcase "foo_bar" }}"#).unwrap(), "FooBar");
        assert_eq!(render(r#"{{ duration "90" }}"#).unwrap(), "1m30s");
        assert_eq!(render(r#"{{ (splitn "-" 2 "a-b-c")._1 }}"#).unwrap(), "b-c");
        assert_eq!(
            render(r#"{{ range $i := 3 }}{{ $i }}{{ end }}"#).unwrap(),
            "012"
        );
        assert_eq!(
            render(r#"{{ range $i := 5 }}{{ if eq $i 2 }}{{ break }}{{ end }}{{ $i }}{{ end }}"#)
                .unwrap(),
            "01"
        );
    }

    #[test]
    fn oci_url_validation() {
        assert!(oci_validate_url("https://registry.example.com/v2/", false).is_ok());
        assert!(oci_validate_url("http://registry.example.com/v2/", false).is_err());
        assert!(oci_validate_url("file:///etc/passwd", false).is_err());
        assert!(oci_validate_url("https://169.254.169.254/latest/", false).is_err());
        assert!(oci_validate_url("http://localhost:5000/v2/", true).is_ok());
        // #70 SSRF bypass shapes.
        for bad in [
            "https://[::1]/v2/",
            "https://[::1]:5000/v2/",
            "https://LOCALHOST/v2/",
            "https://Metadata.Google.Internal/v2/",
            "https://x@169.254.169.254/v2/",
            "https://127.0.0.1#x",
            "https://localhost./v2/",
            "https://0.0.0.0/v2/",
            "https://127.0.0.2/v2/",
            "https://169.254.170.2/v2/",
            "https://[fd00:ec2::254]/v2/",
            "https://[::ffff:127.0.0.1]/v2/",
            "https://[fe80::1]/v2/",
            "https://%31%32%37.0.0.1/v2/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        }
        assert!(oci_validate_url("https://auth.docker.io/token", false).is_ok());
        // #80 non-dotted-decimal IPv4 (inet_aton) bypasses.
        for bad in [
            "https://2130706433/v2/",
            "https://0x7f000001/v2/",
            "https://0177.0.0.1/v2/",
            "https://127.1/v2/",
            "https://0/v2/",
            "https://0xa9fea9fe/latest/",
            "https://2852039166/latest/",
            "https://169.254.43518/latest/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
            assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
        }
        // #80 plain_http still blocks IMDS/link-local/metadata, but
        // allows a local registry.
        for bad in [
            "http://169.254.169.254/latest/",
            "http://169.254.170.2/",
            "http://[fd00:ec2::254]/",
            "http://[fe80::1]/",
            "http://metadata.google.internal/",
        ] {
            assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
        }
        assert!(oci_validate_url("http://127.0.0.1:5000/v2/", true).is_ok());
        assert!(oci_validate_url("https://8.8.8.8/v2/", false).is_ok());
        // #70 realm trust.
        assert!(oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io/token"
        ));
        assert!(oci_realm_trusted("ghcr.io", "https://ghcr.io/token"));
        assert!(!oci_realm_trusted(
            "ghcr.io",
            "https://evil.example.com/token"
        ));
        assert!(!oci_realm_trusted(
            "registry.foo.co.uk",
            "https://auth.evil.co.uk/token"
        ));
        assert!(!oci_realm_trusted(
            "10.0.0.1:5000",
            "https://10.0.0.2/token"
        ));
        // #80 multi-tenant suffixes: sibling tenant is not trusted,
        // exact host is.
        for (registry, realm) in [
            ("myreg.azurecr.io", "https://evil.azurecr.io/token"),
            (
                "1234.dkr.ecr.us-east-1.amazonaws.com",
                "https://evil.amazonaws.com/token",
            ),
            ("us-docker.pkg.dev", "https://evil.pkg.dev/token"),
            ("gcr.io", "https://evil.gcr.io/token"),
            ("iad.ocir.io", "https://evil.ocir.io/token"),
        ] {
            assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
        }
        assert!(oci_realm_trusted(
            "myreg.azurecr.io",
            "https://myreg.azurecr.io/token"
        ));
        // #80 challenge fields match only at parameter boundaries.
        assert_eq!(
            oci_challenge_field(
                "Bearer xrealm=\"https://evil.example.com\", realm=\"https://auth.example.com\"",
                "realm"
            )
            .as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(
            oci_challenge_field("Bearer realm = \"https://a.example.com\"", "realm").as_deref(),
            Some("https://a.example.com")
        );
    }

    #[test]
    fn oci_ref_parsing() {
        let r = parse_oci_ref("oci://registry-1.docker.io/bitnamicharts/redis:20.0.0").unwrap();
        assert_eq!(r.host, "registry-1.docker.io");
        assert_eq!(r.repository, "bitnamicharts/redis");
        assert_eq!(r.reference.as_deref(), Some("20.0.0"));
        let r = parse_oci_ref("oci://localhost:5000/charts/web").unwrap();
        assert_eq!(r.host, "localhost:5000");
        assert_eq!(r.repository, "charts/web");
        assert_eq!(r.reference, None);
        let r = parse_oci_ref("oci://ghcr.io/foo/bar@sha256:abc123").unwrap();
        assert_eq!(r.reference.as_deref(), Some("sha256:abc123"));
        assert!(parse_oci_ref("oci://ghcr.io/Foo/Bar").is_err());
        assert!(parse_oci_ref("oci://ghcr.io").is_err());
    }

    #[test]
    fn issue48_comments_parens_and_keyword_dot() {
        // Comment containing a whole action must be stripped whole,
        // including its trim markers.
        assert_eq!(
            render("a  \n{{- /* note {{- if }} still comment */ -}}  \nb").unwrap(),
            "ab"
        );
        assert_eq!(render("a\n{{/* note {{- if }} */}}\nb").unwrap(), "a\n\nb");
        assert_eq!(render("a{{/* {{ .Values.d }} */}}b").unwrap(), "ab");
        assert_eq!(render("a {{- /* x */}}b").unwrap(), "ab");
        // Parenthesized pipeline head: stages after `)` must run.
        let out = render(r#"{{ (randAlphaNum 8)|b64enc|quote }}"#).unwrap();
        assert_eq!(out.len(), 14, "{out}"); // quoted 12-char b64 of 8 bytes
        assert!(out.starts_with('"') && out.ends_with('"'), "{out}");
        assert_eq!(
            render(r#"{{ (tpl .Values.missing .) | default "fallback" }}"#).unwrap(),
            "fallback"
        );
        assert_eq!(render(r#"{{ ("hi") | upper }}"#).unwrap(), "HI");
        // Parenthesized include piped to nindent (bitnami affinities:
        // matchLabels rendered null before this).
        assert_eq!(
            render_with_defines(
                r#"matchLabels: {{- (include "labels" (dict "context" .)) | nindent 2 }}"#,
                &[("labels", "app: web")],
            )
            .unwrap(),
            "matchLabels:\n  app: web"
        );
        // Keyword directly followed by a field: no space required.
        assert_eq!(
            render(r#"{{- with.Values.d }}{{ .a }}{{- end }}"#).unwrap(),
            "1"
        );
        assert_eq!(
            render(r#"{{- if.Values.d }}yes{{- else }}no{{- end }}"#).unwrap(),
            "yes"
        );
        assert_eq!(
            render(r#"{{- range.Values.items }}{{ .name }}{{- end }}"#).unwrap(),
            "ab"
        );
        assert_eq!(render(r#"{{ (dict "a" "x").a | upper }}"#).unwrap(), "X");
        assert_eq!(
            render(r#"{{- if.Values.missing }}a{{- else if.Values.d }}b{{- else }}c{{- end }}"#)
                .unwrap(),
            "b"
        );
        assert_eq!(
            render(r#"{{- block "greeting" . }}hello{{- end }}"#).unwrap(),
            "hello"
        );
    }

    #[test]
    fn issue72_range_print_condition_and_doc_separator() {
        // Single-variable range binds the value, not index/key.
        assert_eq!(
            render(r#"{{- range $v := .Values.items }}{{ $v.name }}{{ end }}"#).unwrap(),
            "ab"
        );
        assert_eq!(
            render(r#"{{- range $v := list "x" "y" }}{{ $v }}{{ end }}"#).unwrap(),
            "xy"
        );
        assert_eq!(
            render(r#"{{- range $v := dict "k1" "v1" "k2" "v2" }}{{ $v }}{{ end }}"#).unwrap(),
            "v1v2"
        );
        // Two-variable range still binds key then value.
        assert_eq!(
            render(r#"{{- range $i, $v := list "x" "y" }}{{ $i }}={{ $v }};{{ end }}"#).unwrap(),
            "0=x;1=y;"
        );
        // Piped print/println/cat/printf take the pipe as last arg.
        assert_eq!(
            render(r#"{{ "hello" | print | quote }}"#).unwrap(),
            "\"hello\""
        );
        assert_eq!(render(r#"{{ print "a" "b" }}"#).unwrap(), "ab");
        assert_eq!(render(r#"{{ "b" | print "a" }}"#).unwrap(), "ab");
        assert_eq!(render(r#"{{ "b" | cat "a" }}"#).unwrap(), "a b");
        assert_eq!(render(r#"{{ "x" | printf "%s-%s" "y" }}"#).unwrap(), "y-x");
        // ---# glued separator is split.
        assert_eq!(
            fix_doc_separators("---# Source: x\nkind: ConfigMap\n"),
            "---\n# Source: x\nkind: ConfigMap\n"
        );
        assert_eq!(fix_doc_separators("kind: Pod\n"), "kind: Pod\n");

        // Disabled subchart: comma condition with a nonexistent first
        // path, _helpers.tpl collision, deployment.yaml collision.
        let root = std::env::temp_dir().join(format!("kube-oxide-issue72-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, content: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "Chart.yaml",
            "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: sub\n    version: 1.0.0\n    condition: nonexistent.flag,sub.enabled\n",
        );
        write("values.yaml", "sub:\n  enabled: false\n");
        write(
            "templates/_helpers.tpl",
            "{{- define \"who\" -}}parent{{- end -}}",
        );
        write(
            "templates/deployment.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {{ include \"who\" . }}\n---\n{{- /* note */ -}}\n# Source: x\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm\n",
        );
        write(
            "charts/sub/Chart.yaml",
            "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
        );
        write("charts/sub/values.yaml", "enabled: true\n");
        write(
            "charts/sub/templates/_helpers.tpl",
            "{{- define \"who\" -}}sub{{- end -}}",
        );
        write(
            "charts/sub/templates/deployment.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: sub-deployment\n",
        );
        write(
            "charts/sub/templates/service.yaml",
            "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-service\n",
        );
        let chart = load_chart(&root).unwrap();
        assert!(dependency_disabled(
            &chart,
            "sub",
            &json!({"sub": {"enabled": false}})
        ));
        assert!(!dependency_disabled(
            &chart,
            "sub",
            &json!({"sub": {"enabled": true}})
        ));
        let rendered = render_chart(
            &chart,
            "rel",
            "ns",
            &json!({"sub": {"enabled": false}}),
            1,
            false,
        )
        .unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: parent"), "{all}");
        assert!(!all.contains("sub-deployment"), "{all}");
        assert!(!all.contains("sub-service"), "{all}");
        assert!(all.contains("---\n# Source: x"), "{all}");
        assert!(!all.contains("---#"), "{all}");
        // Enabled: subchart renders, parent file still wins bare path.
        let rendered = render_chart(
            &chart,
            "rel",
            "ns",
            &json!({"sub": {"enabled": true}}),
            1,
            false,
        )
        .unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: parent"), "{all}");
        assert!(all.contains("sub-deployment"), "{all}");
        assert!(all.contains("sub-service"), "{all}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn issue48_cert_generation() {
        let out = render(
            r#"{{- $ca := genCA "my-ca" 365 -}}
{{- $leaf := genSignedCert "web" (list "127.0.0.1") (list "web.local") 365 $ca -}}
{{- $self := genSelfSignedCert "solo" (list) (list "solo.local") 30 -}}
ca-cert:{{ $ca.Cert | trunc 27 }}
ca-key:{{ $ca.Key | trunc 31 }}
leaf-cert:{{ $leaf.Cert | trunc 27 }}
leaf-key:{{ $leaf.Key | trunc 31 }}
self-cert:{{ $self.Cert | trunc 27 }}
ecdsa:{{ genPrivateKey "ecdsa" | trunc 31 }}
ed25519:{{ genPrivateKey "ed25519" | trunc 31 }}"#,
        )
        .unwrap();
        assert!(out.contains("ca-cert:-----BEGIN CERTIFICATE-----"), "{out}");
        assert!(out.contains("ca-key:-----BEGIN PRIVATE KEY-----"), "{out}");
        assert!(
            out.contains("leaf-cert:-----BEGIN CERTIFICATE-----"),
            "{out}"
        );
        assert!(
            out.contains("leaf-key:-----BEGIN PRIVATE KEY-----"),
            "{out}"
        );
        assert!(
            out.contains("self-cert:-----BEGIN CERTIFICATE-----"),
            "{out}"
        );
        assert!(out.contains("ecdsa:-----BEGIN PRIVATE KEY-----"), "{out}");
        assert!(out.contains("ed25519:-----BEGIN PRIVATE KEY-----"), "{out}");
        // Ring cannot generate RSA/DSA keys: clear error, not a
        // silently wrong key type. (FIPS/aws-lc builds do RSA.)
        #[cfg(not(feature = "fips"))]
        assert!(render(r#"{{ genPrivateKey "rsa" }}"#).is_err());
        assert!(render(r#"{{ genPrivateKey "dsa" }}"#).is_err());
        assert!(render(r#"{{ genCA "ca" 0 }}"#).is_err());
        // buildCustomCert round-trips base64 PEM like sprig.
        assert_eq!(
            render(r#"{{- $c := buildCustomCert "Y2VydA==" "a2V5" -}}{{ $c.Cert }}/{{ $c.Key }}"#)
                .unwrap(),
            "cert/key"
        );
    }

    #[test]
    fn chart_metadata_annotations_for_bitnami_fips() {
        // common.fips.enabled: eq "true" .Chart.Annotations.fips.
        // Missing Annotations dropped OPENSSL_FIPS from bitnami
        // deployments.
        let chart = Chart {
            name: "scratchapp".into(),
            version: "1.2.3".into(),
            app_version: "4.5.6".into(),
            chart_yaml: "apiVersion: v2\nname: scratchapp\nversion: 1.2.3\n\
                         annotations:\n  fips: \"true\"\n  category: Database\n"
                .into(),
            templates: vec![(
                "templates/cm.yaml".into(),
                "{{ .Chart.Annotations.fips }} {{ .Chart.Annotations.category }} \
                 {{ .Chart.ApiVersion }} {{ .Chart.Name }}"
                    .into(),
            )],
            dir: PathBuf::from("/tmp/nonexistent-chart-issue48"),
            ..Default::default()
        };
        let rendered = render_chart(&chart, "rel", "ns", &json!({}), 1, false).unwrap();
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].1, "true Database v2 scratchapp");
    }

    #[test]
    fn variable_reassignment() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $d = set $d "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }
}
