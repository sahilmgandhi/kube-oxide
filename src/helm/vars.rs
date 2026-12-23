// SPDX-License-Identifier: Apache-2.0
//! Template variables, aliasing and path writes (split from helm.rs, #87).

use super::*;

pub(crate) type ScopeStack = Vec<BTreeMap<String, Option<Value>>>;

// ---- Render resource budget ----
//
// Per-operation caps (repeat <= 1000, indent <= 200, until <=
// 10000, include depth <= 50) compose multiplicatively: a chart
// can pipeline repeat into repeat, nest ranges, or branch includes
// (a includes b twice, b includes c twice, ...) into gigabytes of
// output / minutes of CPU from a tiny template. A single budget
// charged for node visits, iterations, include/tpl frames,
// expensive functions, and produced bytes bounds the whole render
// regardless of how the operations compose.
pub(crate) const MAX_RENDER_STEPS: u64 = 5_000_000;
/// Whole-chart budget (all template files + subcharts) when
/// rendering through `render_chart_opts`.
pub(crate) const MAX_CHART_STEPS: u64 = 50_000_000;
pub(crate) const MAX_TEMPLATE_STRING: usize = 16 * 1024 * 1024;
pub(crate) const MAX_TEMPLATE_OUTPUT: usize = 32 * 1024 * 1024;
const MAX_VALUE_NODES: usize = 4_000_000;
const MAX_VALUE_BYTES: usize = 64 * 1024 * 1024;
const MAX_VALUE_DEPTH: usize = 256;

