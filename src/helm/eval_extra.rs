// SPDX-License-Identifier: Apache-2.0
//! Sprig function groups 3-4 (split from helm.rs, #87).

use super::*;

impl Renderer {
    pub(crate) fn eval_call_fns3(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "sortAlpha" => {
                let mut items: Vec<String> = last
                    .as_array()
                    .map(|a| a.iter().map(value_to_string).collect())
                    .unwrap_or_default();
                items.sort();
                Ok(Value::Array(items.into_iter().map(Value::String).collect()))
            }
            "without" | "mustWithout" => {
                // `without $list 1 2`, `$list | without 1`, and
                // the sprig pipeline form `1 | without $list`.
                let (list, omit): (Value, Vec<Value>) = if piped.is_some() && last.is_array() {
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
            "mustToPrettyJson" => Ok(Value::String(
                serde_json::to_string_pretty(&last).unwrap_or_default(),
            )),
            "mustToRawJson" => Ok(Value::String(last.to_string())),
            "fromJson" | "mustFromJson" => match serde_json::from_str(&value_to_string(&last)) {
                Ok(value) => Ok(value),
                Err(e) if head.starts_with("must") => {
                    bail!("error: mustFromJson: {e}")
                }
                Err(_) => Ok(json!({})),
            },
            "fromYamlArray" | "mustFromYamlArray" => {
                match crate::yaml::from_str(&value_to_string(&last)) {
                    Ok(value) => Ok(value),
                    Err(e) if head.starts_with("must") => {
                        bail!("error: mustFromYamlArray: {e}")
                    }
                    Err(_) => Ok(json!([])),
                }
            }
            "typeIs" | "typeIsLike" => Ok(Value::Bool({
                let want = value_to_string(&arg(0));
                let got = match &last {
                    Value::Object(_) => "map[string]interface {}",
                    Value::Array(_) => "[]interface {}",
                    Value::String(_) => "string",
                    Value::Bool(_) => "bool",
                    Value::Number(n) if n.is_i64() || n.is_u64() => "int64",
                    Value::Number(_) => "float64",
                    Value::Null => "<nil>",
                };
                want == got
                    || (head == "typeIsLike"
                        && (want.starts_with("map") && last.is_object()
                            || want.starts_with("[]") && last.is_array()))
                    || want == "map" && last.is_object()
                    || want == "slice" && last.is_array()
            })),
            "typeOf" => Ok(Value::String(
                match &last {
                    Value::Object(_) => "map[string]interface {}",
                    Value::Array(_) => "[]interface {}",
                    Value::String(_) => "string",
                    Value::Bool(_) => "bool",
                    Value::Number(n) if n.is_i64() || n.is_u64() => "int64",
                    Value::Number(_) => "float64",
                    Value::Null => "<nil>",
                }
                .into(),
            )),
            "prepend" | "mustPrepend" => {
                let (list, item) = if piped.is_some() && last.is_array() {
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
            "slice" | "mustSlice" => {
                // `slice $list 1 3` and `$list | slice 1 3`.
                let (list, indices): (Value, Vec<Value>) =
                    if eff_args.first().is_some_and(Value::is_array) {
                        (eff_args[0].clone(), eff_args[1..].to_vec())
                    } else if eff_args.last().is_some_and(Value::is_array) {
                        (
                            eff_args[eff_args.len() - 1].clone(),
                            eff_args[..eff_args.len() - 1].to_vec(),
                        )
                    } else {
                        (Value::Null, Vec::new())
                    };
                let items = list.as_array().cloned().unwrap_or_default();
                let start = indices
                    .first()
                    .map(to_i64_cast)
                    .unwrap_or(0)
                    .clamp(0, items.len() as i64) as usize;
                let end = indices
                    .get(1)
                    .map(to_i64_cast)
                    .map(|e| e.clamp(0, items.len() as i64) as usize)
                    .unwrap_or(items.len());
                Ok(Value::Array(
                    items
                        .into_iter()
                        .skip(start)
                        .take(end.saturating_sub(start))
                        .collect(),
                ))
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
                last.as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| Value::String(value_to_string(v)))
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
            "all" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().all(truthy))
                    .unwrap_or_else(|| truthy(&last)),
            )),
            "any" => Ok(Value::Bool(
                last.as_array()
                    .map(|a| a.iter().any(truthy))
                    .unwrap_or_else(|| truthy(&last)),
            )),
            "deepEqual" => Ok(Value::Bool(arg(0) == last)),
            "squote" => Ok(Value::String(format!(
                "'{}'",
                eff_args
                    .iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join("' '")
            ))),
            "plural" => Ok(Value::String(if arg(0).as_i64() == Some(1) {
                value_to_string(&arg(1))
            } else {
                value_to_string(&arg(2))
            })),
            "wrap" => {
                let width = (arg(0).as_u64().unwrap_or(80) as usize).max(1);
                let mut lines = Vec::new();
                let mut line = String::new();
                for word in value_to_string(&last).split_whitespace() {
                    if !line.is_empty() && line.len() + 1 + word.len() > width {
                        lines.push(std::mem::take(&mut line));
                    }
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(word);
                }
                if !line.is_empty() {
                    lines.push(line);
                }
                Ok(Value::String(lines.join("\n")))
            }
            "wrapWith" => {
                let width = (arg(0).as_u64().unwrap_or(80) as usize).max(1);
                let source = value_to_string(&last);
                let separator = value_to_string(&arg(1));
                // Separator is inserted per chunk: a long
                // separator with width 1 amplifies hugely.
                let chunks = source.len().div_ceil(width);
                if source
                    .len()
                    .saturating_add(chunks.saturating_mul(separator.len()))
                    > MAX_TEMPLATE_STRING
                {
                    bail!("error: template string too large");
                }
                let wrapped = source
                    .chars()
                    .collect::<Vec<_>>()
                    .chunks(width)
                    .map(|c| c.iter().collect::<String>())
                    .collect::<Vec<_>>()
                    .join(&separator);
                Ok(Value::String(wrapped))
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
            "floor" => Ok(json!(last.as_f64().unwrap_or(0.0).floor())),
            "ceil" => Ok(json!(last.as_f64().unwrap_or(0.0).ceil())),
            "round" => {
                let places = to_i64_cast(&arg(0)).clamp(-100, 100);
                let factor = 10f64.powi(places as i32);
                Ok(json!(
                    (last.as_f64().unwrap_or(0.0) * factor).round() / factor
                ))
            }
            "atoi" => Ok(json!(value_to_string(&last).parse::<i64>().unwrap_or(0))),
            "fromJsonArray" | "mustFromJsonArray" => {
                Ok(serde_json::from_str(&value_to_string(&last)).unwrap_or(json!([])))
            }
            "b32enc" => Ok(Value::String(b32_encode(value_to_string(&last).as_bytes()))),
            "b32dec" => Ok(Value::String(
                String::from_utf8_lossy(&b32_decode(&value_to_string(&last))).to_string(),
            )),
            "md5sum" => Ok(Value::String(md5_hex(value_to_string(&last).as_bytes()))),
            "sha512sum" => {
                use sha2::Digest;
                Ok(Value::String(
                    sha2::Sha512::digest(value_to_string(&last).as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                ))
            }
            "adler32sum" => {
                let (mut a, mut b) = (1u32, 0u32);
                for byte in value_to_string(&last).bytes() {
                    a = (a + byte as u32) % 65521;
                    b = (b + a) % 65521;
                }
                Ok(Value::String(format!("{}", (b << 16) | a)))
            }
            "randAscii" => {
                let n = arg(0).as_u64().unwrap_or(0).min(1024) as usize;
                let bytes = random_bytes(n)?;
                Ok(Value::String(
                    bytes.iter().map(|b| (b'!' + b % 94) as char).collect(),
                ))
            }
            "randBytes" => {
                let n = arg(0).as_u64().unwrap_or(0).min(1024) as usize;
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
                // Go path.Dir: "/" -> "/", "a" -> ".", "/a" -> "/".
                let path = value_to_string(&last);
                let trimmed = path.trim_end_matches('/');
                Ok(Value::String(if trimmed.is_empty() {
                    if path.starts_with('/') {
                        "/".into()
                    } else {
                        ".".into()
                    }
                } else {
                    match trimmed.rsplit_once('/') {
                        Some((dir, _)) if !dir.is_empty() => dir.trim_end_matches('/').to_string(),
                        Some(_) => "/".into(),
                        None => ".".into(),
                    }
                }))
            }
            "ext" | "osExt" => {
                let path = value_to_string(&last);
                let name = path.rsplit('/').next().unwrap_or("");
                Ok(Value::String(match name.rfind('.') {
                    Some(i) => name[i..].to_string(),
                    None => String::new(),
                }))
            }
            "clean" | "osClean" => {
                let path = value_to_string(&last);
                let absolute = path.starts_with('/');
                let mut parts: Vec<&str> = Vec::new();
                for part in path.split('/') {
                    match part {
                        "" | "." => {}
                        ".." => {
                            if parts.last().map(|p| *p != "..").unwrap_or(false) {
                                parts.pop();
                            } else if !absolute {
                                parts.push("..");
                            }
                        }
                        other => parts.push(other),
                    }
                }
                let joined = parts.join("/");
                Ok(Value::String(if absolute {
                    format!("/{joined}")
                } else if joined.is_empty() {
                    ".".into()
                } else {
                    joined
                }))
            }
            _ => return Ok(None),
        };
        Ok(Some(result?))
    }

    pub(crate) fn eval_call_fns4(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "isAbs" | "osIsAbs" => Ok(Value::Bool(value_to_string(&last).starts_with('/'))),
            "urlParse" => {
                let url = value_to_string(&last);
                let (url, fragment) = match url.split_once('#') {
                    Some((u, f)) => (u.to_string(), f.to_string()),
                    None => (url, String::new()),
                };
                let (scheme, rest) = url.split_once("://").unwrap_or(("", url.as_str()));
                let (authority, path) = match rest.find('/') {
                    Some(i) => (&rest[..i], &rest[i..]),
                    None => (rest, ""),
                };
                let (userinfo, hostport) = match authority.rsplit_once('@') {
                    Some((user, host)) => (user.to_string(), host),
                    None => (String::new(), authority),
                };
                let (hostname, port) = if let Some(stripped) = hostport.strip_prefix('[') {
                    match stripped.split_once("]:") {
                        Some((h, p)) => (h.to_string(), p.to_string()),
                        None => (stripped.trim_end_matches(']').to_string(), String::new()),
                    }
                } else {
                    match hostport.rsplit_once(':') {
                        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => {
                            (h.to_string(), p.to_string())
                        }
                        _ => (hostport.to_string(), String::new()),
                    }
                };
                let (path, query) = path.split_once('?').unwrap_or((path, ""));
                Ok(json!({
                    "scheme": scheme, "host": hostport, "hostname": hostname,
                    "path": path, "query": query, "opaque": "",
                    "fragment": fragment, "userinfo": userinfo, "port": port,
                }))
            }
            "urlJoin" => {
                let dict = last.clone();
                let get = |k: &str| {
                    dict.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let mut url = format!("{}://{}{}", get("scheme"), get("host"), get("path"));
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
                // Real DNS (sprig semantics), not an echo of the
                // hostname: charts use this where an IP is
                // required, and echoing silently produced invalid
                // manifests offline. Unresolvable -> "" (sprig
                // panics on empty results; empty is checkable).
                Ok(Value::String(get_host_by_name(&value_to_string(&last))))
            }
            "date" => Ok(Value::String(format_go_date(
                &value_to_string(&arg(0)),
                &date_arg_string(&last),
            ))),
            "dateInZone" => {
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
                        let unix = total_ns.div_euclid(1_000_000_000) as i64;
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
                    None => Ok(Value::String(value_to_string(&last))),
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
            "durationRound" => {
                let ns = match &last {
                    Value::Number(n) => n.as_i64().unwrap_or(0) as i128,
                    _ => parse_go_duration_ns(&value_to_string(&last)).unwrap_or(0),
                };
                // Round to the most significant unit.
                let unit: i128 = if ns.abs() >= 3_600_000_000_000 {
                    3_600_000_000_000
                } else if ns.abs() >= 60_000_000_000 {
                    60_000_000_000
                } else {
                    1_000_000_000
                };
                let rounded = ((ns + unit / 2 * ns.signum()) / unit) * unit;
                Ok(Value::String(format_go_duration_ns(rounded)))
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
            "genPrivateKey" => Ok(Value::String(gen_private_key(&value_to_string(&arg(0)))?)),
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
                let cert =
                    String::from_utf8_lossy(&b64_decode(&value_to_string(&arg(0)))).to_string();
                let key =
                    String::from_utf8_lossy(&b64_decode(&value_to_string(&arg(1)))).to_string();
                if cert.is_empty() || key.is_empty() {
                    bail!("error: buildCustomCert requires base64-encoded cert and key PEM");
                }
                Ok(cert_dict(cert, key))
            }
            "derivePassword" => {
                bail!("error: function not supported")
            }
            "until" => {
                // Sprig until counts toward the bound: until -3
                // is [0 -1 -2].
                let count = to_i64_cast(&arg(0)).clamp(-10000, 10000);
                let step = if count < 0 { -1 } else { 1 };
                let mut out = Vec::new();
                let mut i = 0i64;
                while i != count {
                    out.push(json!(i));
                    i += step;
                }
                Ok(Value::Array(out))
            }
            "untilStep" => {
                let start = to_i64_cast(&arg(0));
                let stop = to_i64_cast(&arg(1));
                let step = to_i64_cast(&arg(2));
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
                let nums: Vec<i64> = args.iter().map(to_i64_cast).collect();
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
                let mut bytes = [0u8; 8];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                let span = (max as i128 - min as i128) as u64;
                Ok(json!(min + (u64::from_le_bytes(bytes) % span) as i64))
            }
            "trimAll" | "trimall" => Ok(Value::String(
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
            "eq" => {
                // Go: eq arg1 arg2... (piped value is last).
                let candidates: Vec<&Value> = args.iter().chain(piped.iter()).collect();
                Ok(Value::Bool(
                    candidates.len() >= 2
                        && candidates[1..]
                            .iter()
                            .any(|c| values_equal(candidates[0], c)),
                ))
            }
            "ne" => {
                let candidates: Vec<&Value> = args.iter().chain(piped.iter()).collect();
                Ok(Value::Bool(
                    candidates.len() >= 2 && !values_equal(candidates[0], candidates[1]),
                ))
            }
            "not" => Ok(Value::Bool(!truthy(&last))),
            // Go: `and` returns its first empty argument (or the
            // last), `or` its first non-empty argument (or the
            // last); the piped value is the final argument.
            "and" => Ok(args
                .iter()
                .chain(piped.iter())
                .find(|a| !truthy(a))
                .cloned()
                .unwrap_or_else(|| last.clone())),
            "or" => Ok(args
                .iter()
                .chain(piped.iter())
                .find(|a| truthy(a))
                .cloned()
                .unwrap_or_else(|| last.clone())),
            "include" | "template" => {
                let name = value_to_string(&arg(0));
                let inner_ctx = if args.len() > 1 { arg(1) } else { ctx.clone() };
                let ctx_expr = parts.get(2).copied().unwrap_or(".");
                Ok(Value::String(
                    self.render_include(&name, &inner_ctx, ctx_expr, root)?,
                ))
            }
            ".Capabilities.APIVersions.Has" => {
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

/// Resolve a hostname to one IP string (IPv4 preferred), or ""
/// when it does not resolve. IP literals pass through. Names
/// are validated as DNS labels first so a template value cannot
/// smuggle a `host:port`/userinfo form into the resolver.
pub(crate) fn get_host_by_name(name: &str) -> String {
    use std::net::ToSocketAddrs;
    let name = name.trim().trim_end_matches('.');
    if name.is_empty() || name.len() > 253 {
        return String::new();
    }
    if let Ok(ip) = name.parse::<std::net::IpAddr>() {
        return ip.to_string();
    }
    let valid = name.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    if !valid {
        return String::new();
    }
    // The system resolver has no timeout: run it on a side
    // thread with a deadline and a concurrency cap so a chart
    // ranging over unresolvable names cannot pile up blocked
    // threads or stall the render indefinitely.
    static IN_FLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if IN_FLIGHT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 16 {
        IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return String::new();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let owned = name.to_string();
    let spawned = std::thread::Builder::new()
        .name("helm-dns".into())
        .spawn(move || {
            let result = match (owned.as_str(), 0).to_socket_addrs() {
                Ok(addrs) => {
                    let addrs: Vec<std::net::IpAddr> = addrs.map(|a| a.ip()).collect();
                    addrs
                        .iter()
                        .find(|ip| ip.is_ipv4())
                        .or_else(|| addrs.first())
                        .map(|ip| ip.to_string())
                        .unwrap_or_default()
                }
                Err(_) => String::new(),
            };
            let _ = tx.send(result);
            IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        });
    if spawned.is_err() {
        IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return String::new();
    }
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap_or_default()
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
        // getHostByName: literals pass through, localhost
        // resolves to an IP, garbage resolves to "".
        assert_eq!(get_host_by_name("127.0.0.1"), "127.0.0.1");
        assert_eq!(get_host_by_name("::1"), "::1");
        assert!(
            get_host_by_name("localhost")
                .parse::<std::net::IpAddr>()
                .is_ok()
        );
        assert_eq!(get_host_by_name("bad host!"), "");
        assert_eq!(get_host_by_name(""), "");
        assert_eq!(
            renderer
                .render("{{ getHostByName \"127.0.0.1\" }}", &ctx)
                .unwrap(),
            "127.0.0.1"
        );
        // bcrypt/htpasswd/dateInZone through the template surface.
        let hash = renderer.render("{{ bcrypt \"pw\" }}", &ctx).unwrap();
        assert!(hash.starts_with("$2a$10$") && hash.len() == 60, "{hash}");
        let entry = renderer
            .render("{{ htpasswd \"alice\" \"pw\" \"apr1\" }}", &ctx)
            .unwrap();
        assert!(entry.starts_with("alice:$apr1$"), "{entry}");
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
