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
            let value = Value::String(version.to_string());
            if !versions.contains(&value) {
                versions.push(value);
            }
        }
    }
    Value::Array(versions)
}

/// `.Chart` template context: Helm exposes chart.Metadata with Go
/// field names, so Chart.yaml `annotations:` is
/// `.Chart.Annotations`. Bitnami's common.fips.enabled gates
/// OPENSSL_FIPS on `.Chart.Annotations.fips == "true"`; omitting
/// Annotations silently dropped that env var.
pub(crate) fn chart_metadata_json_named(chart: &Chart, name: &str) -> Value {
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
        // Aliased subcharts report the alias as .Chart.Name (#114).
        "Name": name,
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
#[allow(dead_code)] // kept as the non-lint entry point
pub fn render_chart_opts(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
) -> Result<Vec<(String, String)>> {
    render_chart_opts_library(
        chart,
        release_name,
        namespace,
        values,
        revision,
        is_upgrade,
        include_tests,
        false,
    )
}

/// `allow_library` is for `helm lint`, which may lint a library
/// chart; template/install/upgrade reject one like upstream
/// Helm ("library charts are not installable", #114). Library
/// *subcharts* always render (that is their purpose).
#[allow(clippy::too_many_arguments)]
pub fn render_chart_opts_library(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
    allow_library: bool,
) -> Result<Vec<(String, String)>> {
    if !allow_library && chart.meta().type_.as_deref() == Some("library") {
        bail!("Error: library charts are not installable");
    }
    // Chart.yaml kubeVersion constraint vs .Capabilities
    // (#149): upstream refuses incompatible charts; lint warns.
    if let Some(constraint) = chart.meta().kube_version.as_deref()
        && !constraint.trim().is_empty()
    {
        let current = kube_version_json()["Version"]
            .as_str()
            .unwrap_or("v1.32.0")
            .trim_start_matches('v')
            .split(['+', '-'])
            .next()
            .unwrap_or("1.32.0")
            .to_string();
        if !semver_satisfies(constraint, &current) {
            if allow_library {
                eprintln!("WARNING: chart requires kubeVersion {constraint}, current is {current}");
            } else {
                bail!(
                    "Error: chart requires kubeVersion: {constraint} which is incompatible with Kubernetes {current}"
                );
            }
        }
    }
    // One budget for the whole chart (all files + subcharts),
    // not a fresh allowance per template file.
    let _budget = chart_budget_guard();
    // Load the subchart tree once; render recursion and the
    // template collector reuse it instead of re-loading (and
    // re-extracting .tgz subcharts) at every level.
    let subs = prepare_subcharts(chart, values)?;
    render_chart_inner(
        chart,
        &subs,
        &chart.name.clone(),
        &chart.name.clone(),
        release_name,
        namespace,
        values,
        revision,
        is_upgrade,
        include_tests,
        None,
        0,
    )
}

/// A subchart ready to render: loaded, keyed by alias-or-name,
/// with its merged values and its dependency's import-values.
struct PreparedSubchart {
    chart: Chart,
    key: String,
    values: Value,
    import_values: Option<Value>,
    children: Vec<PreparedSubchart>,
}

fn prepare_subcharts(chart: &Chart, values: &Value) -> Result<Vec<PreparedSubchart>> {
    prepare_subcharts_depth(chart, values, 0)
}

fn prepare_subcharts_depth(
    chart: &Chart,
    values: &Value,
    depth: usize,
) -> Result<Vec<PreparedSubchart>> {
    if depth > 10 {
        bail!("error: subchart nesting too deep (cycle?)");
    }
    let deps = chart.meta().dependencies;
    let mut out = Vec::new();
    let charts_dir = chart.dir.join("charts");
    let subdirs = subchart_paths(&charts_dir, &chart.ignore);
    let sibling_bases: Vec<String> = subdirs.iter().map(|d| subchart_base(d)).collect();
    for subdir in &subdirs {
        let subchart = load_chart(subdir)?;
        // One entry can back several alias declarations (#150:
        // two aliases, one packaged charts/redis-1.0.0.tgz);
        // instantiate per declaration, cloning the loaded chart.
        for (key, dep_index) in subchart_instances(chart, &subchart, subdir, &sibling_bases) {
            // Aggregate cap: per-chart caps compose
            // multiplicatively across siblings/nesting (100 x
            // 128 MiB retained). Charge loaded template/file
            // bytes to the shared chart budget so breadth is
            // bounded like depth.
            let loaded_bytes: usize = subchart
                .templates
                .iter()
                .map(|(p, c)| p.len() + c.len())
                .sum::<usize>()
                + subchart.chart_yaml.len()
                + subchart.values_yaml.len();
            budget_charge((loaded_bytes / 8) as u64 + 1_000)?;
            // dependencies condition/tags: redis-ha.enabled etc.
            if dependency_disabled(chart, &key, values) {
                continue;
            }
            let import_values = dep_index.and_then(|i| deps[i].import_values.clone());
            let mut sub_values =
                merge_values(&subchart.values, values.get(&key).unwrap_or(&json!({})));
            if let Some(global) = values.get("global") {
                let merged_global =
                    merge_values(sub_values.get("global").unwrap_or(&json!({})), global);
                if let Some(obj) = sub_values.as_object_mut() {
                    obj.insert("global".into(), merged_global);
                }
            }
            // Recursively coalesce grandchildren defaults into
            // this subchart's values (#138), then apply their
            // import-values bottom-up (#150) so a grandchild
            // export reaches this chart before the root imports
            // from it.
            let grandchildren = prepare_subcharts_depth(&subchart, &sub_values, depth + 1)?;
            let sub_values = apply_import_values(
                &coalesce_subchart_values(&sub_values, &grandchildren),
                &grandchildren,
            );
            out.push(PreparedSubchart {
                chart: subchart.clone(),
                key,
                values: sub_values,
                import_values,
                children: grandchildren,
            });
        }
    }
    Ok(out)
}

/// Validate `values.schema.json` for a chart and, recursively,
/// every enabled subchart against its coalesced values (#150:
/// subchart schemas were never validated). Returns
/// (chart name, errors) pairs for charts that failed.
pub fn validate_chart_schemas(chart: &Chart, values: &Value) -> Result<Vec<(String, Vec<String>)>> {
    let subs = prepare_subcharts(chart, values)?;
    let effective = apply_import_values(&coalesce_subchart_values(values, &subs), &subs);
    let mut failures = Vec::new();
    validate_prepared_schemas(chart, &effective, &subs, &mut failures);
    Ok(failures)
}

fn validate_prepared_schemas(
    chart: &Chart,
    values: &Value,
    subs: &[PreparedSubchart],
    failures: &mut Vec<(String, Vec<String>)>,
) {
    if let Some(schema) = &chart.values_schema {
        let errors = crate::kubectl::validate_schema_root(values, schema, "values");
        if !errors.is_empty() {
            failures.push((chart.name.clone(), errors));
        }
    }
    for sub in subs {
        validate_prepared_schemas(&sub.chart, &sub.values, &sub.children, failures);
    }
}

/// All CRD manifests for a chart: root `crds/` plus every
/// enabled subchart's, recursively (#149). Disabled
/// dependencies (condition/tags) contribute nothing.
/// Identical texts are deduped, order preserved.
pub fn chart_crds(chart: &Chart, values: &Value) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |text: &String| {
        if !out.contains(text) {
            out.push(text.clone());
        }
    };
    for text in &chart.crds {
        push(text);
    }
    fn collect_crds(subs: &[PreparedSubchart], out: &mut Vec<String>) {
        for sub in subs {
            for text in &sub.chart.crds {
                if !out.contains(text) {
                    out.push(text.clone());
                }
            }
            collect_crds(&sub.children, out);
        }
    }
    collect_crds(&prepare_subcharts(chart, values)?, &mut out);
    Ok(out)
}

