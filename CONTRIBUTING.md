# Contributing

Thanks for looking. This is a Rust ports of k9s, kubectl, Helm, and Krew, and
[PARITY.md and KUBECTL_PARITY.md](PARITY.md) is the map: it tracks what's done, what's
partial, and what isn't there yet. Start there.

## Building

```sh
cargo build --release
cargo test
./target/release/k9s-oxide --demo -A   # no cluster needed
```

Demo mode runs against built-in fake data and covers most of the UI.
For a real apiserver without a cluster, `scripts/envtest.sh` boots
etcd + kube-apiserver locally, and `scripts/kwok-test.sh` adds a fake
kubelet so pods run and logs/exec/port-forward work end to end.
`scripts/kind-test.sh` is for machines where kind works.

## Ground rules

- Small commits, clean one-line messages.
- Match k9s behavior where it exists: keybindings, config formats,
  view names. When unsure, check what k9s does.
- New k9s features that aren't implemented go in PARITY.md, never
  silently dropped.
- Bugs get a test that fails before the fix where practical.
- Docs are for humans. Plain language, no hype.

## Screenshots

`scripts/screenshots.py` regenerates the README screenshots from
demo data in tmux. `scripts/fuzz_keys.py` fuzzes the TUI with random
key sequences.
