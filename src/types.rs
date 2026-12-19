// SPDX-License-Identifier: Apache-2.0
//! Typed structs for well-known shapes (#85).
//!
//! The generic engine stays `serde_json::Value`-based by design:
//! CRDs are schemaless, Helm values/`--set` trees and JSON Schemas
//! are arbitrary user data, and Go-template rendering operates on
//! dynamic values. Everything with a known shape gets a struct so
//! field names are checked at compile time instead of being
//! stringly-typed `.get("deprecatedLastTimestamp")` lookups:
//!
//! - Borrowed core-k8s projections (`Pod`, `Service`, ...):
//!   `&str` fields deserialize straight out of a `&Value` with no
//!   clone (`Event::parse(value)`). They are meant for `&Value`
//!   input (API responses, parsed manifests); scalar fields are
//!   lenient — a wrong-typed field reads as absent instead of
//!   failing the whole projection, matching the old `.get()` code.
//! - Owned file/release structs (`ChartMeta`, `HelmRelease`,
//!   `KrewPlugin`, k9s config/views/hotkeys/plugins, ...):
//!   `Serialize + Deserialize`, parsed directly from YAML/JSON
//!   text at the load sites. User files are tolerant the same way
//!   the old `Value` walkers were: unknown keys are preserved in
//!   `extra` where the file is written back, null/wrong-typed leaf
//!   fields read as absent, and null map entries become defaults
//!   instead of failing the file.

use serde::de::{self, DeserializeOwned, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

// ---------- lenient owned-field deserializers ----------
//
// Each reads the field as a `Value` first, so a wrong-typed leaf
// (e.g. `refreshRate: "fast"`, `skin:` null) is ignored exactly
// like the old `.get(..).and_then(as_str)` chains, instead of
// failing the whole file the way a plain derive would.

fn de_opt_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(d)?.as_str().map(str::to_string))
}

fn de_string_default<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_string(d)?.unwrap_or_default())
}

/// String-or-scalar coercion (`version: 1.0` -> `"1"`/`"1.0"` as
/// written, `appVersion: 16` -> `"16"`), like Helm's own
/// `value_to_string`; null reads as absent.
fn de_opt_coerced_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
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
fn de_opt_chart_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

fn de_opt_bool<'de, D>(d: D) -> Result<Option<bool>, D::Error>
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

fn de_bool_default<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_bool(d)?.unwrap_or(false))
}

fn de_opt_f64<'de, D>(d: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn de_opt_u64<'de, D>(d: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn de_string_list<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_string_list(d)?.unwrap_or_default())
}

/// `Some` only when the field really is a list, so callers can
/// tell "absent/wrong-typed" (keep previous value) from
/// "present, possibly empty" (replace).
fn de_opt_string_list<'de, D>(d: D) -> Result<Option<Vec<String>>, D::Error>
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
fn de_opt_string_map<'de, D>(d: D) -> Result<BTreeMap<String, Option<String>>, D::Error>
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

fn de_coerced_string_map<'de, D>(d: D) -> Result<BTreeMap<String, String>, D::Error>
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

fn de_opt_struct<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

fn de_struct_default<'de, D, T>(d: D) -> Result<T, D::Error>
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
fn de_present_opt_struct<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(Some(de_opt_struct(d)?))
}

fn spec_list<T: DeserializeOwned + Default>(value: Value) -> Option<Vec<T>> {
    match value {
        Value::Array(list) => Some(
            list.into_iter()
                .map(|v| serde_json::from_value(v).unwrap_or_default())
                .collect(),
        ),
        _ => None,
    }
}

fn de_spec_list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(spec_list(Value::deserialize(d)?).unwrap_or_default())
}

fn de_opt_spec_list<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(spec_list(Value::deserialize(d)?))
}

/// Ordered map entries (document order as `Value` saw it, which
/// is what the old walkers iterated).
fn spec_map<T: DeserializeOwned + Default>(value: Value) -> Option<Vec<(String, T)>> {
    match value {
        Value::Object(map) => Some(
            map.into_iter()
                .map(|(k, v)| (k, serde_json::from_value(v).unwrap_or_default()))
                .collect(),
        ),
        _ => None,
    }
}

fn de_opt_spec_map<'de, D, T>(d: D) -> Result<Option<Vec<(String, T)>>, D::Error>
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

fn ser_ordered_map<S, T>(entries: &[(String, T)], s: S) -> Result<S::Ok, S::Error>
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

fn ser_opt_ordered_map<S, T>(entries: &Option<Vec<(String, T)>>, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
{
    match entries {
        Some(entries) => ser_ordered_map(entries, s),
        None => s.serialize_none(),
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_empty_map<K, V>(map: &BTreeMap<K, V>) -> bool {
    map.is_empty()
}

// ---------- lenient borrowed-field deserializers ----------
//
// For `&Value` input: `deserialize_any` dispatches on the actual
// JSON type, so wrong-typed scalars read as absent.

struct OptStrVisitor;

impl<'de> Visitor<'de> for OptStrVisitor {
    type Value = Option<&'de str>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an optional string")
    }
    fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(Some(v))
    }
    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(None)
    }
}

fn de_borrowed_opt_str<'de: 'a, 'a, D>(d: D) -> Result<Option<&'a str>, D::Error>
where
    D: Deserializer<'de>,
{
    d.deserialize_any(OptStrVisitor)
}

macro_rules! borrowed_num {
    ($name:ident, $ty:ty, $visit_i64:expr, $visit_u64:expr) => {
        fn $name<'de, D>(d: D) -> Result<Option<$ty>, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Option<$ty>;
                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("an optional number")
                }
                fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                    Ok(($visit_i64)(v))
                }
                fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                    Ok(($visit_u64)(v))
                }
                fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                    Ok(None)
                }
                fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                    Ok(None)
                }
                fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
                    Ok(None)
                }
                fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                    Ok(None)
                }
                fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                    Ok(None)
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                    while seq.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(None)
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                    Ok(None)
                }
            }
            d.deserialize_any(V)
        }
    };
}

borrowed_num!(de_borrowed_opt_i64, i64, Some, |v: u64| i64::try_from(v)
    .ok());
borrowed_num!(
    de_borrowed_opt_u64,
    u64,
    |v: i64| u64::try_from(v).ok(),
    Some
);

fn de_borrowed_bool_default<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a bool")
        }
        fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(false)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(false)
        }
    }
    d.deserialize_any(V)
}

