#!/bin/sh
set -eu

# Usage: scripts/check.sh [--all]
#
# Both modes first run scripts/check-docs.sh, which reads only text files.
# Without --all, checks only what changed from origin/main (commits, staged,
# unstaged and untracked files): Rust edits run fmt, Clippy (also on the app
# build of the core and host, without test-support) and the tests of the
# changed modules plus changed integration test files; desktop host edits also
# run the host tests and the Native contract check; Tauri shell edits run the
# Rust lints; web page edits type-check and test the page, and edits to its
# Native contract also run the contract check. --all runs every check and also
# builds the debug app bundle.
#
# Tests run through scripts/run-tests.py: one workspace test build, then each
# test in its own process in one pool. Every checkout runs its checks at once;
# none waits for another, and the tests do not depend on an idle Mac.
# Ordinary Rust tests use fixture CLIs. --all also runs scripts/check-cli.sh
# with the locked Codex and Claude CLIs: cli-prepare installs them and
# cli-compatibility runs their tests.
# That script needs Node.js and npm; it records versions and uses only isolated
# homes and loopback APIs. Run it directly when editing provider boundaries.
#
# A linked worktree without target/ starts from an APFS clone of the main
# checkout's target/, so it builds only the workspace crates. The clone shares
# no files with the original after the first write to them.
#
# A passing --all on a clean working tree records its tree and toolchain in
# the Git common directory, shared by every checkout. A later --all on the same
# clean tree and toolchain, such as after a rebase that changed no file, prints
# "already passed" and stops. CHECK_AGAIN=1 runs it anyway.
#
# Each step prints one line; a failed step prints its log tail locally and its
# full log in GitHub Actions. Full logs are in target/check/, one file per
# step. Tests that use a real subscription are ignored by default; their
# annotations name the environment they need.

cd "$(dirname "$0")/.."

if [ "$(uname -s)" != Darwin ]; then
  printf '%s\n' 'Run the checks on macOS to include process supervision and provider adapters.' >&2
  exit 1
fi
case "${1-}" in
  '') all= ;;
  --all) all=1 ;;
  *) printf '%s\n' 'Usage: scripts/check.sh [--all]' >&2; exit 1 ;;
esac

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
passed() {
  [ -z "${CHECK_AGAIN-}" ] && [ -n "$key" ] && grep -qxF "$key" "$passes" 2> /dev/null
}

key=
if [ -n "$all" ]; then
  passes="$(git rev-parse --git-common-dir)/app-check-passed"
  key=$(pass_key)
  if passed; then printf '%s\n' "already passed: $key"; exit 0; fi
fi

# Clone before anything writes target/. cp -c makes copy-on-write clones on
# APFS and fails elsewhere, leaving an ordinary cold build.
main=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
if [ ! -e target ] && [ "$main" != "$(pwd -P)" ] && [ -d "$main/target" ]; then
  cp -c -R "$main/target" target 2> /dev/null || rm -rf target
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
  else
    printf 'FAIL %4ss  %s  (%s)\n' $(($(date +%s) - start)) "$name" "$log"
    if [ "${GITHUB_ACTIONS-}" = true ]; then
      cat "$log"
    else
      tail -n 60 "$log"
    fi
    exit 1
  fi
}

if [ -n "$all" ]; then
  step docs ./scripts/check-docs.sh
  step task-records python3 scripts/analyze-task.py --self-test
  step fmt cargo fmt --all --check
  step rust-style cargo run -p rust-style --locked --quiet
  step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
  step clippy-app cargo clippy -p app-core -p app-desktop --lib --locked -- -D warnings
  # The selection scripts/run-tests.py builds, so the test steps compile nothing.
  step test-build cargo test --workspace --all-targets --locked --no-run
  step web ./scripts/build-web.sh --check
  step contract ./scripts/check-contract.sh
  step app ./scripts/build-macos.sh --debug
  step cli-prepare ./scripts/check-cli.sh --prepare
  step rust-tests ./scripts/run-tests.py
  step cli-compatibility ./scripts/check-cli.sh --tests
  # Record the pass only if no file changed during the run.
  if [ -n "$key" ] && [ "$(pass_key)" = "$key" ]; then
    { tail -n 99 "$passes" 2> /dev/null || :; printf '%s\n' "$key"; } > "$passes.new"
    mv "$passes.new" "$passes"
  fi
  exit 0
