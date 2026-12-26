// SPDX-License-Identifier: Apache-2.0
//! Release storage and values (split from helm_cmd.rs, #87).

use super::*;

pub(crate) async fn helm_releases(
    client: &crate::client::KubeClient,
    namespace: Option<&str>,
) -> Result<Vec<crate::types::HelmRelease>> {
    let def = resolve_def(client, "secrets").await?;
    let secrets = client
        .list_label_selector(&def.gvr, namespace, "owner=helm")
        .await?;
    let mut releases = Vec::new();
    for secret in &secrets {
        let secret = crate::types::Secret::parse(secret);
        let data = secret.data_value("release").unwrap_or("");
        // secret data is base64 of the payload string
        let payload = String::from_utf8_lossy_owned(crate::helm::b64_decode(data));
        if let Some(release) = crate::helm::decode_release_payload(payload.trim()) {
            // Payload decoding stays in helm::crypto (Value);
            // everything downstream is the typed release (#85).
            let release = crate::types::HelmRelease::parse(&release);
            let secret_name = secret.metadata.name.unwrap_or("");
            let secret_ns = secret.metadata.namespace.unwrap_or("");
            let label_owner = secret.metadata.label("owner").unwrap_or("");
            let expected = format!(
                "sh.helm.release.v1.{}.v{}",
                release.name(),
                release.version()
            );
            if label_owner == "helm" && secret_name == expected && secret_ns == release.namespace()
            {
                releases.push(release);
            }
        }
    }
    releases.sort_by_key(|r| r.version());
    Ok(releases)
}

pub(crate) fn helm_latest(
    releases: &[crate::types::HelmRelease],
    name: &str,
) -> Option<crate::types::HelmRelease> {
    releases
        .iter()
        .filter(|r| r.name() == name)
        .max_by_key(|r| r.version())
        .cloned()
}

/// The release Secret as upstream Helm writes it: labels
/// owner/name/status/version plus `modifiedAt` (unix seconds).
pub(crate) fn helm_release_secret(
    release: &crate::types::HelmRelease,
    modified_at: i64,
) -> Result<Value> {
    let name = release.name();
    let namespace = release.namespace.as_deref().unwrap_or("default");
    let version = release.version.unwrap_or(1);
    let status = release
        .info
        .as_ref()
        .and_then(|i| i.status.as_deref())
        .unwrap_or("deployed");
    let payload = crate::helm::release_payload(&serde_json::to_value(release)?);
    Ok(json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": format!("sh.helm.release.v1.{name}.v{version}"),
            "namespace": namespace,
            "labels": {
                "modifiedAt": modified_at.to_string(),
                "name": name,
                "owner": "helm",
                "status": status,
                "version": version.to_string(),
            }
        },
        "type": "helm.sh/release.v1",
        "data": {"release": crate::helm::b64_encode(payload.as_bytes())}
    }))
}

pub(crate) async fn helm_store_release(
    client: &crate::client::KubeClient,
    release: &crate::types::HelmRelease,
) -> Result<()> {
    let name = release.name();
    let namespace = release.namespace.as_deref().unwrap_or("default");
    let version = release.version.unwrap_or(1);
    let secret = helm_release_secret(release, crate::resource::now_unix())?;
    let def = resolve_def(client, "secrets").await?;
    let _ = client
        .delete(
            &def.gvr,
            Some(namespace),
            &format!("sh.helm.release.v1.{name}.v{version}"),
        )
        .await;
    client.create(&def.gvr, Some(namespace), secret).await?;
    Ok(())
}

/// --history-max: delete oldest release Secrets beyond `max`
/// (0 = unlimited, like Helm).
pub(crate) async fn helm_prune_history(
    client: &crate::client::KubeClient,
    namespace: &str,
    release_name: &str,
    max: usize,
) -> Result<()> {
    if max == 0 {
        return Ok(());
    }
    let releases = helm_releases(client, Some(namespace)).await?;
    let mut versions: Vec<u64> = releases
        .iter()
        .filter(|r| r.name() == release_name)
        .map(|r| r.version())
        .collect();
    versions.sort_unstable();
    if versions.len() <= max {
        return Ok(());
    }
    let def = resolve_def(client, "secrets").await?;
    for version in &versions[..versions.len() - max] {
        let _ = client
            .delete(
                &def.gvr,
                Some(namespace),
                &format!("sh.helm.release.v1.{release_name}.v{version}"),
            )
            .await;
    }
    Ok(())
}

