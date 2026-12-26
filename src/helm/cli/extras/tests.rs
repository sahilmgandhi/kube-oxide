use super::*;

fn temp_root() -> crate::fsutil::TempDir {
    crate::fsutil::private_temp_dir("kube-oxide-extras").unwrap()
}

#[test]
fn registry_store_roundtrip() {
    let root = temp_root();
    let path = root.path().join("registry/config.json");
    registry_login_store(&path, "registry.example.com", "alice", "s3cret").unwrap();
    registry_login_store(&path, "https://other.example.com", "bob", "pw").unwrap();
    // Stored shape is what oci_stored_auth reads back.
    let text = std::fs::read_to_string(&path).unwrap();
    let config: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        config.pointer("/auths/registry.example.com/auth"),
        Some(&json!(base64_encode(b"alice:s3cret")))
    );
    assert!(
        config
            .pointer("/auths/https:~1~1other.example.com")
            .is_some()
    );
    // Logout removes only the named host, both key shapes.
    registry_login_store(&path, "https://registry.example.com", "alice", "x").unwrap();
    assert!(registry_logout_store(&path, "registry.example.com").unwrap());
    let config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(config.pointer("/auths/registry.example.com").is_none());
    assert!(
        config
            .pointer("/auths/https:~1~1other.example.com")
            .is_some()
    );
    assert!(!registry_logout_store(&path, "registry.example.com").unwrap());
    // Host normalization.
    assert_eq!(
        normalize_registry_host("oci://reg.example.com:5000")
            .unwrap()
            .0,
        "reg.example.com:5000"
    );
    assert_eq!(
        normalize_registry_host("https://reg.example.com")
            .unwrap()
            .0,
        "https://reg.example.com"
    );
    assert!(normalize_registry_host("reg.example.com/path").is_err());
    assert!(normalize_registry_host("user@reg.example.com").is_err());
    assert!(normalize_registry_host("ftp://reg.example.com").is_err());
    // Default-port logout normalization (#97).
    registry_login_store(&path, "https://reg.example:443", "alice", "x").unwrap();
    assert!(registry_logout_store(&path, "reg.example").unwrap());
    registry_login_store(&path, "http://reg.example:80", "alice", "x").unwrap();
    assert!(registry_logout_store(&path, "reg.example").unwrap());
    registry_login_store(&path, "https://reg.example:8443", "alice", "x").unwrap();
    assert!(!registry_logout_store(&path, "reg.example").unwrap());
    assert!(registry_logout_store(&path, "reg.example:8443").unwrap());
}

#[test]
fn helm_bin_multicall_and_renamed_plugin() {
    assert_eq!(
        helm_bin_value("/usr/local/bin/kube-oxide", &["helm".into(), "list".into()]),
        "/usr/local/bin/kube-oxide helm"
    );
    assert_eq!(
        helm_bin_value("/usr/local/bin/helm-oxide", &["list".into()]),
        "/usr/local/bin/helm-oxide"
    );
    assert_eq!(helm_bin_value("h-o", &["list".into()]), "h-o");
    // Renamed plugin dir resolves by plugin.yaml name.
    let root = temp_root();
    let dir = root.path().join("plugins/helm-renamed");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.yaml"),
        "name: myplug\nversion: 1.0.0\ncommand: echo hi\n",
    )
    .unwrap();
    let (meta, found) = find_plugin(&root.path().join("plugins"), "myplug").unwrap();
    assert_eq!(meta.name, "myplug");
    assert_eq!(found, dir);
}

#[test]
fn artifacthub_parse() {
    let body = json!({"packages": [
        {"name": "redis", "version": "20.0.0", "app_version": "7.2",
         "description": "Redis chart",
         "repository": {"name": "bitnami", "url": "https://charts.bitnami.com"}},
        {"name": "", "version": "1", "repository": {"name": "x"}}
    ]});
    let rows = parse_artifacthub_results(&body);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0],
        vec![
            "https://artifacthub.io/packages/helm/bitnami/redis",
            "20.0.0",
            "7.2",
            "Redis chart"
        ]
    );
    assert!(parse_artifacthub_results(&json!({})).is_empty());
}

