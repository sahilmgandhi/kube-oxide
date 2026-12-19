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
    // Raised from the library defaults (250k nodes / 1M events /
    // 1024 docs) for large manifests and values files, but not
    // unbounded: 50M nodes from a ~100 MB input expands to
    // gigabytes of Value. Alias/anchor/scalar-byte/depth caps
    // stay at the library defaults, which bound anchor-expansion
    // (billion-laughs) inputs.
    b.max_nodes = 10_000_000;
    b.max_events = 20_000_000;
    b.max_documents = 50_000;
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
        // Document-count bomb is capped.
        assert!(
            super::from_str_multiple::<serde_json::Value>(&"a: 1\n---\n".repeat(50_001)).is_err()
        );
        // Anchor-expansion (billion laughs) stays bounded.
        let bomb = "a: &a [\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\"]\n\
                     b: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]\n\
                     c: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]\n\
                     d: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]\n\
                     e: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d]\n\
                     f: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e]\n\
                     g: &g [*f,*f,*f,*f,*f,*f,*f,*f,*f]\n\
                     h: &h [*g,*g,*g,*g,*g,*g,*g,*g,*g]\n\
                     i: [*h,*h,*h,*h,*h,*h,*h,*h,*h]\n";
        assert!(super::from_str::<serde_json::Value>(bomb).is_err());
    }
}
