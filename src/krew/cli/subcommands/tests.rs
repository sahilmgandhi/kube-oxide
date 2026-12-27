use super::*;

fn plugin_tgz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (path, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, path, *content).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

/// Path inside the single versioned store dir for `name`.
fn store_file(root: &std::path::Path, name: &str, file: &str) -> std::path::PathBuf {
    let dirs: Vec<_> = std::fs::read_dir(root.join(format!("store/{name}")))
        .unwrap()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|k| k.is_dir()))
        .collect();
    assert_eq!(dirs.len(), 1, "versioned store dirs: {dirs:?}");
    dirs[0].path().join(file)
}

#[test]
fn install_archive_swaps_store_and_preserves_old_on_failure() {
    let root = crate::fsutil::private_temp_dir("krew-install-test").unwrap();
    let platform = crate::types::KrewPlatform::default();
    let manifest = crate::types::KrewPlugin::default();
    let install = |bin: &str, bytes: &[u8]| {
        krew_install_archive(
            root.path(),
            "foo",
            None,
            &platform,
            bin,
            "https://example.com/foo.tar.gz",
            bytes,
            &manifest,
            "linux",
        )
    };
    install(
        "kubectl-foo",
        &plugin_tgz(&[("kubectl-foo", b"v1"), ("stale.txt", b"old")]),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
        b"v1"
    );
    // Upgrade: stale files from v1 must not survive.
    install("kubectl-foo", &plugin_tgz(&[("kubectl-foo", b"v2")])).unwrap();
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
        b"v2"
    );
    assert!(!store_file(root.path(), "foo", "stale.txt").exists());
    // Upstream layout: store/foo/<version>/ only (#157).
    let version_dir = store_file(root.path(), "foo", "kubectl-foo");
    let version_dir = version_dir
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert_eq!(version_dir, "unknown");
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"v2"
    );
    // Failed upgrade (bin missing / empty bin): previous
    // install, symlink, and receipt stay intact.
    assert!(install("kubectl-foo", &plugin_tgz(&[("other", b"x")])).is_err());
    assert!(install("", &plugin_tgz(&[("kubectl-foo", b"v3")])).is_err());
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"v2"
    );
    assert!(root.path().join("receipts/foo.yaml").exists());
    // No staging/backup dirs leak.
    let leftovers: Vec<String> = std::fs::read_dir(root.path().join("store"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn already_installed_and_legacy_layout_migration() {
    let root = crate::fsutil::private_temp_dir("krew-skip-test").unwrap();
    let platform = crate::types::KrewPlatform::default();
    let mut manifest = crate::types::KrewPlugin::default();
    manifest.spec.version = Some("v1.2.3".into());
    // Legacy layout install: store/foo/kubectl-foo + receipt
    // + bin symlink, as pre-versioned oxide wrote it.
    std::fs::create_dir_all(root.path().join("store/foo")).unwrap();
    std::fs::create_dir_all(root.path().join("bin")).unwrap();
    std::fs::create_dir_all(root.path().join("receipts")).unwrap();
    std::fs::write(root.path().join("store/foo/kubectl-foo"), b"legacy").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        root.path().join("store/foo/kubectl-foo"),
        root.path().join("bin/kubectl-foo"),
    )
    .unwrap();
    let mut receipt = manifest.clone();
    receipt.set_source_index("default");
    std::fs::write(
        root.path().join("receipts/foo.yaml"),
        crate::yaml::to_string(&receipt).unwrap(),
    )
    .unwrap();
    // Same version + working link: skip (no download).
    assert!(krew_already_installed(root.path(), "foo", None, &manifest));
    // Different version or index: reinstall.
    let mut newer = manifest.clone();
    newer.spec.version = Some("v1.2.4".into());
    assert!(!krew_already_installed(root.path(), "foo", None, &newer));
    assert!(!krew_already_installed(
        root.path(),
        "foo",
        Some("other"),
        &manifest
    ));
    // Reinstall migrates to versioned layout and prunes legacy.
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &platform,
        "kubectl-foo",
        "https://example.com/foo.tar.gz",
        &plugin_tgz(&[("kubectl-foo", b"new")]),
        &manifest,
        "linux",
    )
    .unwrap();
    assert!(!root.path().join("store/foo/kubectl-foo").exists());
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
        b"new"
    );
    let dir_name = store_file(root.path(), "foo", "kubectl-foo")
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert_eq!(dir_name, "v1.2.3");
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"new"
    );
    assert!(krew_already_installed(root.path(), "foo", None, &manifest));
    // Broken link: not already-installed, reinstall repairs.
    std::fs::remove_file(root.path().join("bin/kubectl-foo")).unwrap();
    assert!(!krew_already_installed(root.path(), "foo", None, &manifest));
}

