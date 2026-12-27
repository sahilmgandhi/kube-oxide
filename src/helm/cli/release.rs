// SPDX-License-Identifier: Apache-2.0
//! Release storage and values (split from helm_cmd.rs, #87).

use super::*;

/// Release storage driver (`HELM_DRIVER`, #148). Upstream
/// Helm defaults to `secret`; `configmap` and `memory` are
/// supported here too. `sql` (Postgres via
/// `HELM_DRIVER_SQL_CONNECTION_STRING`) is recognized but not
/// implemented — it errors loudly instead of silently reading
/// Secrets (recorded in the README known gaps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelmDriver {
    Secret,
    ConfigMap,
    Memory,
    Sql,
}

pub(crate) fn helm_driver_from(value: Option<&str>) -> Result<HelmDriver> {
    match value.map(str::trim).unwrap_or("") {
        "" | "secret" => Ok(HelmDriver::Secret),
        "configmap" => Ok(HelmDriver::ConfigMap),
        "memory" => Ok(HelmDriver::Memory),
        "sql" => Ok(HelmDriver::Sql),
        other => bail!("Error: unknown storage driver \"{other}\""),
    }
}

pub(crate) fn helm_driver() -> Result<HelmDriver> {
    helm_driver_from(std::env::var("HELM_DRIVER").ok().as_deref())
}

/// Fail fast on an unknown/unsupported driver before connecting
/// or mutating anything (#148).
pub(crate) fn helm_validate_driver() -> Result<()> {
    match helm_driver()? {
        HelmDriver::Sql => bail!(
            "Error: HELM_DRIVER=sql is not supported by helm-oxide \
             (no Postgres release storage); use secret, configmap, or memory"
        ),
        _ => Ok(()),
    }
}

fn helm_driver_resource(driver: HelmDriver) -> Result<&'static str> {
    match driver {
        HelmDriver::Secret => Ok("secrets"),
        HelmDriver::ConfigMap => Ok("configmaps"),
        HelmDriver::Memory => bail!("Error: memory driver has no cluster resource"),
        HelmDriver::Sql => bail!(
            "Error: HELM_DRIVER=sql is not supported by helm-oxide \
             (no Postgres release storage); use secret, configmap, or memory"
        ),
    }
}

/// Process-local `memory` driver store. Like upstream, it only
/// lives for the process; each CLI invocation starts empty.
fn helm_memory_store() -> &'static std::sync::Mutex<Vec<crate::types::HelmRelease>> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<Vec<crate::types::HelmRelease>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

pub(crate) async fn helm_releases(
    client: &crate::client::KubeClient,
    namespace: Option<&str>,
) -> Result<Vec<crate::types::HelmRelease>> {
    let driver = helm_driver()?;
    if driver == HelmDriver::Memory {
        let mut releases: Vec<_> = helm_memory_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|r| namespace.is_none_or(|ns| r.namespace() == ns))
            .cloned()
            .collect();
        releases.sort_by_key(|r| r.version());
        return Ok(releases);
    }
    let def = resolve_def(client, helm_driver_resource(driver)?).await?;
    let objects = client
        .list_label_selector(&def.gvr, namespace, "owner=helm")
        .await?;
    let mut releases: Vec<_> = objects
        .iter()
        .filter_map(|object| parse_helm_release_object(object, driver))
        .collect();
    releases.sort_by_key(|r| r.version());
    Ok(releases)
}

