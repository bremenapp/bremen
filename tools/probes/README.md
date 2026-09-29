# Live integration fixture

Python 3.11+ on macOS/POSIX; uses already installed and officially authenticated `codex` and `agy`. No Python dependencies. No CLI installation, account login, subscription purchase, API key creation, or global configuration edits.

```sh
python3 tools/probes/live.py --allow-subscription-usage
```

This **consumes real subscription quota**. Do not put it in automatic CI. It creates a fresh Git fixture under `.probe-runs/`, asks Codex to create a small Python function, independently checks six cases, asks Codex to run a bounded local writer, interrupts that turn, and checks writes. If needed it invokes Codex's experimental background-terminal cleanup before closing the process group. Gemini may add another function only after cleanup and write-stop checks pass. Nine deterministic cases then validate the resulting file.

The harness records metadata and bounded redacted error diagnostics locally. It never exports auth tokens, account identifiers, raw model conversations, or complete tool output. Review any new diagnostics manually before sharing. `.probe-runs/` is gitignored; committed measurements are curated separately.

## Limits

- The model names/flags reflect the versions tested on 2026-09-29, not permanent product defaults. Gemini uses an explicitly selected model returned by `agy models`; Codex uses the configured model returned by thread/start and disallows provider model fallback.
- Codex requires official ChatGPT auth. Paid API environment variables are removed for children. Antigravity refuses this fixture if `useG1Credits` is enabled; absent means the documented default `false`. This is not a complete production billing guard across every alternate environment/provider configuration.
- No real 80% exhaustion is induced. The interrupt trigger is a manual test condition. It does not test external-device quota propagation.
- A completed/interrupted model turn or exit code zero is insufficient. Files and process state are checked independently. The observation window is short; arbitrary detached processes, remote jobs, child trees and writes outside the fixture require broader product supervision.
- Codex may read globally configured hooks/plugins; configured MCP servers are disabled per process, but this is not a hermetic provider environment. No third-party tool calls are requested. Do not treat CLI sandbox flags as proof of isolation from every global extension.
- The writer is finite (30 seconds). If cleanup fails, the handoff is blocked; check for remaining fixture processes and wait for the bounded writer to finish. A reusable production runtime needs stronger ownership tracking and shutdown verification.
- Error outcomes remain in the JSON. A harness process exiting normally does **not** mean all checks passed.
- Claude is deliberately not invoked: the current developer has no Claude subscription. Its adapter remains part of the implementation plan and release validation requirements.

The first live run demonstrated surviving writes after `turn/interrupt`; this motivated the background-terminal cleanup step. See [validation](../../docs/validation/2026-09-29-live.md) for failures as well as successful trials.
