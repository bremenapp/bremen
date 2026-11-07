#!/bin/sh
set -eu

# Usage: scripts/build-macos.sh [--debug] [--tauri]
#
# Builds the Rust library and the Swift app, then assembles and signs
# target/macos/<release|debug>/Bremen.app. Run this script rather than a bare
# swift build after a Rust change, since SwiftPM does not notice a rebuilt
# library. --tauri builds the Tauri shell (apps/shell) with the web page
# (scripts/build-web.sh, which needs Node.js and npm) instead; the screens are
# moving there, and it replaces the Swift app once they all work.
# product.json supplies the display name, repository URL and fixed installation
# IDs. Keep its bundle/storage IDs and signing identity across future renames.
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
shell=swift
for argument in "$@"; do
  case "$argument" in
    --debug) profile=debug ;;
    --tauri) shell=tauri ;;
    *) printf '%s\n' 'Usage: scripts/build-macos.sh [--debug] [--tauri]' >&2; exit 1 ;;
  esac
done
release=--release web=
[ "$profile" = release ] || { release= web=--debug; }
name=$(python3 -I -c 'import json; print(json.load(open("product.json"))["display_name"])')
app="target/macos/$profile/$name.app"
if [ "$shell" = tauri ]; then
  ./scripts/build-web.sh $web
  cargo build -p app-shell $release --locked
  bin="target/$profile"
else
  cargo build -p app-desktop $release --locked
  # Package.swift links target/$profile/libapp_desktop.a for the matching configuration.
  # SwiftPM does not track that library as a link input, so remove an app older
  # than it to make swift build relink without recompiling Swift.
  bin="$(swift build -c "$profile" --show-bin-path)"
  if [ "target/$profile/libapp_desktop.a" -nt "$bin/DesktopApp" ]; then rm -f "$bin/DesktopApp"; fi
  swift build -c "$profile" --product DesktopApp
fi
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
python3 -I - "$app/Contents/Info.plist" "$shell" <<'PY'
import json
import plistlib
import sys
from pathlib import Path

product = json.loads(Path("product.json").read_text())
info = plistlib.loads(Path("apps/macos/Info.plist").read_bytes())
# The Tauri shell embeds its fonts in the page.
if sys.argv[2] == "tauri":
    info.pop("ATSApplicationFontsPath", None)
info.update(CFBundleName=product["display_name"],
            CFBundleDisplayName=product["display_name"],
            CFBundleIdentifier=product["bundle_id"],
            AppRepositoryURL=product["repository_url"],
            AppStorageIdentifier=product["storage_id"],
            UTExportedTypeDeclarations=[{
                "UTTypeIdentifier": product["storage_id"] + ".pane-item",
                "UTTypeDescription": product["display_name"] + " panel item",
                "UTTypeConformsTo": ["public.data"],
            }])
Path(sys.argv[1]).write_bytes(plistlib.dumps(info, sort_keys=False))
PY
# The Tauri shell embeds the page and its fonts; the Swift app reads its fonts here.
[ "$shell" = tauri ] || cp -R apps/macos/Fonts "$app/Contents/Resources/Fonts"
cp apps/macos/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
cp "$bin/DesktopApp" "$app/Contents/MacOS/DesktopApp"
# A stable identity keeps the designated requirement, and the folder access
# macOS ties to it, across rebuilds; an ad hoc signature changes on every build.
identity="${APP_SIGN_IDENTITY:-$(python3 -I -c 'import json; print(json.load(open("product.json"))["signing_identity"])')}"
if ! security find-identity -v -p codesigning | grep -qF "\"$identity\""; then
  printf '%s\n' "No \"$identity\" signing identity; signing ad hoc, so macOS asks for folder access again after each build." >&2
  identity=-
fi
codesign --force --sign "$identity" --timestamp=none "$app"
printf '%s\n' "$PWD/$app"
