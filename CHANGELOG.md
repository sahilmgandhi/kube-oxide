# Changelog

All notable changes to kube-oxide are recorded here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/).
`scripts/release.sh` uses the section for the version being
released as the GitHub release notes, and refuses to build a
release whose version has no section here.

## [Unreleased]

### Added

- `-o kyaml` output (KEP-5295) and `kubectl-oxide kuberc view|set` with defaults (e.g. default output) applied.
- `kubectl-oxide set env --list [--resolve] [--all]`.

### Fixed

- Upstream bug sweep: `get --watch -f empty` errors instead of panicking; describe service/ingress handles EndpointSlice ports with no number; `--raw` stays rejected on create/replace/delete so `--dry-run` cannot be ignored; `run --rm` delete failure and cordon/drain failures exit nonzero; `events --for=pod/` is rejected; jsonpath prints integral floats as integers; `--sort-by` on non-scalar fields does not panic; incomplete pulse chart palettes are padded; helm view caches decoded releases by resourceVersion (metadata-only refresh); named ports resolve in `k9scli.io/auto-port-forwards`; log filter applies to the whole buffer; invalid shell-pod limits are dropped; valueless alias entries are skipped; exec credential plugin stderr is captured in the TUI instead of corrupting it.

## [1.7.1] - 2026-12-30

Patch: scorecard and CI hardening, badge added.

### Added

- OpenSSF Scorecard badge in README.

### Changed

- CI workflow hardened: top-level `permissions: contents: read`; all actions pinned by commit SHA; scorecard workflow permissions tightened; new CodeQL Rust workflow.

## [1.7.0] - 2026-12-29

Minor: man pages, shell completions, and project infrastructure
(CI, governance, OpenSSF/quality docs). No breaking change.

### Added

- Man pages and bash/zsh/fish completions for all four tools
  (`man/`, `completions/`), installed by Homebrew; regenerate with
  `kube-oxide generate-man` / `generate-completions`.
- GitHub Actions CI on push and pull request: fmt, clippy, tests,
  and a FIPS build+test job; Dependabot (cargo, weekly).
- Coverage, fuzz, and reproducible-build helper scripts
  (`scripts/coverage.sh`, `scripts/fuzz.sh`,
  `scripts/reproducible.sh`).
- Project docs: governance, roadmap, architecture, assurance case,
  credential agility, quality metrics, and OpenSSF Best Practices
  checklist; PR/issue templates, code of conduct, support,
  citation, examples and editorconfig.
- OpenSSF Best Practices badge in the README.

### Changed

- `scripts/release.sh --publish` now requires a keyless cosign
  signature over `SHA256SUMS`; the published GitHub release
  includes the `.cosign.bundle` provenance file.
- Scripts (`scripts/*.sh`, `scripts/*.py`) keep their executable
  bit in git again after snapshot pushes stripped it.

## [1.6.0] - 2026-12-29

