# krew-oxide

`krew-oxide` (`k-o`) is a Rust port of Krew, the kubectl plugin
manager: update, search, info, list, install, uninstall, upgrade,
index add/list/remove, version.

```sh
krew-oxide update
krew-oxide search ctx
krew-oxide install ctx
krew-oxide list
```

Plugins install under `$KREW_ROOT` (default `~/.krew`) with sha256
verification, tar.gz and zip archives, and `files:` relocation.
Downloads and archive extraction are in-process HTTPS; index
sync uses the system `git`.
Custom indexes are searchable, installable, and pulled on update.
Installed plugins are executables — only install ones you trust.

## Benchmarks

(master 2648198, Apple M4 Max, macOS arm64, hyperfine 2.0, ~280-plugin index)
Measured on the pre-multicall per-tool builds; the single
`kube-oxide` binary has not been re-measured yet, so treat
these as indicative, not current.

| Command | Mean | RSS |
|---|---|---|
| version | 4.3 ms | 7.0 MiB |
| list | 4.1 ms | 7.6 MiB |
| search | 32.3 ms | 15.4 MiB |
| info ctx | single-file read (#42) | — |
