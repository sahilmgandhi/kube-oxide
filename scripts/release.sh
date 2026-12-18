#!/usr/bin/env bash
# Build release tarballs for linux/macOS (amd64/arm64) where toolchains allow.
set -euo pipefail
VERSION="${VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
./scripts/pre-release.sh --sbom
rm -rf dist
mkdir -p dist
python3 scripts/sbom.py > dist/sbom.cdx.json
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
              x86_64-apple-darwin aarch64-apple-darwin; do
  if rustup target list --installed | grep -qx "$target"; then
    echo "== $target"
    cargo build --release --target "$target"
    stage="$(mktemp -d)"
    cp "target/$target/release/k9s-oxide" "target/$target/release/kubectl-oxide" \
       "target/$target/release/helm-oxide" "target/$target/release/krew-oxide" "$stage/"
    ln -s k9s-oxide "$stage/k9so"; ln -s kubectl-oxide "$stage/ko-ctl"
    ln -s helm-oxide "$stage/h-o"; ln -s krew-oxide "$stage/k-o"
    COPYFILE_DISABLE=1 tar -czf "dist/kube-oxide_${VERSION}_${target}.tar.gz" \
      -C "$stage" k9s-oxide k9so kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o
    rm -rf "$stage"
  else
    echo "skip $target (rustup target add $target)"
  fi
done
(cd dist && sha256sum *.tar.gz > SHA256SUMS 2>/dev/null || shasum -a 256 *.tar.gz > SHA256SUMS)
ls -la dist

# Publish: cargo + GitHub release in one go (run on your laptop).
#   ./scripts/release.sh --publish
if [ "${1:-}" = "--publish" ]; then
  cargo publish
  gh release create "v${VERSION}" dist/*.tar.gz dist/SHA256SUMS dist/sbom.cdx.json \
    --title "v${VERSION}" \
    --notes "kube-oxide v${VERSION}: k9s, kubectl, Helm, and Krew in Rust. cargo install kube-oxide"
fi
