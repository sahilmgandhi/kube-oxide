use super::*;

/// The lenient visitors below each accept one JSON shape and
/// read every other shape as a default. This expands the
/// ignore-and-return-default `visit_*` methods for the listed
/// shapes (`seq`/`map` drain first, so a streaming deserializer
/// stays in sync); each visitor writes only its meaningful one.
macro_rules! lenient_ignore {
    ($default:expr; $($kind:ident),+ $(,)?) => {
        $(lenient_ignore!(@$kind, $default);)+
    };
    (@bool, $default:expr) => {
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@i64, $default:expr) => {
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@u64, $default:expr) => {
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@f64, $default:expr) => {
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@str, $default:expr) => {
        fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@none, $default:expr) => {
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@unit, $default:expr) => {
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok($default)
        }
    };
    (@seq, $default:expr) => {
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok($default)
        }
    };
    (@map, $default:expr) => {
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok($default)
        }
    };
}

pub(crate) struct OptStrVisitor;

impl<'de> Visitor<'de> for OptStrVisitor {
    type Value = Option<&'de str>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an optional string")
    }
    lenient_ignore!(None; bool, i64, u64, f64, none, unit, seq, map);
    fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(Some(v))
    }
}

pub(crate) fn de_borrowed_opt_str<'de: 'a, 'a, D>(d: D) -> Result<Option<&'a str>, D::Error>
where
    D: Deserializer<'de>,
{
    d.deserialize_any(OptStrVisitor)
}

macro_rules! borrowed_num {
    ($name:ident, $ty:ty, $visit_i64:expr, $visit_u64:expr) => {
        pub(crate) fn $name<'de, D>(d: D) -> Result<Option<$ty>, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Option<$ty>;
                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("an optional number")
                }
                lenient_ignore!(None; bool, f64, str, none, unit, seq, map);
                fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                    Ok(($visit_i64)(v))
                }
                fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                    Ok(($visit_u64)(v))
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

pub(crate) fn de_borrowed_bool_default<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a bool")
        }
        lenient_ignore!(false; i64, u64, f64, str, none, unit, seq, map);
        fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }
    }
    d.deserialize_any(V)
}

/// One lenient element: a map deserializes as `T`, anything else
/// (or a map `T` rejects) becomes `T::default()`, so one bad
/// entry never sinks the list. Sound for `&Value` input, where
/// abandoning a half-read map cannot desync a stream.
pub(crate) struct LenientElem<T>(pub(crate) T);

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
            lenient_ignore!(LenientElem(T::default()); bool, i64, u64, f64, str, none, unit, seq);
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                Ok(LenientElem(
                    T::deserialize(de::value::MapAccessDeserializer::new(map)).unwrap_or_default(),
                ))
            }
        }
        d.deserialize_any(V(std::marker::PhantomData))
    }
}

pub(crate) fn de_borrowed_struct_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(LenientElem::<T>::deserialize(d)?.0)
}

pub(crate) fn de_borrowed_opt_struct<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    // Null/wrong-typed reads as the default struct; callers only
    // read fields off it, which are then absent — same result
    // as the old pointer chain returning None.
    Ok(Some(de_borrowed_struct_default(d)?))
}

pub(crate) fn de_borrowed_lenient_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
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
        lenient_ignore!(Vec::new(); bool, i64, u64, f64, str, none, unit, map);
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element::<LenientElem<T>>()? {
                out.push(elem.0);
            }
            Ok(out)
        }
    }
    d.deserialize_any(V(std::marker::PhantomData))
}

pub(crate) fn de_borrowed_opt_lenient_vec<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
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
        lenient_ignore!(None; bool, i64, u64, f64, str, none, unit, map);
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element::<LenientElem<T>>()? {
                out.push(elem.0);
            }
            Ok(Some(out))
        }
    }
    d.deserialize_any(V(std::marker::PhantomData))
}

pub(crate) fn de_borrowed_str_vec<'de: 'a, 'a, D>(d: D) -> Result<Vec<&'a str>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Vec<&'de str>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of strings")
        }
        lenient_ignore!(Vec::new(); bool, i64, u64, f64, str, none, unit, map);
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
    }
    d.deserialize_any(V)
}

macro_rules! parse_or_default {
    ($ty:ident) => {
        impl<'a> $ty<'a> {
            pub fn parse(v: &'a Value) -> Self {
                Self::deserialize(v).unwrap_or_default()
            }
        }
    };
}

pub(crate) struct BorrowedOptStr<'a>(pub(crate) Option<&'a str>);

impl<'de: 'a, 'a> Deserialize<'de> for BorrowedOptStr<'a> {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(BorrowedOptStr(de_borrowed_opt_str(d)?))
    }
}

/// A Kubernetes quantity / int-or-string as written: text stays
/// text, anything else is kept verbatim (describe stringifies
/// numbers; arithmetic callers historically accepted only text
/// in some paths and numbers in others).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QuantityValue {
    Text(String),
    Other(Value),
}

impl Default for QuantityValue {
    fn default() -> Self {
        QuantityValue::Other(Value::Null)
    }
}

pub(crate) fn de_present_quantity<'de, D>(d: D) -> Result<Option<QuantityValue>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(match Value::deserialize(d)? {
        Value::String(s) => QuantityValue::Text(s),
        other => QuantityValue::Other(other),
    }))
}

impl QuantityValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            QuantityValue::Text(s) => Some(s),
            QuantityValue::Other(_) => None,
        }
    }
    pub fn render(&self) -> String {
        match self {
            QuantityValue::Text(s) => s.clone(),
            QuantityValue::Other(v) => v.to_string(),
        }
    }
}

/// Presence-aware quantity map (node capacity/allocatable):
/// absent/wrong-typed reads `None`.
pub(crate) fn de_opt_quantity_map<'de, D>(
    d: D,
) -> Result<Option<BTreeMap<String, QuantityValue>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(d)? {
        Value::Object(map) => Some(
            map.into_iter()
                .map(|(k, v)| {
                    let v = match v {
                        Value::String(s) => QuantityValue::Text(s),
                        other => QuantityValue::Other(other),
                    };
                    (k, v)
                })
                .collect(),
        ),
        _ => None,
    })
}

// ---------- core Kubernetes projections (borrowed) ----------