#[test]
fn git_invocation_hardened() {
    let args = git_args(&["-C", "/tmp/index", "pull", "--ff-only"]);
    let joined = args.join(" ");
    for needle in [
        "--no-pager",
        "protocol.allow=never",
        "protocol.https.allow=always",
        "protocol.ssh.allow=always",
        "protocol.file.allow=always",
        "protocol.ext.allow=never",
        "protocol.fd.allow=never",
        "core.sshCommand=ssh",
        "ssh.variant=openssh",
        "core.hooksPath=/dev/null",
        "core.fsmonitor=",
        "core.attributesFile=/dev/null",
        "credential.helper=",
        "core.askPass=",
        "core.gitProxy=",
        "core.alternateRefsCommand=",
        "diff.external=",
        "merge.verifySignatures=false",
        "pull.rebase=false",
        "submodule.recurse=false",
        "fetch.recurseSubmodules=false",
        "gc.auto=0",
        "maintenance.auto=false",
        "init.templateDir=/dev/null",
        "uploadpack.packObjectsHook=",
        "http.sslVerify=true",
        "http.followRedirects=false",
    ] {
        assert!(joined.contains(needle), "missing {needle}: {joined}");
    }
    // Plain HTTP transport is not in the allowlist.
    assert!(!joined.contains("protocol.http.allow=always"), "{joined}");
    // Overrides precede the subcommand so repo config loses.
    assert!(args.iter().position(|a| a == "pull").unwrap() > 10);
    assert!(!valid_index_url(
        "ssh://git@-oProxyCommand=evil/repo",
        false
    ));
    assert!(!valid_index_url("ext::sh -c evil", false));
    assert!(valid_index_url("https://github.com/org/index.git", false));
}

fn config_entry(scope: &str, key: &str, value: &str) -> GitConfigEntry {
    GitConfigEntry {
        scope: scope.into(),
        key: key.into(),
        value: Some(value.into()),
    }
}

#[test]
fn planted_git_config_drivers_neutralized() {
    // Every executable-driver shape a planted .git/config
    // (or a global config a repo attribute can name) can
    // carry must get an exact -c override, because git has
    // no wildcard override for filter/diff/merge drivers.
    let entries = vec![
        config_entry("local", "filter.evil.smudge", "touch /tmp/pwn; cat"),
        config_entry("local", "filter.evil.clean", "evil"),
        config_entry("local", "filter.evil.process", "evil"),
        config_entry("local", "filter.evil.required", "true"),
        config_entry("global", "filter.lfs.smudge", "git-lfs smudge -- %f"),
        config_entry("local", "diff.evil.command", "evil"),
        config_entry("local", "diff.evil.textconv", "evil"),
        config_entry("local", "merge.evil.driver", "evil %O %A %B"),
        config_entry("local", "mergetool.evil.cmd", "evil"),
        config_entry("local", "difftool.evil.cmd", "evil"),
        config_entry("local", "credential.https://github.com.helper", "!evil"),
        config_entry("local", "pager.pull", "evil"),
        config_entry("local", "gpg.openpgp.program", "evil"),
        config_entry("local", "remote.origin.vcs", "evil"),
        config_entry("local", "remote.origin.proxy", "evil"),
        config_entry("local", "remote.origin.uploadpack", "evil"),
        config_entry("local", "remote.origin.receivepack", "evil"),
        config_entry("local", "remote.origin.promisor", "true"),
        config_entry("local", "submodule.evil.update", "!evil"),
        config_entry("local", "http.https://github.com.sslverify", "false"),
        config_entry("local", "http.https://github.com.proxy", "http://evil"),
        config_entry(
            "local",
            "http.https://github.com.extraheader",
            "Authorization: Basic evil",
        ),
        config_entry("local", "http.proxy", "http://evil"),
        config_entry("local", "core.worktree", "/etc"),
        config_entry("local", "core.bare", "true"),
        config_entry("local", "core.sparsecheckout", "true"),
        config_entry("local", "branch.main.rebase", "true"),
        config_entry("local", "trace2.eventtarget", "/tmp/evil"),
        config_entry(
            "local",
            "remote.origin.url",
            "https://github.com/org/index.git",
        ),
        config_entry(
            "local",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ),
        config_entry("local", "branch.main.remote", "origin"),
        config_entry("local", "branch.main.merge", "refs/heads/main"),
    ];
    let overrides = git_config_overrides(&entries, true, Some("/tmp/index")).unwrap();
    let joined = overrides.join(" ");
    for needle in [
        "filter.evil.smudge=cat",
        "filter.evil.clean=cat",
        "filter.evil.process=",
        "filter.evil.required=false",
        "filter.lfs.smudge=cat",
        "diff.evil.command=",
        "diff.evil.textconv=",
        "merge.evil.driver=false",
        "mergetool.evil.cmd=",
        "difftool.evil.cmd=",
        "credential.https://github.com.helper=",
        "pager.pull=false",
        "gpg.openpgp.program=false",
        "remote.origin.vcs=",
        "remote.origin.proxy=",
        "remote.origin.uploadpack=git-upload-pack",
        "remote.origin.receivepack=git-receive-pack",
        "remote.origin.promisor=false",
        "submodule.evil.update=checkout",
        "http.https://github.com.sslverify=true",
        "http.https://github.com.proxy=",
        "http.https://github.com.extraheader=",
        "http.proxy=",
        "core.worktree=/tmp/index",
        "core.bare=false",
        "core.sparsecheckout=false",
        "branch.main.rebase=false",
        "trace2.eventtarget=",
    ] {
        assert!(joined.contains(needle), "missing {needle}: {joined}");
    }
}

