#!/usr/bin/env bash
# Install the `tabelion` CLI (and `tabelion-verify`) from this checkout and sign them with your
# Developer ID, so macOS Keychain trust survives every rebuild (FRICTION-LOG 2026-11-05: an
# unsigned `cargo install` asks for Keychain access on every command and every door launch).
#
#   scripts/install-cli.sh            build with the pinned toolchain, install, sign, check
#
# Environment (nothing here is committed):
#   TABELION_SIGN_IDENTITY   codesigning identity, name or SHA-1.
#                            Default: "Developer ID Application" (the first such identity in
#                            your keychains; `security find-identity -v -p codesigning`).
#   TABELION_SIGN_TIMESTAMP  1 (default) asks Apple's timestamp server; 0 skips it (offline).
#   CARGO_HOME               where cargo installs (default ~/.cargo; binaries in $CARGO_HOME/bin).
#
# Without an identity (or off macOS) it installs unsigned and says so. Afterwards it stops a
# running daemon (so the next one starts from the signed binary) and runs `tabelion doctor`,
# which names any client config still pointing at an unsigned binary.
set -euo pipefail
cd "$(dirname "$0")/.."

# rust-toolchain.toml pins the compiler; cargo through rustup picks it up from this folder.
cargo install --locked --path crates/tabelion-cli
cargo install --locked --path crates/tabelion-ledger --bin tabelion-verify

BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
signed=0
if [[ "$(uname -s)" == Darwin ]]; then
  if [[ -n "$(scripts/sign-cli.sh --print-identity)" ]]; then
    scripts/sign-cli.sh "$BIN/tabelion" "$BIN/tabelion-verify"
    signed=1
  else
    echo "install-cli: no identity matching \"${TABELION_SIGN_IDENTITY:-Developer ID Application}\";" \
      "installed UNSIGNED: macOS will ask for Keychain access after every rebuild" >&2
  fi
fi

found=$(command -v tabelion || true)
if [[ -z "$found" ]]; then
  echo "install-cli: $BIN is not on PATH; add it:  echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.zshrc" >&2
elif [[ "$found" != "$BIN/tabelion" ]]; then
  echo "install-cli: note: PATH runs $found, not $BIN/tabelion" >&2
fi

# A daemon started by the previous (unsigned) binary keeps running that binary; stop it.
"$BIN/tabelion" stop >/dev/null 2>&1 || true

if [[ $signed == 1 ]]; then
  echo "Installed and signed $BIN/tabelion (org.tabelion.cli)."
  echo "macOS asks once more for Keychain access: choose Always Allow. Later rebuilds keep it."
fi
"$BIN/tabelion" doctor || true
