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

Measured 2026-12-26 for issue #160 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `4693748f` (release build, LTO), against k9s v0.60.0, kubectl v1.36.1, Helm v4.3.3, and Krew v0.5.0 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 8-15 runs); TUI numbers are medians of 5 runs of `scripts/benchmark.py` against a localhost mock apiserver. Local cluster numbers used k3s v1.32.2; remote numbers used a managed cluster (326 pods, 82 CRDs, 334.5 ms `/version` RTT, exec-plugin auth). Ratios travel better than absolutes.

Against a real 444-plugin krew-index clone.

| Command | Krew v0.5.0 | krew-oxide |
|---|---:|---:|
| `version` | 4.54 ± 0.35 ms / 14.1 MiB | **3.60 ± 0.28 ms / 9.9 MiB** |
| `list` | 4.72 ± 0.49 ms / 14.3 MiB | **3.69 ± 0.27 ms / 10.9 MiB** |
| `info ctx` | 4.89 ± 0.30 ms / 14.4 MiB | **3.84 ± 0.39 ms / 11.0 MiB** |
| `search ctx` (444 plugins) | 60.73 ± 2.36 ms / 22.7 MiB | **38.68 ± 0.71 ms / 15.0 MiB** |
| `search` (full catalog) | 68.34 ± 1.60 ms / 22.1 MiB | **39.94 ± 0.47 ms / 15.1 MiB** |
| `index list` | 11.42 ± 0.70 ms / 13.8 MiB | **3.90 ± 0.20 ms / 10.1 MiB** |
| `install --manifest --archive` | 8.95 ± 1.51 ms / 14.8 MiB | 16.72 ± 1.68 ms / 11.6 MiB |
| `uninstall` | 6.68 ± 0.57 ms / 14.2 MiB | 7.42 ± 3.38 ms / 10.0 MiB |

`info` reads one plugin manifest; `search` parses the whole
index. Local-archive install is the exception: slower than
upstream, still less RAM.
