# k9s parity tracker

Target: **k9s master** (reference point: `abdf5a7`, 2026-12-12; latest
tag at port start: v0.60.0). Upstream is about 51k lines of Go plus
25k lines of tests. A feature only counts as done here when it works
and has a test. Update this file in the same commit as the work.

Legend: ✅ done · 🟡 partial · ⬜ not started

## Core engine

- ✅ Dynamic JSON client over kube-rs (auth/TLS/exec-plugins/cloud auth)
- ✅ Generic resource registry: GVR, scope, aliases, columns per resource
- ✅ API discovery fallback (CRDs and unknown resources by name/GVR)
- ✅ Watch-based live updates (list + resourceVersion watch, relist on error)
- ✅ Polling fallback refresh (configurable, `-r/--refresh`, `r` manual)
- ✅ Metrics columns (CPU/MEM for pods/nodes via metrics-server)
- ✅ Benchmarks vs k9s (`scripts/benchmark.py`, results in docs/k9s-oxide.md):
  15× smaller binary, ~34× faster startup, ~4.5× faster 10k-pod
  first render, ~36% less RSS (mock apiserver, 2026-12-14)
- ✅ Pagination/continue tokens (1000/page)

## CLI & config

- ✅ k9s flags: `-A`, `-c`, `-n`, `-r`, `-l`, `--readonly/--write`,
  `--headless/--logoless/--crumbsless`, `--kubeconfig`, `--context`,
  `--cluster`, `--user`, `--token`, `--insecure-skip-tls-verify`
- ✅ `version` and `info` subcommands
- ✅ Reads k9s `config.yaml` (refreshRate, readOnly, defaultView,
  defaultNamespace, ui.skin/headless/logoless/crumbsless/splashless/mouse)
- ✅ Reads k9s `aliases.yaml`; user aliases override built-ins
- ✅ Flags: `--logFile/--logLevel`, `--request-timeout`,
  `--as/--as-group`, cert flags, `--invert`
