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
- [x] global flags: -n/-A/--context/--kubeconfig/--cluster/--user/
      --as/--as-group/--token/--server/--insecure-skip-tls-verify

## Partial / to do

- [x] client-side apply three-way merge (deletions propagate,
      other actors' fields preserved; named lists merge by name)
- [x] kustomize patches (strategic merge + JSON6902),
      configMapGenerator/secretGenerator (hash suffix),
      commonAnnotations
- [ ] kustomize: replacements, components, remote bases,
      name reference rewriting for generated configs
- [ ] explain --recursive full depth; go-template functions
- [x] describe printers for deployments/services/pods/nodes
- [ ] describe printers for remaining kinds
- [ ] config unset
- [ ] create token
- [ ] rollout status --watch/timeout; wait --for=jsonpath
- [ ] logs -l selector multi-pod; exec resource targets beyond
      deploy/svc/job selector resolution
- [ ] alpha commands
