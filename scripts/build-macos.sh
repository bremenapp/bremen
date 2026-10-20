#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Build the native app on macOS.' >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=14.0
profile=release
case "${1:-}" in
  --debug) profile=debug; cargo build -p sitta-desktop --locked ;;
  '') cargo build -p sitta-desktop --release --locked ;;
  *) printf '%s\n' 'Usage: scripts/build-macos.sh [--debug]' >&2; exit 1 ;;
esac
# Package.swift links target/$profile/libsitta_desktop.a for the matching configuration.
swift build -c "$profile" --product SittaApp
app="target/macos/$profile/Bremen.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp apps/macos/Info.plist "$app/Contents/Info.plist"
rm -rf "$app/Contents/Resources/Fonts"
cp -R apps/macos/Fonts "$app/Contents/Resources/Fonts"
cp apps/macos/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
cp "$(swift build -c "$profile" --show-bin-path)/SittaApp" "$app/Contents/MacOS/Sitta"
codesign --force --sign - --timestamp=none "$app"
printf '%s\n' "$PWD/$app"
