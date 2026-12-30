# Contributing

Thanks for looking. This is a Rust port of k9s, kubectl, Helm, and Krew.
Known gaps are listed in the README.

## Building

```sh
cargo build --release
cargo test
./target/release/kube-oxide k9s --demo -A   # no cluster needed
```

Demo mode runs against built-in fake data and covers most of the UI.
For a real apiserver without a cluster, `scripts/envtest.sh` boots
etcd + kube-apiserver locally, and `scripts/kwok-test.sh` adds a fake
kubelet so pods run and logs/exec/port-forward work end to end.
`scripts/kind-test.sh` is for machines where kind works.

## Ground rules

- Small commits, clean one-line messages.
- Match upstream behavior where it exists: k9s keybindings/config/
  view names, kubectl/Helm/Krew flags and output. When unsure,
  check what the upstream tool does.
- Features that aren't implemented go in the README known-gaps list
  or a GitHub issue, never silently dropped.
- Bugs get a test that fails before the fix where practical.
- Docs are for humans. Plain language, no hype.

## Screenshots

`scripts/screenshots.py` regenerates the README screenshots from
demo data in tmux. `scripts/fuzz_keys.py` fuzzes the TUI with random
key sequences.

## Developer Certificate of Origin

Contributions are accepted under the [Developer Certificate of
Origin](https://developercertificate.org/) (DCO) 1.1. By submitting
a contribution you certify you have the right to submit it under
Apache-2.0. Sign off commits with `git commit -s`
(`Signed-off-by: Your Name <you@example.com>`).
