#!/bin/sh
set -eu

# Usage: scripts/check.sh [--all]
#
# Both modes first run scripts/check-docs.sh, which reads only text files.
# Without --all, checks only what changed from origin/main (commits, staged,
# unstaged and untracked files): Rust edits run fmt, Clippy (also on the app
# build of the core and host, without test-support) and the unit tests
# of the changed modules plus changed integration test files; desktop host
# edits also run the Native contract check; Tauri shell edits run the Rust
# lints; web page edits type-check and test the page, and edits to its Native
# contract also run the contract check. --all runs every check, also builds
# the debug app bundle, and lets Cargo run test
# binaries in sequence with at most four cases at once. Short process-readiness
# cases run separately; concurrent CLI and Git checks inside each case stay enabled.
# It builds everything first at lower CPU priority, then runs the test steps
# (rust-tests, serial-tests, cli-compatibility) under a lock shared by every
# checkout on this Mac, so timing-sensitive process tests do not compete with
# another checkout's tests. Waiters take the lock in arrival order and print
# which checkout holds it and how many runs wait ahead.
# Ordinary Rust tests use fixture CLIs. --all also runs scripts/check-cli.sh
# with the locked Codex and Claude CLIs: cli-prepare installs them before the
# lock, and cli-compatibility runs their tests under it.
# That script needs Node.js and npm; it records versions and uses only isolated
# homes and loopback APIs. Run it directly when editing provider boundaries.
#
# A passing --all on a clean working tree records its tree and toolchain in
# the Git common directory, shared by every checkout. A later --all on the same
# clean tree and toolchain, such as after a rebase that changed no file, prints
# "already passed" and stops. CHECK_AGAIN=1 runs it anyway.
#
# Each step prints one line; a failed step prints its log tail locally and its
# full log in GitHub Actions, including failures before later test binaries.
# Full logs are in target/check/, one file per step. Tests that use a real
# subscription are ignored by default; their annotations name the environment they need.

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

