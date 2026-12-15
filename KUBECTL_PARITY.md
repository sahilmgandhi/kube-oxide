# kubectl parity

`kubectl-oxide` (also `ko kubectl`) is a Rust port of kubectl,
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
- [x] global flags: -n/-A/--context/--kubeconfig/--cluster/--user/
      --as/--as-group/--token/--server/--insecure-skip-tls-verify

## To do

- [ ] create/apply/replace/delete -f (incl. server-side apply,
      --dry-run, -k kustomize)
- [ ] patch, edit, scale, label, annotate, set image/env/resources
- [ ] rollout status/history/undo/restart/pause/resume
- [ ] expose, run, autoscale, wait, diff
- [ ] logs, exec, attach, port-forward, cp, debug, proxy
- [ ] cordon/uncordon/drain/taint, certificate approve/deny
- [ ] config view/use-context/get-contexts/current-context/
      set-context/delete-context
- [ ] completion (kubectl-style), kustomize build
- [ ] get -o go-template, --template; explain --recursive full depth
- [ ] describe format closer to kubectl's per-kind printers
