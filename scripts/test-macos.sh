#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Run native checks on macOS.' >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=14.0
mkdir -p target/macos/tests
xcrun swiftc -swift-version 6 apps/macos/JSON.swift apps/macos/NativeTypes.swift apps/macos/NativeRequests.swift apps/macos/Timeline.swift \
  apps/macos/tests/NativeFixtures.swift apps/macos/tests/TimelineTests.swift -o target/macos/tests/timeline
xcrun swiftc -swift-version 6 apps/macos/JSON.swift apps/macos/NativeTypes.swift apps/macos/NativeRequests.swift apps/macos/Timeline.swift \
  apps/macos/Trunk.swift apps/macos/tests/NativeFixtures.swift apps/macos/tests/TrunkTests.swift -o target/macos/tests/trunk
target/macos/tests/trunk
target/macos/tests/timeline
xcrun swiftc -swift-version 6 apps/macos/JSON.swift apps/macos/NativeTypes.swift \
  apps/macos/NativeRequests.swift apps/macos/tests/NativeFixtures.swift \
  apps/macos/tests/NativeProtocolTests.swift -o target/macos/tests/protocol
SITTA_NATIVE_CONTRACT_CHECK="$PWD/target/macos/tests/protocol" \
  cargo test -p sitta-desktop --locked native_contract_matches_swift -- --ignored --nocapture
./scripts/build-macos.sh --debug
xcrun swiftc -swift-version 6 -target "$(uname -m)-apple-macosx14.0" \
  -import-objc-header apps/macos/Bridge.h \
  apps/macos/JSON.swift apps/macos/NativeTypes.swift apps/macos/NativeRequests.swift apps/macos/Timeline.swift apps/macos/Trunk.swift apps/macos/NativeClient.swift \
  apps/macos/AppModel.swift apps/macos/Motion.swift apps/macos/TaskAlerts.swift apps/macos/tests/NativeFixtures.swift apps/macos/tests/AppModelTests.swift \
  -L target/debug -lsitta_desktop -liconv -framework AppKit -framework SwiftUI \
  -o target/macos/tests/model
target/macos/tests/model
