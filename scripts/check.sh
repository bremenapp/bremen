#!/bin/sh
set -eu

# Usage: scripts/check.sh [--all]
#
# Without --all, checks only what changed from origin/main (commits, staged,
# unstaged and untracked files): Rust edits run fmt, Clippy and the unit tests
# of the changed modules plus changed integration test files; Swift or bridge
# edits run the native checks; documents run nothing. --all runs every check
# with the test binaries running at once, and waits while another checkout on
# this Mac runs --all, because parallel full runs overload the timing-sensitive
# tests.
#
# Each step prints one line; a failed step prints its log tail. Full logs are
# in target/check/.
#
# Inside an agent's sandbox, Seatbelt cannot apply the providers' profiles, so
# the tests that assert containment are skipped. The run then passes only when
# no containment code changed; otherwise run --all outside the sandbox.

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

export MACOSX_DEPLOYMENT_TARGET=26.0
logs=target/check
rm -rf "$logs"
mkdir -p "$logs"
base=$(git merge-base HEAD origin/main 2> /dev/null || git merge-base HEAD main)
changed=$({ git diff --name-only "$base"; git ls-files --others --exclude-standard; } | sort -u)

nested=
if ! /usr/bin/sandbox-exec -p '(version 1)(allow default)' /usr/bin/true 2> /dev/null; then
  nested=1
  # Test builds read this launcher in place of sandbox-exec; see supervisor::sandbox_exec.
  printf '#!/bin/sh\nshift 2\nexec "$@"\n' > "$logs/sandbox-exec"
  chmod +x "$logs/sandbox-exec"
  export SITTA_TEST_SANDBOX_EXEC="$PWD/$logs/sandbox-exec"
  # SwiftPM compiles Package.swift in its own sandbox; the macOS scripts pass this on.
  export SITTA_SWIFT_FLAGS=--disable-sandbox
  printf '%s\n' 'Seatbelt cannot nest in this sandbox; skipping the containment tests.'
fi
finish() {
  [ -n "$nested" ] || exit 0
  touched=
  for path in $changed; do
    case $path in
      crates/sitta-core/src/antigravity/isolation.rs | crates/sitta-core/src/git_protection.rs) touched="$touched $path" ;;
      *.rs) ! grep -qs seatbelt_applies "$path" || touched="$touched $path" ;;
    esac
  done
  if [ -n "$touched" ]; then
    printf '%s\n' 'Containment code changed, and its tests cannot run in this sandbox:' $touched \
      'Run scripts/check.sh --all outside the sandbox.'
    exit 1
  fi
  printf '%s\n' 'Partial pass: the containment tests were skipped, and no containment code changed.'
  exit 0
}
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
    tail -n 60 "$log"
    exit 1
  fi
}

