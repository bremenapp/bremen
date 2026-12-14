# Sourced by check.sh and the Ubuntu CI job. $changed contains one path per
# line, including deletions. Both use the same rules to select checks.
rust= app_lint= contract= web= core_lib= core_tests= desktop= desktop_paths=
fallback= split=single
while IFS= read -r path; do
  [ -n "$path" ] || continue
  # Only skip the second Clippy pass when neither library can change.
  case $path in
    crates/app-core/tests/* | crates/app-desktop/src/*_tests.rs | crates/app-desktop/src/tests.rs | \
    apps/web/* | apps/shell/src/* | tools/rust-style/src/* | *.md | docs/* | \
    scripts/* | .github/workflows/core.yml | .claude/* | .gitignore) ;;
    *) app_lint=1 ;;
  esac
  case $path in
    *.md | docs/* | .claude/* | .gitignore | scripts/check-docs.sh | scripts/ci-times.py) ;;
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
      split=full rust=1 core_lib=all desktop=1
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
    scripts/check.sh | scripts/check-scope.sh | scripts/run-tests.py | scripts/test-checks.py | .github/workflows/core.yml) rust=1 contract=1 ;;
    *) fallback=$path; split=full; break ;;
  esac
done <<EOF
$changed
EOF

# CI can skip the macOS toolchain and Cargo cache only when neither Rust
# tests nor the Native contract need them. Empty input is a full CI run.
if [ -z "$changed" ]; then
  split=full
elif [ "$split" != full ]; then
  if [ -z "$rust$contract" ]; then
    split=no-cargo
  elif [ -n "$core_lib" ] && [ -n "$desktop_paths" ]; then
    split=mixed
  fi
fi
