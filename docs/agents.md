# Scripting and AI agents

Everything the TUI shows is also available without a terminal.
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

Tools: `resources`, `list`, `get`, `describe`, `logs`, `events`,
`pulse`, `sanitize`. It's read-only unless you add `"--write"` to
the args, which also exposes `scale`, `restart`, and `delete`.
Secret values are redacted in this output by default. Pass
`--show-secrets` on the CLI, or `show_secrets: true` on an MCP call
against a `--write` server, if you actually need them.

## Benchmarks

Re-measured 2026-12-20 on the single multicall `kube-oxide`
release binary (16.3 MB) in a Linux VM (shared vCPU, x86_64;
uncommitted tree on 9626bdd), median of 9-25 runs against a
localhost mock apiserver / synthetic fixtures. VM absolutes are
not comparable to the old Apple M4 Max numbers; upstream
binaries were run on the same VM (kubectl v1.32.2, helm
v3.17.3, k9s v0.60.0), so ratios are the signal.
Demo data (`--demo`), no cluster.

| Command | Median | RSS |
|---|---|---|
| pulse -o json | 3.9 ms | 7.9 MiB |
| list po -A -o json | 3.8 ms | 8.1 MiB |
| sanitize -A -o json | 3.9 ms | 7.5 MiB |
| mcp init+list+call | 4.3 ms | — |
