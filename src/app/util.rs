// SPDX-License-Identifier: Apache-2.0
//! Display/parse helpers (split from app.rs, #87).

use super::*;
use crate::types as t;

/// Minimal JSONPath for views.yaml columns: `.a.b`, `.a[0].b`,
/// `.a['key']`.
pub fn jsonpath_cell(obj: &Value, expr: &str) -> String {
    let mut cur = obj;
    let mut rest = expr.trim().trim_start_matches('$');
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            // `\.` is an escaped dot inside a key (annotation
            // names like kubectl\.kubernetes\.io/...).
            let mut key = String::new();
            let mut chars = r.char_indices().peekable();
            let mut end = r.len();
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => match chars.next() {
                        Some((_, escaped)) => key.push(escaped),
                        None => key.push('\\'),
                    },
                    '.' | '[' => {
                        end = i;
                        break;
                    }
                    _ => key.push(c),
                }
            }
            if key.is_empty() {
                return String::new();
            }
            match cur.get(&key) {
                Some(v) => cur = v,
                None => return String::new(),
            }
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix('[') {
            // Quoted keys may contain ']': ['a]b'].
            let end = {
                let bytes = r.as_bytes();
                let mut quote: Option<u8> = None;
                let mut found = None;
                for (i, b) in bytes.iter().enumerate() {
                    match quote {
                        Some(q) if *b == q => quote = None,
                        Some(_) => {}
                        None if *b == b'\'' || *b == b'"' => quote = Some(*b),
                        None if *b == b']' => {
                            found = Some(i);
                            break;
                        }
                        None => {}
                    }
                }
                match found {
                    Some(end) => end,
                    None => return String::new(),
                }
            };
            let inner = r[..end].trim().trim_matches(|c| c == '\'' || c == '"');
            match inner.parse::<usize>() {
                Ok(i) => match cur.get(i) {
                    Some(v) => cur = v,
                    None => return String::new(),
                },
                Err(_) => match cur.get(inner) {
                    Some(v) => cur = v,
                    None => return String::new(),
                },
            }
            rest = &r[end + 1..];
        } else {
            return String::new();
        }
    }
    match cur {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Decode base64 `data:` values (secrets) for display.
pub fn decode_secret_data(obj: &Value) -> Value {
    let mut out = clean_for_display(obj);
    if let Some(data) = out.get_mut("data").and_then(Value::as_object_mut) {
        for (_, value) in data.iter_mut() {
            if let Some(encoded) = value.as_str()
                && let Some(decoded) = crate::util::base64_decode(encoded)
            {
                *value = Value::String(String::from_utf8_lossy_owned(decoded));
            }
        }
    }
    out
}

/// k9s shortcut name for a key event: "Shift-L", "Ctrl-X", or the char.
pub fn key_name(key: KeyEvent) -> String {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char(c) if ctrl && alt => {
            format!("Ctrl-Alt-{}", c.to_ascii_uppercase())
        }
        KeyCode::Char(c) if ctrl => format!("Ctrl-{}", c.to_ascii_uppercase()),
        KeyCode::Char(c) if alt => format!("Alt-{}", c.to_ascii_uppercase()),
        KeyCode::Char(c) if c.is_ascii_uppercase() => format!("Shift-{c}"),
        KeyCode::Char(c) => c.to_string(),
        _ => String::new(),
    }
}

/// Does a configured binding name match a pressed key name?
/// A bare uppercase letter (`quit: Q`) means Shift-Q, which
/// is how `key_name` reports the event.
pub fn key_binding_matches(binding: &str, pressed: &str) -> bool {
    let mut chars = binding.chars();
    if matches!((chars.next(), chars.next()), (Some(c), None) if c.is_ascii_uppercase()) {
        // `Q` is Shift-Q only, never plain q.
        return pressed.eq_ignore_ascii_case(&format!("Shift-{binding}"));
    }
    binding.eq_ignore_ascii_case(pressed)
}

/// `name` + `suffix` truncated to the 63-char DNS label limit
/// for generated Job names (cronjob trigger / job rerun).
pub fn suffixed_name(name: &str, suffix: &str) -> String {
    let max_base = 63usize.saturating_sub(suffix.len());
    let mut base: String = name.chars().take(max_base).collect();
    while base.ends_with(['-', '.']) {
        base.pop();
    }
    format!("{base}{suffix}")
}

pub fn object_key(obj: &Value) -> String {
    let uid = crate::resource::obj_meta_str(obj, "uid");
    if !uid.is_empty() {
        return uid.to_string();
    }
    format!("{}/{}", obj_namespace(obj), obj_name(obj))
}

