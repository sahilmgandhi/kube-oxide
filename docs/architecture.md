# Architecture

One multicall Rust binary (`kube-oxide`), dispatched by argv[0]
symlink name (`k9s-oxide`/`k9s-o`, `kubectl-oxide`/`ko-ctl`,
`helm-oxide`/`h-o`, `krew-oxide`/`k-o`) or `kube-oxide <tool>`.

- TUI: ratatui + crossterm; dynamic resource registry drives every
  table view (core resources, CRDs via discovery).
- Client: kube-rs + dynamic JSON engine; capped API responses,
  watch with relist/backoff, exec-credential refresh.
- kubectl/helm/krew: clap front-end over shared flag parsing;
  Helm includes a Go-template/Sprig engine, OCI client, and
  secret/configmap/memory/sql release drivers.
- Downloads: in-process HTTPS (hyper + rustls, ring default,
  AWS-LC FIPS optional), keep-alive pool, ETag/chart cache,
  SSRF/private-DNS vetting. No curl/helm/tar subprocesses;
  krew index sync uses system git with hardened config.
- Agent surface: JSON CLI + MCP stdio server (43 tools, read-only
  by default, write-gated, Secret redaction).
- Safety: `--readonly` enforced at dispatch; terminal-escape
  stripping; archive traversal/size caps; atomic private writes.