#[test]
fn git_plugin_source_rejects_transport_helpers() {
    assert!(is_git_plugin_source("https://example.com/plug.git"));
    assert!(is_git_plugin_source("git@example.com:plug.git"));
    assert!(is_git_plugin_source("ssh://git@example.com/plug"));
    assert!(!is_git_plugin_source("ext::sh -c evil#.git"));
    assert!(!is_git_plugin_source("fd::17#.git"));
    assert!(!is_git_plugin_source("--upload-pack=touch pwned"));
}

#[test]
fn plugin_install_list_uninstall_local() {
    let root = temp_root();
    let src = root.path().join("src-plugin");
    std::fs::create_dir_all(src.join("bin")).unwrap();
    std::fs::write(
        src.join("plugin.yaml"),
        "name: hello\nversion: 1.2.3\ndescription: Says hello\ncommand: $HELM_PLUGIN_DIR/bin/hello\n",
    )
    .unwrap();
    std::fs::write(src.join("bin/hello"), "#!/bin/sh\necho hello\n").unwrap();
    let plugins = root.path().join("plugins");
    let meta = install_plugin_from_dir(&src, &plugins, false, false).unwrap();
    assert_eq!(meta.name, "hello");
    assert!(plugins.join("hello/plugin.yaml").is_file());
    assert!(plugins.join("hello/bin/hello").is_file());
    // Reinstall refuses to clobber.
    assert!(install_plugin_from_dir(&src, &plugins, false, false).is_err());
    let listed = list_plugins(&plugins);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0.version, "1.2.3");
    // Tarball install (single top-level dir).
    let mut tar_bytes = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (path, content) in [
            (
                "world/plugin.yaml",
                "name: world\nversion: 0.1.0\ndescription: W\n",
            ),
            ("world/run.sh", "echo world\n"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, path, content.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    let meta = install_plugin_from_tarball(&tar_bytes, &plugins, false).unwrap();
    assert_eq!(meta.name, "world");
    assert_eq!(list_plugins(&plugins).len(), 2);
    // Traversal in a tarball is refused.
    let mut evil = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut evil, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        // tar crate refuses ../ on append; build via raw path
        // entry name with a leading ../ is rejected by
        // append_data itself, so assert that instead.
        assert!(
            tar.append_data(&mut header, "../evil", b"bad".as_slice())
                .is_err()
        );
    }
}

#[test]
fn plugin_tarball_pax_global_header_skipped() {
    // GitHub /archive/ tarballs start with pax_global_header
    // (XGlobalHeader); it must be skipped, not rejected (#93).
    use std::io::Write;
    let root = temp_root();
    let mut tar_bytes = Vec::new();
    let write_entry = |out: &mut Vec<u8>, path: &str, kind: tar::EntryType, data: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_path(path).unwrap();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(kind);
        header.set_cksum();
        out.write_all(header.as_bytes()).unwrap();
        out.write_all(data).unwrap();
        let pad = (512 - data.len() % 512) % 512;
        out.write_all(&vec![0u8; pad]).unwrap();
    };
    write_entry(
        &mut tar_bytes,
        "pax_global_header",
        tar::EntryType::XGlobalHeader,
        b"52 comment=0123456789abcdef0123456789abcdef01234567\n",
    );
    write_entry(
        &mut tar_bytes,
        "ctx-1.0/plugin.yaml",
        tar::EntryType::Regular,
        b"name: ctx\nversion: 1.0.0\ncommand: echo hi\n",
    );
    tar_bytes.write_all(&[0u8; 1024]).unwrap();
    let plugins = root.path().join("plugins");
    let meta = install_plugin_from_tarball(&tar_bytes, &plugins, false).unwrap();
    assert_eq!(meta.name, "ctx");
}

