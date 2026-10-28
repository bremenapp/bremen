#!/bin/sh
# Usage: .claude/design/render.sh
# Renders the actual Swift role branch in ready, running, disabled, pending and answered
# states to target/design/role-questions.png. Uses fixture data; no model calls.
set -eu
export MACOSX_DEPLOYMENT_TARGET=26.0
cd "$(dirname "$0")/../.."
cargo build -p app-desktop --locked
bin=$(swift build --show-bin-path)
if [ target/debug/libapp_desktop.a -nt "$bin/ThreadTests" ]; then rm -f "$bin/ThreadTests"; fi
swift build --product ThreadTests
BREMEN_DESIGN_BOARD="$PWD/target/design" "$bin/ThreadTests"
