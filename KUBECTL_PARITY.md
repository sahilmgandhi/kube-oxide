# kubectl parity

`kubectl-oxide` (`ko-ctl`) is a Rust port of kubectl,
differential-tested against kubectl v1.32.2 on a real
kube-apiserver (envtest + KWOK fake kubelet). Same rules as
PARITY.md: nothing silently dropped.

`[x]` means implemented and exercised in testing, not full
upstream parity: flag coverage and edge cases lag upstream, and
known regressions are tracked as GitHub issues. Mutating commands
and helm-oxide releases are verify-before-production /
experimental — see the maturity tiers in README.md.

## Done

- [x] get: table/wide/name/json/yaml/jsonpath/custom-columns,
      selectors (-l incl. in/notin), field selectors, --sort-by,
      --show-labels, --no-headers, -A, multiple types, `all`,
      type/name, --watch
- [x] describe (dedicated per-kind printers + events)
- [x] api-resources, api-versions (all group-versions)
- [x] version, cluster-info
- [x] explain (OpenAPI v2, field paths, --recursive full depth)
- [x] top pods/nodes (metrics API; clear error when absent)
- [x] events
- [x] auth can-i (SelfSubjectAccessReview), auth whoami
- [x] create -f / namespace / configmap / secret / serviceaccount
      generators (--from-literal, --from-file), --dry-run
- [x] apply -f (client-side merge + last-applied annotation),
      apply --server-side, apply -k
- [x] replace -f (--force), delete -f / type name / selector,
      --ignore-not-found, --force/--grace-period=0
- [x] patch (strategic/merge/json), scale, label, annotate
- [x] rollout status/history/restart/pause/resume/undo
- [x] set image/env/resources, expose, run, autoscale, wait, diff,
      edit ($KUBE_EDITOR/$EDITOR)
- [x] logs (-f/-p/--tail/--since/--all-containers/--prefix,
      deploy/name targets), exec, attach, port-forward, cp, debug
      (node + ephemeral container), proxy
- [x] cordon/uncordon/drain/taint, certificate approve/deny
- [x] config view (redacted)/current-context/get-contexts/
      use-context/set-context/delete-context/rename-context
- [x] completion bash/zsh/fish, plugin discovery (kubectl-* on PATH),
      create deployment/job/cronjob/service generators,
      config set-cluster/set-credentials, get -o go-template
      (fields/range/printf), kustomize (resources, namePrefix/
      Suffix, commonLabels, namespace, images)
- [x] create token, wait --for=jsonpath, logs -l, explain
      --recursive full depth, config unset, rollout status
      --watch/--timeout, kustomize replacements + generated-name
      reference rewriting
- [x] global flags: -n/-A/--context/--kubeconfig/--cluster/--user/
      --as/--as-group/--token/--server/--insecure-skip-tls-verify

## Partial / to do

