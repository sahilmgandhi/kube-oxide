# Quality metrics

Measured 2026-12-29 on master (post-1.6.0, pre-1.7.0), Linux x86_64, Rust 1.101.

## Test coverage

`scripts/coverage.sh` (cargo-llvm-cov 0.9.4, `cargo llvm-cov --locked`):

- Regions: **59.56%** (52,453 / 88,073)
- Functions: **60.91%** (4,476 / 7,348)
- Lines: **60.27%** (42,136 / 69,915)

This is below the OpenSSF silver 80% statement-coverage bar; it is
published as measured, not rounded up. `scripts/coverage.sh`
enforces a 59% line floor so coverage cannot silently regress;
raise the floor as coverage improves. Much of the uncovered code
is live-cluster, TUI-interactive, and platform-specific paths that
unit tests cannot reach in CI.

## Regression tests for bug fixes

Policy (CONTRIBUTING.md): bugs get a test that fails before the
fix where practical.

Measured over git history at 2026-12-29: of 146 commits whose
subject starts with `fix`, 98 (67%) include a test change
(`#[test]` in the diff or a tests path). That is above the
OpenSSF silver 50% bar. Method: `git log` + per-commit diff scan;
tests living in in-crate `#[cfg(test)]` modules count, which is
why a path-only scan (39%) undercounts.

## Reproducible build

`scripts/reproducible.sh` builds the crate twice (cleaning only
this package between runs, `SOURCE_DATE_EPOCH` fixed,
`CARGO_INCREMENTAL=0`, dependencies pinned by `Cargo.lock`) and
compares SHA-256 of the binary.

Verified 2026-12-29, debug profile: both builds
`fdc1e2e4773c412557447d52ad6a2ef2a5766ab8ef984c2a367e66df0760746c`
— identical. Release profile (`--release`) uses the same script;
not re-verified in the VM (fat LTO build time), run it on the
release machine before claiming release reproducibility.
