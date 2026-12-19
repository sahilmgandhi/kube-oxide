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
                    Ok(lookup(head, ctx, root))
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

    #[allow(unused_variables)]
    pub(crate) fn eval_call_fns1(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts,
            args,
            eff_args,
            last,
            piped,
            ctx,
            root,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        let last = last.clone();
        let result: Result<Value> = match head {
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
            "list" | "tuple" => Ok(Value::Array(args.to_vec())),
            "gt" | "lt" | "ge" | "le" => {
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    #[allow(unused_variables)]
    pub(crate) fn eval_call_fns2(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts,
            args,
            eff_args,
            last,
            piped,
            ctx,
            root,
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
    fn eval_call_dispatches_sprig() {
        let renderer = Renderer::new(&Chart::default());
        let ctx = json!({"Values": {}});
        let out = renderer.render("{{ upper \"ab\" }}", &ctx).unwrap();
        assert_eq!(out, "AB");
        let out = renderer.render("{{ add 1 2 }}", &ctx).unwrap();
        assert_eq!(out, "3");
    }
}
