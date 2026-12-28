use super::*;

pub fn load_chart(path: &Path) -> Result<Chart> {
    if path.extension().map(|e| e == "tgz").unwrap_or(false)
        || path.to_string_lossy().ends_with(".tar.gz")
    {
        // The archive path itself is user-chosen (symlink ok),
        // but its size is not: cap before reading it whole.
        let bytes = read_regular_file(path, MAX_CHART_ARCHIVE_BYTES, true).ok_or_else(|| {
            anyhow::anyhow!(
                "error: loading chart {}: unreadable or too large",
                path.display()
            )
        })?;
        return load_chart_bytes(&bytes);
    }
    let chart_yaml = path.join("Chart.yaml");
    let text = read_chart_text(&chart_yaml).ok_or_else(|| {
        anyhow::anyhow!(
            "error: loading chart {}: Chart.yaml missing, unreadable, a symlink, or too large",
            path.display()
        )
    })?;
    // Parser errors embed source snippets; never echo them (the
    // file may sit next to secrets, and errors end up in logs).
    let meta = crate::types::ChartMeta::from_yaml(&text).map_err(|_| {
        anyhow::anyhow!(
            "error: loading chart {}: invalid Chart.yaml",
            path.display()
        )
    })?;
    // The chart name becomes a path component (output-dir,
    // subchart prefixes) and a `# Source:` comment line in stored
    // release manifests: separators/control characters in it are
    // traversal / manifest injection, not a chart name.
    let name = meta.name();
    if name == "."
        || name == ".."
        || name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
        || meta.version().chars().any(|c| c.is_control())
    {
        bail!(
            "error: loading chart {}: invalid chart name or version",
            path.display()
        );
    }
    let ignore = HelmIgnore::load(path)?;
    let (values, values_yaml) = load_chart_values(path, &ignore)?;
    let mut total_bytes = 0usize;
    let mut templates = Vec::new();
    collect_files(
        &path.join("templates"),
        path,
        &ignore,
        &mut templates,
        &mut total_bytes,
    );
    templates.sort();
    let mut crds = Vec::new();
    let mut crd_files = Vec::new();
    collect_files(
        &path.join("crds"),
        path,
        &ignore,
        &mut crd_files,
        &mut total_bytes,
    );
    for (_, content) in &crd_files {
        crds.push(content.clone());
    }
    if total_bytes > MAX_CHART_TOTAL_BYTES {
        // Templates/CRDs over the cap must fail loudly, not
        // silently render a chart with resources missing.
        bail!(
            "error: loading chart {}: templates/crds too large",
            path.display()
        );
    }
    // .Files reuses the crds/ contents already read above
    // instead of re-reading them from disk in
    // collect_chart_files (umbrella charts: ~10 MB of CRDs read
    // twice, then duplicated into the template root). The byte
    // budget still charges them a second time, as before.
    let mut files = Vec::new();
    for (rel, content) in crd_files {
        push_capped(&mut files, &mut total_bytes, rel, content);
    }
    let readme = if ignore.is_ignored("README.md", false) {
        String::new()
    } else {
        read_chart_text(&path.join("README.md")).unwrap_or_default()
    };
    // A present-but-malformed values.schema.json must fail
    // loudly, not silently disable validation (#150).
    let schema_path = path.join("values.schema.json");
    let mut schema_text: Option<String> = None;
    let values_schema = if ignore.is_ignored("values.schema.json", false)
        || std::fs::symlink_metadata(&schema_path).is_err()
    {
        None
    } else {
        let text = read_chart_text(&schema_path).ok_or_else(|| {
            anyhow::anyhow!(
                "error: loading chart {}: values.schema.json unreadable, a symlink, or too large",
                path.display()
            )
        })?;
        schema_text = Some(text.clone());
        let schema: Value = serde_json::from_str(&text).map_err(|_| {
            anyhow::anyhow!(
                "error: loading chart {}: invalid values.schema.json",
                path.display()
            )
        })?;
        if !schema.is_object() && !schema.is_boolean() {
            bail!(
                "error: loading chart {}: values.schema.json must be a JSON Schema object",
                path.display()
            );
        }
        Some(schema)
    };
    // Top-level special files are already in memory; seed
    // .Files from them rather than re-reading (collect_chart_files
    // skips these names and crds/).
    for (name, content) in [
        ("Chart.yaml", Some(text.clone())),
        (
            "values.yaml",
            (!ignore.is_ignored("values.yaml", false)
                && std::fs::symlink_metadata(path.join("values.yaml")).is_ok())
            .then(|| values_yaml.clone()),
        ),
        ("values.schema.json", schema_text),
        (
            "README.md",
            (!ignore.is_ignored("README.md", false)
                && std::fs::symlink_metadata(path.join("README.md"))
                    .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()))
            .then(|| readme.clone()),
        ),
    ] {
        if let Some(content) = content
            && !ignore.is_ignored(name, false)
        {
            push_capped(&mut files, &mut total_bytes, name.to_string(), content);
        }
    }
    collect_chart_files(path, &ignore, &mut files, &mut total_bytes);
    Ok(Chart {
        chart_yaml: text,
        readme,
        values_schema,
        name: meta.name().to_string(),
        version: meta.version().to_string(),
        app_version: meta.app_version().to_string(),
        description: meta.description().to_string(),
        values,
        values_yaml,
        templates,
        crds,
        files,
        dir: path.to_path_buf(),
        temp_dir: None,
        ignore,
        archive_bytes: None,
    })
}

