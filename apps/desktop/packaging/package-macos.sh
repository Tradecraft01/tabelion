#!/usr/bin/env bash
# Build Tabelion.app and Tabelion-<version>.dmg with the `tabelion` CLI inside the app
# (Contents/MacOS/tabelion: the daemon, and what MCP clients launch).
#
# Signing and notarization run only when credentials are set (SPEC-07 §10; Phase 3):
#   APPLE_SIGNING_IDENTITY="Developer ID Application: … (TEAMID)"
#   APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD   (notarytool)
# Without them the result is unsigned: fine for local testing, and macOS asks again for
# Keychain access after every rebuild (FRICTION-LOG 2026-11-04).
# Auto-update is off in v0.1: there is no updater; new versions are installed by hand or brew.
set -euo pipefail
cd "$(dirname "$0")/../../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

cargo build --release -p tabelion-cli
(cd apps/desktop && cargo tauri build --bundles app)
APP=target/release/bundle/macos/Tabelion.app
cp target/release/tabelion "$APP/Contents/MacOS/tabelion"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  # Inside out: the CLI, then the app (hardened runtime, secure timestamp).
  codesign --force --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$APP/Contents/MacOS/tabelion"
  codesign --force --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$APP"
  codesign --verify --strict --verbose=2 "$APP"
else
  echo "note: APPLE_SIGNING_IDENTITY not set; the app is unsigned" >&2
fi

DMG=target/release/Tabelion-$VERSION.dmg
rm -f "$DMG"
hdiutil create -volname Tabelion -srcfolder "$APP" -ov -format UDZO "$DMG"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" && -n "${APPLE_ID:-}" ]]; then
  codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$DMG"
  xcrun notarytool submit "$DMG" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_PASSWORD" --wait
  xcrun stapler staple "$DMG"
fi
shasum -a 256 "$DMG"