pub(crate) fn split_set_pairs(pair: &str) -> Vec<String> {
    // Split on commas not inside {list}/[array]/"string" and not
    // escaped with \, (#114: --set-json 'arr=[1,2,3]' split
    // inside the array and failed).
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut brace_depth = 0i32;
    let mut bracket_depth = 0i32;
    let mut in_double = false;
    let mut chars = pair.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    if next == ',' && !in_double {
                        cur.push(',');
                    } else {
                        cur.push(c);
                        cur.push(next);
                    }
                }
            }
            '"' => {
                in_double.toggle();
                cur.push(c);
            }
            '{' if !in_double => {
                brace_depth += 1;
                cur.push(c);
            }
            '}' if !in_double => {
                brace_depth = (brace_depth - 1).max(0);
                cur.push(c);
            }
            '[' if !in_double => {
                bracket_depth += 1;
                cur.push(c);
            }
            ']' if !in_double => {
                bracket_depth = (bracket_depth - 1).max(0);
                cur.push(c);
            }
            ',' if brace_depth == 0 && bracket_depth == 0 && !in_double => {
                out.push(std::mem::take(&mut cur))
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn parse_set_value(raw: &str) -> Value {
    parse_set_value_depth(raw, 0)
}

fn parse_set_value_depth(raw: &str, depth: usize) -> Value {
    // `--set a={{{{{...}}}}}` recurses once per brace level;
    // cap the nesting instead of overflowing the stack.
    if depth > 128 {
        return Value::String(raw.into());
    }
    if raw.starts_with('{') && raw.ends_with('}') && raw.len() >= 2 {
        return Value::Array(
            split_set_pairs(&raw[1..raw.len() - 1])
                .iter()
                .map(|item| parse_set_value_depth(item, depth + 1))
                .collect(),
        );
    }
    typed_val(raw)
}

fn typed_val(raw: &str) -> Value {
    // strvals typedVal semantics (#150): only true/false/null and
    // base-10 int64 without leading 0 are typed; everything else
    // stays a string. Empty string stays "" (not Null/deletion).
    match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        "" => Value::String(String::new()),
        _ => {
            if !raw.is_empty()
                && raw.chars().all(|c| c.is_ascii_digit())
                && (raw == "0" || !raw.starts_with('0'))
            {
                if let Ok(i) = raw.parse::<i64>() {
                    return serde_json::json!(i);
                }
            }
            Value::String(raw.to_string())
        }
    }
}

/// Read a user-named values file with a size cap. The path is
/// user-chosen (symlinks and /dev/stdin are legitimate), but an
/// unbounded read of a huge file is not.
fn read_user_text_capped(file: &str) -> Result<String> {
    use std::io::Read;
    const MAX: u64 = 64 * 1024 * 1024;
    let mut bytes = Vec::new();
    if file == "-" {
        // `-f -` reads values from stdin, like Helm (#114).
        std::io::stdin()
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
    } else {
        let handle =
            std::fs::File::open(file).map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
        handle
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
    }
    if bytes.len() as u64 > MAX {
        bail!("Error: {file}: file too large");
    }
    String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("Error: {file}: not valid UTF-8"))
}

/// Parse a user values file. Parser errors embed source
/// snippets — values files routinely hold secrets, and errors
/// land in terminal scrollback and CI logs — so the error is
/// generic. A non-map document is rejected rather than silently
/// replacing the whole values tree.
pub(crate) fn parse_values_overlay(file: &str, text: &str) -> Result<Value> {
    let overlay: Value = crate::yaml::from_str(text)
        .map_err(|_| anyhow::anyhow!("Error: parsing {file}: invalid YAML"))?;
    match overlay {
        Value::Null => Ok(json!({})),
        Value::Object(_) => Ok(overlay),
        _ => bail!("Error: parsing {file}: values must be a map"),
    }
}

