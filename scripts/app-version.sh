#!/bin/sh
set -eu

# Usage: scripts/app-version.sh
#
# Prints the app's version, the version of the shell crate (apps/shell).
cd "$(dirname "$0")/.."
cargo metadata --format-version 1 --no-deps --locked |
  python3 -I -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "app-shell"))'
