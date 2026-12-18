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
    if [[ "$target" == *-unknown-linux-gnu ]]; then
      cargo zigbuild --release --target "$target"
    else
      cargo build --release --target "$target"
    fi
    stage="$(mktemp -d)"
    cp "target/$target/release/k9s-oxide" "target/$target/release/kubectl-oxide" \
       "target/$target/release/helm-oxide" "target/$target/release/krew-oxide" "$stage/"
    # Signed macOS: set APPLE_SIGNING_IDENTITY (Developer ID Application: ...)
    # and optionally APPLE_ID + APPLE_TEAM_ID + APPLE_APP_PASSWORD (or
    # NOTARY_PROFILE keychain profile) for notarization. No-op when unset.
    if [[ "$target" == *apple-darwin* && -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
      for bin in k9s-oxide kubectl-oxide helm-oxide krew-oxide; do
        codesign --force --options runtime --timestamp \
          --sign "$APPLE_SIGNING_IDENTITY" "$stage/$bin"
        codesign --verify --strict "$stage/$bin"
      done
      if [[ -n "${NOTARY_PROFILE:-}" || -n "${APPLE_ID:-}" ]]; then
        zip="$(mktemp -u).zip"
        ditto -c -k "$stage" "$zip"
        if [[ -n "${NOTARY_PROFILE:-}" ]]; then
          xcrun notarytool submit "$zip" --keychain-profile "$NOTARY_PROFILE" --wait
        else
          xcrun notarytool submit "$zip" --apple-id "$APPLE_ID" \
            --team-id "${APPLE_TEAM_ID:?APPLE_TEAM_ID required}" \
            --password "${APPLE_APP_PASSWORD:?APPLE_APP_PASSWORD required}" --wait
        fi
        rm -f "$zip"
        echo "notarized $target (bare binaries cannot be stapled; Gatekeeper checks online)"
      fi
    fi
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
