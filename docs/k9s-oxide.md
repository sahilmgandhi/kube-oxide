# k9s-oxide (k9s port)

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

![Describe view](images/describe.svg)

Logs (`l`) stream with follow on:

![Logs view](images/logs.svg)

And `:pulse` is the at-a-glance health check:

![Pulse view](images/pulse.svg)

## Benchmarks

Both binaries pointed at a mock apiserver serving 10,000 pods,
median of 5 runs on a small 1.5-CPU VM, measured 2026-12-14 against
k9s v0.60.0. Reproduce with
`python3 scripts/benchmark.py --k9s /path/to/k9s`.

| Metric | k9s | k9s-oxide |
|---|---|---|
| Binary size | 133.23 MB | **9.31 MB** |
| Startup | 43.1 ms (74.0 MiB) | **6.9 ms (8.0 MiB)** |
| TUI render 1k pods | 708 ms (100.0 MiB) | **39 ms (26.4 MiB)** |
| TUI render 10k pods | 748 ms (173.0 MiB) | **325 ms (147.0 MiB)** |

(v0.2.0, Apple M4 Max, macOS arm64, hyperfine 2.0; earlier VM numbers superseded. Per-pod growth 1k→10k is
+13.4 KiB/pod vs k9s +8.1.)

Take these with the usual caveats. The mock apiserver is not a real
cluster, and k9s does more work at startup than we do (discovery,
RBAC checks, CRD informers). The size and startup gaps are mostly
structural: one generic engine instead of a view and renderer per
resource type.

## Terminal multiplexers

k9s-oxide runs fine inside tmux, cmux, and Rex. A few things worth
knowing:

- The pane title follows you: `k9s-oxide <context> <view>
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
  want tmux's own selection instead of k9s-oxide's.

## Configuration

Your existing k9s setup carries over. k9s-oxide reads
`$XDG_CONFIG_HOME/k9s/config.yaml` and the data files under
`$XDG_DATA_HOME/k9s/` (aliases, plugins, hotkeys, views,
keybindings, skins). If you put files in `kube-oxide/` directories
instead, those win. CLI flags mirror k9s; `--help` lists them.

A few k9s-oxide-specific bits:

- `k9s.workloads` in config adds extra resources (including CRDs)
  to the `:workloads` view
- `--token-file` or `KUBE_OXIDE_TOKEN` beats `--token`, which shows
  up in process listings
- 47 skins are bundled; your own skins in the skins directory
  override them

## How is this different from k9s?

Same idea, same keys, same `~/.config/k9s` files. The differences:
11 MB binaries instead of 139 MB, startup in milliseconds, and a
scripting surface k9s doesn't have (JSON CLI subcommands and an MCP
server, read-only by default). What's missing or partial is tracked
honestly in [PARITY.md](../PARITY.md).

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

**Why "oxide"?** Rust. The short binary is `k9so`.
