# k9s-oxide (k9s port)

## Keys

If you know k9s, you know these. The short version:

- `:` command (`:po`, `:deploy`, `:svc`, `:ns`, `:ctx`, `:workloads`,
  `:pf`, `:quit`, full GVRs like `:apps/v1/deployments`, CRDs by name)
- `/` filter: case-insensitive regex over displayed columns,
  `-f fuzzy`, `label=value`, `name:web`, `!inverse`
- command tokens: `:po kube-system /web`, `:po -l app=web`,
  `:po -f web`, `:po @context`, `:ctx <name>`, `:ns <name>`,
  `:dir <path>` (also for `-c` / `view.active`)
- `?` help, `j/k` move, `enter` drill in (pod → containers,
  node/service/workload → pods by selector, cronjob → jobs,
  CRD → instances), `[`/`]` back and forward
- `d` describe with events, `y` YAML (`x` decodes secrets),
  `e` edit in `$EDITOR`
- `l` logs (streaming; `s` autoscroll, `f` fullscreen,
  `ctrl-s` save, `c` copy, `C` clear, `0`-`6` time ranges,
  `t` timestamps, `a` all containers, `h/l` horizontal scroll);
  `p` previous logs (container picker on multi-container pods)
- `s` shell on pods, scale on workloads, node shell on nodes
  (that one asks first; it starts a privileged pod)
- `a` attach, `f` port-forward, `ctrl-r` refresh,
  `r` restart workload / drain node, `c`/`u` cordon/uncordon,
  `D` drain, `K` kill, `t` trigger/rerun, `s`/`u` suspend cronjob
  (mutations ask first)
- `space` mark rows, `*` mark all, `ctrl-d` delete dialog
  (`p` propagation Background/Foreground/Orphan/None, `f` force;
  bulk if marked), `ctrl-k` force-kill pods
- `L` label, `M` annotate, `i` set image, `B` rollback,
  `n` copy namespace, `ctrl-n` namespace picker,
  `0` all namespaces (RBAC permitting), `1-9` favorite namespaces
- `shift-N/A/P/S/R` sort by NAME/AGE/NAMESPACE/STATUS/READY
  (repeat toggles direction), `shift-O` toggle selected sort column
- `b` benchmark a service, `Y` copy name, mouse scroll/click,
  double-click a row to open it, `ctrl-left/right` switch context
- `ctrl-c` quit; node shell is opt-in (`featureGates.nodeShell: true`
  or `K9S_FEATURE_GATE_NODE_SHELL=true`), pod from `k9s.shellPod`
  (image/namespace/command/args/labels/imagePullSecrets/limits),
  host `/` mounted read-only at `/host`

Describe (`d`) shows the object with its events:

![Describe view](images/describe.svg)

Logs (`l`) stream with follow on:

![Logs view](images/logs.svg)

And `:pulse` is the at-a-glance health check:

![Pulse view](images/pulse.svg)

## Benchmarks

Re-measured 2026-12-20 on the single multicall `kube-oxide`
release binary (16.3 MB) in a Linux VM (shared vCPU, x86_64;
uncommitted tree on 9626bdd), median of 9-25 runs against a
localhost mock apiserver / synthetic fixtures. VM absolutes are
not comparable to the old Apple M4 Max numbers; upstream
binaries were run on the same VM (kubectl v1.32.2, helm
v3.17.3, k9s v0.60.0), so ratios are the signal.
Reproduce with `python3 scripts/benchmark.py --k9s /path/to/k9s`
(mock apiserver, median of 3 TUI runs).

| Metric | k9s v0.60.0 | k9s-oxide |
|---|---|---|
| Binary size | 139.4 MB | **16.3 MB** (one binary for all four tools) |
| Startup (`version`) | ~79 ms | **~3.1 ms** |
| TUI first pods render, 1k pods | 544 ms / 110 MB | **55 ms / 30 MB** |
| TUI first pods render, 10k pods | 2888 ms / 187 MB | **595 ms / 181 MB** |
| TUI first render, `--demo` | — (no demo mode) | **8 ms / 9.4 MB** |

Take these with the usual caveats. The mock apiserver is not a
real cluster, and k9s does more work at startup than we do
(discovery, RBAC checks, CRD informers).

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
one binary that is also kubectl, Helm, and Krew, startup in
milliseconds, and a scripting surface k9s doesn't have (JSON CLI
subcommands and an MCP server, read-only by default). Known gaps
are listed in the [README](../README.md).

## FAQ

**Does it work with my existing k9s config?** Yes. Aliases, plugins,
hotkeys, custom views, skins, and keybindings are read from your k9s
config directories. `kube-oxide/` directories take precedence if you
want separate settings.

**Is it safe to point at production?** Start with `--readonly`. It
blocks every mutation and shell, and plugins marked `dangerous: true`
(other plugins still run, like k9s). Without it, deletes and
other destructive actions ask first.

**Does it phone home?** No telemetry, no update checks. It only
talks to your cluster.

**Why "oxide"?** Rust. The short name is `k9s-o` (a symlink to the one `kube-oxide` binary).