Minor release: the friend-dogfooding audit (#161-169) worked
through end to end — security, data-loss, panic/hang, and
correctness fixes, then the performance batches — plus MCP
tools running in-process. No intended breaking API change;
behavior changes that align with upstream or fail closed are
called out under "Changed".

### Added

- All 43 MCP tools now run in-process (value-returning cores
  on the connected client, captured-output cores for
  apply/drain/helm writes): no cold subprocess, re-auth, or
  re-discovery per tool call. Tool annotations are literal in
  the source so static directory scanners can read them.
- HTTP keep-alive connection pool for chart/repo/OCI
  downloads (keyed by origin, vetted addresses, proxy, and
  TLS identity; DNS still vetted per request), gzip
  responses, Helm index ETag/Last-Modified revalidation,
  dependency index deduplication, and a content-addressed
  chart archive cache (only sha256-verified bytes are
  stored or returned).
- `kubectl wait`, `delete --wait`, `rollout status`,
  `drain`, and `helm uninstall --wait` watch instead of
  sleep-polling (poll fallback when watch is unavailable).
  Server-side label/field selectors on the remaining
  client-filter paths; PartialObjectMetadataList / limit=1
  counts where only names or counts are needed.
- Dockerfiles pin the official `rust:1.101.0` image and
  Homebrew's rust formula meets the 1.101 MSRV again
  (#141 closed out).

### Changed

- Helm template size caps fail loudly instead of silently
  clamping: `until`, `repeat`, `rand*`, `indent`/`nindent`,
  `wrap`, and `printf` width are exact within
  the template budget and error beyond it; `trunc` is exact
  at any length. Charts that relied on truncated output
  will now render fully or error.
- Malformed Helm manifests error instead of being silently
  dropped (a dropped object could then be pruned on
  upgrade); `helm rollback` honors `--dry-run`/`--wait`/
  `--force`, and `--cleanup-on-fail` no longer deletes
  release pods on unrelated errors.
- Kubernetes API responses are capped (128 MiB body,
  1 MiB error) instead of buffered unbounded.

### Fixed

- Security: arch-correct `O_NOFOLLOW` on ARM Linux, TUI
  plugin shell/interpreter injection bypasses, Agent/TUI
  Secret redaction bypasses, cross-origin TLS credential
  leaks, `kubectl proxy` path-normalization bypass, krew
  git redirect downgrade, FIPS RNG via the validated DRBG,
  MCP selector injection and error-text Secret leaks, and
  poisoned Helm index validators.
- Data loss: atomic named lists replace wholesale in
  three-way apply, server-side-apply prune eligibility,
  `set selector` nulls removed keys, CronJob pod-spec path,
  `create role --resource` parsing, TUI synthetic-view
  actions hitting the displayed row, kubeconfig
  counterpart-field and multi-file `unset` handling, and
  `helm pull` preserving the original archive bytes.
- Panics/hangs: exec-plugin stdout drop, post-renderer and
  MCP pipe deadlocks, drain identity tracking,
  `--timeout=0` semantics, TUI out-of-bounds/overflow
  panics, `fromToml` depth cap, and overflow-safe template
  arithmetic.
- Performance: Helm dispatch/in-place set/append/merge
  (synthetic merge loop 27.4s → 1.16s, set loop 3.2s →
  0.5s), TUI watch bursts and viewport-only rows
  (synthetic 100-event burst 108s → 18ms), in-memory
  discovery cache, and borrowed jsonpath/conform `$ref`
  evaluation. Synthetic debug-build numbers; see #165-169.
- Regression (#170): Helm dispatch guards dropped
  `mustRegexReplaceAll`, `(must)RegexReplaceAllLiteral`, and
  `durationWeeks`, breaking charts that use them (e.g.
  kube-prometheus-stack); restored, with a guard-coverage
  test so dispatch tables can't silently drop functions.
- Benchmarks refreshed on Apple M4 Max for 1.6.0 (#171);
  README/docs/site tables updated.

## [1.5.1] - 2026-12-27

Patch: Apple codesigning/notarization removed from release.sh (unsigned macOS binaries ship by default; the fail-closed unsigned gate and `--allow-unsigned` opt-out are gone), M8ven MCP certification badge in README.

### Added

- M8ven MCP certification badge in README top badge row

### Changed

- Apple codesigning and notarization blocks removed from `scripts/release.sh`; macOS publishing is unsigned by default (Gatekeeper online checks apply)
- `--allow-unsigned` flag removed; the unsigned gate is permanently gone

## [1.5.0] - 2026-12-27

Minor: MCP surface expansion
- Explicit MCP tool annotations (`readOnlyHint`, `destructiveHint`,
  `idempotentHint`, `openWorldHint`) on all tools so clients can
  gate approvals per tool
- Expanded MCP to kubectl/helm/krew tools: 27 read-only tools
  (`resources`, `list`, `get`, `describe`, `logs`, `events`,
  `pulse`, `sanitize`, `api_resources`, `top`, `explain`, `auth_can_i`,
  `auth_whoami`, `tree`, `capacity`, `rollout_status`,
  `rollout_history`, `conform`, `helm_list`, `helm_status`,
  `helm_history`, `helm_template`, `helm_lint`, `helm_search`,
  `krew_search`, `krew_info`, `krew_list`) and 16 mutating tools
  (`scale`, `restart`, `delete`, `apply`, `patch`, `label`,
  `annotate`, `rollout`, `cordon`, `uncordon`, `drain`, `taint`,
  `helm_install`, `helm_upgrade`, `helm_uninstall`, `helm_rollback`)
- MCP is read-only by default; `--write` or `write: true` exposes
  mutating tools
- Manifests and Helm values passed as strings (`manifest`,
  `values_yaml`, `set`), not file paths
- MCP tool calls are single request/response; no streaming or
  pseudo-terminal operations (`exec`, `attach`, `port-forward`,
  `cp`, `proxy`, `debug`, watch, stern follow)
- Not exposed interactively: config/plugin mutation (`ctx`/`ns`
  switching, `kubecm`, krew install/uninstall, helm repo/plugin
  management)
- `--readonly` server config or `readOnly` flag never exposes
  mutating tools

### Added

- MCP tool annotations (`readOnlyHint`, `destructiveHint`,
  `idempotentHint`, `openWorldHint`) on all 43 tools
- Full MCP tool list documented: 27 read-only + 16 mutating

### Changed

- MCP surface restructured: read-only tools listed first, then
  mutating tools behind `--write`
- Manifest/values handling: string payloads instead of file paths
- All tools now carry explicit MCP annotations matching their
  actual behavior

### Known issues

- Docker images still pin Rust 1.100.1, below the new MSRV 1.101,
  until Docker Hub publishes an official 1.101 image.
- Some functions and files have regrown past the size limits from
  issue #87; a scoped refactor is still owed.

## [1.4.1] - 2026-12-27

Patch: RSA 0.9.10 → 0.10.0, fixing RUSTSEC-2023-0071
(Marvin Attack timing sidechannel) in `genPrivateKey "rsa"`;
`cargo audit` is clean again.

## [1.4.0] - 2026-12-26

Minor release: large parity/feature batch since 1.3.1
(issues #135-157 plus the security and simplification passes),
no intended breaking API change. Behavior changes that align
with upstream are called out under "Changed" — read those
before upgrading scripts or muscle memory.

### Added

- `HELM_DRIVER=sql`: Postgres release storage compatible with
  upstream Helm's SQL driver (`releases_v1`/`custom_labels_v1`,
  `HELM_DRIVER_SQL_CONNECTION_STRING`, `PG*` fallbacks, pq
  sslmodes). Default build only; the FIPS build fails closed
  on it (Postgres SCRAM/MD5 auth is not FIPS-validated) (#148).
  `configmap` and `memory` drivers also work.
- `helm push` to OCI registries, stored-credential and
  credential-helper support, Docker Hub name normalization,
  SemVer `--version` constraints for repo/OCI/dependency
  charts, `--devel`, `--verify`/`--keyring` on chart downloads,
  `repositories.yaml` TLS fields, live `.Capabilities` on
  install/upgrade, subchart CRDs, and `kubeVersion` enforcement
  (#149).
- Helm template/Sprig: YAML/JSON values decode as `float64`
  like Go, `encryptAES`/`decryptAES`, `html`/`js`/`call`,
  `toYamlPretty`, duration helpers, RSA `genPrivateKey`,
  `else with`, block-define overrides, multi-alias subcharts,
  import-values, subchart `values.schema.json` validation with
  `--skip-schema-validation`, and fuller `--set`/`--set-string`
  strvals parsing (#150, #151).
- kubectl-oxide: three-way strategic merge apply with prune
  allowlists, server-side apply field-manager handling, diff
  via server dry-run, exec credential refresh on
  `expirationTimestamp`, events watch in `-o json|yaml`,
  `auth whoami` UID and structured output, and streaming
  `get -o json` that no longer clones the whole list
  (#136, #137, #142, #146).
- k9s-oxide: plugin scopes/aliases, `background: true`,
  `inputs:`, `pipes:`, `override: true`, `plugins/*.yaml`
  loading, command tokens (`:po /filter`, `:po app=web`,
  `:po @ctx`, `:ns <ns>`, `:dir <path>`), regex `/` filter over
  rendered cells, selector-based Enter drill-downs, per-context
  skin, and `namespace.active: all` (#152, #155, #156).
- Benchmarks re-measured on an Apple M4 Max against current
  upstream (k9s v0.60.0, kubectl v1.36.1, Helm v4.3.3,
  Krew v0.5.0); README, site, and per-tool docs updated,
  including the tradeoffs (#160).

### Changed

- TUI safety keys now match upstream k9s: mutation keys ask
  first (`r` restart/drain, node `c`/`u`, CronJob `t`/`s`/`u`),
  Ctrl-d delete dialog offers propagation/force, marked
  Shift-K kills, Ctrl-k force-kills pods only, sort keys are
  Shift-N/A/P/S/R/O, annotate moved to Shift-M, `n` copies the
  namespace (picker is Ctrl-n), and `0` (all namespaces) is
  RBAC-gated (#153).
- Node shell is opt-in: `featureGates.nodeShell` defaults to
  `false` (`K9S_FEATURE_GATE_NODE_SHELL` overrides), the shell
  pod comes from `k9s.shellPod`, and host `/` mounts read-only
  (#153). `--readonly` blocks only `dangerous: true` plugins
  (#155).
- Logs keys match upstream: `s` autoscroll, `f` fullscreen,
  Ctrl-s save, `c` copy, Shift-C clear, `0`-`6` time windows,
  `p` previous-container picker (#156). TUI edit retries in
  the editor on parse/API errors and preserves your edits on
  abort instead of discarding them (#154).
- `K9S_CONFIG_DIR`, when set, is now the only config/data
  directory consulted (#152). Per-context aliases, plugins,
  views, hotkeys, and keybindings merge over global ones
  instead of replacing them.
- Helm release handling: three-way merge patch instead of
  full PUT, ownership validation with `--take-ownership`,
  InstallOrder/UninstallOrder sorting, `--wait` readiness for
  all workload kinds, pending/failed revision records, plain
  upgrade value preservation vs `--reuse-values` semantics,
  and hook delete-policy defaults (#147, #148).
- kubectl semantics aligned with upstream: `delete --now`
  means grace period 1 (only `--force` means 0), `set image`
  errors on a missing container, `--server` keeps kubeconfig
  CA/auth, `--as-uid`/`--as-group` require `--as`, kustomize
  ref-rewriting only touches real reference fields, and `cp`
  to a nonexistent remote parent now fails instead of
  creating it (#136, #137, #143, #144, #145).
- Krew store layout is now `store/<plugin>/<version>/` with a
  relative bin symlink, matching upstream; archive format is
  sniffed by magic bytes; Windows installs get `.exe` (#157).
- Git clone/pull for Krew indexes and Helm plugins no longer
  follows redirects, so renamed-repo URLs must be updated to
  the new location.

### Fixed

- Security pass: Helm repo credential leak via query-string
  origin spoof, explicit `--insecure-skip-tls-verify=false`
  being ignored, fail-closed boolean flag parsing
  (`--plain-http=FALSE` no longer enables plaintext),
  unicode-escaped and prefixed/compact embedded-Secret
  redaction bypasses, `derivePassword`/subchart budget
  accounting, exec-plugin relative command resolution,
  readonly hot-reload redaction, plugin shell quoting for
  csh/interpreters, `kubectl edit` read-back cap, and `cp`
  hardlink truncation (#135).
- The #87 size debt is paid down: files over 1,500 lines and
  functions over 120 lines both went to zero, with no intended
  behavior change.
- `rsa` updated 0.9.10 → 0.10.0, fixing RUSTSEC-2023-0071
  (Marvin Attack timing sidechannel) in `genPrivateKey "rsa"`;
  `cargo audit` is clean again.
- Release packaging: SBOM files are included in SHA256SUMS
  and the macOS FIPS dylib is included in the tarball (#141).
  Docker/Homebrew still wait on an official Rust 1.101 image
  (#141).

## [1.3.1] - 2026-12-25

### Added

- Social preview card: 1280x640 PNG in the repo, Open Graph and
  Twitter `summary_large_image` meta tags on the site (#102).

### Fixed

- Real-cluster benchmark/E2E harnesses: hyperfine median
  parsing, additional benchmark commands with parity/exit-code
  checks, and watch-soak port-forward cleanup in
  `scripts/cluster-bench.py` / `scripts/cluster-e2e.sh` (#103).

## [1.3.0] - 2026-12-25

### Changed

- The k9s-oxide short name is now `k9s-o` (was `k9so`), matching
  `h-o`/`k-o`. Installs create the `k9s-o` symlink; existing
  `k9so` symlinks and the `kube-oxide k9so` selector still work
  as a legacy alias.
- Examples everywhere (README, site, crate docs) now lead with
  the symlink names (`k9s-o`, `kubectl-oxide`, `helm-oxide`,
  `krew-oxide`); `cargo install` instructions include creating
  the symlinks. Site updated for SEO with verified commands.

## [1.2.0] - 2026-12-25

### Added

- Homebrew tap: `brew tap sahilmgandhi/tap && brew install
  kube-oxide` installs the binary plus the tool-name symlinks.
- `scripts/release.sh --fips` builds the FIPS variant as part
  of a release, and the FIPS build now has a TLS handshake test
  and a dependency-graph audit in `scripts/pre-release.sh`.

### Fixed

- kubectl-oxide: eight standard global flags (`--request-timeout`,
  `--v`/`-v`, `--certificate-authority`, `--client-certificate`,
  `--client-key`, `--as-uid`, `--cache-dir`, `--tls-server-name`)
  were rejected with exit code 2; they now parse before and after
  the subcommand and actually apply (#126). `debug -i` waits for
  the ephemeral container to start before attaching,
  `debug --copy-to` no longer carries `ephemeralContainers` into
  the clone, kustomize replacements honor target
  `delimiter`/`index`, `events -A` shows the NAMESPACE column,
  and `config set` creates missing cluster/user entries (#132).
- Security: a backslash before a variable in a TUI plugin command
  (`\$IMAGE`) could break out into arbitrary shell execution;
  quoting is now correct in every shell frame, heredocs included
  (#127). `helm verify` rejects expired signatures and keys
  (EXPSIG/EXPKEYSIG) instead of falling back to stderr text
  (#128).
- helm-oxide: `status -o json|yaml` emits an object, not an
  array; a piped `(semver ...).Compare` works; `derivePassword`
  with the `maximum` charset matches Sprig; `create` accepts
  absolute paths (#131). Template fixes for real-world charts:
  `toYaml` quoting (including `"true"`/`"false"` and multiline
  strings), `kindIs "invalid" nil`, `tpl` root aliasing, and
  `fromYaml` reading the first document (#130).
- SBOM: `scripts/sbom.py` now lists the resolved dependency
  graph (no optional/FIPS crates in the default SBOM) and emits
  valid SPDX `OR` license expressions instead of `/` (#133).

### Changed

- README: Homebrew install instructions, screenshot gallery,
  docs.rs badge, and links to the upstream kubectl, Helm, and
  Krew projects. Crates.io keywords swap `terminal` for `helm`.
- `AGENTS.md` gains the engineering invariants and pre-push
  checklist distilled from issues #1-134 (#134), and the README
  states the Rust 1.101+ requirement plainly (#129).

### Known issues

- Docker images still pin Rust 1.100.1, below the MSRV, until
  Docker Hub publishes an official 1.101 image (#129).
- Some functions and files have regrown past the size limits
  from issue #87; a scoped refactor is still owed.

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
