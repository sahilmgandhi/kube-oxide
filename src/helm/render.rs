// SPDX-License-Identifier: Apache-2.0
//! Renderer: template execution (split from helm.rs, #87).

use super::*;

/// Register every define in a node tree, including defines
/// nested in if/with/range bodies: Go registers defines at parse
/// time, so a define in a branch that does not execute (or after
/// its first include) still exists.
pub(crate) fn valid_var_name(var: &str) -> bool {
    var.len() > 1
        && var.starts_with('$')
        && var[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn collect_defines(nodes: &[Node], defines: &mut BTreeMap<String, Rc<Vec<Node>>>) {
    for node in nodes {
        match node {
            Node::Define { name, body } => {
                defines.insert(name.clone(), Rc::new(body.clone()));
            }
            Node::BlockDefault { name, body } => {
                // A define override wins over the block default
                // regardless of collection order (#151).
                defines
                    .entry(name.clone())
                    .or_insert_with(|| Rc::new(body.clone()));
            }
            Node::If { then, els, .. }
            | Node::Range {
                body: then, els, ..
            }
            | Node::With {
                body: then, els, ..
            } => {
                collect_defines(then, defines);
                collect_defines(els, defines);
            }
            _ => {}
        }
    }
}

/// Split `$v = expr` / `$i, $v = expr` (assignment, not `==` or
/// `:=`): the left side must be only variable names and commas.
pub(crate) fn split_assignment(expr: &str) -> Option<(&str, &str)> {
    let (vars, rest) = expr.split_once('=')?;
    if rest.starts_with('=') || vars.ends_with(':') {
        return None;
    }
    let vars = vars.trim();
    if vars.is_empty()
        || !vars
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '$' | '_' | ',' | ' ' | '\t'))
        || !vars.starts_with('$')
    {
        return None;
    }
    Some((vars, rest))
}

/// One `range` iteration: key, element, and the element's
/// absolute value path when it aliases chart values.
struct RangeEntry {
    key: Value,
    /// Element clone, only for scalars / entries with no
    /// backing storage. Container elements are read from
    /// `item_abs` storage per iteration instead of cloning
    /// every element up front.
    item: Option<Value>,
    item_abs: Option<String>,
}

/// Parsed `range` header plus its collected entries.
struct RangeItems {
    vars: Vec<String>,
    assign: bool,
    entries: Vec<RangeEntry>,
    synthetic: Option<String>,
    /// Evaluated source, retained as the fallback element
    /// source when backing storage no longer resolves an
    /// entry (deleted mid-iteration). `None` for canonical
    /// paths, whose source was never cloned.
    source: Option<Value>,
}

impl Renderer {
    #[cfg(test)]
    pub fn new(chart: &Chart) -> Self {
        Self::new_with_values(chart, &chart.values)
    }

    pub fn new_with_values(chart: &Chart, values: &Value) -> Self {
        Self::new_with_values_shared(chart, values, None)
    }

    /// Renderer sharing the parent chart's template namespace:
    /// Helm parses parent, sibling, and subchart templates into
    /// one namespace, so a subchart may `include` a parent define
    /// (kyverno's crds subchart calling `kyverno.labels.common`,
    /// #113). Shared defines win collisions, matching the parent
    /// renderer's own view.
    pub fn new_with_values_shared(
        chart: &Chart,
        values: &Value,
        shared: Option<SharedTemplates>,
    ) -> Self {
        Self::new_with_values_shared_prepared(chart, values, shared, None)
    }

