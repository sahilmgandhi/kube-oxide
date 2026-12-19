# Security Policy

kube-oxide ports k9s, kubectl, Helm, and Krew to Rust in one
binary (`k9s-oxide`, `kubectl-oxide`, `helm-oxide`, and
`krew-oxide` are symlink names for it). It talks to your
Kubernetes API server with your
kubeconfig credentials and can change cluster resources (delete,
scale, edit, exec, port-forward) when you ask them to. In the TUI,
`--readonly` turns all of that off (enforced at action dispatch,
including plugins and benchmarks, and hot-reloaded from config).
The CLI subcommands and the MCP server are read-only too unless
you pass `--write`, and Secret values are redacted in their
output — including Secrets nested inside other objects — unless
you opt in. Credential-bearing URLs are never echoed in error
messages, and cluster/index-controlled text is stripped of
terminal escape and bidi-spoofing characters before printing.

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

Helm chart and Krew plugin downloads are HTTPS-only with checksum
verification (chart digests, plugin sha256); see the TLS section
below for the exceptions (chart-repo index fetch, OCI
`--plain-http`/localhost). Chart `.Files` access is confined
to the chart directory. Krew plugins are executables installed
under your Krew root; only install plugins you trust.

## TLS / cryptography

Default builds use `rustls` with the `ring` crypto provider.
`ring` is not a FIPS 140-2/140-3 validated module.

For FIPS-mandated environments, build with the opt-in `fips`
feature, which switches the provider to `aws-lc-rs` with its
FIPS feature (AWS-LC FIPS 140-3 validated module):

    cargo build --release --no-default-features --features fips

`ring` and `fips` are mutually exclusive: enabling both (or
neither) is a compile-time error, so `--features fips` without
`--no-default-features`, and `--all-features`, do not build.
At startup the binary installs the aws-lc-rs provider as the
rustls process default and refuses to start unless it reports
FIPS mode. `scripts/pre-release.sh` compile-checks this variant.

Building the FIPS variant requires Go, CMake, and a C compiler
(aws-lc-fips-sys builds AWS-LC from source); verified with
`cargo check --no-default-features --features fips` on Linux.

### What the `fips` feature does not cover

The `fips` feature covers the in-process `rustls` TLS to the
Kubernetes API server (and Helm template certificate generation
via `rcgen`, which is tied to the same provider feature). Even
in a FIPS build, these paths bypass `rustls` and are **not**
covered by the AWS-LC FIPS
module; evaluate them separately for regulated use:

- **Plain-HTTP downloads**: Helm chart-repo index fetches accept
  plain `http://` repo URLs, and OCI pulls accept
  `--plain-http` (and default to HTTP for localhost
  registries); chart and plugin downloads themselves require
  HTTPS. All other download TLS (repo indexes, charts, OCI
  registries, Krew plugins) is in-process `rustls` on the same
  provider as the Kubernetes client.
- **System `git`** clones/pulls Krew plugin indexes (default
  and custom), so index-fetch TLS is `git`'s, not `rustls`'.
- **Kubeconfig exec credential plugins** are external programs;
  any network or crypto they do (e.g. cloud auth) is theirs.
- **Checksum/hash verification uses pure-Rust `sha2`**
  (SHA-256/SHA-512), which is not a FIPS validated module:
  Helm chart digests, OCI blob digests, Krew plugin sha256,
  Helm template `sha256sum`-style functions, and kustomize
  generated-name hash suffixes. The algorithms are approved;
  the implementation is not validated.
- **`aws-lc-sys` (non-FIPS) still appears in `Cargo.lock` and
  the dependency graph** of a FIPS build, because upstream
  `rustls`'s `aws-lc-rs` feature enables it alongside
  `aws-lc-fips-sys`. With the `fips` feature on, `aws-lc-rs`
  selects `aws-lc-fips-sys` for its implementation and the
  startup check above verifies the installed provider reports
  FIPS mode, but the non-FIPS crate is present in the build
  graph and may be compiled as a dependency. If your policy
  forbids that, audit the build output (e.g. `cargo tree
  --no-default-features --features fips`) before deploying.

FIPS builds are not currently published as release artifacts;
build from source and validate against your compliance
requirements (module version, operational environment) before
use in regulated environments.

## Signed macOS releases

`scripts/release.sh` codesigns the macOS binary when
`APPLE_SIGNING_IDENTITY` is set (Developer ID Application
certificate), with hardened runtime and timestamp; this path is
wired but untested without a cert. Set
`NOTARY_PROFILE` (a `notarytool` keychain profile) or
`APPLE_ID` + `APPLE_TEAM_ID` + `APPLE_APP_PASSWORD`
(app-specific password) to also notarize. Bare binaries
cannot be stapled, so Gatekeeper verifies notarization
online on first run. Without these variables, macOS
tarballs are unsigned.
