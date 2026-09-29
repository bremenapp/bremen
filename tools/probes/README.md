# Live integration fixture

This probe tests code editing, cancellation, and handoff between Codex and Gemini through existing subscriptions. It requires Python 3.11+ on macOS/POSIX and installed, officially authenticated `codex` and `agy` clients. It needs no Python dependencies and does not install CLIs, log in, purchase subscriptions, create API keys, or edit global settings.

```sh
python3 tools/probes/live.py --allow-subscription-usage
```

Running the probe **consumes real subscription quota**. Do not run it automatically in CI.

The probe creates a fresh Git test repository under `.probe-runs/`. Codex writes a small Python function, which the probe checks against six cases. Codex then runs a local command that writes to a file for a limited time. The probe interrupts the turn and checks whether writing has stopped. If needed, it invokes Codex's experimental background-terminal cleanup before closing the process group.

Gemini may add another function only after cleanup and write-stop checks pass. Nine deterministic cases then validate the resulting file.

The harness records selected metadata locally. Error records retain the exception type and stderr byte count, plus the probe stage or process exit code where available. Stderr contents are drained and discarded; they are not saved in the report or a debug log. Review new reports before sharing. `.probe-runs/` is gitignored; committed measurements are curated separately.

## Limits

- The model names/flags reflect the versions tested on 2026-09-29, not permanent product defaults. Gemini uses an explicitly selected model returned by `agy models`; Codex uses the configured model returned by thread/start and disallows provider model fallback.
- Codex requires official ChatGPT auth. Paid API environment variables are removed for children. Antigravity refuses this fixture if `useG1Credits` is enabled; absent means the documented default `false`. This is not a complete production billing guard across every alternate environment/provider configuration.
- No real 80% exhaustion is induced. The interrupt trigger is a manual test condition. It does not test external-device quota propagation.
- A completed/interrupted model turn or exit code zero is insufficient. Files and process state are checked independently. The observation window is short; arbitrary detached processes, remote jobs, child trees and writes outside the fixture require broader product supervision.
- Codex may load global hooks and plugins. Configured MCP servers are disabled per process, but the probe is not fully isolated from global configuration. It requests no third-party tool calls. CLI sandbox flags alone do not prove isolation from every global extension.
- The writer is finite (30 seconds). If cleanup fails, the handoff is blocked; check for remaining fixture processes and wait for the bounded writer to finish. A reusable production runtime needs stronger ownership tracking and shutdown verification.
- Error outcomes remain in the JSON. A harness process exiting normally does **not** mean all checks passed.
- Claude is deliberately not invoked: the current developer has no Claude subscription. Its adapter remains part of the implementation plan and release validation requirements.

The first live run demonstrated surviving writes after `turn/interrupt`; this motivated the background-terminal cleanup step. See [validation](../../docs/validation/2026-09-29-live.md) for failures as well as successful trials.

## Local tests

```sh
python3 -m unittest discover -s tools/probes -p 'test_*.py' -v
```

These tests use local Python fixtures and in-memory streams without starting provider CLIs or consuming quota. They check that correct and incorrect code is distinguished with Python optimization enabled or disabled, and that stderr contents are discarded. Event tests cover completion before the start reply, unrelated turns, timeout and cancellation, disconnect, and a burst of 5,000 output events. They do not revalidate provider integration or measure whole-app performance.
