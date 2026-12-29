// SPDX-License-Identifier: Apache-2.0
//! eval_call dispatch + Sprig function groups 1-2 (split from helm.rs, #87).

use super::*;

impl Renderer {
    pub(crate) fn eval_call(
        &self,
        expr: &str,
        ctx: &Rc<Value>,
        root: &Value,
        piped: Option<Value>,
    ) -> Result<Value> {
        let parts = split_args(expr);
        if parts.is_empty() {
            return Ok(piped.unwrap_or(Value::Null));
        }
        let head = parts[0];
        budget_charge(1)?;
        if let Some(value) = self.eval_call_early(head, &parts, ctx, root, &piped)? {
            return Ok(value);
        }
        // Generic (non-statement) set/unset/append/merge on a
        // destination in backing storage: mutate in place and
        // clone only the returned result, instead of cloning
        // the destination as an argument, again as the result,
        // walking it for the size check, and cloning it into
        // every alias in postprocess.
        if let Some(value) = self.eval_inplace_generic(head, &parts, ctx, root, &piped)? {
            return Ok(value);
        }
        let args: Vec<Value> = parts[1..]
            .iter()
            .map(|a| self.eval_atom(a, ctx, root))
            .collect::<Result<_>>()?;
        // Pipeline value is the last argument: `2 | set $d "b"`,
        // `$src | mergeOverwrite $dest`. eff_args reuses the args
        // allocation (args is its prefix) instead of deep-cloning
        // it: args can hold whole .Values subtrees, and cloning
        // them per call was the template hot path (#160 audit).
        let needs_eff = Self::eval_call_needs_eff(head);
        let args_len = args.len();
        let mut eff_args = args;
        if needs_eff && let Some(piped_value) = &piped {
            eff_args.push(piped_value.clone());
        }
        let eff_slice: &[Value] = if needs_eff { &eff_args } else { &[] };
        let null = Value::Null;
        let last: &Value = piped
            .as_ref()
            .or_else(|| {
                eff_args
                    .get(args_len.saturating_sub(1))
                    .filter(|_| args_len > 0)
            })
            .unwrap_or(&null);
        self.eval_call_charge(head, &eff_args[..args_len], eff_slice, last)?;
        let call = CallArgs {
            head,
            parts: &parts,
            args: &eff_args[..args_len],
            eff_args: eff_slice,
            last,
            piped: &piped,
            ctx,
            root,
        };
        // Method calls with arguments: `$v.Compare $other`,
        // `$files.Get "x"`, `(semver "1.0.0").SetPrerelease "a"`.
        // Only the first argument is read; pass slices, not clones.
        if let Some(value) =
            self.eval_method_call(head, &eff_args[..args_len], piped.as_ref(), ctx, root)?
        {
            return Ok(value);
        }
        let mut result = None;
        if result.is_none() {
            result = self.eval_call_fns1(&call)?;
        }
        if result.is_none() {
            result = self.eval_call_fns2(&call)?;
        }
        if result.is_none() {
            result = self.eval_call_fns3(&call)?;
        }
        if result.is_none() {
            result = self.eval_call_fns4(&call)?;
        }
        let result = match result {
            Some(value) => Ok(value),
            None => match head {
                _ if head.starts_with('.') || head.starts_with('$') => {
                    check_defined_var(head)?;
                    if parts.len() > 1 || piped.is_some() {
                        bail!("error: {head} is not a function");
                    }
                    lookup(head, ctx, root)
                }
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
            },
        };
        self.eval_call_postprocess(head, &parts, eff_slice, &result)?;
        result
    }

    fn eval_inplace_generic(
        &self,
        head: &str,
        parts: &[&str],
        ctx: &Rc<Value>,
        root: &Value,
        piped: &Option<Value>,
    ) -> Result<Option<Value>> {
        let is_set = matches!(head, "set" | "unset");
        let is_append = matches!(head, "append" | "mustAppend" | "push" | "mustPush");
        let is_merge = matches!(
            head,
            "merge" | "mustMerge" | "mergeOverwrite" | "mustMergeOverwrite"
        );
        if !is_set && !is_append && !is_merge {
            return Ok(None);
        }
        let Some(dest) = parts.get(1).and_then(|d| resolve_alias_expr(d)) else {
            return Ok(None);
        };
        let arity_ok = match (head, piped.is_some()) {
            ("set", false) => parts.len() == 4,
            ("set", true) => parts.len() == 3,
            ("unset", false) => parts.len() == 3,
            ("unset", true) => parts.len() == 2,
            _ if is_merge => parts.len() >= 2 && (piped.is_some() || parts.len() >= 3),
            (_, false) => parts.len() == 3,
            (_, true) => parts.len() == 2,
        };
        if !arity_ok {
            return Ok(None);
        }
        if (is_set || is_merge) && !path_is_object(&dest) {
            return Ok(None);
        }
        if is_append && !path_is_array(&dest) {
            return Ok(None);
        }
        budget_charge(1)?;
        let op = match head {
            "set" => {
                let key = self.eval_atom(parts[2], ctx, root)?;
                let Value::String(key) = key else {
                    bail!("error: set requires a dict, a string key, and a value");
                };
                let value = match piped {
                    Some(value) => value.clone(),
                    None => self.eval_atom(parts[3], ctx, root)?,
                };
                InplaceOp::Set { key, value }
            }
            "unset" => {
                let key = match piped {
                    Some(value) => value.clone(),
                    None => self.eval_atom(parts[2], ctx, root)?,
                };
                let Value::String(key) = key else {
                    bail!("error: unset requires a dict and a string key");
                };
                InplaceOp::Unset { key }
            }
            _ if is_merge => {
                let mut sources: Vec<Value> = parts[2..]
                    .iter()
                    .map(|a| self.eval_atom(a, ctx, root))
                    .collect::<Result<_>>()?;
                if let Some(value) = piped {
                    sources.push(value.clone());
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
                let value = match piped {
                    Some(value) => value.clone(),
                    None => self.eval_atom(parts[2], ctx, root)?,
                };
                InplaceOp::Append { value }
            }
        };
        let resolved = match inplace_mutate(&dest, op) {
            Some(result) => result?,
            None => return Ok(None),
        };
        Ok(Some(read_path(&resolved).unwrap_or(Value::Null)))
    }

    fn eval_call_needs_eff(head: &str) -> bool {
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
                | "quote"
                | "omit"
                | "pick"
                | "pluck"
                | "keys"
                | "squote"
                | "dateInZone"
                | "date_in_zone"
                | "htmlDateInZone"
                | "htpasswd"
                | "derivePassword"
                | "lookup"
                | "dateModify"
                | "mustDateModify"
                | ".Capabilities.APIVersions.Has"
                | "$.Capabilities.APIVersions.Has"
                | ".Files.Glob"
                | ".Files.Lines"
                | "print"
                | "println"
                | "cat"
                | "printf"
        );
        needs_eff
    }

