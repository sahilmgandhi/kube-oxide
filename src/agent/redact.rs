use super::*;

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Strip noise agents don't need (managedFields is huge) and redact
/// Secret data/stringData values unless opted in: an agent with read
/// access to the cluster should not silently exfiltrate credentials.
#[cfg(test)]
pub(crate) fn clean_with(obj: &mut Value, show_secrets: bool, force_secret: bool) {
    clean_inner(obj, show_secrets, force_secret, false, true);
}

/// `clean_with` when the caller knows the object's kind from the
/// request (list endpoints omit `kind`/`apiVersion` on items, so
/// an immutable ConfigMap looks exactly like a kind-less Secret
/// to the shape heuristic, #104).
pub(crate) fn clean_with_known(obj: &mut Value, show_secrets: bool, known_kind: Option<&str>) {
    // Dynamic GVRs carry the plural resource name as kind
    // ("/v1/secrets"); that must not read as known-non-secret.
    let known_secret = known_kind
        .is_some_and(|k| k.eq_ignore_ascii_case("secret") || k.eq_ignore_ascii_case("secrets"));
    clean_inner(
        obj,
        show_secrets,
        known_secret,
        known_kind.is_some() && !known_secret,
        true,
    );
}

/// Redact Secret values in place, keeping managedFields (TUI
/// read-only YAML view: the operator may inspect structure, but
/// `y`/`m`/copy must not bypass the secret-decode gate).
#[cfg(test)]
pub(crate) fn redact_secrets(obj: &mut Value) {
    clean_inner(obj, false, false, false, false);
}

/// `redact_secrets` with the kind known from the current view
/// (list items omit `kind`, #104).
pub(crate) fn redact_secrets_known(obj: &mut Value, known_kind: Option<&str>) {
    let known_secret = known_kind
        .is_some_and(|k| k.eq_ignore_ascii_case("secret") || k.eq_ignore_ascii_case("secrets"));
    clean_inner(
        obj,
        false,
        known_secret,
        known_kind.is_some() && !known_secret,
        false,
    );
}

pub(crate) fn redacted_placeholder(value: &Value) -> Value {
    let len = value.as_str().map(|s| s.len()).unwrap_or(0);
    json!(format!("<redacted {len} bytes>"))
}

/// True when a parsed JSON value contains a Secret manifest (or a
/// bare `stringData` map, which only Secrets carry) anywhere inside.
pub(crate) fn contains_secret_manifest(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(contains_secret_manifest),
        Value::Object(map) => {
            let kind_secret = crate::types::KubeObject::parse(value)
                .kind
                // Block scalars (`kind: >`) keep a trailing
                // newline on the parsed value.
                .is_some_and(|k| k.trim().eq_ignore_ascii_case("secret"));
            if (kind_secret && (map.contains_key("data") || map.contains_key("stringData")))
                || map.contains_key("stringData")
                // Kind dropped but a Secret-only `type:` remains.
                || secret_type(value)
            {
                return true;
            }
            map.values().any(contains_secret_manifest)
        }
        _ => false,
    }
}

/// Case-insensitive substring search without allocating a
/// lowercased copy of a potentially large string field.
pub(crate) fn contains_ascii_ci(text: &str, needle: &str) -> bool {
    let (text, needle) = (text.as_bytes(), needle.as_bytes());
    !needle.is_empty()
        && text.len() >= needle.len()
        && text
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// If `line` is a YAML mapping entry for `key` (quoted or not,
/// block or flow style: `kind: Secret`, `"kind" : 'Secret'`,
/// `- {kind: Secret, ...}`), return its raw value text.
pub(crate) fn yaml_entry_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    // Iterative over flow segments (`{a: 1,kind: Secret,...}`):
    // recursing per separator let a long comma-filled string
    // field overflow the stack during redaction. Compact JSON
    // separates on `,` with no following space (#135).
    let mut segment = line.trim();
    let quoted = [format!("\"{key}\""), format!("'{key}'")];
    loop {
        // A segment may carry a text prefix before the flow
        // mapping opens (`error: {kind:Secret,...}`): also try
        // what follows the first `{`/`[`. Search only a bounded
        // prefix window: scanning the whole remainder per flow
        // segment is quadratic on a long comma-filled field.
        let mut end = segment.len().min(256);
        while !segment.is_char_boundary(end) {
            end -= 1;
        }
        let window = &segment[..end];
        let opened = window
            .find(['{', '['])
            .map(|idx| &segment[idx + 1..])
            .unwrap_or("");
        for start in [segment, opened] {
            let start = start.trim_start_matches(['-', '{', '[', ' ', '\t']);
            for candidate in [key, &quoted[0], &quoted[1]] {
                if let Some(after) = start
                    .get(..candidate.len())
                    .filter(|prefix| prefix.eq_ignore_ascii_case(candidate))
                    .map(|_| &start[candidate.len()..])
                {
                    let after = after.trim_start_matches([' ', '\t']);
                    if let Some(value) = after.strip_prefix(':') {
                        // Flow value ends at the next separator.
                        let value = value.split([',', '}', ']']).next().unwrap_or("");
                        return Some(value.trim());
                    }
                }
            }
        }
        segment = &segment[segment.find(',')? + 1..];
    }
}

