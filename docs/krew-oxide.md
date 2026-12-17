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
