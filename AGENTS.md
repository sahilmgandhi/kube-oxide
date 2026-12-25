# AGENTS.md

kube-oxide is a Rust port of [k9s](https://github.com/derailed/k9s),
kubectl, Helm, and Krew, plus smaller tools (stern, tree, capacity,
ctx/ns, popeye, conform, kubecm) as kubectl-oxide subcommands.
One multicall binary, `kube-oxide`; `k9s-oxide`/`k9so`,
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

- No GitHub Actions for now. Tests run locally; real-cluster tests use
  kind or a mock API server.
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

## Releasing a new version
1. Write the CHANGELOG.md section for the version (`## [x.y.z] - YYYY-MM-DD`) and push it in small commits. release.sh refuses to ship without it and uses it as the GitHub release notes.
2. Pull, then restore script exec bits if snapshot pushes stripped them: `chmod +x scripts/*.sh scripts/*.py` (both globs).
3. Bump `version` in Cargo.toml and commit.
4. Run `./scripts/release.sh --publish` — it checks the changelog section, builds, tests (including FIPS), publishes to crates.io, updates the Homebrew formula, and creates the GitHub release with notes from CHANGELOG.md.
5. If it asks, commit/push the Homebrew formula change and re-run.
