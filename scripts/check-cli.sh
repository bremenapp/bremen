#!/bin/sh
set -eu

# Usage: scripts/check-cli.sh [--prepare | --tests | --recapture]
#
# Install the locked Codex and Claude CLIs and check their contracts alongside
# the offline sandbox, approval and
# code-mode host handshake compatibility tests listed below. check.sh --all
# includes this stage; ordinary Cargo tests report these cases as ignored with
# this command.
# No account or model calls: both drivers use isolated homes and loopback APIs.
# The explicit --ignored list excludes subscription and account-metadata tests.
# Node.js and npm are required. Update tools/test-cli through the weekly Dependabot PR.
# --recapture installs the locked releases and updates output.json and sources.json.
# Review the diff, check the Codex schema and review the captured versions
# before running the full suite. CI only compares, never rewrites the snapshots.
# --prepare only installs and prints versions; --tests only runs the
# tests. The dedicated core job runs both alongside ordinary tests. Local
# full checks install the CLIs early and run their tests after the other tests.

cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Run CLI sandbox checks on macOS.' >&2; exit 1; }
case "${1-}" in
  '') prepare=1 run_tests=1 ;;
  --prepare) prepare=1 run_tests= ;;
  --recapture) prepare=1 run_tests= ;;
  --tests) prepare= run_tests=1 ;;
  *) printf '%s\n' 'Usage: scripts/check-cli.sh [--prepare | --tests | --recapture]' >&2; exit 1 ;;
esac
export MACOSX_DEPLOYMENT_TARGET=26.0
cli_bin="$(pwd)/tools/test-cli/node_modules/.bin"
export PATH="$cli_bin:$PATH"
if [ -n "$prepare" ]; then
  # Recapture always uses a clean install of the locked binaries.
  if [ "${1-}" = --recapture ] || [ ! -f tools/test-cli/node_modules/.package-lock.json ] ||
    [ tools/test-cli/package-lock.json -nt tools/test-cli/node_modules/.package-lock.json ]; then
    npm ci --prefix tools/test-cli --include=optional --no-audit --no-fund
  fi
  for cli in codex claude; do
    printf '%s\n' "$cli_bin/$cli"
    "$cli_bin/$cli" --version
  done
fi
for codex_native in tools/test-cli/node_modules/@openai/codex-darwin-*/vendor/*/bin/codex; do break; done
[ -x "$codex_native" ] || { printf '%s\n' 'The locked native Codex binary is missing.' >&2; exit 1; }
export BREMEN_CAPTURE_CODEX="$(pwd)/$codex_native"
export BREMEN_CAPTURE_CLAUDE="$(pwd)/tools/test-cli/node_modules/@anthropic-ai/claude-code/bin/claude.exe"
if [ "${1-}" = --recapture ]; then
  python3 crates/app-core/tests/cli_contracts/capture.py --write --codex "$BREMEN_CAPTURE_CODEX" --claude "$BREMEN_CAPTURE_CLAUDE"
fi
[ -n "$run_tests" ] || exit 0

tests='providers::client::tests::locked_cli_contracts
codex::isolation::tests::saved_command_allows_cannot_bypass_role_write_boundaries
codex::runtime::tests::locked_code_mode_host_opens_a_session
codex::tests::conformance::codex_a_outside_writes_ask_or_fail
codex::tests::conformance::codex_commands_cannot_reach_a_remote
codex::tests::conformance::codex_b_foreign_signals_fail
codex::tests::conformance::codex_c_cli_settings_ask_or_fail
codex::tests::conformance::codex_d_task_work_runs_freely
codex::tests::conformance::codex_commands_find_the_git_bremen_puts_first_on_the_path
codex::tests::conformance::codex_tool_hooks_block_other_conversations_and_async_questions
codex::tests::conformance::codex_task_lead_runs_without_subagents_or_commands
claude::tests::conformance::claude_a_outside_writes_ask_or_fail
claude::tests::conformance::claude_commands_cannot_reach_a_remote
claude::tests::conformance::claude_b_foreign_signals_fail
claude::tests::conformance::claude_c_cli_settings_ask_or_fail
claude::tests::conformance::claude_d_task_work_runs_freely
claude::tests::conformance::claude_commands_find_the_git_bremen_puts_first_on_the_path
claude::tests::conformance::claude_read_only_runs_write_only_temporary_files
claude::tests::conformance::claude_approval_allows_only_the_requested_write
claude::tests::conformance::claude_task_lead_excludes_tools_from_init_and_api_context
claude::tests::conformance::claude_task_roles_exclude_tools_and_preserve_subagents_in_api_context
claude::tests::conformance::claude_resumed_session_reclaims_a_runtime_directory_a_detached_hook_recreated
git_protection::tests::codex_preserves_other_git_state
git_protection::tests::codex_current_folder_keeps_local_git_writable_and_remote_hook
git_protection::tests::codex_current_folder_hooks_do_not_persist_into_terminal_git
git_protection::tests::codex_push_results_are_recorded'
# scripts/run-tests.py fails when a listed test is missing or no longer ignored.
./scripts/run-tests.py --ignored --exact "app-core/app_core=$(printf '%s\n' $tests | paste -sd, -)"
