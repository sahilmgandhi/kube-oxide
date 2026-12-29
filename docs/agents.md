# Scripting and AI agents

Most of what the TUI shows is also available without a terminal.
Output is JSON by default (`-o yaml` and `-o table` work too),
errors are JSON on stderr with a non-zero exit code, and global
flags (`-A`, `-n`, `--demo`, `--write`) work before or after the
subcommand.

Examples use the `k9s-oxide` symlink name (Homebrew and the
release tarballs install it; after `cargo install`, add the
symlinks as shown in the README install section).

```sh
k9s-oxide resources                    # kinds, aliases, GVRs
k9s-oxide pulse                        # cluster health summary
k9s-oxide list po -A --filter name:web
k9s-oxide list deploy --raw            # include full objects
k9s-oxide describe pod web-abc         # describe text + events + object
k9s-oxide logs web-abc -n default --tail 100
k9s-oxide events --warnings-only
k9s-oxide sanitize                     # Popeye-style findings
k9s-oxide --write scale deploy web 3   # mutations need --write
k9s-oxide --demo list po               # no cluster needed
```

Filters and resource names work like they do in the TUI: aliases
(`po`), names, kinds, or full GVRs (`apps/v1/deployments`).

There's also an MCP server over stdio, for Claude Code, Cursor, or
any other MCP client:

```json
{
  "mcpServers": {
    "k9s-oxide": {
      "command": "k9s-oxide",
      "args": ["mcp"]
    }
  }
}
```

Read-only tools (27): `resources`, `list`, `get`, `describe`,
`logs`, `events`, `pulse`, `sanitize`, `api_resources`, `top`,
`explain`, `auth_can_i`, `auth_whoami`, `tree`, `capacity`,
`rollout_status`, `rollout_history`, `conform`, `helm_list`,
`helm_status`, `helm_history`, `helm_template`, `helm_lint`,
`helm_search`, `krew_search`, `krew_info`, `krew_list`.

It's read-only unless you add `"--write"` to the args, which
also exposes the mutating tools (16): `scale`, `restart`,
`delete`, `apply`, `patch`, `label`, `annotate`, `rollout`,
`cordon`, `uncordon`, `drain`, `taint`, `helm_install`,
`helm_upgrade`, `helm_uninstall`, `helm_rollback`. A
`--readonly` server (or config `readOnly`) never exposes them.

Every tool carries explicit MCP annotations
(`readOnlyHint`/`destructiveHint`/`idempotentHint`/
`openWorldHint`) matching what it actually does, so clients
can gate approvals per tool. Manifests and Helm values are
passed as strings (`manifest`, `values_yaml`, `set`), not file
paths. All tools run in-process — no cold subprocess per
call: value-returning cores on the server's connected client
(or local index) where they exist, and captured-output CLI
cores for `apply`, `drain`, and the helm write tools, with a
timeout and the server's kubeconfig/context flags. Write
tools return the patched object as structured `output` plus
the kubectl result line as `stdout`.
Secret values are redacted in this output by default,
including Secrets rendered by `helm_template`. Pass
`--show-secrets` on the CLI, or `show_secrets: true` on an MCP
call against a `--write` server, if you actually need them.

Not exposed, deliberately: interactive or streaming
operations (`exec`, `attach`, `port-forward`, `cp`, `proxy`,
`debug`, watch, stern follow) and local-config mutation
(`ctx`/`ns` switching, `kubecm`, krew install/uninstall,
helm repo/plugin management). MCP tool calls are single
request/response; a pseudo-terminal or long-lived stream has
no safe bounded form here, and config/plugin mutation is a
human's job. Use the CLIs for those.

## Benchmarks

Measured 2026-12-29 for issue #171 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `b7a117d7` (`1.6.0`, release build, LTO). CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 3, 12 runs) against local k3s v1.32.2. Ratios travel better than absolutes.

Agent CLI against local k3s:

| Command | Mean ± SD | Peak RSS |
|---|---:|---:|
| `list pods -A -o json` | 9.30 ± 0.82 ms | 13.8 MiB |
| `list pods -A -o yaml` | 7.63 ± 0.28 ms | 13.8 MiB |
| `pulse -o json` | 15.81 ± 10.09 ms | 13.4 MiB |
| `events -A -o json` | 9.71 ± 0.79 ms | 14.3 MiB |
| `describe deploy coredns` | 10.67 ± 2.79 ms | 13.5 MiB |
| `--demo pulse -o json` (offline) | 4.17 ± 0.51 ms | 10.8 MiB |

MCP server over stdio (median, local k3s, 27 read-only tools):

| Operation | Median |
|---|---:|
| Cold spawn to `initialize` | 7.58 ms |
| Cold spawn to `tools/list` | 7.95 ms |
| Cold spawn to first `tools/call(list pods)` | 12.96 ms |
| Warm `tools/call(list pods)` | **1.39 ms** |
| Warm `tools/call(pulse)` | 6.23 ms |
| Warm `tools/call(helm_list)` (in-process) | **1.42 ms** |
| Warm `tools/call(krew_list)` (in-process) | **0.29 ms** |
