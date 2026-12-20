// SPDX-License-Identifier: Apache-2.0
//! eval_call dispatch + Sprig function groups 1-2 (split from helm.rs, #87).

use super::*;

impl Renderer {
    pub(crate) fn eval_call(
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
        budget_charge(1)?;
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
        if head == "bcrypt" {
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
            let owned;
            let inner_ctx: &Value = match ctx_expr {
                "." => ctx,
                "$" => root,
                "" => piped.as_ref().unwrap_or(ctx),
                other => {
                    owned = self.eval_atom(other, ctx, root)?;
                    &owned
                }
            };
            let rendered = self.render_include(&name, inner_ctx, ctx_expr, root)?;
            if rendered.len() > MAX_TEMPLATE_STRING {
                bail!("error: template string too large");
            }
            return Ok(Value::String(rendered));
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
                    return Ok(last);
                }
                if head == "or" && truthy(&last) {
                    return Ok(last);
                }
            }
            if let Some(piped_value) = piped {
                // Piped value is the final argument; reaching it
                // means no earlier arg decided, so it is the
                // result either way (first empty/non-empty or last).
                return Ok(piped_value);
            }
            return Ok(last);
        }
        let args: Vec<Value> = parts[1..]
            .iter()
            .map(|a| self.eval_atom(a, ctx, root))
            .collect::<Result<_>>()?;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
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
                | "quote"
                | "omit"
                | "pick"
                | "pluck"
                | "keys"
                | "squote"
                | "dateInZone"
                | "htmlDateInZone"
                | "htpasswd"
                | "lookup"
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
        // Expensive forms whose cost depends on an evaluated
        // argument (see the pre-charges above).
        if head == "genPrivateKey" && value_to_string(&last) == "rsa" {
            // RSA-4096 key generation takes seconds; with the
            // pre-charge this allows at most ~10 per chart.
            budget_charge(4_500_000)?;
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
            budget_charge((value_to_string(&last).len() / 64) as u64)?;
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
                | "toToml"
        ) {
            check_value_size(&last)?;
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
        let call = CallArgs {
            head,
            parts: &parts,
            args: &args,
            eff_args: &eff_args,
            last: &last,
            piped: &piped,
            ctx,
            root,
        };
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
        // Bound constructed values (dict/list doubling, deep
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
        result
    }

    pub(crate) fn eval_call_fns1(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            )),
            "upper" => Ok(Value::String(value_to_string(&last).to_uppercase())),
            "lower" => Ok(Value::String(value_to_string(&last).to_lowercase())),
            "trim" => Ok(Value::String(value_to_string(&last).trim().to_string())),
            "title" => Ok(Value::String(title_case(&value_to_string(&last), true))),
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
                Ok(Value::String(printf(format, &eff_args[1..])))
            }
            "toYaml" | "mustToYaml" => Ok(Value::String(
                crate::yaml::to_string(&last)
                    .unwrap_or_default()
                    .trim_end()
                    .to_string(),
            )),
            "toJson" | "mustToJson" => Ok(Value::String(last.to_string())),
            "nindent" | "indent" => {
                let n = (arg(0).as_u64().unwrap_or(0) as usize).min(200);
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
            "b64enc" => Ok(Value::String(b64_encode(value_to_string(&last).as_bytes()))),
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
                let all: Vec<Value> = args.iter().cloned().chain(piped.iter().cloned()).collect();
                if !all.len().is_multiple_of(2) {
                    bail!("error: dict requires an even number of arguments");
                }
                let mut map = serde_json::Map::new();
                let mut iter = all.iter();
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    map.insert(value_to_string(k), v.clone());
                }
                Ok(Value::Object(map))
            }
            "list" | "tuple" => Ok(Value::Array(
                args.iter().cloned().chain(piped.iter().cloned()).collect(),
            )),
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
            "sha256sum" => Ok(Value::String(crate::util::sha256_hex(
                value_to_string(&last).as_bytes(),
            ))),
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
                "int" | "int64" => {
                    matches!(&last, Value::Number(n) if !n.is_f64())
                }
                "float64" => matches!(&last, Value::Number(n) if n.is_f64()),
                _ => false,
            })),
            "kindOf" => Ok(Value::String(
                match &last {
                    Value::Object(_) => "map",
                    Value::Array(_) => "slice",
                    Value::String(_) => "string",
                    Value::Bool(_) => "bool",
                    Value::Number(n) if n.is_f64() => "float64",
                    Value::Number(_) => "int64",
                    Value::Null => "invalid",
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
                Ok(Value::Bool(semver_satisfies(&constraint, &version)))
            }
            "tpl" => {
                let template = value_to_string(&arg(0));
                let inner_ctx = if args.len() > 1 {
                    arg(1)
                } else if let Some(piped_value) = piped {
                    piped_value.clone()
                } else {
                    ctx.clone()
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
                let n = to_i64_cast(&last).clamp(0, 1024) as usize;
                let charset: &[u8] = if head == "randNumeric" {
                    b"0123456789"
                } else if head == "randAlpha" {
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
                } else {
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
                };
                let bytes = random_bytes(n)?;
                Ok(Value::String(
                    bytes
                        .iter()
                        .map(|b| charset[*b as usize % charset.len()] as char)
                        .collect(),
                ))
            }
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
            "toPrettyJson" => Ok(Value::String(
                serde_json::to_string_pretty(&last).unwrap_or_default(),
            )),
            "toRawJson" => Ok(Value::String(last.to_string())),
            "toToml" => Ok(Value::String(to_toml(&last))),
            "fromYaml" | "mustFromYaml" => {
                // Helm's fromYaml tolerates errors by returning
                // {"Error": msg}; a non-map document is an error
                // too (it unmarshals into map[string]interface{}).
                match crate::yaml::from_str::<Value>(&value_to_string(&last)) {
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
            // Piped value is the last argument (#72):
            // `{{ .Values.foo | print | quote }}`.
            "print" => Ok(Value::String(go_sprint(eff_args, false))),
            "println" => Ok(Value::String(go_sprint(eff_args, true))),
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

    pub(crate) fn eval_call_fns2(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            args,
            eff_args,
            last,
            piped,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        let last = last.clone();
        let result: Result<Value> = match head {
            "add" | "add1" | "sub" | "mul" | "div" => {
                // Piped value is the final operand.
                let operands: Vec<i64> = args.iter().chain(piped.iter()).map(to_i64_cast).collect();
                let result = match head {
                    "add" => operands.iter().try_fold(0i64, |acc, n| acc.checked_add(*n)),
                    "add1" => operands.first().copied().unwrap_or(0).checked_add(1),
                    "sub" => match operands.as_slice() {
                        [a, b, ..] => a.checked_sub(*b),
                        _ => bail!("error: sub requires two arguments"),
                    },
                    "mul" => operands.iter().try_fold(1i64, |acc, n| acc.checked_mul(*n)),
                    _ => match operands.as_slice() {
                        [_, 0, ..] => bail!("error: division by zero"),
                        [a, b, ..] => a.checked_div(*b),
                        _ => bail!("error: div requires two arguments"),
                    },
                };
                match result {
                    Some(n) => Ok(json!(n)),
                    None => bail!("error: {head} overflow"),
                }
            }
            "addf" | "subf" | "mulf" | "divf" => {
                let operands: Vec<f64> = args.iter().chain(piped.iter()).map(to_f64_cast).collect();
                let result = match head {
                    "addf" => operands.iter().sum(),
                    "subf" => operands
                        .split_first()
                        .map(|(first, rest)| first - rest.iter().sum::<f64>())
                        .unwrap_or(0.0),
                    "mulf" => operands.iter().product(),
                    _ => operands
                        .split_first()
                        .map(|(first, rest)| rest.iter().fold(*first, |acc, n| acc / n))
                        .unwrap_or(0.0),
                };
                Ok(json!(result))
            }
            "max" | "biggest" | "min" => {
                let operands: Vec<i64> = args.iter().chain(piped.iter()).map(to_i64_cast).collect();
                let result = if head == "min" {
                    operands.iter().min().copied()
                } else {
                    operands.iter().max().copied()
                };
                Ok(json!(result.unwrap_or(0)))
            }
            "int" | "int64" => Ok(json!(to_i64_cast(&last))),
            "float64" => Ok(json!(to_f64_cast(&last))),
            "toString" => Ok(Value::String(value_to_string(&last))),
            "ternary" => Ok(if truthy(&last) { arg(0) } else { arg(1) }),
            "empty" => Ok(Value::Bool(!truthy(&last))),
            "coalesce" => Ok(args
                .iter()
                .chain(piped.iter())
                .find(|a| truthy(a))
                .cloned()
                .unwrap_or(Value::Null)),
            "join" => {
                let separator = value_to_string(&arg(0));
                let items: Vec<String> = str_slice(&last);
                let estimated = items
                    .iter()
                    .map(|s| s.len())
                    .sum::<usize>()
                    .saturating_add(items.len().saturating_mul(separator.len()));
                if estimated > MAX_TEMPLATE_STRING {
                    bail!("error: template string too large");
                }
                Ok(Value::String(items.join(&separator)))
            }
            "splitList" => Ok(Value::Array(split_go(
                &value_to_string(&arg(0)),
                &value_to_string(&last),
                -1,
            ))),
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
                // Both `append $list $item` (sprig order, item may
                // be piped) and `$list | append $item`.
                let (list, item) = if piped.is_some() && last.is_array() && !arg(0).is_array() {
                    (last.clone(), arg(0))
                } else if piped.is_some() {
                    (arg(0), last.clone())
                } else {
                    (arg(0), arg(1))
                };
                let mut out = list.as_array().cloned().unwrap_or_default();
                out.push(item);
                Ok(Value::Array(out))
            }
            "regexMatch" | "mustRegexMatch" => {
                match crate::util::cached_regex(&re2_to_rust(&value_to_string(&arg(0)))) {
                    Ok(r) => Ok(Value::Bool(r.is_match(&value_to_string(&last)))),
                    Err(e) if head.starts_with("must") => {
                        bail!("error: invalid regex: {e}")
                    }
                    Err(_) => Ok(Value::Bool(false)),
                }
            }
            "regexReplaceAll"
            | "mustRegexReplaceAll"
            | "regexReplaceAllLiteral"
            | "mustRegexReplaceAllLiteral" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                let repl = value_to_string(&eff_args.get(2).cloned().unwrap_or(Value::Null));
                let regex = match crate::util::cached_regex(&re2_to_rust(&pattern)) {
                    Ok(r) => Some(r),
                    Err(e) if head.starts_with("must") => {
                        bail!("error: invalid regex: {e}")
                    }
                    Err(_) => None,
                };
                // Estimate before allocating: many matches times a
                // long replacement amplifies like `replace`.
                if let Some(r) = &regex {
                    let matches = r.find_iter(&source).count();
                    let estimated = source
                        .len()
                        .saturating_mul(2)
                        .saturating_add(matches.saturating_mul(repl.len()));
                    if estimated > MAX_TEMPLATE_STRING {
                        bail!("error: template string too large");
                    }
                }
                Ok(Value::String(
                    regex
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
            "omit" | "pick" => {
                // `omit $dict "a"` and `$dict | omit "a"` (and the
                // sprig pipeline form where a key is piped in).
                let (dict, keys): (Value, Vec<Value>) =
                    if piped.is_some() && last.is_object() && !arg(0).is_object() {
                        (last.clone(), args.to_vec())
                    } else if piped.is_some() {
                        let mut keys = args.get(1..).unwrap_or(&[]).to_vec();
                        keys.push(last.clone());
                        (arg(0), keys)
                    } else {
                        (arg(0), args.get(1..).unwrap_or(&[]).to_vec())
                    };
                if head == "omit" {
                    let mut out = dict;
                    if let Some(obj) = out.as_object_mut() {
                        for key in &keys {
                            obj.remove(&value_to_string(key));
                        }
                    }
                    Ok(out)
                } else {
                    let mut map = serde_json::Map::new();
                    for key in &keys {
                        let key = value_to_string(key);
                        if let Some(value) = dict.get(&key) {
                            map.insert(key, value.clone());
                        }
                    }
                    Ok(Value::Object(map))
                }
            }
            "pluck" => {
                let key = value_to_string(&arg(0));
                Ok(Value::Array(
                    eff_args
                        .get(1..)
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(|dict| dict.get(&key).cloned())
                        .collect(),
                ))
            }
            "dig" => {
                // dig key... default dict; the dict is the last
                // argument, so `$dict | dig "a" "default"` works
                // (eff_args carries the piped dict last).
                if eff_args.len() < 3 {
                    bail!("error: dig requires at least a key, a default, and a dict");
                }
                let (keys, rest) = eff_args.split_at(eff_args.len() - 2);
                let (default, dict) = (&rest[0], &rest[1]);
                let mut cur = dict.clone();
                let mut found = true;
                for key in keys {
                    match cur.get(value_to_string(key)) {
                        Some(value) if !value.is_null() => cur = value.clone(),
                        _ => {
                            found = false;
                            break;
                        }
                    }
                }
                Ok(if found { cur } else { default.clone() })
            }
            "b64dec" => Ok(Value::String(
                strict_b64_decode(&value_to_string(&last))
                    .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
                    .unwrap_or_default(),
            )),
            "sha1sum" => {
                crate::util::fips_gate("sha1sum")?;
                Ok(Value::String(sha1_hex(value_to_string(&last).as_bytes())))
            }
            "urlquery" => Ok(Value::String(
                value_to_string(&last)
                    .bytes()
                    .map(|b| match b {
                        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                            (b as char).to_string()
                        }
                        b' ' => "+".to_string(),
                        _ => format!("%{b:02X}"),
                    })
                    .collect(),
            )),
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
            "abbrevboth" => {
                // abbrevboth left right string: "123...890".
                let left = to_i64_cast(&arg(0)).max(0) as usize;
                let right = to_i64_cast(&arg(1)).max(0) as usize;
                let text = value_to_string(&last);
                let chars: Vec<char> = text.chars().collect();
                Ok(Value::String(
                    if chars.len() <= right || right <= left + 3 {
                        text
                    } else {
                        let tail = right - left - 3;
                        format!(
                            "{}...{}",
                            chars[..left].iter().collect::<String>(),
                            chars[chars.len() - tail..].iter().collect::<String>()
                        )
                    },
                ))
            }
            "split" | "splitn" => {
                let sep = value_to_string(&arg(0));
                let text = value_to_string(&last);
                let n = if head == "splitn" {
                    to_i64_cast(&arg(1))
                } else {
                    -1
                };
                let parts = split_go(&sep, &text, n);
                let mut map = serde_json::Map::new();
                for (i, part) in parts.iter().enumerate() {
                    map.insert(format!("_{i}"), part.clone());
                }
                Ok(Value::Object(map))
            }
            "regexSplit" | "mustRegexSplit" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                let n = eff_args.get(2).map(to_i64_cast).unwrap_or(-1);
                match crate::util::cached_regex(&re2_to_rust(&pattern)) {
                    Ok(r) => Ok(Value::Array(if n == 0 {
                        Vec::new()
                    } else if n > 0 {
                        r.splitn(&source, n as usize)
                            .map(|s| Value::String(s.to_string()))
                            .collect()
                    } else {
                        r.split(&source)
                            .map(|s| Value::String(s.to_string()))
                            .collect()
                    })),
                    Err(e) if head.starts_with("must") => {
                        bail!("error: invalid regex: {e}")
                    }
                    Err(_) => Ok(Value::Array(Vec::new())),
                }
            }
            "regexFind" | "mustRegexFind" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(last.clone()));
                match crate::util::cached_regex(&re2_to_rust(&pattern)) {
                    Ok(r) => Ok(Value::String(
                        r.find(&source)
                            .map(|m| m.as_str().to_string())
                            .unwrap_or_default(),
                    )),
                    Err(e) if head.starts_with("must") => {
                        bail!("error: invalid regex: {e}")
                    }
                    Err(_) => Ok(Value::String(String::new())),
                }
            }
            "regexFindAll" | "mustRegexFindAll" => {
                let pattern = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let source = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                let n = eff_args.get(2).map(to_i64_cast).unwrap_or(-1);
                match crate::util::cached_regex(&re2_to_rust(&pattern)) {
                    Ok(r) => {
                        let mut found: Vec<Value> = r
                            .find_iter(&source)
                            .map(|m| Value::String(m.as_str().to_string()))
                            .collect();
                        if n >= 0 {
                            found.truncate(n as usize);
                        }
                        Ok(Value::Array(found))
                    }
                    Err(e) if head.starts_with("must") => {
                        bail!("error: invalid regex: {e}")
                    }
                    Err(_) => Ok(Value::Array(Vec::new())),
                }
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
            "untitle" => Ok(Value::String(title_case(&value_to_string(&last), false))),
            "repeat" => {
                let source = value_to_string(&last);
                let count_i = to_i64_cast(&arg(0));
                if count_i < 0 {
                    bail!("error: repeat count must not be negative");
                }
                let count = count_i.min(1000) as usize;
                // Check before allocating: pipelined repeats
                // multiply (1000 x 1000 x 1000 from one byte).
                if source.len().saturating_mul(count) > MAX_TEMPLATE_STRING {
                    bail!("error: template string too large");
                }
                Ok(Value::String(source.repeat(count)))
            }
            "substr" => {
                let chars: Vec<char> = value_to_string(&last).chars().collect();
                let start = to_i64_cast(&arg(0)).clamp(0, chars.len() as i64) as usize;
                let end_raw = to_i64_cast(&arg(1));
                let end = if end_raw < 0 {
                    chars.len()
                } else {
                    (end_raw as usize).min(chars.len())
                };
                Ok(Value::String(chars[start..end.max(start)].iter().collect()))
            }
            "concat" => {
                let mut out = Vec::new();
                for arg in args {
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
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
            r#"{"fragment":"","host":"h","hostname":"h","opaque":"","path":"","port":"","query":"q=1","scheme":"http","userinfo":""}"#
        );
        assert_eq!(
            r(r#"{{ urlParse "foo/bar?x=1" | toJson }}"#),
            r#"{"fragment":"","host":"","hostname":"","opaque":"","path":"foo/bar","port":"","query":"x=1","scheme":"","userinfo":""}"#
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