    fn eval_call_postprocess(
        &self,
        head: &str,
        parts: &[&str],
        eff_args: &[Value],
        result: &Result<Value>,
    ) -> Result<()> {
        // self-referential dicts, oversized strings). Pass-through
        // accessors and plain lookups return sub-values of an
        // already-bounded source; wrapping one in a new dict/list
        // (or transforming it) is checked then.
        if let Ok(value) = &result {
            let passthrough = head.starts_with('.') && !head.starts_with(".Files.")
                || head.starts_with('$')
                || matches!(
                    head,
                    "get"
                        | "index"
                        | "first"
                        | "mustFirst"
                        | "last"
                        | "mustLast"
                        | "dig"
                        | "ternary"
                        | "coalesce"
                        | "and"
                        | "or"
                        | "default"
                        | "required"
                );
            if !passthrough {
                check_value_size(value)?;
            }
        }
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
        Ok(())
    }

    fn eval_call_charge(
        &self,
        head: &str,
        args: &[Value],
        eff_args: &[Value],
        last: &Value,
    ) -> Result<()> {
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Expensive forms whose cost depends on an evaluated
        // argument (see the pre-charges above).
        if head == "genPrivateKey" && value_to_string(last) == "rsa" {
            // RSA-4096 key generation takes seconds; with the
            // pre-charge this allows at most ~10 per chart.
            budget_charge(4_000_000)?;
        }
        if head == "htpasswd" {
            let algorithm = eff_args.get(2).map(value_to_string).unwrap_or_default();
            if algorithm.is_empty() || algorithm == "bcrypt" {
                budget_charge(2_500_000)?;
            }
        }
        // A regex pattern is compiled (and cached) per distinct
        // string; cap its size so a values-supplied pattern cannot
        // force unbounded compile work. Source text is charged.
        if head.starts_with("regex") || head.starts_with("mustRegex") {
            if value_to_string(&arg(0)).len() > 8192 {
                bail!("error: regex pattern too large");
            }
            budget_charge((value_to_string(last).len() / 64) as u64)?;
        }
        // Transforming an already-huge string allocates a second
        // copy before the result size check can reject it.
        if matches!(
            head,
            "upper"
                | "lower"
                | "title"
                | "untitle"
                | "snakecase"
                | "camelcase"
                | "kebabcase"
                | "swapcase"
                | "nospace"
                | "quote"
                | "squote"
                | "b64enc"
                | "b32enc"
                | "sha1sum"
                | "sha256sum"
                | "sha512sum"
                | "md5sum"
                | "adler32sum"
                | "wrap"
                | "wrapWith"
                | "shuffle"
                | "split"
                | "splitn"
                | "splitList"
        ) && last.as_str().map(|s| s.len()).unwrap_or(0) > MAX_TEMPLATE_STRING
        {
            bail!("error: template string too large");
        }
        // Serializing / concatenating a huge value allocates the
        // full output before the result check can reject it.
        if matches!(
            head,
            "toYaml"
                | "mustToYaml"
                | "toJson"
                | "mustToJson"
                | "toPrettyJson"
                | "mustToPrettyJson"
                | "toRawJson"
                | "mustToRawJson"
                | "toPrettyRawJson"
                | "mustToPrettyRawJson"
                | "toYamlPretty"
                | "mustToYamlPretty"
                | "toToml"
                | "mustToToml"
        ) {
            check_value_size(last)?;
        }
        if matches!(
            head,
            "fromYaml"
                | "mustFromYaml"
                | "fromYamlArray"
                | "mustFromYamlArray"
                | "fromJson"
                | "mustFromJson"
                | "fromJsonArray"
                | "mustFromJsonArray"
        ) && last.as_str().map(|s| s.len()).unwrap_or(0) > MAX_TEMPLATE_STRING
        {
            bail!("error: template string too large");
        }
        if matches!(head, "print" | "println" | "cat" | "squote")
            && eff_args
                .iter()
                .map(|a| a.as_str().map(|s| s.len()).unwrap_or(0))
                .sum::<usize>()
                > MAX_TEMPLATE_STRING
        {
            bail!("error: template string too large");
        }
        Ok(())
    }

