// Helm-compatible chart rendering and release management.
// Releases stored as Secrets labeled owner=helm, like Helm v3,
// payload base64(gzip(base64(json))) compatible with `helm list`
// readers (including this crate's TUI helm view).

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) mod crypto;
mod eval;
mod eval_extra;
mod funcs;
pub(crate) mod oci;
mod parse;
mod render;
mod vars;

/// Arguments shared by the four `eval_call_fns*` Sprig groups.
pub(crate) struct CallArgs<'a> {
    pub head: &'a str,
    pub parts: &'a [&'a str],
    pub args: &'a [Value],
    pub eff_args: &'a [Value],
    pub last: &'a Value,
    pub piped: &'a Option<Value>,
    pub ctx: &'a Value,
    pub root: &'a Value,
}
pub(crate) use crypto::decode_release_payload;
#[allow(unused_imports)]
pub(crate) use crypto::*;
#[allow(unused_imports)]
pub(crate) use eval::*;
#[allow(unused_imports)]
pub(crate) use eval_extra::*;
#[allow(unused_imports)]
pub(crate) use funcs::*;
#[allow(unused_imports)]
pub(crate) use oci::*;
pub(crate) use oci::{OciOpts, load_oci_chart};
#[allow(unused_imports)]
pub(crate) use parse::*;
#[allow(unused_imports)]
pub(crate) use render::*;
#[allow(unused_imports)]
pub(crate) use vars::*;

#[derive(Debug, Clone, Default)]
pub struct Chart {
    pub name: String,
    pub version: String,
    pub app_version: String,
    pub description: String,
    pub chart_yaml: String,
    pub readme: String,
    pub values_schema: Option<Value>,
    pub values: Value,
    pub templates: Vec<(String, String)>, // path, content
    pub crds: Vec<String>,
    files: Vec<(String, String)>,
    pub dir: PathBuf,
    /// Unpacked-archive temp dir, removed when the last Chart clone
    /// drops (#65: predictable /tmp chart dirs leaked forever).
    pub temp_dir: Option<std::sync::Arc<crate::fsutil::TempDir>>,
}

impl Chart {
    /// Typed Chart.yaml metadata (#85). `chart_yaml` stays the
    /// verbatim text for `helm show chart` / packaging; this is
    /// the parsed view. Malformed YAML reads as empty metadata.
    pub fn meta(&self) -> crate::types::ChartMeta {
        crate::types::ChartMeta::from_yaml(&self.chart_yaml).unwrap_or_default()
    }
}

/// Load a chart from verified in-memory .tgz bytes (#76: unpack
/// directly from the buffer whose digest was checked, never
/// re-opening a path that could have been swapped).
pub fn load_chart_bytes(bytes: &[u8]) -> Result<Chart> {
    {
        let tmp_guard = crate::fsutil::private_temp_dir("helm-chart")?;
        let tmp = tmp_guard.path().to_path_buf();
        let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        let mut tar = tar::Archive::new(gz);
        // Cap decompressed size / entry count: a crafted chart
        // must not gzip-bomb the temp dir (krew uses the same cap).
        let mut extracted: u64 = 0;
        let mut entries: usize = 0;
        for entry in tar.entries()? {
            let mut entry = entry?;
            entries += 1;
            if entries > 100_000 {
                bail!("error: chart archive has too many entries");
            }
            let entry_path = entry.path()?.to_path_buf();
            if entry_path.is_absolute() || entry_path.components().any(|c| c.as_os_str() == "..") {
                bail!("error: unsafe path in chart archive");
            }
            let kind = entry.header().entry_type();
            if !kind.is_file() && !kind.is_dir() {
                bail!("error: non-regular entry in chart archive");
            }
            extracted = extracted.saturating_add(entry.header().size().unwrap_or(0));
            if extracted > 512 * 1024 * 1024 {
                bail!("error: chart archive too large");
            }
            if !entry.unpack_in(&tmp)? {
                bail!("error: unsafe path in chart archive");
            }
        }
        // chart root is the single top-level dir
        let mut roots: Vec<PathBuf> = std::fs::read_dir(&tmp)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        roots.sort();
        if let Some(root) = roots.first() {
            let mut chart = load_chart(root)?;
            chart.temp_dir = Some(std::sync::Arc::new(tmp_guard));
            return Ok(chart);
        }
        bail!("error: no chart found in archive");
    }
}

pub fn load_chart(path: &Path) -> Result<Chart> {
    if path.extension().map(|e| e == "tgz").unwrap_or(false)
        || path.to_string_lossy().ends_with(".tar.gz")
    {
        return load_chart_bytes(&std::fs::read(path)?);
    }
    let chart_yaml = path.join("Chart.yaml");
    let text = std::fs::read_to_string(&chart_yaml)
        .map_err(|e| anyhow::anyhow!("error: loading chart {}: {e}", path.display()))?;
    let meta = crate::types::ChartMeta::from_yaml(&text)?;
    let values = match std::fs::read_to_string(path.join("values.yaml")) {
        Ok(text) => crate::yaml::from_str(&text).unwrap_or(json!({})),
        Err(_) => json!({}),
    };
    let mut templates = Vec::new();
    collect_files(&path.join("templates"), path, &mut templates);
    templates.sort();
    let mut crds = Vec::new();
    let mut crd_files = Vec::new();
    collect_files(&path.join("crds"), path, &mut crd_files);
    for (_, content) in crd_files {
        crds.push(content);
    }
    let mut files = Vec::new();
    collect_chart_files(path, &mut files);
    let readme = std::fs::read_to_string(path.join("README.md")).unwrap_or_default();
    let values_schema = std::fs::read_to_string(path.join("values.schema.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    Ok(Chart {
        chart_yaml: text,
        readme,
        values_schema,
        name: meta.name().to_string(),
        version: meta.version().to_string(),
        app_version: meta.app_version().to_string(),
        description: meta.description().to_string(),
        values,
        templates,
        crds,
        files,
        dir: path.to_path_buf(),
        temp_dir: None,
    })
}