fn value_at_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = value;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn set_value_at_path(value: &mut Value, path: &str, new: Value) {
    let parts: Vec<&str> = path.split('.').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return;
    }
    let mut cur = value;
    for part in &parts[..parts.len() - 1] {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur
            .as_object_mut()
            .unwrap()
            .entry(part.to_string())
            .or_insert_with(|| json!({}));
    }
    if !cur.is_object() {
        *cur = json!({});
    }
    let last = parts[parts.len() - 1];
    let merged = match cur.get(last) {
        Some(existing) if existing.is_object() && new.is_object() => merge_values(&new, existing),
        _ => new,
    };
    cur.as_object_mut()
        .unwrap()
        .insert(last.to_string(), merged);
}

/// Upstream `chartutil.CoalesceValues` (#138): each enabled
/// subchart's default values (already merged under explicit
/// parent overrides in `prepare_subcharts`) are coalesced
/// underneath `values[<subchart>]`, so parent templates can read
/// `.Values.<subchart>.nested.enabled` from the subchart's
/// values.yaml. Explicit parent overrides win; an explicit
/// parent `null` (whole subchart or nested key) stays deleted;
/// the injected `global` does not leak into the subchart entry.
fn coalesce_subchart_values(values: &Value, subs: &[PreparedSubchart]) -> Value {
    let mut out = values.clone();
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    for sub in subs {
        if matches!(obj.get(&sub.key), Some(Value::Null)) {
            continue;
        }
        let mut defaults = sub.values.clone();
        if let Some(defaults_obj) = defaults.as_object_mut() {
            defaults_obj.remove("global");
        }
        let merged = match obj.get(&sub.key) {
            Some(existing) => merge_values(&defaults, existing),
            None => defaults,
        };
        obj.insert(sub.key.clone(), merged);
    }
    out
}

