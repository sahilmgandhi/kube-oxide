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
Custom indexes are searchable, installable, and pulled on update.
Installed plugins are executables — only install ones you trust.

## Benchmarks

(master 2648198 / v0.6.0, Apple M4 Max, macOS arm64, hyperfine 2.0, ~280-plugin index; binary 9.26 MB)

| Command | Mean | RSS |
|---|---|---|
| version | 4.3 ms | 7.0 MiB |
| list | 4.1 ms | 7.6 MiB |
| search | 32.3 ms | 15.4 MiB |
| info ctx | single-file read (#42) | — |
