use super::*;
use crate::helm::{helmignore_ignored, parse_helmignore};

#[tokio::test]
#[cfg(not(feature = "fips"))]
async fn dependency_missing_digest_fails_closed_before_download() {
    // Local http repo index without a digest: dependency
    // download must error and never fetch the chart (#63),
    // so no file can be saved.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let server_paths = paths.clone();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
            server_paths.lock().unwrap().push(path.clone());
            let body = if path.ends_with("/index.yaml") {
                "apiVersion: v1\nentries:\n  sub:\n    - name: sub\n      version: 1.0.0\n      urls: [sub-1.0.0.tgz]\n".to_string()
            } else {
                "chart-bytes".to_string()
            };
            let _ = sock
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        }
    });
    let repo = RepoSource {
        url: format!("http://{addr}"),
        auth: None,
        name: None,
        tls: Default::default(),
        pass_credentials_all: false,
    };
    let dep_opts = DepOpts {
        username: None,
        password: None,
        skip_refresh: false,
        verify: false,
        keyring: None,
    };
    let err = download_repo_dependency(
        &repo,
        "sub",
        "1.0.0",
        None,
        &dep_opts,
        std::path::Path::new("/nonexistent-cache"),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("no sha256 digest"), "{err}");
    let seen = paths.lock().unwrap().clone();
    assert_eq!(seen, ["/index.yaml"], "chart must not be fetched");
    server.abort();
}

#[test]
fn dependency_opts_and_origin_scoping() {
    let rest = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let opts = parse_dependency_opts(&rest(&[
        "dependency",
        "update",
        "--username",
        "alice",
        "--password=s3cret",
        "--skip-refresh",
        "--verify",
    ]))
    .unwrap();
    assert_eq!(opts.flag_auth(), Some(("alice".into(), "s3cret".into())));
    assert!(opts.skip_refresh && opts.verify);
    // Unpaired credentials and missing keyring fail fast.
    assert!(parse_dependency_opts(&rest(&["--username", "alice"])).is_err());
    assert!(parse_dependency_opts(&rest(&["--password", "x"])).is_err());
    assert!(parse_dependency_opts(&rest(&["--keyring", "/nope/pubring.gpg"])).is_err());
    assert!(
        !parse_dependency_opts(&rest(&["--skip-refresh=false"]))
            .unwrap()
            .skip_refresh
    );
    // Credentials stay on the repo origin.
    assert!(same_origin(
        "https://charts.example.com/repo",
        "https://charts.example.com/repo/chart-1.0.0.tgz"
    ));
    assert!(!same_origin(
        "https://charts.example.com/repo",
        "https://cdn.example.net/chart-1.0.0.tgz"
    ));
    assert!(!same_origin(
        "https://charts.example.com/repo",
        "http://charts.example.com/repo/chart.tgz"
    ));
    assert!(!same_origin(
        "https://charts.example.com:8443/repo",
        "https://charts.example.com/repo/chart.tgz"
    ));
    // Query/fragment cannot spoof the authority: the request
    // host is evil.example, so repo creds must not follow.
    for spoof in [
        "https://evil.example?@charts.example.com/app-1.tgz",
        "https://evil.example#@charts.example.com/app-1.tgz",
        "https://evil.example?x=/@charts.example.com/app.tgz",
    ] {
        assert!(
            !same_origin("https://charts.example.com/stable", spoof),
            "{spoof}"
        );
    }
    assert!(same_origin(
        "https://user:pass@charts.example.com/stable",
        "https://charts.example.com/stable/app.tgz?x=1"
    ));
    // Chart.lock cleanup paths stay inside charts/: a crafted
    // name/version cannot delete a .tgz outside the chart.
    let charts = std::path::Path::new("/chart/charts");
    let dep = |name: &str, version: &str| ResolvedDep {
        name: name.into(),
        alias: None,
        version: version.into(),
        repository: String::new(),
    };
    assert_eq!(
        outdated_archive_path(charts, &dep("web", "1.2.3")),
        Some(charts.join("web-1.2.3.tgz"))
    );
    for (name, version) in [
        ("a", "x/../../../victim"),
        ("../a", "1.0.0"),
        ("a/b", "1.0.0"),
        ("a", "..\\..\\victim"),
        ("a", ""),
    ] {
        assert_eq!(
            outdated_archive_path(charts, &dep(name, version)),
            None,
            "{name} {version}"
        );
    }
    assert_eq!(
        display_repository("https://user:pass@charts.example.com/repo?token=x"),
        "https://charts.example.com"
    );
    assert_eq!(display_repository("@stable"), "@stable");
}

