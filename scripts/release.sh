#!/usr/bin/env bash
# Build release tarballs for linux/macOS (amd64/arm64) where toolchains allow.
#   ./scripts/release.sh            # tarballs + SBOM + SHA256SUMS in dist/
#   ./scripts/release.sh --publish  # + cargo publish + GitHub release (laptop)
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION="${VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
FORMULA="packaging/homebrew/kube-oxide.rb"

TMPDIRS=""
cleanup() { [ -n "$TMPDIRS" ] && rm -rf $TMPDIRS; }
trap cleanup EXIT
mktmp() { local d; d="$(mktemp -d)"; TMPDIRS="$TMPDIRS $d"; echo "$d"; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

if [ "${1:-}" = "--publish" ]; then
  # Never publish from a dirty tree (ALLOW_DIRTY=1 overrides, deliberately).
  if [ -z "${ALLOW_DIRTY:-}" ] && [ -n "$(git status --porcelain)" ]; then
    echo "ERROR: working tree is dirty; commit/stash before --publish" >&2
    exit 1
  fi
elif ! grep -q "crates/kube-oxide/${VERSION}/download" "$FORMULA"; then
  echo "WARNING: $FORMULA is not at ${VERSION} (--publish syncs it)" >&2
fi

./scripts/pre-release.sh
rm -rf dist
mkdir -p dist
python3 scripts/sbom.py > dist/sbom.cdx.json
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
              x86_64-apple-darwin aarch64-apple-darwin; do
  if rustup target list --installed | grep -qx "$target"; then
    echo "== $target"
    if [[ "$target" == *-unknown-linux-gnu ]]; then
      if ! command -v zig >/dev/null 2>&1 || ! command -v cargo-zigbuild >/dev/null 2>&1; then
        echo "ERROR: Linux release builds require zig and cargo-zigbuild." >&2
        echo "Install with: brew install zig && cargo install cargo-zigbuild --locked" >&2
        exit 1
      fi
      cargo zigbuild --release --locked --target "$target"
    else
      cargo build --release --locked --target "$target"
    fi
    stage="$(mktmp)"
    cp "target/$target/release/k9s-oxide" "target/$target/release/kubectl-oxide" \
       "target/$target/release/helm-oxide" "target/$target/release/krew-oxide" "$stage/"
    # Signed macOS: set APPLE_SIGNING_IDENTITY (Developer ID Application: ...)
    # and optionally APPLE_ID + APPLE_TEAM_ID + APPLE_APP_PASSWORD (or
    # NOTARY_PROFILE keychain profile) for notarization.
    if [[ "$target" == *apple-darwin* && -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
      echo "WARNING: $target binaries are UNSIGNED (set APPLE_SIGNING_IDENTITY)" >&2
    fi
    if [[ "$target" == *apple-darwin* && -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
      for bin in k9s-oxide kubectl-oxide helm-oxide krew-oxide; do
        codesign --force --options runtime --timestamp \
          --sign "$APPLE_SIGNING_IDENTITY" "$stage/$bin"
        codesign --verify --strict "$stage/$bin"
      done
      if [[ -n "${NOTARY_PROFILE:-}" || -n "${APPLE_ID:-}" ]]; then
        zipdir="$(mktmp)"; zip="$zipdir/kube-oxide.zip"
        ditto -c -k "$stage" "$zip"
        if [[ -n "${NOTARY_PROFILE:-}" ]]; then
          notary_out="$(xcrun notarytool submit "$zip" --keychain-profile "$NOTARY_PROFILE" --wait)"
        else
          notary_out="$(xcrun notarytool submit "$zip" --apple-id "$APPLE_ID" \
            --team-id "${APPLE_TEAM_ID:?APPLE_TEAM_ID required}" \
            --password "${APPLE_APP_PASSWORD:?APPLE_APP_PASSWORD required}" --wait)"
        fi
        echo "$notary_out"
        if ! grep -q 'status: Accepted' <<<"$notary_out"; then
          echo "ERROR: notarization not Accepted for $target" >&2
          exit 1
        fi
        echo "notarized $target (bare binaries cannot be stapled; Gatekeeper checks online)"
      fi
    fi
    ln -s k9s-oxide "$stage/k9so"; ln -s kubectl-oxide "$stage/ko-ctl"
    ln -s helm-oxide "$stage/h-o"; ln -s krew-oxide "$stage/k-o"
    COPYFILE_DISABLE=1 tar -czf "dist/kube-oxide_${VERSION}_${target}.tar.gz" \
      -C "$stage" k9s-oxide k9so kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o
  else
    echo "skip $target (rustup target add $target)"
  fi
done
# SHA256SUMS covers the SBOM too, not just the tarballs.
(cd dist && { ls *.tar.gz sbom.cdx.json 2>/dev/null | while read -r f; do
    if command -v sha256sum >/dev/null; then sha256sum "$f"; else shasum -a 256 "$f"; fi
  done; } > SHA256SUMS)
ls -la dist

if [ "${1:-}" = "--publish" ]; then
  # Publish FIRST: committing the formula before publish advances HEAD,
  # changing .cargo_vcs_info.json in the .crate and guaranteeing a
  # Homebrew sha mismatch. Formula is synced from the published crate.
  git push origin HEAD
  cargo publish --locked
  # Wait for crates.io to serve the exact published .crate, hash it.
  crate_file="$(mktmp)/kube-oxide-${VERSION}.crate"
  for attempt in $(seq 1 30); do
    if curl -fsSL --proto =https --proto-redir =https "https://crates.io/api/v1/crates/kube-oxide/${VERSION}/download" -o "$crate_file"; then break; fi
    sleep 10
  done
  crate_sha="$(sha256 "$crate_file")"
  python3 - "$FORMULA" "$VERSION" "$crate_sha" <<'PYEOF'
import re, sys
path, version, sha = sys.argv[1:4]
text = open(path).read()
text = re.sub(r'(crates/kube-oxide/)[^/]+(/download)', rf'\g<1>{version}\g<2>', text)
text = re.sub(r'sha256 "[0-9a-f]+"', f'sha256 "{sha}"', text)
open(path, "w").write(text)
PYEOF
  if [ -n "$(git status --porcelain -- "$FORMULA")" ]; then
    git add "$FORMULA" && git commit -m "chore: homebrew ${VERSION}"
    git push origin HEAD
  fi
  gh release create "v${VERSION}" dist/*.tar.gz dist/SHA256SUMS dist/sbom.cdx.json \
    --title "v${VERSION}" \
    --notes "kube-oxide v${VERSION}: k9s, kubectl, Helm, and Krew in Rust. cargo install kube-oxide"
fi
