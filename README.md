# kube-oxide

[![crates.io](https://img.shields.io/crates/v/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![crates.io downloads](https://img.shields.io/crates/d/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

A Rust port of [k9s](https://github.com/derailed/k9s), the terminal UI
for Kubernetes. Same keybindings, same config files, much smaller and
faster binary. If you use k9s or kubectl all day and want a lighter
Kubernetes TUI, this is that.

This started as an experiment: how much of k9s can one generic engine
cover, and what does that buy you? The answer so far is most of it.
[PARITY.md](PARITY.md) tracks what's done, what's partial, and what
isn't there yet, feature by feature. If something in k9s matters to
you and isn't working here, that file will say so.

![Pods view](docs/images/pods.svg)

The binary is `kube-oxide`, and it also builds as `ko` if you want
the short form. Same program either way.

## Install

```sh
cargo install kube-oxide
```

That gives you `kube-oxide` and the short form `ko`. Or build from
source with `cargo build --release`.

## Try it

No cluster handy? Demo mode runs against built-in fake data:

```sh
kube-oxide --demo -A
```

Against a real cluster it uses your kubeconfig, same as kubectl:

```sh
kube-oxide -A                              # all namespaces
kube-oxide -n kube-system -c po
kube-oxide --context my-ctx --readonly
```

`--readonly` is worth knowing about. It turns off everything that
changes the cluster: delete, scale, edit, shell, plugins, all of it.
Good for poking around production.

## Keys

If you know k9s, you know these. The short version:

- `:` command (`:po`, `:deploy`, `:svc`, `:ns`, `:ctx`, `:workloads`,
  `:pf`, `:quit`, full GVRs like `:apps/v1/deployments`, CRDs by name)
- `/` filter: substring, `label=value`, `name:web`, `!inverse`,
  `re:regex`, `fz:fuzzy`
- `?` help, `j/k` move, `enter` drill in (pod → containers,
  workload → pods), `[`/`]` back and forward
- `d` describe with events, `y` YAML (`x` decodes secrets),
  `e` edit in `$EDITOR`
- `l` logs (streaming, `f` follow, `t` timestamps, `a` all
  containers, `1` since-window, `h/l` horizontal scroll)
- `s` shell on pods, scale on workloads, node shell on nodes
  (that one asks first; it starts a privileged pod)
- `a` attach, `f` port-forward, `ctrl-r` restart rollout,
  `c` cordon/uncordon, `D` drain, `K` kill, `t` trigger/rerun
- `space` mark rows, `*` mark all, `ctrl-d` delete (bulk if marked)
- `L` label, `A` annotate, `i` set image, `B` rollback,
  `n` namespace picker, `0` all namespaces, `1-9` favorite namespaces
- `b` benchmark a service, `Y` copy name, mouse scroll/click,
  double-click a row to open it, `ctrl-left/right` switch context
- `r` refresh, `ctrl-c` quit

Describe (`d`) shows the object with its events:

![Describe view](docs/images/describe.svg)

Logs (`l`) stream with follow on:

![Logs view](docs/images/logs.svg)

And `:pulse` is the at-a-glance health check:

![Pulse view](docs/images/pulse.svg)

## Benchmarks

Both binaries pointed at a mock apiserver serving 10,000 pods,
median of 5 runs on a small 1.5-CPU VM, measured 2026-12-14 against
k9s v0.60.0. Reproduce with
`python3 scripts/benchmark.py --k9s /path/to/k9s`.

| Metric | k9s | kube-oxide |
|---|---|---|
| Binary size | 139.4 MB | **9.4 MB** |
| `version` startup | ~89 ms | **~2.6 ms** |
| First pods render (10k pods) | ~2.9 s | **~0.65 s** |
| RSS after settle (10k pods) | ~187 MB | **~120 MB** |

Take these with the usual caveats. The mock apiserver is not a real
cluster, and k9s does more work at startup than we do (discovery,
RBAC checks, CRD informers). The size and startup gaps are mostly
structural: one generic engine instead of a view and renderer per
resource type.

## kubectl-oxide

The repo also builds `kubectl-oxide`, a Rust port of kubectl
(also reachable as `ko kubectl`). The full command surface works:
get/describe/explain/top/events/auth, create/apply (client-side
three-way and server-side)/delete/patch/scale/rollout/set/expose/
run/autoscale/wait/diff/edit, logs/exec/attach/port-forward/cp/
debug/proxy, cordon/drain/taint, config, completion, kustomize
(patches, generators, replacements, components).
[KUBECTL_PARITY.md](KUBECTL_PARITY.md) tracks the remaining gaps.
It is differential-tested against real kubectl on a real apiserver.

### kubectl benchmarks

Against kubectl v1.32.2 on the same cluster (real apiserver,
medians of 7 runs, 2026-12-15):

| Metric | kubectl | kubectl-oxide |
|---|---|---|
| Binary size | 56 MB | **8.8 MB** |
| `version --client` | ~59 ms | **~2.6 ms** |
| `get po -A` | ~75 ms | **~13 ms** |

Most of the gap is startup: kubectl loads its full command tree,
OpenAPI machinery, and plugin discovery before doing anything.
The `get` number includes the apiserver round trip for both.

Extra tools in the same binary: `stern` (multi-pod log tail),
`tree` (ownership hierarchy), `capacity` (requests/limits per
node), `ctx`/`ns` (context/namespace switching), `popeye`
(cluster lint), `conform` (manifest validation), `kubecm merge`,
and `--color` output. `helm` (template/install/upgrade/
uninstall/list/history/rollback/status/get/repo/search/lint/
package, releases stored as Helm-compatible Secrets) and `krew`
(update/search/info/list/install/uninstall/upgrade with checksum
verification) are in there too.

Safety follows kubectl's defaults: `delete <type>` with no name
or selector refuses instead of deleting everything, server-side
apply only forces conflicts with `--force-conflicts`, kustomize
refuses to read files outside the kustomization root, and `proxy`
only accepts localhost Host headers.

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

## Terminal multiplexers

kube-oxide runs fine inside tmux, cmux, and Rex. A few things worth
knowing:

- The pane title follows you: `kube-oxide <context> <view>
  <namespace>`, updated as you move around.
- Copy (`Y`, or drag-select in YAML/log views) uses OSC 52, so it
  lands on your local clipboard even over SSH. Inside tmux the
  sequence is wrapped in DCS passthrough, so it works even without
  `set-clipboard on`. cmux and Rex handle OSC 52 natively.
- Colors: if your terminal reports truecolor (`COLORTERM`, Ghostty/
  cmux/Rex, kitty, WezTerm), skin colors are sent as-is. Inside
  tmux or screen without truecolor, they're quantized to the
  nearest xterm 256 color instead of being mangled. For full color
  in tmux, the usual config helps:

  ```tmux
  set -g default-terminal "tmux-256color"
  set -as terminal-features ",xterm*:RGB"
  set -g mouse on
  set -g set-clipboard on
  ```

- Mouse, bracketed paste, and resize all work. In tmux, mouse
  support needs `set -g mouse on`; hold Shift while dragging if you
  want tmux's own selection instead of kube-oxide's.

## Configuration

Your existing k9s setup carries over. kube-oxide reads
`$XDG_CONFIG_HOME/k9s/config.yaml` and the data files under
`$XDG_DATA_HOME/k9s/` (aliases, plugins, hotkeys, views,
keybindings, skins). If you put files in `kube-oxide/` directories
instead, those win. CLI flags mirror k9s; `--help` lists them.

A few kube-oxide-specific bits:

- `k9s.workloads` in config adds extra resources (including CRDs)
  to the `:workloads` view
- `--token-file` or `KUBE_OXIDE_TOKEN` beats `--token`, which shows
  up in process listings
- 47 skins are bundled; your own skins in the skins directory
  override them

## Development

```sh
cargo test
cargo clippy --all-targets
cargo fmt
```

The test suite needs no cluster. Integration tests run against a
mock apiserver. For a closer-to-real setup there are two scripts:

- `scripts/envtest.sh` runs a real etcd + kube-apiserver +
  controller-manager from downloaded binaries
- `scripts/kwok-test.sh` adds a scheduler and KWOK (a fake kubelet),
  which is enough to exercise logs, exec, and port-forwarding
  through a real apiserver without Docker

`scripts/kind-test.sh` does the same against kind if you have
Docker. See [AGENTS.md](AGENTS.md) for how work is organized here
and [PARITY.md](PARITY.md) for the checklist.

## How is this different from k9s?

Same idea, same keys, same `~/.config/k9s` files. The differences:
a 9 MB binary instead of 139 MB, startup in milliseconds, and a
scripting surface k9s doesn't have (JSON CLI subcommands and an MCP
server, read-only by default). What's missing or partial is tracked
honestly in [PARITY.md](PARITY.md).

## FAQ

**Does it work with my existing k9s config?** Yes. Aliases, plugins,
hotkeys, custom views, skins, and keybindings are read from your k9s
config directories. `kube-oxide/` directories take precedence if you
want separate settings.

**Is it safe to point at production?** Start with `--readonly`. It
blocks every mutation, shell, and plugin. Without it, deletes and
other destructive actions ask first.

**Does it phone home?** No telemetry, no update checks. It only
talks to your cluster.

**Why "oxide"?** Rust. The short binary is `ko`.

## License

Apache-2.0, same as k9s. kube-oxide is a port; the design is
Fernand Galiana's and the k9s contributors', and the credit for it
is theirs.
