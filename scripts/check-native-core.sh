#!/bin/sh
set -eu
# Usage: scripts/check-native-core.sh
# Build only the core-owned Native DTOs and a headless contract checker, then
# round-trip real offline host replies and Swift requests. No subscription calls.
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=26.0
cargo build -p app-desktop --locked
scratch=$(mktemp -d "${TMPDIR:-/tmp}/bremen-native-core.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
swiftc -swift-version 6 -default-isolation MainActor -parse-as-library -I apps/macos/Bridge -L target/debug \
  -liconv -framework AppKit -framework Security \
  apps/macos/NativeTypes.swift apps/macos/NativeRequests.swift \
  apps/macos/ThreadTypes.swift apps/macos/JSON.swift apps/macos/Product.swift \
  apps/macos/Bridge/CoreContractCheck.swift -o "$scratch/check"
APP_NATIVE_CONTRACT_CHECK="$scratch/check" cargo test -p app-desktop --locked \
  --lib host::tests::bremen01::native_contract_matches_swift -- --ignored --exact