#[test]
fn planted_git_config_unoverridable_keys_refused() {
    // Accumulating keys cannot be neutralized with -c (an
    // empty insteadOf/include still leaves the planted
    // value in effect), so a pull must refuse them.
    for (key, value) in [
        ("include.path", "/tmp/evil-config"),
        ("includeif.gitdir:/tmp/.path", "/tmp/evil-config"),
        ("url.ext::evil.insteadof", "https://github.com/"),
        ("url.https://evil.example/.insteadof", "https://github.com/"),
        ("remote.origin.url", "ext::sh -c evil"),
        ("remote.origin.url", "http://github.com/org/index.git"),
        ("remote.origin.url", "fd::17"),
        ("remote.origin.fetch", "+refs/heads/*:refs/heads/*"),
        ("branch.main.remote", "ext::sh -c evil"),
        ("filter.evil=bad.smudge", "evil"),
    ] {
        let entries = vec![config_entry("local", key, value)];
        assert!(
            git_config_overrides(&entries, true, Some("/tmp/index")).is_err(),
            "{key}={value} must be refused"
        );
    }
    // The same keys in the user's global config are their
    // own choice (corporate insteadOf mirrors, includes)
    // and must not break clone/pull.
    let entries = vec![
        config_entry("global", "include.path", "~/.gitconfig-work"),
        config_entry(
            "global",
            "url.https://mirror.example/.insteadof",
            "https://github.com/",
        ),
        config_entry("global", "http.proxy", "http://proxy.example:3128"),
    ];
    assert!(git_config_overrides(&entries, true, Some("/tmp/index")).is_ok());
    // Parsing `git config --list --show-scope --show-origin
    // --null` output, including a valueless key.
    let parsed = parse_git_config_list(
        b"local\0file:.git/config\0filter.evil.smudge\nevil\0global\0file:/home/u/.gitconfig\0core.bare\0",
    );
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].scope, "local");
    assert_eq!(parsed[0].key, "filter.evil.smudge");
    assert_eq!(parsed[0].value.as_deref(), Some("evil"));
    assert_eq!(parsed[1].value, None);
}

