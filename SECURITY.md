# Security Policy

kube-oxide is a Rust port of k9s, and `kubectl-oxide` is a Rust
port of kubectl. Both talk to your Kubernetes API server with your
kubeconfig credentials and can change cluster resources (delete,
scale, edit, exec, port-forward) when you ask them to. In the TUI,
`--readonly` turns all of that off. The CLI subcommands and the
MCP server are read-only too unless you pass `--write`, and Secret
values are redacted in their output unless you opt in.

kubectl-oxide follows kubectl's safety defaults: deleting a whole
collection requires `--all` or a selector, server-side apply only
forces field conflicts with `--force-conflicts`, kustomize will
not read files outside the kustomization root, `proxy` only
accepts localhost Host headers, and kubeconfig writes are atomic
with 0600 permissions. Client-side apply stores the full manifest
(including Secret data) in the last-applied annotation, same as
kubectl.

## Reporting a vulnerability

Please report security issues privately via GitHub Security
Advisories on this repository ("Security" tab -> "Report a
vulnerability"), or open an issue if the problem is not sensitive.
Do not include kubeconfig contents, tokens, or cluster credentials
in reports.

## Supported versions

Only the latest release / `master` is supported.