/// A string field embedding a whole Secret manifest (a ConfigMap
/// holding manifests, an annotation copying one, a CR field with
/// JSON/YAML text) must not slip past structured redaction.
pub(crate) fn embeds_secret_manifest(text: &str) -> bool {
    // Case-insensitive prefilter: `kind: secret` / `"kind":
    // "secret"` with a `data:` map is the same leak with
    // different capitalization. `kind`+`data` without a literal
    // "secret" also passes: anchors (`kind: *k`), tags, block
    // scalars, and \u escapes spell Secret without the literal.
    // A fully \u-escaped JSON manifest contains no literal
    // keyword at all; the escape itself is the tell, and the
    // parse below resolves it.
    let plausible = text.contains("\\u")
        || contains_ascii_ci(text, "secret")
        || contains_ascii_ci(text, "stringdata")
        || (contains_ascii_ci(text, "data")
            && (contains_ascii_ci(text, "kind") || contains_ascii_ci(text, "type")));
    if !plausible {
        return false;
    }
    // Parse up to a bounded size (the YAML parser's own budget
    // caps anchor expansion); past it, a plausible shape fails
    // closed — anchors/escapes spell Secret without any literal
    // a line scan can see, so size must not be an escape hatch
    // (#110).
    const EMBED_PARSE_MAX: usize = 4 * 1024 * 1024;
    if text.len() > EMBED_PARSE_MAX {
        return true;
    }
    let trimmed = text.trim_start();
    // JSON manifest, possibly behind a text prefix (an Event
    // message like `Failed applying {"kind":"Secret",...}`,
    // #135): stream-parse the first JSON value at each `{`/`[`
    // offset, bounded so a brace-filled field cannot make
    // redaction quadratic without limit.
    for (idx, _) in text.match_indices(['{', '[']).take(64) {
        let mut stream = serde_json::Deserializer::from_str(&text[idx..]).into_iter::<Value>();
        if let Some(Ok(parsed)) = stream.next()
            && contains_secret_manifest(&parsed)
        {
            return true;
        }
    }
    // Parse as YAML (all documents) rather than only scanning
    // lines: anchors/merge keys/tags/escapes resolve to the
    // real kind, which a line scan cannot see. The parser's
    // budget caps anchor expansion; unparseable text falls
    // through to the line scan below.
    if text.len() <= EMBED_PARSE_MAX
        && let Ok(docs) = crate::yaml::from_str_multiple::<Value>(text)
        && docs.iter().any(contains_secret_manifest)
    {
        return true;
    }
    // YAML manifest text: `kind: Secret` plus a data/stringData
    // key, in block or flow style, quoted or not.
    let mut kind_secret = false;
    let mut has_data = false;
    for line in text.lines() {
        if let Some(value) = yaml_entry_value(line, "kind")
            && value
                .trim_matches(['"', '\''])
                .eq_ignore_ascii_case("secret")
        {
            kind_secret = true;
        }
        if yaml_entry_value(line, "data").is_some()
            || yaml_entry_value(line, "stringData").is_some()
        {
            has_data = true;
        }
        if kind_secret && has_data {
            return true;
        }
    }
    // Fail closed on shapes the bounded scans above cannot
    // reach: >64 filler braces before a JSON manifest, or a
    // long prefix before kind/data on one line. Plausible
    // kind+secret+data anywhere in the text is enough; the
    // cost is over-redacting a text field that merely
    // discusses Secrets.
    let kind_secret = {
        let lower = text.to_ascii_lowercase();
        lower.match_indices("kind").any(|(idx, _)| {
            let end = (idx + 24).min(lower.len());
            let mut end = end;
            while !lower.is_char_boundary(end) {
                end -= 1;
            }
            lower[idx..end].contains("secret")
        })
    };
    // "data:" as a key, not inside "metadata:".
    let has_data_key = {
        let lower = text.to_ascii_lowercase();
        lower.match_indices("data").any(|(idx, _)| {
            let prev_ok = idx == 0 || !lower.as_bytes()[idx - 1].is_ascii_alphanumeric();
            let rest = lower[idx + 4..].trim_start_matches(['"', '\'', ' ', '\t']);
            prev_ok && rest.starts_with(':')
        }) || contains_ascii_ci(text, "stringdata")
    };
    if kind_secret && has_data_key {
        return true;
    }
    // Single-line flow mapping spanning the whole string.
    if let Some(value) = yaml_entry_value(trimmed, "kind")
        && value
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches(['"', '\''])
            .eq_ignore_ascii_case("secret")
        && (yaml_entry_value(trimmed, "data").is_some()
            || yaml_entry_value(trimmed, "stringData").is_some())
    {
        return true;
    }
    kind_secret && has_data
}