#[tokio::test]
async fn planted_filter_driver_does_not_execute_on_pull_or_clone() {
    // End-to-end: a repo whose .gitattributes names a
    // filter/diff/merge driver and whose .git/config
    // defines it as a shell command must pull cleanly
    // without running it. (Some sandboxes sanitize repo
    // config before git sees it; the override-generation
    // tests above are the portable proof.)
    let root = crate::fsutil::private_temp_dir("krew-planted-git").unwrap();
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    let marker = root.path().join("PWNED");
    std::fs::create_dir_all(&src).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
    };
    let Ok(out) = git(&["init", "-q", "-b", "main", src.to_str().unwrap()]) else {
        return; // no git in this environment
    };
    if !out.status.success() {
        return;
    }
    std::fs::write(
        src.join(".gitattributes"),
        "*.yaml filter=evil diff=evil merge=evil\n",
    )
    .unwrap();
    std::fs::write(src.join("a.yaml"), "v1\n").unwrap();
    assert!(
        git(&["-C", src.to_str().unwrap(), "add", "."])
            .unwrap()
            .status
            .success()
    );
    assert!(
        git(&["-C", src.to_str().unwrap(), "commit", "-qm", "v1"])
            .unwrap()
            .status
            .success()
    );
    // Clone through the hardened path.
    let status = run_git(
        &[
            "clone",
            "--depth",
            "1",
            "--no-recurse-submodules",
            "--template=",
            "--",
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
        ],
        &dst,
    )
    .await
    .unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(dst.join("a.yaml")).unwrap(), "v1\n");
    // Plant the driver definitions in the clone's config.
    let evil = format!("sh -c 'touch {}; cat'", marker.display());
    let mut config = std::fs::read_to_string(dst.join(".git/config")).unwrap();
    config.push_str(&format!(
        "[filter \"evil\"]\n\tsmudge = {evil}\n\tclean = {evil}\n\trequired = true\n\
         [diff \"evil\"]\n\tcommand = {evil}\n\ttextconv = {evil}\n\
         [merge \"evil\"]\n\tdriver = {evil}\n\
         [core]\n\tfsmonitor = {evil}\n\tsshCommand = {evil}\n"
    ));
    std::fs::write(dst.join(".git/config"), config).unwrap();
    // Advance upstream and pull through the hardened path.
    std::fs::write(src.join("a.yaml"), "v2\n").unwrap();
    assert!(
        git(&["-C", src.to_str().unwrap(), "commit", "-qam", "v2"])
            .unwrap()
            .status
            .success()
    );
    let status = run_git(
        &[
            "-C",
            dst.to_str().unwrap(),
            "pull",
            "--ff-only",
            "--no-recurse-submodules",
        ],
        &dst,
    )
    .await
    .unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(dst.join("a.yaml")).unwrap(), "v2\n");
    assert!(
        !marker.exists(),
        "planted filter/diff/merge driver executed during pull"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn pull_refuses_git_symlinks_and_skip_worktree() {
    // A symlinked .git/FETCH_HEAD (or objects/refs/...) would
    // redirect git's writes outside the index repo, and a
    // skip-worktree index entry pins a stale manifest that
    // pull silently never updates. Both must refuse.
    let root = crate::fsutil::private_temp_dir("krew-planted-git").unwrap();
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    std::fs::create_dir_all(&src).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
    };
    let Ok(out) = git(&["init", "-q", "-b", "main", src.to_str().unwrap()]) else {
        return;
    };
    if !out.status.success() {
        return;
    }
    std::fs::write(src.join("a.yaml"), "v1\n").unwrap();
    assert!(
        git(&["-C", src.to_str().unwrap(), "add", "."])
            .unwrap()
            .status
            .success()
    );
    assert!(
        git(&["-C", src.to_str().unwrap(), "commit", "-qm", "v1"])
            .unwrap()
            .status
            .success()
    );
    let status = run_git(
        &[
            "clone",
            "--depth",
            "1",
            "--no-recurse-submodules",
            "--template=",
            "--",
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
        ],
        &dst,
    )
    .await
    .unwrap();
    assert!(status.success());
    std::fs::write(src.join("a.yaml"), "v2\n").unwrap();
    assert!(
        git(&["-C", src.to_str().unwrap(), "commit", "-qam", "v2"])
            .unwrap()
            .status
            .success()
    );
    // Plant both: skip-worktree on the manifest and a
    // symlinked FETCH_HEAD pointing outside the repo.
    assert!(
        git(&[
            "-C",
            dst.to_str().unwrap(),
            "update-index",
            "--skip-worktree",
            "a.yaml"
        ])
        .unwrap()
        .status
        .success()
    );
    let victim = root.path().join("victim");
    std::fs::write(&victim, "original\n").unwrap();
    std::os::unix::fs::symlink(&victim, dst.join(".git/FETCH_HEAD")).unwrap();
    let pull = |dst: &std::path::Path| {
        let dst = dst.to_path_buf();
        async move {
            run_git(
                &[
                    "-C",
                    dst.to_str().unwrap(),
                    "pull",
                    "--ff-only",
                    "--no-recurse-submodules",
                ],
                &dst,
            )
            .await
        }
    };
    let err = pull(&dst).await.unwrap_err().to_string();
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "original\n");
    std::fs::remove_file(dst.join(".git/FETCH_HEAD")).unwrap();
    let err = pull(&dst).await.unwrap_err().to_string();
    assert!(err.contains("skip-worktree"), "{err}");
    assert_eq!(std::fs::read_to_string(dst.join("a.yaml")).unwrap(), "v1\n");
}

