//! macOS FIPS builds link the AWS-LC FIPS module as a shared
//! library with an `@rpath` install name; without an LC_RPATH in
//! the binary it crashes at startup with "Library not loaded"
//! (#112). Embed rpaths for the layouts we ship/support: the
//! dylib next to the binary, in `../lib`, and in `deps/` (the
//! `cargo build` output tree, so `./target/debug/kube-oxide`
//! runs directly). No absolute build-machine paths: an rpath
//! into the build tree would let a distributed binary load an
//! unrelated library from a predictable location.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let fips = std::env::var_os("CARGO_FEATURE_FIPS").is_some();
    if target_os == "macos" && fips {
        for rpath in [
            "@executable_path",
            "@executable_path/../lib",
            "@executable_path/deps",
        ] {
            println!("cargo:rustc-link-arg=-Wl,-rpath,{rpath}");
        }
    }
}
