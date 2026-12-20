#!/bin/sh
set -eu

# Usage: scripts/build-macos.sh [--debug]
#
# Builds the web page (scripts/build-web.sh, which needs Node.js and npm) and
# the Tauri shell (apps/shell) that embeds it, then assembles and signs
# target/macos/<release|debug>/Bremen.app. --debug keeps the page readable and
# validates every host reply.
#
# product.json supplies the display name and fixed installation IDs. Keep its
# bundle/storage IDs and signing identity across future renames. Only a
# release (BREMEN_RELEASE) carries product.json's bundle ID; a source build
# adds ".development", so it keeps its own permissions and never stands in for
# the installed release. Both open the same data, one at a time.
#
# macOS ties folder access to the code signature. The app is signed with the
# APP_SIGN_IDENTITY identity (default "Bremen Dev") when the keychain has it,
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
for argument in "$@"; do
  case "$argument" in
    --debug) profile=debug ;;
    *) printf '%s\n' 'Usage: scripts/build-macos.sh [--debug]' >&2; exit 1 ;;
  esac
done
release=--release web=
[ "$profile" = release ] || { release= web=--debug; }
start=$(date +%s)
name=$(python3 -I -c 'import json; print(json.load(open("product.json"))["display_name"])')
app="target/macos/$profile/$name.app"
./scripts/build-web.sh $web
set -- -p app-shell $release --locked
if [ "$profile" = debug ] && [ "${GITHUB_ACTIONS-}" = true ]; then
  set -- "$@" --config .github/.cargo/config.toml
fi
cargo build "$@"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# The shell's Cargo version is the app's version, which the updater compares.
version=$(./scripts/app-version.sh)
python3 -I - "$app/Contents/Info.plist" "$version" <<'PY'
import json
import os
import plistlib
import sys
from pathlib import Path

product = json.loads(Path("product.json").read_text())
version = sys.argv[2]
bundle_id = product["bundle_id"] + ("" if os.environ.get("BREMEN_RELEASE") else ".development")
info = plistlib.loads(Path("apps/shell/Info.plist").read_bytes())
info.update(CFBundleName=product["display_name"],
            CFBundleDisplayName=product["display_name"],
            CFBundleIdentifier=bundle_id,
            CFBundleShortVersionString=version,
            CFBundleVersion=version)
Path(sys.argv[1]).write_bytes(plistlib.dumps(info, sort_keys=False))
PY
# The shell embeds the page and its fonts.
cp apps/shell/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
# Notifications ring these by name from Resources (apps/shell/sounds/make.py).
cp apps/shell/sounds/bremen-turn.wav apps/shell/sounds/bremen-done.wav "$app/Contents/Resources/"
# CARGO_TARGET_DIR or build.target-dir can move Cargo's output out of target/.
built=$(cargo metadata --format-version 1 --no-deps --locked | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
cp "$built/$profile/DesktopApp" "$app/Contents/MacOS/DesktopApp"
# A stable identity keeps the designated requirement, and the folder access
# macOS ties to it, across rebuilds; an ad hoc signature changes on every build.
identity="${APP_SIGN_IDENTITY:-$(python3 -I -c 'import json; print(json.load(open("product.json"))["signing_identity"])')}"
if ! security find-identity -v -p codesigning | grep -qF "\"$identity\""; then
  # A release must keep its identity, or every user's folder access resets.
  [ -z "${BREMEN_RELEASE-}" ] || { printf '%s\n' "No \"$identity\" signing identity for the release." >&2; exit 1; }
  printf '%s\n' "No \"$identity\" signing identity; signing ad hoc, so macOS asks for folder access again after each build." >&2
  identity=-
fi
codesign --force --sign "$identity" --timestamp=none "$app"
if [ "$profile" = debug ] && [ "${GITHUB_ACTIONS-}" = true ]; then
  printf 'Debug bundle: %ss\n' "$(($(date +%s) - start))" >&2
fi
printf '%s\n' "$PWD/$app"
