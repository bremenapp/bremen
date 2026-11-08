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
# bundle/storage IDs and signing identity across future renames. The version
# comes from the root Cargo.toml (scripts/check-version.sh), and
# scripts/sign-macos.sh signs the bundle.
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
name=$(python3 -I -c 'import json; print(json.load(open("product.json"))["display_name"])')
app="target/macos/$profile/$name.app"
./scripts/build-web.sh $web
cargo build -p app-shell $release --locked
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
python3 -I - "$app/Contents/Info.plist" <<'PY'
import json
import plistlib
import re
import sys
from pathlib import Path

product = json.loads(Path("product.json").read_text())
cargo = Path("Cargo.toml").read_text()
version = re.search(r'^\[workspace\.package\]\n(?:[^\[\n].*\n)*?version = "([^"]*)"', cargo, re.M).group(1)
info = plistlib.loads(Path("apps/shell/Info.plist").read_bytes())
info.update(CFBundleName=product["display_name"],
            CFBundleDisplayName=product["display_name"],
            CFBundleIdentifier=product["bundle_id"],
            CFBundleShortVersionString=version,
            CFBundleVersion=version)
Path(sys.argv[1]).write_bytes(plistlib.dumps(info, sort_keys=False))
PY
# The shell embeds the page and its fonts.
cp apps/shell/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
cp "target/$profile/DesktopApp" "$app/Contents/MacOS/DesktopApp"
./scripts/sign-macos.sh "$app"
printf '%s\n' "$PWD/$app"