    /// Like `new_with_values_shared`, but the caller already
    /// loaded the subchart tree (prepare_subcharts): collect
    /// templates from those charts instead of re-loading every
    /// subchart from disk (and re-extracting .tgz subcharts) at
    /// every nesting level.
    pub fn new_with_values_shared_prepared(
        chart: &Chart,
        values: &Value,
        shared: Option<SharedTemplates>,
        prepared: Option<&[&Chart]>,
    ) -> Self {
        let mut files = BTreeMap::new();
        match prepared {
            Some(charts) => {
                for prepared_chart in charts {
                    for (path, content) in &prepared_chart.templates {
                        if files.len() > 20_000 {
                            break;
                        }
                        files.insert(format!("{}/{path}", prepared_chart.name), content.clone());
                        files.entry(path.clone()).or_insert_with(|| content.clone());
                    }
                }
            }
            None => Self::collect_files(chart, values, &mut files, 0),
        }
        let (shared_defines, shared_files) = shared.unwrap_or_default();
        // Parse each unique template body once: collect_files keys
        // every file twice (bare + chart-prefixed) for include lookup.
        // Keyed by full content: a bare 64-bit hash key would let
        // a crafted chart render one template in place of another
        // on a hash collision.
        let mut by_content: std::collections::HashMap<String, Rc<Vec<Node>>> =
            std::collections::HashMap::new();
        let mut parsed_files: BTreeMap<String, Rc<Vec<Node>>> = BTreeMap::new();
        for (path, content) in &files {
            // Chart-prefixed paths already parsed by the parent
            // renderer: reuse instead of re-tokenizing the whole
            // tree per subchart. Bare paths are not reused: the
            // parent's bare path is a different chart's file.
            if !path.starts_with("templates/")
                && let Some(nodes) = shared_files.get(path)
            {
                parsed_files.insert(path.clone(), Rc::clone(nodes));
                continue;
            }
            let nodes = by_content.entry(content.clone()).or_insert_with(|| {
                let tokens = tokenize(content);
                let mut pos = 0;
                let (nodes, terminator) = parse_nodes(&tokens, &mut pos);
                Rc::new(match terminator {
                    Some(term) => vec![Node::Action(format!("fail \"unexpected {term}\""))],
                    None => nodes,
                })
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
            collect_defines(nodes, &mut defines);
        }
        for (name, body) in shared_defines {
            defines.insert(name, body);
        }
        for (path, nodes) in shared_files {
            parsed_files.entry(path).or_insert(nodes);
        }
        Self {
            defines: std::cell::RefCell::new(defines),
            parsed_files,
            ast_cache: Default::default(),
            root_override: Default::default(),
            missing_no_value: false,
        }
    }

    /// The shared template namespace to hand to subchart
    /// renderers (see `new_with_values_shared`).
    pub(crate) fn shared_templates(&self) -> SharedTemplates {
        (self.defines.borrow().clone(), self.parsed_files.clone())
    }

    /// Renderer for kubectl `-o go-template`: same engine, but a
    /// missing key prints `<no value>` like Go's default mode.
    pub fn go_template() -> Self {
        let mut renderer = Self::new_with_values(&Chart::default(), &json!({}));
        renderer.missing_no_value = true;
        renderer
    }

    pub(crate) fn collect_files(
        chart: &Chart,
        values: &Value,
        files: &mut BTreeMap<String, String>,
        depth: usize,
    ) {
        // Branching subcharts (many siblings, each with their own
        // charts/) must not multiply template loading without
        // bound; depth alone does not cap the total.
        if depth > 10 || files.len() > 20_000 {
            return;
        }
        for (path, content) in &chart.templates {
            if files.len() > 20_000 {
                return;
            }
            files.insert(format!("{}/{}", chart.name, path), content.clone());
            // Bare paths belong to the outermost chart that has them:
            // a subchart's templates/deployment.yaml (or _helpers.tpl)
            // must not overwrite the parent's (#72).
            files.entry(path.clone()).or_insert_with(|| content.clone());
        }
        let charts_dir = chart.dir.join("charts");
        {
            let subdirs = subchart_paths(&charts_dir, &chart.ignore);
            let sibling_bases: Vec<String> = subdirs.iter().map(|d| subchart_base(d)).collect();
            for subdir in &subdirs {
                if files.len() > 20_000 {
                    return;
                }
                if let Ok(subchart) = load_chart(subdir) {
                    // Same aggregate charge as prepare_subcharts:
                    // template-less siblings must not load free.
                    let loaded_bytes: usize = subchart
                        .templates
                        .iter()
                        .map(|(p, c)| p.len() + c.len())
                        .sum();
                    if budget_charge((loaded_bytes / 8) as u64 + 1_000).is_err() {
                        return;
                    }
                    // Disabled subcharts contribute no defines either:
                    // their _helpers.tpl must not shadow the parent's.
                    // Aliased dependencies key values by alias (#114);
                    // one entry backing two aliases (#150) counts
                    // as enabled if any alias is.
                    let Some((key, _)) =
                        subchart_instances(chart, &subchart, subdir, &sibling_bases)
                            .into_iter()
                            .find(|(key, _)| !dependency_disabled(chart, key, values))
                    else {
                        continue;
                    };
                    let sub_values =
                        merge_values(&subchart.values, values.get(&key).unwrap_or(&json!({})));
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
    pub(crate) fn render_file(&self, path: &str, ctx: &Value) -> Option<Result<String>> {
        let nodes = Rc::clone(self.parsed_files.get(path)?);
        Some(self.render_nodes_top(&nodes, ctx, Some("$".into())))
    }

    pub(crate) fn render_inner(
        &self,
        template: &str,
        ctx: &Value,
        ctx_abs: Option<String>,
    ) -> Result<String> {
        let cached = self.ast_cache.borrow().get(template).cloned();
        let nodes = match cached {
            Some(nodes) => nodes,
            None => {
                let tokens = tokenize(template);
                let mut pos = 0;
                let (parsed, terminator) = parse_nodes(&tokens, &mut pos);
                let nodes = Rc::new(match terminator {
                    Some(term) => vec![Node::Action(format!("fail \"unexpected {term}\""))],
                    None => parsed,
                });
                let mut cache = self.ast_cache.borrow_mut();
                // tpl strings can be values-generated per
                // iteration; do not cache without bound.
                if cache.len() > 1024 {
                    cache.clear();
                }
                cache.insert(template.to_string(), Rc::clone(&nodes));
                nodes
            }
        };
        collect_defines(&nodes, &mut self.defines.borrow_mut());
        self.render_nodes_top(&nodes, ctx, ctx_abs)
    }

    pub(crate) fn render_nodes_top(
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
        if depth > 50 {
            // Recursive tpl must error, not overflow the stack.
            RENDER_DEPTH.with(|d| d.set(d.get() - 1));
            bail!("error: template tpl depth exceeded");
        }
        let top = depth == 1;
        if top {
            budget_reset_render();
        }
        // break/continue state is per-template: a break inside
        // tpl must not truncate the caller or the next file.
        let saved_flow = FLOW.with(|f| f.replace(0));
        let saved_range_depth = RANGE_DEPTH.with(|d| d.replace(0));
        if top {
            ALIASES.with(|a| a.borrow_mut().clear());
            CTX_PATH.with(|c| c.borrow_mut().clear());
            WRITE_LOG.with(|l| l.borrow_mut().clear());
            DECLARED.with(|d| d.borrow_mut().clear());
            SAVED_FRAMES.with(|f| f.borrow_mut().clear());
            SCOPES.with(|scopes| scopes.borrow_mut().clear());
            SAVED_SCOPES.with(|saved| saved.borrow_mut().clear());
            FRAME_DEPTH.with(|d| d.set(0));
            reset_lazy_state();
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
        // `.Template.Name` is per template file; the reused root
        // (for $.Values mutations) must not pin the first file's
        // name for every later file (#114). It rides in a
        // thread-local override instead of Rc::make_mut on the
        // shared root, which deep-cloned every value per file
        // (#107 perf).
        let saved_template = Some(set_template_override(ctx.get("Template").cloned()));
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
        // Nested (tpl): dot is the new root `$`, not the caller's
        // canonical path for it (#138: that path may name a caller
        // variable the callee redeclares as a local).
        CTX_PATH.with(|c| {
            c.borrow_mut().push(if top {
                ctx_abs.clone()
            } else {
                Some("$".to_string())
            })
        });
        let root_gen = ROOT_WRITE_GEN.with(|g| g.get());
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.render_nodes(nodes, &effective, &effective, &mut out)
        })) {
            Ok(result) => result,
            Err(payload) => {
                // A panic (hostile chart hitting an unwrap /
                // overflow) must not poison this blocking-pool
                // thread for the next render: restore the
                // caller's root/depth, and at the top level
                // clear all per-render state before resuming.
                RENDER_DEPTH.with(|d| d.set(depth - 1));
                if top {
                    reset_render_state();
                } else {
                    ROOT_OVERRIDE.with(|r| *r.borrow_mut() = saved_root);
                    set_template_override(saved_template.flatten());
                    FLOW.with(|f| f.set(saved_flow));
                    RANGE_DEPTH.with(|d| d.set(saved_range_depth));
                }
                std::panic::resume_unwind(payload);
            }
        };
        // Deferred root-alias syncs must land before the
        // mutated root is captured for the next file / caller.
        flush_pending_root_syncs();
        CTX_PATH.with(|c| {
            c.borrow_mut().pop();
        });
        // Capture tpl root mutations before restoring the caller's
        // root; propagate after end_frame so the write lands in
        // the caller's frame even if the callee declared a local
        // with the same name as the caller's context variable.
        let mutated = if top {
            let mutated = ROOT_OVERRIDE.with(|r| r.borrow().clone());
            *self.root_override.borrow_mut() = mutated;
            VARS.with(|v| *v.borrow_mut() = saved);
            DECLARED.with(|d| {
                d.borrow_mut().pop();
            });
            SAVED_FRAMES.with(|f| {
                f.borrow_mut().pop();
            });
            // begin_frame pushed the caller's scopes; the top
            // level must pop them too or the stack grows by one
            // entry per rendered file, forever.
            SAVED_SCOPES.with(|saved| {
                saved.borrow_mut().pop();
            });
            finish_top_frame();
            FRAME_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
            None
        } else {
            let mutated = ROOT_OVERRIDE.with(|r| r.borrow().clone());
            remove_alias_paths(|p| p == "$");
            end_frame(saved, mark);
            mutated
        };
        ROOT_OVERRIDE.with(|r| *r.borrow_mut() = saved_root);
        if let (Some(mutated), Some(path)) = (mutated, &ctx_abs)
            && path != "$"
            && ROOT_WRITE_GEN.with(|g| g.get()) != root_gen
            && mutated.as_ref() != ctx
        {
            write_path(path, (*mutated).clone());
        }
        set_template_override(saved_template.flatten());
        FLOW.with(|f| f.set(saved_flow));
        RANGE_DEPTH.with(|d| d.set(saved_range_depth));
        RENDER_DEPTH.with(|d| d.set(d.get() - 1));
        result?;
        // Helm's final manifest pass replaces every "<no value>"
        // (including literal ones) with ""; include/tpl strings
        // keep it so checksums match upstream (#107).
        if top && !self.missing_no_value && out.contains("<no value>") {
            out = out.replace("<no value>", "");
        }
        Ok(out)
    }

    pub(crate) fn render_nodes(
        &self,
        nodes: &[Node],
        ctx: &Rc<Value>,
        root: &Value,
        out: &mut String,
    ) -> Result<()> {
        for node in nodes {
            if FLOW.with(|f| f.get()) != 0 {
                return Ok(());
            }
            budget_charge(1)?;
            if out.len() > MAX_TEMPLATE_OUTPUT {
                bail!("error: template output too large");
            }
            match node {
                Node::Text(text) => {
                    budget_charge((text.len() / 64) as u64)?;
                    out.push_str(text);
                }
                // Defines register at parse/collect time; executing
                // one must not overwrite an override (#151).
                Node::Define { .. } => {}
                Node::BlockDefault { name, body } => {
                    self.defines
                        .borrow_mut()
                        .entry(name.clone())
                        .or_insert_with(|| Rc::new(body.clone()));
                }
                Node::Action(action) => self.render_action(action, ctx, root, out)?,
                Node::If { cond, then, els } => self.render_if(cond, then, els, ctx, root, out)?,
                Node::Range { expr, body, els } => {
                    self.render_range(expr, body, els, ctx, root, out)?
                }
                Node::With { expr, body, els } => {
                    self.render_with(expr, body, els, ctx, root, out)?
                }
            }
        }
        Ok(())
    }

    fn render_action(
        &self,
        action: &str,
        ctx: &Rc<Value>,
        root: &Value,
        out: &mut String,
    ) -> Result<()> {
        if action.trim().is_empty() {
            bail!("error: missing value for action");
        }
        if action == "break" || action == "continue" {
            if RANGE_DEPTH.with(|d| d.get()) == 0 {
                bail!("error: {action} is not inside a range");
            }
            FLOW.with(|f| f.set(if action == "break" { 1 } else { 2 }));
            return Ok(());
        }
        if action.starts_with("/*") {
            return Ok(());
        }
        if let Some((var, expr)) = action.split_once(":=") {
            let var = var.trim();
            if var.starts_with('$') && valid_var_name(var) {
                if let Some(result) = self.try_inplace_statement(var, expr.trim(), true, ctx, root)
                {
                    return result;
                }
                let value = self.eval(expr.trim(), ctx, root)?;
                assign_var(var, expr.trim(), value, true);
                return Ok(());
            }
        }
        // reassignment: $d = expr (Go templates; not ==)
        if let Some((var, expr)) = split_assignment(action) {
            let var = var.trim();
            if var.starts_with('$') && var.contains('.') && !expr.starts_with('=') {
                bail!("error: cannot assign to field {var:?}");
            }
            if valid_var_name(var) && !expr.starts_with('=') {
                // Go: assignment to an undeclared
                // variable is a parse error.
                check_defined_var(var)?;
                if let Some(result) = self.try_inplace_statement(var, expr.trim(), false, ctx, root)
                {
                    return result;
                }
                let value = self.eval(expr.trim(), ctx, root)?;
                assign_var(var, expr.trim(), value, false);
                return Ok(());
            }
        }
        let value = self.eval(action, ctx, root)?;
        // Go renders nil as "<no value>"; Helm strips it only
        // from the final top-level manifest, so an `include`
        // (or tpl) string being hashed still contains it
        // (#107). Maps/slices print Go-style map[k:v]/[a b].
        let rendered = match &value {
            Value::Array(_) | Value::Object(_) => go_value_string(&value),
            Value::Null => "<no value>".into(),
            other => value_to_string(other),
        };
        budget_charge((rendered.len() / 64) as u64)?;
        out.push_str(&rendered);
        Ok(())
    }

    /// Statement-level `$_ := set $d "k" v` / `$l = append $l v`
    /// (and unset/push, piped-value forms): mutate the
    /// destination dict/list in place and bind the result by
    /// reference, instead of cloning the destination as an
    /// argument, cloning it again as the result, walking it
    /// for the size check, and cloning it into every alias —
    /// O(N^2) in building loops. `None` when the shape or
    /// destination does not qualify; the generic path then
    /// runs unchanged (including its errors).
    fn try_inplace_statement(
        &self,
        target: &str,
        expr: &str,
        declare: bool,
        ctx: &Rc<Value>,
        root: &Value,
    ) -> Option<Result<()>> {
        let stages = split_pipeline(expr);
        let last_stage = stages.last()?.trim();
        let parts = split_args(last_stage);
        let head = *parts.first()?;
        let is_set = matches!(head, "set" | "unset");
        let is_append = matches!(head, "append" | "mustAppend" | "push" | "mustPush");
        let is_merge = matches!(
            head,
            "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite"
        );
        if !is_set && !is_append && !is_merge {
            return None;
        }
        let piped = stages.len() > 1;
        // Destination must resolve to a container in backing
        // storage (plain var, $d.sub, $.Values.x, .sub via
        // ctx path); checked before evaluating any other
        // argument so ineligible shapes fall through with no
        // side effects.
        let dest = resolve_alias_expr(parts.get(1)?)?;
        // Redeclaring the destination itself needs the scope
        // save of its old value; keep the generic path.
        if declare && target == dest {
            return None;
        }
        let arity_ok = match (head, piped) {
            ("set", false) => parts.len() == 4,
            ("set", true) => parts.len() == 3,
            ("unset", false) => parts.len() == 3,
            ("unset", true) => parts.len() == 2,
            _ if is_merge => parts.len() >= 2 && (piped || parts.len() >= 3),
            (_, false) => parts.len() == 3,
            (_, true) => parts.len() == 2,
        };
        if !arity_ok {
            return None;
        }
        if (is_set || is_merge) && !path_is_object(&dest) {
            return None;
        }
        if is_append && !path_is_array(&dest) {
            return None;
        }
        Some(self.inplace_statement_inner(target, &dest, head, &parts, &stages, declare, ctx, root))
    }

    #[allow(clippy::too_many_arguments)]
    fn inplace_statement_inner(
        &self,
        target: &str,
        dest: &str,
        head: &str,
        parts: &[&str],
        stages: &[&str],
        declare: bool,
        ctx: &Rc<Value>,
        root: &Value,
    ) -> Result<()> {
        budget_charge(1)?;
        let piped_value = if stages.len() > 1 {
            Some(self.eval(&stages[..stages.len() - 1].join("|"), ctx, root)?)
        } else {
            None
        };
        let op = match head {
            "set" => {
                let key = self.eval_atom(parts[2], ctx, root)?;
                let Value::String(key) = key else {
                    bail!("error: set requires a dict, a string key, and a value");
                };
                let value = match piped_value {
                    Some(value) => value,
                    None => self.eval_atom(parts[3], ctx, root)?,
                };
                InplaceOp::Set { key, value }
            }
            "unset" => {
                let key = match piped_value {
                    Some(value) => value,
                    None => self.eval_atom(parts[2], ctx, root)?,
                };
                let Value::String(key) = key else {
                    bail!("error: unset requires a dict and a string key");
                };
                InplaceOp::Unset { key }
            }
            "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite" => {
                let mut sources: Vec<Value> = parts[2..]
                    .iter()
                    .map(|a| self.eval_atom(a, ctx, root))
                    .collect::<Result<_>>()?;
                if let Some(value) = piped_value {
                    sources.push(value);
                }
                if sources.is_empty() || !sources.iter().all(Value::is_object) {
                    bail!("error: {head} requires dict arguments");
                }
                InplaceOp::Merge {
                    sources,
                    overwrite: head.contains("Overwrite"),
                }
            }
            _ => {
                let value = match piped_value {
                    Some(value) => value,
                    None => self.eval_atom(parts[2], ctx, root)?,
                };
                InplaceOp::Append { value }
            }
        };
        // Containment: an inserted container aliased from
        // another path stays mutable through both names.
        let value_expr = match (head, stages.len() > 1) {
            ("set", false) => Some(parts[3]),
            ("set", true) => None,
            ("unset", _) => None,
            ("merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite", _) => None,
            (_, false) => Some(parts[2]),
            (_, true) => None,
        };
        let resolved = match inplace_mutate(dest, op) {
            Some(result) => result?,
            None => bail!("error: {head} destination is not a dict/list"),
        };
        if let Some(value_expr) = value_expr
            && let Some(alias) = resolve_alias_expr(value_expr)
        {
            match head {
                "set" => {
                    // Key was consumed by the op; re-derive the
                    // child path from the literal key when known.
                    if let Some(key) = literal_string(parts[2]) {
                        register_alias(&join_field(&resolved, &key), &alias);
                    }
                }
                _ => {
                    let len = container_keys(&resolved).map(|k| k.len()).unwrap_or(0);
                    if len > 0 {
                        register_alias(&format!("{resolved}[{}]", len - 1), &alias);
                    }
                }
            }
        }
        if target != resolved {
            bind_lazy_var(target, &resolved, declare);
        }
        Ok(())
    }

    fn render_if(
        &self,
        cond: &str,
        then: &[Node],
        els: &[Node],
        ctx: &Rc<Value>,
        root: &Value,
        out: &mut String,
    ) -> Result<()> {
        begin_scope();
        let value = self.eval_decl(cond, ctx, root);
        let result = match value {
            Ok(value) if truthy(&value) => self.render_nodes(then, ctx, root, out),
            Ok(_) => self.render_nodes(els, ctx, root, out),
            Err(e) => Err(e),
        };
        end_scope();
        result?;
        Ok(())
    }

    fn render_range_items(&self, expr: &str, ctx: &Rc<Value>, root: &Value) -> Result<RangeItems> {
        // `range $v := ...` declares; `range $v = ...`
        // assigns to an already-declared variable (the
        // value survives the range, as in Go).
        let (range_vars, range_expr, range_assign) =
            if let Some((vars, rest)) = expr.split_once(":=") {
                (
                    vars.split(',')
                        .map(|v| v.trim().to_string())
                        .collect::<Vec<_>>(),
                    rest.trim().to_string(),
                    false,
                )
            } else if let Some((vars, rest)) = split_assignment(expr) {
                (
                    vars.split(',')
                        .map(|v| v.trim().to_string())
                        .collect::<Vec<_>>(),
                    rest.trim().to_string(),
                    true,
                )
            } else {
                (Vec::new(), expr.to_string(), false)
            };
        if range_vars.len() > 2 || range_vars.iter().any(|v| !valid_var_name(v)) {
            bail!("error: invalid range variables {range_vars:?}");
        }
        if range_assign {
            for var in &range_vars {
                check_defined_var(var)?;
            }
        }
        // Canonical path to a container in backing storage
        // ($list, $.Values.items, .items): collect keys only,
        // without cloning the whole list/map as the range
        // value (and again into a synthetic variable).
        // Dot-derived bases are only authoritative when they
        // resolve to the root: a callee may shadow the caller
        // variable named by the ctx path (#138), in which case
        // storage holds the callee's local, not dot.
        if let Some(base) = canonical_path(&range_expr)
            && (!range_expr.starts_with('.') || base == "$" || base.starts_with("$."))
            && let Some(keys) = container_keys(&base)
        {
            let item_count = keys.len() as u64;
            budget_charge(item_count)?;
            if item_count > 1_000_000 {
                bail!("error: template render budget exceeded");
            }
            let entries = keys
                .into_iter()
                .map(|key| {
                    let item_abs = match &key {
                        Value::Number(i) => format!("{base}[{i}]"),
                        Value::String(k) => join_field(&base, k),
                        _ => base.clone(),
                    };
                    RangeEntry {
                        key,
                        item: None,
                        item_abs: Some(item_abs),
                    }
                })
                .collect();
            return Ok(RangeItems {
                vars: range_vars,
                assign: range_assign,
                entries,
                synthetic: None,
                source: None,
            });
        }
        let value = self.eval(&range_expr, ctx, root)?;
        // Item storage: $list[i] / $.Values.items[i] /
        // $map.key, so set $item / set . propagates.
        let (base, synthetic) = if value.is_array() || value.is_object() {
            ctx_for(&range_expr, &value)
        } else {
            (None, None)
        };
        // Charge for building + walking the item list
        // before collecting it: an empty-body nested
        // range visits no nodes, so node charges alone
        // would not bound it.
        // Go templates range over slices, maps,
        // strings (byte index + rune), and integers;
        // nil takes the else branch. Anything else is
        // an execution error, not an empty range.
        if !matches!(
            value,
            Value::Array(_) | Value::Object(_) | Value::String(_) | Value::Null
        ) && value.as_i64().is_none()
        {
            cleanup_synthetic(&synthetic);
            bail!("error: range can't iterate over {value}");
        }
        let item_count = match &value {
            Value::Number(n) => n.as_i64().unwrap_or(0).max(0) as u64,
            Value::Array(items) => items.len() as u64,
            Value::Object(map) => map.len() as u64,
            Value::String(text) => text.chars().count() as u64,
            _ => 0,
        };
        if let Err(e) = budget_charge(item_count) {
            cleanup_synthetic(&synthetic);
            return Err(e);
        }
        // Per-iteration charges (250) mean a range
        // this large can never finish within budget;
        // error instead of silently truncating it
        // (range 200000 used to stop at 100000) or
        // collecting tens of millions of items first.
        if item_count > 1_000_000 {
            cleanup_synthetic(&synthetic);
            bail!("error: template render budget exceeded");
        }
        let entries = Self::render_range_collect(&value, base.as_ref());
        Ok(RangeItems {
            vars: range_vars,
            assign: range_assign,
            entries,
            synthetic,
            source: Some(value),
        })
    }

    fn render_range_collect(value: &Value, base: Option<&String>) -> Vec<RangeEntry> {
        // Container elements with backing storage are read
        // from storage per iteration; cloning every element
        // here (then again per iteration) was O(N) deep
        // clones before the body even ran.
        let entry = |key: Value, item: &Value, item_abs: Option<String>| RangeEntry {
            key,
            item: if item_abs.is_some() && (item.is_object() || item.is_array()) {
                None
            } else {
                Some(item.clone())
            },
            item_abs,
        };
        match value {
            Value::Number(n) => (0..n.as_i64().unwrap_or(0).max(0))
                .map(|i| RangeEntry {
                    key: json!(i),
                    item: Some(json!(i)),
                    item_abs: None,
                })
                .collect(),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(i, v)| entry(json!(i), v, base.map(|b| format!("{b}[{i}]"))))
                .collect(),
            Value::Object(map) => map
                .iter()
                .map(|(k, v)| entry(Value::String(k.clone()), v, base.map(|b| join_field(b, k))))
                .collect(),
            // Go: key is the byte offset, element the
            // rune (an integer code point).
            Value::String(text) => text
                .char_indices()
                .map(|(i, c)| RangeEntry {
                    key: json!(i),
                    item: Some(json!(c as u32)),
                    item_abs: None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn render_range(
        &self,
        expr: &str,
        body: &[Node],
        els: &[Node],
        ctx: &Rc<Value>,
        root: &Value,
        out: &mut String,
    ) -> Result<()> {
        let RangeItems {
            vars: range_vars,
            assign: range_assign,
            entries: items,
            synthetic,
            source,
        } = self.render_range_items(expr, ctx, root)?;
        let mut result = Ok(());
        if items.is_empty() {
            begin_scope();
            result = self.render_nodes(els, ctx, root, out);
            end_scope();
        }
        for RangeEntry {
            key,
            item,
            item_abs,
        } in &items
        {
            if result.is_err() {
                break;
            }
            // Per-iteration scope/alias work is real
            // even with an empty body. 250 (not 50):
            // at 50 a 100^5 nested range burned the
            // whole chart budget only after ~1M slow
            // iterations (fuzz timeout); 250 caps a
            // chart at ~200k iterations total.
            if let Err(e) = budget_charge(250) {
                result = Err(e);
                break;
            }
            // fresh copy: an earlier iteration may have
            // mutated this item through an alias
            let item = item_abs
                .as_ref()
                .and_then(|abs| read_path(abs))
                .or_else(|| item.clone())
                .or_else(|| {
                    // Backing storage no longer resolves the
                    // entry (deleted mid-iteration): fall back
                    // to the evaluated source snapshot.
                    source.as_ref().and_then(|src| match key {
                        Value::Number(i) => i.as_u64().and_then(|i| src.get(i as usize).cloned()),
                        Value::String(k) => src.get(k).cloned(),
                        _ => None,
                    })
                })
                .unwrap_or(Value::Null);
            begin_scope();
            let bind = |var: &str, value: Value| {
                break_var_aliases(var);
                if range_assign {
                    set_var(var, value);
                } else {
                    declare_var(var, value);
                }
            };
            // Container element with backing storage: bind the
            // variable by reference instead of cloning the
            // element a second time (dot already holds one).
            let bind_item = |var: &str| {
                if let Some(abs) = item_abs
                    && (item.is_object() || item.is_array())
                {
                    bind_lazy_var(var, abs, !range_assign);
                } else {
                    bind(var, item.clone());
                    if let Some(abs) = item_abs {
                        register_alias(var, abs);
                    }
                }
            };
            if range_vars.len() == 2 {
                bind(&range_vars[0], key.clone());
                bind_item(&range_vars[1]);
            } else if range_vars.len() == 1 {
                // Go templates: one variable is the element
                // value, not the index/key (#72).
                bind_item(&range_vars[0]);
            }
            CTX_PATH.with(|c| c.borrow_mut().push(item_abs.clone()));
            RANGE_DEPTH.with(|d| d.set(d.get() + 1));
            result = self.render_nodes(body, &Rc::new(item), root, out);
            RANGE_DEPTH.with(|d| d.set(d.get() - 1));
            end_scope();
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
        Ok(())
    }

    fn render_with(
        &self,
        expr: &str,
        body: &[Node],
        els: &[Node],
        ctx: &Rc<Value>,
        root: &Value,
        out: &mut String,
    ) -> Result<()> {
        begin_scope();
        let value = match self.eval_decl(expr, ctx, root) {
            Ok(v) => v,
            Err(e) => {
                end_scope();
                return Err(e);
            }
        };
        let result = if truthy(&value) {
            let inner_expr = match expr.split_once(":=") {
                Some((_, rest)) => rest.trim(),
                None => expr.trim(),
            };
            let (abs, synthetic) = ctx_for(inner_expr, &value);
            CTX_PATH.with(|c| c.borrow_mut().push(abs.clone()));
            let result = self.render_nodes(body, &Rc::new(value), root, out);
            CTX_PATH.with(|c| {
                c.borrow_mut().pop();
            });
            cleanup_synthetic(&synthetic);
            result
        } else {
            self.render_nodes(els, ctx, root, out)
        };
        end_scope();
        result?;
        Ok(())
    }

    pub(crate) fn eval_decl(&self, expr: &str, ctx: &Rc<Value>, root: &Value) -> Result<Value> {
        if let Some((var, rest)) = expr.split_once(":=") {
            let var = var.trim();
            if valid_var_name(var) {
                let value = self.eval(rest.trim(), ctx, root)?;
                assign_var(var, rest.trim(), value.clone(), true);
                return Ok(value);
            }
        }
        if let Some((var, rest)) = split_assignment(expr) {
            let var = var.trim();
            if valid_var_name(var) {
                check_defined_var(var)?;
                let value = self.eval(rest.trim(), ctx, root)?;
                assign_var(var, rest.trim(), value.clone(), false);
                return Ok(value);
            }
        }
        self.eval(expr, ctx, root)
    }

    pub(crate) fn eval(&self, expr: &str, ctx: &Rc<Value>, root: &Value) -> Result<Value> {
        let depth = EVAL_DEPTH.with(|d| {
            let v = d.get() + 1;
            d.set(v);
            v
        });
        if depth > 100 {
            EVAL_DEPTH.with(|d| d.set(d.get() - 1));
            bail!("error: template expression nested too deep");
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.eval_inner(expr, ctx, root)
        }));
        EVAL_DEPTH.with(|d| d.set(d.get() - 1));
        match result {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn eval_inner(&self, expr: &str, ctx: &Rc<Value>, root: &Value) -> Result<Value> {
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
                // Optional .field chain directly after the paren,
                // with the same deep-missing rules as a plain path:
                // `(dict).a` is nil, `(dict).a.b` errors like Helm.
                let mut fields: Vec<&str> = Vec::new();
                while let Some(field) = rest.strip_prefix('.') {
                    let len = field
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(field.len());
                    if len == 0 {
                        break;
                    }
                    fields.push(&field[..len]);
                    rest = field[len..].trim_start();
                }
                if !fields.is_empty() {
                    // Go ChainNode: a parenthesized nil short-
                    // circuits the whole chain to nil
                    // (`(.Values.a.missing).b.c` is nil, cert-
                    // manager #94), unlike unparenthesized
                    // `.Values.a.missing.b` or `(dict).a.b`.
                    cur = if cur.is_null() {
                        Value::Null
                    } else {
                        traverse_fields(&cur, &fields, expr)?
                    };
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
                if !fields.is_empty() {
                    // Method call with arguments, possibly piped:
                    // `(semver "1.2.3").Compare (semver "1.2.4") | quote`.
                    let stages = split_pipeline(expr);
                    if stages.len() > 1 {
                        let mut value = self.eval(stages[0].trim(), ctx, root)?;
                        for stage in &stages[1..] {
                            value = self.eval_call(stage.trim(), ctx, root, Some(value))?;
                        }
                        return Ok(value);
                    }
                    return self.eval_call(expr, ctx, root, None);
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

    pub(crate) fn render_include(
        &self,
        name: &str,
        inner_ctx: &Rc<Value>,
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
        let depth = INCLUDE_DEPTH.with(|d| {
            let v = d.get() + 1;
            d.set(v);
            v
        });
        if depth > 50 {
            INCLUDE_DEPTH.with(|d| d.set(d.get() - 1));
            bail!("error: template include depth exceeded");
        }
        // Depth caps recursion, not branching: a define that
        // includes the next define twice doubles work per level.
        // Frame setup also clones the variable map, so charge
        // well above one node per include.
        if let Err(e) = budget_charge(1_000) {
            INCLUDE_DEPTH.with(|d| d.set(d.get() - 1));
            return Err(e);
        }
        let mut out = String::new();
        let saved_flow = FLOW.with(|f| f.replace(0));
        // break/continue cannot cross a template boundary.
        let saved_range_depth = RANGE_DEPTH.with(|d| d.replace(0));
        let (saved, mark) = begin_frame();
        let (abs, synthetic) = ctx_for(ctx_expr, inner_ctx.as_ref());
        // Go rebinds `$` to the argument inside a named template
        // (#113: Bitnami common passes a dict and reads
        // `$.context.Values`; keeping the caller's root broke it).
        // `$` resolves through ROOT_OVERRIDE, so swap it (and the
        // per-file .Template override) for the include, unless the
        // argument already is the root (include "."), where
        // mutations must keep landing in the shared root.
        let _ = root;
        let saved_root = ROOT_OVERRIDE.with(|r| r.borrow().clone());
        // Pointer identity first: include "." / "$" passes the
        // root itself, and deep-comparing it per include was
        // O(root) on umbrella charts. Equality fallback keeps
        // distinct-but-equal contexts on the old path.
        let rebind = !saved_root
            .as_deref()
            .is_some_and(|r| std::ptr::eq(r, inner_ctx.as_ref()))
            && saved_root.as_deref() != Some(inner_ctx.as_ref());
        let saved_template = if rebind {
            ROOT_OVERRIDE.with(|r| {
                *r.borrow_mut() = Some(Rc::clone(inner_ctx));
            });
            Some(set_template_override(inner_ctx.get("Template").cloned()))
        } else {
            None
        };
        // Dot is `$` (the swapped root) when rebound, not the
        // caller's canonical path for the argument (#138: that
        // path may name a caller variable the callee redeclares).
        if rebind
            && let Some(abs) = &abs
            && abs != "$"
        {
            // Keep containment aliasing reachable from `$`
            // ($.inner ~ $__ctx.inner ~ caller dict).
            register_alias("$", abs);
        }
        CTX_PATH.with(|c| {
            c.borrow_mut().push(if rebind {
                Some("$".to_string())
            } else {
                abs.clone()
            })
        });
        let root_gen = ROOT_WRITE_GEN.with(|g| g.get());
        let result = self.render_nodes(&body, inner_ctx, inner_ctx, &mut out);
        CTX_PATH.with(|c| {
            c.borrow_mut().pop();
        });
        let mutated = if rebind {
            let mutated = ROOT_OVERRIDE.with(|r| r.borrow().clone());
            ROOT_OVERRIDE.with(|r| *r.borrow_mut() = saved_root);
            set_template_override(saved_template.flatten());
            mutated
        } else {
            None
        };
        if rebind {
            remove_alias_paths(|p| p == "$");
        }
        cleanup_synthetic(&synthetic);
        end_frame(saved, mark);
        // Propagate `$` mutations back to the caller's storage
        // when the argument has a canonical path. After
        // end_frame, so the write lands in the caller's frame
        // even if the callee declared a same-named local.
        if let (Some(mutated), Some(path)) = (mutated, &abs)
            && synthetic.is_none()
            && ROOT_WRITE_GEN.with(|g| g.get()) != root_gen
            && mutated.as_ref() != inner_ctx.as_ref()
        {
            write_path(path, (*mutated).clone());
        }
        FLOW.with(|f| f.set(saved_flow));
        RANGE_DEPTH.with(|d| d.set(saved_range_depth));
        INCLUDE_DEPTH.with(|d| d.set(d.get() - 1));
        result?;
        Ok(out)
    }

    pub(crate) fn eval_atom(&self, atom: &str, ctx: &Rc<Value>, root: &Value) -> Result<Value> {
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
        if atom.len() >= 3 && atom.starts_with('\'') && atom.ends_with('\'') {
            // Go character literal: a rune (integer code point).
            let inner = unescape_go_string(&atom[1..atom.len() - 1]);
            let mut chars = inner.chars();
            return match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(json!(c as u32)),
                _ => bail!("error: invalid character literal {atom:?}"),
            };
        }
        if atom.starts_with('.') || atom.starts_with('$') {
            check_defined_var(atom)?;
            return lookup(atom, ctx, root);
        }
        if let Some(number) = parse_go_number(atom) {
            return Ok(number);
        }
        match atom {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            "nil" => Ok(Value::Null),
            // Zero-arg functions used as arguments:
            // `date "2006" now`, `upper hello`.
            "now" | "uuidv4" | "hello" => self.eval_call(atom, ctx, root, None),
            "dict" => Ok(json!({})),
            "list" | "tuple" => Ok(json!([])),
            // A bare word argument is not a string literal in Go
            // templates: `upper foo` / `dict a 1` are parse errors,
            // and silently stringifying hides chart typos.
            _ => bail!("error: function \"{atom}\" not defined"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_render_state_clears_leaked_vars_and_root() {
        // Simulate a panic mid-render leaving state behind on
        // this (blocking-pool) thread.
        VARS.with(|v| {
            v.borrow_mut()
                .insert("$secret".to_string(), json!("hunter2"));
        });
        ROOT_OVERRIDE.with(|r| {
            *r.borrow_mut() = Some(Rc::new(json!({"Values": {"pw": "hunter2"}})));
        });
        EVAL_DEPTH.with(|d| d.set(7));
        INCLUDE_DEPTH.with(|d| d.set(3));
        reset_render_state();
        assert!(VARS.with(|v| v.borrow().is_empty()));
        assert!(ROOT_OVERRIDE.with(|r| r.borrow().is_none()));
        assert_eq!(EVAL_DEPTH.with(|d| d.get()), 0);
        assert_eq!(INCLUDE_DEPTH.with(|d| d.get()), 0);
        // The next render on this thread sees only its own ctx.
        let renderer = Renderer::new(&Chart::default());
        let out = renderer
            .render("hi {{ .Values.name }}", &json!({"Values": {"name": "web"}}))
            .unwrap();
        assert_eq!(out, "hi web");
    }

    #[test]
    fn render_substitutes_values() {
        let renderer = Renderer::new(&Chart::default());
        let out = renderer
            .render("hi {{ .Values.name }}", &json!({"Values": {"name": "web"}}))
            .unwrap();
        assert_eq!(out, "hi web");
    }
}