#[test]
fn helmignore_pattern_semantics() {
    let patterns = parse_helmignore(
        "*.key\nsecrets/\n/values-prod.yaml\ndocs/*.md\n*.pem\n!keep.key\nbuild/\n# comment\n\n",
    );
    let ignored = |rel: &str, is_dir: bool| helmignore_ignored(&patterns, rel, is_dir);
    // Basename pattern at any depth, negation re-includes.
    assert!(ignored("tls.key", false));
    assert!(ignored("templates/tls.key", false));
    assert!(!ignored("keep.key", false));
    assert!(!ignored("templates/keep.key", false));
    // Directory pattern excludes contents at any depth.
    assert!(ignored("secrets", true));
    assert!(ignored("secrets/token.txt", false));
    assert!(ignored("sub/secrets/token.txt", false));
    assert!(!ignored("secrets.txt", false));
    // Anchored to chart root.
    assert!(ignored("values-prod.yaml", false));
    assert!(!ignored("sub/values-prod.yaml", false));
    // Interior slash anchors; * does not cross segments.
    assert!(ignored("docs/readme.md", false));
    assert!(!ignored("docs/deep/readme.md", false));
    assert!(!ignored("other/docs/readme.md", false));
    // Basename glob at any depth.
    assert!(ignored("cert.pem", false));
    assert!(ignored("a/b/cert.pem", false));
    assert!(ignored("build", true));
    assert!(ignored("build/out.bin", false));
    assert!(!ignored("Chart.yaml", false));
    // Character classes and ?.
    let class = parse_helmignore("values-[0-9].yaml\nfile?.txt\n");
    assert!(helmignore_ignored(&class, "values-3.yaml", false));
    assert!(!helmignore_ignored(&class, "values-x.yaml", false));
    assert!(helmignore_ignored(&class, "file1.txt", false));
    assert!(!helmignore_ignored(&class, "file12.txt", false));
}

#[test]
fn append_chart_dir_honors_helmignore() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-pkg").unwrap();
    let chart = root.path().join("chart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::create_dir_all(chart.join("secrets")).unwrap();
    std::fs::write(chart.join("Chart.yaml"), "name: chart\n").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"), "kind: ConfigMap\n").unwrap();
    std::fs::write(chart.join(".helmignore"), "*.key\nsecrets/\n!keep.key\n").unwrap();
    std::fs::write(chart.join("tls.key"), "SECRETKEY\n").unwrap();
    std::fs::write(chart.join("keep.key"), "keep\n").unwrap();
    std::fs::write(chart.join("secrets/token.txt"), "SECRETTOKEN\n").unwrap();
    std::fs::write(chart.join(".DS_Store"), "junk\n").unwrap();
    let mut bytes = Vec::new();
    {
        let mut tar = tar::Builder::new(&mut bytes);
        append_chart_dir(&mut tar, "chart", &chart, None).unwrap();
        tar.finish().unwrap();
    }
    let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
    let mut names = Vec::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        names.push(entry.path().unwrap().to_string_lossy().to_string());
        let mut content = String::new();
        use std::io::Read;
        entry.read_to_string(&mut content).unwrap();
        assert!(!content.contains("SECRET"), "{names:?}");
    }
    assert!(names.iter().any(|n| n == "chart/Chart.yaml"), "{names:?}");
    assert!(names.iter().any(|n| n == "chart/keep.key"), "{names:?}");
    assert!(
        names.iter().all(|n| !n.contains("tls.key")
            && !n.contains("secrets")
            && !n.contains(".helmignore")
            && !n.contains(".DS_Store")),
        "{names:?}"
    );
}