/// `-f/--values` files in CLI order (later files win).
fn user_values_files(
    opts: &GlobalOpts,
    chart: &crate::kubectl::typed::HelmChartArgs,
) -> Vec<String> {
    if chart.values.is_empty() {
        chart
            .values_flag
            .iter()
            .cloned()
            .chain(opts.filename.iter().cloned())
            .collect()
    } else {
        chart.values.clone()
    }
}

/// Split one `--set`-family argument into validated
/// (key, value) pairs. A pair without `=` (or with an empty
/// key) used to be silently dropped, rendering with default
/// values the user thought they had overridden.
fn validated_set_pairs(flag: &str, pair: &str) -> Result<Vec<(String, String)>> {
    // --set-literal takes the whole argument as one key=value:
    // commas and braces in the value are literal (#114).
    let items = if flag == "--set-literal" {
        vec![pair.to_string()]
    } else {
        split_set_pairs(pair)
    };
    items
        .into_iter()
        .map(|item| match item.split_once('=') {
            Some((key, value)) if !key.trim().is_empty() => {
                Ok((key.to_string(), value.to_string()))
            }
            _ => bail!("Error: {flag}: expected key=value, got {item:?}"),
        })
        .collect()
}

fn is_stdin_path(file: &str) -> bool {
    file == "-" || file == "/dev/stdin" || file.starts_with("/dev/fd/")
}

