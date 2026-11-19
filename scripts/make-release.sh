#!/usr/bin/env bash
# Assembles and signs a release from already-built binaries.
#
#   XP_SIGNING_KEY_FILE=xp-release.key scripts/make-release.sh <version> <bin-root> <out-dir>
#
# <bin-root> contains one directory per CPU architecture:
#     <bin-root>/amd64/{extrapanel,extrapaneld,xp}
#     <bin-root>/arm64/{extrapanel,extrapaneld,xp}      (optional)
#
# Produces in <out-dir> (attach these files to the Forgejo release v<version>):
#     extrapanel-<version>-linux-<arch>.tar.gz
#     SHA256SUMS            checksums of the tarballs
#     SHA256SUMS.sig        Ed25519 signature of SHA256SUMS (what install.sh verifies)
set -euo pipefail

version="${1:?usage: make-release.sh <version> <bin-root> <out-dir>}"
bins="${2:?missing <bin-root>}"
out="${3:?missing <out-dir>}"
key="${XP_SIGNING_KEY_FILE:?set XP_SIGNING_KEY_FILE to the private signing key}"
repo="$(cd "$(dirname "$0")/.." && pwd)"

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || { echo "error: invalid version '$version'" >&2; exit 1; }
[ -f "$key" ] || { echo "error: signing key $key not found" >&2; exit 1; }
mkdir -p "$out"
out="$(cd "$out" && pwd)"

built=0
for arch in amd64 arm64; do
  src="$bins/$arch"
  [ -d "$src" ] || continue
  for f in extrapanel extrapaneld xp; do [ -f "$src/$f" ] || { echo "error: $src/$f missing" >&2; exit 1; }; done

  stage="$(mktemp -d)"
  # mktemp makes it 0700, and the archive keeps that mode for its top directory
  chmod 0755 "$stage"
  install -m 0755 "$src/extrapanel" "$src/extrapaneld" "$src/xp" "$stage/"
  mkdir "$stage/systemd"
  install -m 0644 "$repo"/templates/systemd/*.service "$stage/systemd/"
  echo "$version" > "$stage/VERSION"

  # reproducible archive: fixed owner, order and timestamps
  tar --owner=0 --group=0 --numeric-owner --sort=name --mtime='UTC 1970-01-01' \
      -czf "$out/extrapanel-$version-linux-$arch.tar.gz" -C "$stage" .
  rm -rf "$stage"
  built=$((built + 1))
  echo "built extrapanel-$version-linux-$arch.tar.gz"
done
[ "$built" -gt 0 ] || { echo "error: no architecture directories found in $bins" >&2; exit 1; }

( cd "$out" && sha256sum extrapanel-"$version"-linux-*.tar.gz > SHA256SUMS )
openssl pkeyutl -sign -inkey "$key" -rawin -in "$out/SHA256SUMS" -out "$out/SHA256SUMS.sig"

# Never ship a signature that does not verify with the public half of the key.
pub="$(mktemp)"
openssl pkey -in "$key" -pubout -out "$pub"
openssl pkeyutl -verify -pubin -inkey "$pub" -rawin -in "$out/SHA256SUMS" -sigfile "$out/SHA256SUMS.sig" >/dev/null
rm -f "$pub"
echo "signed SHA256SUMS; release is in $out"
