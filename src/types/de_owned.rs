use super::*;

// ---------- lenient owned-field deserializers ----------
//
// Each reads the field as a `Value` first, so a wrong-typed leaf
// (e.g. `refreshRate: "fast"`, `skin:` null) is ignored exactly
// like the old `.get(..).and_then(as_str)` chains, instead of
// failing the whole file the way a plain derive would.

pub(crate) fn de_opt_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(d)?.as_str().map(str::to_string))
}

pub(crate) fn de_string_default<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_string(d)?.unwrap_or_default())
}

/// String-or-scalar coercion (`version: 1.0` -> `"1"`/`"1.0"` as
/// written, `appVersion: 16` -> `"16"`), like Helm's own
/// `value_to_string`; null reads as absent.
pub(crate) fn de_opt_coerced_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Null => None,
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

/// `load_chart`'s historical `get()`: a present-but-null scalar
/// stringified to `"null"`; keep that instead of silently
/// changing chart names/versions for malformed Chart.yaml files.
pub(crate) fn de_opt_chart_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

pub(crate) fn de_opt_bool<'de, D>(d: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    // Coerce YAML-1.1 / quoted spellings: config parsing uses
    // strict booleans (so `shortCut: y` stays a string), which
    // leaves `readOnly: yes` / `confirm: "true"` as strings.
    // Reading those as absent silently disabled read-only mode
    // and plugin confirmation. Unknown values stay absent.
    Ok(match Value::deserialize(d)? {
        Value::Bool(b) => Some(b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        },
        Value::Number(n) => match n.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        _ => None,
    })
}

pub(crate) fn de_bool_default<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_bool(d)?.unwrap_or(false))
}

pub(crate) fn de_opt_f64<'de, D>(d: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

pub(crate) fn de_opt_u64<'de, D>(d: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

pub(crate) fn de_string_list<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_string_list(d)?.unwrap_or_default())
}

/// `Some` only when the field really is a list, so callers can
/// tell "absent/wrong-typed" (keep previous value) from
/// "present, possibly empty" (replace).
pub(crate) fn de_opt_string_list<'de, D>(d: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Array(list) => Some(
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        ),
        // A bare string is a one-element list. Reading it as
        // absent widened plugin `scopes: pods` to all scopes
        // (empty list means unrestricted) and dropped args.
        Value::String(s) if !s.is_empty() => Some(vec![s]),
        _ => None,
    })
}

/// Annotation-style map: values coerced like `value_to_string`
/// (null -> `""`, numbers/bools stringified).
/// Map keeping non-string values as `None` entries, for
/// selectors where a non-string label value must not match
/// (dropping the entry would wrongly match).
pub(crate) fn de_opt_string_map<'de, D>(d: D) -> Result<BTreeMap<String, Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (k, v.as_str().map(str::to_string)))
            .collect(),
        _ => BTreeMap::new(),
    })
}

pub(crate) fn de_coerced_string_map<'de, D>(d: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| {
                let s = match v {
                    Value::Null => String::new(),
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                (k, s)
            })
            .collect(),
        _ => BTreeMap::new(),
    })
}

pub(crate) fn de_opt_struct<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

pub(crate) fn de_struct_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(de_opt_struct(d)?.unwrap_or_default())
}

/// Presence-aware nested struct: outer `None` = key absent,
/// `Some(None)` = present but null/wrong-typed. The k9s/skin
/// loaders distinguish those (absent `k9s:` falls back to the
/// document root; `k9s:` null does not).
pub(crate) fn de_present_opt_struct<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(Some(de_opt_struct(d)?))
}

pub(crate) fn spec_list<T: DeserializeOwned + Default>(value: Value) -> Option<Vec<T>> {
    match value {
        Value::Array(list) => Some(
            list.into_iter()
                .map(|v| serde_json::from_value(v).unwrap_or_default())
                .collect(),
        ),
        _ => None,
    }
}

pub(crate) fn de_spec_list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(spec_list(Value::deserialize(d)?).unwrap_or_default())
}

pub(crate) fn de_opt_spec_list<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(spec_list(Value::deserialize(d)?))
}

/// Ordered map entries (document order as `Value` saw it, which
/// is what the old walkers iterated).
pub(crate) fn spec_map<T: DeserializeOwned + Default>(value: Value) -> Option<Vec<(String, T)>> {
    match value {
        Value::Object(map) => Some(
            map.into_iter()
                .map(|(k, v)| (k, serde_json::from_value(v).unwrap_or_default()))
                .collect(),
        ),
        _ => None,
    }
}

pub(crate) fn de_opt_spec_map<'de, D, T>(d: D) -> Result<Option<Vec<(String, T)>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(spec_map(Value::deserialize(d)?))
}

/// Convert a captured root map (wrapper key absent) into ordered
/// spec entries — the bare-root form of the k9s files.
pub(crate) fn spec_entries<T: DeserializeOwned + Default>(
    map: serde_json::Map<String, Value>,
) -> Vec<(String, T)> {
    spec_map(Value::Object(map)).unwrap_or_default()
}

pub(crate) fn ser_ordered_map<S, T>(entries: &[(String, T)], s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
{
    use serde::ser::SerializeMap;
    let mut map = s.serialize_map(Some(entries.len()))?;
    for (k, v) in entries {
        map.serialize_entry(k, v)?;
    }
    map.end()
}

pub(crate) fn ser_opt_ordered_map<S, T>(
    entries: &Option<Vec<(String, T)>>,
    s: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
{
    match entries {
        Some(entries) => ser_ordered_map(entries, s),
        None => s.serialize_none(),
    }
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn is_empty_map<K, V>(map: &BTreeMap<K, V>) -> bool {
    map.is_empty()
}

// ---------- lenient borrowed-field deserializers ----------
//
// For `&Value` input: `deserialize_any` dispatches on the actual
// JSON type, so wrong-typed scalars read as absent.
