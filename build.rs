//! macOS FIPS builds link the AWS-LC FIPS module as a shared
//! library with an `@rpath` install name; without an LC_RPATH in
//! the binary it crashes at startup with "Library not loaded"
//! (#112). Embed rpaths for the layouts we ship/support: the
//! dylib next to the binary, in `../lib`, and in `deps/` (the
//! `cargo build` output tree, so `./target/debug/kube-oxide`
//! runs directly). No absolute build-machine paths: an rpath
//! into the build tree would let a distributed binary load an
//! unrelated library from a predictable location.
//!
//! Rpaths alone are not enough: aws-lc-fips-sys leaves the dylib
//! in `target/<profile>/build/aws-lc-fips-sys-*/out/build/
//! artifacts/`, none of the rpath locations, so a directly-run
//! `./target/debug/kube-oxide --version` still crashed in
//! pre-release.sh (cargo test/run mask this by setting
//! DYLD_FALLBACK_LIBRARY_PATH). Copy the dylib next to the
//! binary (and into `deps/` for test binaries run directly) so
//! the `@executable_path` rpath resolves. Linux links the FIPS
//! module statically, so this is macOS-only. `cargo install`
//! still does not install the dylib (upstream aws-lc-rs #495);
//! see SECURITY.md.
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let fips = std::env::var_os("CARGO_FEATURE_FIPS").is_some();
    if target_os != "macos" || !fips {
        return;
    }
    for rpath in [
        "@executable_path",
        "@executable_path/../lib",
        "@executable_path/deps",
    ] {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{rpath}");
    }
    copy_fips_dylibs();
}

/// OUT_DIR is `target/<profile>/build/kube-oxide-<hash>/out`
/// (with an extra `<triple>` level for cross builds, which the
/// ancestor walk absorbs). The profile dir is three levels up;
/// sibling `build/aws-lc-fips-sys-*/out/build/artifacts/` dirs
/// hold the dylib. Several hash dirs can accumulate across
/// feature/profile changes: take the newest copy of each name.
fn copy_fips_dylibs() {
    let Some(out_dir) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let Some(profile_dir) = out_dir.ancestors().nth(3).map(Path::to_path_buf) else {
        return;
    };
    let build_dir = profile_dir.join("build");
    let mut newest: Vec<(String, PathBuf, std::time::SystemTime)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(&build_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("aws-lc-fips-sys")
        {
            continue;
        }
        let artifacts = entry.path().join("out/build/artifacts");
        let Ok(files) = std::fs::read_dir(&artifacts) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if !name.starts_with("libaws_lc_fips") || !name.ends_with(".dylib") {
                continue;
            }
            let mtime = file
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            match newest.iter_mut().find(|(n, _, _)| *n == name) {
                Some(slot) if slot.2 < mtime => *slot = (name, file.path(), mtime),
                Some(_) => {}
                None => newest.push((name, file.path(), mtime)),
            }
        }
    }
    if newest.is_empty() {
        // System-installed AWS-LC (AWS_LC_FIPS_SYS_SYSTEM_DIR)
        // has no artifacts dir here; the operator owns making
        // the dylib discoverable (DYLD_LIBRARY_PATH / ../lib).
        println!(
            "cargo:warning=no libaws_lc_fips dylib found under {}; \
             macOS FIPS binary needs it next to the executable, in ../lib, \
             or on DYLD_LIBRARY_PATH",
            build_dir.display()
        );
        return;
    }
    for (name, src, _) in newest {
        for dest_dir in [profile_dir.clone(), profile_dir.join("deps")] {
            let _ = std::fs::create_dir_all(&dest_dir);
            if let Err(e) = std::fs::copy(&src, dest_dir.join(&name)) {
                println!(
                    "cargo:warning=copying {name} to {}: {e}",
                    dest_dir.display()
                );
            }
        }
    }
}
