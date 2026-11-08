#!/bin/sh
set -eu

# Usage: scripts/package-macos.sh <owner/repository>
#
# Packs the signed release bundle from scripts/build-macos.sh for a GitHub
# Release of that repository into target/macos/assets:
#
#   Bremen.app.tar.gz      the app, for the in-app updater and install.sh
#   Bremen.app.tar.gz.sig  its updater signature, bound to the version
#   latest.json            the manifest the updater reads from the latest release
#   install.sh             scripts/install.sh, which installs that release
#
# Needs npx, OpenSSL 3, and the updater key in TAURI_SIGNING_PRIVATE_KEY and
# TAURI_SIGNING_PRIVATE_KEY_PASSWORD. Its public half is plugins.updater.pubkey
# in apps/shell/tauri.conf.json; the script checks the signature against it so
# a release no installed app can verify never ships. The bundle must carry a
# certificate signature, not an ad hoc one (scripts/sign-macos.sh). Builds are
# Apple silicon only, so the manifest names darwin-aarch64 alone.
cd "$(dirname "$0")/.."
repository=${1:?Usage: scripts/package-macos.sh <owner/repository>}
name=$(python3 -I -c 'import json; print(json.load(open("product.json"))["display_name"])')
version=$(python3 -I -c 'import re; print(re.search(r"^\[workspace\.package\]\n(?:[^\[\n].*\n)*?version = \"([^\"]*)\"", open("Cargo.toml").read(), re.M).group(1))')
app="target/macos/release/$name.app"
assets=target/macos/assets
archive="$assets/$name.app.tar.gz"

[ "$(lipo -archs "$app/Contents/MacOS/DesktopApp")" = arm64 ] ||
  { printf '%s\n' "$app is not an Apple silicon build." >&2; exit 1; }
if codesign -dv "$app" 2>&1 | grep -qx 'Signature=adhoc'; then
  printf '%s\n' "$app is signed ad hoc; set APP_SIGN_IDENTITY to the release certificate." >&2
  exit 1
fi
codesign --verify --deep --strict "$app"
# LibreSSL, macOS's own openssl, cannot verify Ed25519 signatures.
openssl version | grep -q '^OpenSSL 3' ||
  { printf '%s\n' "The signature check needs OpenSSL 3; openssl is $(openssl version)." >&2; exit 1; }

rm -rf "$assets"
mkdir -p "$assets"
# The updater drops the archive's first path component, so the bundle is its
# only top-level entry. AppleDouble files would break the bundle's seal.
COPYFILE_DISABLE=1 tar -czf "$archive" -C "$(dirname "$app")" "$name.app"
unpacked=$(mktemp -d)
trap 'rm -rf "$unpacked"' EXIT
tar -xzf "$archive" -C "$unpacked"
codesign --verify --deep --strict "$unpacked/$name.app"

npx --yes @tauri-apps/cli@2.12.4 signer sign --app-version "$version" "$archive" > /dev/null
python3 -I - "$archive" "$version" "$repository" "$name" <<'PY'
import base64
import hashlib
import json
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

archive, version, repository, name = sys.argv[1:]
pubkey = json.loads(Path("apps/shell/tauri.conf.json").read_text())["plugins"]["updater"]["pubkey"]
if not pubkey:
    sys.exit("apps/shell/tauri.conf.json: plugins.updater.pubkey is empty; add the updater key's public half.")
signature = Path(f"{archive}.sig").read_text().strip()


def lines(text):
    return base64.b64decode(text).decode().splitlines()


def verify(key, message, sig):
    # Ed25519 public keys in SubjectPublicKeyInfo form share this prefix.
    der = bytes.fromhex("302a300506032b6570032100") + key
    with tempfile.TemporaryDirectory() as folder:
        files = {n: Path(folder, n) for n in ("key.der", "message", "sig")}
        for path, data in zip(files.values(), (der, message, sig)):
            path.write_bytes(data)
        result = subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey",
                                 files["key.der"], "-rawin", "-in", files["message"], "-sigfile", files["sig"]],
                                capture_output=True, text=True)
        if result.returncode != 0:
            print(result.stdout + result.stderr, file=sys.stderr)
        return result.returncode == 0


# A minisign key is "Ed", an 8-byte key ID and the key; a signature is "Ed"
# (the file) or "ED" (its BLAKE2b-512 hash), the key ID and the signature,
# then a trusted comment signed together with that signature.
key = base64.b64decode(lines(pubkey)[1])
sig_lines = lines(signature)
sig = base64.b64decode(sig_lines[1])
comment = sig_lines[2].removeprefix("trusted comment: ").encode()
data = Path(archive).read_bytes()
message = hashlib.blake2b(data).digest() if sig[:2] == b"ED" else data
if sig[2:10] != key[2:10] or not verify(key[10:], message, sig[10:]) \
        or not verify(key[10:], sig[10:] + comment, base64.b64decode(sig_lines[3])):
    sys.exit("The updater signature does not match plugins.updater.pubkey in apps/shell/tauri.conf.json.")

manifest = {
    "version": version,
    "notes": f"https://github.com/{repository}/releases/tag/v{version}",
    "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "platforms": {
        "darwin-aarch64": {
            "signature": signature,
            "url": f"https://github.com/{repository}/releases/download/v{version}/{name}.app.tar.gz",
        },
    },
}
Path(archive).with_name("latest.json").write_text(json.dumps(manifest, indent=2) + "\n")
PY
cp scripts/install.sh "$assets/install.sh"
printf '%s\n' "$PWD/$assets"