/// Known Secret `type:` values, for a nested Secret whose `kind`
/// was dropped (list items / embedded manifests often omit it).
pub(crate) fn secret_type(obj: &Value) -> bool {
    let shape = crate::types::SecretShape::parse(obj);
    matches!(
        shape.type_.map(str::trim),
        Some(
            "Opaque"
                | "kubernetes.io/service-account-token"
                | "kubernetes.io/dockercfg"
                | "kubernetes.io/dockerconfigjson"
                | "kubernetes.io/basic-auth"
                | "kubernetes.io/ssh-auth"
                | "kubernetes.io/tls"
                | "bootstrap.kubernetes.io/token"
                | "helm.sh/release.v1"
        )
    ) && shape.data_present
}

pub(crate) fn clean_inner(
    obj: &mut Value,
    show_secrets: bool,
    force_secret: bool,
    known_non_secret: bool,
    strip_managed: bool,
) {
    // Recurse: a Secret nested inside another object (List items,
    // a CR embedding a Secret manifest, ...) must not slip past
    // redaction just because the top-level kind differs.
    match obj {
        Value::Array(items) => {
            for item in items {
                // A manifest embedded as an array element string
                // is the same leak as one in a map value (#110).
                if !show_secrets
                    && let Value::String(text) = item
                    && embeds_secret_manifest(text)
                {
                    *item = json!("<redacted embedded Secret>");
                    continue;
                }
                clean_inner(item, show_secrets, false, false, strip_managed);
            }
            return;
        }
        Value::Object(_) => {}
        _ => return,
    }
    let shape = crate::types::SecretShape::parse(obj);
    let is_secret = force_secret
        || shape
            .kind
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("secret"))
        || secret_type(obj)
        // `immutable` is on Secrets AND ConfigMaps (v1.21+), so
        // it only hints Secret when kind was lost entirely; an
        // explicit kind: ConfigMap must never redact (#95), and
        // neither must a list item whose kind the caller knows
        // from the request (#104).
        || (!shape.kind_present
            && !known_non_secret
            && shape.immutable_present
            && shape.data_present);
    // `stringData` exists only on Secrets, so redact it even when
    // the enclosing object lost its kind.
    let redact_string_data = !show_secrets && (is_secret || shape.string_data_present);
    if let Some(meta) = obj.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        if strip_managed {
            meta.remove("managedFields");
        }
        if !show_secrets
            && let Some(ann) = meta.get_mut("annotations").and_then(|a| a.as_object_mut())
        {
            // last-applied embeds the full manifest (for a Secret,
            // stringData in plaintext; for a workload, plain env
            // values) on ANY kind, not just Secrets (#65).
            ann.remove("kubectl.kubernetes.io/last-applied-configuration");
            if is_secret {
                // Annotations on a Secret routinely copy credential
                // material (cert-manager, external-secrets, helm);
                // keep the keys, redact every value.
                for value in ann.values_mut() {
                    *value = redacted_placeholder(value);
                }
            }
        }
    }
    if !show_secrets {
        let fields: &[&str] = if is_secret {
            &["data", "stringData", "binaryData"]
        } else if redact_string_data {
            &["stringData"]
        } else {
            &[]
        };
        for field in fields {
            if let Some(value) = obj.get_mut(*field) {
                match value.as_object_mut() {
                    Some(map) => {
                        for entry in map.values_mut() {
                            *entry = redacted_placeholder(entry);
                        }
                    }
                    // Malformed/embedded shape (`data: "token"`):
                    // replace the whole field, don't walk it.
                    None => *value = redacted_placeholder(value),
                }
            }
        }
    }
    if let Value::Object(map) = obj {
        for (key, value) in map.iter_mut() {
            // Redacted fields are already replaced; don't walk
            // the placeholders.
            if !show_secrets
                && ((is_secret && matches!(key.as_str(), "data" | "stringData" | "binaryData"))
                    || (redact_string_data && key == "stringData"))
            {
                continue;
            }
            if !show_secrets
                && let Value::String(text) = value
                && embeds_secret_manifest(text)
            {
                *value = json!("<redacted embedded Secret>");
                continue;
            }
            clean_inner(value, show_secrets, false, false, strip_managed);
        }
    }
}

/// Object/namespace/container names reaching URL paths and field
/// selectors. An empty name turns `get`/`delete` on one object
/// into a collection request (`.../secrets/`, `DELETE .../pods/`
/// is delete-collection); commas/`=` would inject extra field
/// selector terms. Real k8s names are DNS subdomain/label shaped.
/// Pinned = digest (`repo@sha256:...`) or a non-latest tag on
/// the final path segment. A registry port (`localhost:5000/app`)
/// is not a tag.
pub(crate) fn image_pinned(image: &str) -> bool {
    crate::util::image_is_pinned(image)
}

pub(crate) fn validate_name(what: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 253
        || value == "."
        || value == ".."
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(invalid_params(format!(
            "invalid {what} {:?}",
            truncated(value)
        )));
    }
    Ok(())
}

pub(crate) fn validate_namespace(namespace: Option<&str>) -> Result<()> {
    match namespace {
        Some(ns) => validate_name("namespace", ns),
        None => Ok(()),
    }
}
