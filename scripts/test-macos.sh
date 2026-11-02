#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Run native checks on macOS.' >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=26.0
cargo build -p app-desktop --locked
./scripts/check-native-core.sh
bin="$(swift build --show-bin-path)"
# SwiftPM does not track libapp_desktop.a as a link input; remove checks older
# than it so swift build relinks them. build-macos.sh does the same for the app.
for check in ThreadTests NativeProtocolTests AppModelTests; do
  if [ target/debug/libapp_desktop.a -nt "$bin/$check" ]; then rm -f "$bin/$check"; fi
done
swift build
"$bin/ThreadTests"
./scripts/build-macos.sh --debug
"$bin/AppModelTests"
