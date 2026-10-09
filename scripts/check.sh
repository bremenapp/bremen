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
# Detached-writer fixtures deliberately leave unclassified processes alive.
# Run them separately so another test cannot mistake those for its own writers.
cargo test --workspace --all-targets --locked -- --test-threads=1
node --test crates/sitta-core/examples/timeline/*.test.mjs

./scripts/test-macos.sh
