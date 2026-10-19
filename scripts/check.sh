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
# Run these alone after the rest. The first three confirm a Git fetch against
# every process of the current user, which an orphan left by a concurrent test
# can make uncertain. The last asserts a real time bound: the Codex host must
# start Python within the handshake's 5-second limit. Tests that only wait for
# a state instead get liveness deadlines long enough for a loaded parallel run.
serial='git_workspace::tests::worktrees_share_a_base_but_keep_branches_and_indexes_separate
conversational_publication::lead_native_delivery_preserves_unchanged_proof_and_records_observed_pr
conversational_publication::lead_native_delivery_does_not_claim_unrelated_processes_are_stopped
codex::runtime::tests::handshake_is_bounded_and_reaps_the_host_on_success_and_failure'
skip=
for name in $serial; do skip="$skip --skip $name"; done
cargo test --workspace --all-targets --locked -- --exact $skip
set -- $serial
[ "$(cargo test --workspace --all-targets --locked -q -- --exact --list "$@" | grep -c ': test$')" = $# ] ||
  { printf '%s\n' 'A serial test name in scripts/check.sh no longer matches a test.' >&2; exit 1; }
cargo test --workspace --all-targets --locked -- --exact --test-threads=1 "$@"
node --test crates/sitta-core/examples/timeline/*.test.mjs

./scripts/test-macos.sh
