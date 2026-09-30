# Sitta

A local-first agentic development environment for working with GPT, Claude, and Gemini.

Sitta is being designed to let you focus on the task while your chosen models plan, implement, and verify the work.

## Status

Sitta is in early development, with documented product requirements and an implementation plan. Small subscription tests passed for Codex-to-Gemini handoff, including resumption from saved task state in a new process. Claude account validation is pending. The first product module is `sitta-core`, which stores task state and enforces assignment and handoff conditions. The desktop app and provider adapters are not yet implemented.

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

The Rust toolchain is pinned in `rust-toolchain.toml`. The core runs on macOS/POSIX and uses SQLite for atomic state changes. It has no UI or model service dependency.

```sh
cargo test --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

[`sitta-core`](crates/sitta-core/src/lib.rs) contains task/attempt state, checkpoints, workspace ownership, quota admission, usage records and verification gates. Its tests use the product library, local SQLite files and temporary project files; they make no provider calls.

The caller must supply trusted policy, normalized provider observations, stop evidence and independently obtained test results. The core does not obtain that evidence, kill processes, run tests or schedule model calls. It blocks API billing until budget reservation is implemented. Workspace fingerprints detect content changes at checkpoints and handoff boundaries; they are not a filesystem lock or atomic snapshot, and exclude `.git` metadata and the contents behind symlinks. Large-project fingerprint cost remains to be measured.

## Name

Sitta takes its name from the nuthatch genus: a small, agile bird.

## License

A license has not yet been selected.
