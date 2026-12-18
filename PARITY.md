# Parity

k9s, kubectl, Helm, and Krew ports are feature-complete against the
tracked checklists (issues #1-43 addressed). Remaining known gaps:

- Server-side `as=Table` for plain `kubectl-oxide get` table output
- Helm ownership labels / three-way merge on upgrade
- Real-cluster-only verification: multi-node drain, TUI mutations,
  mTLS intermediates, macOS/ARM release builds
- FIPS build is `cargo check` verified; no FIPS artifacts published
- macOS signing/notarization wired in release.sh, untested without cert

See KUBECTL_PARITY.md history in git for the full checklist.