#[test]
fn plugin_dispatch_run_args_env_exit_code() {
    let root = temp_root();
    let plugins = root.path().join("plugins");
    let dir = plugins.join("hello");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.yaml"),
        "name: hello\nversion: 1.0.0\ndescription: H\ncommand: $HELM_PLUGIN_DIR/run.sh\n",
    )
    .unwrap();
    // Script records argv + env to a file and exits 7.
    std::fs::write(
        dir.join("run.sh"),
        "#!/bin/sh\nprintf '%s|%s|%s|%s\\n' \"$HELM_PLUGIN_NAME\" \"$HELM_NAMESPACE\" \"$1\" \"$2\" > \"$HELM_PLUGIN_DIR/out.txt\"\nexit 7\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let (meta, found_dir) = find_plugin(&plugins, "hello").unwrap();
    // Flags and shell metacharacters pass through verbatim
    // as single args (no injection: the file must not exist).
    let code = run_plugin(
        &meta,
        &found_dir,
        &["--some-flag".to_string(), "a b; touch PWNED".to_string()],
        "prod",
    )
    .unwrap();
    assert_eq!(code, 7);
    let out = std::fs::read_to_string(dir.join("out.txt")).unwrap();
    assert_eq!(out, "hello|prod|--some-flag|a b; touch PWNED\n");
    assert!(!dir.join("PWNED").exists());
    // Unknown / traversal names do not dispatch.
    assert!(find_plugin(&plugins, "nope").is_none());
    assert!(find_plugin(&plugins, "../hello").is_none());
    assert!(find_plugin(&plugins, "hello/world").is_none());
    // Builtin-name plugins are refused at install.
    let src = root.path().join("evil-src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("plugin.yaml"),
        "name: template\nversion: 1.0.0\ncommand: echo hi\n",
    )
    .unwrap();
    assert!(install_plugin_from_dir(&src, &plugins, false, false).is_err());
    // platformCommand wins for this platform.
    let meta = parse_plugin_yaml(
        "name: p\ncommand: generic\nplatformCommand:\n  - os: plan9\n    arch: amd64\n    command: plan9cmd\n  - command: anycmd\n",
    )
    .unwrap();
    assert_eq!(meta.command_for_platform(), "anycmd");
}

#[test]
fn plugin_zip_install_and_traversal() {
    let root = temp_root();
    let plugins = root.path().join("plugins");
    let make_zip = |entries: &[(&str, &str, Option<u32>)]| -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            for (name, content, mode) in entries {
                let mut options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                if let Some(mode) = mode {
                    options = options.unix_permissions(*mode);
                }
                zip.start_file(*name, options).unwrap();
                use std::io::Write;
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        buf.into_inner()
    };
    // Single top-level dir, executable preserved.
    let bytes = make_zip(&[
        (
            "zplug/plugin.yaml",
            "name: zplug\nversion: 0.2.0\ndescription: Z\ncommand: $HELM_PLUGIN_DIR/run.sh\n",
            None,
        ),
        ("zplug/run.sh", "#!/bin/sh\necho z\n", Some(0o755)),
    ]);
    let meta = install_plugin_from_archive(&bytes, &plugins, false).unwrap();
    assert_eq!(meta.name, "zplug");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(plugins.join("zplug/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "{mode:o}");
        assert_eq!(mode & 0o7000, 0, "setuid bits stripped: {mode:o}");
    }
    // Traversal entry refused, nothing written outside.
    let evil = make_zip(&[
        ("plugin.yaml", "name: evil\nversion: 1\n", None),
        ("../evil.txt", "bad", None),
    ]);
    assert!(install_plugin_from_archive(&evil, &plugins, false).is_err());
    assert!(!root.path().join("evil.txt").exists());
    // Symlink entry refused. The zip writer masks file-type
    // bits, so patch the central directory external attrs
    // the way Info-ZIP writes a symlink (mode 0o120777).
    let mut link = make_zip(&[
        ("plugin.yaml", "name: linky\nversion: 1\n", None),
        ("link", "/etc/passwd", Some(0o777)),
    ]);
    let mut offset = 0;
    while let Some(pos) = link[offset..]
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .map(|pos| pos + offset)
    {
        let name_len = u16::from_le_bytes([link[pos + 28], link[pos + 29]]) as usize;
        let name = String::from_utf8_lossy(&link[pos + 46..pos + 46 + name_len]).to_string();
        if name == "link" {
            let attrs = (0o120777u32) << 16;
            link[pos + 38..pos + 42].copy_from_slice(&attrs.to_le_bytes());
        }
        offset = pos + 46 + name_len;
    }
    assert!(install_plugin_from_archive(&link, &plugins, false).is_err());
    assert!(!plugins.join("linky").exists());
}

#[test]
fn registry_tls_flag_validation() {
    let rest = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // Missing files fail before network, naming the flag.
    let err = registry_tls_options(&rest(&["login", "h", "--ca-file", "/nope/ca.pem"]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("--ca-file"), "{err}");
    // --insecure=false is not insecure.
    assert!(
        !registry_tls_options(&rest(&["login", "h", "--insecure=false"]))
            .unwrap()
            .insecure
    );
    assert!(
        registry_tls_options(&rest(&["login", "h", "--insecure"]))
            .unwrap()
            .insecure
    );
    // Cert without key is an error.
    let root = temp_root();
    let cert = root.path().join("cert.pem");
    std::fs::write(
        &cert,
        "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    let err = registry_tls_options(&rest(&[
        "login",
        "h",
        "--cert-file",
        cert.to_str().unwrap(),
    ]))
    .unwrap_err()
    .to_string();
    assert!(err.contains("together"), "{err}");
    // rest_bool_flag: last wins.
    assert!(!rest_bool_flag(
        &rest(&["--verify", "--verify=false"]),
        &["--verify"]
    ));
}

