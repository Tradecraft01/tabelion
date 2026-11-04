#!/usr/bin/env bash
# Sign the `tabelion` command-line binaries with your Developer ID so macOS keeps Keychain
# trust across rebuilds (an unsigned binary is trusted by its exact hash, so every rebuild
# asks again; a signed one is trusted by its identifier and team).
#
#   scripts/sign-cli.sh                 sign tabelion and tabelion-verify in ~/.cargo/bin
#   scripts/sign-cli.sh --install       cargo install both first, then sign them
#   scripts/sign-cli.sh PATH...         sign these binaries
#   scripts/sign-cli.sh --print-identity  print the resolved identity's SHA-1 (empty if none)
#
# Environment (nothing here is committed; set them in your shell profile if the defaults
# don't fit):
#   TABELION_SIGN_IDENTITY   codesigning identity, name or SHA-1. Default: the first
#                            "Developer ID Application" identity in your keychains.
#   TABELION_SIGN_TIMESTAMP  1 (default) asks Apple's timestamp server (needs network);
#                            0 skips it, fine for local dev builds, not for distribution.
#
# Without a usable identity it prints a note and exits 0, so it is safe to chain after
# `cargo install` on any machine. macOS only.
set -euo pipefail

if [[ "$(uname -s)" != Darwin ]]; then
  echo "sign-cli: not macOS; nothing to sign" >&2
  exit 0
fi

# Resolve the identity to a SHA-1 so a partial name is never ambiguous.
resolve_identity() {
  local want="${TABELION_SIGN_IDENTITY:-Developer ID Application}"
  security find-identity -v -p codesigning 2>/dev/null |
    awk -v w="$want" 'index($0, w) && $2 ~ /^[0-9A-F]{40}$/ { print $2; exit }'
}

IDENTITY=$(resolve_identity || true)
if [[ "${1:-}" == --print-identity ]]; then
  echo "$IDENTITY"
  exit 0
fi
if [[ -z "$IDENTITY" ]]; then
  echo "sign-cli: no codesigning identity matching \"${TABELION_SIGN_IDENTITY:-Developer ID Application}\"; binaries stay unsigned" >&2
  exit 0
fi

TS=(--timestamp)
[[ "${TABELION_SIGN_TIMESTAMP:-1}" == 0 ]] && TS=(--timestamp=none)

BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
if [[ "${1:-}" == --install ]]; then
  shift
  cd "$(dirname "$0")/.."
  cargo install --path crates/tabelion-cli
  cargo install --path crates/tabelion-ledger --bin tabelion-verify
fi
if [[ $# -eq 0 ]]; then
  set -- "$BIN/tabelion"
  [[ -x "$BIN/tabelion-verify" ]] && set -- "$@" "$BIN/tabelion-verify"
fi

for f in "$@"; do
  [[ -f "$f" ]] || { echo "sign-cli: $f not found" >&2; exit 1; }
  name=$(basename "$f")
  # A stable identifier: Keychain trust follows identifier + team, not the file's hash.
  case "$name" in
    tabelion) id=org.tabelion.cli ;;
    *) id="org.tabelion.$name" ;;
  esac
  codesign --force --options runtime "${TS[@]}" --identifier "$id" --sign "$IDENTITY" "$f"
  codesign --verify --strict "$f"
  echo "signed $f ($id)"
done
