use super::*;
#[test]
fn cp_remote_and_upload_target() {
    assert_eq!(
        parse_cp_remote("web:/tmp/a", "prod"),
        Some(("prod".into(), "web".into(), "/tmp/a".into()))
    );
    assert_eq!(
        parse_cp_remote("ns1/web:/tmp/a", "prod"),
        Some(("ns1".into(), "web".into(), "/tmp/a".into()))
    );
    assert_eq!(parse_cp_remote("./a:b", "prod"), None);
    assert_eq!(parse_cp_remote("/tmp/a:b", "prod"), None);
    assert_eq!(parse_cp_remote("a/b/c:/tmp", "prod"), None);
    // `cp file pod:/` lands at /file, not mkdir -p ''.
    assert_eq!(
        cp_upload_target("/", "file").unwrap(),
        ("/".into(), "file".into())
    );
    assert_eq!(
        cp_upload_target("/tmp/", "file").unwrap(),
        ("/tmp".into(), "file".into())
    );
    assert_eq!(
        cp_upload_target("/tmp/name", "file").unwrap(),
        ("/tmp".into(), "name".into())
    );
    assert_eq!(
        cp_upload_target("name", "file").unwrap(),
        (".".into(), "name".into())
    );
    assert!(cp_upload_target("", "file").is_err());
    assert!(cp_upload_target("/tmp/..", "file").is_err());
    assert!(cp_upload_target("/tmp/.", "file").is_err());
}

