// Helm-compatible chart rendering and release management.
// Releases stored as Secrets labeled owner=helm, like Helm v3,
// payload base64(gzip(base64(json))) compatible with `helm list`
// readers (including this crate's TUI helm view).

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Chart {
    pub name: String,
    pub version: String,
    pub app_version: String,
    pub description: String,
    pub values: Value,
    pub templates: Vec<(String, String)>, // path, content
    pub crds: Vec<String>,
    files: Vec<(String, String)>,
    pub dir: PathBuf,
}

pub fn load_chart(path: &Path) -> Result<Chart> {
    if path.extension().map(|e| e == "tgz").unwrap_or(false)
        || path.to_string_lossy().ends_with(".tar.gz")
    {
        let tmp = std::env::temp_dir().join(format!(
            "helm-chart-{}-{}",
            std::process::id(),
            path.file_stem().unwrap_or_default().to_string_lossy()
        ));
        std::fs::create_dir_all(&tmp)?;
        let file = std::fs::File::open(path)?;
        let gz = flate2::read::GzDecoder::new(file);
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
            return load_chart(root);
        }
        bail!("error: no chart found in archive");
    }
    let chart_yaml = path.join("Chart.yaml");
    let text = std::fs::read_to_string(&chart_yaml)
        .map_err(|e| anyhow::anyhow!("error: loading chart {}: {e}", path.display()))?;
    let meta: Value = serde_yaml_ng::from_str(&text)?;
    let get = |k: &str| {
        meta.get(k)
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    let values = match std::fs::read_to_string(path.join("values.yaml")) {
        Ok(text) => serde_yaml_ng::from_str(&text).unwrap_or(json!({})),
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
    collect_files(path, path, &mut files);
    files.retain(|(rel, _)| !rel.starts_with("templates/") && !rel.starts_with("charts/"));
    Ok(Chart {
        name: get("name"),
        version: get("version"),
        app_version: get("appVersion"),
        description: get("description"),
        values,
        templates,
        crds,
        files,
        dir: path.to_path_buf(),
    })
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
    let parsed: Value = serde_yaml_ng::from_str(raw).unwrap_or(Value::String(raw.into()));
    set_value_parsed(values, path, parsed);
}

pub fn set_value_parsed(values: &mut Value, path: &str, parsed: Value) {
    let parts: Vec<&str> = path.split('.').collect();
    let mut cur = values;
    for part in &parts[..parts.len().saturating_sub(1)] {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur
            .as_object_mut()
            .unwrap()
            .entry(part.to_string())
            .or_insert(json!({}));
    }
    if let Some(last) = parts.last() {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur.as_object_mut()
            .unwrap()
            .insert(last.to_string(), parsed);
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
                if i == 0 || bytes[i - 1] != b'\\' {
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
        let after = after.trim_start_matches('-');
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

fn parse_else(
    tokens: &[(bool, String, bool, bool)],
    pos: &mut usize,
    terminator: Option<String>,
) -> Vec<Node> {
    match terminator.as_deref() {
        Some(term) if term.starts_with("else if") => {
            let cond = term["else if".len()..].trim().to_string();
            let (then, term2) = parse_nodes(tokens, pos);
            let els = parse_else(tokens, pos, term2);
            vec![Node::If { cond, then, els }]
        }
        Some(term) if term.starts_with("else") => {
            let (els, _) = parse_nodes(tokens, pos);
            els
        }
        _ => Vec::new(),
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
        let first = content.split_whitespace().next().unwrap_or("");
        match first {
            "end" | "else" => {
                *pos += 1;
                return (nodes, Some(content.clone()));
            }
            "if" | "range" | "with" => {
                let expr = content[first.len()..].trim().to_string();
                *pos += 1;
                let (body, terminator) = parse_nodes(tokens, pos);
                let els = parse_else(tokens, pos, terminator);
                nodes.push(match first {
                    "if" => Node::If {
                        cond: expr,
                        then: body,
                        els,
                    },
                    "range" => Node::Range { expr, body, els },
                    _ => Node::With { expr, body, els },
                });
            }
            "define" => {
                let name = content[first.len()..].trim().trim_matches('"').to_string();
                *pos += 1;
                let (body, _) = parse_nodes(tokens, pos);
                nodes.push(Node::Define { name, body });
            }
            _ => {
                nodes.push(Node::Action(content.clone()));
                *pos += 1;
            }
        }
    }
    (nodes, None)
}

thread_local! {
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

pub struct Renderer {
    defines: BTreeMap<String, Vec<Node>>,
    files: BTreeMap<String, String>,
}

impl Renderer {
    pub fn new(chart: &Chart) -> Self {
        let mut defines = BTreeMap::new();
        Self::collect_defines(chart, &mut defines, 0);
        let mut files = BTreeMap::new();
        Self::collect_files(chart, &mut files, 0);
        Self { defines, files }
    }

    fn collect_files(chart: &Chart, files: &mut BTreeMap<String, String>, depth: usize) {
        if depth > 10 {
            return;
        }
        for (path, content) in &chart.templates {
            files.insert(format!("{}/{}", chart.name, path), content.clone());
            files.insert(path.clone(), content.clone());
        }
        let charts_dir = chart.dir.join("charts");
        if let Ok(entries) = std::fs::read_dir(&charts_dir) {
            for entry in entries.flatten() {
                let subdir = entry.path();
                if subdir.is_dir() && subdir.join("Chart.yaml").exists() {
                    if let Ok(subchart) = load_chart(&subdir) {
                        Self::collect_files(&subchart, files, depth + 1);
                    }
                }
            }
        }
    }

    fn collect_defines(chart: &Chart, defines: &mut BTreeMap<String, Vec<Node>>, depth: usize) {
        if depth > 10 {
            return;
        }
        // subchart defines are visible to parent and vice versa in Helm
        let charts_dir = chart.dir.join("charts");
        if let Ok(entries) = std::fs::read_dir(&charts_dir) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for subdir in subdirs {
                if subdir.join("Chart.yaml").exists() {
                    if let Ok(subchart) = load_chart(&subdir) {
                        Self::collect_defines(&subchart, defines, depth + 1);
                    }
                }
            }
        }
        for (_, content) in &chart.templates {
            let tokens = tokenize(content);
            let mut pos = 0;
            let (nodes, _) = parse_nodes(&tokens, &mut pos);
            for node in nodes {
                if let Node::Define { name, body } = node {
                    defines.insert(name, body);
                }
            }
        }
    }

    pub fn render(&self, template: &str, ctx: &Value) -> Result<String> {
        let tokens = tokenize(template);
        let mut pos = 0;
        let (nodes, _) = parse_nodes(&tokens, &mut pos);
        let mut out = String::new();
        // variables are scoped to one template file; save/restore for tpl
        let saved = VARS.with(|v| std::mem::take(&mut *v.borrow_mut()));
        let result = self.render_nodes(&nodes, ctx, ctx, &mut out);
        VARS.with(|v| *v.borrow_mut() = saved);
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
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Define { .. } => {}
                Node::Action(action) => {
                    if action.starts_with("/*") {
                        continue;
                    }
                    if let Some((var, expr)) = action.split_once(":=") {
                        let var = var.trim();
                        if var.starts_with('$') {
                            let value = self.eval(expr.trim(), ctx, root)?;
                            set_var(var, value);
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
                            set_var(var, value);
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
                    let items: Vec<(Value, Value)> = match &value {
                        Value::Array(items) => items
                            .iter()
                            .enumerate()
                            .map(|(i, v)| (json!(i), v.clone()))
                            .collect(),
                        Value::Object(map) => map
                            .iter()
                            .map(|(k, v)| (Value::String(k.clone()), v.clone()))
                            .collect(),
                        _ => Vec::new(),
                    };
                    if items.is_empty() {
                        self.render_nodes(els, ctx, root, out)?;
                    }
                    for (key, item) in &items {
                        if range_vars.len() == 2 {
                            set_var(&range_vars[0], key.clone());
                            set_var(&range_vars[1], item.clone());
                        } else if range_vars.len() == 1 {
                            set_var(&range_vars[0], key.clone());
                        }
                        self.render_nodes(body, item, root, out)?;
                    }
                }
                Node::With { expr, body, els } => {
                    let shadowed = declared_var(expr).map(|v| {
                        let old = take_var(&v);
                        (v, old)
                    });
                    let value = self.eval_decl(expr, ctx, root)?;
                    let result = if truthy(&value) {
                        self.render_nodes(body, &value, root, out)
                    } else {
                        self.render_nodes(els, ctx, root, out)
                    };
                    if let Some((var, old)) = shadowed {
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
                set_var(var, value.clone());
                return Ok(value);
            }
        }
        self.eval(expr, ctx, root)
    }

    fn eval(&self, expr: &str, ctx: &Value, root: &Value) -> Result<Value> {
        let expr = expr.trim();
        if expr.starts_with('(') {
            // (expr).field.subfield
            let mut depth = 0i32;
            for (i, c) in expr.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            let inner = self.eval(&expr[1..i], ctx, root)?;
                            let rest = expr[i + 1..].trim_start_matches('.');
                            let mut cur = inner;
                            for part in rest.split('.').filter(|p| !p.is_empty()) {
                                cur = cur.get(part).cloned().unwrap_or(Value::Null);
                            }
                            return Ok(cur);
                        }
                    }
                    _ => {}
                }
            }
        }
        // pipeline: a | b | c (left to right)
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
        let head = parts[0].as_str();
        let args: Vec<Value> = parts[1..]
            .iter()
            .map(|a| self.eval_atom(a, ctx, root))
            .collect::<Result<_>>()?;
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        // pipeline value is the last argument: `2 | set $d "b"`,
        // `$src | mergeOverwrite $dest`
        let mut eff_args = args.clone();
        if let Some(piped_value) = &piped {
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
                if args.len() > 1 { &args[1..] } else { &[] },
            ))),
            "toYaml" | "mustToYaml" => Ok(Value::String(
                serde_yaml_ng::to_string(&last)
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
                Ok(Value::String(self.render(&template, &inner_ctx)?))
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
            "lookup" => bail!("error: lookup not supported (no cluster access during template)"),
            "toToml" | "toPrettyJson" | "toRawJson" => Ok(Value::String(last.to_string())),
            "fromYaml" | "mustFromYaml" => {
                Ok(serde_yaml_ng::from_str(&value_to_string(&last)).unwrap_or(json!({})))
            }
            "print" => Ok(Value::String(
                args.iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join(""),
            )),
            "println" => Ok(Value::String(format!(
                "{}\n",
                args.iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join(" ")
            ))),
            "cat" => Ok(Value::String(
                args.iter()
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
            "has" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.contains(&arg(0)))
                    .unwrap_or(false),
            )),
            "first" => Ok(last
                .as_array()
                .and_then(|a| a.first().cloned())
                .unwrap_or(Value::Null)),
            "last" => Ok(last
                .as_array()
                .and_then(|a| a.last().cloned())
                .unwrap_or(Value::Null)),
            "append" | "mustAppend" => {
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
                regex::Regex::new(&value_to_string(&arg(0)))
                    .map(|r| r.is_match(&value_to_string(&last)))
                    .unwrap_or(false),
            )),
            "regexReplaceAll"
            | "mustRegexReplaceAll"
            | "regexReplaceAllLiteral"
            | "mustRegexReplaceAllLiteral" => Ok(Value::String(
                regex::Regex::new(&value_to_string(&arg(0)))
                    .map(|r| {
                        r.replace_all(&value_to_string(&last), value_to_string(&arg(1)).as_str())
                            .to_string()
                    })
                    .unwrap_or_else(|_| value_to_string(&last)),
            )),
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
                let parts: Vec<&str> = text.split(&sep).collect();
                let mut map = serde_json::Map::new();
                for (i, part) in parts.iter().enumerate() {
                    map.insert(format!("_{i}"), Value::String(part.to_string()));
                }
                Ok(Value::Object(map))
            }
            "regexSplit" => Ok(Value::Array(
                regex::Regex::new(&value_to_string(&arg(0)))
                    .map(|r| {
                        r.split(&value_to_string(&last))
                            .map(|s| Value::String(s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
            "regexFind" => Ok(Value::String(
                regex::Regex::new(&value_to_string(&arg(0)))
                    .ok()
                    .and_then(|r| {
                        r.find(&value_to_string(&last))
                            .map(|m| m.as_str().to_string())
                    })
                    .unwrap_or_default(),
            )),
            "regexFindAll" => Ok(Value::Array(
                regex::Regex::new(&value_to_string(&arg(0)))
                    .map(|r| {
                        r.find_iter(&value_to_string(&last))
                            .map(|m| Value::String(m.as_str().to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
            "snakecase" => Ok(Value::String(
                value_to_string(&last)
                    .replace(['-', ' '], "_")
                    .to_lowercase(),
            )),
            "camelcase" => Ok(Value::String(value_to_string(&last))),
            "kebabcase" => Ok(Value::String(
                value_to_string(&last)
                    .replace(['_', ' '], "-")
                    .to_lowercase(),
            )),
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
            "uniq" => {
                let mut out: Vec<Value> = Vec::new();
                for item in last.as_array().cloned().unwrap_or_default() {
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
                Ok(Value::Array(out))
            }
            "compact" => Ok(Value::Array(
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
            "without" => Ok(Value::Array(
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
            "rest" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().skip(1).cloned().collect())
                    .unwrap_or_default(),
            )),
            "initial" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().take(a.len().saturating_sub(1)).cloned().collect())
                    .unwrap_or_default(),
            )),
            "reverse" => Ok(Value::Array(
                last.as_array()
                    .map(|a| a.iter().rev().cloned().collect())
                    .unwrap_or_default(),
            )),
            "mustToPrettyJson" | "mustToRawJson" => Ok(Value::String(last.to_string())),
            "fromJson" | "mustFromJson" => {
                Ok(serde_json::from_str(&value_to_string(&last)).unwrap_or(json!({})))
            }
            "fromYamlArray" | "mustFromYamlArray" => {
                Ok(serde_yaml_ng::from_str(&value_to_string(&last)).unwrap_or(json!([])))
            }
            "getHostByName" => Ok(Value::String(value_to_string(&last))),
            "date" | "dateInZone" | "dateModify" | "htmlDate" => {
                Ok(Value::String("2026-01-01".into()))
            }
            "duration" | "durationRound" => Ok(Value::String(value_to_string(&last))),
            "ago" | "unixEpoch" => Ok(json!(0)),
            "genPrivateKey" | "genCA" | "genSelfSignedCert" | "genSignedCert" => {
                bail!("error: certificate generation not supported")
            }
            "derivePassword" | "buildCustomCert" => {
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
            "and" => Ok(Value::Bool(args.iter().all(truthy))),
            "or" => Ok(Value::Bool(args.iter().any(truthy))),
            "include" | "template" => {
                let name = value_to_string(&arg(0));
                let inner_ctx = if args.len() > 1 { arg(1) } else { ctx.clone() };
                let file_body;
                let body_ref = match self.defines.get(&name) {
                    Some(body) => Some(body),
                    None => match self.files.get(&name) {
                        Some(content) => {
                            let tokens = tokenize(content);
                            let mut pos = 0;
                            file_body = parse_nodes(&tokens, &mut pos).0;
                            Some(&file_body)
                        }
                        None => None,
                    },
                };
                match body_ref {
                    Some(body) => {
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
                        let saved = VARS.with(|v| std::mem::take(&mut *v.borrow_mut()));
                        let result = self.render_nodes(body, &inner_ctx, root, &mut out);
                        VARS.with(|v| *v.borrow_mut() = saved);
                        DEPTH.with(|d| d.set(d.get() - 1));
                        result?;
                        Ok(Value::String(out))
                    }
                    None => bail!("error: template \"{name}\" not defined"),
                }
            }
            ".Files.Get" => Ok(root
                .get("Files")
                .and_then(|f| f.get(&value_to_string(&arg(0))))
                .cloned()
                .unwrap_or(Value::String(String::new()))),
            ".Files.Glob" => Ok(json!({})),
            _ if head.starts_with('.') || head.starts_with('$') => Ok(lookup(head, ctx, root)),
            _ if parts.len() == 1 => self.eval_atom(head, ctx, root),
            _ => bail!("error: function \"{head}\" not defined"),
        };
        // sprig set/unset/merge mutate the destination dict; write back
        // when the destination is a variable, incl. ($d) and $d.sub.
        // Aliasing ($e := $d) and .Values/$ destinations still do not
        // propagate: values are clones, not Go reference maps.
        if matches!(
            head,
            "set" | "unset" | "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite"
        ) {
            if let (Some(dest), Ok(value)) = (parts.get(1), &result) {
                let dest = dest.trim_matches(|c| c == '(' || c == ')');
                if dest.starts_with('$') && dest != "$" && !dest.starts_with("$.") {
                    let (var, rest) = match dest.split_once('.') {
                        Some((var, rest)) => (var, rest),
                        None => (dest, ""),
                    };
                    if rest.is_empty() {
                        set_var(var, value.clone());
                    } else if let Some(mut root_value) = get_var(var) {
                        let mut cur = &mut root_value;
                        let fields: Vec<&str> = rest.split('.').collect();
                        for field in &fields[..fields.len() - 1] {
                            if !cur.is_object() {
                                *cur = json!({});
                            }
                            cur = cur
                                .as_object_mut()
                                .unwrap()
                                .entry(field.to_string())
                                .or_insert_with(|| json!({}));
                        }
                        if !cur.is_object() {
                            *cur = json!({});
                        }
                        cur.as_object_mut()
                            .unwrap()
                            .insert(fields[fields.len() - 1].to_string(), value.clone());
                        set_var(var, root_value);
                    }
                }
            }
        }
        result
    }

    fn eval_atom(&self, atom: &str, ctx: &Value, root: &Value) -> Result<Value> {
        let atom = atom.trim();
        if atom.starts_with('(') && atom.ends_with(')') && atom.len() >= 2 {
            return self.eval(&atom[1..atom.len() - 1], ctx, root);
        }
        if atom.len() >= 2
            && ((atom.starts_with('"') && atom.ends_with('"'))
                || (atom.starts_with('`') && atom.ends_with('`')))
        {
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
            _ => Ok(Value::String(atom.to_string())),
        }
    }
}

fn split_pipeline(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string => in_raw = !in_raw,
            '"' if !in_raw => in_string = !in_string,
            '(' if !in_string && !in_raw => depth += 1,
            ')' if !in_string && !in_raw => depth -= 1,
            '|' if !in_string && !in_raw && depth == 0 => {
                out.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&expr[start..]);
    out
}

fn split_args(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_string = false;
    let mut in_raw = false;
    let mut depth = 0i32;
    for c in expr.chars() {
        match c {
            '`' if !in_string => {
                in_raw = !in_raw;
                cur.push(c);
            }
            '"' if !in_raw => {
                in_string = !in_string;
                cur.push(c);
            }
            '(' if !in_string && !in_raw => {
                depth += 1;
                cur.push(c);
            }
            ')' if !in_string && !in_raw => {
                depth -= 1;
                cur.push(c);
            }
            ' ' | '\t' | '\n' | '\r' if !in_string && !in_raw && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn lookup(path: &str, ctx: &Value, root: &Value) -> Value {
    if path.starts_with('$') && path != "$" && !path.starts_with("$.") {
        let (var, rest) = match path.split_once('.') {
            Some((var, rest)) => (var, rest),
            None => (path, ""),
        };
        let mut cur = get_var(var).unwrap_or(Value::Null);
        for part in rest.split('.').filter(|p| !p.is_empty()) {
            cur = cur.get(part).cloned().unwrap_or(Value::Null);
        }
        return cur;
    }
    let (base, rest) = if let Some(rest) = path.strip_prefix("$.") {
        (root, rest)
    } else if path == "$" {
        return root.clone();
    } else if path == "." {
        return ctx.clone();
    } else {
        (ctx, path.trim_start_matches('.'))
    };
    let mut cur = base.clone();
    for part in rest.split('.').filter(|p| !p.is_empty()) {
        cur = match cur.get(part) {
            Some(value) => value.clone(),
            None => return Value::Null,
        };
    }
    cur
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
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn b64_decode(text: &str) -> Vec<u8> {
    let mut vals = Vec::new();
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        vals.push(v);
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        if chunk.len() >= 2 {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
        }
        if chunk.len() >= 3 {
            out.push(((chunk[1] & 15) << 4) | (chunk[2] >> 2));
        }
        if chunk.len() >= 4 {
            out.push(((chunk[2] & 3) << 6) | chunk[3]);
        }
    }
    out
}

fn parse_semver(text: &str) -> (u64, u64, u64) {
    let text = text.trim().trim_start_matches('v');
    let mut parts = text.split(['.', '-']);
    (
        parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
        parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
        parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
    )
}

fn semver_satisfies(constraint: &str, version: &str) -> bool {
    let actual = parse_semver(version);
    for part in constraint.split(',') {
        let part = part.trim();
        let (op, target) = if let Some(rest) = part.strip_prefix(">=") {
            (">=", rest)
        } else if let Some(rest) = part.strip_prefix("<=") {
            ("<=", rest)
        } else if let Some(rest) = part.strip_prefix('>') {
            (">", rest)
        } else if let Some(rest) = part.strip_prefix('<') {
            ("<", rest)
        } else if let Some(rest) = part.strip_prefix('^') {
            ("^", rest)
        } else if let Some(rest) = part.strip_prefix('~') {
            ("~", rest)
        } else {
            ("=", part.trim_start_matches('='))
        };
        let want = parse_semver(target.trim());
        let ok = match op {
            ">=" => actual >= want,
            "<=" => actual <= want,
            ">" => actual > want,
            "<" => actual < want,
            "^" => actual >= want && actual.0 == want.0,
            "~" => actual >= want && actual.0 == want.0 && actual.1 == want.1,
            _ => actual == want,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn sha1_hex(input: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn render_chart(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
) -> Result<Vec<(String, String)>> {
    let ctx = json!({
        "Values": values,
        "Release": {
            "Name": release_name,
            "Namespace": namespace,
            "Revision": revision,
            "IsUpgrade": is_upgrade,
            "IsInstall": !is_upgrade,
            "Service": "Helm",
        },
        "Chart": {
            "Name": chart.name,
            "Version": chart.version,
            "AppVersion": chart.app_version,
            "Description": chart.description,
        },
        "Capabilities": {"KubeVersion": {"Version": "v1.32.0"}},
        "Files": chart.files.iter().map(|(p, c)| (p.clone(), Value::String(c.clone()))).collect::<serde_json::Map<_, _>>(),
        "Template": {"Name": "", "BasePath": format!("{}/templates", chart.name)},
    });
    let renderer = Renderer::new(chart);
    let mut out = Vec::new();
    // subcharts under charts/ (depth-capped against symlink cycles)
    thread_local! {
        static SUBCHART_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    let depth = SUBCHART_DEPTH.with(|d| {
        let v = d.get() + 1;
        d.set(v);
        v
    });
    if depth > 10 {
        SUBCHART_DEPTH.with(|d| d.set(d.get() - 1));
        bail!("error: subchart nesting too deep (cycle?)");
    }
    let subchart_result = (|| -> Result<Vec<(String, String)>> {
        let mut sub_out = Vec::new();
        let charts_dir = chart.dir.join("charts");
        if let Ok(entries) = std::fs::read_dir(&charts_dir) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for subdir in subdirs {
                if subdir.join("Chart.yaml").exists() {
                    let subchart = load_chart(&subdir)?;
                    // dependencies condition: redis-ha.enabled etc.
                    let chart_yaml: Value = std::fs::read_to_string(chart.dir.join("Chart.yaml"))
                        .ok()
                        .and_then(|text| serde_yaml_ng::from_str(&text).ok())
                        .unwrap_or(json!({}));
                    let mut skip = false;
                    if let Some(deps) = chart_yaml.get("dependencies").and_then(|v| v.as_array()) {
                        for dep in deps {
                            if dep.get("name").and_then(|v| v.as_str())
                                == Some(subchart.name.as_str())
                            {
                                if let Some(condition) =
                                    dep.get("condition").and_then(|v| v.as_str())
                                {
                                    let mut cur = values.clone();
                                    for part in condition.split(',').next().unwrap_or("").split('.')
                                    {
                                        cur = cur.get(part).cloned().unwrap_or(Value::Null);
                                    }
                                    if cur == Value::Bool(false) {
                                        skip = true;
                                    }
                                }
                            }
                        }
                    }
                    if skip {
                        continue;
                    }
                    let sub_values = merge_values(
                        &subchart.values,
                        values.get(&subchart.name).unwrap_or(&json!({})),
                    );
                    let rendered = render_chart(
                        &subchart,
                        release_name,
                        namespace,
                        &sub_values,
                        revision,
                        is_upgrade,
                    )?;
                    for (path, content) in rendered {
                        sub_out.push((format!("charts/{}/{path}", subchart.name), content));
                    }
                }
            }
        }
        Ok(sub_out)
    })();
    SUBCHART_DEPTH.with(|d| d.set(d.get() - 1));
    out.extend(subchart_result?);
    for (path, content) in &chart.templates {
        if path.ends_with("_helpers.tpl")
            || path.contains("/_")
            || path.ends_with("NOTES.txt")
            || path.contains("templates/tests/")
        {
            continue;
        }
        let rendered = renderer.render(content, &ctx)?;
        if rendered.trim().is_empty() {
            continue;
        }
        out.push((path.clone(), rendered));
    }
    Ok(out)
}

pub fn release_payload(release: &Value) -> String {
    let json_bytes = serde_json::to_vec(release).unwrap_or_default();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = encoder.write_all(&json_bytes);
    let gz = encoder.finish().unwrap_or_default();
    b64_encode(&gz)
}

pub fn decode_release_payload(data: &str) -> Option<Value> {
    let gz = b64_decode(data);
    let decoder = flate2::read::GzDecoder::new(&gz[..]);
    let mut inner = String::new();
    decoder
        .take(16 * 1024 * 1024)
        .read_to_string(&mut inner)
        .ok()?;
    if let Ok(v) = serde_json::from_str::<Value>(inner.trim()) {
        return Some(v);
    }
    let json_bytes = b64_decode(inner.trim());
    serde_json::from_slice(&json_bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(template: &str) -> Result<String> {
        let renderer = Renderer {
            defines: BTreeMap::new(),
            files: BTreeMap::new(),
        };
        renderer.render(template, &json!({"Values": {"d": {"a": 1}}}))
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
    fn variable_reassignment() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $d = set $d "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }
}
