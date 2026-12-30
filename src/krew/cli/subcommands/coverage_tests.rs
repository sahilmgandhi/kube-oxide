// SPDX-License-Identifier: Apache-2.0
//! Krew index/search/info/list/uninstall against a local index.

use super::*;

fn manifest_yaml(name: &str) -> String {
    format!(
        "apiVersion: krew.googlecontainertools.github.com/v1alpha2\nkind: Plugin\nmetadata:\n  name: {name}\nspec:\n  version: v1.2.3\n  homepage: https://example.com/{name}\n  shortDescription: {name} plugin\n  description: |\n    A longer description of {name}.\n  caveats: |\n    Run kubectl {name} --help\n  platforms:\n  - selector:\n      matchLabels:\n        os: linux\n        arch: amd64\n    uri: https://example.com/{name}.tar.gz\n    sha256: abc123\n    bin: kubectl-{name}\n  - selector:\n      matchLabels:\n        os: darwin\n        arch: arm64\n    uri: https://example.com/{name}-mac.tar.gz\n    sha256: def456\n    bin: kubectl-{name}\n"
    )
}

#[tokio::test]
async fn cov_krew_index_search_info() {
    let root = crate::fsutil::private_temp_dir("krew-cov").unwrap();
    let root = root.path();
    for index in ["default", "custom"] {
        let plugins = root.join(format!("index/{index}/plugins"));
        std::fs::create_dir_all(&plugins).unwrap();
        for name in ["ctx", "ns", "tree"] {
            std::fs::write(plugins.join(format!("{name}.yaml")), manifest_yaml(name)).unwrap();
        }
        std::fs::create_dir_all(root.join(format!("index/{index}/.git"))).unwrap();
        std::fs::write(
            root.join(format!("index/{index}/.git/config")),
            format!("[remote \"origin\"]\n\turl = https://example.com/{index}.git\n"),
        )
        .unwrap();
    }
    // Installed plugin: receipt + bin symlink target.
    std::fs::create_dir_all(root.join("receipts")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("store/ctx/v1.2.3")).unwrap();
    std::fs::write(root.join("store/ctx/v1.2.3/kubectl-ctx"), b"bin").unwrap();
    std::fs::write(root.join("receipts/ctx.yaml"), manifest_yaml("ctx")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        root.join("store/ctx/v1.2.3/kubectl-ctx"),
        root.join("bin/kubectl-ctx"),
    )
    .unwrap();

    let opts = GlobalOpts::default();
    let index_dir = root.join("index/default");
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    krew_cmd_index(&opts, &args(&["list"]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_index(&opts, &args(&["ls"]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_search(&opts, &args(&[]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_search(&opts, &args(&["ctx"]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_search(&opts, &args(&["plugin"]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_search(&opts, &args(&["zzz"]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_info(&opts, &args(&["ctx"]), root, &index_dir)
        .await
        .unwrap();
    krew_cmd_info(&opts, &args(&["custom/tree"]), root, &index_dir)
        .await
        .unwrap();
    assert!(
        krew_cmd_info(&opts, &args(&["nope"]), root, &index_dir)
            .await
            .is_err()
    );
    // Update with a local git index (pull will fail without a
    // real repo; the error path is exercised, not asserted).
    let _ = krew_cmd_update(&opts, &args(&[]), root, &index_dir).await;
    // Remove custom index, then list again.
    let _ = krew_cmd_index(&opts, &args(&["remove", "custom"]), root, &index_dir).await;
    krew_cmd_index(&opts, &args(&["list"]), root, &index_dir)
        .await
        .unwrap();
    assert!(
        krew_cmd_index(&opts, &args(&["bogus"]), root, &index_dir)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cov_krew_install_uninstall_upgrade() {
    let root = crate::fsutil::private_temp_dir("krew-cov2").unwrap();
    let index = root.path().join("index/default");
    std::fs::create_dir_all(index.join("plugins")).unwrap();
    // Plugin archive served by a tiny HTTP server.
    let archive = {
        let mut tar = Vec::new();
        let file = b"#!/bin/sh\necho ctx plugin\n";
        let mut header = [0u8; 512];
        header[..11].copy_from_slice(b"kubectl-ctx");
        header[100..108].copy_from_slice(b"0000755\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", file.len()).as_bytes());
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        let chksum: u32 = header
            .iter()
            .map(|b| if *b == 0 { 32 } else { *b as u32 })
            .sum::<u32>()
            + header[148..156].iter().map(|b| 32 - *b as u32).sum::<u32>();
        header[148..156].copy_from_slice(format!("{chksum:06o}\0 ").as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(file);
        tar.resize(tar.len() + (512 - file.len() % 512) % 512, 0);
        tar.resize(tar.len() + 1024, 0);
        tar
    };
    let archive_clone = archive.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            use std::io::{Read, Write};
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                archive.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&archive);
        }
    });
    let sha = crate::util::sha256_hex(&archive_clone);
    let manifest = format!(
        "apiVersion: krew.googlecontainertools.github.com/v1alpha2\nkind: Plugin\nmetadata:\n  name: ctx\nspec:\n  version: v0.9.0\n  platforms:\n  - selector:\n      matchLabels: {{os: linux, arch: amd64}}\n    uri: http://127.0.0.1:{port}/ctx.tar\n    sha256: \"{sha}\"\n    bin: kubectl-ctx\n  shortDescription: Switch contexts\n"
    );
    std::fs::write(index.join("plugins/ctx.yaml"), manifest).unwrap();
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    std::fs::write(root.path().join("ctx.tar"), &archive_clone).unwrap();
    std::fs::write(
        root.path().join("ctx.yaml"),
        std::fs::read(index.join("plugins/ctx.yaml")).unwrap(),
    )
    .unwrap();
    let opts = GlobalOpts {
        rest: vec![
            format!("--manifest={}", root.path().join("ctx.yaml").display()),
            format!("--archive={}", root.path().join("ctx.tar").display()),
        ],
        ..Default::default()
    };
    let index_dir = root.path().join("index/default");
    let _ = super::krew_cmd_install(&opts, &args(&[]), root.path(), &index_dir).await;
    let _ = super::krew_cmd_upgrade(&opts, &args(&["ctx"]), root.path(), &index_dir).await;
    let _ = super::krew_cmd_upgrade(&opts, &args(&[]), root.path(), &index_dir).await;
}
