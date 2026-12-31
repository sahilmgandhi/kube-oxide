use super::*;

pub(crate) fn list_value(objects: &[Value]) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "List",
        "items": objects,
        "metadata": {"resourceVersion": ""},
    })
}

/// Borrowing `v1 List` for json/yaml output (#137): serializing
/// this streams the items instead of deep-cloning them into a
/// second `Value::Array` plus a contiguous pretty string,
/// which cost ~38% extra peak RSS on 10k-pod `-o json`.
/// Key order matches the old `list_value` BTree order.
pub(crate) struct ListRef<'a, T>(&'a [T]);

impl<T: serde::Serialize> serde::Serialize for ListRef<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("apiVersion", "v1")?;
        map.serialize_entry("items", self.0)?;
        map.serialize_entry("kind", "List")?;
        map.serialize_entry(
            "metadata",
            &serde_json::Map::from_iter([(
                "resourceVersion".to_string(),
                Value::String(String::new()),
            )]),
        )?;
        map.end()
    }
}

/// One object as kubectl's printer emits it, borrowed: fills
/// kind/apiVersion from the mapping when list items omit them
/// (#120) and strips managedFields unless shown, without
/// cloning the object (#137).
pub(crate) struct FilledItem<'a> {
    obj: &'a Value,
    kind: &'a str,
    api_version: std::borrow::Cow<'a, str>,
    strip_managed: bool,
}

impl<'a> FilledItem<'a> {
    pub(crate) fn new(def: &'a ResourceDef, obj: &'a Value, strip_managed: bool) -> Self {
        Self {
            obj,
            kind: &def.kind,
            api_version: if def.gvr.group.is_empty() {
                std::borrow::Cow::Borrowed(&def.gvr.version)
            } else {
                std::borrow::Cow::Owned(format!("{}/{}", def.gvr.group, def.gvr.version))
            },
            strip_managed,
        }
    }
}

/// metadata map minus managedFields, borrowed.
struct StrippedMetadata<'a>(&'a serde_json::Map<String, Value>);

