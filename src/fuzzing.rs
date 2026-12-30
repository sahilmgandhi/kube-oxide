// SPDX-License-Identifier: Apache-2.0
//! Fuzzing entry points (cargo-fuzz targets in `fuzz/`).
//! Parsers only: no network, filesystem, or cluster access.

/// Feed arbitrary bytes to the YAML/JSON manifest parsers.
/// Errors are expected; panics are bugs.
pub fn parse_manifest(data: &[u8]) {
    if data.len() > 1_000_000 {
        return;
    }
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    let _ = crate::yaml::from_str_multiple::<serde_json::Value>(s);
    let _ = crate::yaml::from_str_strict::<serde_json::Value>(s);
    let _ = serde_json::from_str::<serde_json::Value>(s);
}