    fn eval_call_early(
        &self,
        head: &str,
        parts: &[&str],
        ctx: &Rc<Value>,
        root: &Value,
        piped: &Option<Value>,
    ) -> Result<Option<Value>> {
        // Certificate/key generation is orders of magnitude more
        // expensive than a node visit; a range over genCA must
        // not turn into unbounded CPU (RSA keygen especially).
        if matches!(
            head,
            "genCA"
                | "genCAWithKey"
                | "genSelfSignedCert"
                | "genSelfSignedCertWithKey"
                | "genSignedCert"
                | "genSignedCertWithKey"
                | "genPrivateKey"
        ) {
            // ~100 cert/key generations per chart render at most.
            // RSA-4096 (genPrivateKey "rsa") is topped up below,
            // once the evaluated type is known: the source text
            // can hide it behind a variable or a pipeline.
            budget_charge(500_000)?;
        }
        if head == "tpl" {
            budget_charge(1_000)?;
        }
        if head == "getHostByName" || head == "lookup" {
            // Network round-trips (DNS / API server), each with
            // its own deadline: at most ~100 per chart render.
            budget_charge(500_000)?;
        }
        // bcrypt (cost 10) is tens of milliseconds per call; a
        // range over it must not turn into unbounded CPU (~20
        // per chart render). htpasswd is charged below, where
        // the evaluated algorithm is known: a password that
        // merely contains "apr1"/"sha" must not dodge the
        // bcrypt charge, and a piped algorithm must not either.
        if head == "bcrypt" || head == "derivePassword" {
            // derivePassword is scrypt (N=32768,r=8,p=2): same
            // tens-of-ms class as bcrypt, same charge. A range
            // over it was previously ~free in budget terms.
            budget_charge(2_500_000)?;
        }
        // include/template hot path: `include "name" .` must not
        // deep-clone the whole root context as an evaluated arg
        // (ingress-nginx does this ~200 times per render).
        if matches!(head, "include" | "template") && parts.len() >= 2 {
            let name = value_to_string(&self.eval_atom(parts[1], ctx, root)?);
            // `{{ $ctx | include "name" }}`: the piped value is
            // the context (last argument), not the caller's dot.
            let ctx_expr = match parts.get(2) {
                Some(expr) => *expr,
                None if piped.is_some() => "",
                None => ".",
            };
            let inner_rc;
            let inner_ctx: &Rc<Value> = match ctx_expr {
                // Rc clone, not a deep clone of the dot.
                "." => ctx,
                "$" => {
                    inner_rc = Rc::new(root.clone());
                    &inner_rc
                }
                "" => {
                    inner_rc = Rc::new(piped.as_ref().unwrap_or(ctx).clone());
                    &inner_rc
                }
                other => {
                    inner_rc = Rc::new(self.eval_atom(other, ctx, root)?);
                    &inner_rc
                }
            };
            let rendered = self.render_include(&name, inner_ctx, ctx_expr, root)?;
            if rendered.len() > MAX_TEMPLATE_STRING {
                bail!("error: template string too large");
            }
            return Ok(Some(Value::String(rendered)));
        }
        // Go `call`: the first argument is the function. Values
        // here cannot hold Go funcs, so a string naming a
        // template function is called with the remaining
        // arguments (piped value last) (#151).
        if head == "call" {
            budget_charge(1_000)?;
            if parts.len() < 2 {
                bail!("error: missing argument for call");
            }
            let func = self.eval_atom(parts[1], ctx, root)?;
            let Some(name) = func.as_str() else {
                bail!("error: call of non-function value");
            };
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                bail!("error: call of non-function value");
            }
            let expr = std::iter::once(name)
                .chain(parts[2..].iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            return Ok(Some(self.eval_call(&expr, ctx, root, piped.clone())?));
        }
        // Go text/template `and`/`or` short-circuit: later args
        // are not evaluated once the result is decided. Charts
        // rely on it as a nil guard, e.g. cert-manager v1.22
        // `or (not $config.tlsConfig) (and (not $tlsConfig.dynamic)
        // ...)` where $tlsConfig is nil exactly when the first
        // arm is true; eager evaluation errored on the nil chain.
        // The piped value (final argument) is already evaluated
        // by the pipeline, as in Go.
        if matches!(head, "and" | "or") {
            if parts.len() < 2 && piped.is_none() {
                bail!("error: missing argument for {head}");
            }
            let mut last = Value::Null;
            for part in &parts[1..] {
                last = self.eval_atom(part, ctx, root)?;
                if head == "and" && !truthy(&last) {
                    return Ok(Some(last));
                }
                if head == "or" && truthy(&last) {
                    return Ok(Some(last));
                }
            }
            if let Some(piped_value) = piped.clone() {
                // Piped value is the final argument; reaching it
                // means no earlier arg decided, so it is the
                // result either way (first empty/non-empty or last).
                return Ok(Some(piped_value));
            }
            return Ok(Some(last));
        }
        Ok(None)
    }