fn load_chart_values(path: &Path, ignore: &HelmIgnore) -> Result<(Value, String)> {
    let values_path = path.join("values.yaml");
    let mut raw = String::new();
    let values = if !ignore.is_ignored("values.yaml", false)
        && std::fs::symlink_metadata(&values_path).is_ok()
    {
        let text = read_chart_text(&values_path).ok_or_else(|| {
            anyhow::anyhow!(
                "error: loading chart {}: values.yaml unreadable, a symlink, or too large",
                path.display()
            )
        })?;
        raw = text.clone();
        let parsed: Value = crate::yaml::from_str(&text).map_err(|_| {
            anyhow::anyhow!(
                "error: loading chart {}: invalid values.yaml",
                path.display()
            )
        })?;
        let parsed = normalize_numbers_to_f64(parsed);
        match parsed {
            Value::Null => json!({}),
            Value::Object(_) => parsed,
            _ => bail!(
                "error: loading chart {}: values.yaml must be a map",
                path.display()
            ),
        }
    } else {
        json!({})
    };
    Ok((values, raw))
}

/// Subchart entries under `charts/`: unpacked directories and
/// packaged `.tgz`/`.tar.gz` archives (what `helm dependency
/// update` / `helm package` produce). Symlinks are not followed.
pub(crate) fn subchart_paths(charts_dir: &Path, ignore: &HelmIgnore) -> Vec<PathBuf> {
    // A symlinked charts/ would pull subcharts from outside the
    // chart, exactly like a symlinked subchart entry.
    if std::fs::symlink_metadata(charts_dir)
        .map(|m| m.file_type().is_symlink() || !m.is_dir())
        .unwrap_or(true)
    {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(charts_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| !e.file_type().map(|t| t.is_symlink()).unwrap_or(true))
        .map(|e| e.path())
        .filter(|p| {
            let is_chart = (p.is_dir() && p.join("Chart.yaml").exists())
                || ((p.extension().map(|e| e == "tgz").unwrap_or(false)
                    || p.to_string_lossy().ends_with(".tar.gz"))
                    && p.is_file());
            // A subchart the parent's .helmignore excludes does
            // not load (and must not render or ship).
            let rel = format!(
                "charts/{}",
                p.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            );
            is_chart && !ignore.is_ignored(&rel, p.is_dir())
        })
        .collect();
    paths.sort();
    paths
}

/// .Files contents: everything except templates/, charts/,
/// crds/ and the top-level special files (those are loaded
/// separately and seeded by load_chart; re-reading them doubled
/// chart IO).
pub(crate) fn collect_chart_files(
    root: &Path,
    ignore: &HelmIgnore,
    out: &mut Vec<(String, String)>,
    total: &mut usize,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "templates"
            || name == "charts"
            || name == "crds"
            || name == ".git"
            || name == "Chart.yaml"
            || name == "values.yaml"
            || name == "values.schema.json"
            || name == "README.md"
        {
            // Loaded separately / seeded into .Files by load_chart.
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            // Descend into an ignored directory only when a
            // negation could re-include something below it.
            if !ignore.is_ignored(&name.to_string_lossy(), true) || ignore.has_negation() {
                collect_files_depth(&path, root, ignore, out, 1, total);
            }
        } else if file_type.is_file()
            && !ignore.is_ignored(&name.to_string_lossy(), false)
            && let Some(content) = read_chart_text(&path)
            && push_capped(out, total, name.to_string_lossy().to_string(), content)
        {
            // counted in push_capped
        }
    }
}