fi

base=$(git merge-base HEAD origin/main 2> /dev/null || git merge-base HEAD main)
changed=$({ git diff --name-only "$base"; git ls-files --others --exclude-standard; } | sort -u)
rust= contract= web= core_lib= core_tests= desktop=
for path in $changed; do
  case $path in
    *.md | docs/* | .claude/* | .gitignore | scripts/check-docs.sh) ;;
    product.json) rust=1 core_lib=all desktop=1 contract=1 ;;
    Cargo.toml | Cargo.lock | rust-toolchain.toml | rustfmt.toml | clippy.toml)
      rust=1 core_lib=all desktop=1 ;;
    crates/app-core/src/lib.rs | crates/app-core/Cargo.toml) rust=1 core_lib=all ;;
    crates/app-core/src/*)
      rust=1
      module=${path#crates/app-core/src/}
      module=${module%%/*}
      [ "$core_lib" = all ] || core_lib="$core_lib ${module%.rs}::" ;;
    crates/app-core/tests/cli_contracts/*)
      # These real CLI captures are included by provider unit tests.
      rust=1
      [ "$core_lib" = all ] || core_lib="$core_lib codex::cli_text:: claude::cli_text::" ;;
    crates/app-core/tests/support/*)
      # Unit tests in both crates include this directory through #[path].
      rust=1 core_lib=all desktop=1
      core_tests="$core_tests $(grep -lw support crates/app-core/tests/*.rs | sed 's#.*/##; s#\.rs$##')" ;;
    crates/app-core/tests/*.rs | crates/app-core/tests/*/*)
      rust=1
      file=${path#crates/app-core/tests/}
      case $file in
        */*) core_tests="$core_tests $(grep -lw "${file%%/*}" crates/app-core/tests/*.rs | sed 's#.*/##; s#\.rs$##')" ;;
        *) core_tests="$core_tests ${file%.rs}" ;;
      esac ;;
    crates/app-desktop/*) rust=1 desktop=1 contract=1 ;;
    scripts/check-contract.sh) contract=1 ;;
    apps/shell/* | scripts/build-macos.sh) rust=1 ;;
    # The Native contract check reads these.
    apps/web/src/native/* | apps/web/contract/* | apps/web/package.json | apps/web/package-lock.json)
      web=1 contract=1 ;;
    apps/web/* | scripts/build-web.sh) web=1 ;;
    tools/rust-style/*) rust=1 ;;
    scripts/check.sh | scripts/run-tests.py | .github/workflows/core.yml) rust=1 contract=1 ;;
    *) printf '%s\n' "$path changes the build or checks; running --all."; exec "$0" --all ;;
  esac
done

step docs ./scripts/check-docs.sh
step task-records python3 scripts/analyze-task.py --self-test
if [ -z "$rust$contract$web" ]; then
  printf '%s\n' 'Nothing to check: no code changed from origin/main. Run with --all for every check.'
  exit 0
fi
if [ -n "$rust" ]; then
  step fmt cargo fmt --all --check
  step rust-style cargo run -p rust-style --locked --quiet
  step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
  # Test builds turn on app-core's test-support; lint the app build without it.
  step clippy-app cargo clippy -p app-core -p app-desktop --lib --locked -- -D warnings
fi
# Selections for scripts/run-tests.py, which builds the same workspace tests as
# --all whatever it runs.
specs=
[ -z "$rust" ] || specs=rust-style
if [ "$core_lib" = all ]; then
  specs="$specs app-core/app_core"
elif [ -n "$core_lib" ]; then
  specs="$specs app-core/app_core=$(printf '%s\n' $core_lib | sort -u | paste -sd, -)"
fi
for name in $(printf '%s\n' $core_tests | sort -u); do
  # Deleted integration test files no longer define Cargo targets.
  [ -f "crates/app-core/tests/$name.rs" ] || continue
  specs="$specs app-core/$name"
done
[ -z "$desktop" ] || specs="$specs app-desktop"
[ -z "$specs" ] || step rust-tests ./scripts/run-tests.py $specs
[ -z "$web" ] || step web ./scripts/build-web.sh --check
[ -z "$contract" ] || step contract ./scripts/check-contract.sh
