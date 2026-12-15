#!/usr/bin/env bash
# Build release tarballs for linux/macOS (amd64/arm64) where toolchains allow.
set -euo pipefail
VERSION="${VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
mkdir -p dist
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
              x86_64-apple-darwin aarch64-apple-darwin; do
  if rustup target list --installed | grep -qx "$target"; then
    echo "== $target"
    cargo build --release --target "$target"
    stage="$(mktemp -d)"
    cp "target/$target/release/kube-oxide" "target/$target/release/kubectl-oxide" "$stage/"
    ln -s kube-oxide "$stage/ko"
    tar -czf "dist/kube-oxide_${VERSION}_${target}.tar.gz" \
      -C "$stage" kube-oxide ko kubectl-oxide
    rm -rf "$stage"
  else
    echo "skip $target (rustup target add $target)"
  fi
done
(cd dist && sha256sum *.tar.gz > SHA256SUMS 2>/dev/null || shasum -a 256 *.tar.gz > SHA256SUMS)
ls -la dist
