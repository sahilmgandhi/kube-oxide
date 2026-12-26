//! Helm OCI URL/ref validation tests (split from tests.rs, #87).

use super::super::*;

#[test]
fn oci_url_validation() {
    oci_url_ssrf_shapes();
    oci_realm_trust();
}

fn oci_url_ssrf_shapes() {
    assert!(oci_validate_url("https://registry.example.com/v2/", false).is_ok());
    assert!(oci_validate_url("http://registry.example.com/v2/", false).is_err());
    assert!(oci_validate_url("file:///etc/passwd", false).is_err());
    assert!(oci_validate_url("https://169.254.169.254/latest/", false).is_err());
    assert!(oci_validate_url("http://localhost:5000/v2/", true).is_ok());
    // #70 SSRF bypass shapes.
    for bad in [
        "https://[::1]/v2/",
        "https://[::1]:5000/v2/",
        "https://LOCALHOST/v2/",
        "https://Metadata.Google.Internal/v2/",
        "https://x@169.254.169.254/v2/",
        "https://127.0.0.1#x",
        "https://localhost./v2/",
        "https://0.0.0.0/v2/",
        "https://127.0.0.2/v2/",
        "https://169.254.170.2/v2/",
        "https://[fd00:ec2::254]/v2/",
        "https://[::ffff:127.0.0.1]/v2/",
        "https://[fe80::1]/v2/",
        "https://%31%32%37.0.0.1/v2/",
    ] {
        assert!(oci_validate_url(bad, false).is_err(), "{bad}");
    }
    assert!(oci_validate_url("https://auth.docker.io/token", false).is_ok());
    // #80 non-dotted-decimal IPv4 (inet_aton) bypasses.
    for bad in [
        "https://2130706433/v2/",
        "https://0x7f000001/v2/",
        "https://0177.0.0.1/v2/",
        "https://127.1/v2/",
        "https://0/v2/",
        "https://0xa9fea9fe/latest/",
        "https://2852039166/latest/",
        "https://169.254.43518/latest/",
    ] {
        assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
    }
    // #80 plain_http still blocks IMDS/link-local/metadata, but
    // allows a local registry.
    for bad in [
        "http://169.254.169.254/latest/",
        "http://169.254.170.2/",
        "http://[fd00:ec2::254]/",
        "http://[fe80::1]/",
        "http://metadata.google.internal/",
    ] {
        assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
    }
    assert!(oci_validate_url("http://127.0.0.1:5000/v2/", true).is_ok());
    assert!(oci_validate_url("https://8.8.8.8/v2/", false).is_ok());
    // Private/ULA/CGNAT literals are internal too: previously
    // only loopback/link-local were listed here, and the HTTP
    // layer then skipped DNS vetting for literal internal
    // hosts, so a realm/redirect could reach the LAN.
    for bad in [
        "https://192.168.1.1/v2/",
        "https://10.0.0.5/v2/",
        "https://172.16.0.9/v2/",
        "https://100.64.0.1/v2/",
        "https://[fd00::1]/v2/",
        "https://[::ffff:192.168.1.1]/v2/",
        "https://0X7f000001/v2/",
    ] {
        assert!(oci_validate_url(bad, false).is_err(), "{bad}");
    }
}

