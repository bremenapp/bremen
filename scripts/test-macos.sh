#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Run native checks on macOS.' >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=26.0
cargo build -p sitta-desktop --locked
bin="$(swift build ${SITTA_SWIFT_FLAGS-} --show-bin-path)"
# SwiftPM does not track libsitta_desktop.a as a link input; remove checks older
# than it so swift build relinks them. build-macos.sh does the same for the app.
for check in ThreadTests NativeProtocolTests AppModelTests; do
  if [ target/debug/libsitta_desktop.a -nt "$bin/$check" ]; then rm -f "$bin/$check"; fi
done
swift build ${SITTA_SWIFT_FLAGS-}
"$bin/ThreadTests"
SITTA_NATIVE_CONTRACT_CHECK="$bin/NativeProtocolTests" \
  cargo test -p sitta-desktop --locked native_contract_matches_swift -- --ignored --nocapture
./scripts/build-macos.sh --debug
"$bin/AppModelTests"
