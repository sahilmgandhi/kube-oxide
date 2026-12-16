# Scripting and AI agents

## Scripting and AI agents

Everything the TUI shows is also available without a terminal.
Output is JSON by default (`-o yaml` and `-o table` work too),
errors are JSON on stderr with a non-zero exit code, and global
flags (`-A`, `-n`, `--demo`, `--write`) work before or after the
subcommand.

```sh
kube-oxide resources                    # kinds, aliases, GVRs
kube-oxide pulse                        # cluster health summary
kube-oxide list po -A --filter name:web
kube-oxide list deploy --raw            # include full objects
kube-oxide describe pod web-abc         # describe text + events + object
kube-oxide logs web-abc -n default --tail 100
kube-oxide events --warnings-only
kube-oxide sanitize                     # Popeye-style findings
kube-oxide --write scale deploy web 3   # mutations need --write
kube-oxide --demo list po               # no cluster needed
```

Filters and resource names work like they do in the TUI: aliases
(`po`), names, kinds, or full GVRs (`apps/v1/deployments`).

There's also an MCP server over stdio, for Claude Code, Cursor, or
any other MCP client:

```json
{
  "mcpServers": {
    "kube-oxide": {
      "command": "kube-oxide",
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
