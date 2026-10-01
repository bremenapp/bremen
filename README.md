# Sitta

A local-first agentic development environment for working with GPT, Claude, and Gemini.

Sitta is being designed to let you focus on the task while your chosen models plan, implement, and verify the work.

## Status

Sitta is in early development, with documented product requirements and an implementation plan. Small subscription tests passed for Codex-to-Gemini handoff, including resumption from saved task state in a new process. Claude account validation is pending. The first product module is `sitta-core`, which stores task state, enforces assignment and handoff conditions, and supervises local macOS process groups. The desktop app and provider adapters are not yet implemented.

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

The Rust toolchain is pinned in `rust-toolchain.toml`. The library uses SQLite for atomic state changes. Process supervision currently targets macOS. It has no UI or model service dependency.

```sh
cargo test --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

[`sitta-core`](crates/sitta-core/src/lib.rs) contains task/attempt state, checkpoints, workspace ownership, quota admission, usage records and verification gates. Its tests use the product library, local SQLite files, temporary projects and actual local subprocesses; they make no provider calls.

The [macOS supervisor](crates/sitta-core/src/supervisor.rs) registers each process before allowing its command to execute. It rechecks cancellation, admission freshness and workspace contents at that boundary. An OS lock prevents concurrent control of the same attempt. Cleanup persists cancellation before signalling, waits for the owned group, and escalates to a forced stop when necessary. Opening the database does not restart a saved command or release its workspace.

The supervisor keeps the original child unreaped until group cleanup. After observing termination, it enumerates the group again; any newly seen PID prevents release until another cleanup pass. Restart recovery checks saved PID/start-time identities and refuses to signal an unrecognized group. macOS identity lookup and signalling after restart are separate operations, so this is not an atomic process handle or a security sandbox. Detached or remote writers need fresh provider evidence for the same attempt; unknown evidence keeps the workspace blocked.

`RunningProcess::stop` borrows the handle. If saving cancellation fails, it returns an error while retaining the process and ownership claim; callers must retain the handle and retry before acknowledging cancellation. A completed local cleanup releases the claim even if saving the final checkpoint fails, allowing the same handle to retry or restart recovery to reconcile the saved cleanup. Dropping a handle triggers best-effort cleanup and is not a substitute for saving cancellation. Adapters must drain both output pipes while running; the supervisor does not accumulate raw output, arguments or environment in the database.

Schema v2 adds process records and upgrades product schema v1 in place, preserving tasks and leases. Persistent lock files are kept beside the database in `<database stem>.process-locks`; they must not be unlinked while a runtime may still use them. The old experimental desktop database is not supported.

The caller still supplies trusted policy, normalized provider observations, provider cleanup evidence and independently obtained test results. The core does not authenticate providers, independently run verification commands or schedule model calls. It blocks API billing until budget reservation is implemented. Workspace fingerprints detect content changes at checkpoints and handoff boundaries; they are not a filesystem lock or atomic snapshot, and exclude `.git` metadata and the contents behind symlinks. Large-project fingerprint cost remains to be measured.

## Name

Sitta takes its name from the nuthatch genus: a small, agile bird.

## License

A license has not yet been selected.