impl serde::Serialize for StrippedMetadata<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let len = self.0.len() - usize::from(self.0.contains_key("managedFields"));
        let mut map = serializer.serialize_map(Some(len))?;
        for (key, value) in self.0 {
            if key != "managedFields" {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

impl serde::Serialize for FilledItem<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let Some(obj) = self.obj.as_object() else {
            return self.obj.serialize(serializer);
        };
        let fill_api = !obj.contains_key("apiVersion");
        let fill_kind = !obj.contains_key("kind");
        let mut map = serializer.serialize_map(Some(
            obj.len() + usize::from(fill_api) + usize::from(fill_kind),
        ))?;
        // Value maps are BTree-ordered; insert the filled keys
        // at their sorted positions so output is byte-identical
        // to the old clone-and-fill path.
        let mut pending: Vec<(&str, &str)> = Vec::new();
        if fill_api {
            pending.push(("apiVersion", &self.api_version));
        }
        if fill_kind {
            pending.push(("kind", self.kind));
        }
        for (key, value) in obj {
            while pending.first().is_some_and(|(k, _)| *k < key.as_str()) {
                let (k, v) = pending.remove(0);
                map.serialize_entry(k, v)?;
            }
            if key == "metadata"
                && self.strip_managed
                && let Some(meta) = value.as_object()
            {
                map.serialize_entry(key, &StrippedMetadata(meta))?;
                continue;
            }
            map.serialize_entry(key, value)?;
        }
        for (k, v) in pending {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// Stream `-o json` for `items` (single object or v1 List)
/// straight to `writer`: no deep clone, no whole-output string
/// (#137). Caller handles color (which needs the string).
pub(crate) fn write_json_items<W: std::io::Write>(
    writer: W,
    items: &[FilledItem],
    single: bool,
) -> Result<()> {
    let mut writer = std::io::BufWriter::new(writer);
    if single && items.len() == 1 {
        serde_json::to_writer_pretty(&mut writer, &items[0])?;
    } else {
        serde_json::to_writer_pretty(&mut writer, &ListRef(items))?;
    }
    use std::io::Write as _;
    writeln!(writer)?;
    writer.flush()?;
    Ok(())
}

/// `-o json` as a string (color path), still clone-free.
pub(crate) fn json_items_string(items: &[FilledItem], single: bool) -> Result<String> {
    Ok(if single && items.len() == 1 {
        serde_json::to_string_pretty(&items[0])?
    } else {
        serde_json::to_string_pretty(&ListRef(items))?
    })
}

/// `-o yaml` as a string, clone-free (the YAML serializer
/// itself allocates the document).
pub(crate) fn yaml_items_string(items: &[FilledItem], single: bool) -> Result<String> {
    Ok(if single && items.len() == 1 {
        crate::yaml::to_string(&items[0])?
    } else {
        crate::yaml::to_string(&ListRef(items))?
    })
}

/// `-o json|yaml` over borrowed items: stream JSON to stdout
/// unless colorizing (which needs the string) (#137).
pub(crate) fn print_json_yaml_items(
    output: &str,
    items: &[FilledItem],
    single: bool,
) -> Result<()> {
    match output {
        "json" if color_enabled() => {
            println!(
                "{}",
                colorize_json(&json_items_string(items, single)?, true)
            );
        }
        "json" => {
            let stdout = std::io::stdout();
            write_json_items(stdout.lock(), items, single)?;
        }
        "yaml" => {
            print!(
                "{}",
                colorize_yaml(&yaml_items_string(items, single)?, color_enabled())
            );
        }
        "kyaml" => {
            let text = if single && items.len() == 1 {
                crate::yaml::to_kyaml(&items[0])?
            } else {
                crate::yaml::to_kyaml(&ListRef(items))?
            };
            print!("{}", colorize_yaml(&text, color_enabled()));
        }
        _ => unreachable!("json/yaml only"),
    }
    Ok(())
}

/// `kind/name` lines for mixed kinds (`-o name`): each object's
/// own kind, never the first type's.
/// `deployment.apps` / `clusterrole.rbac.authorization.k8s.io` /
/// core `pod`: kubectl `-o name` qualifies non-core kinds with
/// their API group (#120).
pub(crate) fn qualified_kind(def: &ResourceDef) -> String {
    if def.gvr.group.is_empty() {
        def.kind.to_lowercase()
    } else {
        format!("{}.{}", def.kind.to_lowercase(), def.gvr.group)
    }
}

pub(crate) fn mixed_name_lines(items: &[(ResourceDef, Value)]) -> Vec<String> {
    items
        .iter()
        .map(|(def, obj)| {
            format!(
                "{}/{}",
                crate::ui::clean_text(&qualified_kind(def)),
                crate::ui::clean_text(obj_name(obj))
            )
        })
        .collect()
}

/// Print objects of possibly several kinds (get/delete -f,
/// delete by selector across types). Table/wide output groups by
/// kind in first-appearance order; every other format is one
/// document/stream over all objects.
pub(crate) fn print_objects_mixed(
    opts: &GlobalOpts,
    items: &[(ResourceDef, Value)],
    single: bool,
) -> Result<()> {
    if items.is_empty() {
        // Keep print_objects' empty semantics (empty List for
        // json/yaml, "No resources found" for tables, nothing
        // for a named --ignore-not-found miss).
        let def = ResourceDef {
            gvr: Gvr::new("", "v1", "pods"),
            kind: "Pod".into(),
            namespaced: true,
            aliases: &[],
        };
        return print_objects(opts, &def, &[], single);
    }
    // json/yaml borrow the objects (kind/apiVersion filled,
    // managedFields stripped, no deep clone, #137); other
    // formats below still materialize filled objects.
    if let Some(output @ ("json" | "yaml" | "kyaml")) = opts.output.as_deref() {
        let filled: Vec<FilledItem> = items
            .iter()
            .map(|(def, obj)| FilledItem::new(def, obj, !opts.show_managed_fields))
            .collect();
        return print_json_yaml_items(output, &filled, single);
    }
    let objects: Vec<Value> = items
        .iter()
        .map(|(def, obj)| {
            let mut obj = obj.clone();
            if obj.get("kind").is_none() {
                obj["kind"] = Value::String(def.kind.clone());
            }
            if obj.get("apiVersion").is_none() {
                obj["apiVersion"] = Value::String(if def.gvr.group.is_empty() {
                    def.gvr.version.clone()
                } else {
                    format!("{}/{}", def.gvr.group, def.gvr.version)
                });
            }
            obj
        })
        .collect();
    match opts.output.as_deref() {
        Some("name") => {
            for line in mixed_name_lines(items) {
                println!("{line}");
            }
            Ok(())
        }
        None | Some("wide") => {
            // Group by GVR+kind, first-appearance order.
            let mut groups: Vec<(ResourceDef, Vec<Value>)> = Vec::new();
            for (def, obj) in items {
                if let Some((_, group)) = groups
                    .iter_mut()
                    .find(|(d, _)| d.gvr == def.gvr && d.kind == def.kind)
                {
                    group.push(obj.clone());
                } else {
                    groups.push((def.clone(), vec![obj.clone()]));
                }
            }
            let multiple = groups.len() > 1;
            for (i, (def, group)) in groups.iter().enumerate() {
                if i > 0 {
                    println!();
                }
                let mut group = group.clone();
                sort_objects(opts, &mut group);
                if multiple && opts.output.is_none() {
                    // kubectl prefixes NAME with kind/ for
                    // several types in one invocation.
                    for obj in &mut group {
                        if let Some(name) = obj
                            .pointer_mut("/metadata/name")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                        {
                            obj["metadata"]["name"] =
                                Value::String(format!("{}/{name}", qualified_kind(def)));
                        }
                    }
                }
                print_objects(opts, def, &group, false)?;
            }
            Ok(())
        }
        // jsonpath/go-template/custom-columns operate on the
        // objects themselves; the def only feeds name/table.
        _ => print_objects(opts, &items[0].0, &objects, single),
    }
}

/// Client-rendered kubectl table columns. The server Table
/// is preferred when available; this fallback must match
/// upstream, notably CRDs: `NAME CREATED AT` (the shared
/// k9s columns keep GROUP/VERSIONS/SCOPE/AGE).
pub(crate) fn kubectl_table_columns(def: &ResourceDef, all_ns: bool) -> Vec<String> {
    if def.gvr.resource == "customresourcedefinitions" {
        return vec!["NAME".into(), "CREATED AT".into()];
    }
    columns_for(def, all_ns)
        .iter()
        .filter(|c| **c != "CPU" && **c != "MEM")
        .map(|c| c.to_string())
        .collect()
}

pub(crate) fn print_objects(
    opts: &GlobalOpts,
    def: &ResourceDef,
    objects: &[Value],
    single: bool,
) -> Result<()> {
    // Named get of a missing object with --ignore-not-found prints
    // nothing in any format, not even an empty List (#81).
    if single && objects.is_empty() && opts.ignore_not_found {
        return Ok(());
    }
    let output = opts.output.as_deref().unwrap_or("");
    // json/yaml borrow: kind/apiVersion filled and
    // managedFields stripped during serialization, JSON
    // streamed to stdout — no deep clone of every object
    // (#137, 10k-pod RSS).
    if matches!(output, "json" | "yaml" | "kyaml") {
        let filled: Vec<FilledItem> = objects
            .iter()
            .map(|obj| FilledItem::new(def, obj, !opts.show_managed_fields))
            .collect();
        return print_json_yaml_items(output, &filled, single);
    }
    // Server list items omit kind/apiVersion; kubectl fills them
    // from the mapping so `-o yaml | apply -f -` round-trips (#120).
    let filled: Vec<Value>;
    let objects: &[Value] = if objects
        .iter()
        .any(|o| o.get("kind").is_none() || o.get("apiVersion").is_none())
    {
        filled = objects
            .iter()
            .map(|obj| {
                let mut obj = obj.clone();
                if obj.get("kind").is_none() {
                    obj["kind"] = Value::String(def.kind.clone());
                }
                if obj.get("apiVersion").is_none() {
                    obj["apiVersion"] = Value::String(if def.gvr.group.is_empty() {
                        def.gvr.version.clone()
                    } else {
                        format!("{}/{}", def.gvr.group, def.gvr.version)
                    });
                }
                obj
            })
            .collect();
        &filled
    } else {
        objects
    };
    if print_objects_a(opts, def, objects, single, output)? {
        return Ok(());
    }
    if print_objects_b(opts, def, objects, single, output)? {
        return Ok(());
    }
    if print_objects_c(opts, def, objects, single, output)? {
        return Ok(());
    }
    bail!("error: output format \"{output}\" not recognized")
}

fn print_objects_a(
    _opts: &GlobalOpts,
    def: &ResourceDef,
    objects: &[Value],
    _single: bool,
    output: &str,
) -> Result<bool> {
    match output {
        // json/yaml handled borrowing in print_objects (#137).
        "name" => {
            for obj in objects {
                // Kind, not plural-minus-s: ingresses -> ingress,
                // not "ingresse".
                println!(
                    "{}/{}",
                    crate::ui::clean_text(&qualified_kind(def)),
                    crate::ui::clean_text(obj_name(obj))
                );
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn print_objects_b(
    opts: &GlobalOpts,
    def: &ResourceDef,
    objects: &[Value],
    single: bool,
    output: &str,
) -> Result<bool> {
    match output {
        "wide" | "" => {
            let all_ns = opts.all_namespaces && def.namespaced;
            let mut cols: Vec<String> = kubectl_table_columns(def, all_ns);
            if output == "wide" {
                match def.gvr.resource.as_str() {
                    "pods" => cols.extend([
                        "IP".into(),
                        "NODE".into(),
                        "NOMINATED NODE".into(),
                        "READINESS GATES".into(),
                    ]),
                    "nodes" => cols.extend([
                        "INTERNAL-IP".into(),
                        "EXTERNAL-IP".into(),
                        "OS-IMAGE".into(),
                        "KERNEL-VERSION".into(),
                        "CONTAINER-RUNTIME".into(),
                    ]),
                    "services" => cols.push("SELECTOR".into()),
                    _ => {}
                }
            }
            if opts.show_labels {
                cols.push("LABELS".into());
            }
            let now = now_unix();
            let full_cols = columns_for(def, all_ns);
            // --show-kind prefixes NAME with kind.group/ (#122).
            let show_kind = opts.has("--show-kind");
            let mut rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    let full = row_for(def, obj, all_ns, now);
                    let row: Vec<String> = cols
                        .iter()
                        .map(|col| print_objects_cell(col, obj, &full, &full_cols[..]))
                        .collect();
                    row
                })
                .collect();
            if show_kind && let Some(idx) = cols.iter().position(|c| c == "NAME") {
                for row in &mut rows {
                    if let Some(cell) = row.get_mut(idx) {
                        *cell = format!("{}/{cell}", qualified_kind(def));
                    }
                }
            }
            print_objects_pod_rows(def, objects, &cols, &mut rows, now);
            if objects.is_empty() && !opts.no_headers {
                let ns_msg = if opts.all_namespaces {
                    "No resources found".to_string()
                } else {
                    format!(
                        "No resources found in {} namespace.",
                        opts.namespace.as_deref().unwrap_or("default")
                    )
                };
                eprintln!("{}", crate::ui::clean_text(&ns_msg));
                return Ok(true);
            }
            print_table(&cols, &rows, opts.no_headers);
        }
        other if other.starts_with("jsonpath=") || other.starts_with("jsonpath-file=") => {
            let expr = if let Some(path) = other.strip_prefix("jsonpath-file=") {
                std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading jsonpath file {path}: {e}"))?
            } else {
                other["jsonpath=".len()..].to_string()
            };
            let expr = expr.trim();
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            let parts = jsonpath(expr, &value);
            // Range output already carries its own separators
            // ({" "} / {"\n"}); joining with a space doubles them.
            if expr.contains("{range") || parts.iter().any(|p| p.contains('\n')) {
                print!("{}", crate::ui::clean_for_terminal(&parts.join("")));
            } else {
                print!("{}", crate::ui::clean_for_terminal(&parts.join(" ")));
            }
        }
        other
            if other.starts_with("jsonpath-as-json=")
                || other.starts_with("jsonpath-as-json-file=") =>
        {
            let expr = if let Some(path) = other.strip_prefix("jsonpath-as-json-file=") {
                std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading jsonpath file {path}: {e}"))?
            } else {
                other["jsonpath-as-json=".len()..].to_string()
            };
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            println!("{}", json!(jsonpath_values(expr.trim(), &value)));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn print_objects_c(
    opts: &GlobalOpts,
    _def: &ResourceDef,
    objects: &[Value],
    single: bool,
    output: &str,
) -> Result<bool> {
    match output {
        other if other.starts_with("go-template=") || other.starts_with("go-template-file=") => {
            let template = match other.strip_prefix("go-template-file=") {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| anyhow::anyhow!("error: reading go-template file {path}: {e}"))?,
                None => other["go-template=".len()..].to_string(),
            };
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            print!(
                "{}",
                crate::ui::clean_for_terminal(&go_template(&template, &value)?)
            );
        }
        other
            if other.starts_with("custom-columns=")
                || other.starts_with("custom-columns-file=") =>
        {
            let mut headers = Vec::new();
            let mut paths = Vec::new();
            if let Some(path) = other.strip_prefix("custom-columns-file=") {
                // kubectl file form: a header line, then a line
                // of jsonpath column definitions.
                let text = std::fs::read_to_string(path).map_err(|e| {
                    anyhow::anyhow!("error: reading custom-columns file {path}: {e}")
                })?;
                let mut lines = text.lines().filter(|l| !l.trim().is_empty());
                headers = lines
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .map(String::from)
                    .collect();
                paths = lines
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .map(String::from)
                    .collect();
                if headers.is_empty() || headers.len() != paths.len() {
                    bail!(
                        "error: custom-columns file {path} must have a header line and a matching column-definition line"
                    );
                }
            } else {
                let spec = &other["custom-columns=".len()..];
                for pair in spec.split(',') {
                    if let Some((name, path)) = pair.split_once(':') {
                        headers.push(name.to_string());
                        paths.push(path.to_string());
                    }
                }
            }
            let rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    paths
                        .iter()
                        .map(|p| {
                            let vals = jsonpath(&format!("{{{p}}}"), obj);
                            if vals.is_empty() {
                                "<none>".into()
                            } else {
                                vals.join(",")
                            }
                        })
                        .collect()
                })
                .collect();
            print_table(&headers, &rows, opts.no_headers);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn print_objects_cell(col: &str, obj: &Value, full: &[String], full_cols: &[&str]) -> String {
    // Direct JSON lookups: this runs per cell, and parsing
    // Pod+Node+Service projections here deserialized the
    // whole object three times per cell (custom-columns /
    // wide output on 10k objects).
    let str_at = |path: &[&str]| -> Option<&str> {
        let mut cur = obj;
        for seg in path {
            cur = cur.get(seg)?;
        }
        cur.as_str()
    };
    let addr = |want: &str| -> Option<&str> {
        obj.pointer("/status/addresses")?
            .as_array()?
            .iter()
            .find(|a| a.get("type").and_then(Value::as_str) == Some(want))
            .and_then(|a| a.get("address"))
            .and_then(Value::as_str)
    };
    match col {
        "IP" => str_at(&["status", "podIP"]).unwrap_or("<none>").to_string(),
        "NODE" => str_at(&["spec", "nodeName"])
            .unwrap_or("<none>")
            .to_string(),
        "INTERNAL-IP" => addr("InternalIP").unwrap_or("<none>").to_string(),
        "EXTERNAL-IP" => addr("ExternalIP").unwrap_or("<none>").to_string(),
        "KERNEL-VERSION" => str_at(&["status", "nodeInfo", "kernelVersion"])
            .unwrap_or("<unknown>")
            .to_string(),
        "CONTAINER-RUNTIME" => str_at(&["status", "nodeInfo", "containerRuntimeVersion"])
            .unwrap_or("<unknown>")
            .to_string(),
        "OS-IMAGE" => str_at(&["status", "nodeInfo", "osImage"])
            .unwrap_or("<unknown>")
            .to_string(),
        "SELECTOR" => match obj.pointer("/spec/selector").and_then(Value::as_object) {
            Some(map) => map
                .iter()
                .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join(","),
            None => "<none>".into(),
        },
        "CREATED AT" => str_at(&["metadata", "creationTimestamp"])
            .unwrap_or("<unknown>")
            .to_string(),
        "NOMINATED NODE" => str_at(&["status", "nominatedNodeName"])
            .unwrap_or("<none>")
            .to_string(),
        "READINESS GATES" => "<none>".into(),
        "LABELS" => labels_string(obj),
        _ => full_cols
            .iter()
            .position(|c| *c == col)
            .and_then(|idx| full.get(idx).cloned())
            .unwrap_or_default(),
    }
}

fn print_objects_pod_rows(
    def: &ResourceDef,
    objects: &[Value],
    cols: &[String],
    rows: &mut [Vec<String>],
    now: i64,
) {
    if def.gvr.resource == "pods" {
        // kubectl counts native sidecars in READY, shows
        // Completed (not Succeeded) and restart age.
        for (obj, row) in objects.iter().zip(rows.iter_mut()) {
            let pod = crate::types::Pod::parse(obj);
            let sidecars: Vec<&str> = pod
                .spec
                .init_containers
                .iter()
                .flatten()
                .filter(|c| c.restart_policy == Some("Always"))
                .filter_map(|c| c.name)
                .collect();
            let total = pod.spec.containers.as_ref().map_or(0, |c| c.len()) + sidecars.len();
            let ready_in = |statuses: &[crate::types::ContainerStatus<'_>],
                            only: Option<&Vec<&str>>|
             -> usize {
                statuses
                    .iter()
                    .filter(|s| {
                        only.map(|names| s.name.map(|n| names.contains(&n)).unwrap_or(false))
                            .unwrap_or(true)
                            && s.ready
                    })
                    .count()
            };
            let ready = ready_in(&pod.status.container_statuses, None)
                + ready_in(&pod.status.init_container_statuses, Some(&sidecars));
            let mut restarts: i64 = 0;
            let mut last_restart: Option<i64> = None;
            for statuses in [
                &pod.status.container_statuses,
                &pod.status.init_container_statuses,
            ] {
                for s in statuses {
                    restarts += s.restart_count.unwrap_or(0) as i64;
                    if let Some(ts) = s
                        .last_state
                        .terminated
                        .as_ref()
                        .and_then(|t| t.finished_at)
                        .and_then(crate::resource::parse_rfc3339_unix)
                    {
                        last_restart = Some(last_restart.map_or(ts, |p| p.max(ts)));
                    }
                }
            }
            for (col, cell) in cols.iter().zip(row.iter_mut()) {
                match col.as_str() {
                    "READY" => *cell = format!("{ready}/{total}"),
                    "STATUS" if cell == "Succeeded" => *cell = "Completed".into(),
                    "RESTARTS" => {
                        *cell = match (restarts, last_restart) {
                            (r, Some(ts)) if r > 0 => {
                                format!("{r} ({} ago)", crate::resource::format_age(now - ts))
                            }
                            (r, _) => r.to_string(),
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
