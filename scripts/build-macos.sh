#!/bin/sh
set -eu

# Usage: scripts/build-macos.sh [--debug]
#
# Builds the Rust library and the Swift app, then assembles and signs
# target/macos/<release|debug>/Bremen.app. Run this script rather than a bare
# swift build after a Rust change, since SwiftPM does not notice a rebuilt
# library.
#
# macOS ties folder access to the code signature. The app is signed with the
# BREMEN_SIGN_IDENTITY identity (default "Bremen Dev") when the keychain has it,
# so access granted once survives rebuilds; otherwise it is signed ad hoc and
# macOS asks again after each build. To create the local identity once, keeping
# the key out of the repository:
#
#   openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 3650 -subj "/CN=Bremen Dev" -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=critical,codeSigning"
#   openssl pkcs12 -export -legacy -inkey key.pem -in cert.pem -name "Bremen Dev" -passout pass:bremen -out bremen-dev.p12
#   security import bremen-dev.p12 -k ~/Library/Keychains/login.keychain-db -P bremen -T /usr/bin/codesign
#   security set-key-partition-list -S apple-tool:,apple:,codesign: -s -l "Bremen Dev" ~/Library/Keychains/login.keychain-db
#   security add-trusted-cert -r trustRoot -p codeSign -k ~/Library/Keychains/login.keychain-db cert.pem
#   rm key.pem bremen-dev.p12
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
bin="$(swift build -c "$profile" --show-bin-path)"
if [ "target/$profile/libsitta_desktop.a" -nt "$bin/SittaApp" ]; then rm -f "$bin/SittaApp"; fi
swift build -c "$profile" --product SittaApp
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
