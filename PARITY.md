# k9s parity tracker

Target: **k9s master** (reference point: `abdf5a7`, 2026-12-12; latest
tag at port start: v0.60.0). Upstream is ~51k lines of Go + ~25k lines of
tests. This file is the contract: a feature is only "done" when it works
and has a test. Update it in the same commit as the work.

Legend: ✅ done · 🟡 partial · ⬜ not started

## Core engine

- ✅ Dynamic JSON client over kube-rs (auth/TLS/exec-plugins/cloud auth)
- ✅ Generic resource registry: GVR, scope, aliases, columns per resource
- ✅ API discovery fallback (CRDs and unknown resources by name/GVR)
- ✅ Watch-based live updates (list + resourceVersion watch, relist on error)
- ✅ Polling fallback refresh (configurable, `-r/--refresh`, `r` manual)
- ✅ Metrics columns (CPU/MEM for pods/nodes via metrics-server)
- ⬜ Benchmarks vs k9s: startup, memory, 10k-pod render (prove "blazing fast")
- ⬜ Pagination/continue tokens for very large lists (currently limit=10000)

## CLI & config

- ✅ k9s flags: `-A`, `-c`, `-n`, `-r`, `-l`, `--readonly/--write`,
  `--headless/--logoless/--crumbsless`, `--kubeconfig`, `--context`,
  `--cluster`, `--user`, `--token`, `--insecure-skip-tls-verify`
- ✅ `version` and `info` subcommands
- ✅ Reads k9s `config.yaml` (refreshRate, readOnly, defaultView,
  defaultNamespace, ui.skin/headless/logoless/crumbsless/splashless/mouse)
- ✅ Reads k9s `aliases.yaml`; user aliases override built-ins
- 🟡 Flags parsed but not yet acted on: `--logFile`, `--logLevel`,
  `--splashless` (no splash yet), `--invert`, `--screen-dump-dir`,
  `--request-timeout`, `--as/--as-group` (impersonation),
  `--certificate-authority/--client-key/--client-certificate`
- ⬜ Per-context config (`$XDG_DATA_HOME/k9s/clusters/<cluster>/<context>/`)
- ⬜ Config hot-reload, `K9S_*` env vars beyond `K9S_DEFAULT_NAMESPACE`
- ⬜ Shell completions (context/cluster/user/namespace)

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
- 🟡 Describe: generic summary (metadata/labels/owners/status/spec);
  k9s/kubectl per-kind sections + events not yet
- 🟡 YAML view: managedFields stripped; no decode toggle for secrets,
  no managed-fields toggle, no search-in-YAML
- ⬜ Workloads view (`:workloads` aggregate)
- ⬜ Containers view (drill into pod containers)
- ⬜ Pulse view (`:pulse` cluster health dashboard)
- ⬜ XRay view (`:xray` resource tree)
- ⬜ Helm releases/history/values/rollback (`:helm`)
- ⬜ RBAC view (`:rbac`, users/groups, policy rules drill-in)
- ✅ PortForwards view (`:pf`, ctrl-d stops)
- ⬜ ScreenDumps view, Dirs view
- ⬜ Benchmarks view (hey-style load tests), image scans/vuln view
- ⬜ Custom views (`views.yaml` columns), resource jumps (`jumps.yaml`)
- ⬜ Popeye sanitizers (lint checks + report)
- ⬜ Header CPU/MEM gauges, cluster info polish, splash screen, logo art parity

## Actions

- ✅ Delete (ctrl-d/ctrl-k, confirm dialog, read-only guard)
- ✅ Edit in `$EDITOR` (suspend TUI, apply via replace)
- ✅ Scale deployments/statefulsets/replicasets (`s`)
- ✅ Pod logs (`l`, streaming follow with `f` pause/resume; `p` previous)
- ✅ Namespace warp (enter on namespace), workload → pods (enter),
  `0` all namespaces, `:po <ns>` scoping
- 🟡 Logs: container picker done; no all-containers, since/timestamps/
  wrap toggles, log search/save yet
- ✅ Shell/exec into pod/container (`s` on pods, container picker, TTY
  passthrough + resize), attach (`a`)
- ⬜ Node shell / SSH to node
- ✅ Port-forward pods/services (`f`, local:remote, service→pod resolution)
- ⬜ FastForwards config
- ⬜ Restart rollout, rollback, set image, cordon/uncordon, drain node
- ⬜ Kill (force delete, grace period 0) distinct from delete
- ⬜ Copy to clipboard (name/namespace/YAML), screen dump
- ⬜ Plugins (`plugins.yaml`, scopes, shortcuts, background/output modes)
- ⬜ Hotkeys (`hotkeys.yaml`)
- ⬜ Mark/flag rows, bulk delete, label/annotate editing
- ⬜ Trigger cronjob, suspend/resume cronjob, job rerun

## Navigation & UX

- ✅ Command mode (`:`) with tab completion, filter mode (`/`)
  incl. `label=value` and `-l label=value`
- ✅ j/k/arrows, g/G, pgup/pgdn, esc/[ back, history stack
- ✅ Sort column cycling (`S`), reverse (`R`)
- ✅ Toggle header (ctrl-e) / crumbs (ctrl-g), mouse capture on/off
- 🟡 Filter: substring only (k9s supports regex + inverse + fuzzy modes)
- ⬜ Mouse click/scroll interaction, text selection
- ⬜ Favorite namespaces (1-9 keys), namespace picker dialog
- ⬜ Command history / forward (`]`), last view (`-`)
- ⬜ Skins (`skins/*.yaml` loading + all 44 bundled skins), `--invert`
- ⬜ Toasts/flash messages, confirm dialogs beyond delete, dialogs generally
- ⬜ Keybinding customization

## Testing & release

- ✅ Unit tests: registry/aliases, age math, pod rows/health, filter,
  config/aliases parsing, app navigation/command/read-only, UI render
- ✅ Mock-apiserver integration tests: list, logs, delete, scale patch,
  discovery (CRDs, subresource skipping), server version
- ✅ `--demo` mode for manual TUI testing without a cluster
- ⬜ kind-based integration tests (needs Docker; script + docs, run manually)
- ⬜ envtest-style tests (etcd + kube-apiserver binaries, no Docker)
- ⬜ Port k9s test fixtures/cases per renderer as views specialize
- ⬜ Release builds (linux/macOS, amd64/arm64), Homebrew, Docker image
- ⬜ No GitHub Actions for now (owner decision, 2026-12-14)

## Session log

- 2026-12-14 (3): Port-forwarding + :pf view, CPU/MEM metrics columns.
  Pushes batched per chunk (owner approval per push). 20 tests.
- 2026-12-14 (2): Shell/exec + attach with container picker, streaming
  follow logs, watch-based live updates with polling fallback. 19 tests.
- 2026-12-14: Initial port. Core engine, TUI, CLI/config compat, demo
  mode, mock-apiserver tests. ~4.2k lines of Rust, 15 tests passing,
  clippy/fmt clean, demo TUI smoke-tested in a pty.
