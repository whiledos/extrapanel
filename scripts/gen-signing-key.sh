#!/usr/bin/env bash
# Creates the Ed25519 key pair used to sign ExtraPanel releases.
#
#   scripts/gen-signing-key.sh [basename]      ->  <basename>.key (private), <basename>.pub (public)
#
# Run it once, on a trusted machine.
#   * Paste the public key into scripts/install.sh (XP_PUBKEY_PEM).
#   * Store the private key ONLY as a secret in the release pipeline
#     (XP_SIGNING_KEY) and in an offline backup. Never commit it.
#   * Losing it means shipping a new installer with a new public key.
set -euo pipefail

out="${1:-xp-release}"
[ ! -e "$out.key" ] || { echo "error: $out.key already exists; refusing to overwrite" >&2; exit 1; }

( umask 077; openssl genpkey -algorithm ed25519 -out "$out.key" )
openssl pkey -in "$out.key" -pubout -out "$out.pub"

echo "Public key (goes into scripts/install.sh as XP_PUBKEY_PEM):"
echo
cat "$out.pub"
echo
echo "Private key written to $out.key (mode 600). Keep it secret."