/// One lenient element: a map deserializes as `T`, anything else
/// (or a map `T` rejects) becomes `T::default()`, so one bad
/// entry never sinks the list. Sound for `&Value` input, where
/// abandoning a half-read map cannot desync a stream.
struct LenientElem<T>(T);

impl<'de, T> Deserialize<'de> for LenientElem<T>
where
    T: Deserialize<'de> + Default,
{
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T> Visitor<'de> for V<T>
        where
            T: Deserialize<'de> + Default,
        {
            type Value = LenientElem<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a map")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                Ok(LenientElem(
                    T::deserialize(de::value::MapAccessDeserializer::new(map)).unwrap_or_default(),
                ))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(LenientElem(T::default()))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
            fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(LenientElem(T::default()))
            }
        }
        d.deserialize_any(V(std::marker::PhantomData))
    }
}

fn de_borrowed_struct_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(LenientElem::<T>::deserialize(d)?.0)
}

fn de_borrowed_opt_struct<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    // Null/wrong-typed reads as the default struct; callers only
    // read fields off it, which are then absent — same result
    // as the old pointer chain returning None.
    Ok(Some(de_borrowed_struct_default(d)?))
}

fn de_borrowed_lenient_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    struct V<T>(std::marker::PhantomData<T>);
    impl<'de, T> Visitor<'de> for V<T>
    where
        T: Deserialize<'de> + Default,
    {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element::<LenientElem<T>>()? {
                out.push(elem.0);
            }
            Ok(out)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
    }
    d.deserialize_any(V(std::marker::PhantomData))
}

fn de_borrowed_opt_lenient_vec<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    // Presence-aware: absent/null/wrong-typed is None, a list
    // (even empty) is Some. Callers distinguish "no containers
    // declared" from "zero containers".
    struct V<T>(std::marker::PhantomData<T>);
    impl<'de, T> Visitor<'de> for V<T>
    where
        T: Deserialize<'de> + Default,
    {
        type Value = Option<Vec<T>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an optional list")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element::<LenientElem<T>>()? {
                out.push(elem.0);
            }
            Ok(Some(out))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }
    d.deserialize_any(V(std::marker::PhantomData))
}

fn de_borrowed_str_vec<'de: 'a, 'a, D>(d: D) -> Result<Vec<&'a str>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Vec<&'de str>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of strings")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            // Elements go through the lenient scalar reader, so
            // non-strings are dropped, not fatal.
            while let Some(elem) = seq.next_element::<BorrowedOptStr>()? {
                if let Some(s) = elem.0 {
                    out.push(s);
                }
            }
            Ok(out)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
    }
    d.deserialize_any(V)
}

struct BorrowedOptStr<'a>(Option<&'a str>);

impl<'de: 'a, 'a> Deserialize<'de> for BorrowedOptStr<'a> {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(BorrowedOptStr(de_borrowed_opt_str(d)?))
    }
}

fn de_borrowed_str_map<'de: 'a, 'a, D>(d: D) -> Result<BTreeMap<&'a str, &'a str>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = BTreeMap<&'de str, &'de str>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a string map")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<&'de str, BorrowedOptStr<'de>>()? {
                if let Some(v) = v.0 {
                    out.insert(k, v);
                }
            }
            Ok(out)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(BTreeMap::new())
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
    }
    d.deserialize_any(V)
}

/// Parse a borrowed projection from a `&Value`, defaulting on
/// any shape mismatch (the old pointer chains read absent
/// fields as empty/zero).
macro_rules! parse_or_default {
    ($ty:ident) => {
        impl<'a> $ty<'a> {
            pub fn parse(v: &'a Value) -> Self {
                Self::deserialize(v).unwrap_or_default()
            }
        }
    };
}

// ---------- core Kubernetes projections (borrowed) ----------

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ObjectMeta<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub creation_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub deletion_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub resource_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub uid: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_str_map")]
    pub labels: BTreeMap<&'a str, &'a str>,
    #[serde(deserialize_with = "de_borrowed_str_map")]
    pub annotations: BTreeMap<&'a str, &'a str>,
}

impl<'a> ObjectMeta<'a> {
    pub fn annotation(&self, key: &str) -> Option<&'a str> {
        self.annotations.get(key).copied()
    }
}

/// Any manifest/API object reduced to identity + metadata; the
/// rest of the object stays `Value` (it is applied as-is).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubeObject<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub api_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
}
parse_or_default!(KubeObject);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ObjectRef<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kind: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub namespace: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "apiVersion")]
    pub api_version: Option<&'a str>,
}

/// Both core `v1/Event` and `events.k8s.io/v1` shapes; deprecated
/// fields serialize as explicit null, hence Option everywhere.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Event<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub message: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub note: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub involved_object: Option<ObjectRef<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub regarding: Option<ObjectRef<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub count: Option<u64>,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub deprecated_count: Option<u64>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub series: Option<EventSeries<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub deprecated_last_timestamp: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub event_time: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EventSeries<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub count: Option<u64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_observed_time: Option<&'a str>,
}

impl<'a> Event<'a> {
    pub fn parse(v: &'a Value) -> Option<Self> {
        Self::deserialize(v).ok()
    }
    pub fn message(&self) -> Option<&'a str> {
        self.message.or(self.note)
    }
    pub fn object(&self) -> (Option<&'a str>, Option<&'a str>) {
        let o = self.involved_object.as_ref().or(self.regarding.as_ref());
        (o.and_then(|o| o.kind), o.and_then(|o| o.name))
    }
    pub fn count(&self) -> u64 {
        self.count
            .or(self.deprecated_count)
            .or_else(|| self.series.as_ref().and_then(|s| s.count))
            .unwrap_or(1)
    }
    pub fn last_seen(&self) -> Option<&'a str> {
        self.last_timestamp
            .or(self.deprecated_last_timestamp)
            .or_else(|| self.series.as_ref().and_then(|s| s.last_observed_time))
            .or(self.event_time)
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pod<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PodSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PodStatus<'a>,
}
parse_or_default!(Pod);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub node_name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub containers: Option<Vec<Container<'a>>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_lenient_vec")]
    pub init_containers: Option<Vec<Container<'a>>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Container<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub image: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub phase: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub pod_ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub host_ip: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub container_statuses: Vec<ContainerStatus<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub init_container_statuses: Vec<ContainerStatus<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainerStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub ready: bool,
    #[serde(deserialize_with = "de_borrowed_opt_u64")]
    pub restart_count: Option<u64>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub state: ContainerState<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerState<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub waiting: Option<ContainerStateDetail<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub terminated: Option<ContainerStateDetail<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub running: Option<ContainerStateDetail<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerStateDetail<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: NodeSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: NodeStatus<'a>,
}
parse_or_default!(Node);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub unschedulable: bool,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub provider_id: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub conditions: Vec<Condition<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub addresses: Vec<NodeAddress<'a>>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub node_info: NodeInfo<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeInfo<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub kubelet_version: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub os_image: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Condition<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub status: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub reason: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeAddress<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub address: Option<&'a str>,
}

