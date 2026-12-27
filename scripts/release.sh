#!/usr/bin/env bash
# Build release tarballs for linux/macOS (amd64/arm64) where toolchains allow.
#   ./scripts/release.sh            # tarballs + SBOM + SHA256SUMS in dist/
#   ./scripts/release.sh --publish  # + cargo publish + GitHub release (laptop)
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION="${VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
FORMULA="packaging/homebrew/kube-oxide.rb"

TMPDIRS=()
cleanup() { if [ "${#TMPDIRS[@]}" -gt 0 ]; then rm -rf "${TMPDIRS[@]}"; fi; }
trap cleanup EXIT
# mktmp runs in a command substitution, so it cannot append to
# TMPDIRS itself; callers register the dir via track_tmp.
mktmp() { mktemp -d; }
track_tmp() { TMPDIRS+=("$1"); }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
# Release notes come from CHANGELOG.md: the "## [VERSION]" section
# is the GitHub release body, so a version bump without a changelog
# entry cannot ship. Prints the section body to stdout.
changelog_section() {
  python3 - "$VERSION" <<'PYEOF'
import re, sys
version = sys.argv[1]
text = open("CHANGELOG.md").read()
match = re.search(
    rf"^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|\Z)",
    text, re.M | re.S)
if not match or not match.group(1).strip():
    sys.exit(f"ERROR: CHANGELOG.md has no section for {version}; "
             "add one before releasing")
print(f"kube-oxide v{version}: k9s, kubectl, Helm, and Krew in Rust. "
      "cargo install kube-oxide\n")
print(match.group(1).strip())
PYEOF
}

PUBLISH=0; ALLOW_UNSIGNED=0; FIPS=0
for arg in "$@"; do
  case "$arg" in
    --publish) PUBLISH=1 ;;
    --allow-unsigned) ALLOW_UNSIGNED=1 ;;
    --fips) FIPS=1 ;;
    --help|-h) echo "usage: release.sh [--publish] [--allow-unsigned] [--fips]"; exit 0 ;;
    *) echo "ERROR: unknown flag: $arg" >&2; exit 2 ;;
  esac
done
if [ "$PUBLISH" = 1 ]; then
  # Never publish from a dirty tree (ALLOW_DIRTY=1 overrides, deliberately).
  if [ -z "${ALLOW_DIRTY:-}" ] && [ -n "$(git status --porcelain)" ]; then
    echo "ERROR: working tree is dirty; commit/stash before --publish" >&2
    exit 1
  fi
elif ! grep -q "crates/kube-oxide/${VERSION}/download" "$FORMULA"; then
  echo "WARNING: $FORMULA is not at ${VERSION} (--publish syncs it)" >&2
fi

# Fail before the long builds if this version has no changelog
# entry; the same text becomes dist/RELEASE_NOTES.md below.
NOTES_TMP="$(mktmp)"; track_tmp "$NOTES_TMP"
changelog_section > "$NOTES_TMP/RELEASE_NOTES.md"

bash scripts/pre-release.sh
rm -rf dist
mkdir -p dist
cp "$NOTES_TMP/RELEASE_NOTES.md" dist/RELEASE_NOTES.md
python3 scripts/sbom.py > dist/sbom.cdx.json
if [ "$FIPS" = 1 ]; then
  python3 scripts/sbom.py --fips > dist/sbom-fips.cdx.json
fi
TARGETS=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
         x86_64-apple-darwin aarch64-apple-darwin)
active=0
for target in "${TARGETS[@]}"; do
  rustup target list --installed | grep -qx "$target" && active=$((active+1))
done
[ "$active" -gt 0 ] || active=1
JOBS=$(( $(nproc) / active )); [ "$JOBS" -lt 1 ] && JOBS=1

