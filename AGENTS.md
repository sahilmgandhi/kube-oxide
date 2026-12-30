# AGENTS.md

kube-oxide is a Rust port of [k9s](https://github.com/derailed/k9s),
kubectl, Helm, and Krew, plus smaller tools (stern, tree, capacity,
ctx/ns, popeye, conform, kubecm) as kubectl-oxide subcommands.
One multicall binary, `kube-oxide`; `k9s-oxide`/`k9s-o`,
`kubectl-oxide`/`ko-ctl`, `helm-oxide`/`h-o`, and
`krew-oxide`/`k-o` are symlink names for it (crate and repo
stay `kube-oxide`). Parity targets: k9s master and current
kubectl/Helm/Krew behavior. Known gaps live in the README.

## Rules

- Small commits with clean 1-line commit messages.
- Push less frequently: batch work locally and push once per chunk/session,
  since each push needs owner approval. One push = one approval.
- Ask questions for things you are unsure of, and give confidence levels (%).
- Be brief/concise. Do not start implementation work until the plan is
  approved. Enter plan mode first and interview when things are unclear;
  do not speculate. Generic solutions are preferred to specific/surgical.
- When addressing bugs, write test case(s) to verify the bug exists first
  before writing code to solve it.
- After implementing, simplify: remove extra fluff and AI slop, reuse and
  refactor existing code, use constants instead of magic strings.
- Then review your own code with a code-reviewer hat to catch bugs.
- Commit your work often.

## Project constraints (from the owner)

- CI runs on GitHub Actions (fmt/clippy/test incl. FIPS); tests also
  run locally. Real-cluster tests use kind or a mock API server.
- No real cluster is available for testing. `--demo` mode, the mock
  API server tests, `scripts/envtest.sh` (real etcd + kube-apiserver)
  and `scripts/kwok-test.sh` (fake kubelet) are the stand-ins.
  Docker/kind/k3d/full k3s cannot run in the Muse VM (seccomp blocks
  setns, no cgroup controllers, no NET_ADMIN; verified 2026-12-19);
  k3s control plane (`--disable-agent`) + KWOK does work.
- Record every unimplemented upstream feature in the README
  known-gaps list or a GitHub issue so later sessions can pick it
  up. Never silently drop a feature.

## Layout

- `src/resource.rs` — resource registry (GVRs, aliases, columns), the
  generic engine behind every table view.
- `src/client.rs` — dynamic JSON client over kube-rs (works for CRDs).
- `src/app.rs` + `src/app/` — TUI state machine: keys in, actions out.
- `src/tui.rs` + `src/tui/` — TUI event loop and async actions
  (load/mutate/special/tools/support/agent).
- `src/ui.rs` — ratatui rendering, k9s-style layout.
- `src/config.rs` — reads k9s config/aliases/skins so existing setups
  carry over.
- `src/cli.rs` — k9s-oxide CLI flags and subcommands.
- `src/demo.rs` — built-in demo data (`--demo`).
- `src/agent.rs` — agent surface: structured CLI subcommands + MCP
  stdio server (`k9s-oxide mcp`), read-only unless `--write`.
- `src/kubectl/` — kubectl-oxide command surface (`mod.rs` dispatch +
  typed/opts/helpers/get/write/debug/cluster/config/kustomize/describe/
  tools/conform submodules) and extra tools. `opts`/`typed` are the
  shared flag-parsing surface for kubectl/helm/krew.
- `src/cli_shared.rs` — shared CLI pre-dispatch for kubectl/helm/krew
  (runtime setup, help/version, leading globals, exit codes); each
  tool keeps its own entry point and dispatch.
- `src/helm.rs` + `src/helm/` — Helm chart loading, Go-template/Sprig
  subset, OCI pulls, and the helm-oxide CLI (`src/helm/cli*`).
- `src/types.rs` — typed projections of cluster/config/chart objects.
- `src/util.rs`, `src/fsutil.rs`, `src/http_client.rs`, `src/yaml.rs`,
  `src/crypto.rs`, `src/describe.rs` — shared helpers (base64/quantity/
  dates, private files, in-process HTTPS, YAML, TLS provider, describe
  formatting).
- `src/krew.rs` + `src/krew/cli*` — krew-oxide entry point and CLI
  implementation.
- `src/main.rs` + `src/multicall.rs` — single `kube-oxide` multicall binary,
  dispatched by argv[0] symlink name or `kube-oxide <tool>` selector.

## Versioning (SemVer)

kube-oxide follows [Semantic Versioning](https://semver.org/).
The public surface is the CLI: commands, flags, exit codes,
config files, environment variables, output formats scripts may
parse, and documented behavior. Pick the bump by the largest
change in the release:

- **Major (`x.0.0`)** — breaking changes: removing or renaming
  a command/flag/config key, changing a default or output format
  in a way that breaks existing scripts or workflows, or
  dropping a supported platform/toolchain. Note the break and
  the migration path in the CHANGELOG.
- **Minor (`1.x.0`)** — backward-compatible features: new
  commands, flags, config options, or parity surface. Behavior
  changes that align with upstream (kubectl/Helm/k9s/Krew) and
  fix incorrect behavior belong here too, but call them out
  under "Changed" in the CHANGELOG so users are not surprised.
- **Patch (`1.4.x`)** — backward-compatible fixes only: bug and
  security fixes, performance, docs. No new surface.

When unsure between minor and patch, choose minor if anything
user-visible was added; when unsure between major and minor,
ask the owner. (Pre-1.0 history followed the usual 0.x rule
where minor releases could break; that no longer applies.)

## Releasing a new version
1. Write the CHANGELOG.md section for the version (`## [x.y.z] - YYYY-MM-DD`) and push it in small commits. release.sh refuses to ship without it and uses it as the GitHub release notes.
2. Pull, then restore script exec bits if snapshot pushes stripped them: `chmod +x scripts/*.sh scripts/*.py` (both globs).
3. Bump `version` in Cargo.toml and commit.
4. Run `./scripts/release.sh --publish` — it checks the changelog section, builds, tests (including FIPS), publishes to crates.io, updates the Homebrew formula, and creates the GitHub release with notes from CHANGELOG.md.
5. If it asks, commit/push the Homebrew formula change and re-run.

## Engineering invariants & pre-push checklist

Recurring failure classes from 130+ parity/security issues; do
not reintroduce them.

### Rust safety & correctness
- Never slice `&str` by byte index without a char-boundary
  check. Never index `&s[i..]`/`&s[..n]` using `char` counts or
  `as u8` casts on `char`; use `.get(...)`, `is_char_boundary`,
  or byte parsing on `as_bytes()`.
- No `unsafe` or `std::env::set_var` in async/multi-threaded
  code. Pass configuration explicitly; never mutate process
  environment after Tokio starts.
- No `std::process::exit` in library code. Return `Result` /
  `ExitError(code)` so `Drop` guards (temp dirs, terminal
  raw-mode restore) always run.
- Never silently swallow errors or ignore flags. Every accepted
  CLI flag is wired to its behavior or rejected with exit `2`;
  never drop API/I/O errors with `unwrap_or_default()` on
  mutating or query paths.
- Every duration/numeric CLI flag rejects `NaN`, `inf`,
  negatives, and `Instant::now() + d` overflow via
  `checked_add` / bounded parsing.
- Zero shell-outs for things already in-process. Never add
  `Command::new("curl" | "tar" | "helm")`; use
  `src/http_client`, `tar`, and `src/helm`.

### Security
- Redaction fails closed by GVR/resource type, not item `kind`:
  list items omit `kind`, and Secret data can appear in
  `last-applied-configuration`, `stringData`, JSON arrays,
  events, and `views.yaml` custom columns.
- Shell quoting (`src/tui/mutate.rs`): test escaping contexts
  including `\$VAR`, `\"$VAR\"`, and unquoted heredocs against
  `/bin/sh -c`.
- URL/SSRF/crypto: strip IPv6 brackets `[...]` before host/IP
  validation; block `https -> http` redirects across all hops;
  validate GPG via `--status-fd` requiring `VALIDSIG` +
  `GOODSIG` and rejecting
  `BADSIG`/`ERRSIG`/`REVKEYSIG`/`EXPSIG`/`EXPKEYSIG`.

### CLI & upstream parity
- Global kubectl flags have no single definition site: when
  adding/changing one, update ALL of `src/cli_shared.rs`,
  `src/kubectl/clap_front.rs`, `src/kubectl/opts.rs`,
  `src/kubectl/opts/globals.rs`,
  `src/kubectl/opts/validate_rest.rs`, `src/kubectl/typed.rs`,
  and `src/client/connect.rs`, and test it BEFORE (space and
  `=`) and AFTER the subcommand.
- Never document features/flags/scripts in `README.md`,
  `SECURITY.md`, or `docs/` that do not exist yet. Every
  documented flag, env var, and script path is verified to
  exist and work in the same commit.
- Tests are hermetic: never read the developer's
  `~/.kube/config` or spawn `exec` auth plugins; set
  `KUBECONFIG` to an isolated temp file or `/nonexistent`.
- Helm template/Sprig fix: add a unit test in
  `src/helm/tests.rs` comparing exact output against upstream
  `helm template`, and check the CNCF chart suite
  (`ingress-nginx`, `cert-manager`, `argo-cd`,
  `kube-prometheus-stack`, `kyverno`, `traefik`,
  `bitnamicharts/redis`, `opentelemetry-collector`).
- Changing `Cargo.toml` MSRV or `[profile.release]`: update
  `Dockerfile`, `Dockerfile.fips` (distinct full vs slim
  digests), and `packaging/homebrew/kube-oxide.rb` in the
  same commit.

### Mandatory pre-push checklist (before EVERY push)
```sh
# Scripts stay executable in the git index (never 100644):
git ls-files -s scripts/ | awk '$1 != "100755" && $4 ~ /\.(sh|py)$/ { print "NON-EXEC:", $4; bad=1 } END { exit bad }'
# MSRV aligned: Cargo.toml, Dockerfile, Dockerfile.fips,
# packaging/homebrew/kube-oxide.rb
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --no-default-features --features fips --all-targets -- -D warnings
cargo test --locked
./scripts/pre-release.sh
```