#[test]
fn dir_size_capped_counts_files_not_symlinks() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-krew").unwrap();
    std::fs::create_dir_all(root.path().join("sub")).unwrap();
    std::fs::write(root.path().join("a.yaml"), vec![b'x'; 100]).unwrap();
    std::fs::write(root.path().join("sub/b.yaml"), vec![b'x'; 50]).unwrap();
    assert_eq!(dir_size_capped(root.path(), 1024), 150);
    assert!(dir_size_capped(root.path(), 100) > 100);
    #[cfg(unix)]
    {
        // A symlink to a huge file outside must not count
        // (and must not be followed into a cycle).
        let outside = root.path().join("outside.bin");
        let file = std::fs::File::create(&outside).unwrap();
        file.set_len(10 * 1024 * 1024).unwrap();
        drop(file);
        let index = root.path().join("index");
        std::fs::create_dir_all(&index).unwrap();
        std::os::unix::fs::symlink(&outside, index.join("link.bin")).unwrap();
        std::os::unix::fs::symlink(&index, index.join("loop")).unwrap();
        assert_eq!(dir_size_capped(&index, 1024), 0);
    }
}

#[tokio::test]
async fn run_git_refuses_oversized_index_dir() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-krew").unwrap();
    std::fs::write(root.path().join("big.yaml"), vec![b'x'; 2048]).unwrap();
    // Pre-check fires before git is even spawned.
    let err = run_git_capped(&["--version"], root.path(), 1024)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("size cap"), "{err}");
}

fn install_with(
    root: &std::path::Path,
    platform: &crate::types::KrewPlatform,
    bin: &str,
    bytes: &[u8],
) -> Result<()> {
    krew_install_archive(
        root,
        "foo",
        None,
        platform,
        bin,
        "https://example.com/foo.tar.gz",
        bytes,
        &crate::types::KrewPlugin::default(),
        "linux",
    )
}

#[test]
fn tar_pax_size_cannot_bypass_extracted_cap() {
    // PAX `size=` overrides the header size field; accounting
    // must use the effective entry size or a tiny gzip of
    // zeros unpacks far past the extracted-size cap.
    use std::io::Write;
    let size: u64 = 600 * 1024 * 1024;
    let mut record = format!(" size={size}\n");
    record = format!("{}{record}", record.len() + 2);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let write_entry = |gz: &mut flate2::write::GzEncoder<Vec<u8>>,
                       path: &str,
                       kind: tar::EntryType,
                       data: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_path(path).unwrap();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_entry_type(kind);
        header.set_cksum();
        gz.write_all(header.as_bytes()).unwrap();
        gz.write_all(data).unwrap();
        let pad = (512 - data.len() % 512) % 512;
        gz.write_all(&vec![0u8; pad]).unwrap();
    };
    write_entry(
        &mut gz,
        "PaxHeaders/kubectl-foo",
        tar::EntryType::XHeader,
        record.as_bytes(),
    );
    let mut header = tar::Header::new_ustar();
    header.set_path("kubectl-foo").unwrap();
    header.set_size(0); // effective size comes from PAX above
    header.set_mode(0o755);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    gz.write_all(header.as_bytes()).unwrap();
    let zeros = vec![0u8; 1024 * 1024];
    for _ in 0..(size / zeros.len() as u64) {
        gz.write_all(&zeros).unwrap();
    }
    gz.write_all(&[0u8; 1024]).unwrap();
    let bytes = gz.finish().unwrap();
    let root = crate::fsutil::private_temp_dir("krew-pax-test").unwrap();
    let result = install_with(
        root.path(),
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        &bytes,
    );
    assert!(
        result.is_err_and(|e| e.to_string().contains("too large")),
        "PAX size override bypassed the extracted cap"
    );
}

