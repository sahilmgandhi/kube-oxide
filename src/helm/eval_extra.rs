// SPDX-License-Identifier: Apache-2.0
//! Sprig function groups 3-4 (split from helm.rs, #87).

use super::*;

impl Renderer {
    pub(crate) fn eval_call_fns3(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        if let Some(value) = self.eval_call_fns3_a(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns3_b(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns3_c(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns3_d(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns3_e(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns3_f(call)? {
            return Ok(Some(value));
        }
        Ok(None)
    }

    pub(crate) fn eval_call_fns3_a(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "sortAlpha"
                | "without"
                | "mustWithout"
                | "rest"
                | "mustRest"
                | "initial"
                | "mustInitial"
                | "reverse"
                | "mustReverse"
                | "mustToPrettyJson"
                | "mustToRawJson"
                | "fromJson"
                | "mustFromJson"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "sortAlpha" => {
                let mut items: Vec<String> = str_slice(&last);
                items.sort();
                Ok(Value::Array(items.into_iter().map(Value::String).collect()))
            }
            "without" | "mustWithout" => {
                // `without $list 1 2`, `$list | without 1`, and
                // the sprig pipeline form `1 | without $list`.
                let (list, omit): (Value, Vec<Value>) =
                    if piped.is_some() && last.is_array() && !arg(0).is_array() {
                        (last.clone(), args.to_vec())
                    } else if piped.is_some() {
                        let mut omit = args.get(1..).unwrap_or(&[]).to_vec();
                        omit.push(last.clone());
                        (arg(0), omit)
                    } else {
                        (arg(0), args.get(1..).unwrap_or(&[]).to_vec())
                    };
                Ok(Value::Array(
                    list.as_array()
                        .map(|a| {
                            a.iter()
                                .filter(|v| !omit.iter().any(|o| values_equal(v, o)))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default(),
                ))
            }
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
            "mustToPrettyJson" => Ok(Value::String(helm_json_string(&last, true, false))),
            "mustToRawJson" => Ok(Value::String(helm_json_string(&last, false, true))),
            "fromJson" | "mustFromJson" => {
                match serde_json::from_str::<Value>(&value_to_string(&last)) {
                    Ok(Value::Object(map)) => Ok(normalize_numbers_to_f64(Value::Object(map))),
                    Ok(other) => {
                        let msg = format!(
                            "json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                            json_kind(&other)
                        );
                        if head.starts_with("must") {
                            bail!("error: mustFromJson: {msg}")
                        }
                        Ok(json!({"Error": msg}))
                    }
                    Err(e) if head.starts_with("must") => {
                        bail!("error: mustFromJson: {e}")
                    }
                    Err(e) => Ok(json!({"Error": e.to_string()})),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns3_b(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "fromYamlArray"
                | "mustFromYamlArray"
                | "typeIs"
                | "typeIsLike"
                | "typeOf"
                | "prepend"
                | "mustPrepend"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "fromYamlArray" | "mustFromYamlArray" => {
                match crate::yaml::from_str::<Value>(&value_to_string(&last)) {
                    Ok(Value::Array(items)) => Ok(normalize_numbers_to_f64(Value::Array(items))),
                    Ok(Value::Null) => Ok(json!([])),
                    Ok(other) => {
                        let msg = format!(
                            "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go value of type []interface {{}}",
                            json_kind(&other)
                        );
                        if head.starts_with("must") {
                            bail!("error: mustFromYamlArray: {msg}")
                        }
                        Ok(json!([msg]))
                    }
                    Err(e) if head.starts_with("must") => {
                        bail!("error: mustFromYamlArray: {e}")
                    }
                    Err(e) => Ok(json!([e.to_string()])),
                }
            }
            "typeIs" | "typeIsLike" => Ok(Value::Bool({
                let want = value_to_string(&arg(0));
                let got = go_type_name(&last);
                want == got
                    || (head == "typeIsLike"
                        && (want.starts_with("map") && last.is_object()
                            || want.starts_with("[]") && last.is_array()))
                    || want == "map" && last.is_object()
                    || want == "slice" && last.is_array()
                    // int/int64 are indistinguishable in Value;
                    // accept either spelling for an integer.
                    || (want == "int" || want == "int64") && got == "int"
            })),
            // Integers report "int" (template literals and YAML
            // values in Helm); typeIs accepts "int64" too since
            // Value cannot distinguish Sprig int64 results.
            "typeOf" => Ok(Value::String(go_type_name(&last).into())),
            "prepend" | "mustPrepend" => {
                let (list, item) = if piped.is_some() && last.is_array() && !arg(0).is_array() {
                    (last.clone(), arg(0))
                } else if piped.is_some() {
                    (arg(0), last.clone())
                } else {
                    (arg(0), arg(1))
                };
                let mut out = vec![item];
                out.extend(list.as_array().cloned().unwrap_or_default());
                Ok(Value::Array(out))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns3_c(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "slice" | "mustSlice" | "chunk" | "mustChunk" | "toStrings" | "all"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "slice" | "mustSlice" => {
                // Go builtin `slice item [low [high [max]]]` and
                // the pipeline form `$list | slice 1 3` (piped
                // value is the item, last argument). Bounds are
                // NOT clamped: out-of-range is an execution error
                // in Helm, and clamping hid off-by-one chart bugs.
                let (item, indices): (Value, Vec<Value>) = if let Some(piped_value) = piped {
                    (piped_value.clone(), args.to_vec())
                } else if let Some((first, rest)) = args.split_first() {
                    (first.clone(), rest.to_vec())
                } else {
                    bail!("error: slice requires an item argument");
                };
                if indices.len() > 3 {
                    bail!("error: too many slice indexes: {}", indices.len());
                }
                let len = match &item {
                    Value::Array(items) => items.len(),
                    Value::String(text) => text.len(),
                    other => bail!("error: can't slice item of type {}", go_type_name(other)),
                };
                let mut bounds = Vec::new();
                for index in &indices {
                    let Some(n) = index
                        .as_i64()
                        .or_else(|| index.as_u64().and_then(|n| i64::try_from(n).ok()))
                    else {
                        bail!(
                            "error: slice index must be an integer, got {}",
                            go_type_name(index)
                        );
                    };
                    bounds.push(n);
                }
                let low = bounds.first().copied().unwrap_or(0);
                let high = bounds.get(1).copied().unwrap_or(len as i64);
                let max = bounds.get(2).copied();
                if low < 0 || high < low || high > len as i64 {
                    bail!("error: slice bounds out of range [{low}:{high}] with length {len}");
                }
                if let Some(max) = max
                    && (max < high || max > len as i64)
                {
                    bail!("error: slice bounds out of range [:{high}:{max}] with length {len}");
                }
                let (low, high) = (low as usize, high as usize);
                match item {
                    Value::Array(items) => Ok(Value::Array(items[low..high].to_vec())),
                    Value::String(text) => {
                        // Go slices bytes; a split UTF-8 sequence
                        // cannot be represented, so error instead
                        // of panicking or lossy-replacing.
                        match text.get(low..high) {
                            Some(part) => Ok(Value::String(part.to_string())),
                            None => {
                                bail!("error: slice bounds [{low}:{high}] split a UTF-8 character")
                            }
                        }
                    }
                    _ => unreachable!("item type checked above"),
                }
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
                str_slice(&last).into_iter().map(Value::String).collect(),
            )),
            "all" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().all(truthy))
                    .unwrap_or_else(|| truthy(&last)),
            )),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns3_d(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "any"
                | "deepEqual"
                | "squote"
                | "plural"
                | "wrap"
                | "wrapWith"
                | "shuffle"
                | "mod"
                | "floor"
                | "ceil"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "any" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().any(truthy))
                    .unwrap_or_else(|| truthy(&last)),
            )),
            "deepEqual" => Ok(Value::Bool(values_equal(&arg(0), &last))),
            "squote" => Ok(Value::String(format!(
                "'{}'",
                eff_args
                    .iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join("' '")
            ))),
            "plural" => Ok(Value::String(if to_i64_cast(&last) == 1 {
                value_to_string(&arg(0))
            } else {
                value_to_string(&arg(1))
            })),
            "wrap" | "wrapWith" => {
                let width = (to_i64_cast(&arg(0))).max(1) as usize;
                let separator = if head == "wrap" {
                    "\n".to_string()
                } else {
                    value_to_string(&arg(1))
                };
                let source = value_to_string(&last);
                // Separator is inserted per line; a long separator
                // with width 1 amplifies hugely.
                let lines_est = source.split_whitespace().count().max(1);
                if source
                    .len()
                    .saturating_add(lines_est.saturating_mul(separator.len()))
                    > MAX_TEMPLATE_STRING
                {
                    bail!("error: template string too large");
                }
                let mut lines = Vec::new();
                let mut line = String::new();
                for word in source.split_whitespace() {
                    if !line.is_empty() && line.len() + 1 + word.len() > width {
                        lines.push(std::mem::take(&mut line));
                    }
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(word);
                }
                if !line.is_empty() || lines.is_empty() {
                    lines.push(line);
                }
                Ok(Value::String(lines.join(&separator)))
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
                let operands: Vec<i64> = args.iter().chain(piped.iter()).map(to_i64_cast).collect();
                match operands.as_slice() {
                    [_, 0, ..] => bail!("error: mod by zero"),
                    [a, b, ..] => match a.checked_rem(*b) {
                        Some(n) => Ok(json!(n)),
                        None => bail!("error: mod overflow"),
                    },
                    _ => bail!("error: mod requires two arguments"),
                }
            }
            "floor" => Ok(json!(to_f64_cast(&last).floor())),
            "ceil" => Ok(json!(to_f64_cast(&last).ceil())),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns3_e(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            args,
            eff_args: _,
            last,
            piped,
            ..
        } = *call;
        let _arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "round"
                | "atoi"
                | "toDecimal"
                | "fromJsonArray"
                | "mustFromJsonArray"
                | "b32enc"
                | "b32dec"
                | "md5sum"
                | "sha512sum"
                | "adler32sum"
                | "randAscii"
                | "randBytes"
                | "semver"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "round" => Ok(Self::sprig_round(args, &last, piped)),
            "atoi" => Ok(json!(value_to_string(&last).parse::<i64>().unwrap_or(0))),
            // Sprig toDecimal: unix-permission octal string to
            // int64 (toDecimal "0777" is 511).
            "toDecimal" => Ok({
                let text = value_to_string(&last);
                let text = text.trim();
                let (sign, digits) = match text.strip_prefix('-') {
                    Some(rest) => (-1i64, rest),
                    None => (1i64, text.trim_prefix('+')),
                };
                let digits = digits
                    .strip_prefix("0o")
                    .or_else(|| digits.strip_prefix("0O"))
                    .unwrap_or(digits);
                json!(
                    i64::from_str_radix(&digits.replace('_', ""), 8)
                        .map(|n| sign * n)
                        .unwrap_or(0)
                )
            }),
            "fromJsonArray" | "mustFromJsonArray" => Self::sprig_from_json_array(head, &last),
            "b32enc" => Ok(Value::String(b32_encode(value_to_string(&last).as_bytes()))),
            "b32dec" => Ok({
                // Sprig returns "" on invalid base32.
                let text = value_to_string(&last);
                let valid = text.len().is_multiple_of(8)
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b) || b == b'=');
                if valid {
                    bytes_value(b32_decode(&text))
                } else {
                    Value::String(String::new())
                }
            }),
            "md5sum" => {
                crate::util::fips_gate("md5sum")?;
                Ok(Value::String(md5_hex(value_to_string(&last).as_bytes())))
            }
            "sha512sum" => Ok(Value::String(crate::util::sha512_hex(
                value_to_string(&last).as_bytes(),
            ))),
            "adler32sum" => {
                let (mut a, mut b) = (1u32, 0u32);
                for byte in value_to_string(&last).bytes() {
                    a = (a + byte as u32) % 65521;
                    b = (b + a) % 65521;
                }
                Ok(Value::String(format!("{}", (b << 16) | a)))
            }
            "randAscii" => {
                let n = rand_count(&last)?;
                let charset: Vec<u8> = (b'!'..=b'~').collect();
                Ok(Value::String(random_string(&charset, n)?))
            }
            "randBytes" => {
                let n = rand_count(&last)?;
                let bytes = random_bytes(n)?;
                Ok(Value::String(b64_encode(&bytes)))
            }
            "semver" => {
                let text = value_to_string(&last);
                let (major, minor, patch, prerelease, metadata) = parse_semver_parts(&text);
                Ok(json!({
                    "Major": major, "Minor": minor, "Patch": patch,
                    "Prerelease": prerelease, "Metadata": metadata,
                    "Original": text,
                }))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    fn sprig_round(args: &[Value], last: &Value, piped: &Option<Value>) -> Value {
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Sprig: round value places [roundOn]; the value
        // may be piped (`123.555 | round 2`). Arguments
        // were swapped: round 123.555555 3 returned 3 (#116).
        let (value, places, round_on) = if piped.is_some() {
            (
                to_f64_cast(last),
                to_i64_cast(&arg(0)),
                if args.len() > 1 {
                    to_f64_cast(&arg(1))
                } else {
                    0.5
                },
            )
        } else {
            (
                to_f64_cast(&arg(0)),
                to_i64_cast(&arg(1)),
                if args.len() > 2 {
                    to_f64_cast(&arg(2))
                } else {
                    0.5
                },
            )
        };
        let places = places.clamp(-100, 100);
        let pow = 10f64.powi(places as i32);
        let digit = pow * value;
        let (_, div) = (digit.trunc(), digit.fract().abs());
        let rounded = if div >= round_on {
            digit.ceil()
        } else {
            digit.floor()
        };
        // Negative values: Go math.Ceil/Floor on the
        // signed digit with div = modf fraction (signed);
        // mirror by sign.
        let rounded = if value < 0.0 {
            let d = pow * value;
            if d.fract() <= -round_on {
                d.floor()
            } else {
                d.ceil()
            }
        } else {
            rounded
        };
        json!(rounded / pow)
    }

    fn sprig_from_json_array(head: &str, last: &Value) -> Result<Value> {
        match serde_json::from_str::<Value>(&value_to_string(last)) {
            Ok(Value::Array(items)) => Ok(normalize_numbers_to_f64(Value::Array(items))),
            Ok(other) => {
                let msg = format!(
                    "json: cannot unmarshal {} into Go value of type []interface {{}}",
                    json_kind(&other)
                );
                if head.starts_with("must") {
                    bail!("error: mustFromJsonArray: {msg}")
                }
                Ok(json!([msg]))
            }
            Err(e) if head.starts_with("must") => {
                bail!("error: mustFromJsonArray: {e}")
            }
            Err(e) => Ok(json!([e.to_string()])),
        }
    }

    pub(crate) fn eval_call_fns3_f(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            args,
            eff_args: _,
            last,
            ..
        } = *call;
        let _arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "base" | "osBase" | "dir" | "osDir" | "ext" | "osExt" | "clean" | "osClean"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "base" | "osBase" => Ok(Value::String({
                // Go path.Base: "/" -> "/", "" -> ".".
                let path = value_to_string(&last);
                let trimmed = path.trim_end_matches('/');
                if trimmed.is_empty() {
                    if path.is_empty() {
                        ".".into()
                    } else {
                        "/".into()
                    }
                } else {
                    trimmed.rsplit('/').next().unwrap_or("").to_string()
                }
            })),
            "dir" | "osDir" => {
                // Go path.Dir = Clean(all but the last element):
                // Dir("a/../b") is ".", not "a/..".
                let path = value_to_string(&last);
                let trimmed = path.trim_end_matches('/');
                let dir = match trimmed.rsplit_once('/') {
                    Some((dir, _)) if !dir.is_empty() => dir.to_string(),
                    Some(_) => "/".into(),
                    None if path.starts_with('/') => "/".into(),
                    None => ".".into(),
                };
                Ok(Value::String(clean_path(&dir)))
            }
            "ext" | "osExt" => {
                let path = value_to_string(&last);
                let name = path.rsplit('/').next().unwrap_or("");
                Ok(Value::String(match name.rfind('.') {
                    Some(i) => name[i..].to_string(),
                    None => String::new(),
                }))
            }
            "clean" | "osClean" => Ok(Value::String(clean_path(&value_to_string(&last)))),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        if let Some(value) = self.eval_call_fns4_a(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_b(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_c(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_d(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_e(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_f(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_g(call)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.eval_call_fns4_h(call)? {
            return Ok(Some(value));
        }
        Ok(None)
    }

    pub(crate) fn eval_call_fns4_a(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args: _,
            last,
            piped: _,
            ctx: _,
            root: _,
        } = *call;
        let _arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(head, "isAbs" | "osIsAbs" | "urlParse") {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "isAbs" | "osIsAbs" => Ok(Value::Bool(value_to_string(&last).starts_with('/'))),
            "urlParse" => {
                let url = value_to_string(&last);
                let (url, fragment) = match url.split_once('#') {
                    Some((u, f)) => (u.to_string(), f.to_string()),
                    None => (url, String::new()),
                };
                // Scheme is [a-z][a-z0-9+.-]* followed by ':'; an
                // authority only follows "//". A bare path
                // ("foo/bar?x=1") has no host, and a query can
                // appear with no path ("http://h?q=1").
                let (scheme, after_scheme) = match url.split_once(':') {
                    Some((s, rest))
                        if !s.is_empty()
                            && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                            && s.chars().all(|c| {
                                c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
                            }) =>
                    {
                        (s.to_string(), rest.to_string())
                    }
                    _ => (String::new(), url.clone()),
                };
                let (authority, path_query, opaque) =
                    if let Some(rest) = after_scheme.strip_prefix("//") {
                        let end = rest.find(['/', '?']).unwrap_or(rest.len());
                        (
                            rest[..end].to_string(),
                            rest[end..].to_string(),
                            String::new(),
                        )
                    } else if scheme.is_empty() {
                        (String::new(), after_scheme.clone(), String::new())
                    } else {
                        // Opaque form: mailto:user@example.com
                        let (opaque, query) = match after_scheme.split_once('?') {
                            Some((o, q)) => (o.to_string(), format!("?{q}")),
                            None => (after_scheme.clone(), String::new()),
                        };
                        (String::new(), query, opaque)
                    };
                let (userinfo, hostport) = match authority.rsplit_once('@') {
                    Some((user, host)) => (user.to_string(), host.to_string()),
                    None => (String::new(), authority.clone()),
                };
                let (hostname, _port) = if let Some(stripped) = hostport.strip_prefix('[') {
                    match stripped.split_once("]:") {
                        Some((h, p)) => (h.to_string(), p.to_string()),
                        None => (stripped.trim_end_matches(']').to_string(), String::new()),
                    }
                } else {
                    match hostport.rsplit_once(':') {
                        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                            (h.to_string(), p.to_string())
                        }
                        _ => (hostport.clone(), String::new()),
                    }
                };
                let (path, query) = match path_query.split_once('?') {
                    Some((p, q)) => (p.to_string(), q.to_string()),
                    None => (path_query, String::new()),
                };
                Ok(json!({
                    "scheme": scheme, "host": hostport, "hostname": hostname,
                    "path": path, "query": query, "opaque": opaque,
                    // Sprig urlParse has no "port" key (#116);
                    // hostname/host carry it.
                    "fragment": fragment, "userinfo": userinfo,
                }))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_b(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            piped: _,
            ctx: _,
            root: _,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "urlJoin"
                | "bcrypt"
                | "htpasswd"
                | "getHostByName"
                | "date"
                | "dateInZone"
                | "date_in_zone"
                | "htmlDate"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "urlJoin" => {
                let dict = last.clone();
                let get = |k: &str| {
                    dict.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let mut url = String::new();
                if !get("scheme").is_empty() {
                    url.push_str(&get("scheme"));
                    url.push(':');
                }
                if !get("opaque").is_empty() {
                    url.push_str(&get("opaque"));
                } else {
                    if !get("host").is_empty() || !get("userinfo").is_empty() {
                        url.push_str("//");
                        if !get("userinfo").is_empty() {
                            url.push_str(&get("userinfo"));
                            url.push('@');
                        }
                        url.push_str(&get("host"));
                    }
                    url.push_str(&get("path"));
                }
                if !get("query").is_empty() {
                    url.push('?');
                    url.push_str(&get("query"));
                }
                if !get("fragment").is_empty() {
                    url.push('#');
                    url.push_str(&get("fragment"));
                }
                Ok(Value::String(url))
            }
            "bcrypt" => Ok(Value::String(bcrypt_hash(&value_to_string(&last))?)),
            "htpasswd" => {
                // htpasswd username password [bcrypt|sha|apr1];
                // the password (or algorithm) may be piped.
                let field = |i: usize| eff_args.get(i).map(value_to_string).unwrap_or_default();
                Ok(Value::String(htpasswd_entry(
                    &field(0),
                    &field(1),
                    &field(2),
                )?))
            }
            "getHostByName" => {
                // Helm disables getHostByName (returns "") so
                // rendering is deterministic and untrusted charts
                // cannot exfiltrate via DNS (#114). Live lookups
                // here returned 127.0.0.1 for localhost.
                let _ = &last;
                Ok(Value::String(String::new()))
            }
            "date" => Ok(Value::String(format_go_date(
                &value_to_string(&arg(0)),
                &date_arg_string(&last),
            ))),
            "dateInZone" | "date_in_zone" => {
                // dateInZone fmt date zone; the zone may be piped.
                let fmt = value_to_string(&arg(0));
                let date = date_arg_string(&eff_args.get(1).cloned().unwrap_or(last.clone()));
                let zone = value_to_string(&eff_args.get(2).cloned().unwrap_or(Value::Null));
                Ok(Value::String(format_go_date(
                    &fmt,
                    &convert_date_zone(&date, &zone),
                )))
            }
            "htmlDate" => Ok(Value::String(format_go_date(
                "2006-01-02",
                &date_arg_string(&last),
            ))),
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_c(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            piped,
            ctx: _,
            root: _,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "htmlDateInZone"
                | "dateModify"
                | "mustDateModify"
                | "toDate"
                | "mustToDate"
                | "duration"
                | "durationSec"
                | "mustToDuration"
                | "toDuration"
                | "durationWeeks"
                | "durationDays"
                | "durationHours"
                | "durationMinutes"
                | "durationSeconds"
                | "durationMilliseconds"
                | "durationMicroseconds"
                | "durationNanoseconds"
                | "durationRoundTo"
                | "durationTruncateTo"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "htmlDateInZone" => {
                // htmlDateInZone date zone; the zone may be piped.
                let date = date_arg_string(&eff_args.first().cloned().unwrap_or(last.clone()));
                let zone = value_to_string(&eff_args.get(1).cloned().unwrap_or(Value::Null));
                Ok(Value::String(format_go_date(
                    "2006-01-02",
                    &convert_date_zone(&date, &zone),
                )))
            }
            "dateModify" | "mustDateModify" => {
                // dateModify "-1.5h" date; the date may be piped.
                let offset = value_to_string(&eff_args.first().cloned().unwrap_or(Value::Null));
                let date = value_to_string(&eff_args.get(1).cloned().unwrap_or(last.clone()));
                match parse_go_duration_ns(&offset) {
                    Some(ns) => {
                        let parts = parse_date_value(&date);
                        let total_ns =
                            date_unix(&parts) as i128 * 1_000_000_000 + parts.nanos as i128 + ns;
                        let unix = total_ns
                            .div_euclid(1_000_000_000)
                            .clamp(i64::MIN as i128, i64::MAX as i128)
                            as i64;
                        let nanos = total_ns.rem_euclid(1_000_000_000) as u32;
                        Ok(Value::String(rfc3339_from_unix_sec(
                            unix,
                            nanos,
                            parts.offset_sec,
                            &parts.abbrev,
                        )))
                    }
                    None if head.starts_with("must") => {
                        bail!("error: mustDateModify: invalid duration {offset:?}")
                    }
                    None => Ok(Value::String(date)),
                }
            }
            "toDate" | "mustToDate" => {
                let layout = value_to_string(&arg(0));
                match parse_layout_date(&layout, &value_to_string(&last)) {
                    Some(date) => Ok(Value::String(date)),
                    None if head.starts_with("must") => {
                        bail!("error: mustToDate: cannot parse with layout {layout:?}")
                    }
                    // Sprig toDate returns the zero time on error.
                    None => Ok(Value::String("0001-01-01 00:00:00 +0000 UTC".into())),
                }
            }
            "duration" => {
                // Seconds (int or numeric string) to a Go duration.
                let secs = match &last {
                    Value::Number(n) => n.as_f64().unwrap_or(0.0),
                    _ => value_to_string(&last).trim().parse().unwrap_or(0.0),
                };
                Ok(Value::String(format_go_duration_ns((secs * 1e9) as i128)))
            }
            "durationSec" => {
                // A Go duration string to whole seconds.
                let ns = parse_go_duration_ns(&value_to_string(&last)).unwrap_or(0);
                Ok(json!((ns / 1_000_000_000) as i64))
            }
            // Helm duration helpers (#151).
            "mustToDuration" | "toDuration" => match duration_value_ns(&last) {
                Some(ns) => Ok(Value::String(format_go_duration_ns(ns))),
                None if head.starts_with("must") => {
                    bail!(
                        "error: mustToDuration: invalid duration {:?}",
                        value_to_string(&last)
                    )
                }
                None => Ok(Value::String("0s".into())),
            },
            "durationDays" | "durationHours" | "durationMinutes" | "durationSeconds"
            | "durationWeeks" => {
                let ns = duration_value_ns(&last).unwrap_or(0) as f64;
                let unit = match head {
                    "durationWeeks" => 7.0 * 86_400e9,
                    "durationDays" => 86_400e9,
                    "durationHours" => 3_600e9,
                    "durationMinutes" => 60e9,
                    _ => 1e9,
                };
                Ok(json!(ns / unit))
            }
            "durationMilliseconds" | "durationMicroseconds" | "durationNanoseconds" => {
                let ns = duration_value_ns(&last).unwrap_or(0);
                let divisor = match head {
                    "durationMilliseconds" => 1_000_000,
                    "durationMicroseconds" => 1_000,
                    _ => 1,
                };
                Ok(json!((ns / divisor) as i64))
            }
            "durationRoundTo" | "durationTruncateTo" => {
                // durationRoundTo duration multiple; the piped
                // value is the multiple (last argument).
                let (dur, multiple) = if piped.is_some() {
                    (arg(0), last.clone())
                } else {
                    (arg(0), arg(1))
                };
                let ns = duration_value_ns(&dur).unwrap_or(0);
                let m = duration_value_ns(&multiple).unwrap_or(0);
                let out = if m <= 0 {
                    ns
                } else if head == "durationTruncateTo" {
                    ns - ns % m
                } else {
                    // Go Duration.Round: half away from zero.
                    let sign = if ns < 0 { -1 } else { 1 };
                    sign * ((ns.abs() + m / 2) / m) * m
                };
                Ok(Value::String(format_go_duration_ns(out)))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_d(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args: _,
            last,
            piped: _,
            ctx: _,
            root: _,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "durationRound"
                | "ago"
                | "unixEpoch"
                | "genPrivateKey"
                | "encryptAES"
                | "decryptAES"
                | "html"
                | "js"
                | "genCA"
                | "genCAWithKey"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "durationRound" => {
                let ns = match &last {
                    Value::Number(n) => n.as_i64().unwrap_or(0) as i128,
                    _ => {
                        let text = value_to_string(&last);
                        match parse_go_duration_ns(&text) {
                            Some(ns) => ns,
                            // A date string rounds the duration since it.
                            None if text.contains('T') => {
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs() as i64)
                                    .unwrap_or(0);
                                (now - date_unix(&parse_date_value(&text))) as i128 * 1_000_000_000
                            }
                            None => 0,
                        }
                    }
                };
                // Sprig truncates to the most significant unit:
                // "2h45m" is "2h", "45m" is "45m".
                let secs = ns / 1_000_000_000;
                let sign = if secs < 0 { "-" } else { "" };
                let a = secs.abs();
                let out = if a >= 365 * 86_400 {
                    format!("{sign}{}y", a / (365 * 86_400))
                } else if a >= 30 * 86_400 {
                    format!("{sign}{}mo", a / (30 * 86_400))
                } else if a >= 7 * 86_400 {
                    format!("{sign}{}w", a / (7 * 86_400))
                } else if a >= 86_400 {
                    format!("{sign}{}d", a / 86_400)
                } else if a >= 3_600 {
                    format!("{sign}{}h", a / 3_600)
                } else if a >= 60 {
                    format!("{sign}{}m", a / 60)
                } else if a >= 1 {
                    format!("{sign}{a}s")
                } else {
                    format_go_duration_ns(ns)
                };
                Ok(Value::String(out))
            }
            "ago" => {
                let parts = parse_date_value(&value_to_string(&last));
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                Ok(Value::String(format_go_duration_ns(
                    (now - date_unix(&parts)) as i128 * 1_000_000_000,
                )))
            }
            "unixEpoch" => Ok(Value::String(
                date_unix(&parse_date_value(&value_to_string(&last))).to_string(),
            )),
            "genPrivateKey" => Ok(Value::String(gen_private_key(&value_to_string(&last))?)),
            "encryptAES" => Ok(Value::String(encrypt_aes(
                &value_to_string(&arg(0)),
                &value_to_string(&last),
            )?)),
            "decryptAES" => Ok(Value::String(decrypt_aes(
                &value_to_string(&arg(0)),
                &value_to_string(&last),
            )?)),
            // Go text/template builtins (#151).
            "html" => Ok(Value::String(
                value_to_string(&last)
                    .replace('&', "&amp;")
                    .replace('\'', "&#39;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&#34;"),
            )),
            "js" => Ok(Value::String(js_escape(&value_to_string(&last)))),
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_e(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            piped: _,
            ctx: _,
            root: _,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "genSelfSignedCert"
                | "genSelfSignedCertWithKey"
                | "genSignedCert"
                | "genSignedCertWithKey"
                | "buildCustomCert"
                | "derivePassword"
                | "until"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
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
                let cert = String::from_utf8_lossy_owned(b64_decode(&value_to_string(&arg(0))));
                let key = String::from_utf8_lossy_owned(b64_decode(&value_to_string(&arg(1))));
                if cert.is_empty() || key.is_empty() {
                    bail!("error: buildCustomCert requires base64-encoded cert and key PEM");
                }
                Ok(cert_dict(cert, key))
            }
            "derivePassword" => {
                // derivePassword counter type password user site;
                // the site may be piped (eff_args carries it last).
                let field = |i: usize| eff_args.get(i).map(value_to_string).unwrap_or_default();
                let counter: u32 = eff_args
                    .first()
                    .and_then(|v| v.as_u64())
                    .or_else(|| field(0).parse().ok())
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| {
                        anyhow::anyhow!("error: derivePassword: counter must be a positive integer")
                    })?;
                Ok(Value::String(derive_password(
                    counter,
                    &field(1),
                    &field(2),
                    &field(3),
                    &field(4),
                )?))
            }
            "until" => {
                // Sprig until counts toward the bound: until -3
                // is [0 -1 -2].
                let count = to_i64_cast(&last);
                if !(-1_000_000..=1_000_000).contains(&count) {
                    bail!("error: until count {count} exceeds template budget");
                }
                let step = if count < 0 { -1 } else { 1 };
                let mut out = Vec::new();
                let mut i = 0i64;
                while i != count {
                    out.push(json!(i));
                    i += step;
                }
                Ok(Value::Array(out))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_f(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args: _,
            last,
            piped,
            ctx: _,
            root: _,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "untilStep" | "seq" | "randInt" | "trimAll" | "trimall" | "len"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "untilStep" => {
                let operands: Vec<i64> = args.iter().chain(piped.iter()).map(to_i64_cast).collect();
                let start = operands.first().copied().unwrap_or(0);
                let stop = operands.get(1).copied().unwrap_or(0);
                let step = operands.get(2).copied().unwrap_or(0);
                if step == 0 {
                    bail!("error: untilStep step must not be zero");
                }
                let mut out = Vec::new();
                let mut i = start;
                while (if step > 0 { i < stop } else { i > stop }) && out.len() < 10000 {
                    out.push(json!(i));
                    match i.checked_add(step) {
                        Some(next) => i = next,
                        None => break,
                    }
                }
                Ok(Value::Array(out))
            }
            "seq" => {
                // Sprig/GNU forms: seq end | seq start end |
                // seq start step end.
                let nums: Vec<i64> = args.iter().chain(piped.iter()).map(to_i64_cast).collect();
                let (start, step, stop) = match nums.as_slice() {
                    [end] => (1, if *end >= 1 { 1 } else { -1 }, *end),
                    [start, end] => (*start, if end >= start { 1 } else { -1 }, *end),
                    [start, step, end, ..] => (*start, *step, *end),
                    _ => (1, 1, 0),
                };
                if step == 0 {
                    bail!("error: seq step must not be zero");
                }
                let mut out = Vec::new();
                let mut i = start;
                while (if step > 0 { i <= stop } else { i >= stop }) && out.len() < 10000 {
                    out.push(i.to_string());
                    match i.checked_add(step) {
                        Some(next) => i = next,
                        None => break,
                    }
                }
                Ok(Value::String(out.join(" ")))
            }
            "randInt" => {
                let operands: Vec<i64> = args.iter().chain(piped.iter()).map(to_i64_cast).collect();
                let (min, max) = match operands.as_slice() {
                    [min, max, ..] => (*min, *max),
                    _ => (0, 0),
                };
                if max <= min {
                    bail!("error: randInt requires max greater than min");
                }
                // Fail loudly: silently falling back to zero
                // bytes makes randInt predictable (and bypassed
                // the FIPS DRBG).
                let bytes: [u8; 8] = random_bytes(8)?
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
                let span = (max as i128 - min as i128) as u64;
                Ok(json!(
                    (min as i128 + (u64::from_le_bytes(bytes) % span) as i128) as i64
                ))
            }
            "trimAll" | "trimall" => Ok(Value::String(
                value_to_string(&last)
                    .trim_matches(|c| value_to_string(&arg(0)).contains(c))
                    .to_string(),
            )),
            // Go builtin len: string (bytes), slice, map only.
            // `len 5` / `len .Values.missing` error in Helm
            // instead of reading as 0.
            "len" => {
                if args.len() + usize::from(piped.is_some()) != 1 {
                    bail!("error: len requires exactly one argument");
                }
                match &last {
                    _ if sentinel_bytes(&last).is_some() => {
                        Ok(json!(sentinel_bytes(&last).unwrap().len()))
                    }
                    Value::Array(a) => Ok(json!(a.len())),
                    Value::Object(o) => Ok(json!(o.len())),
                    Value::String(s) => Ok(json!(s.len())),
                    other => bail!("error: len of type {}", go_type_name(other)),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_g(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts,
            args,
            eff_args: _,
            last,
            piped,
            ctx,
            root,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            "eq" | "ne" | "not" | "and" | "or" | "include" | "template"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            "eq" => {
                // Go: eq arg1 arg2... (piped value is last);
                // arg1 is compared against each candidate, and
                // incompatible kinds error (see eq_checked).
                let candidates: Vec<&Value> = args.iter().chain(piped.iter()).collect();
                if candidates.len() < 2 {
                    bail!("error: missing argument for eq");
                }
                let mut equal = false;
                for candidate in &candidates[1..] {
                    if eq_checked(candidates[0], candidate)? {
                        equal = true;
                        break;
                    }
                }
                Ok(Value::Bool(equal))
            }
            "ne" => {
                let candidates: Vec<&Value> = args.iter().chain(piped.iter()).collect();
                if candidates.len() != 2 {
                    bail!("error: ne requires exactly two arguments");
                }
                Ok(Value::Bool(!eq_checked(candidates[0], candidates[1])?))
            }
            "not" => {
                if args.len() + usize::from(piped.is_some()) != 1 {
                    bail!("error: not requires exactly one argument");
                }
                Ok(Value::Bool(!truthy(&last)))
            }
            // Go: `and` returns its first empty argument (or the
            // last), `or` its first non-empty argument (or the
            // last); the piped value is the final argument. Both
            // require at least one argument.
            "and" => {
                if args.is_empty() && piped.is_none() {
                    bail!("error: missing argument for and");
                }
                Ok(args
                    .iter()
                    .chain(piped.iter())
                    .find(|a| !truthy(a))
                    .cloned()
                    .unwrap_or_else(|| last.clone()))
            }
            "or" => {
                if args.is_empty() && piped.is_none() {
                    bail!("error: missing argument for or");
                }
                Ok(args
                    .iter()
                    .chain(piped.iter())
                    .find(|a| truthy(a))
                    .cloned()
                    .unwrap_or_else(|| last.clone()))
            }
            "include" | "template" => {
                let name = value_to_string(&arg(0));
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
                Ok(Value::String(self.render_include(
                    &name,
                    &Rc::new(inner_ctx),
                    ctx_expr,
                    root,
                )?))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4_h(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
        let CallArgs {
            head,
            parts: _,
            args,
            eff_args,
            last,
            piped: _,
            ctx: _,
            root,
        } = *call;
        let arg = |i: usize| -> Value { args.get(i).cloned().unwrap_or(Value::Null) };
        // Dispatch guard: do not clone `last` (can be a whole
        // .Values subtree) for heads this group does not handle.
        if !matches!(
            head,
            ".Capabilities.APIVersions.Has"
                | "$.Capabilities.APIVersions.Has"
                | ".Files.Get"
                | ".Files.GetBytes"
                | ".Files.Glob"
                | ".Files.Lines"
                | ".Files.AsSecrets"
                | ".Files.AsConfig"
        ) {
            return Ok(None);
        }
        let last = last.clone();
        let result: Result<Value> = match head {
            ".Capabilities.APIVersions.Has" | "$.Capabilities.APIVersions.Has" => {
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
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eval_extra_sprig_groups() {
        let renderer = Renderer::new(&Chart::default());
        let ctx = json!({"Values": {}});
        assert_eq!(renderer.render("{{ squote \"x\" }}", &ctx).unwrap(), "'x'");
        assert_eq!(renderer.render("{{ atoi \"42\" }}", &ctx).unwrap(), "42");
        assert_eq!(renderer.render("{{ mod 7 3 }}", &ctx).unwrap(), "1");
        // getHostByName: Helm disables DNS in templates; always "".
        for name in ["127.0.0.1", "localhost", "example.com"] {
            assert_eq!(
                renderer
                    .render(&format!("{{{{ getHostByName \"{name}\" }}}}"), &ctx)
                    .unwrap(),
                ""
            );
        }
        // bcrypt/htpasswd/dateInZone through the template surface.
        // bcrypt/apr1 fail closed in FIPS builds (#112).
        #[cfg(not(feature = "fips"))]
        {
            let hash = renderer.render("{{ bcrypt \"pw\" }}", &ctx).unwrap();
            assert!(hash.starts_with("$2a$10$") && hash.len() == 60, "{hash}");
            let entry = renderer
                .render("{{ htpasswd \"alice\" \"pw\" \"apr1\" }}", &ctx)
                .unwrap();
            assert!(entry.starts_with("alice:$apr1$"), "{entry}");
        }
        if std::path::Path::new("/usr/share/zoneinfo/America/New_York").exists()
            || std::path::Path::new("/var/db/timezone/zoneinfo/America/New_York").exists()
        {
            assert_eq!(
                renderer
                    .render(
                        "{{ dateInZone \"2006-01-02 15:04 MST\" \"2026-07-15T12:00:00Z\" \"America/New_York\" }}",
                        &ctx
                    )
                    .unwrap(),
                "2026-07-15 08:00 EDT"
            );
            assert_eq!(
                renderer
                    .render(
                        "{{ htmlDateInZone \"2026-01-01T02:00:00Z\" \"America/New_York\" }}",
                        &ctx
                    )
                    .unwrap(),
                "2025-12-31"
            );
        }
    }
}