# Keep short fixture startup/cleanup checks in a separate serial pass.
serial='codex::runtime::tests::handshake_is_bounded_and_reaps_the_host_on_success_and_failure
git_workspace::tests::creation::cancel_hanging_fetch_stops_the_transfer_and_does_not_start_locally
git_workspace::tests::killed_checkout_host_never_replays_or_exposes_partial_files
interactive::tests::blocked_tasks::application_recovery_survives_view_detach_and_shutdown_keeps_unconfirmed_input
interactive::tests::blocked_tasks::killed_runtime_restores_the_task_without_replaying_its_command
interactive::tests::blocked_tasks::recovery_rejects_a_live_supervisor_and_stale_owner_or_workflow
interactive::runtime::tests::terminals_are_lazy_survive_switches_restart_and_close_before_task_or_app_cleanup
terminal::tests::hidden_output_drains_with_a_bound_and_never_enters_agent_history'
skip=
for name in $serial; do skip="$skip --skip $name"; done
serial_tests() {
  set -- $serial
  [ "$(cargo test --workspace --all-targets --locked -q -- --exact --list "$@" | grep -c ': test$')" = $# ] ||
    { printf '%s\n' 'A serial test name in scripts/check.sh no longer matches a test.'; return 1; }
  cargo test --workspace --all-targets --locked -- --exact --test-threads=1 "$@"
}

# Keep a single Cargo runner. Launching every binary at once multiplies their
# test thread pools and CLI children, delaying connection and cleanup checks.
# Cap the full-suite pool because fixtures launch their own CLI/Git processes
# and may re-exec this large test binary. Keep readiness deadlines and each
# case's own concurrency checks intact.
pids=
# Background jobs ignore SIGINT, so an interrupted run stops them itself.
stop_tests() {
  for pid in $pids; do
    pkill -TERM -P "$pid" 2> /dev/null || :
    kill "$pid" 2> /dev/null || :
  done
}
rust_tests() {
  # Still run the remaining binaries after a failure, and return Cargo's status.
  cargo test --workspace --all-targets --locked --no-fail-fast -- --exact --test-threads=4 $skip &
  pids=$!
  test_status=0
  wait "$pids" || test_status=$?
  pids=
  return "$test_status"
}

if [ -n "$all" ]; then
  # Builds and short checks run before the lock, at lower CPU priority so they
  # yield to the checkout whose tests hold it. Each checkout has its own target/.
  step docs ./scripts/check-docs.sh
  step task-records python3 scripts/analyze-task.py --self-test
  step fmt cargo fmt --all --check
  step rust-style cargo run -p rust-style --locked --quiet
  step clippy nice cargo clippy --workspace --all-targets --locked -- -D warnings
  step clippy-app nice cargo clippy -p app-core -p app-desktop --lib --locked -- -D warnings
  # The same selection as rust_tests, so the locked steps compile nothing.
  step test-build nice cargo test --workspace --all-targets --locked --no-run
  step web nice ./scripts/build-web.sh --check
  step contract nice ./scripts/check-contract.sh
  step app nice ./scripts/build-macos.sh --debug
  step cli-prepare ./scripts/check-cli.sh --prepare

  # Waiters take the lock in arrival order. Tickets of dead runs are dropped,
  # and a lock whose owner died is removed.
  common=$(git rev-parse --git-common-dir)
  lock="$common/app-check.lock" queue="$common/app-check.queue"
  mkdir -p "$queue"
  ticket="$queue/$(date +%s).$$"
  : > "$ticket"
  trap 'stop_tests; rm -f "$ticket"' EXIT
  trap 'exit 130' INT TERM
  shown=
  while :; do
    ahead=0
    # Ten-digit epochs sort by arrival in glob order.
    for t in "$queue"/*; do
      [ "$t" != "$ticket" ] || break
      if kill -0 "${t##*.}" 2> /dev/null; then ahead=$((ahead + 1)); else rm -f "$t"; fi
    done
    if [ "$ahead" -eq 0 ] && mkdir "$lock" 2> /dev/null; then break; fi
    owner=$(cat "$lock/pid" 2> /dev/null || :)
    if [ -n "$owner" ] && ! kill -0 "$owner" 2> /dev/null; then rm -rf "$lock"; continue; fi
    holder=$(cat "$lock/dir" 2> /dev/null || :)
    state="$holder runs the tests; $ahead more waiting ahead"
    [ -z "$holder" ] || [ "$state" = "$shown" ] || { shown=$state; printf '%s\n' "Waiting: $state"; }
    sleep 5
  done
  printf '%s\n' $$ > "$lock/pid"
  pwd > "$lock/dir"
  rm -f "$ticket"
  trap 'stop_tests; rm -rf "$lock"' EXIT
  # Another checkout may have passed the same tree while this one waited.
  if passed; then printf '%s\n' "already passed: $key"; exit 0; fi

  step rust-tests rust_tests
  step serial-tests serial_tests
  step cli-compatibility ./scripts/check-cli.sh --tests
  rm -rf "$lock"
  trap - EXIT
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
    scripts/check.sh | .github/workflows/core.yml) rust=1 contract=1 ;;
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
  step style-tests cargo test -p rust-style --locked
  step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
  # Test builds turn on app-core's test-support; lint the app build without it.
  step clippy-app cargo clippy -p app-core -p app-desktop --lib --locked -- -D warnings
fi
if [ "$core_lib" = all ]; then
  step core-unit cargo test -p app-core --lib --locked -- $skip
elif [ -n "$core_lib" ]; then
  step core-unit cargo test -p app-core --lib --locked -- $skip $core_lib
fi
for name in $(printf '%s\n' $core_tests | sort -u); do
  # Deleted integration test files no longer define Cargo targets.
  [ -f "crates/app-core/tests/$name.rs" ] || continue
  step "core-$name" cargo test -p app-core --test "$name" --locked
done
# A changed module runs the serial tests whose names it prefixes.
for filter in $core_lib; do
  for name in $serial; do
    case $name in "${filter%all}"*) step serial-tests serial_tests; break 2 ;; esac
  done
done
[ -z "$desktop" ] || step desktop-tests cargo test -p app-desktop --all-targets --locked
[ -z "$web" ] || step web ./scripts/build-web.sh --check
[ -z "$contract" ] || step contract ./scripts/check-contract.sh
