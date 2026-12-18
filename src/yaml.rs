//! Shared YAML parse/serialize options (#77).
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_saphyr::{Budget, DuplicateKeyPolicy, Options, SerializerOptions};

fn options(strict_booleans: bool) -> Options {
    let mut o = Options::default();
    o.legacy_octal_numbers = true;
    o.duplicate_keys = DuplicateKeyPolicy::LastWins;
    o.strict_booleans = strict_booleans;
    let mut b = Budget::default();
    b.max_nodes = 50_000_000;
    b.max_events = 100_000_000;
    b.max_documents = 100_000;
    o.budget = Some(b);
    o
}

pub fn from_str<T: DeserializeOwned>(s: &str) -> Result<T, serde_saphyr::Error> {
    serde_saphyr::from_str_with_options(s, options(false))
}
/// k9s config: y/n stay strings.
pub fn from_str_strict<T: DeserializeOwned>(s: &str) -> Result<T, serde_saphyr::Error> {
    serde_saphyr::from_str_with_options(s, options(true))
}
pub fn from_str_multiple<T: DeserializeOwned>(s: &str) -> Result<Vec<T>, serde_saphyr::Error> {
    serde_saphyr::from_str_multiple_with_options(s, options(false))
}
pub fn to_string<T: Serialize>(v: &T) -> Result<String, serde_saphyr::SerializeError> {
    let mut o = SerializerOptions::default();
    o.prefer_block_scalars = false;
    serde_saphyr::to_string_with_options(v, o)
}

#[cfg(test)]
mod tests {
    #[test]
    fn issue77_yaml_options() {
        let v: serde_json::Value = super::from_str("defaultMode: 0644\n").unwrap();
        assert_eq!(v["defaultMode"], 420);
        let v: serde_json::Value = super::from_str("a: 1\na: 2\n").unwrap();
        assert_eq!(v["a"], 2);
        let v: serde_json::Value = super::from_str_strict("shortCut: y\n").unwrap();
        assert_eq!(v["shortCut"], "y");
        let long = "x".repeat(90);
        let s = super::to_string(&serde_json::json!(long)).unwrap();
        assert!(!s.contains(">-"), "{s}");
        let docs: Vec<serde_json::Value> =
            super::from_str_multiple(&"a: 1\n---\n".repeat(1030)).unwrap();
        assert_eq!(docs.len(), 1030);
    }
}
