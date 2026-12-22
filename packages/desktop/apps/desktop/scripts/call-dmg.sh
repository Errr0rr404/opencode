#!/usr/bin/env bash
# Builds "OpenCode Call", the app with voice calls, as one DMG for Intel and Apple silicon Macs.
#
#   apps/desktop/scripts/call-dmg.sh <out folder> <version> [step ...]
#
# It installs beside a normal OpenCode: its own name, bundle id, link scheme and data folders
# (OPENCODE_RUNE_OWN_DATA in build-app.sh). It is signed ad hoc, so macOS asks once before opening
# a downloaded copy (docs/voice-call.md).
#
# Steps, all of them by default, in this order:
#   arm64    build the app for Apple silicon
#   x86_64   build the app for Intel
#   join     make one app of the two
#   dmg      put it in a DMG with a link to Applications, and write its SHA-256 beside it
#
# Environment:
#   OPENCODE_CLI_VERSION   the OpenCode server that goes in (npm version of @opencode/cli-*)
#   CALL_DMG_CLEAN=1       delete each chip's build output once its app is made, for a small disk
#   CALL_DMG_LABEL         what the file name says instead of the version, like dev-2026-12-22
#   CARGO_BUILD_JOBS       fewer build jobs for a shared machine
set -euo pipefail

[ $# -ge 2 ] || { sed -n '2,20p' "$0" >&2; exit 2; }
mkdir -p "$1"
OUT=$(cd "$1" && pwd)
VERSION=$2
shift 2
[ $# -gt 0 ] || set -- arm64 x86_64 join dmg

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
VOICE=$ROOT/../voice
# rust-toolchain.toml is found from the current folder.
cd "$ROOT"
NAME="OpenCode Call"
WORK=$OUT/work
APP="$WORK/universal/$NAME.app"
DMG="$OUT/OpenCode-Call-${CALL_DMG_LABEL:-$VERSION}-mac-universal.dmg"
MACH=("Contents/MacOS/$NAME" Contents/MacOS/opencode-voice Contents/Resources/opencode-cli)

# The version is stamped into two tracked files for the build only.
stamped=0
restore() {
  [ "$stamped" = 1 ] || return 0
  cp "$WORK/Cargo.toml.before" "$ROOT/apps/desktop/Cargo.toml"
  cp "$WORK/Cargo.lock.before" "$ROOT/Cargo.lock"
  stamped=0
}
trap restore EXIT
trap 'exit 130' INT TERM HUP

build() {
  local arch=$1 triple=$2
  rustup target list --installed --toolchain "$(cd "$ROOT" && rustc --version | awk '{ print $2 }')" | grep -qx "$triple" || {
    echo "missing Rust target: rustup target add $triple" >&2
    exit 1
  }
  mkdir -p "$WORK/$arch"
  cp "$ROOT/apps/desktop/Cargo.toml" "$WORK/Cargo.toml.before"
  cp "$ROOT/Cargo.lock" "$WORK/Cargo.lock.before"
  stamped=1
  "$ROOT/apps/desktop/scripts/set-crate-version.sh" "$ROOT" "$VERSION"
  # Channel "local" has no updater of its own and no Squirrel bridge: an upstream update would
  # replace this app with one that has no calls.
  env \
    MACOSX_DEPLOYMENT_TARGET=13.0 \
    OPENCODE_RUNE_VERSION="$VERSION" \
    OPENCODE_RUNE_BUILD_CHANNEL=local \
    OPENCODE_RUNE_PACKAGED=1 \
    OPENCODE_RUNE_APP_NAME="$NAME" \
    OPENCODE_RUNE_EXECUTABLE="$NAME" \
    OPENCODE_RUNE_WINDOW_TITLE="$NAME" \
    OPENCODE_RUNE_BUNDLE_ID=local.opencode.call \
    OPENCODE_RUNE_URL_SCHEME=opencode-call \
    OPENCODE_RUNE_OWN_DATA=voice \
    OPENCODE_RUNE_VOICE=1 \
    OPENCODE_RUNE_PROFILE="${OPENCODE_RUNE_PROFILE:-release-quick}" \
    OPENCODE_NO_PGO=1 \
    OPENCODE_RUNE_KEEP_SYMBOLS=1 \
    OPENCODE_RUNE_TARGET="$triple" \
    "$ROOT/apps/desktop/scripts/build-app.sh" "$WORK/$arch"
  restore
  if [ "${CALL_DMG_CLEAN:-0}" = 1 ]; then
    rm -rf "$ROOT/target/$triple" "$VOICE/target/$triple"
  fi
}

join() {
  local arm="$WORK/arm64/$NAME.app" intel="$WORK/x86_64/$NAME.app" file
  rm -rf "$WORK/universal"
  mkdir -p "$WORK/universal"
  /usr/bin/ditto "$arm" "$APP"
  # Everything but the programs has to be the same in both, or one chip would get the other's file.
  diff -rq "$arm" "$intel" | grep -v -e 'Contents/_CodeSignature' -e "/MacOS/$NAME differ" \
    -e '/MacOS/opencode-voice differ' -e '/Resources/opencode-cli differ' >"$WORK/differences.txt" || true
  if [ -s "$WORK/differences.txt" ]; then
    cat "$WORK/differences.txt" >&2
    echo "the two apps differ in more than their programs" >&2
    exit 1
  fi
  for file in "${MACH[@]}"; do
    lipo -create "$arm/$file" "$intel/$file" -output "$APP/$file"
    chmod 0755 "$APP/$file"
    echo "$file: $(lipo -archs "$APP/$file"), $(stat -f %z "$APP/$file") bytes"
  done
  # Symbol names off here and not in build-app.sh, which would also make a dSYM of each chip.
  strip "$APP/Contents/MacOS/$NAME" 2>&1 | grep -v 'will invalidate the code signature' >&2 || true
  codesign --force --sign - "$APP/Contents/MacOS/opencode-voice"
  codesign --force --sign - "$APP"
  codesign --verify --deep --strict "$APP"
}

dmg() {
  rm -rf "$WORK/dmg"
  mkdir -p "$WORK/dmg"
  /usr/bin/ditto "$APP" "$WORK/dmg/$NAME.app"
  ln -s /Applications "$WORK/dmg/Applications"
  # Icon places for the window Finder opens (made by call-dmg-window.py).
  cp "$ROOT/apps/desktop/assets/call-dmg/DS_Store" "$WORK/dmg/.DS_Store"
  hdiutil create -quiet -fs HFS+ -format ULMO -volname "$NAME" -srcfolder "$WORK/dmg" -ov "$DMG"
  hdiutil verify -quiet "$DMG"
  (cd "$OUT" && shasum -a 256 "$(basename "$DMG")" | tee "$(basename "$DMG").sha256")
  rm -rf "$WORK/dmg"
}

for step in "$@"; do
  case "$step" in
    arm64) build arm64 aarch64-apple-darwin ;;
    x86_64) build x86_64 x86_64-apple-darwin ;;
    join) join ;;
    dmg) dmg ;;
    *) echo "unknown step: $step" >&2; exit 2 ;;
  esac
done
