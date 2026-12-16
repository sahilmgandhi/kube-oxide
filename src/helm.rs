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
    Ok(Chart {
        name: get("name"),
        version: get("version"),
        app_version: get("appVersion"),
        description: get("description"),
        values,
        templates,
        crds,
        dir: path.to_path_buf(),
    })
}

fn collect_files(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, root, out);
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
        let Some(end) = after.find("}}") else {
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
                let els = match terminator.as_deref() {
                    Some(term) if term.starts_with("else if") => {
                        let cond = term["else if".len()..].trim().to_string();
                        let (then, term2) = parse_nodes(tokens, pos);
                        let els2 = if term2
                            .as_deref()
                            .map(|t| t.starts_with("else"))
                            .unwrap_or(false)
                        {
                            let (e, _) = parse_nodes(tokens, pos);
                            e
                        } else {
                            Vec::new()
                        };
                        vec![Node::If {
                            cond,
                            then,
                            els: els2,
                        }]
                    }
                    Some(term) if term.starts_with("else") => {
                        let (els, _) = parse_nodes(tokens, pos);
                        els
                    }
                    _ => Vec::new(),
                };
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

fn get_var(name: &str) -> Option<Value> {
    VARS.with(|v| v.borrow().get(name).cloned())
}

pub struct Renderer {
    pub defines: BTreeMap<String, Vec<Node>>,
}

impl Renderer {
    pub fn new(chart: &Chart) -> Self {
        let mut defines = BTreeMap::new();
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
        Self { defines }
    }

    pub fn render(&self, template: &str, ctx: &Value) -> Result<String> {
        let tokens = tokenize(template);
        let mut pos = 0;
        let (nodes, _) = parse_nodes(&tokens, &mut pos);
        let mut out = String::new();
        self.render_nodes(&nodes, ctx, ctx, &mut out)?;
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
                    let value = self.eval(action, ctx, root)?;
                    out.push_str(&value_to_string(&value));
                }
                Node::If { cond, then, els } => {
                    if truthy(&self.eval(cond, ctx, root)?) {
                        self.render_nodes(then, ctx, root, out)?;
                    } else {
                        self.render_nodes(els, ctx, root, out)?;
                    }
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
                    let items: Vec<Value> = match &value {
                        Value::Array(items) => items.clone(),
                        Value::Object(map) => map.values().cloned().collect(),
                        _ => Vec::new(),
                    };
                    if items.is_empty() {
                        self.render_nodes(els, ctx, root, out)?;
                    }
                    for (index, item) in items.iter().enumerate() {
                        if range_vars.len() == 2 {
                            set_var(&range_vars[0], json!(index));
                            set_var(&range_vars[1], item.clone());
                        } else if range_vars.len() == 1 {
                            set_var(&range_vars[0], item.clone());
                        }
                        self.render_nodes(body, item, root, out)?;
                    }
                }
                Node::With { expr, body, els } => {
                    let value = self.eval(expr, ctx, root)?;
                    if truthy(&value) {
                        self.render_nodes(body, &value, root, out)?;
                    } else {
                        self.render_nodes(els, ctx, root, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn eval(&self, expr: &str, ctx: &Value, root: &Value) -> Result<Value> {
        let expr = expr.trim();
        if expr.starts_with('(') && expr.ends_with(')') {
            return self.eval(&expr[1..expr.len() - 1], ctx, root);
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
        let last = piped
            .clone()
            .unwrap_or_else(|| arg(args.len().saturating_sub(1)));
        match head {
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
                let n = arg(0).as_i64().unwrap_or(0);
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
            "printf" => Ok(Value::String(printf(&value_to_string(&arg(0)), &args[1..]))),
            "toYaml" => Ok(Value::String(
                serde_yaml_ng::to_string(&last)
                    .unwrap_or_default()
                    .trim_end()
                    .to_string(),
            )),
            "toJson" => Ok(Value::String(last.to_string())),
            "nindent" => {
                let n = (arg(0).as_u64().unwrap_or(0) as usize).min(200);
                let pad = " ".repeat(n);
                Ok(Value::String(format!(
                    "\n{}",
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
            "list" => Ok(Value::Array(args.clone())),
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
                match self.defines.get(&name) {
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
                        let result = self.render_nodes(body, &inner_ctx, root, &mut out);
                        DEPTH.with(|d| d.set(d.get() - 1));
                        result?;
                        Ok(Value::String(out))
                    }
                    None => bail!("error: template \"{name}\" not defined"),
                }
            }
            _ if head.starts_with('.') || head.starts_with('$') => Ok(lookup(head, ctx, root)),
            _ if parts.len() == 1 => self.eval_atom(head, ctx, root),
            _ => bail!("error: function \"{head}\" not defined"),
        }
    }

    fn eval_atom(&self, atom: &str, ctx: &Value, root: &Value) -> Result<Value> {
        let atom = atom.trim();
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
    let mut start = 0;
    for (i, c) in expr.char_indices() {
        match c {
            '"' => in_string = !in_string,
            '|' if !in_string => {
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
    let mut depth = 0i32;
    for c in expr.chars() {
        match c {
            '"' => {
                in_string = !in_string;
                cur.push(c);
            }
            '(' if !in_string => {
                depth += 1;
                cur.push(c);
            }
            ')' if !in_string => {
                depth -= 1;
                cur.push(c);
            }
            ' ' | '\t' if !in_string && depth == 0 => {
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
    let inner = b64_encode(&json_bytes);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = encoder.write_all(inner.as_bytes());
    let gz = encoder.finish().unwrap_or_default();
    b64_encode(&gz)
}

pub fn decode_release_payload(data: &str) -> Option<Value> {
    let gz = b64_decode(data);
    let mut decoder = flate2::read::GzDecoder::new(&gz[..]);
    let mut inner = String::new();
    decoder
        .take(16 * 1024 * 1024)
        .read_to_string(&mut inner)
        .ok()?;
    let json_bytes = b64_decode(inner.trim());
    serde_json::from_slice(&json_bytes).ok()
}