pub(crate) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (
        crate::util::parse_quantity(a),
        crate::util::parse_quantity(b),
    ) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.cmp(b),
    }
}

/// Strip managedFields etc. for YAML display, like k9s does by default.
pub fn clean_for_display(obj: &Value) -> Value {
    let mut obj = obj.clone();
    if let Some(meta) = obj.get_mut("metadata").and_then(Value::as_object_mut) {
        meta.remove("managedFields");
    }
    obj
}

/// YAML display object honoring read-only secret redaction,
/// with the kind known from the current view:
/// list items omit `kind`, so an immutable ConfigMap must not
/// be redacted as a kind-less Secret (#104).
pub fn display_obj_kind(
    obj: &Value,
    readonly: bool,
    managed: bool,
    known_kind: Option<&str>,
) -> Value {
    let mut out = if managed {
        obj.clone()
    } else {
        clean_for_display(obj)
    };
    if readonly {
        crate::agent::redact_secrets_known(&mut out, known_kind);
    }
    out
}

pub fn help_lines() -> Vec<String> {
    [
        "k9s-oxide key bindings (k9s-compatible subset)",
        "",
        "  :              command mode (e.g. :po, :deploy, :ns, :ctx, :quit)",
        "  /              filter (regex over columns, -f fuzzy, label=value, -l k=v)",
        "  ?              this help",
        "  ctrl-c         quit",
        "  esc / [        back",
        "  j/k, arrows    move        g/G  top/bottom    pgup/pgdn  page",
        "  enter          drill in (namespace -> pods, workload -> pods, else YAML)",
        "  d              describe    y    YAML          e  edit ($EDITOR)",
        "  l              pod logs (follow)   p  previous logs",
        "  s              shell (pods) / scale (workloads)   a  attach",
        "  ctrl-d delete dialog (p propagation, f force)  ctrl-k kill pods (grace 0)",
        "  f              port-forward pod/service (local:remote), :pf lists",
        "  ctrl-r refresh   r restart workload/drain node (confirm)   c/u cordon/uncordon",
        "  K kill (force, confirm)   t trigger/rerun   s/u suspend cronjob (confirm)",
        "  Y copy name    ctrl-s screen dump   [ ] back/forward   - last view",
        "  1-9 favorite namespaces   filter: !inverse, -f fuzzy, -l k=v; shift-W wide cols",
        "  space mark rows   L label   M annotate   n copy namespace   ctrl-n pick namespace",
        "  i set image   B rollback deployment   :pulse :xray :rbac :helm",
        "  0              all namespaces (RBAC permitting)",
        "  shift-N/A/P/S/R sort NAME/AGE/NAMESPACE/STATUS/READY (repeat toggles)",
        "  shift-O        toggle selected sort column",
        "  ctrl-a         aliases     ctrl-e  toggle header   ctrl-g  toggle crumbs",
        "",
        "Commands: any resource or alias (po, svc, deploy, sts, ds, job, cj,",
        "cm, sec, ing, ns, no, pvc, pv, sa, crd, ...), full GVRs",
        "(apps/v1/deployments), CRDs by name, plus aliases, contexts, help,",
        "quit. `:po kube-system /web`, `:po -l app=web`, `:po @ctx`, `:ns prod`, `:dir path`.",
        "",
        "Views: :pulse :xray :rbac :helm :workloads :containers :pf",
        "Logs: s autoscroll, f fullscreen, ctrl-s save, c copy, C clear, 0-6 ranges, t/a/w",
        "b benchmark service   mouse: scroll/click, drag-select in text/logs",
        "ctrl-u clear input   * mark all   shift-up/down page",
        "ctrl-left/right cycle contexts   double-click row = enter",
        "Text: / search, n/N next/prev, m managedFields, x decode secret",
    ]
    .iter()
    .map(|l| l.to_string())
    .collect()
}

