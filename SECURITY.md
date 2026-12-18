# Security Policy

kube-oxide ports k9s, kubectl, Helm, and Krew to Rust
(`k9s-oxide`, `kubectl-oxide`, `helm-oxide`, `krew-oxide`).
They talk to your Kubernetes API server with your
kubeconfig credentials and can change cluster resources (delete,
scale, edit, exec, port-forward) when you ask them to. In the TUI,
`--readonly` turns all of that off. The CLI subcommands and the
MCP server are read-only too unless you pass `--write`, and Secret
values are redacted in their output unless you opt in.

kubectl-oxide follows kubectl's safety defaults: deleting a whole
collection requires `--all` or a selector, server-side apply only
forces field conflicts with `--force-conflicts`, kustomize will
not read files outside the kustomization root, `proxy` only
accepts localhost Host headers, and kubeconfig writes are atomic
with 0600 permissions. Client-side apply stores the full manifest
(including Secret data) in the last-applied annotation, same as
kubectl.

## Maturity and safe adoption

- **Read-only first:** `k9s-oxide --readonly`, read-only
  `kubectl-oxide` queries, `helm-oxide template`/`lint`, and local
  `krew-oxide` are the recommended starting point.
- **Verify before production:** mutating `kubectl-oxide` commands
  (`apply`, `patch`, `delete`, `drain`, `cp`, `exec`, `ctx`,
  `kubecm`) and `k9s-oxide mcp --write`. Prefer read-only MCP.
- **Experimental:** `helm-oxide` release mutations (`install`,
  `upgrade`, `rollback`, `uninstall`) until template and lifecycle
  parity is proven on your charts; diff template output against
  upstream Helm first.

## Reporting a vulnerability

Please report security issues privately via GitHub Security
Advisories on this repository ("Security" tab -> "Report a
vulnerability"), or open an issue if the problem is not sensitive.
Do not include kubeconfig contents, tokens, or cluster credentials
in reports.

## Supported versions

Only the latest release / `master` is supported.

Helm and Krew downloads are HTTPS-only with checksum verification
(chart digests, plugin sha256). Chart `.Files` access is confined
to the chart directory. Krew plugins are executables installed
under your Krew root; only install plugins you trust.

## TLS / cryptography

Default builds use `rustls` with the `ring` crypto provider.
`ring` is not a FIPS 140-2/140-3 validated module.

For FIPS-mandated environments, build with the opt-in `fips`
feature, which switches the provider to `aws-lc-rs` with its
FIPS feature (AWS-LC FIPS 140-3 validated module):

    cargo build --release --no-default-features --features fips

Building the FIPS variant requires Go, CMake, and a C compiler
(aws-lc-fips-sys builds AWS-LC from source); verified with
`cargo check --no-default-features --features fips` on Linux.

FIPS builds are not currently published as release artifacts;
build from source and validate against your compliance
requirements (module version, operational environment) before
use in regulated environments.

## Signed macOS releases

`scripts/release.sh` codesigns macOS binaries when
`APPLE_SIGNING_IDENTITY` is set (Developer ID Application
certificate), with hardened runtime and timestamp. Set
`NOTARY_PROFILE` (a `notarytool` keychain profile) or
`APPLE_ID` + `APPLE_TEAM_ID` + `APPLE_APP_PASSWORD`
(app-specific password) to also notarize. Bare binaries
cannot be stapled, so Gatekeeper verifies notarization
online on first run. Without these variables, macOS
tarballs are unsigned.