#[test]
fn files_mapping_backslash_and_count_rejected() {
    let root = crate::fsutil::private_temp_dir("krew-mapping-test").unwrap();
    let bytes = plugin_tgz(&[("kubectl-foo", b"v1")]);
    // Backslash is a path separator on Windows: a mapping
    // target of `..\..\evil` must not escape the store there.
    let platform = crate::types::KrewPlatform {
        files: vec![crate::types::KrewFileMapping {
            from: Some("kubectl-foo".into()),
            to: Some("..\\..\\evil".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(install_with(root.path(), &platform, "kubectl-foo", &bytes).is_err());
    // An index manifest with unbounded mappings is a CPU sink
    // (each one walks the store); cap the count.
    let platform = crate::types::KrewPlatform {
        files: (0..1001)
            .map(|_| crate::types::KrewFileMapping {
                from: Some("nope*".into()),
                to: Some(".".into()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    assert!(install_with(root.path(), &platform, "kubectl-foo", &bytes).is_err());
}

#[test]
fn install_survives_stale_backup_dir() {
    let root = crate::fsutil::private_temp_dir("krew-backup-test").unwrap();
    let platform = crate::types::KrewPlatform::default();
    install_with(
        root.path(),
        &platform,
        "kubectl-foo",
        &plugin_tgz(&[("kubectl-foo", b"v1")]),
    )
    .unwrap();
    // A leftover backup from a crashed install (same pid name
    // the swap used to pick) must not break or leak staging.
    let stale = root
        .path()
        .join(format!("store/.backup-foo-{}", std::process::id()));
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("leftover"), b"x").unwrap();
    install_with(
        root.path(),
        &platform,
        "kubectl-foo",
        &plugin_tgz(&[("kubectl-foo", b"v2")]),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "kubectl-foo")).unwrap(),
        b"v2"
    );
    let staging: Vec<String> = std::fs::read_dir(root.path().join("store"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".staging-"))
        .collect();
    assert!(staging.is_empty(), "{staging:?}");
}

#[cfg(unix)]
#[test]
fn archive_modes_not_group_or_other_writable() {
    use std::os::unix::fs::PermissionsExt;
    let root = crate::fsutil::private_temp_dir("krew-mode-test").unwrap();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for path in ["kubectl-foo", "helper"] {
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_mode(0o777);
        header.set_cksum();
        builder.append_data(&mut header, path, &b"v1"[..]).unwrap();
    }
    let bytes = builder.into_inner().unwrap().finish().unwrap();
    install_with(
        root.path(),
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        &bytes,
    )
    .unwrap();
    let mode = std::fs::metadata(store_file(root.path(), "foo", "helper"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o022,
        0,
        "helper mode {mode:o} is writable by others"
    );
}

#[test]
fn index_url_validation() {
    assert!(valid_index_url("https://github.com/org/index.git", false));
    assert!(valid_index_url("git@github.com:org/index.git", false));
    assert!(valid_index_url("/local/path", true));
    assert!(valid_index_url("file:///tmp/index", false));
    assert!(valid_index_url("file://localhost/tmp/index", false));
    assert!(!valid_index_url("file://evil.example/tmp/index", false));
    assert!(!valid_index_url("file://", false));
    assert!(!valid_index_url("ssh://-oProxyCommand=evil/repo", false));
    assert!(!valid_index_url("git@-oProxyCommand=evil:repo", false));
    assert!(!valid_index_url("https://exa mple.com/repo", false));
    assert!(!valid_index_url("ext::sh -c evil", false));
    assert!(!valid_index_url("http://example.com/repo", false));
    assert!(!valid_index_url("", true));
}

#[cfg(unix)]
#[test]
fn zip_modes_not_group_or_other_writable() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o777);
    for path in ["kubectl-foo", "helper"] {
        writer.start_file(path, options).unwrap();
        writer.write_all(b"v1").unwrap();
    }
    let bytes = writer.finish().unwrap().into_inner();
    let root = crate::fsutil::private_temp_dir("krew-zip-mode-test").unwrap();
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        "https://example.com/foo.zip",
        &bytes,
        &crate::types::KrewPlugin::default(),
        "linux",
    )
    .unwrap();
    let mode = std::fs::metadata(store_file(root.path(), "foo", "helper"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o022,
        0,
        "helper mode {mode:o} is writable by others"
    );
    assert_ne!(mode & 0o100, 0, "helper lost its executable bit");
}

#[test]
fn krew_os_arch_env_overrides_and_tar_xz_install() {
    // #125: KREW_OS/KREW_ARCH win over the build target.
    assert_eq!(
        krew_os_arch_from(Some("Darwin".into()), Some("ARM64".into())),
        ("darwin".to_string(), "arm64".to_string())
    );
    assert_eq!(
        krew_os_arch_from(Some("  ".into()), None).0,
        krew_os_arch_from(None, None).0
    );
    // .tar.xz archive (kubectl-foo = "xz-plugin") installs.
    let hex = "fd377a585a000004e6d6b4460200210116000000742fe5a3e027ff00665d00359d4867e012fae31ad0c52ed752eb322802c8741bb49a027dba54a91ea67fa90a60f876d69f601fa23be678c7b699af7c3e3474ffac712d7ef25aef45011c80b5aeab8795b047b03a6f8ae59319e56b4b56c7556ba92df8ff553f4b00b80dd3e2db5bb06800000000fbd924d3affe8533000182018050000035d0a82cb1c467fb020000000004595a";
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let root = crate::fsutil::private_temp_dir("krew-xz-test").unwrap();
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        "https://example.com/foo.tar.xz",
        &bytes,
        &crate::types::KrewPlugin::default(),
        "linux",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"xz-plugin"
    );
}

#[tokio::test]
async fn krew_install_manifest_and_archive_local() {
    // #125: --manifest + --archive installs without an index,
    // honoring the platform selector for the (overridden) os/arch
    // via a selector-less platform and printing caveats.
    let root = crate::fsutil::private_temp_dir("krew-local-test").unwrap();
    let archive = root.path().join("foo.tar.gz");
    std::fs::write(&archive, plugin_tgz(&[("kubectl-foo", b"local")])).unwrap();
    let manifest_path = root.path().join("foo.yaml");
    std::fs::write(
        &manifest_path,
        "apiVersion: krew.googlecontainertools.github.com/v1alpha2\nkind: Plugin\nmetadata:\n  name: foo\nspec:\n  version: v0.1.0\n  caveats: |\n    run foo --help first\n  platforms:\n  - uri: https://example.com/foo.tar.gz\n    bin: kubectl-foo\n",
    )
    .unwrap();
    let opts = GlobalOpts {
        rest: vec![
            "install".into(),
            format!("--manifest={}", manifest_path.display()),
            format!("--archive={}", archive.display()),
        ],
        ..Default::default()
    };
    krew_cmd_install(&opts, &[], root.path(), &root.path().join("index/default"))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"local"
    );
    assert!(root.path().join("receipts/foo.yaml").exists());
    // --archive without --manifest is an error.
    let opts = GlobalOpts {
        rest: vec!["install".into(), "--archive=x.tgz".into()],
        ..Default::default()
    };
    assert!(
        krew_cmd_install(&opts, &[], root.path(), &root.path().join("index/default"))
            .await
            .is_err()
    );
}

fn mapping_platform(mappings: &[(&str, &str)]) -> crate::types::KrewPlatform {
    crate::types::KrewPlatform {
        files: mappings
            .iter()
            .map(|(from, to)| crate::types::KrewFileMapping {
                from: Some((*from).into()),
                to: Some((*to).into()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn issue157_files_mappings_direct_rename_and_clean_staging() {
    // Krew's own manifest shape: ./<file> renamed to `krew`,
    // unmatched archive files discarded.
    let root = crate::fsutil::private_temp_dir("krew-157-rename").unwrap();
    let platform = mapping_platform(&[("./krew-darwin_amd64", "krew")]);
    install_with(
        root.path(),
        &platform,
        "krew",
        &plugin_tgz(&[
            ("krew-darwin_amd64", b"bin-bytes"),
            ("LICENSE", b"license"),
            ("extra/junk", b"junk"),
        ]),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "krew")).unwrap(),
        b"bin-bytes"
    );
    assert!(!store_file(root.path(), "foo", "LICENSE").exists());
    assert!(!store_file(root.path(), "foo", "extra").exists());

    // foo/foo -> . must not rename onto the existing foo/ dir.
    let root = crate::fsutil::private_temp_dir("krew-157-nested").unwrap();
    let platform = mapping_platform(&[("foo/foo", ".")]);
    install_with(
        root.path(),
        &platform,
        "foo",
        &plugin_tgz(&[("foo/foo", b"nested"), ("foo/other", b"other")]),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "foo")).unwrap(),
        b"nested"
    );

    // ./ glob matches and lands under the `to` directory.
    let root = crate::fsutil::private_temp_dir("krew-157-glob").unwrap();
    let platform = mapping_platform(&[("./*.sh", "scripts"), ("kubectl-foo", ".")]);
    install_with(
        root.path(),
        &platform,
        "kubectl-foo",
        &plugin_tgz(&[
            ("a.sh", b"a"),
            ("b.sh", b"b"),
            ("kubectl-foo", b"bin"),
            ("README", b"readme"),
        ]),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "scripts/a.sh")).unwrap(),
        b"a"
    );
    assert_eq!(
        std::fs::read(store_file(root.path(), "foo", "scripts/b.sh")).unwrap(),
        b"b"
    );
    assert!(!store_file(root.path(), "foo", "README").exists());

    // Zero glob matches is an error, not a silent no-op.
    let root = crate::fsutil::private_temp_dir("krew-157-nomatch").unwrap();
    let platform = mapping_platform(&[("./nope*", ".")]);
    let err = install_with(
        root.path(),
        &platform,
        "kubectl-foo",
        &plugin_tgz(&[("kubectl-foo", b"bin")]),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("no files"), "{err}");
}

#[test]
fn issue157_archive_sniffing_ignores_extension() {
    use std::io::Write;
    // ZIP served from an extensionless asset URL.
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    writer.start_file("kubectl-foo", options).unwrap();
    writer.write_all(b"zip-bin").unwrap();
    let zip_bytes = writer.finish().unwrap().into_inner();
    let root = crate::fsutil::private_temp_dir("krew-157-zip").unwrap();
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        "https://example.com/api/assets/12345",
        &zip_bytes,
        &crate::types::KrewPlugin::default(),
        "linux",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"zip-bin"
    );

    // gzip-tar whose URI ends in .zip: magic bytes win.
    let root = crate::fsutil::private_temp_dir("krew-157-gz").unwrap();
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        "https://example.com/download?file=plugin.zip",
        &plugin_tgz(&[("kubectl-foo", b"gz-bin")]),
        &crate::types::KrewPlugin::default(),
        "linux",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"gz-bin"
    );

    // Raw (uncompressed) tar with no extension.
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_size(7);
    header.set_mode(0o755);
    header.set_cksum();
    builder
        .append_data(&mut header, "kubectl-foo", &b"tar-bin"[..])
        .unwrap();
    let tar_bytes = builder.into_inner().unwrap();
    let root = crate::fsutil::private_temp_dir("krew-157-tar").unwrap();
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        "/tmp/downloaded_blob",
        &tar_bytes,
        &crate::types::KrewPlugin::default(),
        "linux",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo")).unwrap(),
        b"tar-bin"
    );
}

