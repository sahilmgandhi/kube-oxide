// SPDX-License-Identifier: Apache-2.0
//! Sprig function groups 3-4 (split from helm.rs, #87).

use super::*;

impl Renderer {
    #[allow(unused_variables)]
    pub(crate) fn eval_call_fns3(&self, call: &CallArgs<'_>) -> Result<Option<Value>> {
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
            "sortAlpha" => {
                let mut items: Vec<String> = last
                    .as_array()
                    .map(|a| a.iter().map(value_to_string).collect())
                    .unwrap_or_default();
                items.sort();
                Ok(Value::Array(items.into_iter().map(Value::String).collect()))
            }
            "without" | "mustWithout" => Ok(Value::Array(
                arg(0)
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|v| !args[1..].contains(v))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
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
            "mustToPrettyJson" | "mustToRawJson" => Ok(Value::String(last.to_string())),
            "fromJson" | "mustFromJson" => {
                Ok(serde_json::from_str(&value_to_string(&last)).unwrap_or(json!({})))
            }
            "fromYamlArray" | "mustFromYamlArray" => {
                Ok(crate::yaml::from_str(&value_to_string(&last)).unwrap_or(json!([])))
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
                let (list, item) = if piped.is_some() {
                    (last.clone(), arg(0))
                } else {
                    (arg(0), arg(1))
                };
                let mut out = vec![item];
                out.extend(list.as_array().cloned().unwrap_or_default());
                Ok(Value::Array(out))
            }
            "slice" | "mustSlice" => {
                let list = eff_args.first().cloned().unwrap_or(Value::Null);
                let items = list.as_array().cloned().unwrap_or_default();
                let start = eff_args.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let end = eff_args
                    .get(2)
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize)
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
                let wrapped = value_to_string(&last)
                    .chars()
                    .collect::<Vec<_>>()
                    .chunks(width)
                    .map(|c| c.iter().collect::<String>())
                    .collect::<Vec<_>>()
                    .join(&value_to_string(&arg(1)));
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
                let places = arg(0).as_i64().unwrap_or(0);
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
                let mut bytes = vec![0u8; n];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                Ok(Value::String(
                    bytes.iter().map(|b| (b'!' + b % 94) as char).collect(),
                ))
            }
            "randBytes" => {
                let n = arg(0).as_u64().unwrap_or(0).min(1024) as usize;
                let mut bytes = vec![0u8; n];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = file.read_exact(&mut bytes);
                }
                Ok(Value::String(b64_encode(&bytes)))
            }
            "semver" => {
                let (major, minor, patch) = parse_semver(&value_to_string(&last));
                Ok(json!({
                    "Major": major, "Minor": minor, "Patch": patch,
                    "Prerelease": "", "Metadata": "",
                    "Original": value_to_string(&last),
                }))
            }
            "base" | "osBase" => Ok(Value::String(
                value_to_string(&last)
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string(),
            )),
            "dir" | "osDir" => {
                let path = value_to_string(&last);
                Ok(Value::String(
                    match path.trim_end_matches('/').rsplit_once('/') {
                        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
                        Some(_) => "/".into(),
                        None => ".".into(),
                    },
                ))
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

    #[allow(unused_variables)]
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
                let (scheme, rest) = url.split_once("://").unwrap_or(("", url.as_str()));
                let (host, path) = match rest.find('/') {
                    Some(i) => (&rest[..i], &rest[i..]),
                    None => (rest, ""),
                };
                let (path, query) = path.split_once('?').unwrap_or((path, ""));
                Ok(json!({
                    "scheme": scheme, "host": host, "hostname": host.split(':').next().unwrap_or(""),
                    "path": path, "query": query, "opaque": "", "fragment": "",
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
                Ok(Value::String(url))
            }
            "htpasswd" => bail!("error: htpasswd not supported"),
            "getHostByName" => Ok(Value::String(value_to_string(&last))),
            "date" => Ok(Value::String(format_go_date(
                &value_to_string(&arg(0)),
                &value_to_string(&last),
            ))),
            "dateInZone" => Ok(Value::String(format_go_date(
                &value_to_string(&arg(0)),
                &value_to_string(&eff_args.get(1).cloned().unwrap_or(last.clone())),
            ))),
            "htmlDate" => Ok(Value::String(format_go_date(
                "2006-01-02",
                &value_to_string(&last),
            ))),
            "htmlDateInZone" => Ok(Value::String(format_go_date(
                "2006-01-02",
                &value_to_string(&eff_args.first().cloned().unwrap_or(last.clone())),
            ))),
            "dateModify" | "mustDateModify" => {
                // Returns the (unmodified) date; offset arithmetic is a
                // documented gap, but the value stays a real date.
                Ok(eff_args.get(1).cloned().unwrap_or(last.clone()))
            }
            "toDate" | "mustToDate" => Ok(Value::String(value_to_string(&last))),
            "duration" | "durationSec" => {
                let secs = value_to_string(&last).parse::<i64>().unwrap_or(0);
                Ok(Value::String(format_duration(secs)))
            }
            "durationRound" => Ok(Value::String(value_to_string(&last))),
            "ago" | "unixEpoch" => Ok(json!(0)),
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
            "until" => Ok(Value::Array(
                (0..arg(0).as_i64().unwrap_or(0).clamp(0, 10000))
                    .map(|i| json!(i))
                    .collect(),
            )),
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
                    [end] => (1, 1, *end),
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
            "trimAll" => Ok(Value::String(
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
    }
}
