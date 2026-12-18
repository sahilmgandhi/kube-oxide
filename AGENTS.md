# AGENTS.md

kube-oxide is a Rust port of [k9s](https://github.com/derailed/k9s),
kubectl, Helm, and Krew, plus smaller tools (stern, tree, capacity,
ctx/ns, popeye, conform, kubecm) as kubectl-oxide subcommands.
Binaries: `k9s-oxide`/`k9so`, `kubectl-oxide`/`ko-ctl`,
`helm-oxide`/`h-o`, `krew-oxide`/`k-o` (crate and repo stay
`kube-oxide`). Parity targets: k9s master and current
kubectl/Helm/Krew behavior. `PARITY.md` (k9s) and
`KUBECTL_PARITY.md` (kubectl/Helm/Krew/tools) are the source of
truth for what is done, partial, and still to do — update them in
the same commit as the work.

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
  kind or a mock API server, documented in PARITY.md.
- No real cluster is available for testing. `--demo` mode, the mock
  API server tests, `scripts/envtest.sh` (real etcd + kube-apiserver)
  and `scripts/kwok-test.sh` (fake kubelet) are the stand-ins.
- Record every unimplemented upstream feature in PARITY.md or
  KUBECTL_PARITY.md so later sessions can pick it up. Never
  silently drop a feature.

## Layout

- `src/resource.rs` — resource registry (GVRs, aliases, columns), the
  generic engine behind every table view.
- `src/client.rs` — dynamic JSON client over kube-rs (works for CRDs).
- `src/app.rs` — TUI state machine: keys in, actions out.
- `src/ui.rs` — ratatui rendering, k9s-style layout.
- `src/config.rs` — reads k9s config/aliases/skins so existing setups
  carry over.
- `src/cli.rs` — k9s-oxide CLI flags and subcommands.
- `src/demo.rs` — built-in demo data (`--demo`).
- `src/agent.rs` — agent surface: structured CLI subcommands + MCP
  stdio server (`k9s-oxide mcp`), read-only unless `--write`.
- `src/kubectl/` — kubectl-oxide command surface (`mod.rs` dispatch +
  opts/helpers/get/write/debug/cluster/config/kustomize/describe/
  tools/conform/helm_cmd/krew_cmd submodules), extra tools, and the
  helm/krew command implementations.
- `src/helm.rs` — Helm chart loading and Go-template/Sprig subset.
- `src/main.rs, src/tui.rs, src/krew.rs`, `src/bin/*` — binary entry points (k9s-oxide/k9so,
  kubectl-oxide/ko-ctl, helm-oxide/h-o, krew-oxide/k-o).
