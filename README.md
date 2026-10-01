# Sitta

A local-first agentic development environment for working with GPT, Claude, and Gemini.

Sitta is being designed to let you focus on the task while your chosen models plan, implement, and verify the work.

## Status

Sitta is in early development. `sitta-core` stores tasks, enforces assignment and handoff conditions, supervises macOS process groups, and connects to Codex for bounded file work using an existing ChatGPT subscription. Its first Codex integration passed a real two-turn edit, independent artifact check and cancellation test. Earlier experiments passed Codex-to-Gemini handoff across processes. A separate Claude Pro experiment verified model/quota discovery, a two-turn file edit and interruption. Claude quota freshness, per-run overage controls and integration with Sitta's ownership/stop rules remain unresolved. Product Gemini/Claude adapters, Git integration and the desktop app remain unimplemented.

## Development documents

- [Product agreements](docs/product-contract.md)
- [Implementation plan](docs/implementation-plan.md)
- [Provider integration findings](docs/integration-notes.md)
- [Contributing and writing changes](CONTRIBUTING.md)

## Planned direction

- A macOS-first desktop workspace for AI-driven software development.
- Configurable orchestrator, role-specific models, and explicit fallback models.
- Subscription-based access where supported, with optional, separately budgeted API use.
- Account-wide usage awareness and user-defined limits, subject to provider capabilities.
- Independent verification, isolated changes, and review before applying work.
- A compact interface with light and dark themes.

## Development

The Rust toolchain is pinned in `rust-toolchain.toml`. The library uses SQLite for atomic state changes. Process supervision and the Codex adapter target macOS. Ordinary checks need no provider installation, login or model call.

```sh
cargo test --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

[`sitta-core`](crates/sitta-core/src/lib.rs) contains task/attempt state, checkpoints, workspace ownership, quota admission, usage records and verification gates. Default tests use local SQLite files, temporary projects, actual subprocesses and a protocol peer. The subscription integration test is ignored unless explicitly selected.

The [macOS supervisor](crates/sitta-core/src/supervisor.rs) registers each process before allowing its command to execute. It rechecks cancellation, admission freshness and workspace contents at that boundary. An OS lock prevents concurrent control of the same attempt. Cleanup persists cancellation before signalling, waits for the owned group, and escalates to a forced stop when necessary. Opening the database does not restart a saved command or release its workspace.

The supervisor keeps the original child unreaped until group cleanup. After observing termination, it enumerates the group again; any newly seen PID prevents release until another cleanup pass. Restart recovery checks saved PID/start-time identities and refuses to signal an unrecognized group. macOS identity lookup and signalling after restart are separate operations, so this is not an atomic process handle or a security sandbox. Detached or remote writers need fresh provider evidence for the same attempt; unknown evidence keeps the workspace blocked.

`RunningProcess::stop` borrows the handle. If saving cancellation fails, it returns an error while retaining the process and ownership claim; callers must retain the handle and retry before acknowledging cancellation. A completed local cleanup releases the claim even if saving the final checkpoint fails, allowing the same handle to retry or restart recovery to reconcile the saved cleanup. Dropping a handle triggers best-effort cleanup and is not a substitute for saving cancellation. Adapters must drain both output pipes while running; the supervisor does not accumulate raw output, arguments or environment in the database.

Schema v3 adds provider state and upgrades product schemas v1/v2 in place, preserving tasks, process records and leases. Persistent lock files are kept beside the database in `<database stem>.process-locks`; they must not be unlinked while a runtime may still use them. The old experimental desktop database is not supported.

The caller supplies trusted policy and independently obtained test results. The Codex adapter obtains provider observations and cleanup evidence; other integrations must supply their own trusted adapters. The core does not independently run verification commands or schedule roles. It blocks API billing until budget reservation is implemented. Workspace fingerprints detect content changes at checkpoints and handoff boundaries; they are not a filesystem lock or atomic snapshot, and exclude `.git` metadata and the contents behind symlinks. Large-project fingerprint cost remains to be measured.

### Codex adapter

[`codex`](crates/sitta-core/src/codex.rs) supports the validated Codex CLI 0.159.0 app-server protocol and its managed ChatGPT login. Discovery reads account identity, available models and reported quota windows. Each admitted attempt owns one process/thread, reused for sequential turns; each new turn refreshes quota and checks cancellation before submission. Only the `codex` product bucket is mapped. Missing required windows, new unmapped buckets, account changes and unsupported versions block work. The adapter does not invent a five-hour window when the provider reports only a weekly window. Provider-internal calls and delayed quota updates prevent a precise per-call spending cutoff.

Native shell, delegation, plugins, hooks, external notifications and MCP servers are disabled per process and checked before the first turn. Native file access is read-only; writes go through Sitta. The internal dynamic-tool host stays enabled. Sitta's synchronous tools read or replace UTF-8 files up to 256 KiB in existing workspace directories, reject symlinks, parent traversal and `.git` paths, and check the previous file hash before replacement. New files honor the caller's umask; replacements retain their mode. Writes are serialized with cancellation and checkpoint storage. These checks do not exclude concurrent edits by another application or replace Git isolation. Commands, directory creation, deletion, binary files and interactive approvals are not supported yet.

Callers must pump `next_event`, save cancellation through `interrupt`, observe the terminal turn, then call `close`. Interruption acknowledgement alone is insufficient: closing checks thread idleness, background-terminal cleanup, protocol state, output EOF and the owned process group. Unknown writers or lost connections keep the lease blocked. Saved state supports inspection and handoff, not automatic replay or resumption of an ephemeral provider thread. Text streams are bounded and are not persisted; usage is cumulative, unreported values stay unknown, and provider completion does not complete the task.

To opt into the real subscription test, set an absolute path to the supported official client and explicitly choose an available model. This consumes subscription usage and checks only a small temporary project:

```sh
SITTA_CODEX_BIN=/absolute/path/to/codex SITTA_CODEX_MODEL=gpt-6-astra \
  cargo test --workspace --locked codex::tests::live_subscription_edit_reuse_and_cancel -- --ignored --nocapture
```

Current results and limits are recorded in [integration findings](docs/integration-notes.md).

## Name

Sitta takes its name from the nuthatch genus: a small, agile bird.

## License

A license has not yet been selected.