#[test]
fn port_and_proxy_guards() {
    assert_eq!(valid_port(8080), Some(8080));
    assert_eq!(valid_port(0), None);
    assert_eq!(valid_port(70_000), None);
    let ok = "GET /api/v1/pods HTTP/1.1\r\nHost: 127.0.0.1:8001\r\n\r\n";
    assert!(parse_proxy_request(ok.as_bytes()).is_ok());
    for bad in [
        // DNS rebinding / CSRF shapes.
        "GET /api/v1/pods HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\n\r\n{}",
        "GET /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nSec-Fetch-Site: cross-site\r\n\r\n",
        // SSRF / method / smuggling shapes.
        "GET //evil.example/api HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "CONNECT evil.example:443 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
        // Chunked + Content-Length is a smuggling shape.
        "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n0\r\n\r\n",
        // Malformed chunked body.
        "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nabc\r\n0\r\n\r\n",
        // Truncated body (disconnect mid-mutation), undeclared
        // body bytes, and smuggled request-line tokens.
        "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n{}",
        "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\n\r\n{}",
        "GET /api/v1/pods HTTP/1.1 extra\r\nHost: localhost\r\n\r\n",
        "GET /api/v1/pods HTTP/9.9\r\nHost: localhost\r\n\r\n",
    ] {
        assert!(parse_proxy_request(bad.as_bytes()).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn proxy_connection_cap_and_503() {
    assert_eq!(PROXY_MAX_CONNECTIONS, 128);
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let first = proxy_try_acquire(&semaphore).unwrap();
    let _second = proxy_try_acquire(&semaphore).unwrap();
    // At capacity the next connection is refused, not queued.
    assert!(proxy_try_acquire(&semaphore).is_none());
    drop(first);
    assert!(proxy_try_acquire(&semaphore).is_some());
    // The refusal is a well-formed 503 with Retry-After.
    let (mut client_side, mut server_side) = tokio::io::duplex(4096);
    write_proxy_response(&mut server_side, 503, "{\"error\":\"full\"}").await;
    drop(server_side);
    use tokio::io::AsyncReadExt;
    let mut response = String::new();
    client_side.read_to_string(&mut response).await.unwrap();
    assert!(
        response.starts_with("HTTP/1.1 503 Service Unavailable"),
        "{response}"
    );
    assert!(response.contains("Retry-After: 1"), "{response}");
    assert!(response.ends_with("{\"error\":\"full\"}"), "{response}");
    assert!(proxy_response(504, "{}").starts_with("HTTP/1.1 504 Gateway Timeout"));
}

#[test]
fn proxy_accept_transient_errors_backoff_not_exit() {
    use std::io::ErrorKind;
    // A single aborted/reset/interrupted accept, or fd
    // exhaustion (EMFILE/ENFILE) while connections drain,
    // must not kill the proxy: back off and keep accepting.
    for kind in [
        ErrorKind::Interrupted,
        ErrorKind::ConnectionAborted,
        ErrorKind::ConnectionReset,
        ErrorKind::WouldBlock,
        ErrorKind::TimedOut,
        // Linux accept(2) EPERM: firewall forbade this one
        // connection, not the listener.
        ErrorKind::PermissionDenied,
    ] {
        let err = std::io::Error::from(kind);
        assert!(
            accept_retry_backoff(&err, 1).is_some(),
            "{kind:?} should be transient"
        );
    }
    #[cfg(unix)]
    // EMFILE, ENFILE, ENOMEM (same values on Linux/macOS).
    for errno in [24, 23, 12] {
        let err = std::io::Error::from_raw_os_error(errno);
        let first = accept_retry_backoff(&err, 1).expect("resource exhaustion is transient");
        let later = accept_retry_backoff(&err, 20).expect("still transient");
        assert!(later >= first, "backoff must not shrink");
        assert!(
            later <= std::time::Duration::from_secs(5),
            "backoff must be capped, got {later:?}"
        );
    }
    // Genuinely fatal listener errors still exit.
    for kind in [
        ErrorKind::InvalidInput,
        ErrorKind::AddrInUse,
        ErrorKind::NotConnected,
    ] {
        let err = std::io::Error::from(kind);
        assert!(
            accept_retry_backoff(&err, 1).is_none(),
            "{kind:?} should be fatal"
        );
    }
}

#[test]
fn cp_upload_direct_tar_and_resolved_dest_144() {
    // No sh/mktemp/mv: direct tar extract into the dest dir.
    assert_eq!(
        cp_upload_command("/tmp"),
        ["tar", "-xmf", "-", "-C", "/tmp"]
    );
    // Existing remote dir without trailing slash receives
    // the basename inside it (non-root /tmp case).
    assert_eq!(
        cp_upload_resolved("/tmp", "app.conf", true).unwrap(),
        ("/tmp".into(), "app.conf".into())
    );
    assert_eq!(
        cp_upload_resolved("/", "app.conf", true).unwrap(),
        ("/".into(), "app.conf".into())
    );
    assert_eq!(
        cp_upload_resolved("/app/config", "app.conf", false).unwrap(),
        ("/app".into(), "config".into())
    );
    assert!(cp_upload_resolved("/nope/", "app.conf", false).is_err());
    // Download /. contents and plain splits.
    assert_eq!(
        cp_download_source("/dir/.").unwrap(),
        ("/dir".into(), ".".into(), true)
    );
    assert_eq!(
        cp_download_source("/dir/file").unwrap(),
        ("/dir".into(), "file".into(), false)
    );
    assert!(cp_download_source("..").is_err());
}

#[cfg(unix)]
#[test]
fn cp_tar_extraction_and_placement() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "kube-oxide-cp-test-{}-{}",
        std::process::id(),
        crate::resource::now_unix()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let make_tar = |name: &str, mode: u32, kind: tar::EntryType, data: &[u8]| {
        // Assemble the archive by hand: the builder refuses
        // `..` paths, but a hostile pod's tar can contain them.
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_entry_type(kind);
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        let mut buf = header.as_bytes().to_vec();
        buf.extend_from_slice(data);
        buf.resize(buf.len().div_ceil(512) * 512, 0);
        buf.resize(buf.len() + 1024, 0);
        buf
    };
    // World-writable + suid bits from the pod are stripped,
    // owner execute is kept.
    let tar = make_tar("file", 0o7777, tar::EntryType::Regular, b"hi");
    extract_cp_tar(tar.as_slice(), &dir, "file").unwrap();
    let mode = std::fs::metadata(dir.join("file"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7022, 0, "mode {mode:o}");
    assert_ne!(mode & 0o100, 0, "mode {mode:o}");
    // Members outside the requested basename, traversal, and
    // symlinks are refused.
    for (name, kind) in [
        ("other", tar::EntryType::Regular),
        ("file/../escape", tar::EntryType::Regular),
        ("file", tar::EntryType::Symlink),
    ] {
        let tar = make_tar(name, 0o644, kind, b"x");
        assert!(
            extract_cp_tar(tar.as_slice(), &dir, "file").is_err(),
            "{name}"
        );
    }
    // Too-deep member paths are refused (copy_dir recursion).
    {
        let deep = format!("file/{}leaf", "a/".repeat(150));
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        builder.append_data(&mut header, &deep, &b"x"[..]).unwrap();
        let tar = builder.into_inner().unwrap();
        assert!(extract_cp_tar(tar.as_slice(), &dir, "file").is_err());
    }
    // Placement: file-over-directory errors instead of
    // recursively deleting the directory; dir-over-dir merges.
    let extracted_file = dir.join("file");
    let target_dir = dir.join("target");
    std::fs::create_dir_all(&target_dir).unwrap();
    std::fs::write(target_dir.join("keep"), "keep").unwrap();
    assert!(place_cp_download(&extracted_file, &target_dir).is_err());
    assert!(target_dir.join("keep").exists());
    let extracted_dir = dir.join("srcdir");
    std::fs::create_dir_all(&extracted_dir).unwrap();
    std::fs::write(extracted_dir.join("new"), "new").unwrap();
    place_cp_download(&extracted_dir, &target_dir).unwrap();
    assert!(target_dir.join("keep").exists());
    assert!(target_dir.join("new").exists());
    // Dir merge must not truncate through a hardlink: the
    // outside file keeps its contents.
    #[cfg(unix)]
    {
        let outside = dir.join("outside");
        std::fs::write(&outside, "important").unwrap();
        std::fs::hard_link(&outside, target_dir.join("new")).unwrap_or_else(|_| {
            let _ = std::fs::remove_file(target_dir.join("new"));
            std::fs::hard_link(&outside, target_dir.join("new")).unwrap()
        });
        std::fs::write(extracted_dir.join("new"), "pod-data").unwrap();
        place_cp_download(&extracted_dir, &target_dir).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "important");
        assert_eq!(
            std::fs::read_to_string(target_dir.join("new")).unwrap(),
            "pod-data"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cp_upload_tar_streams_large_file() {
    use std::io::Write;
    let src = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let data: Vec<u8> = (0..8 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    std::fs::write(src.path().join("big.bin"), &data).unwrap();
    let parent = src.path().to_string_lossy().to_string();
    // A discarding writer proves the archive is produced in
    // bounded chunks, never as one in-memory buffer.
    #[derive(Default)]
    struct CountingSink {
        total: u64,
        max_chunk: usize,
    }
    impl Write for CountingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.total += buf.len() as u64;
            self.max_chunk = self.max_chunk.max(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = CountingSink::default();
    let written = build_cp_upload_tar(&parent, "big.bin", &mut sink, MAX_CP_UPLOAD_BYTES).unwrap();
    assert_eq!(written, sink.total);
    assert!(written > data.len() as u64);
    assert!(
        sink.max_chunk <= 128 * 1024,
        "max write chunk {} for {} byte archive",
        sink.max_chunk,
        written
    );
    // Exact cap boundary: at the cap succeeds, one byte
    // under it is a clear error.
    let mut sink = CountingSink::default();
    assert_eq!(
        build_cp_upload_tar(&parent, "big.bin", &mut sink, written).unwrap(),
        written
    );
    let mut sink = CountingSink::default();
    let err = build_cp_upload_tar(&parent, "big.bin", &mut sink, written - 1).unwrap_err();
    assert!(
        err.to_string()
            .contains(&format!("cp upload exceeds {} byte cap", written - 1)),
        "{err}"
    );
    assert!(sink.total < written);
    // Staged archive round-trips through the download-side
    // extractor byte for byte.
    let stage = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let archive =
        stage_cp_upload_tar(stage.path(), &parent, "big.bin", MAX_CP_UPLOAD_BYTES).unwrap();
    assert_eq!(std::fs::metadata(&archive).unwrap().len(), written);
    let out = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    extract_cp_tar(
        std::fs::File::open(&archive).unwrap(),
        out.path(),
        "big.bin",
    )
    .unwrap();
    assert_eq!(std::fs::read(out.path().join("big.bin")).unwrap(), data);
}

#[tokio::test]
async fn cp_upload_stdin_streams_from_staged_file() {
    // The exec stdin path (copy_capped over the staged file)
    // delivers the archive exactly, under the same cap.
    let src = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let data: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i % 241) as u8).collect();
    std::fs::write(src.path().join("big.bin"), &data).unwrap();
    let parent = src.path().to_string_lossy().to_string();
    let stage = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let archive =
        stage_cp_upload_tar(stage.path(), &parent, "big.bin", MAX_CP_UPLOAD_BYTES).unwrap();
    let expected = std::fs::read(&archive).unwrap();
    let mut file = tokio::fs::File::from_std(std::fs::File::open(&archive).unwrap());
    let mut sent: Vec<u8> = Vec::new();
    let n = copy_capped(&mut file, &mut sent, MAX_CP_UPLOAD_BYTES, "cp upload")
        .await
        .unwrap();
    assert_eq!(n, expected.len() as u64);
    assert_eq!(sent, expected);
    // Over-cap stdin stream errors instead of sending more.
    let mut file = tokio::fs::File::from_std(std::fs::File::open(&archive).unwrap());
    let mut sent: Vec<u8> = Vec::new();
    let err = copy_capped(&mut file, &mut sent, 1024, "cp upload")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cp upload exceeds"), "{err}");
    assert!(sent.len() <= 1024);
}

#[cfg(unix)]
#[test]
fn cp_upload_tar_symlink_and_mode_preserved() {
    use std::os::unix::fs::PermissionsExt;
    let src = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    // A large outside file: if the symlink were followed,
    // the archive would embed it.
    let secret = src.path().join("secret.bin");
    std::fs::write(&secret, vec![b's'; 1024 * 1024]).unwrap();
    let tree = src.path().join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::os::unix::fs::symlink(&secret, tree.join("link")).unwrap();
    std::fs::write(tree.join("tool"), b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(tree.join("tool"), std::fs::Permissions::from_mode(0o4755)).unwrap();
    let parent = src.path().to_string_lossy().to_string();
    let mut buf: Vec<u8> = Vec::new();
    build_cp_upload_tar(&parent, "tree", &mut buf, MAX_CP_UPLOAD_BYTES).unwrap();
    assert!(buf.len() < 64 * 1024, "archive {} bytes", buf.len());
    let mut archive = tar::Archive::new(buf.as_slice());
    let mut saw_link = false;
    let mut saw_suid = false;
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        let path = entry.path().unwrap().into_owned();
        if path == std::path::Path::new("tree/link") {
            saw_link = true;
            assert_eq!(entry.header().entry_type(), tar::EntryType::Symlink);
            assert_eq!(
                entry.link_name().unwrap().unwrap().as_ref(),
                secret.as_path()
            );
        }
        if path == std::path::Path::new("tree/tool") {
            saw_suid = entry.header().mode().unwrap() & 0o4000 != 0;
        }
    }
    assert!(saw_link, "symlink member missing");
    assert!(saw_suid, "suid bit not preserved in member mode");
    // Top-level symlink to a file is stored as a symlink too.
    std::os::unix::fs::symlink(&secret, src.path().join("toplink")).unwrap();
    let mut buf: Vec<u8> = Vec::new();
    build_cp_upload_tar(&parent, "toplink", &mut buf, MAX_CP_UPLOAD_BYTES).unwrap();
    assert!(buf.len() < 64 * 1024, "archive {} bytes", buf.len());
    let mut archive = tar::Archive::new(buf.as_slice());
    let entry = archive.entries().unwrap().next().unwrap().unwrap();
    assert_eq!(entry.header().entry_type(), tar::EntryType::Symlink);
}

#[test]
fn cp_upload_staging_failure_cleans_up() {
    let src = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    std::fs::write(src.path().join("big.bin"), vec![b'x'; 1024 * 1024]).unwrap();
    let parent = src.path().to_string_lossy().to_string();
    // Cap failure: clear error, staged file never exceeds
    // the cap, and dropping the guard (the cmd_cp error
    // path) removes the whole staging dir.
    let stage = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let stage_path = stage.path().to_path_buf();
    let err = stage_cp_upload_tar(stage.path(), &parent, "big.bin", 1024).unwrap_err();
    assert!(
        err.to_string().contains("cp upload exceeds 1024 byte cap"),
        "{err}"
    );
    assert!(
        std::fs::metadata(stage_path.join("upload.tar"))
            .unwrap()
            .len()
            <= 1024
    );
    drop(stage);
    assert!(!stage_path.exists());
    // Missing source: staging errors before exec, same
    // cleanup.
    let stage = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let stage_path = stage.path().to_path_buf();
    assert!(stage_cp_upload_tar(stage.path(), &parent, "nope.bin", MAX_CP_UPLOAD_BYTES).is_err());
    drop(stage);
    assert!(!stage_path.exists());
    // Success: archive present until the guard drops.
    let stage = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    let stage_path = stage.path().to_path_buf();
    let archive =
        stage_cp_upload_tar(stage.path(), &parent, "big.bin", MAX_CP_UPLOAD_BYTES).unwrap();
    assert!(archive.exists());
    drop(stage);
    assert!(!stage_path.exists());
}

#[test]
fn logs_tail_since_validation() {
    assert_eq!(parse_logs_tail(None).unwrap(), None);
    assert_eq!(parse_logs_tail(Some("-1")).unwrap(), None);
    assert_eq!(parse_logs_tail(Some("10")).unwrap(), Some(10));
    // Selector mode defaults to 10, explicit -1 means all.
    assert_eq!(selector_logs_tail(None).unwrap(), Some(10));
    assert_eq!(selector_logs_tail(Some("-1")).unwrap(), None);
    assert_eq!(parse_max_log_requests(None).unwrap(), 5);
    assert_eq!(parse_max_log_requests(Some("2")).unwrap(), 2);
    assert!(parse_max_log_requests(Some("0")).is_err());
    assert!(parse_logs_tail(Some("banana")).is_err());
    assert!(parse_logs_tail(Some("-2")).is_err());
    assert_eq!(parse_logs_since(Some("5m")).unwrap(), Some(300));
    assert!(parse_logs_since(Some("banana")).is_err());
}

#[tokio::test]
async fn exec_stdout_and_stderr_caps() {
    // At the cap: fine. Over it: clear error, not OOM.
    let mut ok = std::io::Cursor::new(vec![b'x'; 1024]);
    assert_eq!(
        read_capped(&mut ok, 1024, "exec stdout")
            .await
            .unwrap()
            .len(),
        1024
    );
    let mut big = std::io::Cursor::new(vec![b'x'; 1025]);
    let err = read_capped(&mut big, 1024, "exec stdout")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("exceeds 1024 byte cap"), "{err}");
    // Streaming (cp download) path: same cap, partial write
    // never exceeds it.
    let mut src = std::io::Cursor::new(vec![b'y'; 4096]);
    let mut dst: Vec<u8> = Vec::new();
    let err = copy_capped(&mut src, &mut dst, 1024, "cp download")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cp download exceeds"), "{err}");
    assert!(dst.len() <= 1024);
    let mut src = std::io::Cursor::new(b"hello".to_vec());
    let mut dst: Vec<u8> = Vec::new();
    assert_eq!(
        copy_capped(&mut src, &mut dst, 1024, "cp download")
            .await
            .unwrap(),
        5
    );
    assert_eq!(dst, b"hello");
    // Stderr: drained to EOF, kept prefix + marker only.
    let mut err_src = std::io::Cursor::new(vec![b'e'; 5000]);
    let kept = read_truncating(&mut err_src, 100).await;
    assert!(kept.len() < 200, "{}", kept.len());
    assert!(String::from_utf8_lossy(&kept).contains("[stderr truncated]"));
    let mut err_src = std::io::Cursor::new(b"boom".to_vec());
    assert_eq!(read_truncating(&mut err_src, 100).await, b"boom");
}

#[test]
fn container_names() {
    let pod = serde_json::json!({"spec":{"containers":[{"name":"a"},{"name":"b"},{}]}});
    assert_eq!(pod_container_names(&pod), ["a", "b"]);
    assert!(pod_container_names(&serde_json::json!({})).is_empty());
}

#[test]
fn logs_all_containers_includes_init_and_ephemeral() {
    let pod = serde_json::json!({"spec": {
        "initContainers": [{"name": "init1"}],
        "containers": [{"name": "main"}, {"name": "sidecar"}],
        "ephemeralContainers": [{"name": "debugger-1"}],
    }});
    assert_eq!(
        pod_container_names(&pod),
        ["init1", "main", "sidecar", "debugger-1"]
    );
    assert_eq!(pod_main_container_names(&pod), ["main", "sidecar"]);
    assert_eq!(parse_logs_limit_bytes(Some("1024")).unwrap(), Some(1024));
    assert!(parse_logs_limit_bytes(Some("0")).is_err());
    assert!(parse_logs_limit_bytes(Some("x")).is_err());
    assert!(validate_since_time(Some("2026-01-01T00:00:00Z")).is_ok());
    assert!(validate_since_time(Some("yesterday")).is_err());
}

#[test]
fn port_forward_address_parsing() {
    assert_eq!(parse_forward_addresses(None).unwrap(), ["127.0.0.1", "::1"]);
    assert_eq!(
        parse_forward_addresses(Some("0.0.0.0,::1")).unwrap(),
        ["0.0.0.0", "::1"]
    );
    assert!(parse_forward_addresses(Some("evil.example")).is_err());
}

#[cfg(unix)]
#[test]
fn cp_nested_symlink_skipped_not_aborted() {
    let dir = std::env::temp_dir().join(format!(
        "kube-oxide-cp-symlink-{}-{}",
        std::process::id(),
        crate::resource::now_unix()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(2);
    header.set_mode(0o644);
    builder
        .append_data(&mut header, "etc/hosts", &b"hi"[..])
        .unwrap();
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_link_name("/etc/passwd").unwrap();
    builder
        .append_data(&mut header, "etc/link", &b""[..])
        .unwrap();
    let tar = builder.into_inner().unwrap();
    extract_cp_tar(tar.as_slice(), &dir, "etc").unwrap();
    assert_eq!(std::fs::read(dir.join("etc/hosts")).unwrap(), b"hi");
    assert!(!dir.join("etc/link").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn proxy_prefix_and_reject_paths() {
    assert_eq!(
        proxy_map_path("/api/v1/pods?limit=1", "/", &[]).unwrap(),
        "/api/v1/pods?limit=1"
    );
    assert_eq!(
        proxy_map_path("/k8s/api/v1/pods", "/k8s", &[]).unwrap(),
        "/api/v1/pods"
    );
    assert_eq!(proxy_map_path("/other", "/k8s", &[]).unwrap_err().0, 404);
    assert_eq!(
        proxy_map_path("/api/v1/secrets", "/", &["secrets".into()])
            .unwrap_err()
            .0,
        403
    );
    for path in [
        "//api/v1/secrets",
        "/api/../api/v1/secrets",
        "/api/v1/%73ecrets",
        "/api%2fv1/secrets",
    ] {
        assert_eq!(
            proxy_map_path(path, "/", &["secrets".into()])
                .unwrap_err()
                .0,
            403,
            "{path}"
        );
    }
    assert_eq!(
        proxy_map_path("/k8s//api/v1/pods", "/k8s", &[]).unwrap(),
        "/api/v1/pods"
    );
}

#[test]
fn ephemeral_container_started_states() {
    let pod = |state: serde_json::Value| {
        json!({"status": {"ephemeralContainerStatuses": [
            {"name": "debugger-1", "state": state}]}})
    };
    assert!(!ephemeral_container_started(
        &pod(json!({"waiting": {"reason": "ContainerCreating"}})),
        "debugger-1"
    ));
    assert!(ephemeral_container_started(
        &pod(json!({"running": {"startedAt": "2026-01-01T00:00:00Z"}})),
        "debugger-1"
    ));
    assert!(ephemeral_container_started(
        &pod(json!({"terminated": {"exitCode": 0}})),
        "debugger-1"
    ));
    assert!(!ephemeral_container_started(&json!({}), "debugger-1"));
    assert!(!ephemeral_container_started(
        &pod(json!({"running": {}})),
        "other"
    ));
}

#[test]
fn debug_copy_strips_ephemeral_containers() {
    let mut pod = json!({"spec": {
        "containers": [{"name": "app"}],
        "ephemeralContainers": [{"name": "old-debugger"}]}});
    strip_debug_copy_forbidden(&mut pod);
    assert!(pod.pointer("/spec/ephemeralContainers").is_none());
    assert!(pod.pointer("/spec/containers").is_some());
}

#[test]
fn debug_copy_and_profile_144() {
    let mut pod = json!({
        "metadata": {"name": "app-abc", "labels": {"app": "web"},
                     "annotations": {"a": "b"}},
        "spec": {"nodeName": "node1",
                 "initContainers": [{"name": "init"}],
                 "ephemeralContainers": [{"name": "old"}],
                 "containers": [{"name": "app",
                     "livenessProbe": {"httpGet": {"path": "/healthz"}},
                     "readinessProbe": {"exec": {"command": ["true"]}}}]}
    });
    prepare_debug_copy(&mut pod, "legacy", false);
    assert!(pod.pointer("/metadata/labels").is_none(), "labels stripped");
    assert!(pod.pointer("/spec/nodeName").is_none(), "nodeName cleared");
    assert!(pod.pointer("/spec/ephemeralContainers").is_none());
    // Legacy keeps annotations/init/probes; general drops them.
    assert!(pod.pointer("/metadata/annotations").is_some());
    prepare_debug_copy(&mut pod, "general", true);
    assert!(pod.pointer("/metadata/annotations").is_none());
    assert!(pod.pointer("/spec/initContainers").is_none());
    assert!(pod.pointer("/spec/containers/0/livenessProbe").is_none());
    // Only sysadmin is privileged.
    assert!(debug_security_context("legacy").is_none());
    assert!(debug_security_context("general").is_none());
    assert_eq!(
        debug_security_context("sysadmin").unwrap()["privileged"],
        json!(true)
    );
}

#[test]
fn proxy_raw_bodies_and_methods_144() {
    // YAML SSA patch body + content-type preserved.
    let yaml = "apiVersion: v1\nkind: ConfigMap\n";
    let req = format!(
        "PATCH /api/v1/namespaces/default/configmaps/cm HTTP/1.1\r\nHost: 127.0.0.1:8001\r\nContent-Type: application/apply-patch+yaml\r\nContent-Length: {}\r\n\r\n{yaml}",
        yaml.len()
    );
    let parsed = parse_proxy_request(req.as_bytes()).unwrap();
    assert_eq!(parsed.method, "PATCH");
    assert_eq!(parsed.body, yaml.as_bytes());
    assert!(
        parsed
            .headers
            .contains(&("content-type".into(), "application/apply-patch+yaml".into()))
    );
    // Chunked body decoded.
    let chunked = "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
    assert_eq!(
        parse_proxy_request(chunked.as_bytes()).unwrap().body,
        b"Wikipedia"
    );
    // HEAD / OPTIONS allowed.
    for method in ["HEAD", "OPTIONS"] {
        let req = format!("{method} /api/v1/pods HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(parse_proxy_request(req.as_bytes()).is_ok(), "{method}");
    }
}

#[test]
fn logs_default_container_annotation_144() {
    let pod = json!({
        "metadata": {"annotations": {
            "kubectl.kubernetes.io/default-container": "sidecar"}},
        "spec": {"containers": [{"name": "main"}, {"name": "sidecar"}]}
    });
    assert_eq!(pod_default_container_name(&pod).as_deref(), Some("sidecar"));
    let pod = json!({"spec": {"containers": [{"name": "main"}]}});
    assert_eq!(pod_default_container_name(&pod).as_deref(), Some("main"));
}

#[cfg(unix)]
#[test]
fn cp_upload_tar_header_rename_144() {
    let dir = crate::fsutil::private_temp_dir("kube-oxide-test").unwrap();
    std::fs::write(dir.path().join("app.conf"), b"data").unwrap();
    let parent = dir.path().to_string_lossy().to_string();
    let mut buf = Vec::new();
    build_cp_upload_tar_as(&parent, "app.conf", "config", &mut buf, MAX_CP_UPLOAD_BYTES).unwrap();
    let mut archive = tar::Archive::new(buf.as_slice());
    let names: Vec<String> = archive
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, ["config"]);
}
