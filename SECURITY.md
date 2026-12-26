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
FIPS mode. `scripts/pre-release.sh` builds, tests, and smoke-runs
(`--version`) this variant.

Building the FIPS variant requires Go, CMake, and a C compiler
(aws-lc-fips-sys builds AWS-LC from source); verified with
`cargo build` + `cargo test --no-default-features --features fips`
on Linux, where the FIPS module links statically.
`Dockerfile.fips` packages the same build.

On macOS the AWS-LC FIPS module is a shared library
(`libaws_lc_fips_*_crypto.dylib`) with an `@rpath` install
name; static linking is not available there (upstream
aws-lc-rs #495). The binary embeds rpaths for the dylib next
to the executable, in `../lib`, and in `deps/`, and `build.rs`
copies the dylib from the aws-lc-fips-sys artifacts dir next
to the built binary, so `./target/debug/kube-oxide` and
`./target/release/kube-oxide` run directly. A macOS FIPS
deployment must still ship that dylib in one of those rpath
locations; a bare binary copied elsewhere will not start.
`cargo install --no-default-features --features fips` does
not install the dylib: copy it next to the installed binary
(or into `../lib` relative to it), or set `DYLD_LIBRARY_PATH`
to the directory containing it.

Module/version pinning: `Cargo.lock` currently pins
`aws-lc-rs` 1.20.0 and `aws-lc-fips-sys` 0.14.6. The CMVP
certificate number and the exact validated module version /
operational environment for the AWS-LC FIPS module bundled by
that `aws-lc-fips-sys` release must be verified against the
CMVP validated-modules list and the aws-lc-rs FIPS
documentation for the pinned version before regulated use; do
not assume a certificate number from this file. Re-verify on
every `Cargo.lock` bump of either crate, and record the
verified certificate/module version in your compliance
evidence. Pre-release should run, at minimum:

    cargo build --locked --no-default-features --features fips
    cargo test --locked --no-default-features --features fips
    cargo tree --locked --no-default-features --features fips \
        | grep -E 'aws-lc|ring'
    ./target/debug/kube-oxide --version
    docker build -f Dockerfile.fips -t kube-oxide:fips .

The pre-release gate now fully wires FIPS verification: builds, tests (including TLS handshake), audits the dependency graph for non-FIPS crates, and smoke-tests the binary. All of the above steps are executed automatically.

### What the `fips` feature does not cover

The `fips` feature covers the in-process `rustls` TLS to the
Kubernetes API server (and Helm template certificate generation
via `rcgen`, which is tied to the same provider feature). Even
in a FIPS build, these paths bypass `rustls` and are **not**
covered by the AWS-LC FIPS
module; evaluate them separately for regulated use:

- **Plain-HTTP downloads are rejected in a FIPS build**:
  plain `http://` Helm repo URLs, OCI `--plain-http`, and
  localhost-registry HTTP all fail closed at the HTTP client
  unless the operator explicitly sets
  `KUBE_OXIDE_FIPS_ALLOW_HTTP=1` (an audited exception for a
  local registry/repo, never a default). In default builds the
  previous behavior stands: explicit `http://` repo URLs and
  `--plain-http` are honored, chart/plugin downloads require
  HTTPS. All download TLS is in-process `rustls` on the same
  provider as the Kubernetes client.
- **System `git`** clones/pulls Krew plugin indexes (default
  and custom), so index-fetch TLS is `git`'s, not `rustls`'.
- **Kubeconfig exec credential plugins** are external programs;
  any network or crypto they do (e.g. cloud auth) is theirs.
- **SHA-256/SHA-512 route through aws-lc-rs in a FIPS build**
  (`util::sha256_digest`/`sha512_digest`): Helm chart digests,
  OCI blob digests, Krew plugin sha256, template
  `sha256sum`/`sha512sum`, and kustomize generated-name hash
  suffixes all use the validated module there. Default builds
  use pure-Rust `sha2` (approved algorithms, unvalidated
  implementation).
- **Non-approved Sprig functions fail closed in a FIPS build**:
  `md5sum`, `sha1sum`, `bcrypt`, `htpasswd` (bcrypt/`{SHA}`/
  apr1-MD5), and `derivePassword` (scrypt) return a clear
  error instead of running non-validated crypto; a chart using
  them needs a non-FIPS build. `encryptAES`/`decryptAES` are
  not implemented in any build. Note `bcrypt` in particular:
  there is no FIPS-approved password-hashing equivalent that
  preserves Sprig output, so this is a deliberate parity break
  in FIPS builds only.
- **Other non-validated crypto crates in the graph**: `sha1`
  appears in a FIPS build's dependency graph (via
  `tungstenite`/`kube-client`, for the WebSocket handshake
  accept key — not a security boundary, but not FIPS-validated
  either). `bcrypt`/`blowfish` are *not* compiled into FIPS
  builds (the dependency is tied to the `ring` feature; the
  Sprig functions fail closed). Audit with `cargo tree
  --no-default-features --features fips` if your policy
  forbids their presence.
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

