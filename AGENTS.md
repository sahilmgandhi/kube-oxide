# AGENTS.md

kube-oxide is a Rust port of [k9s](https://github.com/derailed/k9s).
Parity target: k9s master. `PARITY.md` is the source of truth for what is
done, partial, and still to do — update it in the same commit as the work.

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
- No real cluster is available for testing. `--demo` mode and the mock
  API server tests are the stand-ins.
- Record every unimplemented k9s feature in PARITY.md so later sessions
  can pick it up. Never silently drop a feature.

## Layout

- `src/resource.rs` — resource registry (GVRs, aliases, columns), the
  generic engine behind every table view.
- `src/client.rs` — dynamic JSON client over kube-rs (works for CRDs).
- `src/app.rs` — state machine: keys in, actions out.
- `src/ui.rs` — ratatui rendering, k9s-style layout.
- `src/config.rs` — reads k9s config/aliases so existing setups carry over.
- `src/demo.rs` — built-in demo data (`--demo`).
- `src/agent.rs` — agent surface: structured CLI subcommands + MCP
  stdio server (`kube-oxide mcp`), read-only unless `--write`.