/// Replica-count status shared by Deployment/StatefulSet/ReplicaSet.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplicaStatus {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub ready_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub available_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub updated_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub current_replicas: Option<i64>,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplicaSpec {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub replicas: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Deployment<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: ReplicaStatus,
}
parse_or_default!(Deployment);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatefulSet<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: ReplicaStatus,
}
parse_or_default!(StatefulSet);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplicaSet<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub spec: ReplicaSpec,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: ReplicaStatus,
}
parse_or_default!(ReplicaSet);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonSet<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: DaemonSetStatus,
}
parse_or_default!(DaemonSet);

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonSetStatus {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub desired_number_scheduled: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub current_number_scheduled: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub number_ready: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub updated_number_scheduled: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub number_available: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Job<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub spec: JobSpec,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: JobStatus<'a>,
}
parse_or_default!(Job);

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct JobSpec {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub completions: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub parallelism: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub backoff_limit: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JobStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub active: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub succeeded: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub failed: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub start_time: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub completion_time: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub conditions: Vec<Condition<'a>>,
}

impl JobStatus<'_> {
    /// Hook outcome: only the `Failed` condition means failure —
    /// `failed >= 1` with `backoffLimit > 0` may still be retried.
    pub fn outcome(&self) -> Option<bool> {
        let has = |kind: &str| {
            self.conditions
                .iter()
                .any(|c| c.type_ == Some(kind) && c.status == Some("True"))
        };
        if has("Complete") || self.succeeded.unwrap_or(0) >= 1 {
            Some(true)
        } else if has("Failed") {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CronJob<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: CronJobSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: CronJobStatus<'a>,
}
parse_or_default!(CronJob);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CronJobSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub schedule: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub suspend: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CronJobStatus<'a> {
    /// Active job refs; only the count is displayed, and entries
    /// are counted even if malformed (old `.len()` behavior).
    #[serde(default)]
    pub active: Vec<Value>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub last_schedule_time: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Service<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: ServiceSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: LoadBalancerStatus<'a>,
}
parse_or_default!(Service);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "clusterIP")]
    pub cluster_ip: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub ports: Vec<ServicePort<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServicePort<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub port: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub protocol: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoadBalancerStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub load_balancer: LoadBalancerIngress<'a>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoadBalancerIngress<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub ingress: Vec<IngressAddress<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressAddress<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub ip: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub hostname: Option<&'a str>,
}

impl IngressAddress<'_> {
    pub fn display(&self) -> &str {
        match self.ip {
            Some(ip) if !ip.is_empty() => ip,
            _ => self.hostname.unwrap_or(""),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ingress<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: IngressSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: LoadBalancerStatus<'a>,
}
parse_or_default!(Ingress);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IngressSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub ingress_class_name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub rules: Vec<IngressRule<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngressRule<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub host: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Namespace<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PhaseStatus<'a>,
}
parse_or_default!(Namespace);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub phase: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigMap<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map")]
    pub data: BTreeMap<&'a str, &'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map")]
    pub binary_data: BTreeMap<&'a str, &'a str>,
}
parse_or_default!(ConfigMap);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Secret<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(deserialize_with = "de_borrowed_opt_str", rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map")]
    pub data: BTreeMap<&'a str, &'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map")]
    pub string_data: BTreeMap<&'a str, &'a str>,
}
parse_or_default!(Secret);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceAccount<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    /// Secret refs; only the count is displayed.
    #[serde(default)]
    pub secrets: Vec<Value>,
}
parse_or_default!(ServiceAccount);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistentVolumeClaim<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PvcSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PvcStatus<'a>,
}
parse_or_default!(PersistentVolumeClaim);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PvcSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub volume_name: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub access_modes: Vec<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub storage_class_name: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PvcStatus<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub phase: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_map")]
    pub capacity: BTreeMap<&'a str, &'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistentVolume<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: PvSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: PhaseStatus<'a>,
}
parse_or_default!(PersistentVolume);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PvSpec<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_str_map")]
    pub capacity: BTreeMap<&'a str, &'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_str_vec")]
    pub access_modes: Vec<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub persistent_volume_reclaim_policy: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub claim_ref: Option<ObjectRef<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub storage_class_name: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HorizontalPodAutoscaler<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: HpaSpec<'a>,
    #[serde(deserialize_with = "de_borrowed_struct_default")]
    pub status: HpaStatus,
}
parse_or_default!(HorizontalPodAutoscaler);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HpaSpec<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub scale_target_ref: Option<ObjectRef<'a>>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub min_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub max_replicas: Option<i64>,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HpaStatus {
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub current_replicas: Option<i64>,
    #[serde(deserialize_with = "de_borrowed_opt_i64")]
    pub desired_replicas: Option<i64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomResourceDefinition<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub spec: CrdSpec<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub status: CrdStatus<'a>,
}
parse_or_default!(CustomResourceDefinition);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrdSpec<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub group: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub scope: Option<&'a str>,
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub versions: Vec<CrdVersion<'a>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrdVersion<'a> {
    #[serde(deserialize_with = "de_borrowed_opt_str")]
    pub name: Option<&'a str>,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub served: bool,
    #[serde(deserialize_with = "de_borrowed_bool_default")]
    pub storage: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrdStatus<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_lenient_vec")]
    pub conditions: Vec<Condition<'a>>,
}

impl CrdStatus<'_> {
    pub fn established(&self) -> bool {
        self.conditions
            .iter()
            .any(|c| c.type_ == Some("Established") && c.status == Some("True"))
    }
}

/// RoleBinding / ClusterRoleBinding share this shape.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoleBinding<'a> {
    #[serde(borrow, deserialize_with = "de_borrowed_struct_default")]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow, deserialize_with = "de_borrowed_opt_struct")]
    pub role_ref: Option<ObjectRef<'a>>,
}
parse_or_default!(RoleBinding);