# Release builds run concurrently: cargo serializes on its
# target-dir lock, so each target gets its own --target-dir and a
# jobs cap sized to the machine instead of 4 x nproc oversubscription.
build_pids=()
for target in "${TARGETS[@]}"; do
  if rustup target list --installed | grep -qx "$target"; then
    echo "== build $target"
    (
      if [[ "$target" == *-unknown-linux-gnu ]]; then
        if ! command -v zig >/dev/null 2>&1 || ! command -v cargo-zigbuild >/dev/null 2>&1; then
          echo "ERROR: Linux release builds require zig and cargo-zigbuild." >&2
          echo "Install with: brew install zig && cargo install cargo-zigbuild --locked" >&2
          exit 1
        fi
        if [ "$FIPS" = 1 ]; then
          cargo zigbuild --release --locked -j "$JOBS" --no-default-features --features fips --target "$target" --target-dir "target/release-$target"
        else
          cargo zigbuild --release --locked -j "$JOBS" --target "$target" --target-dir "target/release-$target"
        fi
      else
        if [ "$FIPS" = 1 ]; then
          cargo build --release --locked -j "$JOBS" --no-default-features --features fips --target "$target" --target-dir "target/release-$target"
        else
          cargo build --release --locked -j "$JOBS" --target "$target" --target-dir "target/release-$target"
        fi
      fi
    ) &
    build_pids+=($!)
  else
    echo "skip $target (rustup target add $target)"
  fi
done
rc=0
for pid in "${build_pids[@]}"; do wait "$pid" || rc=1; done
if [ "$rc" != 0 ]; then
  echo "ERROR: release build failed for one or more targets" >&2
  exit 1
fi

