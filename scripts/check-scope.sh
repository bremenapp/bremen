# Sourced by check.sh and the Ubuntu CI job. $changed contains one path per
# line, including deletions. Both use the same rules to select checks.
rust= app_lint= contract= web= core_lib= core_tests= desktop= desktop_paths=
fallback= cli= test_only=1 style= suite=native
while IFS= read -r path; do
  [ -n "$path" ] || continue
  # Handle CLI inputs and portable checks before choosing native targets.
  case $path in
    tools/test-cli/package.json | tools/test-cli/package-lock.json | crates/app-core/tests/cli_contracts/*)
      cli=1; continue ;;
    *.md | docs/* | .claude/* | .gitignore | scripts/check-docs.sh | scripts/ci-times.py | \
    scripts/analyze-task.py | scripts/test-checks.py | .github/workflows/retry-runner.yml) continue ;;
  esac
  case $path in
    crates/app-core/tests/support/*) test_only= ;;
    crates/app-core/tests/*.rs) ;;
    *) test_only= ;;
  esac
  # Only skip the second Clippy pass when neither library can change.
  case $path in
    crates/app-core/tests/* | crates/app-desktop/src/*_tests.rs | crates/app-desktop/src/tests.rs | \
    apps/web/* | apps/shell/src/* | tools/rust-style/* | rustfmt.toml | scripts/* | .github/workflows/core.yml) ;;
    *) app_lint=1 ;;
  esac
  case $path in
    product.json) rust=1 core_lib=all desktop=1 contract=1 ;;
    Cargo.toml | Cargo.lock | rust-toolchain.toml | clippy.toml)
      rust=1 core_lib=all desktop=1 ;;
    crates/app-core/src/lib.rs | crates/app-core/Cargo.toml) rust=1 core_lib=all ;;
    # Store tests live in the modules that use it. Avoid building a store::
    # filter on one Mac only to restart the entire suite there.
    crates/app-core/src/store.rs) fallback=$path; suite=full; break ;;
    crates/app-core/src/*)
      rust=1
      module=${path#crates/app-core/src/}
      module=${module%%/*}
      [ "$core_lib" = all ] || core_lib="$core_lib ${module%.rs}::" ;;
    crates/app-core/tests/support/*)
      # Unit tests in both crates include this directory through #[path].
      suite=full rust=1 core_lib=all desktop=1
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
    # The page tests exercise the Tauri transport. The contract checker imports
    # requests and schemas directly and never loads host.ts.
    apps/web/src/native/host.ts) web=1 ;;
    # The Native contract check reads these.
    apps/web/src/native/* | apps/web/contract/* | apps/web/package.json | apps/web/package-lock.json)
      web=1 contract=1 ;;
    apps/web/* | scripts/build-web.sh) web=1 ;;
    tools/rust-style/* | rustfmt.toml) style=1 ;;
    scripts/check.sh | scripts/check-scope.sh | scripts/run-tests.py) rust=1 contract=1 ;;
    *) fallback=$path; suite=full; break ;;
  esac
done <<EOF
$changed
EOF

# Ubuntu checks rust-style itself. Native Rust and the contract need macOS.
# Empty input is a full CI run.
if [ -z "$changed" ]; then
  suite=full
elif [ -n "$cli" ]; then
  # CLI-only updates exercise the captured text and all offline CLI tests.
  # Mixed changes keep the full suite.
  if [ "$suite" = full ] || [ -n "$rust$contract$web$style" ]; then
    suite=full
    fallback="The combined CLI and source update"
  else
    suite=cli
  fi
elif [ "$suite" != full ] && [ -z "$rust$contract" ]; then
  suite=portable
fi
