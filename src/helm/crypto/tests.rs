use super::*;

#[test]
fn semver_hashes_and_release_payload_roundtrip() {
    assert_eq!(parse_semver("v1.2.3"), (1, 2, 3));
    assert!(semver_satisfies(">=1.2.0,<2.0.0", "1.5.0"));
    assert!(!semver_satisfies("^1.2.0", "2.0.0"));
    // Absurd version components must not overflow-panic.
    let _ = semver_satisfies("18446744073709551615.0.0", "1.0.0");
    let _ = semver_satisfies("^18446744073709551615.0.0", "1.0.0");
    let _ = semver_satisfies("~1.18446744073709551615.0", "1.0.0");
    assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    let release = json!({"name": "web", "version": 3});
    assert_eq!(
        decode_release_payload(&release_payload(&release)),
        Some(release)
    );
}

#[test]
#[cfg(not(feature = "fips"))]
fn apr1_bcrypt_and_htpasswd() {
    // openssl passwd -apr1 -salt AbCdEfGh password
    assert_eq!(
        apr1_hash("password", "AbCdEfGh"),
        "$apr1$AbCdEfGh$7Pvswp/CgsZ.k06PTHHjr/"
    );
    // Long password (alt-digest tiling) and salt truncation:
    // openssl passwd -apr1 -salt 12345678 <80 x 'a'>
    assert_eq!(
        apr1_hash(&"a".repeat(80), "123456789"),
        apr1_hash(&"a".repeat(80), "12345678")
    );
    // External bcrypt vector (crypt_blowfish suite).
    assert!(matches!(
        bcrypt::verify(
            "U*U",
            "$2a$05$CCCCCCCCCCCCCCCCCCCCC.E5YPO9kmyuRGyh0XouQYb4YMJKvyOeW"
        ),
        Ok(true)
    ));
    let hash = bcrypt_hash("s3cret").unwrap();
    assert!(hash.starts_with("$2a$10$"), "{hash}");
    assert_eq!(hash.len(), 60);
    assert!(matches!(bcrypt::verify("s3cret", &hash), Ok(true)));
    assert!(matches!(bcrypt::verify("wrong", &hash), Ok(false)));
    // Sprig returns an error string over 72 bytes.
    assert!(
        bcrypt_hash(&"x".repeat(73))
            .unwrap()
            .starts_with("failed to encrypt string with bcrypt:")
    );
    // htpasswd defaults to bcrypt like sprig/Helm; sha and
    // apr1 are selectable algorithms.
    let entry = htpasswd_entry("alice", "password", "").unwrap();
    assert!(entry.starts_with("alice:$2a$10$"), "{entry}");
    assert_eq!(
        htpasswd_entry("alice", "password", "sha").unwrap(),
        "alice:{SHA}W6ph5Mm5Pz8GgiULbPgzG37mj9g="
    );
    let entry = htpasswd_entry("alice", "password", "apr1").unwrap();
    assert!(entry.starts_with("alice:$apr1$"), "{entry}");
    assert_eq!(entry.len(), "alice:$apr1$".len() + 8 + 1 + 22);
    assert_eq!(
        htpasswd_entry("a:b", "password", "").unwrap(),
        "invalid username: a:b"
    );
    // >72-byte htpasswd: error string, no username prefix.
    let entry = htpasswd_entry("alice", &"x".repeat(73), "").unwrap();
    assert!(
        entry.starts_with("failed to encrypt string with bcrypt:"),
        "{entry}"
    );
    // Multi-block PEM: EC PARAMETERS must not corrupt the key.
    let key = gen_private_key("ecdsa").unwrap();
    let combined = format!(
        "-----BEGIN EC PARAMETERS-----\nBggqhkjOPQMBBw==\n-----END EC PARAMETERS-----\n{key}"
    );
    assert!(key_pair_from_pem(&combined).is_ok());
    assert_eq!(
        normalize_private_key_pem(&combined).unwrap(),
        normalize_private_key_pem(&key).unwrap()
    );
}
#[test]
#[cfg(not(feature = "fips"))]
fn scrypt_rfc7914_and_derive_password_vector() {
    // RFC 7914 section 12: scrypt("", "", 16, 1, 1, 64).
    let dk = scrypt(b"", b"", 16, 1, 1, 64);
    let hex: String = dk.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "77d6576238657b203b19ca42c18a0497f16b4844e3074ae8dfdffa3fede21442\
         fcd0069ded0948f8326a753a0fc81f17e8d3e0fb2e0d3628cf35e20c38d18906"
    );
    // Sprig's documented derivePassword example (#19).
    assert_eq!(
        derive_password(1, "long", "password", "user", "example.com").unwrap(),
        "ZedaFaxcZaso9*"
    );
    // Determinism, counter sensitivity, and template classes.
    for (kind, len) in [
        ("maximum", 20),
        ("long", 14),
        ("medium", 8),
        ("basic", 8),
        ("short", 4),
        ("pin", 4),
        ("name", 8),
        ("phrase", 18), // seed 7 picks the 18-char template
    ] {
        // Lengths/classes via a fixed seed: full scrypt per
        // type would make this test minutes long in debug.
        let a = render_master_password(&[7u8; 32], master_password_templates(kind));
        assert_eq!(a.chars().count(), len, "{kind}: {a}");
    }
    let pin = derive_password(1, "pin", "password", "user", "example.com").unwrap();
    assert!(pin.chars().all(|c| c.is_ascii_digit()), "{pin}");
    assert_ne!(
        derive_password(1, "long", "password", "user", "example.com").unwrap(),
        derive_password(2, "long", "password", "user", "example.com").unwrap()
    );
    // #131 maximum template 'x' charset (Sprig vector).
    assert_eq!(
        derive_password(1, "maximum", "secret", "user", "example.com").unwrap(),
        "o4$eWXtJieZ#%UQyhThd"
    );
    assert!(derive_password(1, "bogus", "p", "u", "s").is_err());
    assert!(derive_password(0, "long", "p", "u", "s").is_err());
}

#[test]
fn valid_semver_accepts_prerelease_and_build() {
    // #114: helm lint must accept prerelease versions.
    for ok in ["1.0.0", "1.0.0-alpha.1", "v1.2.3+build.5", "0.1.0-rc.1+001"] {
        assert!(valid_semver(ok), "{ok}");
    }
    for bad in ["1.0", "01.0.0", "1.0.0-01", "1.0.0-", "a.b.c", ""] {
        assert!(!valid_semver(bad), "{bad}");
    }
}
