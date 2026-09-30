# Live integration fixture

This developer tool tests code editing, cancellation, and file handoff between Codex and Gemini through existing subscriptions. It requires Python 3.11+ on macOS/POSIX and installed, officially authenticated `codex` and `agy` clients. It has no Python dependencies and does not install clients, log in, purchase subscriptions, create API keys, or edit global settings.

```sh
python3 tools/probes/live.py --allow-subscription-usage
```

**This consumes real subscription quota. Do not run it automatically in CI.** The selected models and flags reflect the versions tested on 2026-09-29; check compatibility before another live run. Claude is not invoked because its subscription validation is pending.

The probe creates a fresh Git repository under `.probe-runs/`. It checks Codex's result against six cases, interrupts a finite 30-second writer, and checks cleanup and further writes. Gemini starts only if those checks pass; the resulting file must pass nine cases. If cleanup fails, inspect remaining fixture processes and allow the bounded writer to finish.

Read the result JSON: a normal harness exit does not mean every check passed. Reports retain selected metadata, exception types and stderr byte counts, plus stage or exit code where available. Raw stderr is discarded. `.probe-runs/` is gitignored; review reports before sharing.

The probe removes selected paid-API environment variables, rejects enabled Antigravity `useG1Credits`, and disables configured Codex MCP servers for its process. These checks do not establish complete billing control or isolation from global hooks/plugins. Short write observations do not prove that arbitrary detached or remote work has stopped. The experiment does not exhaust a real account limit.

[Integration findings](../../docs/integration-notes.md) record the observed failures, tested versions, historical evidence and remaining validation.

## Durable task handoff

`handoff.py` separates the task checkpoint from provider attempts. Run the two stages in separate processes (use a fresh run directory):

```sh
python3 tools/probes/handoff.py prepare --run-dir .probe-runs/handoff --allow-subscription-usage --crash-after-checkpoint
python3 tools/probes/handoff.py resume --run-dir .probe-runs/handoff --allow-subscription-usage
python3 tools/probes/handoff.py report --run-dir .probe-runs/handoff
```

`prepare` uses Codex to implement a partial task, saves independently checked progress, interrupts a bounded writer and cleans up. Exit 86 deliberately crashes the harness after the durable checkpoint and cleanup. `resume` replaces both planning and implementation with Gemini, using only the journal and files. `--codex-bin` / `--agy-bin` select existing official binaries without changing global installations. Reports retain every attempt's usage, unknown monetary cost and the prior event sequence at switching. Cumulative counters replace previous values. Active or unconfirmed writers block resumption; workspace hash changes require reconciliation. This is a fixed two-stage experiment, not a product scheduler or a claim of arbitrary-process crash recovery.

## Local tests

```sh
python3 -m unittest discover -s tools/probes -p 'test_*.py' -v
```

Local fixtures test result validation, discarded stderr and event ordering, cancellation, disconnect and large output streams. They do not start provider CLIs, consume quota, repeat the live experiment or measure whole-app performance.
