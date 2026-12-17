# kubectl parity

`kubectl-oxide` (also `kubectl-oxide`) is a Rust port of kubectl,
differential-tested against kubectl v1.32.2 on a real
kube-apiserver (envtest + KWOK fake kubelet). Same rules as
PARITY.md: nothing silently dropped.

## Done

- [x] get: table/wide/name/json/yaml/jsonpath/custom-columns,
      selectors (-l incl. in/notin), field selectors, --sort-by,
      --show-labels, --no-headers, -A, multiple types, `all`,
      type/name, --watch
- [x] describe (shared with TUI describe + events)
- [x] api-resources, api-versions (all group-versions)
- [x] version, cluster-info
- [x] explain (OpenAPI v2, field paths, --recursive one level)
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
- [x] real charts render: ingress-nginx, prometheus, grafana, cert-manager
- [x] helm template mutation: set/unset/merge write back to
      $var, ($var), and $var.field; piped value/source forms;
      $var reassignment; malformed calls error instead of
      silently rendering null
- [ ] helm known gaps: dict aliasing ($e := $d, range items,
      include-arg and .Values mutation do not propagate),
      hooks/--wait/--atomic, ownership labels and prune on
      upgrade, lookup against the cluster

## Review rounds (Dec 15, 2026)

Security, adversarial, and simplification reviews run on the
kubectl surface; criticals fixed: delete-all guard, config
parse-fail clobber + atomic 0600 writes, SSA force-conflicts
opt-in, certificate validation, argv `--` preservation, logs -f,
proxy Host check, kustomize load restrictor + cycle guard, edit
temp 0700/0600, cp tar member validation, table terminal-injection
cleaning, URL segment encoding, drain wait/error propagation.

Tools review round: conform matches full group/version/kind
(schema field validation still not done), popeye WARN-first +
non-zero exit on warnings + registry-port image pinning,
capacity uses allocatable + init-container/overhead accounting
and skips terminal pods, tree strips secret payloads and
cannot loop on owner cycles, stern/popeye use the context
namespace, --color=false and NO_COLOR honored.
