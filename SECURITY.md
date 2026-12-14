# Security Policy

kube-oxide is a Rust port of k9s. It talks to your Kubernetes API
server with your kubeconfig credentials and can mutate cluster
resources (delete, scale, edit, exec, port-forward) when you ask it
to. Read-only mode (`--readonly`) disables mutations.

## Reporting a vulnerability

Please report security issues privately via GitHub Security
Advisories on this repository ("Security" tab -> "Report a
vulnerability"), or open an issue if the problem is not sensitive.
Do not include kubeconfig contents, tokens, or cluster credentials
in reports.

## Supported versions

Only the latest release / `master` is supported.
