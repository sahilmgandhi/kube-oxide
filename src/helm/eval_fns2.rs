// SPDX-License-Identifier: Apache-2.0
//! Sprig function group 2 (split from eval.rs, #87).

use super::*;

impl Renderer {
    pub(crate) fn eval_call_fns2(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        if let Some(value) = self.eval_call_fns2_a(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns2_b(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns2_c(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns2_d(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns2_e(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns2_f(call)? {
            return Ok(Some(value));
        }
        Ok(None)
    }

    pub(crate) fn eval_call_fns2_a(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            args,
            eff_args: _,
            last,
            piped,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "add"
                | "add1"
                | "sub"
                | "mul"
                | "div"
                | "addf"
                | "add1f"
                | "subf"
                | "mulf"
                | "divf"
                | "max"
                | "biggest"
                | "min"
                | "maxf"
                | "minf"
                | "int"
                | "int64"
                | "float64"
                | "toString"
                | "ternary"
                | "empty"
                | "coalesce"
                | "join"
                | "splitList"
        ) {
            return Ok(None);
        }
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
            "addf" | "add1f" | "subf" | "mulf" | "divf" => {
                let operands: Vec<f64> = args.iter().chain(piped.iter()).map(to_f64_cast).collect();
                let result = match head {
                    "addf" => operands.iter().sum(),
                    "add1f" => operands.first().copied().unwrap_or(0.0) + 1.0,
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
            "maxf" | "minf" => {
                let operands: Vec<f64> = args.iter().chain(piped.iter()).map(to_f64_cast).collect();
                let result = operands
                    .iter()
                    .copied()
                    .reduce(|a, b| if head == "minf" { a.min(b) } else { a.max(b) });
                Ok(json!(result.unwrap_or(0.0)))
            }
            "int" | "int64" => Ok(json!(to_i64_cast(&last))),
            "float64" => Ok(json!(to_f64_cast(&last))),
            // Sprig toString of nil is "<nil>" (charts test
            // `eq (toString .Values.x) "<nil>"` for unset, #113).
            "toString" => Ok(Value::String(if last.is_null() {
                "<nil>".into()
            } else {
                value_to_string(&last)
            })),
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns2_b(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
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
            "has"
                | "mustHas"
                | "first"
                | "mustFirst"
                | "last"
                | "mustLast"
                | "append"
                | "mustAppend"
                | "push"
                | "mustPush"
                | "regexMatch"
                | "mustRegexMatch"
                | "regexReplaceAll"
                | "mustRegexReplaceAll"
                | "regexReplaceAllLiteral"
                | "mustRegexReplaceAllLiteral"
                | "regexQuoteMeta"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "has" | "mustHas" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().any(|v| values_equal(v, &arg(0))))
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
                let null = Value::Null;
                let a0 = args.first().unwrap_or(&null);
                let (list, item): (&Value, &Value) =
                    if piped.is_some() && last.is_array() && !a0.is_array() {
                        (&last, a0)
                    } else if piped.is_some() {
                        (a0, &last)
                    } else {
                        (a0, args.get(1).unwrap_or(&null))
                    };
                let mut out = list.as_array().cloned().unwrap_or_default();
                out.push(item.clone());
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns2_c(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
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
            "omit" | "pick" | "pluck" | "dig" | "b64dec" | "sha1sum"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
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
                    // Sprig: omit on nil/non-dict yields {} (#138).
                    let mut map = dict.as_object().cloned().unwrap_or_default();
                    for key in &keys {
                        map.remove(&value_to_string(key));
                    }
                    Ok(Value::Object(map))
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
            // Binary-safe: non-UTF-8 bytes ride the sentinel so
            // len/b64enc round-trip (#116).
            "b64dec" => Ok(strict_b64_decode(&value_to_string(&last))
                .map(bytes_value)
                .unwrap_or_else(|| Value::String(String::new()))),
            "sha1sum" => {
                crate::util::fips_gate("sha1sum")?;
                Ok(Value::String(sha1_hex(value_to_string(&last).as_bytes())))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns2_d(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            args,
            eff_args: _,
            last,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "urlquery" | "nospace" | "initials" | "abbrev" | "abbrevboth" | "split" | "splitn"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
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
                let max = to_i64_cast(&arg(0)).max(0) as usize;
                let s = value_to_string(&last);
                Ok(Value::String(if s.len() > max && max > 3 {
                    format!("{}...", s.chars().take(max - 3).collect::<String>())
                } else {
                    s
                }))
            }
            "abbrevboth" => {
                // abbrevboth leftOffset maxWidth string (goutils
                // AbbreviateFull): abbrevboth 5 10 "1234 5678 9123"
                // is "...5678...", a middle window (#116).
                let left = to_i64_cast(&arg(0)).max(0) as usize;
                let right = to_i64_cast(&arg(1)).max(0) as usize;
                let text = value_to_string(&last);
                let chars: Vec<char> = text.chars().collect();
                let abbrev = |s: &[char], width: usize| -> String {
                    if s.len() <= width {
                        s.iter().collect()
                    } else {
                        format!(
                            "{}...",
                            s[..width.saturating_sub(3)].iter().collect::<String>()
                        )
                    }
                };
                Ok(Value::String(
                    if right < 4 || (left > 0 && right < 7) || chars.len() <= right {
                        text
                    } else {
                        let mut offset = left.min(chars.len());
                        if chars.len() - offset < right - 3 {
                            offset = chars.len() - (right - 3);
                        }
                        if offset <= 4 {
                            abbrev(&chars, right)
                        } else if offset + right - 3 < chars.len() {
                            format!("...{}", abbrev(&chars[offset..], right - 3))
                        } else {
                            format!(
                                "...{}",
                                chars[chars.len() - (right - 3)..]
                                    .iter()
                                    .collect::<String>()
                            )
                        }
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns2_e(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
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
            "regexSplit"
                | "mustRegexSplit"
                | "regexFind"
                | "mustRegexFind"
                | "regexFindAll"
                | "mustRegexFindAll"
                | "snakecase"
                | "camelcase"
                | "kebabcase"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns2_f(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            args,
            eff_args: _,
            last,
            piped,
            ..
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "swapcase"
                | "untitle"
                | "repeat"
                | "substr"
                | "concat"
                | "uniq"
                | "mustUniq"
                | "compact"
                | "mustCompact"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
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
                let count = usize::try_from(count_i)
                    .map_err(|_| anyhow::anyhow!("error: repeat count too large"))?;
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
                    if !out.iter().any(|v| values_equal(v, &item)) {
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
