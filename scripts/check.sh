#!/bin/sh
set -eu

# Usage: scripts/check.sh [--all | --ci-rest]
#
# CI checks a PR against CHECK_BASE (the exact base commit). On main and
# PRs changing shared app-core test fixtures,
# --ci-rest runs everything except the app-core tests and CLI fixtures in the other job.
# Mixed PRs split the selected tests across two runners. The core runner
# lints the whole workspace; the desktop runner also checks web and contract.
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
# Tests run through scripts/run-tests.py: one build of the selected targets, then each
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
# Local checks share passes across clean worktrees with the same tree and
# toolchain. A scoped pass also requires the same base tree and cannot satisfy
# --all. CHECK_AGAIN=1 forces a run. CI always runs its own checks.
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
all= base= rest=
case "${1-}" in
  '') base=${CHECK_BASE:-$(git merge-base HEAD origin/main 2> /dev/null || git merge-base HEAD main)} ;;
  --all) all=1 ;;
  --ci-rest) all=1 rest=1 ;;
  *) printf '%s\n' 'Usage: scripts/check.sh [--all | --ci-rest]' >&2; exit 1 ;;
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
passes="$(git rev-parse --git-common-dir)/app-check-passed"
key= scope=all
if [ -n "$base" ]; then
  scope=$(git rev-parse --verify "$base^{tree}")
fi
if [ "${GITHUB_ACTIONS-}" != true ] && [ -z "$rest" ]; then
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

changed=
if [ -z "$all" ]; then
  tracked=$(git diff --name-only --no-renames "$base" --)
  untracked=$(git ls-files --others --exclude-standard)
  changed=$(printf '%s\n' "$tracked" "$untracked" | sort -u)
fi
# The Ubuntu job checked the same tree with the pinned toolchain.
quick=
if [ "${GITHUB_ACTIONS-}" = true ] && [ "${QUICK_CHECKS-}" = success ]; then quick=1; fi
rust= app_lint= contract= web= core_lib= core_tests= desktop= desktop_paths=
for path in $changed; do
  # Only skip the second Clippy pass when neither library can change.
  case $path in
    crates/app-core/tests/* | crates/app-desktop/src/*_tests.rs | crates/app-desktop/src/tests.rs | \
    apps/web/* | apps/shell/src/* | tools/rust-style/src/* | *.md | docs/*) ;;
    *) app_lint=1 ;;
  esac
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
    crates/app-desktop/src/*)
      rust=1 contract=1
      desktop_paths="$desktop_paths ${path#crates/app-desktop/src/}" ;;
    crates/app-desktop/*) rust=1 desktop=1 contract=1 ;;
    scripts/check-contract.sh) contract=1 ;;
    apps/shell/* | scripts/build-macos.sh) rust=1 ;;
    # The Native contract check reads these.
    apps/web/src/native/* | apps/web/contract/* | apps/web/package.json | apps/web/package-lock.json)
      web=1 contract=1 ;;
    apps/web/* | scripts/build-web.sh) web=1 ;;
    tools/rust-style/*) rust=1 ;;
    scripts/check.sh | scripts/run-tests.py | scripts/test-checks.py | .github/workflows/core.yml) rust=1 contract=1 ;;
    *) printf '%s\n' "$path changes the build or checks; running --all."; exec "$0" --all ;;
  esac
done

if [ -n "$all" ]; then
  rust=1 app_lint=1 web=1 contract=1
elif [ -n "$quick" ] && [ -n "${CHECK_PART-}" ]; then
  case $CHECK_PART in
    core) desktop= desktop_paths= web= contract= ;;
    desktop) rust= core_lib= core_tests= ;;
    *) exit 1 ;;
  esac
fi
step docs ./scripts/check-docs.sh
step check-selection python3 scripts/test-checks.py
step task-records python3 scripts/analyze-task.py --self-test
if [ -z "$rust$contract$web" ]; then
  printf '%s\n' 'No code changed from the base commit. Run with --all for every check.'
  record_pass
  exit 0
fi

# The web tests and CLI fixtures have separate npm installs. Start both
# alongside Cargo and join before the contract and app builds.
workers=
start_step() {
  step "$@" &
  workers="$workers $!"
  n=$((n + 1))
}
trap 'wait || :' EXIT
if [ -n "$web" ]; then start_step web ./scripts/build-web.sh --check; fi
if [ -n "$all" ] && [ -z "$rest" ]; then start_step cli-prepare ./scripts/check-cli.sh --prepare; fi
if [ -n "$rust" ]; then
  if [ -z "$quick" ]; then
    step fmt cargo fmt --all --check
    step rust-style cargo run -p rust-style --locked --quiet
  fi
  step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
  # Test builds turn on app-core's test-support; lint the app build without it.
  if [ -n "$app_lint" ]; then
    step clippy-app cargo clippy -p app-core -p app-desktop --lib --locked -- -D warnings
  fi
fi
if [ -n "$all" ]; then
  export BREMEN_WORKSPACE_TESTS=all
  if [ -n "$rest" ]; then BREMEN_WORKSPACE_TESTS=rest; fi
fi
for pid in $workers; do wait "$pid"; done
trap - EXIT
if [ -n "$all" ]; then
  step rust-tests ./scripts/check-contract.sh --with-contract
  if [ -z "$rest" ]; then step cli-compatibility ./scripts/check-cli.sh --tests; fi
  # Bundling rewrites the web assets Cargo watches. Build it after the last test binary.
  step app ./scripts/build-macos.sh --debug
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
for name in $(printf '%s\n' $core_tests | sort -u); do
  # Deleted integration test files no longer define Cargo targets.
  [ -f "crates/app-core/tests/$name.rs" ] || continue
  specs="$specs app-core/$name"
done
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