fn oci_realm_trust() {
    // #70 realm trust.
    assert!(oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io/token"
    ));
    assert!(oci_realm_trusted("ghcr.io", "https://ghcr.io/token"));
    assert!(!oci_realm_trusted(
        "ghcr.io",
        "https://evil.example.com/token"
    ));
    assert!(!oci_realm_trusted(
        "registry.foo.co.uk",
        "https://auth.evil.co.uk/token"
    ));
    assert!(!oci_realm_trusted(
        "10.0.0.1:5000",
        "https://10.0.0.2/token"
    ));
    // #80 multi-tenant suffixes: sibling tenant is not trusted,
    // exact host is.
    for (registry, realm) in [
        ("myreg.azurecr.io", "https://evil.azurecr.io/token"),
        (
            "1234.dkr.ecr.us-east-1.amazonaws.com",
            "https://evil.amazonaws.com/token",
        ),
        ("us-docker.pkg.dev", "https://evil.pkg.dev/token"),
        ("gcr.io", "https://evil.gcr.io/token"),
        ("iad.ocir.io", "https://evil.ocir.io/token"),
    ] {
        assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
    }
    assert!(oci_realm_trusted(
        "myreg.azurecr.io",
        "https://myreg.azurecr.io/token"
    ));
    // Same domain, different port: a different service must
    // not receive registry credentials.
    assert!(!oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io:8443/token"
    ));
    assert!(oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io:443/token"
    ));
    assert!(!oci_realm_trusted(
        "registry.example.com:5000",
        "https://auth.example.com/token"
    ));
    assert!(oci_realm_trusted(
        "registry.example.com:5000",
        "https://auth.example.com:5000/token"
    ));
    assert!(!oci_realm_trusted(
        "localhost:5000",
        "http://localhost:2375/token"
    ));
    // #80 challenge fields match only at parameter boundaries.
    assert_eq!(
        oci_challenge_field(
            "Bearer xrealm=\"https://evil.example.com\", realm=\"https://auth.example.com\"",
            "realm"
        )
        .as_deref(),
        Some("https://auth.example.com")
    );
    assert_eq!(
        oci_challenge_field("Bearer realm = \"https://a.example.com\"", "realm").as_deref(),
        Some("https://a.example.com")
    );
}

#[test]
fn oci_ref_parsing() {
    let r = parse_oci_ref("oci://registry-1.docker.io/bitnamicharts/redis:20.0.0").unwrap();
    assert_eq!(r.host, "registry-1.docker.io");
    assert_eq!(r.repository, "bitnamicharts/redis");
    assert_eq!(r.reference.as_deref(), Some("20.0.0"));
    let r = parse_oci_ref("oci://localhost:5000/charts/web").unwrap();
    assert_eq!(r.host, "localhost:5000");
    assert_eq!(r.repository, "charts/web");
    assert_eq!(r.reference, None);
    let digest = format!("sha256:{}", "a".repeat(64));
    let r = parse_oci_ref(&format!("oci://ghcr.io/foo/bar@{digest}")).unwrap();
    assert_eq!(r.reference.as_deref(), Some(digest.as_str()));
    assert!(parse_oci_ref("oci://ghcr.io/Foo/Bar").is_err());
    assert!(parse_oci_ref("oci://ghcr.io").is_err());
    // Repository/tag/digest are interpolated into request
    // paths with credentials attached: traversal and query
    // injection shapes must not parse.
    for bad in [
        "oci://ghcr.io/../../admin",
        "oci://ghcr.io/foo/../bar",
        "oci://ghcr.io/foo//bar",
        "oci://ghcr.io/foo/bar:../../tags",
        "oci://ghcr.io/foo/bar:v1?x=1",
        "oci://ghcr.io/foo/bar@sha256:../../blobs",
        "oci://ghcr.io/foo/bar@sha256:abc123",
        "oci://user@ghcr.io/foo/bar",
        "oci://ghcr.io:badport/foo/bar",
    ] {
        assert!(parse_oci_ref(bad).is_err(), "{bad}");
    }
    // Query escaping is over UTF-8 bytes, not codepoints.
    assert_eq!(url_query_escape("a é/"), "a%20%C3%A9%2F");
    // Challenge params: case-insensitive names, and a quoted
    // value containing `realm="..."` must not spoof the field.
    assert_eq!(
        oci_challenge_field("Bearer Realm=\"https://auth.example.com\"", "realm").as_deref(),
        Some("https://auth.example.com")
    );
    assert_eq!(
        oci_challenge_field(
            "Bearer error=\"x realm=\\\"https://evil.example.com\\\"\", realm=\"https://auth.example.com\"",
            "realm"
        )
        .as_deref(),
        Some("https://auth.example.com")
    );
}
