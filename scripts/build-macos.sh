#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Build the native app on macOS.' >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=26.0
profile=release
case "${1:-}" in
  --debug) profile=debug; cargo build -p sitta-desktop --locked ;;
  '') cargo build -p sitta-desktop --release --locked ;;
  *) printf '%s\n' 'Usage: scripts/build-macos.sh [--debug]' >&2; exit 1 ;;
esac
# Package.swift links target/$profile/libsitta_desktop.a for the matching configuration.
# SwiftPM does not track that library as a link input, so remove an app older
# than it to make swift build relink without recompiling Swift.
bin="$(swift build ${SITTA_SWIFT_FLAGS-} -c "$profile" --show-bin-path)"
if [ "target/$profile/libsitta_desktop.a" -nt "$bin/SittaApp" ]; then rm -f "$bin/SittaApp"; fi
swift build ${SITTA_SWIFT_FLAGS-} -c "$profile" --product SittaApp
app="target/macos/$profile/Bremen.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp apps/macos/Info.plist "$app/Contents/Info.plist"
rm -rf "$app/Contents/Resources/Fonts"
cp -R apps/macos/Fonts "$app/Contents/Resources/Fonts"
cp apps/macos/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
cp "$bin/SittaApp" "$app/Contents/MacOS/Sitta"
# A stable identity keeps the designated requirement, and the folder access
# macOS ties to it, across rebuilds; an ad hoc signature changes on every build.
identity="${BREMEN_SIGN_IDENTITY:-Bremen Dev}"
if ! security find-identity -v -p codesigning | grep -qF "\"$identity\""; then
  printf '%s\n' "No \"$identity\" signing identity; signing ad hoc, so macOS asks for folder access again after each build." >&2
  identity=-
fi
codesign --force --sign "$identity" --timestamp=none "$app"
printf '%s\n' "$PWD/$app"
