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
paths. Most kubectl/helm/krew tools run this same binary's CLI
as a subprocess with captured, size-capped output and a
timeout, inheriting the server's kubeconfig/context flags;
`api_resources`, `auth_can_i`, `auth_whoami`, `top`,
`conform`, `helm_list`/`helm_status`/`helm_history`,
`helm_template`/`helm_lint`, and
`krew_search`/`krew_info`/`krew_list` run in-process on
the server's connected client (or local index) instead. Results are
structured JSON where the CLI emits JSON.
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

Measured 2026-12-26 for issue #160 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `4693748f` (release build, LTO), against k9s v0.60.0, kubectl v1.36.1, Helm v4.3.3, and Krew v0.5.0 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 8-15 runs); TUI numbers are medians of 5 runs of `scripts/benchmark.py` against a localhost mock apiserver. Local cluster numbers used k3s v1.32.2; remote numbers used a managed cluster (326 pods, 82 CRDs, 334.5 ms `/version` RTT, exec-plugin auth). Ratios travel better than absolutes.

Agent CLI against local k3s:

| Command | Mean ± SD | Peak RSS |
|---|---:|---:|
| `list pods -A -o json` | 12.35 ± 1.36 ms | 13.6 MiB |
| `list pods -A -o yaml` | 12.04 ± 2.70 ms | 13.7 MiB |
| `pulse -o json` | 16.82 ± 1.53 ms | 13.4 MiB |
| `events -A -o json` | 13.30 ± 0.75 ms | 14.2 MiB |
| `describe deploy coredns` | 12.91 ± 0.66 ms | 13.4 MiB |
| `--demo pulse -o json` (offline) | 6.21 ± 0.31 ms | 10.8 MiB |

MCP server over stdio (median, local k3s):

| Operation | Median |
|---|---:|
| Cold spawn to `initialize` | 8.97 ms |
| Cold spawn to `tools/list` | 9.15 ms |
| Cold spawn to first `tools/call(list pods)` | 13.13 ms |
| Warm `tools/call(list pods)` | **1.60 ms** |
| Warm `tools/call(pulse)` | 9.59 ms |
