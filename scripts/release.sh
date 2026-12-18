#!/usr/bin/env bash
# Build release tarballs for linux/macOS (amd64/arm64).
# Linux cross-build prerequisites: brew install zig; cargo install cargo-zigbuild --locked
set -euo pipefail
VERSION="${VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
targets=(
  x86_64-unknown-linux-gnu
  aarch64-unknown-linux-gnu
  x86_64-apple-darwin
  aarch64-apple-darwin
)

for target in "${targets[@]}"; do
  if ! rustup target list --installed | grep -qx "$target"; then
    rustup target add "$target"
  fi
done
if ! command -v zig >/dev/null 2>&1 || ! command -v cargo-zigbuild >/dev/null 2>&1; then
  echo "error: Linux releases require zig and cargo-zigbuild" >&2
  echo "install: brew install zig && cargo install cargo-zigbuild --locked" >&2
  exit 1
fi

rm -rf dist
mkdir -p dist
for target in "${targets[@]}"; do
  echo "== $target"
  if [[ "$target" == *-unknown-linux-gnu ]]; then
    cargo zigbuild --release --target "$target"
  else
    cargo build --release --target "$target"
  fi
  stage="$(mktemp -d)"
  cp "target/$target/release/k9s-oxide" "target/$target/release/k9so" \
     "target/$target/release/kubectl-oxide" "target/$target/release/ko-ctl" \
     "target/$target/release/helm-oxide" "target/$target/release/h-o" \
     "target/$target/release/krew-oxide" "target/$target/release/k-o" "$stage/"
  COPYFILE_DISABLE=1 tar -czf "dist/kube-oxide_${VERSION}_${target}.tar.gz" \
    -C "$stage" k9s-oxide k9so kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o
  rm -rf "$stage"
done
(cd dist && sha256sum *.tar.gz > SHA256SUMS 2>/dev/null || shasum -a 256 *.tar.gz > SHA256SUMS)
ls -la dist

# Publish: cargo + GitHub release in one go (run on your laptop).
#   ./scripts/release.sh --publish
if [ "${1:-}" = "--publish" ]; then
  cargo publish
  gh release create "v${VERSION}" dist/*.tar.gz dist/SHA256SUMS \
    --title "v${VERSION}" \
    --notes "kube-oxide v${VERSION}: k9s, kubectl, Helm, and Krew in Rust. cargo install kube-oxide"
fi
