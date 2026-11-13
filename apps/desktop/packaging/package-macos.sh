#!/usr/bin/env bash
# Build Tabelion.app and Tabelion-<version>.dmg with the `tabelion` CLI inside the app
# (Contents/MacOS/tabelion: the daemon, and what MCP clients launch).
#
# With a Developer ID identity in your keychain it signs inside out (the CLI, then the app;
# hardened runtime, secure timestamp), notarizes the app and the .dmg with notarytool,
# staples both and checks them with spctl. Environment (no values are committed):
#   TABELION_SIGN_IDENTITY   codesigning identity, name or SHA-1. Default: the first
#                            "Developer ID Application" identity (scripts/sign-cli.sh).
#   TABELION_NOTARY_PROFILE  notarytool keychain profile. Default: tabelion-notary. Create it
#                            once with `xcrun notarytool store-credentials tabelion-notary`.
#   TABELION_NOTARIZE        1 (default) or 0 for a signed local build without notarization.
# Without an identity the result is unsigned: fine for local testing, but macOS asks again
# for Keychain access after every rebuild (FRICTION-LOG 2026-11-04).
# Auto-update is off in v0.1: there is no updater; new versions are installed by hand or brew.
set -euo pipefail
cd "$(dirname "$0")/../../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=target/release/bundle/macos/Tabelion.app
DMG=target/release/Tabelion-$VERSION.dmg
PROFILE="${TABELION_NOTARY_PROFILE:-tabelion-notary}"
NOTARIZE="${TABELION_NOTARIZE:-1}"
IDENTITY=$(scripts/sign-cli.sh --print-identity)

if [[ -n "$IDENTITY" && "$NOTARIZE" != 0 ]] &&
  ! xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null 2>&1; then
  echo "error: notarytool profile \"$PROFILE\" not usable; store it with" >&2
  echo "  xcrun notarytool store-credentials $PROFILE   (or set TABELION_NOTARIZE=0)" >&2
  exit 1
fi

notarize() { # path to submit (.zip or .dmg)
  local out
  out=$(xcrun notarytool submit "$1" --keychain-profile "$PROFILE" --wait 2>&1) || true
  echo "$out"
  if ! grep -q 'status: Accepted' <<<"$out"; then
    local id
    id=$(awk '/^  id: /{print $2; exit}' <<<"$out")
    [[ -n "$id" ]] && xcrun notarytool log "$id" --keychain-profile "$PROFILE" >&2 || true
    echo "error: notarization of $1 was not accepted" >&2
    exit 1
  fi
}

cargo build --release -p tabelion-cli
# Tauri signs the app binary itself when APPLE_SIGNING_IDENTITY is set (hardenedRuntime is on
# in tauri.conf.json). Its own notarization stays off: no APPLE_ID/APPLE_API_* reach it.
(
  cd apps/desktop
  unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH
  if [[ -n "$IDENTITY" ]]; then
    APPLE_SIGNING_IDENTITY="$IDENTITY" cargo tauri build --bundles app
  else
    cargo tauri build --bundles app
  fi
)
cp target/release/tabelion "$APP/Contents/MacOS/tabelion"

if [[ -n "$IDENTITY" ]]; then
  # Inside out: the CLI (same identifier as a cargo-installed one, so Keychain trust is
  # shared), then the app bundle over it.
  TABELION_SIGN_IDENTITY="$IDENTITY" TABELION_SIGN_TIMESTAMP=1 \
    scripts/sign-cli.sh "$APP/Contents/MacOS/tabelion"
  codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP"
  codesign --verify --deep --strict --verbose=2 "$APP"
  if [[ "$NOTARIZE" != 0 ]]; then
    ZIP=target/release/Tabelion-$VERSION-notarize.zip
    rm -f "$ZIP"
    ditto -c -k --keepParent "$APP" "$ZIP"
    notarize "$ZIP"
    rm -f "$ZIP"
    xcrun stapler staple "$APP"
    xcrun stapler validate "$APP"
    spctl --assess --type execute --verbose=2 "$APP"
  fi
else
  echo "note: no Developer ID identity found; the app is unsigned" >&2
fi

rm -f "$DMG"
# The window shows the app beside an Applications shortcut: drag one onto the other.
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname Tabelion -srcfolder "$STAGE" -ov -format UDZO "$DMG"

if [[ -n "$IDENTITY" ]]; then
  codesign --force --timestamp --sign "$IDENTITY" "$DMG"
  if [[ "$NOTARIZE" != 0 ]]; then
    notarize "$DMG"
    xcrun stapler staple "$DMG"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$DMG"
  fi
fi
shasum -a 256 "$DMG"