    pub(crate) fn eval_call_fns1(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        if let Some(value) = self.eval_call_fns1_a(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns1_b(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns1_c(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns1_d(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns1_e(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns1_f(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns1_g(call)? {
            return Ok(Some(value));
        }
        Ok(None)
    }

    pub(crate) fn eval_call_fns1_a(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "quote"
                | "upper"
                | "lower"
                | "trim"
                | "title"
                | "trunc"
                | "trimSuffix"
                | "trimPrefix"
                | "replace"
                | "contains"
                | "hasPrefix"
                | "hasSuffix"
                | "hello"
                | "default"
                | "required"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "quote" => Ok(Value::String(
                eff_args
                    .iter()
                    .map(|a| {
                        printf(
                            "%q",
                            std::slice::from_ref(&Value::String(value_to_string(a))),
                        )
                        .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            )),
            "upper" => Ok(Value::String(value_to_string(&last).to_uppercase())),
            "lower" => Ok(Value::String(value_to_string(&last).to_lowercase())),
            "trim" => Ok(Value::String(value_to_string(&last).trim().to_string())),
            "title" => Ok(Value::String(title_case(&value_to_string(&last), true))),
            "trunc" => {
                let n = to_i64_cast(&arg(0));
                let s = value_to_string(&last);
                let chars: Vec<char> = s.chars().collect();
                let taken: String = if n >= 0 {
                    chars.iter().take(n as usize).collect()
                } else {
                    chars
                        .iter()
                        .skip(chars.len().saturating_sub(n.unsigned_abs() as usize))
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
            "replace" => {
                let source = value_to_string(&last);
                let old = value_to_string(&arg(0));
                let new = value_to_string(&arg(1));
                // Estimate before allocating: replacing a frequent
                // needle with a long string amplifies compositionally.
                let matches = if old.is_empty() {
                    source.len() + 1
                } else {
                    source.matches(&old).count()
                };
                let estimated = source
                    .len()
                    .saturating_add(matches.saturating_mul(new.len()));
                if estimated > MAX_TEMPLATE_STRING {
                    bail!("error: template string too large");
                }
                Ok(Value::String(source.replace(&old, &new)))
            }
            "contains" => Ok(Value::Bool(
                value_to_string(&last).contains(&value_to_string(&arg(0))),
            )),
            "hasPrefix" => Ok(Value::Bool(
                value_to_string(&last).starts_with(&value_to_string(&arg(0))),
            )),
            "hasSuffix" => Ok(Value::Bool(
                value_to_string(&last).ends_with(&value_to_string(&arg(0))),
            )),
            "hello" => Ok(Value::String("Hello!".into())),
            "default" => Ok(if truthy(&last) { last } else { arg(0) }),
            "required" => {
                if truthy(&last) {
                    Ok(last)
                } else {
                    bail!("error: {}", value_to_string(&arg(0)))
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns1_b(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "printf"
                | "toYaml"
                | "mustToYaml"
                | "toYamlPretty"
                | "mustToYamlPretty"
                | "toJson"
                | "mustToJson"
                | "nindent"
                | "indent"
                | "b64enc"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "printf" => {
                // Go: the format operand must be a string;
                // printf 5 / printf .Values.missing error rather
                // than formatting the coerced text.
                let Some(format) = eff_args.first().and_then(Value::as_str) else {
                    bail!(
                        "error: printf format must be a string, got {}",
                        eff_args.first().map(go_type_name).unwrap_or("<nil>")
                    );
                };
                Ok(Value::String(printf(format, &eff_args[1..])?))
            }
            "toYaml" | "mustToYaml" => Ok(Value::String(to_yaml_helm(&last))),
            "toYamlPretty" | "mustToYamlPretty" => Ok(Value::String(to_yaml_pretty(&last))),
            "toJson" | "mustToJson" => Ok(Value::String(helm_json_string(&last, false, false))),
            "nindent" | "indent" => {
                let raw_n = to_i64_cast(&arg(0));
                if raw_n < 0 {
                    bail!("error: indent count must not be negative");
                }
                let n = raw_n as usize;
                let source = value_to_string(&last);
                // Pad is added per line; indenting an indented
                // string repeatedly amplifies past the per-call cap.
                let lines = source.matches('\n').count() + 1;
                if source.len().saturating_add(lines.saturating_mul(n)) > MAX_TEMPLATE_STRING {
                    bail!("error: template string too large");
                }
                let pad = " ".repeat(n);
                let indented = source.replace('\n', &format!("\n{pad}"));
                Ok(Value::String(if head == "nindent" {
                    format!("\n{pad}{indented}")
                } else {
                    format!("{pad}{indented}")
                }))
            }
            "b64enc" => Ok(Value::String(b64_encode(&value_bytes(&last)))),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns1_c(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args: _,
            last,
            piped,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(head, "index" | "dict" | "list" | "tuple") {
            return Ok(None);
        }
        let _last = last.clone();
        let result: Result<Value> = match head {
            "index" => {
                if args.is_empty() && piped.is_none() {
                    bail!("error: missing argument for index");
                }
                // Go builtin: index collection key...; a numeric
                // index out of range is an error, not element 0
                // (a negative index used to read as u64 0).
                let mut cur = if piped.is_some() && args.len() == 1 {
                    // `list | index 0` is not Go form; the piped
                    // value is the last key. Keep arg0 as collection.
                    arg(0)
                } else {
                    arg(0)
                };
                let keys: Vec<Value> = args
                    .get(1..)
                    .unwrap_or(&[])
                    .iter()
                    .cloned()
                    .chain(piped.iter().cloned())
                    .collect();
                for key in &keys {
                    cur = match key {
                        Value::Number(_) => {
                            let idx = to_i64_cast(key);
                            match &cur {
                                Value::Array(items) => {
                                    if idx < 0 || idx as usize >= items.len() {
                                        bail!("error: index out of range: {idx}");
                                    }
                                    items[idx as usize].clone()
                                }
                                Value::String(text) => {
                                    let bytes = text.as_bytes();
                                    if idx < 0 || idx as usize >= bytes.len() {
                                        bail!("error: index out of range: {idx}");
                                    }
                                    json!(bytes[idx as usize])
                                }
                                Value::Object(_) => {
                                    cur.get(idx.to_string()).cloned().unwrap_or(Value::Null)
                                }
                                _ => bail!("error: index of non-indexable value"),
                            }
                        }
                        Value::String(k) => match &cur {
                            Value::Object(_) => cur.get(k).cloned().unwrap_or(Value::Null),
                            _ => bail!("error: index of non-indexable value"),
                        },
                        _ => bail!("error: index key must be a string or integer"),
                    };
                }
                Ok(cur)
            }
            "dict" => {
                // Iterate by reference: cloning args first deep-
                // cloned every value twice (dict "context" $).
                let total = args.len() + usize::from(piped.is_some());
                if !total.is_multiple_of(2) {
                    bail!("error: dict requires an even number of arguments");
                }
                let mut map = serde_json::Map::new();
                let mut iter = args.iter().chain(piped.iter());
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    map.insert(value_to_string(k), v.clone());
                }
                Ok(Value::Object(map))
            }
            "list" | "tuple" => Ok(Value::Array(
                args.iter().cloned().chain(piped.iter().cloned()).collect(),
            )),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns1_d(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            piped,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "gt" | "lt"
                | "ge"
                | "le"
                | "fail"
                | "sha256sum"
                | "merge"
                | "mustMerge"
                | "mustMergeOverwrite"
                | "mergeOverwrite"
                | "deepCopy"
                | "mustDeepCopy"
                | "kindIs"
                | "kindOf"
                | "hasKey"
                | "keys"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "gt" | "lt" | "ge" | "le" => {
                if args.len() + usize::from(piped.is_some()) != 2 {
                    bail!("error: {head} requires exactly two arguments");
                }
                let ordering = compare_values(&arg(0), &last).ok_or_else(|| {
                    anyhow::anyhow!("error: {head} requires comparable numbers or strings")
                })?;
                use std::cmp::Ordering;
                Ok(Value::Bool(match head {
                    "gt" => ordering == Ordering::Greater,
                    "lt" => ordering == Ordering::Less,
                    "ge" => ordering != Ordering::Less,
                    _ => ordering != Ordering::Greater,
                }))
            }
            "fail" => bail!("error: {}", value_to_string(&last)),
            "sha256sum" => Ok(Value::String(crate::util::sha256_hex(&value_bytes(&last)))),
            "merge" | "mustMerge" | "mustMergeOverwrite" | "mergeOverwrite" => {
                Self::eval_merge_dicts(head, eff_args)
            }
            "deepCopy" | "mustDeepCopy" => Ok(last.clone()),
            "kindIs" => Ok(Value::Bool(match value_to_string(&arg(0)).as_str() {
                "map" => last.is_object(),
                "slice" => last.is_array(),
                "string" => last.is_string() || sentinel_bytes(&last).is_some(),
                "invalid" => last.is_null(),
                "bool" => last.is_boolean(),
                "int" | "int64" => {
                    matches!(&last, Value::Number(n) if !n.is_f64())
                }
                "float64" => matches!(&last, Value::Number(n) if n.is_f64()),
                _ => false,
            })),
            "kindOf" => Ok(Value::String(
                if sentinel_bytes(&last).is_some() {
                    "string"
                } else {
                    match &last {
                        Value::Object(_) => "map",
                        Value::Array(_) => "slice",
                        Value::String(_) => "string",
                        Value::Bool(_) => "bool",
                        Value::Number(n) if n.is_f64() => "float64",
                        Value::Number(_) => "int",
                        Value::Null => "invalid",
                    }
                }
                .into(),
            )),
            "hasKey" => {
                let (dict, key) = if piped.is_some() && !arg(0).is_object() {
                    (last.clone(), arg(0))
                } else if piped.is_some() {
                    (arg(0), last.clone())
                } else {
                    (arg(0), arg(1))
                };
                Ok(Value::Bool(dict.get(value_to_string(&key)).is_some()))
            }
            "keys" => Ok(Value::Array(
                eff_args
                    .iter()
                    .filter_map(|d| d.as_object())
                    .flat_map(|o| o.keys().map(|k| Value::String(k.clone())))
                    .collect(),
            )),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    fn eval_merge_dicts(head: &str, eff_args: &[Value]) -> Result<Value> {
        if eff_args.is_empty() || !eff_args.iter().all(Value::is_object) {
            bail!("error: {head} requires dict arguments");
        }
        // Sprig merge: destination wins, except a zero
        // destination value ("" / 0 / false / null / empty)
        // is filled from the source (#116:
        // merge (dict "a" "") (dict "a" "b") is {"a":"b"}).
        // mergeOverwrite: sources win, later over earlier.
        fn is_zero(value: &Value) -> bool {
            match value {
                Value::Null => true,
                Value::Bool(b) => !*b,
                Value::Number(n) => n.as_f64() == Some(0.0),
                Value::String(s) => s.is_empty(),
                Value::Array(a) => a.is_empty(),
                Value::Object(o) => o.is_empty(),
            }
        }
        fn merge_into(dest: &Value, src: &Value, overwrite: bool) -> Value {
            match (dest, src) {
                (Value::Object(a), Value::Object(b)) => {
                    let mut out = a.clone();
                    for (key, src_value) in b {
                        let merged = match out.get(key) {
                            Some(existing) if existing.is_object() && src_value.is_object() => {
                                merge_into(existing, src_value, overwrite)
                            }
                            Some(existing) if !overwrite && !is_zero(existing) => existing.clone(),
                            _ => src_value.clone(),
                        };
                        out.insert(key.clone(), merged);
                    }
                    Value::Object(out)
                }
                _ => src.clone(),
            }
        }
        let overwrite = head.contains("Overwrite");
        let mut out = eff_args[0].clone();
        for src in &eff_args[1..] {
            out = merge_into(&out, src, overwrite);
        }
        Ok(out)
    }

    pub(crate) fn eval_call_fns1_e(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts,
            args,
            eff_args,
            last,
            piped,
            ctx,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "values"
                | "get"
                | "set"
                | "unset"
                | "semverCompare"
                | "tpl"
                | "randAlphaNum"
                | "randAlpha"
                | "randNumeric"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "values" => Ok(Value::Array(
                last.as_object()
                    .map(|o| o.values().cloned().collect())
                    .unwrap_or_default(),
            )),
            "get" => {
                let (dict, key) = if piped.is_some() && !arg(0).is_object() {
                    (last.clone(), arg(0))
                } else if piped.is_some() {
                    (arg(0), last.clone())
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
                Ok(Value::Bool(semver_satisfies_checked(
                    &constraint,
                    &version,
                )?))
            }
            "tpl" => {
                let template = value_to_string(&arg(0));
                let inner_ctx = if args.len() > 1 {
                    arg(1)
                } else if let Some(piped_value) = piped {
                    piped_value.clone()
                } else {
                    (**ctx).clone()
                };
                let ctx_expr = match parts.get(2) {
                    Some(expr) => *expr,
                    None if piped.is_some() && args.len() <= 1 => "",
                    None => ".",
                };
                let (abs, synthetic) = ctx_for(ctx_expr, &inner_ctx);
                let result = self.render_inner(&template, &inner_ctx, abs);
                cleanup_synthetic(&synthetic);
                Ok(Value::String(result?))
            }
            "randAlphaNum" | "randAlpha" | "randNumeric" => {
                let n = rand_count(&last)?;
                let charset: &[u8] = if head == "randNumeric" {
                    b"0123456789"
                } else if head == "randAlpha" {
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
                } else {
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
                };
                Ok(Value::String(random_string(charset, n)?))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns1_f(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            ..
        } = *call;
        let _arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "uuidv4"
                | "now"
                | "lookup"
                | "toPrettyJson"
                | "toPrettyRawJson"
                | "mustToPrettyRawJson"
                | "toRawJson"
                | "toToml"
                | "mustToToml"
                | "fromYaml"
                | "mustFromYaml"
                | "fromToml"
                | "mustFromToml"
                | "print"
                | "println"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "uuidv4" => {
                let mut bytes: [u8; 16] = random_bytes(16)?
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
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
            "now" => Ok(Value::String(crate::util::now_rfc3339())),
            "lookup" => {
                // lookup apiVersion kind namespace name. Offline
                // (template/lint) Helm returns an empty dict;
                // install/upgrade installs a live callback (see
                // vars::install_lookup). Bad arity/types error
                // clearly in both modes instead of rendering {}.
                if eff_args.len() != 4 || !eff_args.iter().all(Value::is_string) {
                    bail!("error: lookup requires apiVersion, kind, namespace, and name strings");
                }
                let field = |i: usize| eff_args[i].as_str().unwrap_or_default();
                match lookup_resource(field(0), field(1), field(2), field(3)) {
                    Some(result) => result,
                    None => Ok(json!({})),
                }
            }
            "toPrettyJson" => Ok(Value::String(helm_json_string(&last, true, false))),
            "toPrettyRawJson" | "mustToPrettyRawJson" => {
                Ok(Value::String(helm_json_string(&last, true, true)))
            }
            "toRawJson" => Ok(Value::String(helm_json_string(&last, false, true))),
            "toToml" => Ok(Value::String(to_toml(&last))),
            "mustToToml" => {
                if last.is_object() {
                    Ok(Value::String(to_toml(&last)))
                } else {
                    bail!("error: mustToToml: value must be a dict")
                }
            }
            "fromYaml" | "mustFromYaml" => {
                // Helm's fromYaml tolerates errors by returning
                // {"Error": msg}; a non-map document is an error
                // too (it unmarshals into map[string]interface{}).
                match crate::yaml::from_str_multiple::<Value>(&value_to_string(&last)).map(|docs| {
                    normalize_numbers_to_f64(docs.into_iter().next().unwrap_or(Value::Null))
                }) {
                    Ok(Value::Object(map)) => Ok(Value::Object(map)),
                    Ok(Value::Null) => Ok(json!({})),
                    Ok(other) => {
                        let msg = format!(
                            "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                            json_kind(&other)
                        );
                        if head.starts_with("must") {
                            bail!("error: mustFromYaml: {msg}")
                        }
                        Ok(json!({"Error": msg}))
                    }
                    Err(e) if head.starts_with("must") => {
                        bail!("error: mustFromYaml: {e}")
                    }
                    Err(e) => Ok(json!({"Error": e.to_string()})),
                }
            }
            "fromToml" | "mustFromToml" => match parse_toml(&value_to_string(&last)) {
                Ok(value) => Ok(value),
                Err(e) if head.starts_with("must") => {
                    bail!("error: mustFromToml: {e}")
                }
                Err(e) => Ok(json!({"Error": e})),
            },
            // Piped value is the last argument (#72):
            // `{{ .Values.foo | print | quote }}`.
            "print" => Ok(Value::String(go_sprint(eff_args, false))),
            "println" => Ok(Value::String(go_sprint(eff_args, true))),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns1_g(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            ..
        } = *call;
        let _arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(head, "cat") {
            return Ok(None);
        }
        let _last = last.clone();
        let result: Result<Value> = match head {
            "cat" => Ok(Value::String(
                eff_args
                    .iter()
                    .filter(|a| !a.is_null())
                    .map(|a| value_to_string(a).trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            )),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }
}

impl Renderer {
    /// `$v.Compare $other`, `$files.Get "name"`,
    /// `(semver "1.2.3").SetPrerelease "alpha"` (#114/#116).
    pub(crate) fn eval_method_call(
        &self,
        head: &str,
        args: &[Value],
        piped: Option<&Value>,
        ctx: &Rc<Value>,
        root: &Value,
    ) -> Result<Option<Value>> {
        let Some((receiver_expr, method)) = head.rsplit_once('.') else {
            return Ok(None);
        };
        if !matches!(
            method,
            "Compare"
                | "SetPrerelease"
                | "SetMetadata"
                | "Get"
                | "GetBytes"
                | "Glob"
                | "Lines"
                | "AsConfig"
                | "AsSecrets"
                | "Has"
        ) || receiver_expr.is_empty()
        {
            return Ok(None);
        }
        let Some(receiver) = self.eval_method_receiver(receiver_expr, ctx, root)? else {
            return Ok(None);
        };
        let arg0 = args.first().or(piped).cloned().unwrap_or(Value::Null);
        let result = match method {
            "Compare" => match Self::eval_semver_compare(&receiver, &arg0)? {
                Some(value) => value,
                None => return Ok(None),
            },
            "SetPrerelease" | "SetMetadata" => {
                let Some((major, minor, patch, pre, meta)) = semver_parts_of(&receiver) else {
                    return Ok(None);
                };
                let text = value_to_string(&arg0);
                if method == "SetPrerelease" {
                    semver_value(major, minor, patch, &text, &meta)
                } else {
                    semver_value(major, minor, patch, &pre, &text)
                }
            }
            "Get" | "GetBytes" => {
                let Some(files) = receiver.as_object() else {
                    return Ok(None);
                };
                files
                    .get(&value_to_string(&arg0))
                    .cloned()
                    .unwrap_or(Value::String(String::new()))
            }
            "Glob" => {
                let Some(files) = receiver.as_object() else {
                    return Ok(None);
                };
                let pattern = value_to_string(&arg0);
                Value::Object(
                    files
                        .iter()
                        .filter(|(path, _)| glob_match_path(&pattern, path))
                        .map(|(path, content)| (path.clone(), content.clone()))
                        .collect(),
                )
            }
            "Lines" => {
                let Some(files) = receiver.as_object() else {
                    return Ok(None);
                };
                let content = files
                    .get(&value_to_string(&arg0))
                    .map(value_to_string)
                    .unwrap_or_default();
                Value::Array(
                    content
                        .lines()
                        .map(|line| Value::String(line.to_string()))
                        .collect(),
                )
            }
            "AsConfig" | "AsSecrets" => {
                let Some(files) = receiver.as_object() else {
                    return Ok(None);
                };
                Value::String(files_as_yaml(files, method == "AsSecrets"))
            }
            // `.Capabilities.APIVersions.Has "v1"` (#138): the
            // receiver is the APIVersions list, however reached
            // ($.Capabilities..., $a.Has).
            "Has" => {
                let Some(versions) = receiver.as_array() else {
                    return Ok(None);
                };
                let want = value_to_string(&arg0);
                Value::Bool(versions.iter().any(|v| v.as_str() == Some(want.as_str())))
            }
            _ => return Ok(None),
        };
        Ok(Some(result))
    }

    fn eval_method_receiver(
        &self,
        receiver_expr: &str,
        ctx: &Rc<Value>,
        root: &Value,
    ) -> Result<Option<Value>> {
        // Receiver is a variable/dot path or a parenthesized expr.
        let receiver = if receiver_expr.starts_with('(') {
            match self.eval(receiver_expr, ctx, root) {
                Ok(value) => value,
                Err(_) => return Ok(None),
            }
        } else if receiver_expr.starts_with('.') || receiver_expr.starts_with('$') {
            check_defined_var(receiver_expr)?;
            match lookup(receiver_expr, ctx, root) {
                Ok(value) => value,
                Err(_) => return Ok(None),
            }
        } else {
            return Ok(None);
        };
        Ok(Some(receiver))
    }

    fn eval_semver_compare(receiver: &Value, arg0: &Value) -> Result<Option<Value>> {
        let Some((a, a_pre)) = semver_parts_of(receiver)
            .map(|(x, y, z, pre, _)| ((x, y, z), pre))
            .or_else(|| {
                receiver.as_str().map(|text| {
                    let (x, y, z, pre, _) = parse_semver_parts(text);
                    ((x, y, z), pre)
                })
            })
        else {
            return Ok(None);
        };
        let Some((b, b_pre)) = semver_parts_of(arg0)
            .map(|(x, y, z, pre, _)| ((x, y, z), pre))
            .or_else(|| {
                arg0.as_str().map(|text| {
                    let (x, y, z, pre, _) = parse_semver_parts(text);
                    ((x, y, z), pre)
                })
            })
        else {
            bail!("error: Compare requires a semver argument");
        };
        Ok(Some(json!(match semver_cmp(a, &a_pre, b, &b_pre) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adversarial_piped_and_sprig_forms() {
        let renderer = Renderer::new(&Chart::default());
        let ctx = json!({"Values": {"x": 1}});
        let r = |t: &str| renderer.render(t, &ctx).unwrap();
        // Piped value is the last argument.
        assert_eq!(r("{{ 3 | list 1 2 }}"), "[1 2 3]");
        assert_eq!(r("{{ 3 | until }}"), "[0 1 2]");
        assert_eq!(r("{{ 3 | seq }}"), "1 2 3");
        assert_eq!(r("{{ 5 | randNumeric | len }}"), "5");
        assert_eq!(r("{{ (list 1) | append (list 9) }}"), "[9 [1]]");
        assert_eq!(r("{{ (list 1) | prepend (list 9) }}"), "[[1] 9]");
        assert_eq!(r(r#"{{ "a" | get (dict "a" 7) }}"#), "7");
        assert_eq!(r(r#"{{ "a" | hasKey (dict "a" 7) }}"#), "true");
        assert_eq!(
            r(r#"{{ "a" | omit (dict "a" 1 "b" 2) | toJson }}"#),
            r#"{"b":2}"#
        );
        // Sprig plural one many count; quote stringifies first.
        assert_eq!(r(r#"{{ plural "one" "many" 1 }}"#), "one");
        assert_eq!(r(r#"{{ 2 | plural "one" "many" }}"#), "many");
        assert_eq!(r(r#"{{ quote 1 true "x" }}"#), r#""1" "true" "x""#);
        // Scalar strslice, string numerics, word wrapWith.
        assert_eq!(r(r#"{{ join "-" "solo" }}"#), "solo");
        assert_eq!(r(r#"{{ sortAlpha "solo" }}"#), "[solo]");
        assert_eq!(r(r#"{{ "1.5" | floor }}"#), "1");
        assert_eq!(
            r(r#"{{ wrapWith 5 "|" "hello world foo" }}"#),
            "hello|world|foo"
        );
        // Go action printing for composites.
        assert_eq!(r(r#"{{ dict "a" 1 }}"#), "map[a:1]");
        assert_eq!(r(r#"{{ list 1 "x" }}"#), "[1 x]");
        // Helm fromYaml/fromJson Error-key shape.
        assert_eq!(r(r#"{{ fromYaml "- a" | keys }}"#), "[Error]");
        assert_eq!(r(r#"{{ fromJson "[1]" | keys }}"#), "[Error]");
        assert_eq!(r(r#"{{ fromJsonArray "{}" | len }}"#), "1");
        assert_eq!(r(r#"{{ fromYaml "a: 1" | toJson }}"#), r#"{"a":1}"#);
        // Invalid base64/base32 decode to "" (sprig), not partial.
        assert_eq!(r(r#"{{ b64dec "!!!aGVsbG8=" }}"#), "");
        assert_eq!(r(r#"{{ b64dec "aGVsbG8" }}"#), "");
        assert_eq!(r(r#"{{ b64dec "aGVsbG8=" }}"#), "hello");
        assert_eq!(r(r#"{{ b32dec "!!!" }}"#), "");
        // path.Dir cleans; urlParse query without path.
        assert_eq!(r(r#"{{ dir "a/../b" }}"#), ".");
        assert_eq!(
            r(r#"{{ urlParse "http://h?q=1" | toJson }}"#),
            r#"{"fragment":"","host":"h","hostname":"h","opaque":"","path":"","query":"q=1","scheme":"http","userinfo":""}"#
        );
        assert_eq!(
            r(r#"{{ urlParse "foo/bar?x=1" | toJson }}"#),
            r#"{"fragment":"","host":"","hostname":"","opaque":"","path":"foo/bar","query":"x=1","scheme":"","userinfo":""}"#
        );
        assert_eq!(
            r(r#"{{ dict "scheme" "https" "host" "h" "userinfo" "u:p" "path" "/x" | urlJoin }}"#),
            "https://u:p@h/x"
        );
        // durationRound truncates to the most significant unit.
        assert_eq!(r(r#"{{ durationRound "2h45m" }}"#), "2h");
        assert_eq!(r(r#"{{ durationRound "45m" }}"#), "45m");
        assert_eq!(r(r#"{{ durationRound "90s" }}"#), "1m");
        assert_eq!(r(r#"{{ durationRound "9600h" }}"#), "1y");
        // Bare words and field calls are errors, not strings/values.
        assert!(renderer.render("{{ upper foo }}", &ctx).is_err());
        assert!(renderer.render(r#"{{ dict a 1 }}"#, &ctx).is_err());
        assert!(renderer.render(r#"{{ .Values.x "arg" }}"#, &ctx).is_err());
        assert!(renderer.render("{{ }}", &ctx).is_err());
        assert!(renderer.render("{{ .Values.x", &ctx).is_err());
        // Assignment forms in range/if.
        assert_eq!(
            r("{{- $v := 0 }}{{- range $v = list 1 2 }}{{ $v }}{{ end }}-{{ $v }}"),
            "12-2"
        );
        assert_eq!(r("{{- $x := 0 }}{{- if $x = 5 }}{{ $x }}{{ end }}"), "5");
        assert!(
            renderer
                .render("{{ range $v = list 1 }}{{ end }}", &ctx)
                .is_err()
        );
    }

    #[test]
    fn eval_call_dispatches_sprig() {
        let renderer = Renderer::new(&Chart::default());
        let ctx = json!({"Values": {}});
        let out = renderer.render("{{ upper \"ab\" }}", &ctx).unwrap();
        assert_eq!(out, "AB");
        let out = renderer.render("{{ add 1 2 }}", &ctx).unwrap();
        assert_eq!(out, "3");
    }
}