#[cfg(unix)]
#[test]
fn append_chart_dir_skips_symlinks_and_git() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-pkg").unwrap();
    let chart = root.path().join("chart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::create_dir_all(chart.join(".git")).unwrap();
    std::fs::write(chart.join("Chart.yaml"), "name: chart\n").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"), "kind: ConfigMap\n").unwrap();
    std::fs::write(chart.join(".git/config"), "GITSECRET\n").unwrap();
    let outside = root.path().join("secret.txt");
    std::fs::write(&outside, "SECRET-OUTSIDE\n").unwrap();
    std::os::unix::fs::symlink(&outside, chart.join("linked.txt")).unwrap();
    std::os::unix::fs::symlink(root.path(), chart.join("loop")).unwrap();
    let mut bytes = Vec::new();
    {
        let mut tar = tar::Builder::new(&mut bytes);
        append_chart_dir(&mut tar, "chart", &chart, None).unwrap();
        tar.finish().unwrap();
    }
    let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
    let mut names = Vec::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        names.push(entry.path().unwrap().to_string_lossy().to_string());
        let mut content = String::new();
        use std::io::Read;
        entry.read_to_string(&mut content).unwrap();
        assert!(!content.contains("SECRET"), "{names:?}");
    }
    assert!(names.iter().any(|n| n == "chart/Chart.yaml"), "{names:?}");
    assert!(
        names
            .iter()
            .all(|n| !n.contains(".git") && !n.contains("linked")),
        "{names:?}"
    );
}

#[test]
fn dependency_version_selection() {
    let versions = ["1.0.0", "1.2.0", "1.9.9", "2.0.0", "2.1.0-beta.1"];
    assert_eq!(
        select_version(versions, "^1.0.0", None).as_deref(),
        Some("1.9.9")
    );
    assert_eq!(
        select_version(versions, "~1.2.0", None).as_deref(),
        Some("1.2.0")
    );
    assert_eq!(
        select_version(versions, "*", None).as_deref(),
        Some("2.0.0"),
        "prerelease excluded from *"
    );
    assert_eq!(
        select_version(versions, ">=2.1.0-beta.1", None).as_deref(),
        Some("2.1.0-beta.1")
    );
    assert_eq!(
        select_version(versions, "^1.0.0", Some("1.2.0")).as_deref(),
        Some("1.2.0"),
        "lock version wins over constraint resolution"
    );
    assert_eq!(select_version(versions, "^3.0.0", None), None);
    assert_eq!(
        select_version(["v1.0.0", "v1.1.0"], "^1.0.0", None).as_deref(),
        Some("v1.1.0")
    );
}

#[test]
fn chart_lock_roundtrip_and_rewrite_name() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-dep").unwrap();
    let resolved = vec![
        ResolvedDep {
            name: "sub".into(),
            alias: None,
            version: "1.2.0".into(),
            repository: "https://charts.example.com".into(),
        },
        ResolvedDep {
            name: "sub".into(),
            alias: Some("sub2".into()),
            version: "1.2.0".into(),
            repository: "@repo".into(),
        },
    ];
    let declared = vec![crate::types::ChartDependency {
        name: Some("sub".into()),
        version: Some("^1.0.0".into()),
        repository: Some("https://charts.example.com".into()),
        ..Default::default()
    }];
    write_chart_lock(root.path(), &declared, &resolved).unwrap();
    let (read, digest) = read_chart_lock(root.path()).unwrap();
    assert_eq!(
        digest.as_deref(),
        Some(chart_lock_digest(&declared).as_str())
    );
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].version, "1.2.0");
    assert_eq!(read[1].alias.as_deref(), Some("sub2"));
    assert_eq!(
        rewrite_chart_name("apiVersion: v2\nname: sub\nversion: 1.0.0\n", "sub2"),
        "apiVersion: v2\nname: sub2\nversion: 1.0.0\n"
    );
}
