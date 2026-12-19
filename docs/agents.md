# Scripting and AI agents

Everything the TUI shows is also available without a terminal.
Output is JSON by default (`-o yaml` and `-o table` work too),
errors are JSON on stderr with a non-zero exit code, and global
flags (`-A`, `-n`, `--demo`, `--write`) work before or after the
subcommand.

Examples use the `k9s-oxide` symlink name; with a plain
`cargo install`, run them as `kube-oxide k9s <command>`.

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

Tools: `resources`, `list`, `get`, `describe`, `logs`, `events`,
`pulse`, `sanitize`. It's read-only unless you add `"--write"` to
the args, which also exposes `scale`, `restart`, and `delete`.
Secret values are redacted in this output by default. Pass
`--show-secrets` on the CLI, or `show_secrets: true` on an MCP call
against a `--write` server, if you actually need them.

## Benchmarks

(master 2648198, Apple M4 Max, macOS arm64, hyperfine 2.0, demo)
Measured on the pre-multicall per-tool builds; the single
`kube-oxide` binary has not been re-measured yet, so treat
these as indicative, not current.

| Command | Mean | RSS |
|---|---|---|
| pulse -o json | 6.5 ms | 8.5 MiB |
| list po -A -o json | 4.8 ms | 8.6 MiB |
| sanitize -A -o json | 4.0 ms | 8.6 MiB |
| mcp init+list+call | 4.7 ms | 8.8 MiB |
