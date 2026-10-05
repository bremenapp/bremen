#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Run native checks on macOS.' >&2; exit 1; }
mkdir -p target/macos/tests
xcrun swiftc -swift-version 6 apps/macos/JSON.swift apps/macos/Timeline.swift \
  apps/macos/tests/TimelineTests.swift -o target/macos/tests/timeline
target/macos/tests/timeline
./scripts/build-macos.sh --debug
xcrun swiftc -swift-version 6 -target "$(uname -m)-apple-macosx14.0" \
  -import-objc-header apps/macos/Bridge.h \
  apps/macos/JSON.swift apps/macos/Timeline.swift apps/macos/NativeClient.swift \
  apps/macos/AppModel.swift apps/macos/tests/AppModelTests.swift \
  -L target/debug -lsitta_desktop -liconv -framework AppKit -framework SwiftUI \
  -o target/macos/tests/model
target/macos/tests/model
