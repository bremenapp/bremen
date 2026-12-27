#!/bin/sh
set -eu

# Usage: scripts/check.sh [--all | --portable]
#
# CI checks a PR against CHECK_BASE (the exact base commit). On main and
# PRs changing the store or shared fixtures it runs --all. Ubuntu checks the web page
# and runs --portable for docs, CLI versions, test selection and task records.
# CLI-only changes run capture consumers and offline CLI tests on macOS.
# Without arguments, checks only what changed from origin/main (commits, staged,
# unstaged and untracked files): Rust edits run fmt, Clippy (also on the app
# build of the core and host, without test-support) and the tests of the
# changed modules plus changed integration test files. An unmatched core
# module runs --all so tests in other modules and crates still cover it.
# Desktop edits run the Native
# contract and the affected test groups (all for shared or unknown files); Tauri shell edits run the
# Rust lints; web page edits type-check and test the page, and edits to its
# Native contract also run the contract check. --all runs every check and also
# builds the debug app bundle.
#
# A full CI run sets CHECK_PART to core (app-core tests and offline CLIs) or
# app (workspace lints, all other native tests, the contract and app build).
# Local --all and scoped fallbacks run both sets in one checkout.
# Each test runs in its own process. Every checkout runs its checks at once;
# none waits for another, and the tests do not depend on an idle Mac.
# Ordinary Rust tests use fixture CLIs. --all also runs scripts/check-cli.sh
# with the locked Codex and Claude CLIs. The dedicated core job can run
# these offline tests alongside the ordinary tests in a separate process.
# That script needs Node.js and npm; it records versions and uses only isolated
# homes and loopback APIs. Run it directly when editing provider boundaries.
#
# On its first Cargo check a linked worktree can reuse the main checkout's
# debug build through an APFS clone. Page and documentation checks skip it.
#
# Local checks share passes across clean worktrees with the same tree and
# toolchain. A scoped pass also requires the same base tree and cannot satisfy
# --all. CHECK_AGAIN=1 forces a run. CI always runs its own checks.
#
# scripts/ci-times.py reads the wait and run times of each GitHub job.
# Each step prints one line; a failed step prints its log tail locally and its
# full log in GitHub Actions. Full logs are in target/check/, one file per
# step. Tests that use a real subscription are ignored by default; their
# annotations name the environment they need.

cd "$(dirname "$0")/.."

portable_checks() {
  ./scripts/check-docs.sh &&
    python3 crates/app-core/tests/cli_contracts/capture.py --check-versions &&
    python3 scripts/test-checks.py &&
    python3 scripts/analyze-task.py --self-test
}

all= base=
case "${1-}" in
  '') base=${CHECK_BASE:-$(git merge-base HEAD origin/main 2> /dev/null || git merge-base HEAD main)} ;;
  --all) all=1 ;;
  --portable) portable_checks; exit ;;
  *) printf '%s\n' 'Usage: scripts/check.sh [--all | --portable]' >&2; exit 1 ;;
esac

changed=
if [ -z "$all" ]; then
  tracked=$(git diff --name-only --no-renames "$base" --)
  untracked=$(git ls-files --others --exclude-standard)
  changed=$(printf '%s\n' "$tracked" "$untracked" | sort -u)
fi
# The Ubuntu job checked the same tree with the pinned toolchain.
quick=
if [ "${GITHUB_ACTIONS-}" = true ] && [ "${QUICK_CHECKS-}" = success ]; then quick=1; fi
. ./scripts/check-scope.sh
# Only PRs with no native work can use Linux after the Ubuntu source checks.
if [ "$(uname -s)" != Darwin ] && { [ -z "$quick" ] || [ "$suite" != portable ]; }; then
  printf '%s\n' 'Run the checks on macOS to include process supervision and provider adapters.' >&2
  exit 1
fi