/// Decode one stored release object (Secret or ConfigMap),
/// verifying the owner label, object name, and namespace match
/// the payload so a planted object cannot impersonate a release.
pub(crate) fn parse_helm_release_object(
    object: &Value,
    driver: HelmDriver,
) -> Option<crate::types::HelmRelease> {
    let parsed = crate::types::Secret::parse(object);
    let data = parsed.data_value("release").unwrap_or("");
    // Secret data is base64 of the payload string; ConfigMap
    // data is the payload string itself (upstream drivers).
    let payload = match driver {
        HelmDriver::ConfigMap => data.to_string(),
        _ => String::from_utf8_lossy_owned(crate::helm::b64_decode(data)),
    };
    let release = crate::helm::decode_release_payload(payload.trim())?;
    let release = crate::types::HelmRelease::parse(&release);
    let expected = format!(
        "sh.helm.release.v1.{}.v{}",
        release.name(),
        release.version()
    );
    (parsed.metadata.label("owner") == Some("helm")
        && parsed.metadata.name == Some(expected.as_str())
        && parsed.metadata.namespace == Some(release.namespace()))
    .then_some(release)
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

/// Pending statuses block a concurrent install/upgrade/rollback.
pub(crate) fn helm_is_pending(status: &str) -> bool {
    matches!(
        status,
        "pending-install" | "pending-upgrade" | "pending-rollback"
    )
}

/// Upgrade baseline (#148): the last `deployed` revision, not a
/// newer `failed` one. A release whose only revision failed
/// (failed install) still upgrades from that revision.
pub(crate) fn helm_upgrade_baseline(
    releases: &[crate::types::HelmRelease],
    name: &str,
) -> Option<crate::types::HelmRelease> {
    releases
        .iter()
        .filter(|r| r.name() == name && r.status() == "deployed")
        .max_by_key(|r| r.version())
        .cloned()
        .or_else(|| {
            releases
                .iter()
                .filter(|r| r.name() == name && r.status() == "failed")
                .max_by_key(|r| r.version())
                .cloned()
        })
}

/// `--history-max` resolution (#148): flag wins, then
/// `HELM_MAX_HISTORY`, then upstream's default of 10.
/// 0 means unlimited.
pub(crate) fn helm_history_max_from(arg: Option<&str>, env: Option<&str>) -> Result<usize> {
    let parse = |raw: &str, what: &str| -> Result<usize> {
        raw.trim()
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .map(|v| v as usize)
            .ok_or_else(|| anyhow::anyhow!("Error: invalid {what} value \"{raw}\""))
    };
    match arg {
        Some(raw) => parse(raw, "--history-max"),
        None => match env.filter(|v| !v.trim().is_empty()) {
            Some(raw) => parse(raw, "HELM_MAX_HISTORY"),
            None => Ok(10),
        },
    }
}

pub(crate) fn helm_history_max(opts: &GlobalOpts) -> Result<usize> {
    helm_history_max_from(
        opts.typed.helm().history_max().as_deref(),
        std::env::var("HELM_MAX_HISTORY").ok().as_deref(),
    )
}

/// The release object as upstream Helm writes it: labels
/// owner/name/status/version plus `modifiedAt` (unix seconds).
pub(crate) fn helm_release_object(
    release: &crate::types::HelmRelease,
    modified_at: i64,
    driver: HelmDriver,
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
    let (kind, data, type_field) = match driver {
        HelmDriver::ConfigMap => ("ConfigMap", payload, None),
        _ => (
            "Secret",
            crate::helm::b64_encode(payload.as_bytes()),
            Some("helm.sh/release.v1"),
        ),
    };
    let mut object = json!({
        "apiVersion": "v1",
        "kind": kind,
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
        "data": {"release": data}
    });
    if let Some(type_field) = type_field {
        object["type"] = json!(type_field);
    }
    Ok(object)
}

/// Secret-driver object shape (test helper for the upstream
/// round-trip test in kubectl::mod).
#[cfg(test)]
pub(crate) fn helm_release_secret(
    release: &crate::types::HelmRelease,
    modified_at: i64,
) -> Result<Value> {
    helm_release_object(release, modified_at, HelmDriver::Secret)
}

/// Store one release revision atomically (#148): `Create` for a
/// new revision, in-place `Update` (PUT with the live
/// resourceVersion) for a status change on an existing one.
/// Never delete-then-create, so a failed write cannot lose the
/// previous record.
pub(crate) async fn helm_store_release(
    client: &crate::client::KubeClient,
    release: &crate::types::HelmRelease,
) -> Result<()> {
    let driver = helm_driver()?;
    if driver == HelmDriver::Memory {
        let mut store = helm_memory_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match store.iter_mut().find(|r| {
            r.name() == release.name()
                && r.namespace() == release.namespace()
                && r.version() == release.version()
        }) {
            Some(existing) => *existing = release.clone(),
            None => store.push(release.clone()),
        }
        return Ok(());
    }
    let namespace = release.namespace.as_deref().unwrap_or("default");
    let object_name = format!(
        "sh.helm.release.v1.{}.v{}",
        release.name(),
        release.version.unwrap_or(1)
    );
    let mut object = helm_release_object(release, crate::resource::now_unix(), driver)?;
    let def = resolve_def(client, helm_driver_resource(driver)?).await?;
    match get_existing(client, &def, Some(namespace), &object_name).await? {
        Some(live) => {
            if let Some(rv) = live
                .pointer("/metadata/resourceVersion")
                .and_then(|v| v.as_str())
            {
                object["metadata"]["resourceVersion"] = json!(rv);
            }
            client
                .replace(&def.gvr, Some(namespace), &object_name, object)
                .await?;
        }
        None => {
            client.create(&def.gvr, Some(namespace), object).await?;
        }
    }
    Ok(())
}

/// Create-only store for a new `pending-*` revision (#148):
/// if the revision record already exists, another operation
/// won the race and this one must not overwrite it.
pub(crate) async fn helm_create_release(
    client: &crate::client::KubeClient,
    release: &crate::types::HelmRelease,
) -> Result<()> {
    let driver = helm_driver()?;
    if driver == HelmDriver::Memory {
        let mut store = helm_memory_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if store.iter().any(|r| {
            r.name() == release.name()
                && r.namespace() == release.namespace()
                && r.version() == release.version()
        }) {
            bail!("Error: another operation (install/upgrade/rollback) is in progress");
        }
        store.push(release.clone());
        return Ok(());
    }
    let namespace = release.namespace.as_deref().unwrap_or("default");
    let object = helm_release_object(release, crate::resource::now_unix(), driver)?;
    let def = resolve_def(client, helm_driver_resource(driver)?).await?;
    client
        .create(&def.gvr, Some(namespace), object)
        .await
        .map_err(|e| {
            let message = e.to_string();
            if message.contains("already exists") || message.contains("AlreadyExists") {
                anyhow::anyhow!(
                    "Error: another operation (install/upgrade/rollback) is in progress"
                )
            } else {
                e
            }
        })?;
    Ok(())
}

/// Delete one stored release revision via the active driver.
pub(crate) async fn helm_delete_release(
    client: &crate::client::KubeClient,
    namespace: &str,
    release_name: &str,
    version: u64,
) -> Result<()> {
    let driver = helm_driver()?;
    if driver == HelmDriver::Memory {
        helm_memory_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| {
                !(r.name() == release_name && r.namespace() == namespace && r.version() == version)
            });
        return Ok(());
    }
    let def = resolve_def(client, helm_driver_resource(driver)?).await?;
    client
        .delete(
            &def.gvr,
            Some(namespace),
            &format!("sh.helm.release.v1.{release_name}.v{version}"),
        )
        .await
}

