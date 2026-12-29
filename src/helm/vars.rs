// SPDX-License-Identifier: Apache-2.0
//! Template variables, aliasing and path writes (split from helm.rs, #87).

use super::*;

/// Saved variable state for block-scope restore. `Lazy` is a
/// variable bound by reference to another path (see LAZY_VARS):
/// saving it must not deep-clone the referenced dict/list.
#[derive(Clone)]
pub(crate) enum SavedVar {
    Absent,
    Value(Value),
    Lazy(String),
}

pub(crate) type ScopeStack = Vec<BTreeMap<String, SavedVar>>;

type LazySizes = (BTreeMap<String, String>, BTreeMap<String, (usize, usize)>);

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
    let (nodes, bytes) = measure_value(value)?;
    budget_charge(((nodes + bytes) / 64) as u64)
}

/// Node/byte size of a value with the same caps as
/// [`check_value_size`], without charging the render budget.
/// Iterative with early exit so self-referential dicts built by
/// repeated `set $d "self" $d` cannot grow unbounded.
pub(crate) fn measure_value(value: &Value) -> Result<(usize, usize)> {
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
                for item in items {
                    stack.push((item, depth + 1));
                }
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
    Ok((nodes, bytes))
}

thread_local! {
    pub(crate) static FLOW: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; // 1=break 2=continue
    pub(crate) static EVAL_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static INCLUDE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Enclosing `range` bodies; `break`/`continue` outside one
    /// are parse errors in Go, not silent no-ops.
    pub(crate) static RANGE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Block scopes (if/with/range bodies): variable name ->
    /// value before its first declaration in the scope, restored
    /// on exit so `:=` inside a block does not leak (Go rules),
    /// while `=` reassignment of outer variables persists.
    pub(crate) static SCOPES: std::cell::RefCell<ScopeStack> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static VARS: std::cell::RefCell<std::collections::BTreeMap<String, Value>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
    /// Variables bound by reference to another absolute path
    /// (`$_ := set $d ...`, `$e := set $d ...`, range item vars):
    /// reads resolve through the target storage instead of
    /// holding a deep clone of the dict/list. This is the
    /// copy-on-write half of set/append loops: the destination
    /// is mutated in place and the result binding is a path,
    /// not a copy. A lazy variable has no VARS entry.
    pub(crate) static LAZY_VARS: std::cell::RefCell<BTreeMap<String, String>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
    /// Tracked (nodes, bytes) per variable mutated in place, so
    /// the size cap is enforced incrementally instead of
    /// walking the whole dict/list on every set/append.
    /// Invalidated by any non-in-place write to the variable.
    static VAR_SIZES: std::cell::RefCell<BTreeMap<String, (usize, usize)>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
    /// Variables mutated in place per include/tpl frame. Their
    /// final value is flushed into the write log once at frame
    /// exit instead of cloning the whole dict/list per write.
    static DIRTY_INPLACE: std::cell::RefCell<Vec<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Caller-frame LAZY_VARS/VAR_SIZES saved by begin_frame.
    /// Deferred root-alias syncs from in-place mutation:
    /// (root path, source variable). `$d := .Values.big` then
    /// `set $d ...` in a loop otherwise clones the whole dict
    /// into the root on every iteration; the sync is flushed
    /// once before the next root read/write or frame exit.
    static PENDING_ROOT_SYNCS: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static SAVED_LAZY_SIZES: std::cell::RefCell<Vec<LazySizes>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn lazy_target(name: &str) -> Option<String> {
    LAZY_VARS.with(|l| l.borrow().get(name).cloned())
}

fn clear_lazy(name: &str) {
    LAZY_VARS.with(|l| {
        l.borrow_mut().remove(name);
    });
}

fn invalidate_size(name: &str) {
    VAR_SIZES.with(|sizes| {
        sizes.borrow_mut().remove(name);
    });
}

fn clear_dirty(name: &str) {
    DIRTY_INPLACE.with(|d| {
        if let Some(top) = d.borrow_mut().last_mut() {
            top.remove(name);
        }
    });
}

/// Current binding state of a variable, for scope save.
pub(crate) fn saved_var_state(name: &str) -> SavedVar {
    if let Some(target) = lazy_target(name) {
        return SavedVar::Lazy(target);
    }
    match VARS.with(|v| v.borrow().get(name).cloned()) {
        Some(value) => SavedVar::Value(value),
        None => SavedVar::Absent,
    }
}

pub(crate) fn restore_saved_var(name: &str, saved: SavedVar) {
    flush_pending_for(name);
    invalidate_size(name);
    clear_dirty(name);
    match saved {
        SavedVar::Absent => {
            clear_lazy(name);
            VARS.with(|v| {
                v.borrow_mut().remove(name);
            });
        }
        SavedVar::Value(value) => {
            clear_lazy(name);
            VARS.with(|v| {
                v.borrow_mut().insert(name.to_string(), value);
            });
        }
        SavedVar::Lazy(target) => {
            VARS.with(|v| {
                v.borrow_mut().remove(name);
            });
            LAZY_VARS.with(|l| {
                l.borrow_mut().insert(name.to_string(), target);
            });
        }
    }
}

/// Bind `name` by reference to absolute `target` path without
/// cloning the referenced value. Caller handles alias
/// registration and scope saving.
pub(crate) fn bind_lazy(name: &str, target: &str) {
    flush_pending_for(name);
    invalidate_size(name);
    VARS.with(|v| {
        v.borrow_mut().remove(name);
    });
    LAZY_VARS.with(|l| {
        l.borrow_mut().insert(name.to_string(), target.to_string());
    });
}

/// Clear lazy/size/dirty state (top-level render reset).
/// Flush deferred root-alias syncs (see PENDING_ROOT_SYNCS).
pub(crate) fn flush_pending_root_syncs() {
    let pending: Vec<(String, String)> =
        PENDING_ROOT_SYNCS.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for (root_path, var) in pending {
        if let Some(value) = get_var(&var) {
            write_path(&root_path, value);
        }
    }
}

fn defer_root_sync(root_path: &str, var: &str) {
    PENDING_ROOT_SYNCS.with(|p| {
        let mut pending = p.borrow_mut();
        pending.retain(|(path, _)| path != root_path);
        pending.push((root_path.to_string(), var.to_string()));
    });
}

fn flush_pending_for(name: &str) {
    let needed = PENDING_ROOT_SYNCS.with(|p| p.borrow().iter().any(|(_, var)| var == name));
    if needed {
        flush_pending_root_syncs();
    }
}

pub(crate) fn reset_lazy_state() {
    PENDING_ROOT_SYNCS.with(|p| p.borrow_mut().clear());
    LAZY_VARS.with(|l| l.borrow_mut().clear());
    VAR_SIZES.with(|sizes| sizes.borrow_mut().clear());
    DIRTY_INPLACE.with(|d| d.borrow_mut().clear());
    SAVED_LAZY_SIZES.with(|saved| saved.borrow_mut().clear());
}

/// Clear every per-render thread-local after a panic unwinds
/// through a top-level render. Renders run on the shared
/// blocking pool: without this, the next chart on this thread
/// would inherit the panicked chart's variables/root (values
/// included) and a permanently elevated render depth.
/// Best-effort (`try_borrow_mut`): the panic may have happened
/// while one of these was borrowed, and a second panic here
/// would abort the process.
pub(crate) fn reset_render_state() {
    macro_rules! clear {
        ($slot:expr) => {
            $slot.with(|c| {
                if let Ok(mut v) = c.try_borrow_mut() {
                    v.clear();
                }
            })
        };
    }
    clear!(ALIASES);
    clear!(CTX_PATH);
    clear!(WRITE_LOG);
    clear!(DECLARED);
    clear!(SAVED_FRAMES);
    clear!(SCOPES);
    clear!(SAVED_SCOPES);
    clear!(VARS);
    ROOT_OVERRIDE.with(|r| {
        if let Ok(mut v) = r.try_borrow_mut() {
            *v = None;
        }
    });
    TEMPLATE_OVERRIDE.with(|r| {
        if let Ok(mut v) = r.try_borrow_mut() {
            *v = None;
        }
    });
    FRAME_DEPTH.with(|d| d.set(0));
    EVAL_DEPTH.with(|d| d.set(0));
    INCLUDE_DEPTH.with(|d| d.set(0));
    FLOW.with(|f| f.set(0));
    RANGE_DEPTH.with(|d| d.set(0));
    SYNTHETIC.with(|d| d.set(0));
    reset_lazy_state();
}

pub(crate) fn set_var(name: &str, value: Value) {
    flush_pending_for(name);
    clear_lazy(name);
    invalidate_size(name);
    clear_dirty(name);
    VARS.with(|v| v.borrow_mut().insert(name.to_string(), value));
}

pub(crate) fn take_var(name: &str) -> Option<Value> {
    flush_pending_for(name);
    invalidate_size(name);
    clear_dirty(name);
    if let Some(target) = lazy_target(name) {
        clear_lazy(name);
        return read_path(&target);
    }
    VARS.with(|v| v.borrow_mut().remove(name))
}

#[cfg(test)]
pub(crate) fn declared_var(expr: &str) -> Option<String> {
    let (var, _) = expr.split_once(":=")?;
    let var = var.trim();
    if crate::helm::render::valid_var_name(var) {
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
    if let Some(target) = lazy_target(name)
        && target != name
    {
        return read_path(&target);
    }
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
    /// Per-file `.Template` for the top-level render: updating it
    /// in the shared root would deep-clone all values per
    /// template file via Rc::make_mut (#107 perf).
    pub(crate) static TEMPLATE_OVERRIDE: std::cell::RefCell<Option<Value>> =
        const { std::cell::RefCell::new(None) };
    pub(crate) static WRITE_LOG: std::cell::RefCell<Vec<(String, Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Bumped on every root (`$...`) write. Include/tpl compare
    /// generations instead of deep-comparing the whole root
    /// context (10+ MB on umbrella charts) to detect mutation.
    pub(crate) static ROOT_WRITE_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Live include/tpl/top frames. Write-log entries are only
    /// replayed into a caller frame, so top-level writes (depth
    /// 1) skip the log clone entirely.
    pub(crate) static FRAME_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

/// Register many alias pairs in one pass over the groups
/// (append containment: base[i] ~ list[i] for every i).
/// Union-find over pair endpoints plus existing groups that
/// share an endpoint; equivalent to repeated register_alias.
pub(crate) fn register_alias_pairs(pairs: &[(String, String)]) {
    if pairs.is_empty() {
        return;
    }
    ALIASES.with(|groups| {
        let mut groups = groups.borrow_mut();
        // Union-find keyed by path string.
        let mut parent: std::collections::HashMap<String, String> = Default::default();
        fn find(parent: &mut std::collections::HashMap<String, String>, x: &str) -> String {
            let mut root = x.to_string();
            while let Some(p) = parent.get(&root) {
                if p == &root {
                    break;
                }
                root = p.clone();
            }
            let mut cur = x.to_string();
            while let Some(p) = parent.get(&cur).cloned() {
                if p == root {
                    break;
                }
                parent.insert(cur, root.clone());
                cur = p;
            }
            root
        }
        let union = |parent: &mut std::collections::HashMap<String, String>, a: &str, b: &str| {
            // Both endpoints must be keys: merged groups are
            // built from parent.keys(), and a root that was only
            // ever a union target would otherwise vanish.
            parent.entry(a.to_string()).or_insert_with(|| a.to_string());
            parent.entry(b.to_string()).or_insert_with(|| b.to_string());
            let (ra, rb) = (find(parent, a), find(parent, b));
            if ra != rb {
                parent.insert(ra, rb);
            }
        };
        for (a, b) in pairs {
            if a != b {
                union(&mut parent, a, b);
            }
        }
        if parent.is_empty() {
            return;
        }
        // Absorb existing groups touching any endpoint.
        let endpoints: std::collections::HashSet<&str> =
            parent.keys().map(String::as_str).collect();
        let mut absorbed: Vec<std::collections::BTreeSet<String>> = Vec::new();
        groups.retain(|g| {
            if g.iter().any(|m| endpoints.contains(m.as_str())) {
                absorbed.push(g.clone());
                false
            } else {
                true
            }
        });
        for g in &absorbed {
            let mut iter = g.iter();
            if let Some(first) = iter.next() {
                for other in iter {
                    union(&mut parent, first, other);
                }
            }
        }
        let mut merged: std::collections::HashMap<String, std::collections::BTreeSet<String>> =
            Default::default();
        for path in parent.keys().cloned().collect::<Vec<_>>() {
            let root = find(&mut parent, &path);
            merged.entry(root).or_default().insert(path);
        }
        for g in absorbed {
            for member in g {
                let root = find(&mut parent, &member);
                merged.entry(root).or_default().insert(member);
            }
        }
        groups.extend(merged.into_values().filter(|g| g.len() > 1));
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
    // Borrow the alias groups once for the whole BFS; cloning
    // them per queue pop made this O(groups x queue).
    ALIASES.with(|g| {
        let groups = g.borrow();
        while let Some(cur) = queue.pop() {
            for group in groups.iter() {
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
    });
    out
}

/// Replacing dest[key] detaches aliases of the old dest.key storage.
pub(crate) fn detach_child(dest: &str, key: &str) {
    if ALIASES.with(|g| g.borrow().is_empty()) {
        return;
    }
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
    } else if path.starts_with("$[") {
        // Root list element: $[0] (range over a list dot/root).
        (None, &path[1..])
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

pub(crate) fn read_path(path: &str) -> Option<Value> {
    let (root, segs) = parse_abs(path)?;
    if root.is_none() {
        flush_pending_root_syncs();
    }
    if let Some(var) = &root
        && segs.is_empty()
        && let Some(target) = lazy_target(var)
        && target != *var
    {
        return read_path(&target);
    }
    if let Some(var) = &root
        && !segs.is_empty()
        && let Some(target) = lazy_target(var)
        && target != *var
    {
        // $e.sub where $e is lazy to $d / $list[0]: read through.
        let suffix = &path[var.len()..];
        return read_path(&format!("{target}{suffix}"));
    }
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
    flush_pending_root_syncs();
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
    let (root, segs) = parse_abs(path)?;
    if root.is_none() {
        flush_pending_root_syncs();
    }
    if let Some(var) = &root
        && let Some(target) = lazy_target(var)
        && target != *var
    {
        let suffix = &path[var.len()..];
        return read_path_checked(&format!("{target}{suffix}"));
    }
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
    flush_pending_root_syncs();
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
    let Some((root, segs)) = parse_abs(path) else {
        return;
    };
    match root {
        None => {
            flush_pending_root_syncs();
            ROOT_WRITE_GEN.with(|g| g.set(g.get().wrapping_add(1)));
            ROOT_OVERRIDE.with(|r| {
                let mut slot = r.borrow_mut();
                let rc = slot.get_or_insert_with(|| Rc::new(json!({})));
                write_into(Rc::make_mut(rc), &segs, value.clone());
            });
        }
        Some(var) => {
            if segs.is_empty() {
                // Whole-variable replace: no need to clone the
                // old value out just to overwrite it (set loops).
                set_var(&var, value.clone());
            } else {
                let mut cur = get_var(&var).unwrap_or(Value::Null);
                write_into(&mut cur, &segs, value.clone());
                set_var(&var, cur);
            }
        }
    }
    if FRAME_DEPTH.with(|d| d.get()) > 1 {
        WRITE_LOG.with(|log| log.borrow_mut().push((path.to_string(), value)));
    }
}

/// Write a mutated dict to its destination and every alias of it.
pub(crate) fn propagate_write(dest: &str, value: &Value) {
    for path in equivalent_paths(dest) {
        // Lazy variables read through their target storage;
        // writing a clone into them would defeat the binding
        // (and clear it). Their target is dest or an alias of
        // dest that is written directly.
        if !path.contains(['.', '[']) && lazy_target(&path).is_some() {
            continue;
        }
        write_path(&path, value.clone());
    }
}

/// Keys of the container at an absolute path, borrowed from
/// storage (range over a canonical path without cloning the
/// whole list/map first). `None` when the path does not
/// resolve to an array/object in backing storage.
pub(crate) fn container_keys(path: &str) -> Option<Vec<Value>> {
    let (root, segs) = parse_abs(path)?;
    if let Some(var) = &root
        && let Some(target) = lazy_target(var)
        && target != *var
    {
        let suffix = &path[var.len()..];
        return container_keys(&format!("{target}{suffix}"));
    }
    let keys_of = |cur: &Value| -> Option<Vec<Value>> {
        let mut cur = cur;
        for seg in &segs {
            cur = match seg {
                Seg::Field(f) => cur.get(f)?,
                Seg::Index(i) => cur.get(*i)?,
            };
        }
        match cur {
            Value::Array(items) => Some((0..items.len()).map(|i| json!(i)).collect()),
            Value::Object(map) => Some(map.keys().map(|k| Value::String(k.clone())).collect()),
            _ => None,
        }
    };
    match root {
        None => {
            flush_pending_root_syncs();
            ROOT_OVERRIDE.with(|r| r.borrow().as_ref().and_then(|cur| keys_of(cur)))
        }
        Some(var) => VARS.with(|v| v.borrow().get(&var).and_then(keys_of)),
    }
}

pub(crate) enum InplaceOp {
    Set {
        key: String,
        value: Value,
    },
    Unset {
        key: String,
    },
    Append {
        value: Value,
    },
    Merge {
        sources: Vec<Value>,
        overwrite: bool,
    },
}

/// Whether the container at an absolute path (`$d`, `$d.sub`,
/// `$.Values.x`, `$list[0]`) is an object/array in backing
/// storage, without cloning it.
pub(crate) fn path_is_object(path: &str) -> bool {
    with_path_ref(path, Value::is_object).unwrap_or(false)
}

pub(crate) fn path_is_array(path: &str) -> bool {
    with_path_ref(path, Value::is_array).unwrap_or(false)
}

/// Resolve lazy-variable prefix of a path to its storage path.
fn resolve_lazy_path(path: &str) -> String {
    if let Some((Some(var), _)) = parse_abs(path)
        && let Some(target) = lazy_target(&var)
        && target != var
    {
        return format!("{target}{}", &path[var.len()..]);
    }
    path.to_string()
}

fn navigate<'a>(mut cur: &'a Value, segs: &[Seg]) -> Option<&'a Value> {
    for seg in segs {
        cur = match seg {
            Seg::Field(f) => cur.get(f)?,
            Seg::Index(i) => cur.get(*i)?,
        };
    }
    Some(cur)
}

fn navigate_mut<'a>(mut cur: &'a mut Value, segs: &[Seg]) -> Option<&'a mut Value> {
    for seg in segs {
        cur = match seg {
            Seg::Field(f) => cur.get_mut(f)?,
            Seg::Index(i) => cur.get_mut(*i)?,
        };
    }
    Some(cur)
}

fn with_path_ref<T>(path: &str, f: impl FnOnce(&Value) -> T) -> Option<T> {
    let path = resolve_lazy_path(path);
    let (root, segs) = parse_abs(&path)?;
    match root {
        None => {
            flush_pending_root_syncs();
            ROOT_OVERRIDE.with(|r| {
                let slot = r.borrow();
                navigate(slot.as_ref()?, &segs).map(f)
            })
        }
        Some(var) => VARS.with(|v| {
            let vars = v.borrow();
            navigate(vars.get(&var)?, &segs).map(f)
        }),
    }
}

/// Mutate the container at `path` in place. Root paths bump
/// the root write generation; variable paths mark the root
/// variable dirty for include-frame flush.
fn with_path_mut<T>(path: &str, f: impl FnOnce(&mut Value) -> T) -> Option<T> {
    let path = resolve_lazy_path(path);
    let (root, segs) = parse_abs(&path)?;
    match root {
        None => {
            flush_pending_root_syncs();
            ROOT_WRITE_GEN.with(|g| g.set(g.get().wrapping_add(1)));
            ROOT_OVERRIDE.with(|r| {
                let mut slot = r.borrow_mut();
                let rc = slot.as_mut()?;
                navigate_mut(Rc::make_mut(rc), &segs).map(f)
            })
        }
        Some(var) => {
            let result = VARS.with(|v| {
                let mut vars = v.borrow_mut();
                navigate_mut(vars.get_mut(&var)?, &segs).map(f)
            });
            if result.is_some() {
                DIRTY_INPLACE.with(|d| {
                    if let Some(top) = d.borrow_mut().last_mut() {
                        top.insert(var.clone());
                    }
                });
                // A subpath write changes the root variable's
                // tracked size; the path's own tracked size is
                // maintained by the caller.
                if path != var {
                    invalidate_size(&var);
                }
            }
            result
        }
    }
}

fn merge_is_zero(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(b) => !*b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    }
}

/// Sprig merge into `dest` in place (dest-wins unless
/// overwrite; zero dest values fill from source). Only
/// source subtrees are cloned, never the destination.
fn merge_into_inplace(dest: &mut Value, src: &Value, overwrite: bool) {
    match (dest, src) {
        (Value::Object(out), Value::Object(b)) => {
            for (key, src_value) in b {
                match out.get_mut(key) {
                    Some(existing) if existing.is_object() && src_value.is_object() => {
                        merge_into_inplace(existing, src_value, overwrite);
                    }
                    Some(existing) if !overwrite && !merge_is_zero(existing) => {}
                    _ => {
                        out.insert(key.clone(), src_value.clone());
                    }
                }
            }
        }
        (dest, src) => *dest = src.clone(),
    }
}

/// Mutate the dict/list at absolute path `dest` in place:
/// no destination clone, no result clone, no whole-value
/// size walk. The size cap is enforced from the tracked
/// size plus the inserted/merged subtrees; aliases are
/// synced with one clone each (lazy aliases read through).
/// Returns the resolved destination path, or `None` when
/// `dest` does not hold a matching container (caller falls
/// back to the generic path, which produces the usual
/// error).
pub(crate) fn inplace_mutate(dest: &str, op: InplaceOp) -> Option<Result<String>> {
    let dest = resolve_lazy_path(dest);
    let want_object = !matches!(op, InplaceOp::Append { .. });
    let eligible = if want_object {
        path_is_object(&dest)
    } else {
        path_is_array(&dest)
    };
    if !eligible {
        return None;
    }
    Some(inplace_mutate_inner(dest, op))
}

fn inplace_mutate_inner(dest: String, op: InplaceOp) -> Result<String> {
    // Tracked size, measured once per path between
    // non-in-place writes.
    let (mut nodes, mut bytes) = match VAR_SIZES.with(|sizes| sizes.borrow().get(&dest).copied()) {
        Some(size) => size,
        None => with_path_ref(&dest, measure_value)
            .transpose()?
            .unwrap_or((0, 0)),
    };
    match &op {
        InplaceOp::Merge { sources, .. } => {
            // Size tracking by overestimate: tracked += source
            // sizes (dest-wins/overlap means actual growth is
            // less). Measuring touched keys before+after every
            // merge made merge loops O(N^2) in key count. Only
            // when the overestimate crosses the cap do we
            // re-measure the destination once and reset to the
            // true size; a merge that still crosses after that
            // is rejected before mutating.
            let mut inserted = (0usize, 0usize);
            for src in sources {
                let size = measure_value(src)?;
                inserted.0 += size.0;
                inserted.1 += size.1;
            }
            budget_charge(((inserted.0 + inserted.1) / 64 + 1) as u64)?;
            if nodes + inserted.0 > MAX_VALUE_NODES || bytes + inserted.1 > MAX_VALUE_BYTES {
                let (true_nodes, true_bytes) = with_path_ref(&dest, measure_value)
                    .transpose()?
                    .unwrap_or((0, 0));
                nodes = true_nodes;
                bytes = true_bytes;
                if nodes + inserted.0 > MAX_VALUE_NODES || bytes + inserted.1 > MAX_VALUE_BYTES {
                    bail!("error: template value too large");
                }
            }
            nodes += inserted.0;
            bytes += inserted.1;
            let overwrite = matches!(
                op,
                InplaceOp::Merge {
                    overwrite: true,
                    ..
                }
            );
            if ALIASES.with(|g| !g.borrow().is_empty()) {
                // Only keys with a registered alias child can
                // need detaching; scanning every source key
                // (and deduping with Vec::contains) made merge
                // loops O(keys^2) per iteration.
                let alias_paths: std::collections::HashSet<String> = ALIASES.with(|g| {
                    g.borrow()
                        .iter()
                        .flat_map(|group| group.iter().cloned())
                        .collect()
                });
                let prefix = format!("{dest}.");
                let bracket = format!("{dest}[");
                let mut keys: Vec<String> = Vec::new();
                for path in &alias_paths {
                    let rest = path
                        .strip_prefix(&prefix)
                        .or_else(|| path.strip_prefix(&bracket));
                    if let Some(rest) = rest {
                        let key = rest
                            .split(['.', '['])
                            .next()
                            .unwrap_or(rest)
                            .trim_matches('"')
                            .to_string();
                        if !key.is_empty() && !keys.contains(&key) {
                            keys.push(key);
                        }
                    }
                }
                for key in &keys {
                    if !sources.iter().any(|s| s.get(key).is_some()) {
                        continue;
                    }
                    let dest_wins = !overwrite
                        && with_path_ref(&join_field(&dest, key), |v| !merge_is_zero(v))
                            .unwrap_or(false);
                    if !dest_wins {
                        detach_child(&dest, key);
                    }
                }
            }
            let sources = match op {
                InplaceOp::Merge { sources, .. } => sources,
                _ => unreachable!(),
            };
            with_path_mut(&dest, |container| {
                for src in &sources {
                    merge_into_inplace(container, src, overwrite);
                }
            });
        }
        _ => {
            let inserted = match &op {
                InplaceOp::Set { value, .. } | InplaceOp::Append { value } => {
                    Some(measure_value(value)?)
                }
                _ => None,
            };
            let replaced = match &op {
                InplaceOp::Set { key, .. } | InplaceOp::Unset { key } => {
                    match with_path_ref(&join_field(&dest, key), measure_value).transpose()? {
                        Some((n, b)) => {
                            if matches!(op, InplaceOp::Unset { .. }) {
                                (n, b + key.len())
                            } else {
                                (n, b)
                            }
                        }
                        None => (0, 0),
                    }
                }
                _ => (0, 0),
            };
            if let Some((in_nodes, in_bytes)) = inserted {
                let key_bytes = match &op {
                    InplaceOp::Set { key, .. } if replaced.0 == 0 => key.len(),
                    _ => 0,
                };
                nodes = nodes.saturating_sub(replaced.0) + in_nodes;
                bytes = bytes.saturating_sub(replaced.1) + in_bytes + key_bytes;
                if nodes > MAX_VALUE_NODES || bytes > MAX_VALUE_BYTES {
                    bail!("error: template value too large");
                }
                budget_charge(((in_nodes + in_bytes) / 64 + 1) as u64)?;
            } else {
                nodes = nodes.saturating_sub(replaced.0);
                bytes = bytes.saturating_sub(replaced.1);
                budget_charge(1)?;
            }
            if let InplaceOp::Set { key, .. } | InplaceOp::Unset { key } = &op {
                detach_child(&dest, key);
            }
            with_path_mut(&dest, |container| match op {
                InplaceOp::Set { key, value } => {
                    if let Some(obj) = container.as_object_mut() {
                        obj.insert(key, value);
                    }
                }
                InplaceOp::Unset { key } => {
                    if let Some(obj) = container.as_object_mut() {
                        obj.remove(&key);
                    }
                }
                InplaceOp::Append { value } => {
                    if let Some(items) = container.as_array_mut() {
                        items.push(value);
                    }
                }
                InplaceOp::Merge { .. } => unreachable!(),
            });
        }
    }
    VAR_SIZES.with(|sizes| {
        sizes.borrow_mut().insert(dest.clone(), (nodes, bytes));
    });
    // Sync non-lazy aliases (one clone each, as before);
    // the common no-alias loop pays nothing here.
    if ALIASES.with(|g| !g.borrow().is_empty()) {
        let aliases: Vec<String> = equivalent_paths(&dest)
            .into_iter()
            .filter(|path| path != &dest)
            .filter(|path| path.contains(['.', '[']) || lazy_target(path).is_none())
            .collect();
        let mut value: Option<Value> = None;
        for path in aliases {
            if (path == "$" || path.starts_with("$."))
                && !dest.starts_with("$.")
                && dest != "$"
                && let Some((Some(var), segs)) = parse_abs(&dest)
                && segs.is_empty()
            {
                defer_root_sync(&path, &var);
            } else {
                let value = value.get_or_insert_with(|| read_path(&dest).unwrap_or(Value::Null));
                write_path(&path, value.clone());
            }
        }
    }
    Ok(dest)
}

pub(crate) fn begin_scope() {
    SCOPES.with(|scopes| scopes.borrow_mut().push(BTreeMap::new()));
}

pub(crate) fn end_scope() {
    let scope = SCOPES.with(|scopes| scopes.borrow_mut().pop());
    if let Some(scope) = scope {
        for (var, old) in scope {
            break_var_aliases(&var);
            restore_saved_var(&var, old);
        }
    }
}

pub(crate) fn declare_var(name: &str, value: Value) {
    SCOPES.with(|scopes| {
        if let Some(scope) = scopes.borrow_mut().last_mut()
            && !scope.contains_key(name)
        {
            scope.insert(name.to_string(), saved_var_state(name));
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
/// Bind `name` by reference to `target` (the result of an
/// in-place set/append on target, or a range item), with the
/// same scope-save and alias registration a value binding
/// would get, but no deep clone.
pub(crate) fn bind_lazy_var(name: &str, target: &str, declare: bool) {
    if name == target {
        return;
    }
    break_var_aliases(name);
    register_alias(name, target);
    if declare {
        SCOPES.with(|scopes| {
            if let Some(scope) = scopes.borrow_mut().last_mut()
                && !scope.contains_key(name)
            {
                scope.insert(name.to_string(), saved_var_state(name));
            }
        });
        DECLARED.with(|frames| {
            if let Some(frame) = frames.borrow_mut().last_mut() {
                frame.insert(name.to_string());
            }
        });
    }
    bind_lazy(name, target);
}

pub(crate) fn assign_var(var: &str, expr: &str, value: Value, declare: bool) {
    let alias = resolve_alias_expr(expr);
    if alias.as_deref() != Some(var) {
        break_var_aliases(var);
    }
    if let Some(alias) = alias
        && alias != var
    {
        register_alias(var, &alias);
    }
    register_containment(var, expr, &value);
    // Move, do not clone: assigning a big dict/list result
    // (set/append loops) deep-cloned it once more here.
    if declare {
        declare_var(var, value);
    } else {
        set_var(var, value);
    }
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
                register_containment(&child, v, value.get(&key).unwrap_or(&Value::Null));
            }
        }
        Some("list" | "tuple") => {
            for (i, v) in parts[1..].iter().enumerate() {
                let child = format!("{base}[{i}]");
                if let Some(alias) = resolve_alias_expr(v) {
                    register_alias(&child, &alias);
                }
                register_containment(&child, v, value.get(i).unwrap_or(&Value::Null));
            }
        }
        Some("append" | "mustAppend" | "push" | "mustPush") if parts.len() >= 3 => {
            let len = value.as_array().map(|a| a.len()).unwrap_or(0);
            if len == 0 {
                return;
            }
            // Only container elements can be mutated through an
            // alias; scalar elements need no alias registration.
            let has_containers = value
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v.is_object() || v.is_array()));
            if has_containers && let Some(list) = resolve_alias_expr(parts[1]) {
                // Batch: one register_alias per element rescans
                // every alias group, O(N^2) in append loops.
                let pairs: Vec<(String, String)> = (0..len - 1)
                    .map(|i| (format!("{base}[{i}]"), format!("{list}[{i}]")))
                    .collect();
                register_alias_pairs(&pairs);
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
/// Restore caller-frame lazy bindings / tracked sizes saved by
/// begin_frame. Replay writes after this invalidate sizes of
/// the variables they touch.
pub(crate) fn restore_lazy_sizes() {
    if let Some((lazy, sizes)) = SAVED_LAZY_SIZES.with(|saved| saved.borrow_mut().pop()) {
        LAZY_VARS.with(|l| *l.borrow_mut() = lazy);
        VAR_SIZES.with(|s| *s.borrow_mut() = sizes);
    }
}

/// Top-level render frame teardown counterpart to end_frame
/// for the lazy/size/dirty state (render.rs restores VARS and
/// the other stacks itself).
pub(crate) fn finish_top_frame() {
    flush_pending_root_syncs();
    DIRTY_INPLACE.with(|d| {
        d.borrow_mut().pop();
    });
    restore_lazy_sizes();
}

pub(crate) fn begin_frame() -> (BTreeMap<String, Value>, usize) {
    flush_pending_root_syncs();
    FRAME_DEPTH.with(|d| d.set(d.get() + 1));
    DECLARED.with(|frames| frames.borrow_mut().push(Default::default()));
    // Included templates declare in their own scope stack; the
    // caller's block scopes must not record their declarations.
    SAVED_SCOPES.with(|saved| {
        saved
            .borrow_mut()
            .push(SCOPES.with(|scopes| std::mem::take(&mut *scopes.borrow_mut())))
    });
    let saved = VARS.with(|v| std::mem::take(&mut *v.borrow_mut()));
    // Lazy bindings and tracked sizes name caller-frame
    // variables; the callee starts with neither.
    SAVED_LAZY_SIZES.with(|saved| {
        saved.borrow_mut().push((
            LAZY_VARS.with(|l| std::mem::take(&mut *l.borrow_mut())),
            VAR_SIZES.with(|sizes| std::mem::take(&mut *sizes.borrow_mut())),
        ))
    });
    DIRTY_INPLACE.with(|d| d.borrow_mut().push(Default::default()));
    // Caller variables known to the callee include lazy ones.
    let mut known: std::collections::BTreeSet<String> = saved.keys().cloned().collect();
    SAVED_LAZY_SIZES.with(|saved| {
        if let Some((lazy, _)) = saved.borrow().last() {
            known.extend(lazy.keys().cloned());
        }
    });
    SAVED_FRAMES.with(|frames| frames.borrow_mut().push(known));
    let mark = WRITE_LOG.with(|log| log.borrow().len());
    (saved, mark)
}

pub(crate) fn end_frame(saved: BTreeMap<String, Value>, mark: usize) {
    flush_pending_root_syncs();
    FRAME_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    SAVED_SCOPES.with(|saved| {
        if let Some(scopes) = saved.borrow_mut().pop() {
            SCOPES.with(|current| *current.borrow_mut() = scopes);
        }
    });
    let declared = DECLARED
        .with(|frames| frames.borrow_mut().pop())
        .unwrap_or_default();
    let mut entries: Vec<(String, Value)> = WRITE_LOG.with(|log| {
        let mut log = log.borrow_mut();
        let start = mark.min(log.len());
        log.drain(start..).collect()
    });
    // Flush in-place mutations once, with their final value,
    // after any logged intermediate writes to the same path.
    let dirty = DIRTY_INPLACE
        .with(|d| d.borrow_mut().pop())
        .unwrap_or_default();
    for var in dirty {
        if let Some(value) = get_var(&var) {
            entries.push((var, value));
        }
    }
    VARS.with(|v| *v.borrow_mut() = saved);
    restore_lazy_sizes();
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
    /// Per-render lookup cache: charts commonly look up the
    /// same object from many templates/subcharts; each miss
    /// is a discovery+GET/LIST round trip. Cleared whenever
    /// a callback is installed or restored, so it never
    /// outlives one render. Errors are not cached.
    static LOOKUP_CACHE: std::cell::RefCell<
        std::collections::HashMap<(String, String, String, String), Value>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Install `lookup` on this thread until the guard drops,
/// restoring any previous callback (nested renders).
pub(crate) struct LookupGuard(Option<LookupFn>);

pub(crate) fn install_lookup(lookup: Option<LookupFn>) -> LookupGuard {
    LOOKUP_CACHE.with(|c| c.borrow_mut().clear());
    LookupGuard(LOOKUP_FN.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), lookup)))
}

impl Drop for LookupGuard {
    fn drop(&mut self) {
        LOOKUP_CACHE.with(|c| c.borrow_mut().clear());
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
    let key = (
        api_version.to_string(),
        kind.to_string(),
        namespace.to_string(),
        name.to_string(),
    );
    if let Some(hit) = LOOKUP_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(Ok(hit));
    }
    let result = lookup(api_version, kind, namespace, name);
    if let Ok(value) = &result {
        LOOKUP_CACHE.with(|c| {
            let mut cache = c.borrow_mut();
            // Bound: a chart generating unbounded distinct
            // lookups must not grow this without limit.
            if cache.len() < 1024 {
                cache.insert(key, value.clone());
            }
        });
    }
    Some(result)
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
    fn register_alias_pairs_merges_groups() {
        ALIASES.with(|a| a.borrow_mut().clear());
        register_alias("$a", "$b");
        register_alias_pairs(&[
            ("$b".into(), "$c".into()),
            ("$d".into(), "$e".into()),
            ("$e".into(), "$f".into()),
        ]);
        let mut abc = equivalent_paths("$a");
        abc.sort();
        assert_eq!(abc, ["$a", "$b", "$c"]);
        let mut def = equivalent_paths("$d");
        def.sort();
        assert_eq!(def, ["$d", "$e", "$f"]);
        ALIASES.with(|a| a.borrow_mut().clear());
    }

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