thread_local! {
    static RENDER_BUDGET: std::cell::Cell<u64> = const { std::cell::Cell::new(MAX_RENDER_STEPS) };
    static CHART_BUDGET_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Reset the budget for a top-level template render. Inside a
/// chart render the shared chart budget is left alone.
pub(crate) fn budget_reset_render() {
    if !CHART_BUDGET_ACTIVE.with(|a| a.get()) {
        RENDER_BUDGET.with(|b| b.set(MAX_RENDER_STEPS));
    }
}

/// Enter a whole-chart render: the outermost call installs the
/// chart budget; subchart recursion shares it. Returns true when
/// this call installed it (and must call `budget_end_chart`).
pub(crate) fn budget_begin_chart() -> bool {
    CHART_BUDGET_ACTIVE.with(|active| {
        if active.get() {
            false
        } else {
            active.set(true);
            RENDER_BUDGET.with(|b| b.set(MAX_CHART_STEPS));
            true
        }
    })
}

pub(crate) fn budget_end_chart() {
    CHART_BUDGET_ACTIVE.with(|a| a.set(false));
}

/// RAII chart budget: ends the chart budget on drop, including
/// error paths, when this guard installed it.
pub(crate) struct ChartBudgetGuard(bool);

impl Drop for ChartBudgetGuard {
    fn drop(&mut self) {
        if self.0 {
            budget_end_chart();
        }
    }
}

pub(crate) fn chart_budget_guard() -> ChartBudgetGuard {
    ChartBudgetGuard(budget_begin_chart())
}

pub(crate) fn budget_charge(steps: u64) -> Result<()> {
    RENDER_BUDGET.with(|budget| {
        let remaining = budget.get();
        if steps > remaining {
            budget.set(0);
            bail!("error: template render budget exceeded");
        }
        budget.set(remaining - steps);
        Ok(())
    })
}

/// Reject a constructed template value that is too large or too
/// deep. Iterative with early exit: a self-referential dict built
/// by repeated `set $d "self" $d` in a range would otherwise grow
/// until clone/drop recursion overflows the stack, and doubling
/// dicts/lists would allocate exponentially. Values that merely
/// pass through from `.Values` are not checked here (their size
/// is bounded where they were parsed).
pub(crate) fn check_value_size(value: &Value) -> Result<()> {
    match value {
        Value::String(s) => {
            if s.len() > MAX_TEMPLATE_STRING {
                bail!("error: template string too large");
            }
            return budget_charge((s.len() / 64) as u64);
        }
        Value::Array(_) | Value::Object(_) => {}
        _ => return Ok(()),
    }
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    let mut stack: Vec<(&Value, usize)> = vec![(value, 0)];
    while let Some((cur, depth)) = stack.pop() {
        if depth > MAX_VALUE_DEPTH {
            bail!("error: template value nested too deep");
        }
        nodes += 1;
        if nodes > MAX_VALUE_NODES {
            bail!("error: template value too large");
        }
        match cur {
            Value::String(s) => {
                bytes = bytes.saturating_add(s.len());
                if bytes > MAX_VALUE_BYTES {
                    bail!("error: template value too large");
                }
            }
            Value::Array(items) => {
                stack.extend(items.iter().map(|item| (item, depth + 1)));
            }
            Value::Object(map) => {
                for (key, item) in map {
                    bytes = bytes.saturating_add(key.len());
                    if bytes > MAX_VALUE_BYTES {
                        bail!("error: template value too large");
                    }
                    stack.push((item, depth + 1));
                }
            }
            _ => {}
        }
    }
    budget_charge(((nodes + bytes) / 64) as u64)
}

thread_local! {
    pub(crate) static FLOW: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; // 1=break 2=continue
    /// Enclosing `range` bodies; `break`/`continue` outside one
    /// are parse errors in Go, not silent no-ops.
    pub(crate) static RANGE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Block scopes (if/with/range bodies): variable name ->
    /// value before its first declaration in the scope, restored
    /// on exit so `:=` inside a block does not leak (Go rules),
    /// while `=` reassignment of outer variables persists.
    pub(crate) static SCOPES: std::cell::RefCell<Vec<BTreeMap<String, Option<Value>>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static VARS: std::cell::RefCell<std::collections::BTreeMap<String, Value>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

pub(crate) fn set_var(name: &str, value: Value) {
    VARS.with(|v| v.borrow_mut().insert(name.to_string(), value));
}

pub(crate) fn take_var(name: &str) -> Option<Value> {
    VARS.with(|v| v.borrow_mut().remove(name))
}

pub(crate) fn restore_var(name: &str, value: Option<Value>) {
    VARS.with(|v| match value {
        Some(value) => {
            v.borrow_mut().insert(name.to_string(), value);
        }
        None => {
            v.borrow_mut().remove(name);
        }
    });
}

pub(crate) fn declared_var(expr: &str) -> Option<String> {
    let (var, _) = expr.split_once(":=")?;
    let var = var.trim();
    if valid_var_name(var) {
        Some(var.to_string())
    } else {
        None
    }
}

/// Go templates reject references to undeclared variables at
/// parse time; silently rendering empty hides chart bugs (and
/// scope leaks). `$`/`$.Field` (root) are always defined.
pub(crate) fn check_defined_var(atom: &str) -> Result<()> {
    if atom.starts_with('$') && atom != "$" && !atom.starts_with("$.") {
        let var = atom.split(['.', '[']).next().unwrap_or(atom);
        if get_var(var).is_none() {
            bail!("error: undefined variable {var}");
        }
    }
    Ok(())
}

pub(crate) fn get_var(name: &str) -> Option<Value> {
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
    pub(crate) static ALIASES: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static CTX_PATH: std::cell::RefCell<Vec<Option<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static ROOT_OVERRIDE: std::cell::RefCell<Option<Rc<Value>>> =
        const { std::cell::RefCell::new(None) };
    /// Canonical caller paths that name the current include's
    /// argument, which is also `$` while ROOT_OVERRIDE is swapped
    /// to it (#113): dot storage `$.Values.d` / `$__ctx1.inner`
    /// must read/write the swapped root, not the chart root.
    pub(crate) static ROOT_ALIAS_STACK: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Per-file `.Template` for the top-level render: updating it
    /// in the shared root would deep-clone all values per
    /// template file via Rc::make_mut (#107 perf).
    pub(crate) static TEMPLATE_OVERRIDE: std::cell::RefCell<Option<Value>> =
        const { std::cell::RefCell::new(None) };
    pub(crate) static WRITE_LOG: std::cell::RefCell<Vec<(String, Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static DECLARED: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Variable names saved by each enclosing include/tpl frame, so
    /// nested-include mutations replay frame by frame to the caller.
    pub(crate) static SAVED_FRAMES: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static RENDER_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static SYNTHETIC: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static SAVED_SCOPES: std::cell::RefCell<Vec<ScopeStack>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn ctx_path() -> Option<String> {
    CTX_PATH.with(|c| c.borrow().last().cloned().flatten())
}

pub(crate) fn join_field(base: &str, key: &str) -> String {
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        format!("{base}.{key}")
    } else {
        format!("{base}[{}]", serde_json::to_string(key).unwrap_or_default())
    }
}

/// Canonical absolute path for a template path expression, if it has
/// one: `$d.sub`, `$.Values.x`, `.` / `.sub` via the ctx stack.
pub(crate) fn strip_outer_parens(expr: &str) -> &str {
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
pub(crate) fn matching_paren(expr: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut in_raw = false;
    let mut in_char = false;
    let mut prev_backslash = false;
    for (i, c) in expr.char_indices() {
        match c {
            '`' if !in_string && !in_char => in_raw = !in_raw,
            '"' if !in_raw && !in_char && !prev_backslash => in_string = !in_string,
            '\'' if !in_string && !in_raw && !prev_backslash => in_char = !in_char,
            '(' if !in_string && !in_raw && !in_char => depth += 1,
            ')' if !in_string && !in_raw && !in_char => {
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

pub(crate) fn canonical_path(expr: &str) -> Option<String> {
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

pub(crate) fn valid_field_path(rest: &str) -> bool {
    !rest.is_empty()
        && rest
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

pub(crate) fn literal_string(expr: &str) -> Option<String> {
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
pub(crate) fn resolve_alias_expr(expr: &str) -> Option<String> {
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

pub(crate) fn register_alias(a: &str, b: &str) {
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

pub(crate) fn remove_alias_paths(pred: impl Fn(&str) -> bool) {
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
pub(crate) fn break_var_aliases(var: &str) {
    remove_alias_paths(|p| {
        p == var
            || p.strip_prefix(var)
                .map(|rest| rest.starts_with('.') || rest.starts_with('['))
                .unwrap_or(false)
    });
}

/// All paths equivalent to `path` under the alias groups, including
/// substituting an alias for any prefix: $e.sub ~ $d.sub ~ $f.
pub(crate) fn equivalent_paths(path: &str) -> Vec<String> {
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
pub(crate) fn detach_child(dest: &str, key: &str) {
    let child = join_field(dest, key);
    let equivs: std::collections::BTreeSet<String> = equivalent_paths(&child).into_iter().collect();
    remove_alias_paths(|p| equivs.contains(p));
}

pub(crate) enum Seg {
    Field(String),
    Index(usize),
}

pub(crate) fn parse_abs(path: &str) -> Option<(Option<String>, Vec<Seg>)> {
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

pub(crate) fn set_template_override(template: Option<Value>) -> Option<Value> {
    TEMPLATE_OVERRIDE.with(|t| std::mem::replace(&mut *t.borrow_mut(), template))
}

fn template_override() -> Option<Value> {
    TEMPLATE_OVERRIDE.with(|t| t.borrow().clone())
}

/// Traverse the per-file `.Template` override for a root path
/// whose first segment is `Template`.
fn traverse_template_override(segs: &[Seg], path: &str) -> Option<Result<Value>> {
    let template = template_override()?;
    Some(traverse_segs(&template, &segs[1..], path))
}

pub(crate) fn push_root_alias(abs: Option<&str>) {
    if let Some(abs) = abs {
        ROOT_ALIAS_STACK.with(|stack| stack.borrow_mut().push(abs.to_string()));
    }
}

pub(crate) fn pop_root_alias(abs: Option<&str>) {
    if abs.is_some() {
        ROOT_ALIAS_STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

/// Rewrite a canonical path under the current include argument
/// to the equivalent `$...` path in the swapped root.
fn translate_root_alias(path: &str) -> String {
    ROOT_ALIAS_STACK.with(|stack| {
        let stack = stack.borrow();
        if let Some(abs) = stack.last()
            && abs != "$"
            && let Some(rest) = path.strip_prefix(abs.as_str())
            && (rest.is_empty() || rest.starts_with('.') || rest.starts_with('['))
        {
            return format!("${rest}");
        }
        path.to_string()
    })
}

pub(crate) fn read_path(path: &str) -> Option<Value> {
    let translated = translate_root_alias(path);
    let path = &translated;
    let (root, segs) = parse_abs(path)?;
    if root.is_none()
        && matches!(segs.first(), Some(Seg::Field(f)) if f == "Template")
        && let Some(value) = traverse_template_override(&segs, path)
    {
        return value.ok();
    }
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
pub(crate) fn read_root_fields(rest: &str) -> Option<Value> {
    if let Some(template) = template_override()
        && (rest == "Template" || rest.starts_with("Template."))
    {
        let mut cur = &template;
        for part in rest.split('.').skip(1).filter(|p| !p.is_empty()) {
            cur = cur.get(part)?;
        }
        return Some(cur.clone());
    }
    ROOT_OVERRIDE.with(|r| {
        let slot = r.borrow();
        let mut cur: &Value = slot.as_ref()?;
        for part in rest.split('.').filter(|p| !p.is_empty()) {
            cur = cur.get(part)?;
        }
        Some(cur.clone())
    })
}

/// Go/Helm field traversal (`missingkey=zero`): a missing map key
/// in final position reads as nil, but traversing *through* a
/// missing key or an explicit nil is the classic Helm error
/// `nil pointer evaluating interface {}.<field>`, and a field on
/// a scalar/slice is `can't evaluate field`. Silently returning
/// nil for `.Values.foo.bar` hid chart typos that Helm rejects.
/// Index segments come from internal alias paths (`$list[0].x`),
/// not template syntax; an out-of-range index there means the
/// storage moved, so it reads as nil rather than erroring.
pub(crate) fn traverse_segs(cur: &Value, segs: &[Seg], path: &str) -> Result<Value> {
    let mut cur = cur;
    for (i, seg) in segs.iter().enumerate() {
        let last = i + 1 == segs.len();
        match seg {
            Seg::Field(field) => match cur {
                Value::Object(map) => match map.get(field) {
                    Some(value) => cur = value,
                    // Method values with no arguments: Files
                    // AsConfig/AsSecrets and semver Inc*/String
                    // (#114/#116). A real key always wins above.
                    None if last => {
                        if let Some(value) = method_field(cur, field) {
                            return Ok(value);
                        }
                        return Ok(Value::Null);
                    }
                    None => {
                        let next = match &segs[i + 1] {
                            Seg::Field(next) => next.as_str(),
                            Seg::Index(_) => field.as_str(),
                        };
                        bail!(
                            "error: nil pointer evaluating interface {{}}.{next} \
                             (in {path}: key {field:?} is missing)"
                        );
                    }
                },
                Value::Null => {
                    bail!("error: nil pointer evaluating interface {{}}.{field} (in {path})");
                }
                other => {
                    bail!(
                        "error: can't evaluate field {field} in type {} (in {path})",
                        go_type_name(other)
                    );
                }
            },
            Seg::Index(index) => match cur {
                Value::Array(items) => match items.get(*index) {
                    Some(value) => cur = value,
                    None => return Ok(Value::Null),
                },
                Value::Object(map) => match map.get(&index.to_string()) {
                    Some(value) => cur = value,
                    None if last => return Ok(Value::Null),
                    None => bail!(
                        "error: nil pointer evaluating interface {{}} (in {path}: \
                         key {index:?} is missing)"
                    ),
                },
                _ => return Ok(Value::Null),
            },
        }
    }
    Ok(cur.clone())
}

/// Field-name convenience wrapper over [`traverse_segs`].
pub(crate) fn traverse_fields(cur: &Value, fields: &[&str], path: &str) -> Result<Value> {
    // Go templates have no `a[0]` indexing syntax; that is a
    // parse error there, not a missing key named `a[0]`.
    if fields.iter().any(|f| f.contains(['[', ']'])) {
        bail!("error: unexpected \"[\" in {path} (use index)");
    }
    let segs: Vec<Seg> = fields.iter().map(|f| Seg::Field(f.to_string())).collect();
    traverse_segs(cur, &segs, path)
}

/// Checked [`read_path`]: `None` when there is no backing storage
/// to consult (caller falls back to its ctx snapshot); otherwise
/// the authoritative result, including final-missing nil and
/// deep-missing errors.
pub(crate) fn read_path_checked(path: &str) -> Option<Result<Value>> {
    let translated = translate_root_alias(path);
    let path = &translated;
    let (root, segs) = parse_abs(path)?;
    if root.is_none()
        && matches!(segs.first(), Some(Seg::Field(f)) if f == "Template")
        && let Some(value) = traverse_template_override(&segs, path)
    {
        return Some(value);
    }
    match root {
        None => ROOT_OVERRIDE.with(|r| {
            let slot = r.borrow();
            slot.as_ref().map(|cur| traverse_segs(cur, &segs, path))
        }),
        Some(var) => VARS.with(|v| {
            let vars = v.borrow();
            vars.get(&var).map(|cur| traverse_segs(cur, &segs, path))
        }),
    }
}

/// Checked [`read_root_fields`] (see [`read_path_checked`]).
pub(crate) fn read_root_fields_checked(rest: &str, path: &str) -> Option<Result<Value>> {
    let fields: Vec<&str> = rest.split('.').filter(|p| !p.is_empty()).collect();
    if fields.first() == Some(&"Template") {
        let segs: Vec<Seg> = fields.iter().map(|f| Seg::Field(f.to_string())).collect();
        if let Some(value) = traverse_template_override(&segs, path) {
            return Some(value);
        }
    }
    ROOT_OVERRIDE.with(|r| {
        let slot = r.borrow();
        slot.as_ref().map(|cur| {
            let fields: Vec<&str> = rest.split('.').filter(|p| !p.is_empty()).collect();
            traverse_fields(cur, &fields, path)
        })
    })
}

pub(crate) fn write_into(cur: &mut Value, segs: &[Seg], value: Value) {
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
            // An alias path can carry a template-supplied index
            // (`index $l 100000000`); never expand an array to it.
            if *i > 100_000 {
                return;
            }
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

pub(crate) fn write_path(path: &str, value: Value) {
    let translated = translate_root_alias(path);
    let path = &translated;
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
pub(crate) fn propagate_write(dest: &str, value: &Value) {
    for path in equivalent_paths(dest) {
        write_path(&path, value.clone());
    }
}

pub(crate) fn begin_scope() {
    SCOPES.with(|scopes| scopes.borrow_mut().push(BTreeMap::new()));
}

pub(crate) fn end_scope() {
    let scope = SCOPES.with(|scopes| scopes.borrow_mut().pop());
    if let Some(scope) = scope {
        for (var, old) in scope {
            break_var_aliases(&var);
            restore_var(&var, old);
        }
    }
}

pub(crate) fn declare_var(name: &str, value: Value) {
    SCOPES.with(|scopes| {
        if let Some(scope) = scopes.borrow_mut().last_mut()
            && !scope.contains_key(name)
        {
            scope.insert(name.to_string(), get_var(name));
        }
    });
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
pub(crate) fn assign_var(var: &str, expr: &str, value: Value, declare: bool) {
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

pub(crate) fn register_containment(base: &str, expr: &str, value: &Value) {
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
pub(crate) fn ctx_for(expr: &str, value: &Value) -> (Option<String>, Option<String>) {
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

pub(crate) fn cleanup_synthetic(name: &Option<String>) {
    if let Some(name) = name {
        break_var_aliases(name);
        take_var(name);
    }
}

/// include/tpl run with a fresh variable scope. Mutations of caller
/// storage (via dot/aliases) are logged and replayed into the
/// caller's scope afterwards; define-local declarations are not.
pub(crate) fn begin_frame() -> (BTreeMap<String, Value>, usize) {
    DECLARED.with(|frames| frames.borrow_mut().push(Default::default()));
    // Included templates declare in their own scope stack; the
    // caller's block scopes must not record their declarations.
    SAVED_SCOPES.with(|saved| {
        saved
            .borrow_mut()
            .push(SCOPES.with(|scopes| std::mem::take(&mut *scopes.borrow_mut())))
    });
    let saved = VARS.with(|v| std::mem::take(&mut *v.borrow_mut()));
    SAVED_FRAMES.with(|frames| frames.borrow_mut().push(saved.keys().cloned().collect()));
    let mark = WRITE_LOG.with(|log| log.borrow().len());
    (saved, mark)
}

pub(crate) fn end_frame(saved: BTreeMap<String, Value>, mark: usize) {
    SAVED_SCOPES.with(|saved| {
        if let Some(scopes) = saved.borrow_mut().pop() {
            SCOPES.with(|current| *current.borrow_mut() = scopes);
        }
    });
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

// ---- lookup ---------------------------------------------------
//
// Helm `lookup apiVersion kind namespace name` queries the live
// cluster during install/upgrade and returns an empty dict when
// rendering offline (`helm template`). The render itself is sync
// (spawn_blocking), so the caller installs a blocking callback
// for the duration of one chart render; no callback = offline.

pub type LookupFn = std::sync::Arc<dyn Fn(&str, &str, &str, &str) -> Result<Value> + Send + Sync>;

thread_local! {
    static LOOKUP_FN: std::cell::RefCell<Option<LookupFn>> =
        const { std::cell::RefCell::new(None) };
}

/// Install `lookup` on this thread until the guard drops,
/// restoring any previous callback (nested renders).
pub(crate) struct LookupGuard(Option<LookupFn>);

pub(crate) fn install_lookup(lookup: Option<LookupFn>) -> LookupGuard {
    LookupGuard(LOOKUP_FN.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), lookup)))
}

impl Drop for LookupGuard {
    fn drop(&mut self) {
        LOOKUP_FN.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// `None` when offline (no callback installed).
pub(crate) fn lookup_resource(
    api_version: &str,
    kind: &str,
    namespace: &str,
    name: &str,
) -> Option<Result<Value>> {
    let lookup = LOOKUP_FN.with(|slot| slot.borrow().clone())?;
    Some(lookup(api_version, kind, namespace, name))
}

/// No-argument method access on a value: `.Files.AsConfig`,
/// `(.Files.Glob "x").AsSecrets`, `(semver "1.2.3").IncPatch`.
pub(crate) fn method_field(cur: &Value, field: &str) -> Option<Value> {
    match field {
        "AsConfig" | "AsSecrets" => {
            let map = cur.as_object()?;
            if !map.values().all(Value::is_string) {
                return None;
            }
            Some(Value::String(files_as_yaml(map, field == "AsSecrets")))
        }
        "IncMajor" | "IncMinor" | "IncPatch" => {
            let (major, minor, patch, _, _) = semver_parts_of(cur)?;
            Some(match field {
                "IncMajor" => semver_value(major + 1, 0, 0, "", ""),
                "IncMinor" => semver_value(major, minor + 1, 0, "", ""),
                _ => semver_value(major, minor, patch + 1, "", ""),
            })
        }
        "String" => semver_string(cur).map(Value::String),
        _ => None,
    }
}

/// Helm Files.AsConfig/AsSecrets: YAML map of basename to
/// contents (base64 for secrets), as a string.
pub(crate) fn files_as_yaml(files: &serde_json::Map<String, Value>, secrets: bool) -> String {
    let mut map = serde_json::Map::new();
    for (path, content) in files {
        let name = path.rsplit('/').next().unwrap_or(path);
        let value = if secrets {
            b64_encode(&value_bytes(content))
        } else {
            value_to_string(content)
        };
        map.insert(name.to_string(), Value::String(value));
    }
    to_yaml_helm(&Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_roundtrip_and_expr_helpers() {
        set_var("$kube_oxide_test_var", json!(42));
        assert_eq!(get_var("$kube_oxide_test_var"), Some(json!(42)));
        assert_eq!(take_var("$kube_oxide_test_var"), Some(json!(42)));
        assert_eq!(get_var("$kube_oxide_test_var"), None);
        assert_eq!(declared_var("$x := 1").as_deref(), Some("$x"));
        assert_eq!(declared_var(".Values.x"), None);
        assert_eq!(strip_outer_parens("((.x))"), "(.x)");
        assert_eq!(strip_outer_parens("(.x) (.y)"), "(.x) (.y)");
    }
}
