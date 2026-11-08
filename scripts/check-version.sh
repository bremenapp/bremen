#!/bin/sh
set -eu

# Usage: scripts/check-version.sh [--release vX.Y.Z]
#
# The app's version, major.minor.patch, lives once in the root Cargo.toml's
# [workspace.package]. Checks that every workspace member inherits it, that
# Cargo.lock records it for each member, and that apps/shell/Info.plist and
# apps/shell/tauri.conf.json carry no version of their own:
# scripts/build-macos.sh writes it to the bundle's Info.plist, and Tauri reads
# app-shell's. --release, run by the release workflow, also requires the tag
# to name this version and the version to be greater than every other v* tag.
# Prints one line, or file: problem for each failure.

cd "$(dirname "$0")/.."
release=
case "${1-}" in
  '') ;;
  --release) release=${2:?Usage: scripts/check-version.sh [--release vX.Y.Z]} ;;
  *) printf '%s\n' 'Usage: scripts/check-version.sh [--release vX.Y.Z]' >&2; exit 1 ;;
esac
tags=
[ -z "$release" ] || tags=$(git tag --list 'v*')
exec python3 -I - "$release" "$tags" <<'PY'
import json
import plistlib
import re
import sys
from pathlib import Path

release, tags = sys.argv[1], sys.argv[2].split()
problems = []
SEMVER = re.compile(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)")

root = Path("Cargo.toml").read_text()
match = re.search(r'^\[workspace\.package\]\n(?:[^\[\n].*\n)*?version = "([^"]*)"', root, re.M)
version = match.group(1) if match else None
if version is None:
    problems.append('Cargo.toml: [workspace.package] needs version = "major.minor.patch"')
elif not SEMVER.fullmatch(version):
    problems.append(f"Cargo.toml: {version} is not major.minor.patch")

members = re.findall(r'"([^"]+)"', re.search(r"^members = \[([^\]]*)\]", root, re.M).group(1))
names = []
for member in members:
    manifest = Path(member, "Cargo.toml")
    text = manifest.read_text()
    names.append(re.search(r'^name = "([^"]+)"', text, re.M).group(1))
    if not re.search(r"^version\.workspace = true$", text, re.M):
        problems.append(f"{manifest}: use version.workspace = true")

lock = Path("Cargo.lock").read_text()
for name in names:
    locked = re.search(rf'^name = "{re.escape(name)}"\nversion = "([^"]*)"', lock, re.M)
    if version and (locked is None or locked.group(1) != version):
        problems.append(f"Cargo.lock: {name} is not {version}; run cargo update --workspace")

info = plistlib.loads(Path("apps/shell/Info.plist").read_bytes())
for key in ("CFBundleShortVersionString", "CFBundleVersion"):
    if key in info:
        problems.append(f"apps/shell/Info.plist: remove {key}; scripts/build-macos.sh writes it")
if "version" in json.loads(Path("apps/shell/tauri.conf.json").read_text()):
    problems.append("apps/shell/tauri.conf.json: remove version; Tauri reads app-shell's")

if release and version:
    if release != f"v{version}":
        problems.append(f"tag {release} does not name version {version}")
    key = lambda text: tuple(map(int, SEMVER.fullmatch(text).groups()))
    earlier = [t[1:] for t in tags if t != release and SEMVER.fullmatch(t[1:])]
    latest = max(earlier, key=key, default=None)
    if latest and key(version) <= key(latest):
        problems.append(f"version {version} is not greater than the latest tag v{latest}")

for problem in problems:
    print(problem)
print(f"{len(problems)} version problems" if problems else f"version ok: {version}")
sys.exit(1 if problems else 0)
PY