# The tree fixes every file, lock files included. Outside it, these tools
# change results: the OS and Xcode build and sign the app, Node.js the page and
# the locked CLIs, both Pythons the scripts and fixtures, rustc the Rust checks.
pass_key() {
  [ -z "$(git status --porcelain)" ] || return 0
  printf '%s %s\n' "$(git rev-parse 'HEAD^{tree}')" "$(
    {
      sw_vers -buildVersion; xcrun clang --version 2>&1; node --version
      python3 --version; /usr/bin/python3 --version; rustc -V
    } | shasum | cut -c1-16
  )"
}
passes="$(git rev-parse --git-common-dir)/app-check-passed"
key= scope=all
if [ -n "$base" ]; then
  scope=$(git rev-parse --verify "$base^{tree}")
fi
if [ "${GITHUB_ACTIONS-}" != true ]; then
  key=$(pass_key)
  if [ -n "$key" ] && [ -z "${CHECK_AGAIN-}" ] &&
      grep -qxF -e "$key all" -e "$key $scope" "$passes" 2> /dev/null; then
    printf '%s\n' "already passed: $key ($scope)"
    exit 0
  fi
fi
record_pass() {
  if [ -n "$key" ] && [ "$(pass_key)" = "$key" ]; then
    { tail -n 99 "$passes" 2> /dev/null || :; printf '%s %s\n' "$key" "$scope"; } > "$passes.$$"
    mv "$passes.$$" "$passes"
  fi
}

# Web checks may already have created target/. Only seed the missing Cargo
# directory, leaving the worktree's logs, page and test timings alone.
if [ -n "$all$rust$contract$style$cli" ] && [ ! -e target/debug ] && [ -z "${CARGO_TARGET_DIR-}" ]; then
  main=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
  if [ "$main" != "$(pwd -P)" ] && [ -d "$main/target/debug" ]; then
    mkdir -p target
    cp -c -R "$main/target/debug" target/debug 2> /dev/null || rm -rf target/debug
  fi
fi

export MACOSX_DEPLOYMENT_TARGET=26.0
logs=target/check
rm -rf "$logs"
mkdir -p "$logs"
n=0
step() {
  name=$1; shift
  n=$((n + 1))
  log="$logs/$n-$name.log"
  start=$(date +%s)
  if "$@" > "$log" 2>&1; then
    printf 'ok   %4ss  %s\n' $(($(date +%s) - start)) "$name"
    if [ "${GITHUB_ACTIONS-}" = true ] && [ "$name" = rust-tests ]; then
      # Keep build and discovery times alongside the final test summary.
      grep -E '^(Test (build|discovery)|Debug bundle): [0-9]+([.][0-9]+)?s$' "$log" || :
      tail -n 1 "$log"
    fi
  else
    if [ "$?" -eq 78 ] && [ "$name" = rust-tests ] && [ -z "$all" ]; then
      # run-tests.py reports EX_CONFIG when a module has no runnable group.
      tail -n 1 "$log"
      echo 'Running all checks for the affected code.'
      unset BREMEN_CHECK_SCOPE
      exec "$0" --all
    fi
    printf 'FAIL %4ss  %s  (%s)\n' $(($(date +%s) - start)) "$name" "$log"
    if [ "${GITHUB_ACTIONS-}" = true ]; then
      cat "$log"
    else
      tail -n 60 "$log"
    fi
    exit 1
  fi
}

if [ -n "$fallback" ]; then
  printf '%s\n' "Running all checks for $fallback."
  exec "$0" --all
fi

part=
if [ -n "$all" ]; then
  if [ -n "$quick" ]; then part=${CHECK_PART-}; fi
  case "$part" in
    core) export BREMEN_WORKSPACE_TESTS=core ;;
    app) export BREMEN_WORKSPACE_TESTS=app ;;
    '') if [ -n "$quick" ]; then export BREMEN_WORKSPACE_TESTS=native; else export BREMEN_WORKSPACE_TESTS=all; fi ;;
    *) echo "Unknown CI part: $part" >&2; exit 1 ;;
  esac
  if [ "$part" != core ]; then rust=1 app_lint=1 web=1 contract=1; fi
fi
if [ -z "$quick" ]; then
  step portable portable_checks
  if [ -n "$style" ]; then rust=1; fi
