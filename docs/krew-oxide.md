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

Re-measured 2026-12-20 on the single multicall `kube-oxide`
release binary (16.3 MB) in a Linux VM (shared vCPU, x86_64;
uncommitted tree on 9626bdd), median of 9-25 runs against a
localhost mock apiserver / synthetic fixtures. VM absolutes are
not comparable to the old Apple M4 Max numbers; upstream
binaries were run on the same VM (kubectl v1.32.2, helm
v3.17.3, k9s v0.60.0), so ratios are the signal.
Synthetic 280-plugin index on disk.

| Command | Mean (median) | RSS |
|---|---|---|
| version | 2.5 ms | 8.9 MiB |
| list | 2.6 ms | 7.2 MiB |
| search (280 plugins) | 24.2 ms | 8.4 MiB |
| info ctx (280-plugin index) | 3.0 ms | 7.8 MiB |

`info` reads the single plugin manifest file; `search` parses
every manifest in the index, which is why it is ~8x slower.