/// Append one collected file if the whole-chart byte budget
/// allows it. Returns false when the budget is exhausted.
pub(crate) fn push_capped(
    out: &mut Vec<(String, String)>,
    total: &mut usize,
    rel: String,
    content: String,
) -> bool {
    if out.len() >= 10_000 || total.saturating_add(content.len()) > MAX_CHART_TOTAL_BYTES {
        *total = MAX_CHART_TOTAL_BYTES + 1;
        return false;
    }
    *total += content.len();
    out.push((rel, content));
    true
}

pub(crate) fn collect_files(
    dir: &Path,
    root: &Path,
    ignore: &HelmIgnore,
    out: &mut Vec<(String, String)>,
    total: &mut usize,
) {
    // templates/ or crds/ as a symlink would read (and render /
    // apply) files from outside the chart.
    if std::fs::symlink_metadata(dir)
        .map(|m| m.file_type().is_symlink() || !m.is_dir())
        .unwrap_or(true)
    {
        return;
    }
    let rel = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy();
    if ignore.is_ignored(&rel, true) && !ignore.has_negation() {
        return;
    }
    collect_files_depth(dir, root, ignore, out, 0, total);
}

pub(crate) fn collect_files_depth(
    dir: &Path,
    root: &Path,
    ignore: &HelmIgnore,
    out: &mut Vec<(String, String)>,
    depth: usize,
    total: &mut usize,
) {
    if depth > 16 || out.len() >= 10_000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        // never follow symlinks out of the chart, and never read
        // special files (a FIFO template would block the load)
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
        let rel = if cfg!(windows) {
            rel.replace('\\', "/")
        } else {
            rel.to_string()
        };
        if file_type.is_dir() {
            if !ignore.is_ignored(&rel, true) || ignore.has_negation() {
                collect_files_depth(&path, root, ignore, out, depth + 1, total);
            }
        } else if file_type.is_file() {
            if ignore.is_ignored(&rel, false) {
                continue;
            }
            if entry
                .metadata()
                .map(|m| m.len() > MAX_CHART_FILE_BYTES)
                .unwrap_or(false)
            {
                *total = MAX_CHART_TOTAL_BYTES + 1;
                continue;
            }
            let Some(content) = read_chart_text(&path) else {
                continue;
            };
            push_capped(out, total, rel, content);
        }
    }
}

// Async wrappers (#89): chart loading/rendering is blocking fs
// (and, for OCI, a curl subprocess), so async callers run it on
// the blocking pool instead of stalling the executor. The sync
// functions stay for sync callers/tests.
pub(crate) async fn load_chart_async(path: PathBuf) -> Result<Chart> {
    tokio::task::spawn_blocking(move || load_chart(&path))
        .await
        .map_err(|e| anyhow::anyhow!("chart load task: {e}"))?
}

pub(crate) async fn load_chart_bytes_async(bytes: Vec<u8>) -> Result<Chart> {
    tokio::task::spawn_blocking(move || load_chart_bytes(&bytes))
        .await
        .map_err(|e| anyhow::anyhow!("chart load task: {e}"))?
}

/// Render a chart on the blocking pool, with a live `lookup`
/// callback for install/upgrade (offline renders pass `None`
/// and `lookup` returns an empty dict, like Helm).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn render_chart_opts_async_lookup(
    chart: Chart,
    release_name: String,
    namespace: String,
    values: Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
    lookup: Option<LookupFn>,
    allow_library: bool,
) -> Result<Vec<(String, String)>> {
    tokio::task::spawn_blocking(move || {
        let _guard = install_lookup(lookup);
        render_chart_opts_library(
            &chart,
            &release_name,
            &namespace,
            &values,
            revision,
            is_upgrade,
            include_tests,
            allow_library,
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!("chart render task: {e}"))?
}