fi
if [ "$suite" = cli ]; then
  step cli-prepare ./scripts/check-cli.sh --prepare
  groups=codex::cli_text::,claude::cli_text::,providers::compatibility::,providers::properties::
  groups="$groups,codex::tests::captured_accounts_are_classified_by_their_fields"
  groups="$groups,claude::tests::captured_accounts_are_classified_by_their_fields"
  step rust-tests ./scripts/run-tests.py "app-core/app_core=$groups" app-core/cli_compatibility
  step cli-compatibility ./scripts/check-cli.sh --tests
  record_pass
  exit 0
fi
if [ -z "$all$rust$contract$web" ]; then
  printf '%s\n' 'No code changed from the base commit. Run with --all for every check.'
  record_pass
  exit 0
fi

# Deleted integration test files no longer define Cargo targets.
test_targets=
for name in $(printf '%s\n' $core_tests | sort -u); do
  [ -f "crates/app-core/tests/$name.rs" ] || continue
  test_targets="$test_targets $name"
done

# The web tests and CLI fixtures have separate npm installs. Start both
# alongside Cargo and join before the contract and app builds.
workers=
start_step() {
  step "$@" &
  workers="$workers $!"
  n=$((n + 1))
}
trap 'wait || :' EXIT
# Native contract and app builds still bundle the page on macOS.
if [ -n "$web" ] && { [ -z "$quick" ] || [ "${WEB_CHECKS-}" != linux ]; }; then
  start_step web ./scripts/build-web.sh --check
fi
if [ "$part" = core ]; then
  # Both pools request the same Cargo build. Only this one sees the locked CLIs.
  start_step cli-compatibility ./scripts/check-cli.sh
elif [ -n "$all" ] && [ -z "$part" ]; then
  start_step cli-prepare ./scripts/check-cli.sh --prepare
fi
if [ -n "$rust" ]; then
  if [ -z "$quick" ]; then
    step fmt cargo fmt --all --check
    step rust-style cargo run -p rust-style --locked --quiet
  fi
  # Standalone integration tests cannot change the app or other test binaries.
  if [ -n "$test_only" ] && [ -n "$test_targets" ] && [ -z "$all" ]; then
    set -- -p app-core
    for name in $test_targets; do set -- "$@" --test "$name"; done
    step clippy cargo clippy "$@" --locked -- -D warnings
  else
    # Ubuntu has already linted and tested the standalone checker.
    step clippy cargo clippy --workspace ${quick:+--exclude rust-style} --all-targets --locked -- -D warnings
  fi
  # Test builds turn on app-core's test-support; lint the app build without it.
  if [ -n "$app_lint" ]; then
    step clippy-app cargo clippy -p app-core -p app-desktop --lib --locked -- -D warnings
  fi
fi
if [ "$part" = core ]; then step rust-tests ./scripts/run-tests.py; fi
for pid in $workers; do wait "$pid"; done
trap - EXIT
if [ -n "$all" ]; then
  if [ "$part" != core ]; then step rust-tests ./scripts/check-contract.sh --with-contract; fi
  # In split CI the app job bundles during test execution in run-tests.py.
  if [ -z "$part" ]; then
    step cli-compatibility ./scripts/check-cli.sh --tests
    step app ./scripts/build-macos.sh --debug
  fi
  record_pass
  exit 0
fi

# Select test targets and prefixes for the changed files.
export BREMEN_CHECK_SCOPE=1
specs=
if [ -n "$rust" ] && [ -z "$quick" ]; then specs=rust-style; fi
if [ "$core_lib" = all ]; then
  specs="$specs app-core/app_core"
elif [ -n "$core_lib" ]; then
  specs="$specs app-core/app_core=$(printf '%s\n' $core_lib | sort -u | paste -sd, -)"
fi
for name in $test_targets; do specs="$specs app-core/$name"; done
if [ -n "$desktop" ]; then
  specs="$specs app-desktop"
elif [ -n "$desktop_paths" ]; then
  specs="$specs --desktop $desktop_paths"
fi
if [ -n "$specs" ] && [ -n "$contract" ]; then
  step rust-tests ./scripts/check-contract.sh --with-contract $specs
elif [ -n "$specs" ]; then
  step rust-tests ./scripts/run-tests.py $specs
elif [ -n "$contract" ]; then
  step contract ./scripts/check-contract.sh
fi
record_pass