/// Validate user values inputs (files exist and parse, `--set`
/// pairs well-formed, `--set-json` parses, `--set-file` files
/// readable) without needing the chart, so template/install
/// can fail on bad local input before fetching a remote chart.
/// Stdin-backed files are skipped: reading them here would
/// consume them before the real values load.
pub(crate) fn helm_values_precheck(opts: &GlobalOpts) -> Result<()> {
    let empty = crate::kubectl::typed::HelmChartArgs::default();
    let chart = opts.typed.helm().chart().unwrap_or(&empty);
    for file in user_values_files(opts, chart) {
        if is_stdin_path(&file) {
            continue;
        }
        let text = read_user_text_capped(&file)?;
        parse_values_overlay(&file, &text)?;
    }
    for (flag, pairs) in [
        ("--set", &chart.set),
        ("--set-string", &chart.set_string),
        ("--set-literal", &chart.set_literal),
    ] {
        for pair in pairs {
            validated_set_pairs(flag, pair)?;
        }
    }
    for pair in &chart.set_json {
        for (_, value) in validated_set_pairs("--set-json", pair)? {
            let _: Value = serde_json::from_str(&value)
                .map_err(|_| anyhow::anyhow!("Error: --set-json: invalid JSON value"))?;
        }
    }
    for pair in &chart.set_file {
        for (_, file) in validated_set_pairs("--set-file", pair)? {
            if !is_stdin_path(&file) {
                read_user_text_capped(&file)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn helm_user_values(opts: &GlobalOpts) -> Result<Value> {
    let mut values = json!({});
    let empty = crate::kubectl::typed::HelmChartArgs::default();
    let chart = opts.typed.helm().chart().unwrap_or(&empty);
    for file in user_values_files(opts, chart) {
        let text = read_user_text_capped(&file)?;
        let overlay = parse_values_overlay(&file, &text)?;
        values = crate::helm::merge_values(&values, &overlay);
    }
    for pair in &chart.set {
        for (key, value) in validated_set_pairs("--set", pair)? {
            crate::helm::set_value_parsed(&mut values, &key, parse_set_value(&value));
        }
    }
    for (flag, pairs) in [
        ("--set-string", &chart.set_string),
        ("--set-literal", &chart.set_literal),
    ] {
        for pair in pairs {
            for (key, value) in validated_set_pairs(flag, pair)? {
                crate::helm::set_value_parsed(&mut values, &key, Value::String(value));
            }
        }
    }
    for pair in &chart.set_json {
        for (key, value) in validated_set_pairs("--set-json", pair)? {
            let parsed: Value = serde_json::from_str(&value)
                .map_err(|_| anyhow::anyhow!("Error: --set-json: invalid JSON value"))?;
            crate::helm::set_value_parsed(&mut values, &key, parsed);
        }
    }
    for pair in &chart.set_file {
        for (key, file) in validated_set_pairs("--set-file", pair)? {
            let content = read_user_text_capped(&file)?;
            crate::helm::set_value_parsed(&mut values, &key, Value::String(content));
        }
    }
    Ok(values)
}

/// #89: values files are blocking fs; async callers use this.
/// Returns (render values, release config): config is the user
/// overlay merged over any reused base, so `upgrade
/// --reuse-values` persists the reused values instead of
/// dropping them from the stored release (#115).
pub(crate) async fn helm_values_async(
    opts: GlobalOpts,
    chart: crate::helm::Chart,
    base: Option<Value>,
) -> Result<(Value, Value)> {
    tokio::task::spawn_blocking(move || helm_values_with_base(&opts, &chart, base))
        .await
        .map_err(|e| anyhow::anyhow!("helm values task: {e}"))?
}

pub(crate) fn helm_values_with_base(
    opts: &GlobalOpts,
    chart: &crate::helm::Chart,
    base: Option<Value>,
) -> Result<(Value, Value)> {
    let mut values = chart.values.clone();
    if let Some(base) = &base {
        values = crate::helm::merge_values(&values, base);
    }
    let user_values = helm_user_values(opts)?;
    let config = match &base {
        Some(base) => crate::helm::merge_values(base, &user_values),
        None => user_values.clone(),
    };
    if user_values
        .as_object()
        .map(|o| !o.is_empty())
        .unwrap_or(true)
    {
        values = crate::helm::merge_values(&values, &user_values);
    }
    if let Some(schema) = &chart.values_schema {
        // JSON Schema is arbitrary user data: Value by design.
        let definitions = schema
            .get("$defs")
            .or_else(|| schema.get("definitions"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let errors = validate_schema(&values, schema, &definitions, "values");
        if !errors.is_empty() {
            bail!(
                "Error: values don't meet the specifications of the schema(s) in the following chart(s):\n{}:\n{}",
                chart.name,
                errors.join("\n")
            );
        }
    }
    Ok((values, config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_overlay_errors_do_not_leak_secrets() {
        let err = parse_values_overlay("values.yaml", "password: hunter2secret\nbad: [unclosed\n")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("hunter2secret"), "{err}");
        assert!(parse_values_overlay("values.yaml", "- justalist\n").is_err());
        assert_eq!(
            parse_values_overlay("values.yaml", "a: 1\n").unwrap(),
            json!({"a": 1})
        );
        assert_eq!(parse_values_overlay("values.yaml", "").unwrap(), json!({}));
    }

    #[test]
    fn parse_set_value_depth_is_capped() {
        let raw = format!("{}x{}", "{".repeat(500), "}".repeat(500));
        let value = parse_set_value(&raw);
        // Iterative depth count: must stay shallow.
        let mut depth = 0;
        let mut cur = &value;
        while let Some(first) = cur.as_array().and_then(|a| a.first()) {
            depth += 1;
            cur = first;
        }
        assert!(depth <= 130, "{depth}");
        assert_eq!(parse_set_value("{a,b}"), json!(["a", "b"]));
    }

    #[test]
    fn set_pairs_respect_brackets_quotes_and_escaped_dots() {
        // #114: --set-json arrays contain commas.
        assert_eq!(
            split_set_pairs("arr=[1,2,3],b=2"),
            vec!["arr=[1,2,3]".to_string(), "b=2".to_string()]
        );
        assert_eq!(
            split_set_pairs(r#"a="x,y",b={1,2}"#),
            vec![r#"a="x,y""#.to_string(), "b={1,2}".to_string()]
        );
        // #114: --set 'a\.b=1' is one literal key.
        let mut values = json!({});
        crate::helm::set_value_parsed(&mut values, r"a\.b", json!(1));
        assert_eq!(values, json!({"a.b": 1}));
    }
}