/// Subchart entries under `charts/`: unpacked directories and
/// packaged `.tgz`/`.tar.gz` archives (what `helm dependency
/// update` / `helm package` produce). Symlinks are not followed.
pub(crate) fn subchart_paths(charts_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(charts_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| !e.file_type().map(|t| t.is_symlink()).unwrap_or(true))
        .map(|e| e.path())
        .filter(|p| {
            (p.is_dir() && p.join("Chart.yaml").exists())
                || p.extension().map(|e| e == "tgz").unwrap_or(false)
                || p.to_string_lossy().ends_with(".tar.gz")
        })
        .collect();
    paths.sort();
    paths
}

/// .Files contents: everything except templates/ and charts/
/// (those are loaded separately; re-reading them doubled chart IO).
fn collect_chart_files(root: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "templates" || name == "charts" || name == ".git" {
            continue;
        }
        let path = entry.path();
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        if path.is_dir() {
            collect_files_depth(&path, root, out, 1);
        } else if let Ok(content) = std::fs::read_to_string(&path) {
            out.push((name.to_string_lossy().to_string(), content));
        }
    }
}

fn collect_files(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    collect_files_depth(dir, root, out, 0);
}

fn collect_files_depth(dir: &Path, root: &Path, out: &mut Vec<(String, String)>, depth: usize) {
    if depth > 16 || out.len() > 10000 {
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
        // never follow symlinks out of the chart
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        if path.is_dir() {
            collect_files_depth(&path, root, out, depth + 1);
        } else if let Ok(content) = std::fs::read_to_string(&path) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            out.push((rel, content));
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

#[allow(clippy::too_many_arguments)]
pub(crate) async fn render_chart_opts_async(
    chart: Chart,
    release_name: String,
    namespace: String,
    values: Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
) -> Result<Vec<(String, String)>> {
    tokio::task::spawn_blocking(move || {
        render_chart_opts(
            &chart,
            &release_name,
            &namespace,
            &values,
            revision,
            is_upgrade,
            include_tests,
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!("chart render task: {e}"))?
}

pub fn merge_values(base: &Value, overlay: &Value) -> Value {
    match (base, overlay) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = a.clone();
            for (key, value) in b {
                if value.is_null() {
                    out.remove(key);
                    continue;
                }
                let merged = match out.get(key) {
                    Some(existing) => merge_values(existing, value),
                    None => value.clone(),
                };
                out.insert(key.clone(), merged);
            }
            Value::Object(out)
        }
        (_, overlay) => overlay.clone(),
    }
}

pub fn set_value_parsed(values: &mut Value, path: &str, parsed: Value) {
    // Path segments: `a.b[0].c`, `a[0][1]`; null deletes the key.
    #[derive(Clone)]
    enum Seg {
        Key(String),
        Idx(usize),
    }
    let mut segs = Vec::new();
    for part in path.split('.') {
        let mut rest = part;
        if let Some(open) = rest.find('[') {
            if open > 0 {
                segs.push(Seg::Key(rest[..open].to_string()));
            }
            rest = &rest[open..];
            while rest.starts_with('[') {
                let Some(close) = rest.find(']') else { break };
                if let Ok(i) = rest[1..close].parse::<usize>() {
                    segs.push(Seg::Idx(i));
                }
                rest = &rest[close + 1..];
            }
            if !rest.is_empty() {
                segs.push(Seg::Key(rest.to_string()));
            }
        } else if !part.is_empty() {
            segs.push(Seg::Key(part.to_string()));
        }
    }
    if segs.is_empty() {
        return;
    }
    fn ensure(cur: &mut Value, seg: &Seg) {
        match seg {
            Seg::Key(_) if !cur.is_object() => *cur = json!({}),
            Seg::Idx(_) if !cur.is_array() => *cur = json!([]),
            _ => {}
        }
    }
    let mut cur = values;
    for (i, seg) in segs.iter().enumerate() {
        let last = i + 1 == segs.len();
        ensure(cur, seg);
        match seg {
            Seg::Key(key) => {
                let obj = cur.as_object_mut().unwrap();
                if last {
                    obj.insert(key.clone(), parsed.clone());
                    return;
                }
                cur = obj.entry(key.clone()).or_insert(json!({}));
            }
            Seg::Idx(idx) => {
                let arr = cur.as_array_mut().unwrap();
                while arr.len() <= *idx {
                    arr.push(Value::Null);
                }
                if last {
                    arr[*idx] = parsed.clone();
                    return;
                }
                cur = &mut arr[*idx];
            }
        }
    }
}

pub struct Renderer {
    /// Named templates; RefCell so a `define`/`block` encountered
    /// while rendering (e.g. inside tpl) registers like Go's.
    defines: std::cell::RefCell<BTreeMap<String, Rc<Vec<Node>>>>,
    /// Pre-parsed template files (#30): include-by-path used to
    /// re-tokenize/re-parse on every call (ingress-nginx hot path).
    /// Rc so rendering a file / including it never clones the AST;
    /// the chart-name-prefixed and bare keys share one parse.
    parsed_files: BTreeMap<String, Rc<Vec<Node>>>,
    /// AST cache for tpl/render of repeated template strings.
    ast_cache: std::cell::RefCell<std::collections::HashMap<String, Rc<Vec<Node>>>>,
    /// Root context after template mutations ($.Values...), shared
    /// across template files of one chart like Helm's values map.
    /// Rc: handing the root to each template file is a refcount
    /// bump, not a deep clone of the whole values tree.
    root_override: std::cell::RefCell<Option<Rc<Value>>>,
}

/// Is `subchart_name` disabled by a `condition:` (or `tags:`) entry
/// in the parent chart's dependencies, given parent values (#72)?
/// `condition` is a comma-separated list of value paths; the first
/// path that resolves to a boolean decides, paths that do not exist
/// are skipped (`condition: nonexistent.flag,sub.enabled`).
pub fn dependency_disabled(chart: &Chart, subchart_name: &str, values: &Value) -> bool {
    // Values themselves are arbitrary user data, so condition/tag
    // lookups into `values` stay dynamic; the dependency list is
    // typed ChartMeta.
    for dep in chart.meta().dependencies {
        if dep.name.as_deref() != Some(subchart_name) && dep.alias.as_deref() != Some(subchart_name)
        {
            continue;
        }
        if let Some(condition) = &dep.condition {
            for path in condition.split(',') {
                let mut cur = values;
                let mut found = true;
                for part in path.trim().split('.') {
                    match cur.get(part) {
                        Some(next) => cur = next,
                        None => {
                            found = false;
                            break;
                        }
                    }
                }
                if found && let Some(enabled) = cur.as_bool() {
                    return !enabled;
                }
            }
        }
        if !dep.tags.is_empty() {
            // Helm tags: a dependency runs when any of its tags is
            // true, and is disabled when every named tag is false.
            let states: Vec<bool> = dep
                .tags
                .iter()
                .filter_map(|tag| {
                    values
                        .get("tags")
                        .and_then(|tags| tags.get(tag.as_str()))
                        .and_then(|v| v.as_bool())
                })
                .collect();
            if !states.is_empty() && states.iter().all(|enabled| !enabled) {
                return true;
            }
        }
    }
    false
}

/// helm-oxide CLI entry point.
pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run_helm(args).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(template: &str) -> Result<String> {
        render_with_defines(template, &[])
    }

    fn render_with_defines(template: &str, defines: &[(&str, &str)]) -> Result<String> {
        let mut map = BTreeMap::new();
        for (name, body) in defines {
            let tokens = tokenize(body);
            let mut pos = 0;
            map.insert(name.to_string(), Rc::new(parse_nodes(&tokens, &mut pos).0));
        }
        let renderer = Renderer {
            defines: std::cell::RefCell::new(map),
            parsed_files: BTreeMap::new(),
            ast_cache: Default::default(),
            root_override: Default::default(),
        };
        renderer.render(
            template,
            &json!({"Values": {
                "d": {"a": 1},
                "emptyMap": {},
                "items": [{"name": "a"}, {"name": "b"}],
                "self": "{{ tpl .Values.self . }}",
            }}),
        )
    }

    #[test]
    fn dict_aliasing_var_include_and_range() {
        // $e := $d shares storage
        assert_eq!(
            render(r#"{{- $d := dict }}{{- $e := $d }}{{- $_ := set $e "b" 2 }}{{$d.b}}"#).unwrap(),
            "2"
        );
        // nested alias both directions, transitive chain
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := $d }}{{- $f := $e.sub }}{{- $_ := set $f "b" 1 }}{{$d.sub.b}}"#
            )
            .unwrap(),
            "1"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := get $d "sub" }}{{- $_ := set $d.sub "b" 2 }}{{$e.b}}"#
            )
            .unwrap(),
            "2"
        );
        // containment: dict holding $d
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $o := dict "inner" $d }}{{- $_ := set $o.inner "b" 3 }}{{$d.b}}"#
            )
            .unwrap(),
            "3"
        );
        // include argument mutated via dot (incl. nested include)
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "mutate" $d }}{{$d.k}}"#,
                &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "outer" $d }}{{$d.k}}"#,
                &[
                    ("outer", r#"{{- include "mutate" . }}"#),
                    ("mutate", r#"{{- $_ := set . "k" "v" }}"#),
                ],
            )
            .unwrap(),
            "v"
        );
        // include of .Values subdict and dict literal containing $d
        assert_eq!(
            render_with_defines(
                r#"{{- include "mutate" .Values.d }}{{ .Values.d.k }}"#,
                &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict }}{{- include "mutateInner" (dict "inner" $d) }}{{$d.k}}"#,
                &[("mutateInner", r#"{{- $_ := set .inner "k" "v" }}"#)],
            )
            .unwrap(),
            "v"
        );
        // define-local shadowing does not leak into the caller
        assert_eq!(
            render_with_defines(
                r#"{{- $d := dict "k" "outer" }}{{- include "shadow" $d }}{{$d.k}}"#,
                &[(
                    "shadow",
                    r#"{{- $d := dict }}{{- $_ := set $d "k" "inner" }}"#,
                )],
            )
            .unwrap(),
            "outer"
        );
        // range item and range dot share storage with the list
        assert_eq!(
            render(
                r#"{{- $list := list (dict) (dict) }}{{- range $i, $item := $list }}{{- $_ := set $item "seen" true }}{{- end }}{{(index $list 1).seen}}"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            render(
                r#"{{- $list := list (dict) }}{{- range $list }}{{- $_ := set . "seen" true }}{{- end }}{{(index $list 0).seen}}"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            render(
                r#"{{- range $i, $item := .Values.items }}{{- $_ := set $item "seen" true }}{{- end }}{{(index .Values.items 0).seen}}"#
            )
            .unwrap(),
            "true"
        );
        // with dot / with variable
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 }}{{- with $d }}{{- $_ := set . "b" 2 }}{{ end }}{{$d.b}}"#
            )
            .unwrap(),
            "2"
        );
        // merge/unset through an alias
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 }}{{- $e := $d }}{{- $_ := mergeOverwrite $e (dict "b" 2) }}{{$d.b}}"#
            )
            .unwrap(),
            "2"
        );
        // deepCopy and reassignment break aliasing; replacing a
        // parent key detaches the old child alias
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $e := deepCopy $d }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict }}{{- $e := $d }}{{- $e = dict }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "sub" (dict) }}{{- $e := $d.sub }}{{- $_ := set $d "sub" (dict "x" 1) }}{{- $_ := set $e "b" 2 }}{{$d.sub.b | default "none"}}"#
            )
            .unwrap(),
            "none"
        );
        // .Values mutation visible later in the same template
        assert_eq!(
            render(r#"{{- $_ := set .Values.d "z" 9 }}{{ .Values.d.z }}"#).unwrap(),
            "9"
        );
    }

    #[test]
    fn set_mutates_nested_and_parenthesized_destinations() {
        assert_eq!(
            render(r#"{{- $d := dict "sub" (dict) -}}{{- $_ := set $d.sub "b" 2 -}}{{$d.sub.b}}"#)
                .unwrap(),
            "2"
        );
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $_ := set ($d) "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }

    #[test]
    fn piped_value_and_source_forms_mutate() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $_ := 2 | set $d "b" -}}{{$d.b}}"#).unwrap(),
            "2"
        );
        assert_eq!(
            render(
                r#"{{- $d := dict "a" 1 -}}{{- $s := dict "b" 2 -}}{{- $_ := $s | mergeOverwrite $d -}}{{$d.a}}-{{$d.b}}"#
            )
            .unwrap(),
            "1-2"
        );
        assert_eq!(
            render(r#"{{- $d := dict "b" 2 -}}{{- $_ := "b" | unset $d -}}{{$d.b}}"#).unwrap(),
            ""
        );
    }

    #[test]
    fn malformed_set_unset_merge_error_instead_of_silent_null() {
        assert!(render(r#"{{- $d := dict -}}{{- $_ := set $d -}}"#).is_err());
        assert!(render(r#"{{- $s := "x" -}}{{- $_ := set $s "b" 2 -}}"#).is_err());
        assert!(render(r#"{{- $d := dict -}}{{- $_ := unset $d -}}"#).is_err());
        assert!(render(r#"{{- $_ := mergeOverwrite "x" (dict) -}}"#).is_err());
    }

    #[test]
    fn issue19_template_regressions() {
        assert_eq!(
            render(r#"{{- list "x" "y" "x" | mustUniq | join "," }}"#).unwrap(),
            "x,y"
        );
        assert!(render(r#"{{- list "x" | nosuchfn }}"#).is_err());
        assert_eq!(
            render(r#"{{ .Values.emptyMap | default dict | kindOf }}"#).unwrap(),
            "map"
        );
        assert_eq!(render(r#"{{ coalesce nil "" "ok" }}"#).unwrap(), "ok");
        assert_eq!(
            render(r#"{{ if nil }}yes{{ else }}no{{ end }}"#).unwrap(),
            "no"
        );
        assert_eq!(
            render(r#"{{ lookup "v1" "ConfigMap" "default" "x" | toJson }}"#).unwrap(),
            "{}"
        );
        assert_eq!(render(r#"{{ "a\nb" | quote }}"#).unwrap(), r#""a\nb""#);
        assert_eq!(
            render(r#"{{ fromJson "{\"k\":[1,2]}" | toJson }}"#).unwrap(),
            r#"{"k":[1,2]}"#
        );
        assert_eq!(
            render(r#"{{ regexReplaceAll "[0-9]+" "a1b22c" "X" }}"#).unwrap(),
            "aXbXc"
        );
        assert_eq!(
            render(r#"{{ regexSplit "[,;]" "a,b;c" -1 | join "|" }}"#).unwrap(),
            "a|b|c"
        );
        assert_eq!(render(r#"{{ snakecase "fooBar" }}"#).unwrap(), "foo_bar");
        assert_eq!(render(r#"{{ camelcase "foo_bar" }}"#).unwrap(), "FooBar");
        assert_eq!(render(r#"{{ duration "90" }}"#).unwrap(), "1m30s");
        assert_eq!(render(r#"{{ (splitn "-" 2 "a-b-c")._1 }}"#).unwrap(), "b-c");
        assert_eq!(
            render(r#"{{ range $i := 3 }}{{ $i }}{{ end }}"#).unwrap(),
            "012"
        );
        assert_eq!(
            render(r#"{{ range $i := 5 }}{{ if eq $i 2 }}{{ break }}{{ end }}{{ $i }}{{ end }}"#)
                .unwrap(),
            "01"
        );
    }

    #[test]
    fn oci_url_validation() {
        assert!(oci_validate_url("https://registry.example.com/v2/", false).is_ok());
        assert!(oci_validate_url("http://registry.example.com/v2/", false).is_err());
        assert!(oci_validate_url("file:///etc/passwd", false).is_err());
        assert!(oci_validate_url("https://169.254.169.254/latest/", false).is_err());
        assert!(oci_validate_url("http://localhost:5000/v2/", true).is_ok());
        // #70 SSRF bypass shapes.
        for bad in [
            "https://[::1]/v2/",
            "https://[::1]:5000/v2/",
            "https://LOCALHOST/v2/",
            "https://Metadata.Google.Internal/v2/",
            "https://x@169.254.169.254/v2/",
            "https://127.0.0.1#x",
            "https://localhost./v2/",
            "https://0.0.0.0/v2/",
            "https://127.0.0.2/v2/",
            "https://169.254.170.2/v2/",
            "https://[fd00:ec2::254]/v2/",
            "https://[::ffff:127.0.0.1]/v2/",
            "https://[fe80::1]/v2/",
            "https://%31%32%37.0.0.1/v2/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        }
        assert!(oci_validate_url("https://auth.docker.io/token", false).is_ok());
        // #80 non-dotted-decimal IPv4 (inet_aton) bypasses.
        for bad in [
            "https://2130706433/v2/",
            "https://0x7f000001/v2/",
            "https://0177.0.0.1/v2/",
            "https://127.1/v2/",
            "https://0/v2/",
            "https://0xa9fea9fe/latest/",
            "https://2852039166/latest/",
            "https://169.254.43518/latest/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
            assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
        }
        // #80 plain_http still blocks IMDS/link-local/metadata, but
        // allows a local registry.
        for bad in [
            "http://169.254.169.254/latest/",
            "http://169.254.170.2/",
            "http://[fd00:ec2::254]/",
            "http://[fe80::1]/",
            "http://metadata.google.internal/",
        ] {
            assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
        }
        assert!(oci_validate_url("http://127.0.0.1:5000/v2/", true).is_ok());
        assert!(oci_validate_url("https://8.8.8.8/v2/", false).is_ok());
        // Private/ULA/CGNAT literals are internal too: previously
        // only loopback/link-local were listed here, and the HTTP
        // layer then skipped DNS vetting for literal internal
        // hosts, so a realm/redirect could reach the LAN.
        for bad in [
            "https://192.168.1.1/v2/",
            "https://10.0.0.5/v2/",
            "https://172.16.0.9/v2/",
            "https://100.64.0.1/v2/",
            "https://[fd00::1]/v2/",
            "https://[::ffff:192.168.1.1]/v2/",
            "https://0X7f000001/v2/",
        ] {
            assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        }
        // #70 realm trust.
        assert!(oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io/token"
        ));
        assert!(oci_realm_trusted("ghcr.io", "https://ghcr.io/token"));
        assert!(!oci_realm_trusted(
            "ghcr.io",
            "https://evil.example.com/token"
        ));
        assert!(!oci_realm_trusted(
            "registry.foo.co.uk",
            "https://auth.evil.co.uk/token"
        ));
        assert!(!oci_realm_trusted(
            "10.0.0.1:5000",
            "https://10.0.0.2/token"
        ));
        // #80 multi-tenant suffixes: sibling tenant is not trusted,
        // exact host is.
        for (registry, realm) in [
            ("myreg.azurecr.io", "https://evil.azurecr.io/token"),
            (
                "1234.dkr.ecr.us-east-1.amazonaws.com",
                "https://evil.amazonaws.com/token",
            ),
            ("us-docker.pkg.dev", "https://evil.pkg.dev/token"),
            ("gcr.io", "https://evil.gcr.io/token"),
            ("iad.ocir.io", "https://evil.ocir.io/token"),
        ] {
            assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
        }
        assert!(oci_realm_trusted(
            "myreg.azurecr.io",
            "https://myreg.azurecr.io/token"
        ));
        // Same domain, different port: a different service must
        // not receive registry credentials.
        assert!(!oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io:8443/token"
        ));
        assert!(oci_realm_trusted(
            "registry-1.docker.io",
            "https://auth.docker.io:443/token"
        ));
        assert!(!oci_realm_trusted(
            "registry.example.com:5000",
            "https://auth.example.com/token"
        ));
        assert!(oci_realm_trusted(
            "registry.example.com:5000",
            "https://auth.example.com:5000/token"
        ));
        assert!(!oci_realm_trusted(
            "localhost:5000",
            "http://localhost:2375/token"
        ));
        // #80 challenge fields match only at parameter boundaries.
        assert_eq!(
            oci_challenge_field(
                "Bearer xrealm=\"https://evil.example.com\", realm=\"https://auth.example.com\"",
                "realm"
            )
            .as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(
            oci_challenge_field("Bearer realm = \"https://a.example.com\"", "realm").as_deref(),
            Some("https://a.example.com")
        );
    }

    #[test]
    fn oci_ref_parsing() {
        let r = parse_oci_ref("oci://registry-1.docker.io/bitnamicharts/redis:20.0.0").unwrap();
        assert_eq!(r.host, "registry-1.docker.io");
        assert_eq!(r.repository, "bitnamicharts/redis");
        assert_eq!(r.reference.as_deref(), Some("20.0.0"));
        let r = parse_oci_ref("oci://localhost:5000/charts/web").unwrap();
        assert_eq!(r.host, "localhost:5000");
        assert_eq!(r.repository, "charts/web");
        assert_eq!(r.reference, None);
        let digest = format!("sha256:{}", "a".repeat(64));
        let r = parse_oci_ref(&format!("oci://ghcr.io/foo/bar@{digest}")).unwrap();
        assert_eq!(r.reference.as_deref(), Some(digest.as_str()));
        assert!(parse_oci_ref("oci://ghcr.io/Foo/Bar").is_err());
        assert!(parse_oci_ref("oci://ghcr.io").is_err());
        // Repository/tag/digest are interpolated into request
        // paths with credentials attached: traversal and query
        // injection shapes must not parse.
        for bad in [
            "oci://ghcr.io/../../admin",
            "oci://ghcr.io/foo/../bar",
            "oci://ghcr.io/foo//bar",
            "oci://ghcr.io/foo/bar:../../tags",
            "oci://ghcr.io/foo/bar:v1?x=1",
            "oci://ghcr.io/foo/bar@sha256:../../blobs",
            "oci://ghcr.io/foo/bar@sha256:abc123",
            "oci://user@ghcr.io/foo/bar",
            "oci://ghcr.io:badport/foo/bar",
        ] {
            assert!(parse_oci_ref(bad).is_err(), "{bad}");
        }
        // Query escaping is over UTF-8 bytes, not codepoints.
        assert_eq!(url_query_escape("a é/"), "a%20%C3%A9%2F");
        // Challenge params: case-insensitive names, and a quoted
        // value containing `realm="..."` must not spoof the field.
        assert_eq!(
            oci_challenge_field("Bearer Realm=\"https://auth.example.com\"", "realm").as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(
            oci_challenge_field(
                "Bearer error=\"x realm=\\\"https://evil.example.com\\\"\", realm=\"https://auth.example.com\"",
                "realm"
            )
            .as_deref(),
            Some("https://auth.example.com")
        );
    }

    #[test]
    fn issue48_comments_parens_and_keyword_dot() {
        // Comment containing a whole action must be stripped whole,
        // including its trim markers.
        assert_eq!(
            render("a  \n{{- /* note {{- if }} still comment */ -}}  \nb").unwrap(),
            "ab"
        );
        assert_eq!(render("a\n{{/* note {{- if }} */}}\nb").unwrap(), "a\n\nb");
        assert_eq!(render("a{{/* {{ .Values.d }} */}}b").unwrap(), "ab");
        assert_eq!(render("a {{- /* x */}}b").unwrap(), "ab");
        // Parenthesized pipeline head: stages after `)` must run.
        let out = render(r#"{{ (randAlphaNum 8)|b64enc|quote }}"#).unwrap();
        assert_eq!(out.len(), 14, "{out}"); // quoted 12-char b64 of 8 bytes
        assert!(out.starts_with('"') && out.ends_with('"'), "{out}");
        assert_eq!(
            render(r#"{{ (tpl .Values.missing .) | default "fallback" }}"#).unwrap(),
            "fallback"
        );
        assert_eq!(render(r#"{{ ("hi") | upper }}"#).unwrap(), "HI");
        // Parenthesized include piped to nindent (bitnami affinities:
        // matchLabels rendered null before this).
        assert_eq!(
            render_with_defines(
                r#"matchLabels: {{- (include "labels" (dict "context" .)) | nindent 2 }}"#,
                &[("labels", "app: web")],
            )
            .unwrap(),
            "matchLabels:\n  app: web"
        );
        // Keyword directly followed by a field: no space required.
        assert_eq!(
            render(r#"{{- with.Values.d }}{{ .a }}{{- end }}"#).unwrap(),
            "1"
        );
        assert_eq!(
            render(r#"{{- if.Values.d }}yes{{- else }}no{{- end }}"#).unwrap(),
            "yes"
        );
        assert_eq!(
            render(r#"{{- range.Values.items }}{{ .name }}{{- end }}"#).unwrap(),
            "ab"
        );
        assert_eq!(render(r#"{{ (dict "a" "x").a | upper }}"#).unwrap(), "X");
        assert_eq!(
            render(r#"{{- if.Values.missing }}a{{- else if.Values.d }}b{{- else }}c{{- end }}"#)
                .unwrap(),
            "b"
        );
        assert_eq!(
            render(r#"{{- block "greeting" . }}hello{{- end }}"#).unwrap(),
            "hello"
        );
    }

    #[test]
    fn issue72_range_print_condition_and_doc_separator() {
        // Single-variable range binds the value, not index/key.
        assert_eq!(
            render(r#"{{- range $v := .Values.items }}{{ $v.name }}{{ end }}"#).unwrap(),
            "ab"
        );
        assert_eq!(
            render(r#"{{- range $v := list "x" "y" }}{{ $v }}{{ end }}"#).unwrap(),
            "xy"
        );
        assert_eq!(
            render(r#"{{- range $v := dict "k1" "v1" "k2" "v2" }}{{ $v }}{{ end }}"#).unwrap(),
            "v1v2"
        );
        // Two-variable range still binds key then value.
        assert_eq!(
            render(r#"{{- range $i, $v := list "x" "y" }}{{ $i }}={{ $v }};{{ end }}"#).unwrap(),
            "0=x;1=y;"
        );
        // Piped print/println/cat/printf take the pipe as last arg.
        assert_eq!(
            render(r#"{{ "hello" | print | quote }}"#).unwrap(),
            "\"hello\""
        );
        assert_eq!(render(r#"{{ print "a" "b" }}"#).unwrap(), "ab");
        assert_eq!(render(r#"{{ "b" | print "a" }}"#).unwrap(), "ab");
        assert_eq!(render(r#"{{ "b" | cat "a" }}"#).unwrap(), "a b");
        assert_eq!(render(r#"{{ "x" | printf "%s-%s" "y" }}"#).unwrap(), "y-x");
        // ---# glued separator is split.
        assert_eq!(
            fix_doc_separators("---# Source: x\nkind: ConfigMap\n"),
            "---\n# Source: x\nkind: ConfigMap\n"
        );
        assert_eq!(fix_doc_separators("kind: Pod\n"), "kind: Pod\n");

        // Disabled subchart: comma condition with a nonexistent first
        // path, _helpers.tpl collision, deployment.yaml collision.
        let root = std::env::temp_dir().join(format!("kube-oxide-issue72-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, content: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "Chart.yaml",
            "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: sub\n    version: 1.0.0\n    condition: nonexistent.flag,sub.enabled\n",
        );
        write("values.yaml", "sub:\n  enabled: false\n");
        write(
            "templates/_helpers.tpl",
            "{{- define \"who\" -}}parent{{- end -}}",
        );
        write(
            "templates/deployment.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {{ include \"who\" . }}\n---\n{{- /* note */ -}}\n# Source: x\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm\n",
        );
        write(
            "charts/sub/Chart.yaml",
            "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
        );
        write("charts/sub/values.yaml", "enabled: true\n");
        write(
            "charts/sub/templates/_helpers.tpl",
            "{{- define \"who\" -}}sub{{- end -}}",
        );
        write(
            "charts/sub/templates/deployment.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: sub-deployment\n",
        );
        write(
            "charts/sub/templates/service.yaml",
            "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-service\n",
        );
        let chart = load_chart(&root).unwrap();
        assert!(dependency_disabled(
            &chart,
            "sub",
            &json!({"sub": {"enabled": false}})
        ));
        assert!(!dependency_disabled(
            &chart,
            "sub",
            &json!({"sub": {"enabled": true}})
        ));
        let rendered = render_chart(
            &chart,
            "rel",
            "ns",
            &json!({"sub": {"enabled": false}}),
            1,
            false,
        )
        .unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: parent"), "{all}");
        assert!(!all.contains("sub-deployment"), "{all}");
        assert!(!all.contains("sub-service"), "{all}");
        assert!(all.contains("---\n# Source: x"), "{all}");
        assert!(!all.contains("---#"), "{all}");
        // Enabled: subchart renders, parent file still wins bare path.
        let rendered = render_chart(
            &chart,
            "rel",
            "ns",
            &json!({"sub": {"enabled": true}}),
            1,
            false,
        )
        .unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: parent"), "{all}");
        assert!(all.contains("sub-deployment"), "{all}");
        assert!(all.contains("sub-service"), "{all}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn issue48_cert_generation() {
        let out = render(
            r#"{{- $ca := genCA "my-ca" 365 -}}
{{- $leaf := genSignedCert "web" (list "127.0.0.1") (list "web.local") 365 $ca -}}
{{- $self := genSelfSignedCert "solo" (list) (list "solo.local") 30 -}}
ca-cert:{{ $ca.Cert | trunc 27 }}
ca-key:{{ $ca.Key | trunc 31 }}
leaf-cert:{{ $leaf.Cert | trunc 27 }}
leaf-key:{{ $leaf.Key | trunc 31 }}
self-cert:{{ $self.Cert | trunc 27 }}
ecdsa:{{ genPrivateKey "ecdsa" | trunc 31 }}
ed25519:{{ genPrivateKey "ed25519" | trunc 31 }}"#,
        )
        .unwrap();
        assert!(out.contains("ca-cert:-----BEGIN CERTIFICATE-----"), "{out}");
        assert!(out.contains("ca-key:-----BEGIN PRIVATE KEY-----"), "{out}");
        assert!(
            out.contains("leaf-cert:-----BEGIN CERTIFICATE-----"),
            "{out}"
        );
        assert!(
            out.contains("leaf-key:-----BEGIN PRIVATE KEY-----"),
            "{out}"
        );
        assert!(
            out.contains("self-cert:-----BEGIN CERTIFICATE-----"),
            "{out}"
        );
        assert!(out.contains("ecdsa:-----BEGIN PRIVATE KEY-----"), "{out}");
        assert!(out.contains("ed25519:-----BEGIN PRIVATE KEY-----"), "{out}");
        // Ring cannot generate RSA/DSA keys: clear error, not a
        // silently wrong key type. (FIPS/aws-lc builds do RSA.)
        #[cfg(not(feature = "fips"))]
        assert!(render(r#"{{ genPrivateKey "rsa" }}"#).is_err());
        assert!(render(r#"{{ genPrivateKey "dsa" }}"#).is_err());
        assert!(render(r#"{{ genCA "ca" 0 }}"#).is_err());
        // buildCustomCert round-trips base64 PEM like sprig.
        assert_eq!(
            render(r#"{{- $c := buildCustomCert "Y2VydA==" "a2V5" -}}{{ $c.Cert }}/{{ $c.Key }}"#)
                .unwrap(),
            "cert/key"
        );
    }

    #[test]
    fn chart_metadata_annotations_for_bitnami_fips() {
        // common.fips.enabled: eq "true" .Chart.Annotations.fips.
        // Missing Annotations dropped OPENSSL_FIPS from bitnami
        // deployments.
        let chart = Chart {
            name: "scratchapp".into(),
            version: "1.2.3".into(),
            app_version: "4.5.6".into(),
            chart_yaml: "apiVersion: v2\nname: scratchapp\nversion: 1.2.3\n\
                         annotations:\n  fips: \"true\"\n  category: Database\n"
                .into(),
            templates: vec![(
                "templates/cm.yaml".into(),
                "{{ .Chart.Annotations.fips }} {{ .Chart.Annotations.category }} \
                 {{ .Chart.ApiVersion }} {{ .Chart.Name }}"
                    .into(),
            )],
            dir: PathBuf::from("/tmp/nonexistent-chart-issue48"),
            ..Default::default()
        };
        let rendered = render_chart(&chart, "rel", "ns", &json!({}), 1, false).unwrap();
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].1, "true Database v2 scratchapp");
    }

    #[test]
    fn variable_reassignment() {
        assert_eq!(
            render(r#"{{- $d := dict -}}{{- $d = set $d "b" 2 -}}{{$d.b}}"#).unwrap(),
            "2"
        );
    }

    #[test]
    fn adversarial_template_semantics() {
        // Go comparisons: numeric types compare across int/float,
        // eq takes any number of candidates, strings order.
        assert_eq!(render(r#"{{ eq 1 1.0 }}"#).unwrap(), "true");
        assert_eq!(render(r#"{{ ne 1 1.0 }}"#).unwrap(), "false");
        assert_eq!(render(r#"{{ eq "a" "b" "a" }}"#).unwrap(), "true");
        assert_eq!(
            render(r#"{{ gt "b" "a" }} {{ lt "a" "b" }}"#).unwrap(),
            "true true"
        );
        assert_eq!(
            render(r#"{{ ge 2.0 2 }} {{ le 2 2.0 }}"#).unwrap(),
            "true true"
        );
        // Sprig arithmetic casts operands (floats truncate, numeric
        // strings parse) and must not panic on overflow / div-zero.
        assert_eq!(render(r#"{{ add 1.5 2 }} {{ add "1" 2 }}"#).unwrap(), "3 3");
        assert!(render(r#"{{ add 9223372036854775807 1 }}"#).is_err());
        assert!(render(r#"{{ mul 9223372036854775807 2 }}"#).is_err());
        assert!(render(r#"{{ div 5 0 }}"#).is_err());
        assert!(render(r#"{{ mod 5 0 }}"#).is_err());
        // printf format specifiers charts actually use.
        assert_eq!(
            render(r#"{{ printf "%05d|%-8s|%.2f|%q|%t|%x|%%" 42 "hi" 3.14159 "a\"b" true 255 }}"#)
                .unwrap(),
            "00042|hi      |3.14|\"a\\\"b\"|true|ff|%"
        );
        assert_eq!(render(r#"{{ printf "%s-%d" "web" 3 }}"#).unwrap(), "web-3");
        // Block-scoped declarations do not leak; reassignment of an
        // outer variable inside a block still persists.
        assert_eq!(
            render(r#"{{- $x := 1 }}{{- if true }}{{- $x := 2 }}{{ end }}{{ $x }}"#).unwrap(),
            "1"
        );
        assert_eq!(
            render(r#"{{- $x := 1 }}{{- if true }}{{- $x = 2 }}{{ end }}{{ $x }}"#).unwrap(),
            "2"
        );
        // Range variables go out of scope at {{ end }}.
        assert!(render(r#"{{- range $v := list "a" }}{{ end }}{{ $v }}"#).is_err());
        assert!(render(r#"{{ $undefined }}"#).is_err());
        // Malformed templates error instead of rendering partial.
        assert!(render(r#"{{ if true }}unclosed"#).is_err());
        assert!(render(r#"{{ end }}"#).is_err());
        assert!(render(r#"{{ else }}"#).is_err());
        assert_eq!(
            render(
                r#"{{- $x := "outer" }}{{- range list 1 }}{{- $x := "inner" }}{{ end }}{{ $x }}"#
            )
            .unwrap(),
            "outer"
        );
        // break/continue inside an included template or tpl must
        // not truncate the caller (FLOW is per-template state).
        assert_eq!(
            render_with_defines(
                r#"{{- range list 1 2 }}{{ include "b" . }}{{ . }}{{ end }}"#,
                &[("b", "{{ break }}")],
            )
            .unwrap(),
            "12"
        );
        assert_eq!(
            render(r#"{{ tpl "{{ break }}" . }}after"#).unwrap(),
            "after"
        );
        // Recursive tpl and deeply nested blocks error, not abort
        // the process with a stack overflow.
        assert!(render(r#"{{ tpl .Values.self . }}"#).is_err());
        let nested = format!(
            "{}x{}",
            "{{ if true }}".repeat(2000),
            "{{ end }}".repeat(2000)
        );
        assert!(render(&nested).is_err());
        // Masterminds semver constraints used for kubeVersion.
        assert!(semver_satisfies("1.2.x", "1.2.9"));
        assert!(semver_satisfies(">=1.2,<1.5 || >=2.0", "2.1.0"));
        assert!(!semver_satisfies("^0.2.3", "0.3.0"));
        assert!(semver_satisfies("^0.2.3", "0.2.9"));
        assert!(semver_satisfies("!=1.2.3", "1.2.4"));
        assert!(semver_satisfies("1.2", "1.2.9"));
        assert!(!semver_satisfies("1.2", "1.3.0"));
    }

    #[test]
    fn packaged_tgz_subchart_renders() {
        // `helm dependency update` leaves charts/<sub>-<ver>.tgz;
        // it must render (and contribute defines) like a directory.
        let root = std::env::temp_dir().join(format!("kube-oxide-tgzsub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, content: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "Chart.yaml",
            "apiVersion: v2\nname: parent\nversion: 1.0.0\n",
        );
        write("values.yaml", "sub:\n  msg: packaged\n");
        write(
            "templates/cm.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ include \"sub.who\" . }}\n",
        );
        let mut tar_bytes = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            for (path, content) in [
                (
                    "sub/Chart.yaml",
                    "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
                ),
                ("sub/values.yaml", "msg: default\n"),
                (
                    "sub/templates/_helpers.tpl",
                    "{{- define \"sub.who\" -}}sub-helper{{- end -}}",
                ),
                (
                    "sub/templates/svc.yaml",
                    "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-svc-{{ .Values.msg }}\n",
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o644);
                tar.append_data(&mut header, path, content.as_bytes())
                    .unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        let tgz = root.join("charts/sub-1.0.0.tgz");
        std::fs::create_dir_all(tgz.parent().unwrap()).unwrap();
        std::fs::write(&tgz, &tar_bytes).unwrap();
        let chart = load_chart(&root).unwrap();
        let rendered = render_chart(&chart, "rel", "ns", &chart.values.clone(), 1, false).unwrap();
        let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("name: sub-helper"), "{all}");
        assert!(all.contains("name: sub-svc-packaged"), "{all}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
