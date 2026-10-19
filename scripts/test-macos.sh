#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Run native checks on macOS.' >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=14.0
cargo build -p sitta-desktop --locked
swift build
bin="$(swift build --show-bin-path)"
"$bin/TrunkTests"
"$bin/TimelineTests"
SITTA_NATIVE_CONTRACT_CHECK="$bin/NativeProtocolTests" \
  cargo test -p sitta-desktop --locked native_contract_matches_swift -- --ignored --nocapture
./scripts/build-macos.sh --debug
"$bin/AppModelTests"