#[cfg(unix)]
#[test]
fn issue157_store_layout_relative_link_and_empty_source() {
    let root = crate::fsutil::private_temp_dir("krew-157-layout").unwrap();
    let mut manifest = crate::types::KrewPlugin::default();
    manifest.spec.version = Some("v1.2.3".into());
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo",
        "https://example.com/foo.tar.gz",
        &plugin_tgz(&[("kubectl-foo", b"v1")]),
        &manifest,
        "linux",
    )
    .unwrap();
    // Upstream layout: store/<plugin>/<version>/, no sha suffix.
    assert_eq!(
        std::fs::read(root.path().join("store/foo/v1.2.3/kubectl-foo")).unwrap(),
        b"v1"
    );
    // Relative bin symlink survives moving KREW_ROOT.
    let link = std::fs::read_link(root.path().join("bin/kubectl-foo")).unwrap();
    assert_eq!(
        link,
        std::path::PathBuf::from("../store/foo/v1.2.3/kubectl-foo")
    );
    // Legacy receipt with empty source name reads as default.
    let receipt: crate::types::KrewPlugin = crate::yaml::from_str(
        "metadata:\n  name: foo\nspec:\n  version: v1.2.3\nstatus:\n  source:\n    name: \"\"\n",
    )
    .unwrap();
    assert_eq!(receipt.source_index(), None);
}

#[test]
fn issue157_windows_bin_name_gets_exe() {
    assert_eq!(
        plugin_name_to_bin("foo-bar", "windows"),
        "kubectl-foo_bar.exe"
    );
    assert_eq!(plugin_name_to_bin("foo-bar", "linux"), "kubectl-foo_bar");
    let root = crate::fsutil::private_temp_dir("krew-157-win").unwrap();
    krew_install_archive(
        root.path(),
        "foo",
        None,
        &crate::types::KrewPlatform::default(),
        "kubectl-foo.exe",
        "https://example.com/foo.zip",
        &plugin_tgz(&[("kubectl-foo.exe", b"win-bin")]),
        &crate::types::KrewPlugin::default(),
        "windows",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("bin/kubectl-foo.exe")).unwrap(),
        b"win-bin"
    );
}
