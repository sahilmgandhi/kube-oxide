use super::*;

/// --kube-version / --api-versions for `.Capabilities`, set once by
/// cmd_helm. Replaces HELM_OXIDE_* env vars: set_var inside the
/// multi-threaded Tokio runtime is UB (#66).
pub(crate) static CAPABILITIES: std::sync::RwLock<(Option<String>, Vec<String>)> =
    std::sync::RwLock::new((None, Vec::new()));

pub fn set_capabilities(kube_version: Option<String>, api_versions: Vec<String>) {
    if let Ok(mut caps) = CAPABILITIES.write() {
        *caps = (kube_version, api_versions);
    }
}

pub(crate) fn kube_version_json() -> Value {
    let version = CAPABILITIES
        .read()
        .ok()
        .and_then(|caps| caps.0.clone())
        .unwrap_or_else(|| "v1.32.0".into());
    let version = if version.starts_with('v') {
        version
    } else {
        format!("v{version}")
    };
    let (major, minor, _) = parse_semver(&version);
    json!({
        "Version": version,
        "Major": major.to_string(),
        "Minor": minor.to_string(),
        "GitVersion": version,
    })
}

pub(crate) fn api_versions_json() -> Value {
    let mut versions: Vec<Value> = [
        "v1",
        "apps/v1",
        "batch/v1",
        "batch/v1beta1",
        "autoscaling/v1",
        "autoscaling/v2",
        "networking.k8s.io/v1",
        "policy/v1",
        "rbac.authorization.k8s.io/v1",
        "storage.k8s.io/v1",
        "admissionregistration.k8s.io/v1",
        "apiextensions.k8s.io/v1",
        "scheduling.k8s.io/v1",
        "coordination.k8s.io/v1",
        "discovery.k8s.io/v1",
        "flowcontrol.apiserver.k8s.io/v1",
        "certificates.k8s.io/v1",
    ]
    .iter()
    .map(|v| Value::String(v.to_string()))
    .collect();
    if let Ok(caps) = CAPABILITIES.read() {
        for version in caps
            .1
            .iter()
            .flat_map(|v| v.split(','))
            .filter(|v| !v.is_empty())
        {
            versions.push(Value::String(version.to_string()));
        }
    }
    Value::Array(versions)
}