/// Popeye-style lint checks over a set of objects. Returns issue lines.
pub fn sanitize(def: &ResourceDef, objects: &[Value]) -> Vec<Vec<String>> {
    let mut issues = Vec::new();
    let mut push = |obj: &Value, level: &str, issue: &str| {
        issues.push(vec![
            level.to_string(),
            crate::resource::obj_namespace(obj).to_string(),
            crate::resource::obj_name(obj).to_string(),
            issue.to_string(),
        ]);
    };
    for obj in objects {
        match def.gvr.resource.as_str() {
            "pods" => {
                let pod = t::Pod::parse(obj);
                if let Some(containers) = &pod.spec.containers {
                    for container in containers {
                        let name = container.name.unwrap_or("");
                        let image = container.image.unwrap_or("");
                        if !crate::agent::image_pinned(image) {
                            push(
                                obj,
                                "WARN",
                                &format!("container {name} uses unpinned image {image}"),
                            );
                        }
                        if container
                            .resources
                            .as_ref()
                            .is_none_or(|r| r.limits.is_none())
                        {
                            push(
                                obj,
                                "WARN",
                                &format!("container {name} has no resource limits"),
                            );
                        }
                        if container
                            .resources
                            .as_ref()
                            .is_none_or(|r| r.requests.is_none())
                        {
                            push(
                                obj,
                                "INFO",
                                &format!("container {name} has no resource requests"),
                            );
                        }
                        if container.liveness_probe.is_none() {
                            push(
                                obj,
                                "INFO",
                                &format!("container {name} has no liveness probe"),
                            );
                        }
                        if container.readiness_probe.is_none() {
                            push(
                                obj,
                                "INFO",
                                &format!("container {name} has no readiness probe"),
                            );
                        }
                        if container
                            .security_context
                            .as_ref()
                            .and_then(|sc| sc.run_as_user)
                            .flatten()
                            == Some(0)
                        {
                            push(obj, "WARN", &format!("container {name} runs as root"));
                        }
                    }
                }
                let restarts: u64 = pod
                    .status
                    .container_statuses
                    .iter()
                    .filter_map(|s| s.restart_count)
                    .sum();
                if restarts > 5 {
                    push(obj, "WARN", &format!("high restart count ({restarts})"));
                }
            }
            "services" => {
                let svc = t::Service::parse(obj);
                if svc.spec.selector.is_none() && svc.spec.type_ != Some("ExternalName") {
                    push(obj, "WARN", "service has no selector");
                }
            }
            "deployments" | "statefulsets" => {
                let spec = if def.gvr.resource == "deployments" {
                    t::Deployment::parse(obj).spec
                } else {
                    t::StatefulSet::parse(obj).spec
                };
                if spec.replicas == Some(1) {
                    push(obj, "INFO", "single replica (no HA)");
                }
                let first_limits_absent = spec
                    .template
                    .as_ref()
                    .and_then(|t| t.spec.containers.as_ref())
                    .and_then(|cs| cs.first())
                    .is_none_or(|c| c.resources.as_ref().is_none_or(|r| r.limits.is_none()));
                if first_limits_absent {
                    push(obj, "WARN", "pod template has no resource limits");
                }
            }
            "namespaces" if t::Namespace::parse(obj).status.phase == Some("Terminating") => {
                push(obj, "WARN", "namespace stuck terminating");
            }
            _ => {}
        }
    }
    issues
}

/// Parse "Shift-L", "Ctrl-X", or a single char into a key event.
pub fn parse_key_name(name: &str) -> Option<KeyEvent> {
    use crossterm::event::{KeyEventKind, KeyEventState};
    // Prefixes are case-insensitive (`ctrl-x` in config), and the
    // remainder must be exactly one char: `Ctrl-Delete` must not
    // silently truncate to Ctrl-D (delete).
    let lower = name.to_ascii_lowercase();
    let single = |rest: &str| -> Option<char> {
        let mut chars = rest.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Some(c),
            _ => None,
        }
    };
    let (code, modifiers) = if let Some(rest) = lower.strip_prefix("ctrl-") {
        (
            KeyCode::Char(single(rest)?.to_ascii_lowercase()),
            KeyModifiers::CONTROL,
        )
    } else if let Some(rest) = lower.strip_prefix("shift-") {
        (
            KeyCode::Char(single(rest)?.to_ascii_uppercase()),
            KeyModifiers::SHIFT,
        )
    } else if let Some(rest) = lower.strip_prefix("alt-") {
        (
            KeyCode::Char(single(rest)?.to_ascii_lowercase()),
            KeyModifiers::ALT,
        )
    } else if name.chars().count() == 1 {
        (KeyCode::Char(name.chars().next()?), KeyModifiers::NONE)
    } else {
        return None;
    };
    Some(KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jsonpath_and_natural_sort() {
        let obj = json!({"spec": {"containers": [{"name": "web"}]}, "metadata": {"labels": {"app": "x"}}});
        assert_eq!(jsonpath_cell(&obj, ".spec.containers[0].name"), "web");
        assert_eq!(jsonpath_cell(&obj, ".metadata.labels['app']"), "x");
        assert_eq!(jsonpath_cell(&obj, ".missing.deep"), "");
        assert_eq!(natural_cmp("2", "10"), std::cmp::Ordering::Less); // quantity-aware
        assert_eq!(natural_cmp("500m", "1"), std::cmp::Ordering::Less);
        assert_eq!(suffixed_name("web", "-abc"), "web-abc");
    }
}