## Release signing, notarization, and verification

### macOS signing + notarization

`scripts/release.sh` codesigns the macOS binary when
`APPLE_SIGNING_IDENTITY` is set (Developer ID Application
certificate), with hardened runtime and timestamp; this path is
wired but untested without a cert (blocked on an Apple
Developer ID certificate + notarization credentials; nothing
in the repo can substitute for those). Set `NOTARY_PROFILE`
(a `notarytool` keychain profile) or `APPLE_ID` +
`APPLE_TEAM_ID` + `APPLE_APP_PASSWORD` (app-specific password)
to also notarize. Bare binaries cannot be stapled, so
Gatekeeper verifies notarization online on first run. Without
these variables, macOS tarballs are unsigned.

Fail-closed requirement for `scripts/release.sh` (specified
here; the script change itself is tracked separately): a
release that includes macOS artifacts must refuse to publish
unsigned/unnotarized macOS binaries unless the releaser passes
an explicit `--allow-unsigned` flag, and that flag must print
a loud warning naming the unsigned artifacts. Signing or
notarization failure (codesign error, `notarytool` status
other than Accepted) must abort the release, never fall back
to unsigned artifacts silently.

### Checksums, cosign, and attestation verification

Every release publishes `SHA256SUMS` (covering the tarballs
and the SBOM). Verify a download before running it:

    sha256sum --check --ignore-missing SHA256SUMS
    # macOS: shasum -a 256 --check --ignore-missing SHA256SUMS

When a release also publishes a cosign signature/bundle for
`SHA256SUMS` (keyless, Sigstore), verify it before trusting
the checksums. Releases are cut from the maintainer's laptop,
so the signing identity is the maintainer's OIDC identity,
not a CI workflow; pin the exact identity/issuer the release
notes name, e.g.:

    cosign verify-blob \
      --bundle SHA256SUMS.cosign.bundle \
      --certificate-identity <maintainer-oidc-identity> \
      --certificate-oidc-issuer <oidc-issuer> \
      SHA256SUMS

If build-provenance attestations are published for the
artifacts, verify with the GitHub CLI:

    gh attestation verify <artifact> \
      --repo sahilmgandhi/kube-oxide

`scripts/release.sh` produces a keyless `cosign sign-blob`
bundle over `SHA256SUMS` when cosign is present, and uploads
it with the release. Missing cosign warns by default;
`REQUIRE_ATTESTATION=1` makes a missing bundle fail the
release. GitHub build-provenance attestations are not
produced: they can only be minted by a CI workflow (`gh` has
no `attestation create` command) and this repo runs no GitHub
Actions. Until a cosign bundle is actually
attached to a release, `SHA256SUMS` over the GitHub release
channel is the only integrity check; do not treat the commands
above as evidence a given release is signed.
