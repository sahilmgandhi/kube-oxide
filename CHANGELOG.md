# Changelog

All notable changes to kube-oxide are recorded here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/).
`scripts/release.sh` uses the section for the version being
released as the GitHub release notes, and refuses to build a
release whose version has no section here.

## [1.1.0] - 2026-12-25

### Changed

- Minimum supported Rust version is now 1.101. Release binaries
  use `trim-paths`, so local build paths no longer leak into them.
- Adopted standard-library APIs stabilized since Rust 1.95
  (`trim_prefix`/`trim_suffix`, `strip_circumfix`,
  `from_utf8_lossy_owned`, `split_once`, and friends).

### Fixed

- Audit of issues #1–125: items that were still broken after
  earlier fixes, including SSRF/proxy vetting, TUI plugin
  `$IMAGE` shell quoting, Helm repository credentials, watch
  410 relisting, several missing kubectl flags and subcommands,
  CRD short-name resolution from discovery, `derivePassword`
  through the template surface, and `helm help --help`.
- Kustomize `labels.includeTemplates` now defaults to false,
  matching kubectl; `config view --flatten` implies `--raw`,
  matching kubectl (it prints tokens and certificate data).
- Release script: macOS publishing fails closed when unsigned,
  cosign provenance bundle over `SHA256SUMS`, SBOM now carries
  per-dependency licenses, FIPS gate builds and tests instead
  of only checking.
- FIPS test suite passes: tests that exercise non-FIPS behavior
  (scrypt `derivePassword`, plain-HTTP metadata URLs) now assert
  the FIPS refusal instead of expecting success.

### Known issues

- Docker images still pin Rust 1.100.1, below the new MSRV,
  until Docker Hub publishes an official 1.101 image.
- Some functions and files have regrown past the size limits
  from issue #87; a scoped refactor is still owed.

## [1.0.0] - 2026-12-20

### Added

- First stable release: k9s, kubectl, Helm, and Krew ports in
  one multicall binary (`kube-oxide`, with `k9s-oxide`/`k9so`,
  `kubectl-oxide`/`ko-ctl`, `helm-oxide`/`h-o`, and
  `krew-oxide`/`k-o` as symlink or selector names), plus stern,
  tree, capacity, ctx/ns, Popeye, conform, and kubecm as
  kubectl-oxide subcommands.
- Agent surface: structured JSON CLI and an MCP stdio server,
  read-only unless `--write` is given, with Secret redaction by
  default.
- Optional FIPS build (`--no-default-features --features fips`)
  routing TLS and hashing through aws-lc-rs; non-FIPS algorithms
  and plain HTTP are refused.
- Homebrew formula, release tarballs with SBOM and SHA256SUMS,
  and a dark-mode project site.

### Changed

- Typed projections replace `serde_json::Value` outside the
  genuinely schemaless areas (Helm templating, kustomize,
  conform schemas, generic manifests, JSONPath).
- Clap-based flag parsing for kubectl/helm/krew, replacing the
  hand-rolled tokenizer.
- YAML moved to `serde-saphyr`, dropping `unsafe-libyaml`.

## [0.6.0] - 2026-12-18

### Changed

- Single multicall binary packaging: tarballs, Docker, and
  Homebrew install `kube-oxide` plus eight symlinks. Plain
  `cargo install kube-oxide` users use the selector form
  (`kube-oxide kubectl ...`) or create symlinks themselves.
- In-process HTTPS downloads; no `curl`, external `helm`, or
  external `tar` shell-outs remain.

### Fixed

- Issues #58–82: dry-run honored across mutating commands,
  rollout status, drain preflight and PDB handling, Helm hooks
  and CRD ordering, OCI SSRF and credential-leak hardening,
  YAML octal/duplicate-key/multi-document behavior.

## [0.5.0] - 2026-12-18

### Fixed

- Issues #44–57: exec credential plugin environment, Secret
  redaction and MCP guards, Helm ownership and uninstall
  namespaces, server-side table output and aggregated
  discovery, FIPS/ring mutual exclusion.

## [0.4.0] - 2026-12-17

### Fixed

- Issues #32–43: strict flag parsing, Helm template
  performance, test coverage, packaging, and documentation
  accuracy.

## [0.3.0] - 2026-12-17

### Fixed

- Issues #6–31 across kubectl, Helm, k9s, and packaging,
  including context/namespace handling, kubecm collisions,
  port-forward address forms, and kustomize generators.

## [0.2.0] - 2026-12-17

### Security

- Upgraded `zip` to fix CVE-2026-115905.

## [0.1.22] - 2026-12-17

### Fixed

- Rapid patch releases while the four tool ports were brought
  up to parity; see the git history for the individual fixes.

## [0.1.1] - 2026-12-17

### Added

- One-command publish flow and refreshed benchmarks.

## [0.1.0] - 2026-12-16

### Added

- First crates.io release. Rust ports of k9s, kubectl, Helm,
  and Krew in a single crate, with demo mode, k9s-compatible
  config/aliases/skins/plugins, and mock-apiserver tests.
