#!/usr/bin/env bash
# Tests for the release signing tools and the installer's verification path.
# Runs install.sh with --dry-run, so nothing on the machine is changed.
# Needs: bash, openssl >= 3, GNU tar/coreutils.
#
#   bash tests/installer.sh
set -uo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
cd "$T"

pass=0; fail=0
ok()  { echo "  PASS: $1"; pass=$((pass + 1)); }
bad() { echo "  FAIL: $1"; fail=$((fail + 1)); }
# expect_fail <name> <substring of the error> <command...>
expect_fail() {
  local name="$1" want="$2"; shift 2
  local out rc
  out="$("$@" 2>&1)"; rc=$?
  if [ $rc -ne 0 ] && echo "$out" | grep -q "$want"; then ok "$name"; else bad "$name (rc=$rc) :: $(echo "$out" | tail -3)"; fi
}

echo "== keys and fake binaries =="
bash "$REPO/scripts/gen-signing-key.sh" "$T/rel" >/dev/null && ok "gen-signing-key.sh" || bad "gen-signing-key.sh"
bash "$REPO/scripts/gen-signing-key.sh" "$T/other" >/dev/null
for a in amd64 arm64; do
  mkdir -p "bins/$a"
  for f in extrapanel extrapaneld xp; do echo "fake $f $a" > "bins/$a/$f"; done
done

echo "== make-release.sh =="
XP_SIGNING_KEY_FILE="$T/rel.key" bash "$REPO/scripts/make-release.sh" 0.1.0 bins out >/dev/null && ok "release assembled and self-verified" || bad "make-release.sh"
if [ -f out/SHA256SUMS.sig ] && [ -f out/extrapanel-0.1.0-linux-amd64.tar.gz ] && [ -f out/extrapanel-0.1.0-linux-arm64.tar.gz ]; then ok "expected files present"; else bad "expected files missing"; fi
XP_SIGNING_KEY_FILE="$T/rel.key" bash "$REPO/scripts/make-release.sh" 0.1.0 bins out2 >/dev/null
if cmp -s out/extrapanel-0.1.0-linux-amd64.tar.gz out2/extrapanel-0.1.0-linux-amd64.tar.gz; then ok "archives are reproducible"; else bad "archives differ between runs"; fi

INSTALL="bash $REPO/scripts/install.sh --dry-run --yes --host 203.0.113.10 --pubkey-file $T/rel.pub --local-dir"

echo "== install.sh --dry-run =="
out="$($INSTALL "$T/out" 2>&1)"; rc=$?
if [ $rc -eq 0 ]; then ok "dry-run install succeeds"; else bad "dry-run install rc=$rc"; echo "$out" | tail -15; fi
echo "$out" | grep -q "signature and checksum OK" && ok "signature + checksum verified" || bad "no verification message"
echo "$out" | grep -q "systemctl enable extrapaneld.service extrapanel.service" && ok "units enabled (dry-run)" || bad "no systemctl enable"
echo "$out" | grep -q 'listen = "0.0.0.0:8443"' && ok "default port in config" || bad "config port"
out9="$($INSTALL "$T/out" --port 9443 2>&1)"
echo "$out9" | grep -q '0.0.0.0:9443' && ok "--port honoured" || bad "--port"

echo "== tampering is detected =="
cp -r out tampered_tar; echo "evil" >> tampered_tar/extrapanel-0.1.0-linux-amd64.tar.gz
expect_fail "modified tarball is refused" "CHECKSUM MISMATCH" $INSTALL "$T/tampered_tar"

cp -r out tampered_sums; sed -i 's/^./0/' tampered_sums/SHA256SUMS
expect_fail "modified SHA256SUMS is refused" "SIGNATURE CHECK FAILED" $INSTALL "$T/tampered_sums"

expect_fail "signature from another key is refused" "SIGNATURE CHECK FAILED" \
  bash "$REPO/scripts/install.sh" --dry-run --yes --host 1.2.3.4 --pubkey-file "$T/other.pub" --local-dir "$T/out"

cp -r out nosig; rm nosig/SHA256SUMS.sig
expect_fail "missing signature is refused" "SIGNATURE CHECK FAILED" $INSTALL "$T/nosig"

cp -r out unlisted; grep -v amd64 unlisted/SHA256SUMS > s.tmp; mv s.tmp unlisted/SHA256SUMS
openssl pkeyutl -sign -inkey "$T/rel.key" -rawin -in unlisted/SHA256SUMS -out unlisted/SHA256SUMS.sig
expect_fail "tarball absent from the signed list is refused" "not listed" $INSTALL "$T/unlisted"

echo "== embedded key and input validation =="
expect_fail "a release signed with a test key is refused by the embedded key" "SIGNATURE CHECK FAILED" bash "$REPO/scripts/install.sh" --dry-run --yes --local-dir "$T/out"
expect_fail "bad port" "invalid port" bash "$REPO/scripts/install.sh" --dry-run --port 99999999
expect_fail "bad version" "invalid version" bash "$REPO/scripts/install.sh" --dry-run --version '1.0;rm'
expect_fail "bad host" "invalid host" bash "$REPO/scripts/install.sh" --dry-run --host 'a b;c'
expect_fail "non-https mirror" "https://" bash "$REPO/scripts/install.sh" --dry-run --base-url http://evil.example
expect_fail "unknown option" "unknown option" bash "$REPO/scripts/install.sh" --bogus

echo "== uninstall (dry-run) =="
uout="$(bash "$REPO/scripts/install.sh" uninstall --dry-run --yes --purge 2>&1)"
echo "$uout" | grep -q "ExtraPanel was removed" && ok "uninstall --purge dry-run" || bad "uninstall dry-run"

echo
echo "passed: $pass, failed: $fail"
[ "$fail" -eq 0 ]
