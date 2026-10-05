#!/bin/sh
set -eu

cd "$(dirname "$0")/.."

if [ "$(uname -s)" != Darwin ]; then
  printf '%s\n' 'Run the full checks on macOS to include process supervision and provider adapters.' >&2
  exit 1
fi

export MACOSX_DEPLOYMENT_TARGET=14.0

cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
node --test crates/sitta-core/examples/timeline/*.test.mjs

./scripts/test-macos.sh
