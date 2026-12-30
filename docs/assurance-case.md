# Assurance case

Claim: kube-oxide is safe to run read-only against a cluster, and
mutations happen only when explicitly requested.

- Read-only defaults: TUI `--readonly`, MCP/JSON read-only unless
  `--write`, Secret redaction by default (nested included).
- Least surprise: upstream-compatible flags/output; dry-run honored;
  delete requires selector/`--all`; apply prune guarded.
- Untrusted input: cluster/index/chart content treated as data —
  terminal escapes stripped, template budgets, archive caps,
  SSRF/private-DNS vetting, credential origin checks.
- Verification: 580+ unit/integration tests, CI fmt/clippy/test
  (incl. FIPS job), cargo audit + SBOM in pre-release gates,
  fuzz scripts (`scripts/fuzz_keys.py`, `scripts/fuzz.sh`),
  coverage via `scripts/coverage.sh`.
- Limits: no real-cluster verification in CI (#103); macOS
  unsigned; FIPS build excludes HELM_DRIVER=sql. See SECURITY.md.