/// --history-max: delete oldest release records beyond `max`
/// (0 = unlimited, like Helm). The newest revision is always
/// kept (`max >= 1` here), so a pending/failed latest revision
/// is never pruned out from under its own operation.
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
    for version in &versions[..versions.len() - max] {
        let _ = helm_delete_release(client, namespace, release_name, *version).await;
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
                // Preserve the escape for the leaf parser
                // (strvals runesUntil unescapes \, \= \{ \}
                // \\); here it only suppresses splitting and
                // brace counting (#150). Unescaping here would
                // let an escaped comma inside {a\,b} split the
                // list on the second pass.
                cur.push(c);
                if let Some(next) = chars.next() {
                    cur.push(next);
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
    if !pair.is_empty() {
        out.push(cur);
    }
    out
}

/// strvals `runesUntil` unescaping (#150): a backslash makes
/// the next character literal.
fn unescape_strvals(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next) => out.push(next),
                None => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Is `raw` one whole `{...}` list literal (not `{a}{b}`)?
fn is_list_literal(raw: &str) -> bool {
    if !raw.starts_with('{') || !raw.ends_with('}') || raw.len() < 2 {
        return false;
    }
    let mut depth = 0i32;
    let mut chars = raw.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return i == raw.len() - 1;
                }
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    false
}

pub(crate) fn parse_set_value(raw: &str) -> Value {
    parse_set_value_depth(raw, 0, false)
}

/// `--set-string`: `{...}` lists still parse, leaves stay
/// strings (upstream strvals with string=true, #150).
pub(crate) fn parse_set_string_value(raw: &str) -> Value {
    parse_set_value_depth(raw, 0, true)
}

fn parse_set_value_depth(raw: &str, depth: usize, string_only: bool) -> Value {
    // `--set a={{{{{...}}}}}` recurses once per brace level;
    // cap the nesting instead of overflowing the stack.
    if depth > 128 {
        return Value::String(unescape_strvals(raw));
    }
    if is_list_literal(raw) {
        let inner = &raw[1..raw.len() - 1];
        if inner.is_empty() {
            return Value::Array(Vec::new());
        }
        return Value::Array(
            split_set_pairs(inner)
                .iter()
                .map(|item| parse_set_value_depth(item, depth + 1, string_only))
                .collect(),
        );
    }
    if string_only {
        Value::String(unescape_strvals(raw))
    } else {
        typed_val(&unescape_strvals(raw))
    }
}

