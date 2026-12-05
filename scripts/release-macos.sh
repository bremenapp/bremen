#!/bin/sh
set -eu

# Usage: scripts/release-macos.sh <tag> <output directory>
#
# Builds the files of one GitHub release of Bremen into the output directory:
# Bremen.app.tar.gz and its updater signature, Bremen.dmg, latest.json (the
# feed release builds check), install.sh and SHA256SUMS. The release workflow
# (.github/workflows/release.yml) runs it for a pushed tag and uploads them.
#
# To release: set the version in apps/shell/Cargo.toml and Cargo.lock (run
# `cargo update -p app-shell --offline`), merge it, then push a
# tag of that version, such as `git tag v0.2.0 && git push origin v0.2.0`.
#
# Needs a signing identity named by APP_SIGN_IDENTITY (default "Bremen Release")
# that codesign can use, and TAURI_SIGNING_PRIVATE_KEY, the updater's private
# key text, whose public key is in apps/shell/tauri.conf.json.
# Keep both keys for every later release: a new signing identity resets every
# user's folder access once, and a new updater key cannot update older builds.
# RELEASE_DOWNLOAD overrides the download address written into latest.json.

cd "$(dirname "$0")/.."
[ $# -eq 2 ] || { printf '%s\n' 'Usage: scripts/release-macos.sh <tag> <output directory>' >&2; exit 1; }
tag=$1 out=$2
version=$(./scripts/app-version.sh)
[ "$tag" = "v$version" ] || { printf '%s\n' "The tag $tag does not match the app version $version in apps/shell/Cargo.toml." >&2; exit 1; }
: "${TAURI_SIGNING_PRIVATE_KEY:?Set TAURI_SIGNING_PRIVATE_KEY to the updater private key.}"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD-}"
export APP_SIGN_IDENTITY="${APP_SIGN_IDENTITY:-Bremen Release}"
# Turns on self-update in the shell (apps/shell/src/update.rs).
export BREMEN_RELEASE=1
download="${RELEASE_DOWNLOAD:-https://github.com/bremenapp/bremen/releases/download/$tag}"

# Not piped, so a failed build stops the release.
built=$(./scripts/build-macos.sh)
app=$(printf '%s\n' "$built" | tail -n 1)
mkdir -p "$out"
rm -f "$out"/Bremen.app.tar.gz "$out"/Bremen.app.tar.gz.sig "$out"/Bremen.dmg "$out"/latest.json "$out"/install.sh "$out"/SHA256SUMS
# The updater drops the archive's first path part, the bundle's own name.
COPYFILE_DISABLE=1 tar -czf "$out/Bremen.app.tar.gz" -C "$(dirname "$app")" "$(basename "$app")"
npx --yes @tauri-apps/cli@2.13.0 signer sign "$out/Bremen.app.tar.gz" >/dev/null

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -cR "$app" "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname Bremen -srcfolder "$stage" -ov -format UDZO "$out/Bremen.dmg"

python3 -I - "$out" "$version" "$download" <<'PY'
import datetime
import json
import sys
from pathlib import Path

out, version, download = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
feed = {
    "version": version,
    "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    # Builds are for Apple silicon only.
    "platforms": {
        "darwin-aarch64": {
            "signature": (out / "Bremen.app.tar.gz.sig").read_text(),
            "url": f"{download}/Bremen.app.tar.gz",
        }
    },
}
(out / "latest.json").write_text(json.dumps(feed, indent=2) + "\n")
PY
cp scripts/install.sh "$out/install.sh"
(cd "$out" && shasum -a 256 Bremen.app.tar.gz Bremen.dmg install.sh > SHA256SUMS)
printf '%s\n' "$out"