# The runtime handshake asserts a real deadline with host cleanup. Run it
# after the parallel tests to keep host startup from competing with them.
serial='codex::runtime::tests::handshake_is_bounded_and_reaps_the_host_on_success_and_failure'
skip=
for name in $serial; do skip="$skip --skip $name"; done
serial_tests() {
  set -- $serial
  [ "$(cargo test --workspace --all-targets --locked -q -- --exact --list "$@" | grep -c ': test$')" = $# ] ||
    { printf '%s\n' 'A serial test name in scripts/check.sh no longer matches a test.'; return 1; }
  cargo test --workspace --all-targets --locked -- --exact --test-threads=1 "$@"
}

# Runs every test binary at once from its package directory, as cargo test
# would one after another. The tests mostly wait on fixture processes, so the
# run takes about as long as the slowest binary instead of their sum.
pids=
# Background jobs ignore SIGINT, so an interrupted run stops them itself.
stop_tests() {
  for pid in $pids; do
    pkill -TERM -P "$pid" 2> /dev/null || :
    kill "$pid" 2> /dev/null || :
  done
}
rust_tests() {
  cargo test --workspace --all-targets --locked --no-run --message-format=json-render-diagnostics \
    > "$logs/build.json" || return 1
  # Tab-separated: worktrees can live under paths with spaces (Application Support).
  sed -n 's#.*"manifest_path":"\([^"]*\)/Cargo.toml".*"executable":"\([^"]*\)".*#\1\t\2#p' \
    "$logs/build.json" > "$logs/tests.txt"
  [ -s "$logs/tests.txt" ] || { printf '%s\n' 'No test binaries were built.'; return 1; }
  out="$PWD/$logs"
  while IFS="$(printf '\t')" read -r dir exe; do
    bin=${exe##*/}
    bin=${bin%-*}
    (cd "$dir" && "$exe" --exact $skip > "$out/test-$bin.log" 2>&1 || : > "$out/test-$bin.failed") &
    pids="$pids $!"
  done < "$logs/tests.txt"
  wait
  pids=
  failed=0
  for mark in "$logs"/*.failed; do
    [ -e "$mark" ] || continue
    failed=1
    printf '%s\n' "${mark%.failed}.log"
    sed -n '/^failures:$/,$p' "${mark%.failed}.log"
  done
  return $failed
}

if [ -n "$all" ]; then
  lock="$(git rev-parse --git-common-dir)/sitta-check.lock"
  until mkdir "$lock" 2> /dev/null; do
    owner=$(cat "$lock/pid" 2> /dev/null || :)
    [ -d "$lock" ] || { printf '%s\n' "Cannot create $lock"; exit 1; }
    # kill -0 fails for live processes outside a sandbox, so ask ps.
    if [ -n "$owner" ] && ! ps -p "$owner" > /dev/null 2>&1; then rm -rf "$lock"; continue; fi
    [ -n "${waiting-}" ] || { waiting=1; printf '%s\n' "Waiting for the full check in $(cat "$lock/dir" 2> /dev/null || :)"; }
    sleep 5
  done
  printf '%s\n' $$ > "$lock/pid"
  pwd > "$lock/dir"
  trap 'stop_tests; rm -rf "$lock"' EXIT
  trap 'exit 130' INT TERM

  step fmt cargo fmt --all --check
  step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
  step rust-tests rust_tests
  step serial-tests serial_tests
  step macos ./scripts/test-macos.sh
  finish
fi

rust= swift= core_lib= core_tests= desktop=
for path in $changed; do
  case $path in
    *.md | docs/* | .claude/* | .gitignore | .github/pull_request_template.md) ;;
    crates/sitta-core/src/lib.rs | crates/sitta-core/Cargo.toml) rust=1 core_lib=all ;;
    crates/sitta-core/src/*)
      rust=1
      module=${path#crates/sitta-core/src/}
      module=${module%%/*}
      [ "$core_lib" = all ] || core_lib="$core_lib ${module%.rs}::" ;;
    crates/sitta-core/tests/support/*)
      # Unit tests in both crates include this directory through #[path].
      rust=1 core_lib=all desktop=1
      core_tests="$core_tests $(grep -lw support crates/sitta-core/tests/*.rs | sed 's#.*/##; s#\.rs$##')" ;;
    crates/sitta-core/tests/*.rs | crates/sitta-core/tests/*/*)
      rust=1
      file=${path#crates/sitta-core/tests/}
      case $file in
        */*) core_tests="$core_tests $(grep -lw "${file%%/*}" crates/sitta-core/tests/*.rs | sed 's#.*/##; s#\.rs$##')" ;;
        *) core_tests="$core_tests ${file%.rs}" ;;
      esac ;;
    crates/sitta-desktop/*) rust=1 desktop=1 swift=1 ;;
    apps/macos/* | Package.swift | scripts/test-macos.sh | scripts/build-macos.sh) swift=1 ;;
    scripts/check.sh | .github/workflows/core.yml) rust=1 swift=1 ;;
    *) printf '%s\n' "$path changes the build or checks; running --all."; exec "$0" --all ;;
  esac
done

if [ -z "$rust$swift" ]; then
  printf '%s\n' 'Nothing to check: no code changed from origin/main. Run with --all for every check.'
  exit 0
fi
if [ -n "$rust" ]; then
  step fmt cargo fmt --all --check
  step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
fi
if [ "$core_lib" = all ]; then
  step core-unit cargo test -p sitta-core --lib --locked -- $skip
elif [ -n "$core_lib" ]; then
  step core-unit cargo test -p sitta-core --lib --locked -- $skip $core_lib
fi
for name in $(printf '%s\n' $core_tests | sort -u); do
  step "core-$name" cargo test -p sitta-core --test "$name" --locked
done
# A changed module runs the serial tests whose names it prefixes.
for filter in $core_lib; do
  for name in $serial; do
    case $name in "${filter%all}"*) step serial-tests serial_tests; break 2 ;; esac
  done
done
[ -z "$desktop" ] || step desktop-tests cargo test -p sitta-desktop --all-targets --locked
[ -z "$swift" ] || step macos ./scripts/test-macos.sh
finish
