use super::*;

#[test]
fn split_truthy_and_printf() {
    assert_eq!(
        split_args("printf \"%s %s\" .x"),
        ["printf", "\"%s %s\"", ".x"]
    );
    assert_eq!(split_pipeline(".x | upper | quote").len(), 3);
    assert_eq!(split_pipeline("printf \"a|b\"").len(), 1);
    assert!(truthy(&json!("x")));
    assert!(!truthy(&json!("")));
    assert!(!truthy(&json!(0)));
    assert_eq!(printf("%s-%d", &[json!("web"), json!(3)]).unwrap(), "web-3");
    assert_eq!(b64_decode(&b64_encode(b"hello")), b"hello");
    // Fuzz regressions: huge width/precision and explicit index
    // must not panic or allocate unboundedly.
    assert!(printf("%99999999s", &[json!("a")]).is_err());
    assert_eq!(printf("%200000s", &[json!("a")]).unwrap().len(), 200_000);
    // Many wide verbs in one format string are total-capped.
    assert!(printf(&"%100000s".repeat(300), &vec![json!("a"); 300]).is_err());
    // Glob matching is not exponential in ** segments.
    assert!(!glob_match_path(
        "**/**/**/**/**/**/**/**/nomatch",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.txt"
    ));
    assert!(glob_match_path("**/*.yaml", "templates/cm.yaml"));
    assert!(glob_match_path("**/*.yaml", "cm.yaml"));
    assert!(glob_match_path("templates/*.yaml", "templates/cm.yaml"));
    assert!(!glob_match_path(
        "templates/*.yaml",
        "templates/sub/cm.yaml"
    ));
    assert!(glob_match_path("a/**/b", "a/b"));
    assert!(glob_match_path("a/**/b", "a/x/y/b"));
    assert!(printf("%.99999999f", &[json!(1.5)]).is_err());
    assert!(printf("%.99999999d", &[json!(1)]).is_err());
    let _ = printf("%[18446744073709551615]s %s", &[json!("a"), json!("b")]);
    // Absurd years must not overflow-panic in date formatting.
    let _ = format_go_date("2006-01-02 Mon", "9223372036854775807-01-01");
    let _ = format_go_date("2006", "999999999999999999");
}

#[test]
fn named_zone_conversion_with_dst() {
    if load_zone("America/New_York").is_none() {
        return; // no system zoneinfo on this machine
    }
    let fmt = |date: &str, zone: &str| {
        format_go_date(
            "2006-01-02 15:04 MST -07:00",
            &convert_date_zone(date, zone),
        )
    };
    // Winter/summer offsets and abbreviations.
    assert_eq!(
        fmt("2026-01-15T12:00:00Z", "America/New_York"),
        "2026-01-15 07:00 EST -05:00"
    );
    assert_eq!(
        fmt("2026-07-15T12:00:00Z", "America/New_York"),
        "2026-07-15 08:00 EDT -04:00"
    );
    assert_eq!(
        fmt("2026-01-15T12:00:00Z", "Asia/Kolkata"),
        "2026-01-15 17:30 IST +05:30"
    );
    assert_eq!(
        fmt("2026-01-15T12:00:00Z", "Europe/London"),
        "2026-01-15 12:00 GMT +00:00"
    );
    assert_eq!(
        fmt("2026-07-15T12:00:00Z", "Europe/London"),
        "2026-07-15 13:00 BST +01:00"
    );
    // Spring forward / fall back transition instants.
    assert_eq!(
        fmt("2026-03-08T06:30:00Z", "America/New_York"),
        "2026-03-08 01:30 EST -05:00"
    );
    assert_eq!(
        fmt("2026-03-08T07:30:00Z", "America/New_York"),
        "2026-03-08 03:30 EDT -04:00"
    );
    assert_eq!(
        fmt("2026-11-01T05:30:00Z", "America/New_York"),
        "2026-11-01 01:30 EDT -04:00"
    );
    assert_eq!(
        fmt("2026-11-01T06:30:00Z", "America/New_York"),
        "2026-11-01 01:30 EST -05:00"
    );
    // Beyond the explicit transition table (~2037) the POSIX
    // footer rules take over, southern hemisphere included.
    assert_eq!(
        fmt("2045-07-15T12:00:00Z", "America/New_York"),
        "2045-07-15 08:00 EDT -04:00"
    );
    assert_eq!(
        fmt("2045-01-15T12:00:00Z", "Australia/Sydney"),
        "2045-01-15 23:00 AEDT +11:00"
    );
    assert_eq!(
        fmt("2045-07-15T12:00:00Z", "Australia/Sydney"),
        "2045-07-15 22:00 AEST +10:00"
    );
    // Date-line crossing for htmlDateInZone-style use.
    assert_eq!(
        format_go_date(
            "2006-01-02",
            &convert_date_zone("2026-01-01T02:00:00Z", "America/New_York")
        ),
        "2025-12-31"
    );
    assert_eq!(
        format_go_date(
            "2006-01-02",
            &convert_date_zone("2026-01-01T20:00:00Z", "Asia/Kolkata")
        ),
        "2026-01-02"
    );
    // Unknown / traversal zone names fall back to UTC
    // (sprig behavior), never to a filesystem escape.
    assert_eq!(
        fmt("2026-07-15T12:00:00Z", "No/Such_Zone"),
        "2026-07-15 12:00 UTC +00:00"
    );
    assert_eq!(
        fmt("2026-07-15T12:00:00Z", "../../etc/passwd"),
        "2026-07-15 12:00 UTC +00:00"
    );
    // Numeric abbreviation zones round-trip through MST.
    assert_eq!(
        fmt("2026-07-15T12:00:00Z", "Europe/Istanbul"),
        "2026-07-15 15:00 +03 +03:00"
    );
    // Non-UTC input offsets convert by instant, not wall time.
    assert_eq!(
        fmt("2026-07-15T12:00:00+05:30", "America/New_York"),
        "2026-07-15 02:30 EDT -04:00"
    );
}
