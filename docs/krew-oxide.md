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

Measured 2026-12-29 for issue #171 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `b7a117d7` (`1.6.0`, release build, LTO), against Krew v0.5.0 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 10-15 runs). Ratios travel better than absolutes.

Against a real 444-plugin krew-index clone.

| Command | Krew v0.5.0 | krew-oxide |
|---|---:|---:|
| `version` | 4.86 ± 0.24 ms / 13.5 MiB | **4.20 ± 0.15 ms / 9.9 MiB** |
| `list` | 4.93 ± 0.24 ms / 14.2 MiB | **4.38 ± 0.37 ms / 10.8 MiB** |
| `info ctx` | 5.02 ± 0.31 ms / 14.3 MiB | **4.35 ± 0.23 ms / 10.8 MiB** |
| `search ctx` (444 plugins) | 65.03 ± 2.28 ms / 22.4 MiB | **13.44 ± 0.51 ms / 15.8 MiB** |
| `search` (full catalog) | 75.11 ± 0.88 ms / 22.6 MiB | **14.87 ± 0.31 ms / 15.8 MiB** |
| `index list` | 10.64 ± 0.45 ms / 13.8 MiB | **4.29 ± 0.20 ms / 10.0 MiB** |
| `install --manifest --archive` | 10.42 ± 2.35 ms / 15.7 MiB | 21.56 ± 7.10 ms / 11.6 MiB |
| `uninstall` | 6.37 ± 1.02 ms / 14.4 MiB | **6.37 ± 1.59 ms / 9.9 MiB** |

`info` reads one plugin manifest; `search` parses the whole
index. Local-archive install is the exception: slower than
upstream, still less RAM.