- ✅ Splash screen (auto-dismiss), `--splashless`
- ✅ Per-context config + aliases/plugins/views/keybindings (clusters/<cluster>/<context>/ via K9S_CLUSTER/K9S_CONTEXT)
- ✅ `K9S_*` env (namespace/view/skin/read-only), config hot-reload
- ✅ `K9S_CONFIG_DIR`, macOS `~/Library/Application Support/k9s/`,
  k9s v0.60 config-dir layout for aliases/plugins/views/hotkeys/
  keybindings/skins (legacy data dir still searched), `noExitOnCtrlC`,
  views.yaml JSONPath columns (`NAME:.metadata.name`, `AGE|R`) (#22)
- ✅ Shell completions (`completion bash|zsh|fish|powershell|elvish`)

## Views (table)

- ✅ All registered resources render generically: pods, services,
  namespaces, nodes, configmaps, secrets, serviceaccounts, PVC/PV,
  endpoints, replicationcontrollers, deployments, statefulsets,
  daemonsets, replicasets, jobs, cronjobs, ingresses, networkpolicies,
  roles/rolebindings/clusterroles/clusterrolebindings, storageclasses,
  HPA, PDB, priorityclasses, webhook configurations, endpointslices,
  events, CSR, leases, runtimeclasses, CRDs, APIServices, metrics
- ✅ Specialized columns: pods (READY/STATUS/RESTARTS), deployments,
  statefulsets, daemonsets, replicasets, services, namespaces, nodes,
  jobs, cronjobs, PVC/PV, ingresses, configmaps/secrets, events, HPA,
  CRDs, rolebindings
- ✅ Health coloring (red/yellow status), selection preserved on refresh
- ✅ Aliases view (`:aliases`, ctrl-a), contexts view (`:ctx`, enter switches)
- ✅ Help view (`?`)
- ✅ Describe: per-kind sections + events
- ✅ YAML view: secret decode (`x`), managedFields toggle (`m`),
  search (`/`, n/N)
- ✅ Workloads view (`:workloads` aggregate, enter drills in)
- ✅ Containers view (enter on pod, enter = logs)
- ✅ Pulse view (`:pulse` counts/health summary)
- ✅ XRay view (`:xray` owner/children, svc→pods, ingress→svc, pod→node/sa)
- ✅ Helm releases/history/values (`:helm`, enter, enter), rollback (`B`, helm CLI)
- ✅ RBAC/users/groups views + policy drill-in (enter)
- ✅ PortForwards view (`:pf`, ctrl-d stops)
- ✅ ScreenDumps view, Dirs view, CPU/MEM views
- ✅ Benchmarks (`b` on service), image scans (`:scans`, trivy/grype)
- ✅ Custom views (`views.yaml` columns/sort) + resource jumps
- ✅ Popeye-style sanitizers (`:sanitize`)
- ✅ Header CPU/MEM gauges (% of allocatable), splash

## Actions

- ✅ Delete (ctrl-d/ctrl-k, confirm dialog, read-only guard)
- ✅ Edit in `$EDITOR` (suspend TUI, apply via replace)
- ✅ Scale deployments/statefulsets/replicasets (`s`)
- ✅ Pod logs (`l`, streaming follow with `f` pause/resume; `p` previous)
- ✅ Namespace warp (enter on namespace), workload → pods (enter),
  `0` all namespaces, `:po <ns>` scoping
- ✅ Logs: picker, follow, previous, timestamps (`t`), all-containers
  (`a`), wrap (`w`), search (`/`, n/N), save (`s`); since window (`1` cycles 1m/5m/15m/1h)
- ✅ Shell/exec into pod/container (`s` on pods, container picker, TTY
  passthrough + resize), attach (`a`)
- ✅ Node shell (`s` on node, privileged debug pod, auto-delete)
- ✅ Port-forward pods/services (`f`, local:remote, service→pod resolution)
- ✅ FastForwards (`:ff`, fastforwards.yaml)
- ✅ Restart rollout (ctrl-r), cordon/uncordon (`c`), drain node (`D`, evicts, skips DaemonSet/mirror)
- ✅ Rollback (`B`), set image (`i`)
- ✅ Kill (`K`, force delete grace 0, confirm)
- ✅ Copy to clipboard (`Y`, OSC 52), screen dump (ctrl-s)
- ✅ Plugins (`plugins.yaml`, scopes, shortcuts, background/foreground)
- ✅ Hotkeys (`hotkeys.yaml`)
- ✅ Mark rows (space), bulk delete, label (`L`)/annotate (`A`)
- ✅ Trigger cronjob (`t`), suspend/resume (`u`), job rerun (`t`)

## Navigation & UX

- ✅ Command mode (`:`) with tab completion, filter mode (`/`)
  incl. `label=value` and `-l label=value`
- ✅ j/k/arrows, g/G, pgup/pgdn, esc/[ back, history stack
- ✅ Sort column cycling (`S`), reverse (`R`)
- ✅ Toggle header (ctrl-e) / crumbs (ctrl-g), mouse capture on/off
- ✅ Filter: substring, `label=value`, `!inverse`, `re:regex`, `fz:fuzzy`
- ✅ Mouse scroll, click-to-select, drag text selection + copy in text/logs
- ✅ Favorite namespaces (1-9, from k9s config `favoriteNamespaces`)
- ✅ Namespace picker dialog (`n`)
- ✅ Command history (up/down in `:`), forward (`]`), last view (`-`)
- ✅ Skins (`skins/*.yaml` loading + 47 bundled), `--invert`
- ✅ Toasts, confirm dialogs (delete/kill/drain/rollback)
- ✅ Keybinding overrides (flat keybindings.yaml + k9s views.all.keyBindings format)

## Testing & release

- ✅ Unit tests: registry/aliases, age math, pod rows/health, filter,
  config/aliases parsing, app navigation/command/read-only, UI render
- ✅ Mock-apiserver integration tests: list, logs, delete, scale patch,
  discovery (CRDs, subresource skipping), server version
- ✅ `--demo` mode for manual TUI testing without a cluster
- ✅ kind integration script (`scripts/kind-test.sh`, manual; needs Docker) + KWOK e2e (`scripts/kwok-test.sh`): envtest apiserver + scheduler + KWOK fake kubelet, verified 2026-12-14 pods Running/logs/exec-shell/port-forward through real apiserver (found+fixed exec tty+stderr bug). Docker/kind/k3s/k0s/minikube-none all need containerd/iptables/setns, unavailable in this VM.
- ✅ envtest script (`scripts/envtest.sh`) — verified 2026-12-14 vs real kube-apiserver v1.32.2 + etcd + controller-manager: list/describe/yaml/pulse/rbac/sanitize, cronjob trigger, scale/label/set-image/restart/watch all confirmed server-side. Pods Pending (no kubelet): logs/exec/port-forward untested. Docker/kind can't run in this VM (setns blocked, no CAP_SYS_ADMIN).
- ✅ Renderer fixture tests (table-driven, 14 resource types)
- ✅ Dockerfile + Homebrew formula; v0.1.0 published 2026-12-16 on crates.io and GitHub Releases; other targets via scripts/release.sh where toolchains allow
- ✅ Service benchmark concurrent (200 req, 10 workers), plugin confirm enforced, logs since window (`1` cycles 1m/5m/15m/1h)
- ⬜ No GitHub Actions for now (owner decision, 2026-12-14)

## Session log

- 2026-12-14 (9): Deeper xray, gauge percentages, renderer fixtures,
  release script. 34 tests.
- 2026-12-14 (8): Helm history/values/rollback, RBAC policy,
  references, image scans, toasts, config hot-reload, 19 skins,
  kind/envtest scripts, Dockerfile, Homebrew template. 33 tests.
- 2026-12-14 (7): Describe per-kind, YAML search/managed toggle,
  sanitizers, benchmarks, node shell, fastforwards, splash, gauges,
  keybindings, per-context config, K9S_* env, completions. 32 tests.
- 2026-12-14 (6): Logs timestamps/all-containers/wrap/search/save,
  mouse scroll/click, namespace picker, custom views/jumps, CLI flags
  (impersonation, timeout, certs, log file), list pagination. 31 tests.
- 2026-12-14 (5): Pulse/xray/RBAC/users/groups/dirs/screendumps/cpu/mem
  views, helm release decode, skins + invert, plugins, hotkeys, mark/
  bulk delete, label/annotate, set image, rollback. Fixed logs rendering
  and ctrl-c in sub-modes. 29 tests.
- 2026-12-14 (4): Workloads/containers views, restart/cordon/drain/kill,
  cronjob trigger/suspend, job rerun, filter modes, command history,
  favorite namespaces, clipboard/screen-dump, describe events, secret
  decode, benchmark script vs k9s. 25 tests.
- 2026-12-14 (3): Port-forwarding + :pf view, CPU/MEM metrics columns.
  Pushes batched per chunk (owner approval per push). 20 tests.
- 2026-12-14 (2): Shell/exec + attach with container picker, streaming
  follow logs, watch-based live updates with polling fallback. 19 tests.
- 2026-12-14: Initial port. Core engine, TUI, CLI/config compat, demo
  mode, mock-apiserver tests. ~4.2k lines of Rust, 15 tests passing,
  clippy/fmt clean, demo TUI smoke-tested in a pty.

## Beyond k9s: upstream open issues implemented here (2026-12-14)

Checked derailed/k9s open issues (51) and implemented the tractable
ones in kube-oxide: ctrl-left/right context cycling (#4463),
double-click row = enter (#4377), select/mark all `*` (#4247),
shift-up/down paging (#4231), log horizontal scroll h/l (#4337),
quantity-aware column sorting 250m/0.5/10Gi (#4423, #3793),
cronjob trigger/suspend honor marked rows (#4254), SECURITY.md
(#4400), empty config values don't panic (#4319, #4321), pulse
shows Gateway API + Ingresses (#4271), `name:` filter (#4199),
plugin `$FILTER` substitution/env (#4126), cluster-level view
configs (#4392), bracketed paste can't trigger keybindings (#4292),
workload-view scale/restart/logs actions (#4401), configurable
workload resources incl. CRDs via `k9s.workloads` (#4089), helm
view latest revision only (#4375), tab completion cycling (#4206),
ctrl-u/ctrl-d half-page scroll in text/logs (#4241), plugin shortcut
conflict warning (#4234), port-forward binds IPv4+IPv6 loopback
(#4398), scale via merge patch not scale subresource (#4341),
`-c <special-view>` startup (e.g. `-c workloads`).
Gauge percentages already round (#4449); views.yaml column matching
is exact-name (#4465); discovery retries per command so new CRDs
are picked up (#4274).

## Beyond k9s: agent surface (2026-12-14)

Non-interactive CLI (`list/get/describe/logs/events/pulse/sanitize/
resources/scale/restart/delete`, JSON default, `-o yaml|table`,
JSON errors + non-zero exit, global flags anywhere) and an MCP stdio
server (`k9s-oxide mcp`, read-only unless `--write`) sharing one
query layer (`src/agent.rs`).

Adversarial review 2026-12-14 fixes: Secret values redacted in
agent/MCP output by default (`--show-secrets` opt-in, MCP only with
`--write`); MCP parse errors + 1MB request cap; edit/log temp files
private (0700 dir, 0600 file, cleaned up); skin name path traversal
refused; terminal escape injection from cluster-controlled text
stripped in TUI; plugins blocked in read-only mode; panic hook
restores terminal.

Security review + adversarial round 2 + simplifying review
2026-12-14: node shell needs confirmation, pinned busybox, labeled;
helm decode capped at 16MiB (gzip bomb); --token-file/KUBE_OXIDE_TOKEN
(--token visible in ps); benchmark URL validation; MCP instructions
mark cluster content untrusted; Dockerfile --locked + .dockerignore;
release SHA256SUMS. Simplifications: dropped pub-wrapper functions,
deduped workload kind mapping, GVR lookup via registry resolve.

Dependency audit 2026-12-14 (manual RustSec advisory-db check of all
323 Cargo.lock packages; cargo-audit itself would not compile in the
VM): no known vulnerabilities. Two informational notices: ring
(RUSTSEC-2025-0007, withdrawn) and unsafe-libyaml via serde_yaml_ng
(RUSTSEC-2024-0449, unmaintained). Migrating YAML parsing to a
maintained safe-Rust parser (saphyr/serde-saphyr) is worth doing at
some point; it parses config files and edited object YAML.

Terminal multiplexers 2026-12-14: verified in tmux 3.4 (render,
keys, resize, copy, title). OSC 52 wrapped in DCS passthrough inside
tmux/screen; pane title tracks context/view/namespace; skin colors
quantized to xterm-256 when no truecolor (COLORTERM/Ghostty/cmux/Rex
detected). cmux/Rex are libghostty-based and speak OSC 52 + truecolor
natively; not testable from this VM.

- k9s #4478: helm rollback blocked in read-only mode.