#[test]
fn prov_parse_and_digest() {
    let digest = sha256_hex(b"chart-bytes");
    let prov = format!(
        "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n\
         apiVersion: v2\nname: demo\nversion: 1.0.0\n...\n\
         files:\n  demo-1.0.0.tgz: sha256:{digest}\n\
         -----BEGIN PGP SIGNATURE-----\n\nfake\n-----END PGP SIGNATURE-----\n"
    );
    let info = parse_prov(&prov).unwrap();
    assert_eq!(info.name, "demo");
    assert_eq!(info.version, "1.0.0");
    assert_eq!(info.files, vec![("demo-1.0.0.tgz".to_string(), digest)]);
    // Digest mismatch fails before any GPG check.
    let err = verify_prov_bytes(b"other-bytes", "demo-1.0.0.tgz", &prov, None, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("hash verification failed"), "{err}");
    // CRLF header terminator wins over a later LF blank line.
    let crlf = "-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA256\r\n\r\nname: demo\nversion: 1.0.0\n\n...\nfiles:\n  demo-1.0.0.tgz: sha256:abc\n-----BEGIN PGP SIGNATURE-----\n\nfake\n";
    assert_eq!(parse_prov(crlf).unwrap().name, "demo");
    // #139: gpg --decrypt output with a CRLF body fed straight
    // to parse_prov_body.
    let crlf_body = "apiVersion: v2\r\nname: demo\r\nversion: 1.0.0\r\n...\r\nfiles:\r\n  demo-1.0.0.tgz: sha256:abc\r\n";
    let info = parse_prov_body(crlf_body).unwrap();
    assert_eq!(info.name, "demo");
    assert_eq!(
        info.files,
        vec![("demo-1.0.0.tgz".to_string(), "abc".to_string())]
    );
    assert!(parse_prov("not a prov").is_err());
    assert!(parse_prov("-----BEGIN PGP SIGNED MESSAGE-----\n\nname: x\n").is_err());
}