/// `.Chart` template context: Helm exposes chart.Metadata with Go
/// field names, so Chart.yaml `annotations:` is
/// `.Chart.Annotations`. Bitnami's common.fips.enabled gates
/// OPENSSL_FIPS on `.Chart.Annotations.fips == "true"`; omitting
/// Annotations silently dropped that env var.
pub(crate) fn chart_metadata_json(chart: &Chart) -> Value {
    let meta = crate::types::ChartMeta::from_yaml(&chart.chart_yaml).unwrap_or_default();
    let annotations = meta
        .annotations
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect::<serde_json::Map<_, _>>();
    let maintainers = meta
        .maintainers
        .iter()
        .map(|m| {
            json!({
                "Name": m.name.clone().unwrap_or_default(),
                "Email": m.email.clone().unwrap_or_default(),
                "Url": m.url.clone().unwrap_or_default(),
            })
        })
        .collect::<Vec<_>>();
    let dependencies = meta
        .dependencies
        .iter()
        .map(|d| {
            json!({
                "Name": d.name.clone().unwrap_or_default(),
                "Version": d.version.clone().unwrap_or_default(),
                "Repository": d.repository.clone().unwrap_or_default(),
                "Condition": d.condition.clone().unwrap_or_default(),
                "Alias": d.alias.clone().unwrap_or_default(),
                "Tags": d.tags,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "Name": chart.name,
        "Version": chart.version,
        "AppVersion": chart.app_version,
        "Description": chart.description,
        "Type": meta.type_.clone().unwrap_or_default(),
        "ApiVersion": meta.api_version.clone().unwrap_or_default(),
        "KubeVersion": meta.kube_version.clone().unwrap_or_default(),
        "Icon": meta.icon.clone().unwrap_or_default(),
        "Home": meta.home.clone().unwrap_or_default(),
        "Sources": meta.sources,
        "Keywords": meta.keywords,
        "Maintainers": maintainers,
        "Dependencies": dependencies,
        "Annotations": annotations,
        "Deprecated": meta.deprecated,
    })
}

/// `---` glued to a following comment (`---# Source: ...`, from
/// `---` + `{{- /* ... */ -}}` + `# comment`) is not a YAML document
/// separator and breaks downstream parsers; split it (#72).
pub fn fix_doc_separators(rendered: &str) -> String {
    if !rendered.contains("---#") {
        return rendered.to_string();
    }
    let mut out = rendered
        .lines()
        .map(|line| match line.strip_prefix("---#") {
            Some(rest) => format!("---\n#{rest}"),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if rendered.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
pub fn render_chart(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
) -> Result<Vec<(String, String)>> {
    render_chart_opts(
        chart,
        release_name,
        namespace,
        values,
        revision,
        is_upgrade,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_chart_opts(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
) -> Result<Vec<(String, String)>> {
    // One budget for the whole chart (all files + subcharts),
    // not a fresh allowance per template file.
    let _budget = chart_budget_guard();
    let ctx = json!({
        "Values": values,
        "Release": {
            "Name": release_name,
            "Namespace": namespace,
            "Revision": revision,
            "IsUpgrade": is_upgrade,
            "IsInstall": !is_upgrade,
            "Service": "Helm",
        },
        "Chart": chart_metadata_json(chart),
        "Capabilities": {
            "KubeVersion": kube_version_json(),
            "APIVersions": api_versions_json(),
            "HelmVersion": {"Version": "v3.0.0", "GitCommit": "", "GitTreeState": "clean", "GoVersion": "rust"}
        },
        "Files": chart.files.iter().map(|(p, c)| (p.clone(), Value::String(c.clone()))).collect::<serde_json::Map<_, _>>(),
        "Template": {"Name": "", "BasePath": format!("{}/templates", chart.name)},
    });
    let renderer = Renderer::new_with_values(chart, values);
    let mut out = Vec::new();
    // subcharts under charts/ (depth-capped against symlink cycles)
    thread_local! {
        static SUBCHART_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    let depth = SUBCHART_DEPTH.with(|d| {
        let v = d.get() + 1;
        d.set(v);
        v
    });
    if depth > 10 {
        SUBCHART_DEPTH.with(|d| d.set(d.get() - 1));
        bail!("error: subchart nesting too deep (cycle?)");
    }
    let subchart_result = (|| -> Result<Vec<(String, String)>> {
        let mut sub_out = Vec::new();
        let mut sub_bytes = 0usize;
        let charts_dir = chart.dir.join("charts");
        {
            for subdir in subchart_paths(&charts_dir, &chart.ignore) {
                {
                    let subchart = load_chart(&subdir)?;
                    // dependencies condition/tags: redis-ha.enabled etc.
                    if dependency_disabled(chart, &subchart.name, values) {
                        continue;
                    }
                    let mut sub_values = merge_values(
                        &subchart.values,
                        values.get(&subchart.name).unwrap_or(&json!({})),
                    );
                    if let Some(global) = values.get("global") {
                        let merged_global =
                            merge_values(sub_values.get("global").unwrap_or(&json!({})), global);
                        if let Some(obj) = sub_values.as_object_mut() {
                            obj.insert("global".into(), merged_global);
                        }
                    }
                    let rendered = render_chart_opts(
                        &subchart,
                        release_name,
                        namespace,
                        &sub_values,
                        revision,
                        is_upgrade,
                        include_tests,
                    )?;
                    for (path, content) in rendered {
                        sub_bytes = sub_bytes.saturating_add(content.len());
                        sub_out.push((format!("charts/{}/{path}", subchart.name), content));
                    }
                    if sub_bytes > 64 * 1024 * 1024 {
                        bail!("error: rendered chart output too large");
                    }
                }
            }
        }
        Ok(sub_out)
    })();
    SUBCHART_DEPTH.with(|d| d.set(d.get() - 1));
    out.extend(subchart_result?);
    let mut out_bytes: usize = out.iter().map(|(_, c)| c.len()).sum();
    for (path, content) in &chart.templates {
        if path.ends_with("_helpers.tpl")
            || path.contains("/_")
            || (!include_tests && path.contains("templates/tests/"))
        {
            continue;
        }
        let rendered = match renderer.render_file(path, &ctx) {
            Some(rendered) => rendered?,
            None => renderer.render(content, &ctx)?,
        };
        if rendered.trim().is_empty() {
            continue;
        }
        out_bytes = out_bytes.saturating_add(rendered.len());
        if out_bytes > 64 * 1024 * 1024 {
            bail!("error: rendered chart output too large");
        }
        out.push((path.clone(), fix_doc_separators(&rendered)));
    }
    Ok(out)
}

pub fn release_payload(release: &Value) -> String {
    let json_bytes = serde_json::to_vec(release).unwrap_or_default();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = encoder.write_all(&json_bytes);
    let gz = encoder.finish().unwrap_or_default();
    b64_encode(&gz)
}

pub fn decode_release_payload(data: &str) -> Option<Value> {
    if data.len() > 32 * 1024 * 1024 {
        return None;
    }
    let gz = b64_decode(data);
    let decoder = flate2::read::GzDecoder::new(&gz[..]);
    let mut inner = String::new();
    decoder
        .take(16 * 1024 * 1024)
        .read_to_string(&mut inner)
        .ok()?;
    if let Ok(v) = serde_json::from_str::<Value>(inner.trim()) {
        return Some(v);
    }
    let json_bytes = b64_decode(inner.trim());
    serde_json::from_slice(&json_bytes).ok()
}
