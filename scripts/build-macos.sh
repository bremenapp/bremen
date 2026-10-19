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
app="target/macos/$profile/Sitta.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp apps/macos/Info.plist "$app/Contents/Info.plist"
rm -rf "$app/Contents/Resources/Fonts"
cp -R apps/macos/Fonts "$app/Contents/Resources/Fonts"
xcrun swiftc -swift-version 6 -O -wmo -num-threads "$(sysctl -n hw.ncpu)" -target "$(uname -m)-apple-macosx14.0" \
  -import-objc-header apps/macos/Bridge.h apps/macos/*.swift \
  -L "target/$profile" -lsitta_desktop -liconv \
  -framework AppKit -framework SwiftUI \
  -Xlinker -dead_strip -o "$app/Contents/MacOS/Sitta"
codesign --force --sign - --timestamp=none "$app"
printf '%s\n' "$PWD/$app"