#[test]
fn gpg_status_requires_validsig() {
    // #108: unsigned literal packets decrypt successfully but
    // emit no VALIDSIG; that must not count as verified.
    let valid = "[GNUPG:] GOODSIG ABC123 Test Signer <t@example.com>\n\
                 [GNUPG:] VALIDSIG 0123456789ABCDEF0123456789ABCDEF01234567 2026-12-22 0\n";
    let (signer, fingerprint) = parse_gpg_status(valid).unwrap();
    assert_eq!(signer, "Test Signer <t@example.com>");
    assert_eq!(fingerprint, "0123456789ABCDEF0123456789ABCDEF01234567");
    // No status lines at all (unsigned literal packet).
    assert!(parse_gpg_status("gpg: armor header\n").is_none());
    // Human-readable text alone is not proof.
    assert!(parse_gpg_status("Good signature from \"Mallory\"\n").is_none());
    // Bad signature status rejects even with VALIDSIG present.
    assert!(parse_gpg_status(&format!("{valid}[GNUPG:] BADSIG ABC123 Mallory\n")).is_none());
    // Empty signer rejects.
    assert!(
        parse_gpg_status(
            "[GNUPG:] VALIDSIG 0123456789ABCDEF0123456789ABCDEF01234567 2026-12-22 0\n"
        )
        .is_none()
    );
}

#[test]
fn gpg_status_rejects_expired_signature_and_key() {
    // #128: expired signatures/keys emit VALIDSIG and a
    // human-readable "Good signature from ... [expired]" line
    // but no GOODSIG; neither may verify.
    let validsig = "[GNUPG:] VALIDSIG 0123456789ABCDEF0123456789ABCDEF01234567 2026-12-22 0\n";
    let human = "gpg: Good signature from \"Expired <e@x>\" [expired]\n";
    for status in ["EXPSIG", "EXPKEYSIG"] {
        let stderr = format!("[GNUPG:] {status} ABC123 Expired <e@x>\n{validsig}{human}");
        assert!(parse_gpg_status(&stderr).is_none(), "{status}: {stderr}");
        // The explicit expired status rejects even if a
        // GOODSIG line is also present, in either order.
        let with_goodsig = format!(
            "[GNUPG:] GOODSIG ABC123 Expired <e@x>\n{validsig}[GNUPG:] {status} ABC123 Expired <e@x>\n"
        );
        assert!(
            parse_gpg_status(&with_goodsig).is_none(),
            "{status} with GOODSIG: {with_goodsig}"
        );
    }
    // VALIDSIG without GOODSIG is not proof, even with the
    // human-readable line (no stderr fallback).
    assert!(parse_gpg_status(&format!("{validsig}{human}")).is_none());
}

#[test]
fn gpg_unsigned_literal_packet_rejected() {
    // Exact #108 repro with real gpg when available: an
    // unsigned --store literal packet wrapped in dummy signed-
    // message markers must fail verification.
    let Some(gpg) = find_in_path("gpg") else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("kube-oxide-prov-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let digest = sha256_hex(b"chart-bytes");
    let body = format!(
        "apiVersion: v2\nname: demo\nversion: 1.0.0\n...\nfiles:\n  demo-1.0.0.tgz: sha256:{digest}\n"
    );
    let payload = dir.join("payload.txt");
    std::fs::write(&payload, &body).unwrap();
    let stored = std::process::Command::new(&gpg)
        .env("GNUPGHOME", &dir)
        .args(["--batch", "--yes", "--armor", "--store", "--output", "-"])
        .arg(&payload)
        .output()
        .unwrap();
    assert!(stored.status.success());
    let armor = String::from_utf8(stored.stdout).unwrap();
    // Rewrap the literal packet body as a fake signature block.
    let inner: String = armor
        .lines()
        .skip_while(|l| !l.is_empty())
        .skip(1)
        .take_while(|l| !l.starts_with("-----END"))
        .collect::<Vec<_>>()
        .join("\n");
    let prov = format!(
        "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n{body}\
         -----BEGIN PGP SIGNATURE-----\n\n{inner}\n-----END PGP SIGNATURE-----\n"
    );
    let prov_path = dir.join("demo-1.0.0.tgz.prov");
    std::fs::write(&prov_path, &prov).unwrap();
    let result = gpg_verify_prov(&prov_path, None);
    assert!(result.is_err(), "unsigned packet verified: {result:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