fn typed_val(raw: &str) -> Value {
    // strvals typedVal semantics (#150): only true/false/null and
    // base-10 int64 without a leading 0 are typed; everything
    // else stays a string. Empty string stays "" (not
    // Null/deletion), 1.0/yes/"a: b" stay strings.
    match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        "" => Value::String(String::new()),
        _ => {
            let digits = raw
                .strip_prefix('-')
                .or_else(|| raw.strip_prefix('+'))
                .unwrap_or(raw);
            if !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit())
                && (digits == "0" || !digits.starts_with('0'))
                && let Ok(i) = raw.parse::<i64>()
            {
                return serde_json::json!(i);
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
        // User values files decode like chart values.yaml:
        // numbers are float64 (#151).
        Value::Object(_) => Ok(crate::helm::normalize_numbers_to_f64(overlay)),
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
        .map(|item| {
            // First unescaped '=' is the delimiter: `a\=b=1`
            // has key `a\=b` (#150). Key escapes stay intact
            // for set_value_parsed (\\. is a literal dot).
            let mut chars = item.char_indices();
            let mut delimiter = None;
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '=' => {
                        delimiter = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            match delimiter {
                Some(i) if !item[..i].trim().is_empty() => {
                    Ok((item[..i].to_string(), item[i + 1..].to_string()))
                }
                _ => bail!("Error: {flag}: expected key=value, got {item:?}"),
            }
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
    for pair in &chart.set_string {
        for (key, value) in validated_set_pairs("--set-string", pair)? {
            crate::helm::set_value_parsed(&mut values, &key, parse_set_string_value(&value));
        }
    }
    for pair in &chart.set_literal {
        for (key, value) in validated_set_pairs("--set-literal", pair)? {
            crate::helm::set_value_parsed(&mut values, &key, Value::String(value));
        }
    }
    for pair in &chart.set_json {
        for (key, value) in validated_set_pairs("--set-json", pair)? {
            let parsed: Value = serde_json::from_str(&value)
                .map_err(|_| anyhow::anyhow!("Error: --set-json: invalid JSON value"))?;
            crate::helm::set_value_parsed(
                &mut values,
                &key,
                crate::helm::normalize_numbers_to_f64(parsed),
            );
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

/// How an install/upgrade combines chart defaults, the
/// previous release's values, and new user values (#148).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelmValuesMode {
    /// Fresh install (or upgrade --install with no release).
    Fresh,
    /// Plain upgrade: no new user values preserves the
    /// previous config; new user values reset to the new
    /// chart's defaults plus those values (upstream).
    PlainUpgrade,
    /// `--reset-values`.
    Reset,
    /// `--reuse-values`: old chart defaults coalesced with the
    /// old config, then new user values on top.
    Reuse,
    /// `--reset-then-reuse-values`: new chart defaults, old
    /// config, then new user values.
    ResetThenReuse,
}

/// Pure values decision (#148). `current` is the previous
/// release's (chart default values, user config). Returns
/// (render values, config to store). The stored config never
/// bakes in chart defaults, so a later `--reuse-values` still
/// sees the old defaults separately.
pub(crate) fn helm_upgrade_values(
    chart_values: &Value,
    current: Option<(&Value, &Value)>,
    mode: HelmValuesMode,
    user_values: &Value,
) -> (Value, Value) {
    let merge = crate::helm::merge_values;
    let user_empty = user_values.as_object().is_some_and(|o| o.is_empty());
    match (mode, current) {
        (HelmValuesMode::Reuse, Some((old_chart, old_config))) => (
            merge(&merge(old_chart, old_config), user_values),
            merge(old_config, user_values),
        ),
        (HelmValuesMode::ResetThenReuse, Some((_, old_config))) => (
            merge(chart_values, &merge(old_config, user_values)),
            merge(old_config, user_values),
        ),
        (HelmValuesMode::PlainUpgrade, Some((_, old_config))) if user_empty => {
            (merge(chart_values, old_config), old_config.clone())
        }
        _ => (merge(chart_values, user_values), user_values.clone()),
    }
}

/// Previous-release values carried into an upgrade render.
#[derive(Clone)]
pub(crate) struct HelmReuse {
    pub mode: HelmValuesMode,
    pub old_chart_values: Value,
    pub old_config: Value,
}

/// #89: values files are blocking fs; async callers use this.
/// Returns (render values, release config).
pub(crate) async fn helm_values_async(
    opts: GlobalOpts,
    chart: crate::helm::Chart,
    reuse: Option<HelmReuse>,
) -> Result<(Value, Value)> {
    tokio::task::spawn_blocking(move || helm_values_with_reuse(&opts, &chart, reuse.as_ref()))
        .await
        .map_err(|e| anyhow::anyhow!("helm values task: {e}"))?
}

pub(crate) fn helm_values_with_reuse(
    opts: &GlobalOpts,
    chart: &crate::helm::Chart,
    reuse: Option<&HelmReuse>,
) -> Result<(Value, Value)> {
    let user_values = helm_user_values(opts)?;
    let (values, config) = match reuse {
        Some(reuse) => helm_upgrade_values(
            &chart.values,
            Some((&reuse.old_chart_values, &reuse.old_config)),
            reuse.mode,
            &user_values,
        ),
        None => helm_upgrade_values(&chart.values, None, HelmValuesMode::Fresh, &user_values),
    };
    // values.schema.json for the chart and every subchart
    // (#150), unless --skip-schema-validation.
    let skip = opts.typed.helm().skip_schema_validation();
    if !skip {
        let failures = crate::helm::validate_chart_schemas(chart, &values)?;
        if !failures.is_empty() {
            let report = failures
                .iter()
                .map(|(name, errors)| format!("{name}:\n{}", errors.join("\n")))
                .collect::<Vec<_>>()
                .join("\n");
            bail!(
                "Error: values don't meet the specifications of the schema(s) in the following chart(s):\n{report}"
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
            json!({"a": 1.0})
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

    #[test]
    fn strvals_typed_val_and_escapes_150() {
        // Exact #150 repro values.
        assert_eq!(parse_set_value(""), json!(""));
        assert_eq!(parse_set_value("1.0"), json!("1.0"));
        assert_eq!(parse_set_value("yes"), json!("yes"));
        assert_eq!(parse_set_value("a: b"), json!("a: b"));
        assert_eq!(parse_set_value("01"), json!("01"));
        assert_eq!(parse_set_value("-5"), json!(-5));
        assert_eq!(parse_set_value("true"), json!(true));
        assert_eq!(parse_set_value("null"), Value::Null);
        assert_eq!(parse_set_value("{1,2}"), json!([1, 2]));
        assert_eq!(parse_set_string_value("{1,2}"), json!(["1", "2"]));
        assert_eq!(parse_set_string_value("80"), json!("80"));
        // Escapes: \, \= \{ \} \\ all unescape at the leaf,
        // and an escaped comma inside a list does not split it.
        let pairs = validated_set_pairs("--set", r"a=x\,y,b=p\=q,c=\{z\},d=e\\f").unwrap();
        assert_eq!(pairs.len(), 4);
        assert_eq!(parse_set_value(&pairs[0].1), json!("x,y"));
        assert_eq!(parse_set_value(&pairs[1].1), json!("p=q"));
        assert_eq!(parse_set_value(&pairs[2].1), json!("{z}"));
        assert_eq!(parse_set_value(&pairs[3].1), json!(r"e\f"));
        assert_eq!(parse_set_value(r"{x\,y,z}"), json!(["x,y", "z"]));
        // Escaped = in a key is not the delimiter; \. stays a
        // literal-dot key for set_value_parsed.
        let pairs = validated_set_pairs("--set", r"a\=b=1").unwrap();
        assert_eq!(pairs[0].1, "1");
    }

    #[test]
    fn upgrade_values_modes_148() {
        // #148 exact repro: install --set replicas=5, plain
        // upgrade keeps 5; --reuse-values also keeps old chart
        // defaults, --reset-then-reuse-values takes new ones.
        let new_chart = json!({"replicas": 1, "shared": "new"});
        let old_chart = json!({"replicas": 1, "shared": "old", "oldOnly": true});
        let old_config = json!({"replicas": 5});
        let current = Some((&old_chart, &old_config));
        let (values, config) = helm_upgrade_values(
            &new_chart,
            current,
            HelmValuesMode::PlainUpgrade,
            &json!({}),
        );
        assert_eq!(values["replicas"], json!(5));
        assert_eq!(config, old_config);
        // Plain upgrade WITH new values resets to new defaults.
        let (values, config) = helm_upgrade_values(
            &new_chart,
            current,
            HelmValuesMode::PlainUpgrade,
            &json!({"shared": "user"}),
        );
        assert_eq!(values["replicas"], json!(1));
        assert_eq!(config, json!({"shared": "user"}));
        let (values, config) =
            helm_upgrade_values(&new_chart, current, HelmValuesMode::Reuse, &json!({}));
        assert_eq!(values["shared"], json!("old"));
        assert_eq!(values["oldOnly"], json!(true));
        assert_eq!(values["replicas"], json!(5));
        assert_eq!(config, old_config, "old defaults not baked into config");
        let (values, _) = helm_upgrade_values(
            &new_chart,
            current,
            HelmValuesMode::ResetThenReuse,
            &json!({}),
        );
        assert_eq!(values["shared"], json!("new"));
        assert!(values.get("oldOnly").is_none());
        assert_eq!(values["replicas"], json!(5));
        let (values, config) =
            helm_upgrade_values(&new_chart, current, HelmValuesMode::Reset, &json!({}));
        assert_eq!(values["replicas"], json!(1));
        assert_eq!(config, json!({}));
    }

    #[test]
    fn driver_parse_and_release_object_roundtrip_148() {
        assert_eq!(helm_driver_from(None).unwrap(), HelmDriver::Secret);
        assert_eq!(helm_driver_from(Some("")).unwrap(), HelmDriver::Secret);
        assert_eq!(
            helm_driver_from(Some("configmap")).unwrap(),
            HelmDriver::ConfigMap
        );
        assert_eq!(
            helm_driver_from(Some("memory")).unwrap(),
            HelmDriver::Memory
        );
        assert_eq!(helm_driver_from(Some("sql")).unwrap(), HelmDriver::Sql);
        assert!(helm_driver_from(Some("bogus")).is_err());
        let release = crate::types::HelmRelease {
            name: Some("web".into()),
            namespace: Some("team-a".into()),
            version: Some(2),
            info: Some(crate::types::HelmReleaseInfo {
                status: Some("failed".into()),
                ..Default::default()
            }),
            config: Some(json!({"replicas": 5})),
            ..Default::default()
        };
        for driver in [HelmDriver::Secret, HelmDriver::ConfigMap] {
            let object = helm_release_object(&release, 123, driver).unwrap();
            assert_eq!(
                object["metadata"]["name"],
                json!("sh.helm.release.v1.web.v2")
            );
            assert_eq!(object["metadata"]["labels"]["status"], json!("failed"));
            let parsed = parse_helm_release_object(&object, driver).unwrap();
            assert_eq!(parsed.name(), "web");
            assert_eq!(parsed.version(), 2);
            assert_eq!(parsed.status(), "failed");
            assert_eq!(parsed.config, Some(json!({"replicas": 5})));
        }
        // ConfigMap payload is the raw b64(gzip) string, Secret
        // payload is base64 of that string (upstream drivers).
        let cm = helm_release_object(&release, 123, HelmDriver::ConfigMap).unwrap();
        assert_eq!(cm["kind"], json!("ConfigMap"));
        assert!(cm.get("type").is_none());
        let payload = cm["data"]["release"].as_str().unwrap();
        assert!(crate::helm::decode_release_payload(payload).is_some());
    }

    #[test]
    fn baseline_pending_and_history_max_148() {
        let rel = |version: u64, status: &str| crate::types::HelmRelease {
            name: Some("web".into()),
            namespace: Some("default".into()),
            version: Some(version),
            info: Some(crate::types::HelmReleaseInfo {
                status: Some(status.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let releases = vec![rel(1, "deployed"), rel(2, "failed")];
        assert_eq!(
            helm_upgrade_baseline(&releases, "web").unwrap().version(),
            1
        );
        let releases = vec![rel(1, "failed")];
        assert_eq!(
            helm_upgrade_baseline(&releases, "web").unwrap().version(),
            1
        );
        assert!(helm_is_pending("pending-upgrade"));
        assert!(!helm_is_pending("failed"));
        assert_eq!(helm_history_max_from(None, None).unwrap(), 10);
        assert_eq!(helm_history_max_from(None, Some("3")).unwrap(), 3);
        assert_eq!(helm_history_max_from(Some("0"), Some("3")).unwrap(), 0);
        assert!(helm_history_max_from(Some("-1"), None).is_err());
        assert!(helm_history_max_from(None, Some("bogus")).is_err());
    }
}