/// `dependencies[].import-values` (#114): string items import
/// `exports.<item>` contents into the parent top level;
/// `{child, parent}` items copy a child path to a parent path.
/// Explicit parent values win over imported ones.
fn apply_import_values(values: &Value, subs: &[PreparedSubchart]) -> Value {
    let mut imported = json!({});
    for sub in subs {
        let Some(items) = sub.import_values.as_ref().and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            match item {
                Value::String(key) => {
                    if let Some(src) = sub
                        .values
                        .get("exports")
                        .and_then(|exports| exports.get(key))
                    {
                        if src.is_object() {
                            imported = merge_values(&imported, src);
                        } else if let Some(obj) = imported.as_object_mut() {
                            obj.insert(key.clone(), src.clone());
                        }
                    }
                }
                Value::Object(map) => {
                    if let (Some(child), Some(parent)) = (
                        map.get("child").and_then(Value::as_str),
                        map.get("parent").and_then(Value::as_str),
                    ) && let Some(src) = value_at_path(&sub.values, child)
                    {
                        if parent == "." {
                            // Official Helm form (#150): merge
                            // the child map at the parent root.
                            if src.is_object() {
                                imported = merge_values(&imported, src);
                            }
                        } else {
                            set_value_at_path(&mut imported, parent, src.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if imported.as_object().is_some_and(|o| o.is_empty()) {
        values.clone()
    } else {
        merge_values(&imported, values)
    }
}

#[allow(clippy::too_many_arguments)]
fn chart_ctx(
    chart: &Chart,
    name: &str,
    prefix: &str,
    values: &Value,
    subcharts: Value,
    release_name: &str,
    namespace: &str,
    revision: u64,
    is_upgrade: bool,
) -> Value {
    json!({
        "Values": values,
        "Release": {
            "Name": release_name,
            "Namespace": namespace,
            "Revision": revision,
            "IsUpgrade": is_upgrade,
            "IsInstall": !is_upgrade,
            "Service": "Helm",
        },
        "Chart": chart_metadata_json_named(chart, name),
        "Capabilities": {
            "KubeVersion": kube_version_json(),
            "APIVersions": api_versions_json(),
            // Charts gate on Helm >= 3.9 (traefik); v3.0.0 broke
            // them all (#113). Report a current Helm 3 release.
            "HelmVersion": {"Version": "v3.17.0", "GitCommit": "", "GitTreeState": "clean", "GoVersion": "rust"}
        },
        "Files": chart.files.iter().map(|(p, c)| (p.clone(), Value::String(c.clone()))).collect::<serde_json::Map<_, _>>(),
        "Template": {"Name": "", "BasePath": format!("{prefix}/templates")},
        "Subcharts": subcharts,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_chart_inner(
    chart: &Chart,
    subs: &[PreparedSubchart],
    name: &str,
    prefix: &str,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
    shared: Option<SharedTemplates>,
    depth: usize,
) -> Result<Vec<(String, String)>> {
    if depth > 10 {
        bail!("error: subchart nesting too deep (cycle?)");
    }
    let effective_values = apply_import_values(&coalesce_subchart_values(values, subs), subs);
    // `.Subcharts.<key>` built-in (#114): each subchart's own
    // Values/Chart/Files/Template, keyed by alias-or-name.
    let mut subcharts_map = serde_json::Map::new();
    for sub in subs {
        let sub_prefix = format!("{prefix}/charts/{}", sub.key);
        subcharts_map.insert(
            sub.key.clone(),
            chart_ctx(
                &sub.chart,
                &sub.key,
                &sub_prefix,
                &sub.values,
                json!({}),
                release_name,
                namespace,
                revision,
                is_upgrade,
            ),
        );
    }
    let ctx = chart_ctx(
        chart,
        name,
        prefix,
        &effective_values,
        Value::Object(subcharts_map),
        release_name,
        namespace,
        revision,
        is_upgrade,
    );
    fn collect_prepared<'a>(
        chart: &'a Chart,
        subs: &'a [PreparedSubchart],
        out: &mut Vec<&'a Chart>,
    ) {
        out.push(chart);
        for sub in subs {
            collect_prepared(&sub.chart, &sub.children, out);
        }
    }
    let mut prepared_charts = Vec::new();
    collect_prepared(chart, subs, &mut prepared_charts);
    let renderer = Renderer::new_with_values_shared_prepared(
        chart,
        &effective_values,
        shared,
        Some(&prepared_charts),
    );
    // One global template namespace for the whole chart tree:
    // subcharts render with parent/sibling defines available.
    let shared_for_subs = renderer.shared_templates();
    let mut out = Vec::new();
    let mut out_bytes = 0usize;
    for sub in subs {
        let sub_prefix = format!("{prefix}/charts/{}", sub.key);
        let rendered = render_chart_inner(
            &sub.chart,
            &sub.children,
            &sub.key,
            &sub_prefix,
            release_name,
            namespace,
            &sub.values,
            revision,
            is_upgrade,
            include_tests,
            Some(shared_for_subs.clone()),
            depth + 1,
        )?;
        for (path, content) in rendered {
            out_bytes = out_bytes.saturating_add(content.len());
            out.push((format!("charts/{}/{path}", sub.key), content));
        }
        if out_bytes > 64 * 1024 * 1024 {
            bail!("error: rendered chart output too large");
        }
    }
    // One ctx clone for all files; only `.Template` changes per
    // file (deep-cloning values per template was O(files x
    // values), #107 perf).
    let mut file_ctx = ctx.clone();
    for (path, content) in &chart.templates {
        if path.ends_with("_helpers.tpl")
            || path.contains("/_")
            || (!include_tests && path.contains("templates/tests/"))
        {
            continue;
        }
        // `.Template.Name` is "<chart>/templates/<file>" (with the
        // parent/charts/<sub> prefix for subcharts), per file.
        if let Some(obj) = file_ctx.as_object_mut() {
            obj.insert(
                "Template".into(),
                json!({
                    "Name": format!("{prefix}/{path}"),
                    "BasePath": format!("{prefix}/templates"),
                }),
            );
        }
        let rendered = match renderer.render_file(path, &file_ctx) {
            Some(rendered) => rendered?,
            None => renderer.render(content, &file_ctx)?,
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
