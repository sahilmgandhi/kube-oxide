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
        let data = secret.data.get("release").copied().unwrap_or("");
        // secret data is base64 of the payload string
        let payload = String::from_utf8_lossy(&crate::helm::b64_decode(data)).to_string();
        if let Some(release) = crate::helm::decode_release_payload(payload.trim()) {
            // Payload decoding stays in helm::crypto (Value);
            // everything downstream is the typed release (#85).
            let release = crate::types::HelmRelease::parse(&release);
            let secret_name = secret.metadata.name.unwrap_or("");
            let secret_ns = secret.metadata.namespace.unwrap_or("");
            let label_owner = secret.metadata.labels.get("owner").copied().unwrap_or("");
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

pub(crate) async fn helm_store_release(
    client: &crate::client::KubeClient,
    release: &crate::types::HelmRelease,
) -> Result<()> {
    let name = release.name();
    let namespace = release.namespace.as_deref().unwrap_or("default");
    let version = release.version.unwrap_or(1);
    let status = release
        .info
        .as_ref()
        .and_then(|i| i.status.as_deref())
        .unwrap_or("deployed");
    let payload = crate::helm::release_payload(&serde_json::to_value(release)?);
    let secret = json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": format!("sh.helm.release.v1.{name}.v{version}"),
            "namespace": namespace,
            "labels": {
                "owner": "helm",
                "name": name,
                "status": status,
                "version": version.to_string(),
            }
        },
        "type": "helm.sh/release.v1",
        "data": {"release": crate::helm::b64_encode(payload.as_bytes())}
    });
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

pub(crate) fn split_set_pairs(pair: &str) -> Vec<String> {
    // Split on commas not inside {list} and not escaped with \,
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut chars = pair.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    if next == ',' {
                        cur.push(',');
                    } else {
                        cur.push(c);
                        cur.push(next);
                    }
                }
            }
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn parse_set_value(raw: &str) -> Value {
    if raw.starts_with('{') && raw.ends_with('}') && raw.len() >= 2 {
        return Value::Array(
            split_set_pairs(&raw[1..raw.len() - 1])
                .iter()
                .map(|item| parse_set_value(item))
                .collect(),
        );
    }
    crate::yaml::from_str(raw).unwrap_or(Value::String(raw.into()))
}

pub(crate) fn helm_user_values(opts: &GlobalOpts) -> Result<Value> {
    let mut values = json!({});
    let empty = crate::kubectl::typed::HelmChartArgs::default();
    let chart = opts.typed.helm().chart().unwrap_or(&empty);
    // -f/--values in CLI order (later files win).
    let files = if chart.values.is_empty() {
        chart
            .values_flag
            .iter()
            .cloned()
            .chain(opts.filename.iter().cloned())
            .collect::<Vec<_>>()
    } else {
        chart.values.clone()
    };
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
        let overlay: Value = crate::yaml::from_str(&text)?;
        if !overlay.is_null() {
            values = crate::helm::merge_values(&values, &overlay);
        }
    }
    for pair in &chart.set {
        for item in split_set_pairs(pair) {
            if let Some((key, value)) = item.split_once('=') {
                crate::helm::set_value_parsed(&mut values, key, parse_set_value(value));
            }
        }
    }
    for pair in chart.set_string.iter().chain(chart.set_literal.iter()) {
        for item in split_set_pairs(pair) {
            if let Some((key, value)) = item.split_once('=') {
                crate::helm::set_value_parsed(&mut values, key, Value::String(value.into()));
            }
        }
    }
    for pair in &chart.set_json {
        for item in split_set_pairs(pair) {
            if let Some((key, value)) = item.split_once('=') {
                let parsed: Value = serde_json::from_str(value)
                    .map_err(|e| anyhow::anyhow!("Error: --set-json {key}: {e}"))?;
                crate::helm::set_value_parsed(&mut values, key, parsed);
            }
        }
    }
    for pair in &chart.set_file {
        for item in split_set_pairs(pair) {
            if let Some((key, file)) = item.split_once('=') {
                let content = std::fs::read_to_string(file)
                    .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
                crate::helm::set_value_parsed(&mut values, key, Value::String(content));
            }
        }
    }
    Ok(values)
}

/// #89: values files are blocking fs; async callers use this.
pub(crate) async fn helm_values_async(
    opts: GlobalOpts,
    chart: crate::helm::Chart,
    base: Option<Value>,
) -> Result<Value> {
    tokio::task::spawn_blocking(move || helm_values_with_base(&opts, &chart, base))
        .await
        .map_err(|e| anyhow::anyhow!("helm values task: {e}"))?
}

pub(crate) fn helm_values_with_base(
    opts: &GlobalOpts,
    chart: &crate::helm::Chart,
    base: Option<Value>,
) -> Result<Value> {
    let mut values = chart.values.clone();
    if let Some(base) = base {
        values = crate::helm::merge_values(&values, &base);
    }
    let user_values = helm_user_values(opts)?;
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
    Ok(values)
}