for target in "${TARGETS[@]}"; do
  if rustup target list --installed | grep -qx "$target"; then
    TDIR="target/release-$target"
    echo "== stage $target"
    stage="$(mktmp)"; track_tmp "$stage"
    cp "$TDIR/$target/release/kube-oxide" "$stage/"
    # FIPS macOS builds ship the AWS-LC FIPS module dylib next to
    # the binary so @executable_path resolves without DYLD_LIBRARY_PATH
    if [ "$FIPS" = 1 ] && [[ "$target" == *apple-darwin* ]]; then
      find "$TDIR/$target/release/build/aws-lc-fips-sys" -name 'libaws_lc_fips*.dylib' -type f 2>/dev/null |
        while IFS= read -r dylib; do cp -f "$dylib" "$stage/"; done || true
      # Fail loudly (#141): a FIPS macOS tarball without the
      # dylib cannot start.
      if ! compgen -G "$stage/libaws_lc_fips*.dylib" >/dev/null; then
        echo "ERROR: FIPS dylib not found under $TDIR/$target/release/build/aws-lc-fips-sys" >&2
        exit 1
      fi
    fi
    # Signed macOS: set APPLE_SIGNING_IDENTITY (Developer ID Application: ...)
    # and optionally APPLE_ID + APPLE_TEAM_ID + APPLE_APP_PASSWORD (or
    # NOTARY_PROFILE keychain profile) for notarization.
    if [[ "$target" == *apple-darwin* && -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
      # Fail closed on publish (#101): unsigned macOS artifacts
      # trip Gatekeeper; --allow-unsigned is the explicit opt-out.
      if [ "$PUBLISH" = 1 ] && [ "$ALLOW_UNSIGNED" != 1 ]; then
        echo "ERROR: $target would publish UNSIGNED; set APPLE_SIGNING_IDENTITY or pass --allow-unsigned" >&2
        exit 1
      fi
      echo "WARNING: $target binary is UNSIGNED (set APPLE_SIGNING_IDENTITY)" >&2
    fi
    if [[ "$target" == *apple-darwin* && -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
      codesign --force --options runtime --timestamp \
        --sign "$APPLE_SIGNING_IDENTITY" "$stage/kube-oxide"
      codesign --verify --strict "$stage/kube-oxide"
      if [[ -n "${NOTARY_PROFILE:-}" || -n "${APPLE_ID:-}" ]]; then
        zipdir="$(mktmp)"; track_tmp "$zipdir"; zip="$zipdir/kube-oxide.zip"
        ditto -c -k "$stage" "$zip"
        if [[ -n "${NOTARY_PROFILE:-}" ]]; then
          notary_out="$(xcrun notarytool submit "$zip" --keychain-profile "$NOTARY_PROFILE" --wait --output-format json)"
        else
          notary_out="$(xcrun notarytool submit "$zip" --apple-id "$APPLE_ID" \
            --team-id "${APPLE_TEAM_ID:?APPLE_TEAM_ID required}" \
            --password "${APPLE_APP_PASSWORD:?APPLE_APP_PASSWORD required}" --wait --output-format json)"
        fi
        echo "$notary_out"
        if ! python3 -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("status")=="Accepted" else 1)' <<<"$notary_out"; then
          echo "ERROR: notarization not Accepted for $target" >&2
          exit 1
        fi
        echo "notarized $target (bare binaries cannot be stapled; Gatekeeper checks online)"
      fi
    fi
    # One multicall binary (#86); the eight tool names are symlinks.
    for name in k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o; do
      ln -s kube-oxide "$stage/$name"
    done
    if [ "$FIPS" = 1 ]; then
      TAR_NAME="kube-oxide-fips_${VERSION}_${target}.tar.gz"
    else
      TAR_NAME="kube-oxide_${VERSION}_${target}.tar.gz"
    fi
    # Archive the full stage contents (#141): the explicit
    # name list dropped the macOS FIPS dylib copied above.
    stage_files=(kube-oxide k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o)
    for dylib in "$stage"/libaws_lc_fips*.dylib; do
      [ -e "$dylib" ] && stage_files+=("$(basename "$dylib")")
    done
    COPYFILE_DISABLE=1 tar -czf "dist/$TAR_NAME" \
      -C "$stage" "${stage_files[@]}"
  else
    :
  fi
done
# SHA256SUMS covers the SBOM too, not just the tarballs.
if ! compgen -G 'dist/*.tar.gz' >/dev/null; then
  echo "ERROR: no release tarballs built (no installed targets?)" >&2
  exit 1
fi
(cd dist && {
  files="*.tar.gz sbom.cdx.json"
  if [ "$FIPS" = 1 ]; then
    files="$files sbom-fips.cdx.json"
  fi
  ls $files | while read -r f; do
    if command -v sha256sum >/dev/null; then sha256sum "$f"; else shasum -a 256 "$f"; fi
  done
} > SHA256SUMS)
# Provenance (#39): keyless cosign bundle over SHA256SUMS when
# cosign is present. GitHub build-provenance attestations can
# only be minted by a CI workflow (gh has no `attestation
# create`), and this repo runs no GitHub Actions, so none are
# produced here. REQUIRE_ATTESTATION=1 fails the release when
# the cosign bundle cannot be produced.
if command -v cosign >/dev/null 2>&1; then
  cosign sign-blob --yes \
    --bundle dist/SHA256SUMS.cosign.bundle dist/SHA256SUMS
elif [ "${REQUIRE_ATTESTATION:-}" = 1 ]; then
  echo "ERROR: REQUIRE_ATTESTATION=1 but cosign not found; no provenance bundle" >&2
  exit 1
else
  echo "WARNING: cosign not found; SHA256SUMS will ship without a cosign bundle" >&2
fi
ls -la dist

if [ "$PUBLISH" = 1 ]; then
  # Publish FIRST: committing the formula before publish advances HEAD,
  # changing .cargo_vcs_info.json in the .crate and guaranteeing a
  # Homebrew sha mismatch. Formula is synced from the published crate.
  git push origin HEAD
  cargo publish --locked
  # Wait for crates.io to serve the exact published .crate, hash it.
  crate_dir="$(mktmp)"; track_tmp "$crate_dir"
  crate_file="$crate_dir/kube-oxide-${VERSION}.crate"
  downloaded=0
  for attempt in $(seq 1 30); do
    if curl -fsSL --proto =https --proto-redir =https "https://crates.io/api/v1/crates/kube-oxide/${VERSION}/download" -o "$crate_file"; then
      downloaded=1; break
    fi
    sleep 10
  done
  if [ "$downloaded" != 1 ]; then
    echo "ERROR: published crate not downloadable after 30 attempts; formula not synced" >&2
    exit 1
  fi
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
  release_assets=(dist/*.tar.gz dist/SHA256SUMS dist/sbom.cdx.json)
  if [ -f dist/sbom-fips.cdx.json ]; then
    release_assets+=(dist/sbom-fips.cdx.json)
  fi
  if [ -f dist/SHA256SUMS.cosign.bundle ]; then
    release_assets+=(dist/SHA256SUMS.cosign.bundle)
  fi
  gh release create "v${VERSION}" "${release_assets[@]}" \
    --title "v${VERSION}" \
    --notes-file dist/RELEASE_NOTES.md
fi