- [x] client-side apply three-way merge (deletions propagate,
      other actors' fields preserved; named lists merge by name)
- [x] kustomize patches (strategic merge + JSON6902),
      configMapGenerator/secretGenerator (hash suffix),
      commonAnnotations
- [x] describe printers for deployments/services/pods/nodes/
      statefulsets/daemonsets/jobs/cronjobs/ingresses/pvcs/
      configmaps/secrets/namespaces/serviceaccounts/roles/
      bindings/hpas/networkpolicies/storageclasses
- [x] go-template functions (upper/lower/trim/len/default),
      kustomize components
- [x] auth can-i --list, apply --prune, get --watch-only
- [x] alpha events/debug, kustomize remote bases (git clone)
- [x] extra tools: stern, tree, capacity, ctx/ns, popeye,
      conform, kubecm merge, --color output
- [x] helm: template/lint/show/install/upgrade/uninstall/list/
      history/status/get/rollback/repo/search/package
      (Go-template subset, Helm-compatible release Secrets)
- [x] krew: update/search/info/list/install/uninstall/upgrade
      (index clone, sha256 verification, receipts, zip artifacts,
      matchExpressions platform selection)
- [x] helm repo/chart install from index, subcharts, sprig subset
      (verified rendering ingress-nginx chart + conform)
- [x] conform schema validation: required/type/enum/unknown fields
- [x] krew index add/list/remove (custom indexes)
- [x] real charts render in testing: ingress-nginx, prometheus,
      grafana, cert-manager (template subset; diff vs upstream)
- [x] helm template mutation: set/unset/merge write back to
      $var, ($var), and $var.field; piped value/source forms;
      $var reassignment; malformed calls error instead of
      silently rendering null
- [x] helm dict aliasing: $e := $d, nested/get/index aliases,
      dict/list containment, include-arg and tpl mutation via
      dot, range item/dot, with, .Values mutation (persisted
      across template files); deepCopy/reassignment/parent-key
      replacement break aliasing. Limits: aliasing through
      default/coalesce/ternary/first-of-unknown-length, computed
      keys, and append piped forms is not tracked
- [x] helm OCI charts: oci:// pull/template/install via registry
      HTTP API (anonymous Bearer token flow, manifest/index, chart
      layer download + sha256 verify, --version/:tag/@digest,
      latest-tag resolution, --plain-http, stored registry auth)
- [ ] helm known gaps: hooks/--wait/--atomic, ownership labels
      and prune on upgrade, lookup against the cluster

## Review rounds (Dec 15, 2026)

Security, adversarial, and simplification reviews run on the
kubectl surface; criticals fixed: delete-all guard, config
parse-fail clobber + atomic 0600 writes, SSA force-conflicts
opt-in, certificate validation, argv `--` preservation, logs -f,
proxy Host check, kustomize load restrictor + cycle guard, edit
temp 0700/0600, cp tar member validation, table terminal-injection
cleaning, URL segment encoding, drain wait/error propagation.

Tools review round: conform matches full group/version/kind
(schema field validation done), popeye WARN-first +
non-zero exit on warnings + registry-port image pinning,
capacity uses allocatable + init-container/overhead accounting
and skips terminal pods, tree strips secret payloads and
cannot loop on owner cycles, stern/popeye use the context
namespace, --color=false and NO_COLOR honored.

## Open architecture / perf / testing items (Dec 17, 2026 issues)

- [x] #29 strict flag parsing: unknown long/short flags error
      exit 2 (validate_flags allowlist in kubectl/opts.rs, covers
      kubectl/helm/krew); global flags before/after subcommand;
      --help/-h exits 0 offline. Full clap migration not done.
- [~] #30 helm template perf: template files pre-parsed once
      (parsed_files) + tpl/render AST cache; include-by-path no
      longer re-parses. Re-benchmark vs Go helm on ingress-nginx
      still needed to confirm closing the 1.9x gap.
- [~] #31 test coverage: pagination continue-token + strict-flag
      tests added. Still open: multi-node drain/PDB, TTY exec/attach
      resize, TUI mutations, watch 410 relist, auth plugins/proxy/
      IPv6, Helm hook edge cases, cross-platform + Dockerfile TLS
      smoke tests.
- [~] #38 FIPS: opt-in `fips` Cargo feature (aws-lc-rs FIPS via
      kube/aws-lc-rs + rustls fips), documented in SECURITY.md.
      FIPS verified: cargo check --no-default-features --features fips passes (needs Go/CMake/cc); no FIPS
      release artifacts.
- [~] #39 supply chain: scripts/pre-release.sh gates (fmt, clippy
      -D warnings, test, cargo-audit required, main/k9so diff) wired
      into release.sh; CycloneDX SBOM (scripts/sbom.py) shipped in
      GitHub release. Still open: signed/notarized macOS binaries,
      SLSA provenance, multi-target CI (no GitHub Actions rule).
- [x] #8 exec credential plugin runs once per invocation
      (pre-resolved in client.rs; token not auto-refreshed on
      expiry in long-running processes).
- [x] #9 gzip: kube `gzip` feature enabled (Accept-Encoding: gzip
      + decompression); Accept/User-Agent headers sent.
      Server-side `as=Table` for plain `get` table output not done.