// ---------- k9s config files (owned) ----------

/// `config.yaml`: either wrapped in `k9s:` or bare at the root.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sConfigFile {
    #[serde(
        default,
        deserialize_with = "de_present_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub k9s: Option<Option<K9sConfig>>,
    #[serde(flatten)]
    pub root: K9sConfig,
}

impl K9sConfigFile {
    pub fn into_config(self) -> K9sConfig {
        match self.k9s {
            Some(Some(config)) => config,
            // Present-but-null/wrong-typed `k9s:`: no settings,
            // and the root is not consulted (old behavior).
            Some(None) => K9sConfig::default(),
            None => self.root,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sConfig {
    #[serde(
        default,
        deserialize_with = "de_opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub refresh_rate: Option<f64>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub read_only: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub no_exit_on_ctrl_c: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_view: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub favorite_namespaces: Option<Vec<String>>,
    /// Extra resources for :workloads (k9s #4089).
    #[serde(
        default,
        deserialize_with = "de_opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub workloads: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_namespace: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub ui: Option<K9sUi>,
    /// Unimplemented k9s knobs (thresholds, logger, ...) are kept
    /// verbatim so a round-trip would not drop them.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sUi {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub skin: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub headless: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub logoless: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub crumbsless: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub splashless: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub enable_mouse: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `aliases.yaml`: `aliases: {dp: deployments}` or a bare map.
/// Non-string targets read as `None` and are dropped by callers.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sAliasesFile {
    #[serde(
        default,
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub aliases: Option<Vec<(String, Option<String>)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sAliasesFile {
    pub fn into_entries(self) -> Vec<(String, Option<String>)> {
        self.aliases.unwrap_or_else(|| spec_entries(self.rest))
    }
}

/// `plugins.yaml`: `plugins: {name: {...}}` or a bare map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sPluginsFile {
    #[serde(
        default,
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub plugins: Option<Vec<(String, K9sPluginSpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sPluginsFile {
    pub fn into_entries(self) -> Vec<(String, K9sPluginSpec)> {
        self.plugins.unwrap_or_else(|| spec_entries(self.rest))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sPluginSpec {
    #[serde(default, deserialize_with = "de_string_default")]
    pub short_cut: String,
    #[serde(default, deserialize_with = "de_string_default")]
    pub description: String,
    #[serde(default, deserialize_with = "de_string_list")]
    pub scopes: Vec<String>,
    #[serde(default, deserialize_with = "de_string_default")]
    pub command: String,
    #[serde(default, deserialize_with = "de_string_list")]
    pub args: Vec<String>,
    #[serde(default, deserialize_with = "de_bool_default")]
    pub background: bool,
    #[serde(default, deserialize_with = "de_bool_default")]
    pub confirm: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `hotkeys.yaml`: `hotKeys:` (standard), `hotkeys:`, or bare.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sHotkeysFile {
    #[serde(
        default,
        rename = "hotKeys",
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub hot_keys: Option<Vec<(String, K9sHotkeySpec)>>,
    #[serde(
        default,
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub hotkeys: Option<Vec<(String, K9sHotkeySpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sHotkeysFile {
    pub fn into_entries(self) -> Vec<(String, K9sHotkeySpec)> {
        self.hot_keys
            .or(self.hotkeys)
            .unwrap_or_else(|| spec_entries(self.rest))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sHotkeySpec {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub short_cut: Option<String>,
    #[serde(default, deserialize_with = "de_string_default")]
    pub description: String,
    #[serde(default, deserialize_with = "de_string_default")]
    pub command: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `views.yaml`: `views: {v1/pods: {...}}` or a bare map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sViewsFile {
    #[serde(
        default,
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub views: Option<Vec<(String, K9sViewSpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl K9sViewsFile {
    pub fn into_entries(self) -> Vec<(String, K9sViewSpec)> {
        self.views.unwrap_or_else(|| spec_entries(self.rest))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct K9sViewSpec {
    #[serde(default, deserialize_with = "de_string_list")]
    pub columns: Vec<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub sort_column: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub jumps: Option<Vec<(String, K9sJumpSpec)>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A view jump target: `{resource: deployments}`,
/// `{command: pods}`, or a bare string.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(default)]
pub struct K9sJumpSpec {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub resource: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub command: Option<String>,
    /// Bare-string form, captured when the entry is not a map.
    #[serde(skip)]
    pub bare: Option<String>,
}

impl<'de> Deserialize<'de> for K9sJumpSpec {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // Manual impl so the bare-string form works.
        let value = Value::deserialize(d)?;
        Ok(match value {
            Value::String(s) => K9sJumpSpec {
                bare: Some(s),
                ..Default::default()
            },
            other => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct MapForm {
                    #[serde(default, deserialize_with = "de_opt_string")]
                    resource: Option<String>,
                    #[serde(default, deserialize_with = "de_opt_string")]
                    command: Option<String>,
                }
                let form: MapForm = serde_json::from_value(other).unwrap_or_default();
                K9sJumpSpec {
                    resource: form.resource,
                    command: form.command,
                    bare: None,
                }
            }
        })
    }
}

impl K9sJumpSpec {
    pub fn target(&self) -> Option<&str> {
        self.resource
            .as_deref()
            .or(self.command.as_deref())
            .or(self.bare.as_deref())
    }
}

/// `fastforwards.yaml`: `fastForwards: [...]` or a bare list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum K9sFastForwardsFile {
    Wrapped {
        #[serde(
            default,
            rename = "fastForwards",
            deserialize_with = "de_opt_spec_list",
            skip_serializing_if = "Option::is_none"
        )]
        fast_forwards: Option<Vec<K9sFastForwardSpec>>,
    },
    List(#[serde(deserialize_with = "de_spec_list")] Vec<K9sFastForwardSpec>),
}

impl K9sFastForwardsFile {
    pub fn into_specs(self) -> Vec<K9sFastForwardSpec> {
        match self {
            Self::Wrapped { fast_forwards } => fast_forwards.unwrap_or_default(),
            Self::List(list) => list,
        }
    }
}

impl Default for K9sFastForwardsFile {
    fn default() -> Self {
        Self::Wrapped {
            fast_forwards: None,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sFastForwardSpec {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub pod: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub service: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub target: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub local: Option<u64>,
    #[serde(
        default,
        deserialize_with = "de_opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `keybindings.yaml`, all three forms k9s uses:
/// `views: {all: {keyBindings: {quit: {key: ctrl-c}}}}`,
/// `keyBindings: {...}`, or a flat action->key map.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sKeybindingsFile {
    #[serde(
        default,
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub views: Option<Vec<(String, K9sKeybindingView)>>,
    #[serde(
        default,
        rename = "keyBindings",
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_bindings: Option<Vec<(String, K9sKeybindingSpec)>>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sKeybindingView {
    #[serde(
        default,
        rename = "keyBindings",
        deserialize_with = "de_opt_spec_map",
        serialize_with = "ser_opt_ordered_map",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_bindings: Option<Vec<(String, K9sKeybindingSpec)>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One binding: `{key: ctrl-c}` / `{shortCut: ...}` or a bare
/// key string (flat form). Null/wrong-typed reads as no key.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(default)]
pub struct K9sKeybindingSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(rename = "shortCut", skip_serializing_if = "Option::is_none")]
    pub short_cut: Option<String>,
    #[serde(skip)]
    pub bare: Option<String>,
}

impl<'de> Deserialize<'de> for K9sKeybindingSpec {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(d)?;
        Ok(match value {
            Value::String(s) => K9sKeybindingSpec {
                bare: Some(s),
                ..Default::default()
            },
            other => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct MapForm {
                    #[serde(default, deserialize_with = "de_opt_string")]
                    key: Option<String>,
                    #[serde(default, rename = "shortCut", deserialize_with = "de_opt_string")]
                    short_cut: Option<String>,
                }
                let form: MapForm = serde_json::from_value(other).unwrap_or_default();
                K9sKeybindingSpec {
                    key: form.key,
                    short_cut: form.short_cut,
                    bare: None,
                }
            }
        })
    }
}

impl K9sKeybindingSpec {
    pub fn key(&self) -> Option<&str> {
        self.key
            .as_deref()
            .or(self.short_cut.as_deref())
            .or(self.bare.as_deref())
    }
}

/// A k9s skin file: `k9s: {body: ..., frame: ...}` or bare.
/// Only the colors the palette reads are typed; the rest of a
/// real skin (views, dialogs, ...) rides in `extra`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sSkinFile {
    #[serde(
        default,
        deserialize_with = "de_present_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub k9s: Option<Option<K9sSkin>>,
    #[serde(flatten)]
    pub root: K9sSkin,
}

impl K9sSkinFile {
    pub fn into_skin(self) -> K9sSkin {
        match self.k9s {
            Some(Some(skin)) => skin,
            Some(None) => K9sSkin::default(),
            None => self.root,
        }
    }
}

macro_rules! skin_section {
    ($name:ident, $(($field:ident, $rename:literal)),+ $(,)?) => {
        #[derive(Debug, Default, Clone, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name {
            $(
                #[serde(
                    default,
                    rename = $rename,
                    deserialize_with = "de_opt_string",
                    skip_serializing_if = "Option::is_none"
                )]
                pub $field: Option<String>,
            )+
            #[serde(flatten)]
            pub extra: BTreeMap<String, Value>,
        }
    };
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct K9sSkin {
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub body: Option<SkinBody>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub info: Option<SkinInfo>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub frame: Option<SkinFrame>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

skin_section!(
    SkinBody,
    (fg_color, "fgColor"),
    (bg_color, "bgColor"),
    (logo_color, "logoColor")
);
skin_section!(SkinInfo, (section_color, "sectionColor"));

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SkinFrame {
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<SkinFrameTitle>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub menu: Option<SkinFrameMenu>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<SkinFrameStatus>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

skin_section!(SkinFrameTitle, (highlight_color, "highlightColor"));
skin_section!(SkinFrameMenu, (fg_color, "fgColor"));
skin_section!(
    SkinFrameStatus,
    (completed_color, "completedColor"),
    (add_color, "addColor"),
    (modify_color, "modifyColor"),
    (error_color, "errorColor"),
    (kill_color, "killColor")
);

// ---------- Helm chart / release / repo files (owned) ----------

/// `Chart.yaml` metadata (also the `chart.metadata` embedded in
/// a release secret, and the base of a repo index entry).
/// Scalar fields coerce like the old `load_chart` walker
/// (`version: 1.0` reads as written, not as a float error).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartMeta {
    #[serde(
        default,
        rename = "apiVersion",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        rename = "appVersion",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        rename = "type",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub type_: Option<String>,
    #[serde(
        default,
        rename = "kubeVersion",
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kube_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_chart_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub home: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sources: Vec<String>,
    #[serde(
        default,
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub keywords: Vec<String>,
    #[serde(
        default,
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub maintainers: Vec<ChartMaintainer>,
    #[serde(
        default,
        deserialize_with = "de_coerced_string_map",
        skip_serializing_if = "is_empty_map"
    )]
    pub annotations: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub dependencies: Vec<ChartDependency>,
    #[serde(
        default,
        deserialize_with = "de_bool_default",
        skip_serializing_if = "is_false"
    )]
    pub deprecated: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Parse a typed document from YAML. A syntactically valid
/// document that is not a map (list, scalar) reads as the
/// default struct, like the old `Value` walkers (whose field
/// lookups all missed); a syntax error is an error.
pub(crate) fn from_yaml_lenient<T>(text: &str) -> Result<T, serde_saphyr::Error>
where
    T: DeserializeOwned + Default,
{
    match crate::yaml::from_str::<T>(text) {
        Ok(value) => Ok(value),
        Err(err) => match crate::yaml::from_str::<Value>(text) {
            Ok(_) => Ok(T::default()),
            Err(_) => Err(err),
        },
    }
}

impl ChartMeta {
    /// Parse Chart.yaml text (see `from_yaml_lenient`).
    pub fn from_yaml(text: &str) -> Result<Self, serde_saphyr::Error> {
        from_yaml_lenient(text)
    }

    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }
    pub fn version(&self) -> &str {
        self.version.as_deref().unwrap_or("")
    }
    pub fn app_version(&self) -> &str {
        self.app_version.as_deref().unwrap_or("")
    }
    pub fn description(&self) -> &str {
        self.description.as_deref().unwrap_or("")
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartMaintainer {
    #[serde(
        default,
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartDependency {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    /// Coerced (`version: 1.0` displays as written); null/absent
    /// displays empty, matching `value_to_string`.
    #[serde(
        default,
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub alias: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub condition: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    /// `import-values` entries are arbitrary chart data.
    #[serde(
        default,
        rename = "import-values",
        skip_serializing_if = "Option::is_none"
    )]
    pub import_values: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One Helm release as stored (JSON) in its
/// `sh.helm.release.v1.*` secret. Unknown fields from real Helm
/// (`chart.templates`, `info.notes`, ...) ride in `extra` so a
/// read-modify-write (supersede, rollback) preserves them.
/// `config`/`chart.values` are arbitrary user values: `Value`
/// by design.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmRelease {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<u64>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub info: Option<HelmReleaseInfo>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub chart: Option<HelmReleaseChart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub manifest: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_spec_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub hooks: Option<Vec<HelmHook>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl HelmRelease {
    pub fn parse(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }
    pub fn namespace(&self) -> &str {
        self.namespace.as_deref().unwrap_or("")
    }
    pub fn version(&self) -> u64 {
        self.version.unwrap_or(0)
    }
    pub fn status(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.status.as_deref())
            .unwrap_or("")
    }
    pub fn manifest(&self) -> &str {
        self.manifest.as_deref().unwrap_or("")
    }
    pub fn hooks(&self) -> &[HelmHook] {
        self.hooks.as_deref().unwrap_or(&[])
    }
    pub fn last_deployed(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.last_deployed.as_deref())
            .unwrap_or("")
    }
    pub fn description(&self) -> &str {
        self.info
            .as_ref()
            .and_then(|i| i.description.as_deref())
            .unwrap_or("")
    }
    pub fn chart_metadata(&self) -> Option<&ChartMeta> {
        self.chart.as_ref().and_then(|c| c.metadata.as_ref())
    }
    /// Set `info.status` (superseded/uninstalled/deployed),
    /// creating `info` when absent like the old index assignment.
    pub fn set_status(&mut self, status: &str) {
        self.info.get_or_insert_with(Default::default).status = Some(status.to_string());
    }
    pub fn set_info_description(&mut self, description: String) {
        self.info.get_or_insert_with(Default::default).description = Some(description);
    }
    pub fn set_last_deployed(&mut self, when: String) {
        self.info.get_or_insert_with(Default::default).last_deployed = Some(when);
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmReleaseInfo {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub first_deployed: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_deployed: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub deleted: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmReleaseChart {
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub metadata: Option<ChartMeta>,
    /// Chart default values: arbitrary user data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One stored hook (`release.hooks[]`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmHook {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub manifest: Option<String>,
    #[serde(default, deserialize_with = "de_string_list")]
    pub events: Vec<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<i64>,
    #[serde(
        default,
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub delete_policies: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `repositories.yaml` in the Helm config dir.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmRepositoriesFile {
    #[serde(
        default,
        rename = "apiVersion",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub generated: Option<String>,
    /// `repositories: null` / wrong-typed reads as empty (the
    /// old code had to special-case that before mutating, #66).
    #[serde(default, deserialize_with = "de_spec_list")]
    pub repositories: Vec<HelmRepository>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl HelmRepositoriesFile {
    /// The shape written for a fresh file.
    pub fn fresh() -> Self {
        Self {
            api_version: Some(String::new()),
            generated: Some(String::new()),
            repositories: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmRepository {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A chart repository `index.yaml`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HelmIndex {
    #[serde(
        default,
        rename = "apiVersion",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub generated: Option<String>,
    #[serde(default, deserialize_with = "de_index_entries")]
    pub entries: BTreeMap<String, Vec<ChartIndexEntry>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn de_index_entries<'de, D>(d: D) -> Result<BTreeMap<String, Vec<ChartIndexEntry>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (k, spec_list(v).unwrap_or_default()))
            .collect(),
        _ => BTreeMap::new(),
    })
}

/// One version entry in a repo index: chart metadata plus the
/// download fields. `version` is strict (search displayed only
/// string versions) while `appVersion` coerces, matching the
/// old search walker.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartIndexEntry {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        rename = "appVersion",
        deserialize_with = "de_opt_coerced_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub urls: Vec<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub digest: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub created: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// ---------- Krew plugin manifests / receipts (owned) ----------

/// A krew plugin manifest (`index/<index>/plugins/<name>.yaml`).
/// A receipt (`receipts/<name>.yaml`) is the same document plus
/// `status.source`, hence the alias below.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewPlugin {
    #[serde(
        default,
        rename = "apiVersion",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_struct_default",
        skip_serializing_if = "KrewMetadata::is_empty"
    )]
    pub metadata: KrewMetadata,
    #[serde(
        default,
        deserialize_with = "de_struct_default",
        skip_serializing_if = "KrewSpec::is_empty"
    )]
    pub spec: KrewSpec,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<KrewStatus>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Installed-plugin receipt: the manifest as installed, with
/// `status.source.name` recording which index it came from.
pub type KrewReceipt = KrewPlugin;

impl KrewPlugin {
    pub fn name(&self) -> &str {
        self.metadata.name.as_deref().unwrap_or("")
    }
    pub fn version(&self) -> &str {
        self.spec.version.as_deref().unwrap_or("")
    }
    pub fn source_index(&self) -> Option<&str> {
        self.status
            .as_ref()
            .and_then(|s| s.source.as_ref())
            .and_then(|s| s.name.as_deref())
    }
    pub fn set_source_index(&mut self, index: &str) {
        self.status.get_or_insert_with(Default::default).source = Some(KrewSource {
            name: Some(index.to_string()),
            extra: BTreeMap::new(),
        });
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewMetadata {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl KrewMetadata {
    fn is_empty(&self) -> bool {
        self.name.is_none() && self.extra.is_empty()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KrewSpec {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub homepage: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub short_description: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub caveats: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub platforms: Vec<KrewPlatform>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl KrewSpec {
    fn is_empty(&self) -> bool {
        self.version.is_none()
            && self.homepage.is_none()
            && self.short_description.is_none()
            && self.description.is_none()
            && self.caveats.is_none()
            && self.platforms.is_empty()
            && self.extra.is_empty()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewPlatform {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub uri: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub sha256: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub bin: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub files: Vec<KrewFileMapping>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub selector: Option<KrewSelector>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewFileMapping {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub from: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub to: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// k8s label selector over the `{os, arch}` labels krew exposes.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KrewSelector {
    #[serde(
        default,
        deserialize_with = "de_opt_string_map",
        skip_serializing_if = "is_empty_map"
    )]
    pub match_labels: BTreeMap<String, Option<String>>,
    #[serde(
        default,
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub match_expressions: Vec<KrewMatchExpression>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewMatchExpression {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub key: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub operator: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub values: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewStatus {
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<KrewSource>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KrewSource {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// ---------- kubeconfig (owned, partial) ----------

/// The slice of kubeconfig the helm namespace fallback reads.
/// The full file (clusters/users/auth) stays with the kube
/// client config loader; unknown keys ride in `extra`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Kubeconfig {
    #[serde(
        default,
        rename = "current-context",
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub current_context: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_spec_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub contexts: Vec<KubeconfigContext>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeconfigContext {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<KubeconfigContextBody>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeconfigContextBody {
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub cluster: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub user: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub namespace: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_projections() {
        let ev = json!({"note":"hi","regarding":{"kind":"Pod","name":"p"},
            "deprecatedCount":null,"deprecatedLastTimestamp":null,
            "series":{"count":3,"lastObservedTime":"2026-01-02T00:00:00Z"}});
        let e = Event::parse(&ev).unwrap();
        assert_eq!(e.message(), Some("hi"));
        assert_eq!(e.object(), (Some("Pod"), Some("p")));
        assert_eq!(e.count(), 3);
        assert_eq!(e.last_seen(), Some("2026-01-02T00:00:00Z"));

        let pod = json!({"metadata":{"name":"p","namespace":"ns"},
            "spec":{"nodeName":"n1","containers":[{"name":"c","image":"nginx"}]},
            "status":{"phase":"Running","containerStatuses":[{"name":"c","ready":true,"restartCount":2}]}});
        let p: Pod = Pod::deserialize(&pod).unwrap();
        assert_eq!(p.metadata.name, Some("p"));
        assert_eq!(p.spec.containers.as_ref().unwrap()[0].image, Some("nginx"));
        assert_eq!(p.status.container_statuses[0].restart_count, Some(2));

        let dep = json!({"spec":{"replicas":3},"status":{"readyReplicas":2}});
        let d: Deployment = Deployment::deserialize(&dep).unwrap();
        assert_eq!(d.spec.replicas, Some(3));
        assert_eq!(d.status.ready_replicas, Some(2));
    }

    #[test]
    fn core_projections_tolerate_wrong_types() {
        // Wrong-typed leaves read as absent, like the old
        // pointer chains; one bad list entry does not sink it.
        let svc = json!({"metadata":{"name":"s","labels":{"app":"web","n":3}},
            "spec":{"type":"ClusterIP","clusterIP":"10.0.0.1",
                    "ports":[{"port":80},{"port":"bad","protocol":7},"junk"]},
            "status":{"loadBalancer":{"ingress":[{"hostname":"lb.example"}]}}});
        let s = Service::parse(&svc);
        assert_eq!(s.metadata.labels.get("app"), Some(&"web"));
        assert_eq!(s.metadata.labels.get("n"), None);
        assert_eq!(s.spec.ports.len(), 3);
        assert_eq!(s.spec.ports[0].port, Some(80));
        assert_eq!(s.spec.ports[1].port, None);
        assert_eq!(s.status.load_balancer.ingress[0].display(), "lb.example");

        let cj = json!({"spec":{"schedule":"*/5 * * * *","suspend":true},
            "status":{"active":[{},{}],"lastScheduleTime":"2026-01-02T00:00:00Z"}});
        let c = CronJob::parse(&cj);
        assert_eq!(c.spec.schedule, Some("*/5 * * * *"));
        assert!(c.spec.suspend);
        assert_eq!(c.status.active.len(), 2);

        let ing = json!({"spec":{"ingressClassName":"nginx",
            "rules":[{"host":"a.example"},{}]}});
        let i = Ingress::parse(&ing);
        assert_eq!(i.spec.rules[0].host, Some("a.example"));
        assert_eq!(i.spec.rules[1].host, None);

        let cm = json!({"data":{"a":"1","b":2}});
        assert_eq!(ConfigMap::parse(&cm).data.len(), 1);
        let job = json!({"status":{"succeeded":1,
            "conditions":[{"type":"Complete","status":"True"}]}});
        assert_eq!(Job::parse(&job).status.outcome(), Some(true));
    }

    #[test]
    fn k9s_files_typed_and_tolerant() {
        let cfg: K9sConfigFile = crate::yaml::from_str_strict(
            "k9s:\n  refreshRate: 5\n  readOnly: true\n  ui: {skin: dracula, enableMouse: false}\n  thresholds: {cpu: {warn: 70}}\n",
        )
        .unwrap();
        let cfg = cfg.into_config();
        assert_eq!(cfg.refresh_rate, Some(5.0));
        assert_eq!(cfg.read_only, Some(true));
        assert_eq!(cfg.ui.unwrap().skin.as_deref(), Some("dracula"));
        assert!(cfg.extra.contains_key("thresholds"));

        // Bare root form, null/wrong-typed leaves ignored.
        let cfg: K9sConfigFile =
            crate::yaml::from_str_strict("refreshRate: fast\ndefaultView: pods\nui:\n  skin:\n")
                .unwrap();
        let cfg = cfg.into_config();
        assert_eq!(cfg.refresh_rate, None);
        assert_eq!(cfg.default_view.as_deref(), Some("pods"));
        assert_eq!(cfg.ui.unwrap().skin, None);

        // Present-but-null k9s: root is not consulted.
        let cfg: K9sConfigFile = crate::yaml::from_str_strict("k9s:\ndefaultView: pods\n").unwrap();
        assert_eq!(cfg.into_config().default_view, None);

        let plugins: K9sPluginsFile = crate::yaml::from_str_strict(
            "plugins:\n  dive:\n    shortCut: Shift-L\n    scopes: [containers]\n    args: [$IMAGE, 3]\n    background: true\n  empty:\n",
        )
        .unwrap();
        let entries = plugins.into_entries();
        assert_eq!(entries.len(), 2);
        let dive = &entries.iter().find(|(n, _)| n == "dive").unwrap().1;
        assert_eq!(dive.short_cut, "Shift-L");
        assert_eq!(dive.args, vec!["$IMAGE"]);
        assert!(dive.background);

        let views: K9sViewsFile = crate::yaml::from_str_strict(
            "views:\n  v1/pods:\n    columns: [NAME, AGE]\n    jumps: {shift-p: {resource: deployments}, shift-s: services}\n",
        )
        .unwrap();
        let entries = views.into_entries();
        assert_eq!(entries[0].1.columns, vec!["NAME", "AGE"]);
        let jumps = entries[0].1.jumps.as_ref().unwrap();
        assert_eq!(jumps[0].1.target(), Some("deployments"), "{jumps:?}");
        assert_eq!(jumps[1].1.target(), Some("services"));

        let hotkeys: K9sHotkeysFile = crate::yaml::from_str_strict(
            "hotKeys:\n  view-secrets: {shortCut: Shift-Y, command: secrets}\n",
        )
        .unwrap();
        assert_eq!(
            hotkeys.into_entries()[0].1.short_cut.as_deref(),
            Some("Shift-Y")
        );

        let aliases: K9sAliasesFile =
            crate::yaml::from_str_strict("aliases:\n  dp: deployments\n  bad: 3\n").unwrap();
        let entries = aliases.into_entries();
        let get = |k: &str| entries.iter().find(|(n, _)| n == k).unwrap().1.as_deref();
        assert_eq!(get("dp"), Some("deployments"));
        assert_eq!(get("bad"), None);

        let ff: K9sFastForwardsFile =
            crate::yaml::from_str_strict("- {pod: web, local: 8080, remote: 80}\n").unwrap();
        assert_eq!(ff.into_specs()[0].local, Some(8080));
        let ff: K9sFastForwardsFile = crate::yaml::from_str_strict(
            "fastForwards:\n  - {service: api, local: 9000, remote: 90}\n",
        )
        .unwrap();
        assert_eq!(ff.into_specs()[0].service.as_deref(), Some("api"));

        let kb: K9sKeybindingsFile = crate::yaml::from_str_strict(
            "views:\n  all:\n    keyBindings:\n      quit: {key: ctrl-q}\n",
        )
        .unwrap();
        assert_eq!(
            kb.views.unwrap()[0].1.key_bindings.as_ref().unwrap()[0]
                .1
                .key(),
            Some("ctrl-q")
        );

        let skin: K9sSkinFile = crate::yaml::from_str_strict(
            "k9s:\n  body: {fgColor: '#fff', bgColor: '#000'}\n  frame: {status: {errorColor: '#f00'}}\n",
        )
        .unwrap()
        ;
        let skin = skin.into_skin();
        assert_eq!(skin.body.unwrap().bg_color.as_deref(), Some("#000"));
        assert_eq!(
            skin.frame.unwrap().status.unwrap().error_color.as_deref(),
            Some("#f00")
        );
    }

    #[test]
    fn chart_meta_and_release_round_trip() {
        let meta = ChartMeta::from_yaml(
            "apiVersion: v2\nname: app\nversion: 1.0\nappVersion: 16\nannotations: {fips: \"true\", n: 3}\ndependencies:\n  - {name: sub, version: 2.0, condition: sub.enabled, tags: [db]}\ncustom: kept\n",
        )
        .unwrap();
        assert_eq!(meta.name(), "app");
        assert_eq!(meta.version(), "1.0");
        assert_eq!(meta.app_version(), "16");
        assert_eq!(meta.annotations.get("n").map(String::as_str), Some("3"));
        assert_eq!(meta.dependencies[0].version.as_deref(), Some("2.0"));
        assert_eq!(meta.dependencies[0].tags, vec!["db"]);
        assert!(meta.extra.contains_key("custom"));
        // Non-map document: empty metadata, not an error.
        assert_eq!(
            ChartMeta::from_yaml("- just\n- a list\n").unwrap().name(),
            ""
        );
        assert!(ChartMeta::from_yaml("name: [unclosed\n").is_err());

        let stored = json!({"name":"rel","namespace":"ns","version":2,
            "info":{"status":"deployed","last_deployed":"2026-01-02T00:00:00Z","notes":"hi"},
            "chart":{"metadata":{"name":"app","version":"1.0"},"values":{"a":1},"templates":[]},
            "config":{"b":2},"manifest":"---\n","hooks":[{"name":"h","kind":"Job","path":"templates/h.yaml","manifest":"x","events":["pre-delete"],"weight":-5}]});
        let mut release = HelmRelease::parse(&stored);
        assert_eq!(release.name(), "rel");
        assert_eq!(release.version(), 2);
        assert_eq!(release.status(), "deployed");
        assert_eq!(release.hooks()[0].events, vec!["pre-delete"]);
        assert_eq!(release.chart_metadata().unwrap().name(), "app");
        release.set_status("superseded");
        let back = serde_json::to_value(&release).unwrap();
        assert_eq!(back["info"]["status"], "superseded");
        // Unknown real-Helm fields survive the round-trip.
        assert_eq!(back["info"]["notes"], "hi");
        assert_eq!(back["chart"]["templates"], json!([]));
        assert_eq!(back["config"], json!({"b": 2}));
        assert_eq!(back["hooks"][0]["weight"], -5);
    }

    #[test]
    fn krew_and_repo_files() {
        let plugin: KrewPlugin = crate::yaml::from_str(
            "apiVersion: krew.googlecontainertools.github.com/v1alpha2\nkind: Plugin\nmetadata: {name: ctx}\nspec:\n  version: v1.0.0\n  shortDescription: switch contexts\n  platforms:\n    - uri: https://example.com/ctx.tar.gz\n      sha256: abc\n      bin: kubectl-ctx\n      selector: {matchLabels: {os: linux, arch: amd64}}\n",
        )
        .unwrap();
        assert_eq!(plugin.name(), "ctx");
        assert_eq!(plugin.version(), "v1.0.0");
        assert_eq!(
            plugin.spec.platforms[0]
                .selector
                .as_ref()
                .unwrap()
                .match_labels
                .get("os")
                .and_then(|v| v.as_deref()),
            Some("linux")
        );
        let mut receipt: KrewReceipt = plugin;
        receipt.set_source_index("default");
        let text = crate::yaml::to_string(&receipt).unwrap();
        let back: KrewReceipt = crate::yaml::from_str(&text).unwrap();
        assert_eq!(back.source_index(), Some("default"));
        assert_eq!(back.spec.platforms[0].bin.as_deref(), Some("kubectl-ctx"));

        let repos: HelmRepositoriesFile =
            crate::yaml::from_str("apiVersion: \"\"\nrepositories: null\n").unwrap();
        assert!(repos.repositories.is_empty());
        let index: HelmIndex = crate::yaml::from_str(
            "entries:\n  app:\n    - {name: app, version: 1.0.0, appVersion: 16, urls: [https://example.com/app.tgz], digest: abc}\n",
        )
        .unwrap();
        let entry = &index.entries["app"][0];
        assert_eq!(entry.version.as_deref(), Some("1.0.0"));
        assert_eq!(entry.app_version.as_deref(), Some("16"));
        assert_eq!(entry.urls, vec!["https://example.com/app.tgz"]);
    }
}
