# kube-oxide

A kubectl alternative written in Rust — a port of
[k9s](https://github.com/derailed/k9s) for blazing-fast cluster management
in your terminal.

> Status: broad parity. Generic resource engine + watch, shell/attach,
> streaming logs, port-forwarding, metrics, pulse/xray/RBAC/helm/
> workloads/containers/sanitizers/scans views, skins, plugins, hotkeys,
> custom views/jumps, node shell, benchmarks — remaining gaps tracked
> honestly in [PARITY.md](PARITY.md). Parity target is k9s master.

## Try it

No cluster handy? Demo mode runs against built-in data:

```sh
cargo run --release -- --demo -A
```

Against a real cluster (uses your kubeconfig, same as kubectl/k9s):

```sh
cargo run --release -- -A                  # all namespaces
cargo run --release -- -n kube-system -c po
cargo run --release -- --context my-ctx --readonly
```

## Keys

k9s-compatible subset: `:` command (`:po`, `:deploy`, `:svc`, `:ns`,
`:ctx`, `:workloads`, `:pf`, `:quit`, full GVRs like
`:apps/v1/deployments`, CRDs by name),
`/` filter (substring, `label=value`, `!inverse`, `re:regex`, `fz:fuzzy`),
`?` help, `j/k` move, `enter` drill in (pod → containers,
workload → pods), `d` describe + events, `y` YAML (`x` decodes secrets),
`e` edit in `$EDITOR`, `l` streaming pod logs, `s` shell/scale,
`a` attach, `f` port-forward, `ctrl-r` restart rollout,
`c` cordon/uncordon, `D` drain, `K` kill, `t` trigger/rerun,
`Y` copy name, `ctrl-d` delete, `space` mark + bulk delete,
`L` label, `A` annotate, `i` set image, `B` rollback, `n` namespace
picker, `b` benchmark service, mouse scroll/click, `0` all namespaces, `1-9` favorite
namespaces, `[`/`]` back/forward, `r` refresh, `ctrl-c` quit.

## Benchmarks

Against k9s v0.60.0, both pointed at a mock apiserver serving 10,000
pods (median of 5 runs, small 1.5-CPU VM, re-measured 2026-12-14 at
full parity; reproduce with
`python3 scripts/benchmark.py --k9s /path/to/k9s`):

| Metric | k9s | kube-oxide |
|---|---|---|
| Binary size | 139.4 MB | **9.4 MB** (15× smaller) |
| `version` startup | ~89 ms | **~2.6 ms** (~34× faster) |
| TUI first pods render (10k pods) | ~2.9 s | **~0.65 s** (~4.5× faster) |
| RSS after settle (10k pods) | ~187 MB | **~120 MB** (~36% less) |

Caveats: the mock apiserver is not a real cluster, and k9s does more
work at startup (discovery, RBAC checks, metrics, CRD informers).
The size/startup/memory gaps are structural.

## For AI agents

kube-oxide is agent-friendly: no terminal scraping, structured data
everywhere, read-only by default.

**CLI** (JSON by default, `-o yaml|table` also available; global
flags like `-A`, `-n`, `--demo`, `--write` work before or after the
subcommand; errors are JSON on stderr with a non-zero exit):

```sh
kube-oxide resources                    # catalog: kinds, aliases, GVRs
kube-oxide pulse                        # cluster health summary
kube-oxide list po -A --filter name:web # rows with k9s table columns
kube-oxide list deploy --raw            # include full objects
kube-oxide describe pod web-abc         # describe text + events + object
kube-oxide logs web-abc -n default --tail 100
kube-oxide events --warnings-only
kube-oxide sanitize                     # Popeye-style findings
kube-oxide --write scale deploy web 3   # mutations need --write
kube-oxide --demo list po               # no cluster needed
```

Filters match the TUI: substring, `label=value`, `name:foo`,
`re:regex`, `fz:fuzzy`, `!inverse`. Resources accept aliases (`po`),
names, kinds, or full GVRs (`apps/v1/deployments`).

**MCP server** (stdio, for Claude Code / Cursor / any MCP client):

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
`pulse`, `sanitize`. Add `"--write"` to args to also expose
`scale`, `restart`, `delete`. Without it the server cannot mutate
the cluster. `--demo` serves demo data, handy for trying it out.
Secret values are redacted in agent output by default; opt in with
`--show-secrets` (CLI) or `show_secrets: true` on MCP calls made
against a `--write` server.

## Configuration

Existing k9s config carries over: kube-oxide reads
`$XDG_CONFIG_HOME/k9s/config.yaml` and `$XDG_DATA_HOME/k9s/aliases.yaml`
(its own `kube-oxide/` dirs take precedence if present). CLI flags mirror
k9s (`--readonly`, `--all-namespaces`, `--command`, `--refresh`,
`--kubeconfig`, `--context`, `--namespace`, ...). Run with `--help`.

## Development

```sh
cargo test            # unit + mock-apiserver integration tests
cargo clippy --all-targets
cargo fmt
```

No cluster, Docker, or kind is needed for the test suite: integration
tests run against a mock Kubernetes API server. See
[AGENTS.md](AGENTS.md) for contribution rules and
[PARITY.md](PARITY.md) for the porting checklist.

## License

Apache-2.0, same as k9s. kube-oxide is a port of k9s by Fernand Galiana
and contributors; all credit for the original design goes to them.
