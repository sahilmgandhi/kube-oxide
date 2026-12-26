use super::*;

#[test]
fn timeout_flag_defaults() {
    let opts = GlobalOpts::default();
    assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
    assert_eq!(
        parse_timeout_flag(&opts, Some(5.0)).unwrap(),
        Some(std::time::Duration::from_secs(5))
    );
    // Non-positive default means "no timeout", not an error.
    assert_eq!(parse_timeout_flag(&opts, Some(0.0)).unwrap(), None);
}
