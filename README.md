# Sitta

Sitta is a local macOS ADE that connects AI coding agents by role and preserves work and verification across handoffs.

## Build and run

Use macOS 14 or later, Swift 6 or later, and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh --debug
open target/macos/debug/Sitta.app
```

Omit `--debug` for a release build at `target/macos/release/Sitta.app`. The bundle has a local ad hoc signature. Sitta connects to an existing, signed-in Codex, Claude Code, or Antigravity CLI. It searches PATH and known installation locations or accepts an explicit executable path. Connection checks read login and model metadata without model calls. Unsupported versions report their compatibility error; Sitta does not install or update CLIs. Existing connections, task history and quota settings are preserved. The native host supports multiple GPT and Claude accounts through separate official CLI login profiles. Account-specific selection, quota settings and retryable registration are available through the native request/response types; the account UI is not connected yet. A usage limit waits for explicit account/model selection and never rotates accounts automatically.

App data lives in `~/Library/Application Support/Sitta`. To run with separate test data:

```sh
SITTA_APP_DATA=/absolute/test/directory target/macos/debug/Sitta.app/Contents/MacOS/Sitta
```

## Checks

```sh
./scripts/check.sh
```

Run on macOS. The script checks Rust formatting, Clippy, Rust tests, the timeline viewer's Node tests, and Swift/native protocol tests. Real-subscription tests are ignored by default; their annotations list the required environment variables. Run them with `--ignored` only when subscription use is authorized.

The adapters validate CLI versions at connection and execution time. Before supporting another version, verify authentication, model metadata, tool permissions, billing limits, cancellation, shutdown and session resume, then update the adapter and run the full checks.

## Code and documents

- [`crates/sitta-core/src`](crates/sitta-core/src): task storage, roles and crews, orchestration, verification, process ownership, and provider adapters.
- [`crates/sitta-desktop/src`](crates/sitta-desktop/src): app host, settings, and Swift bridge.
- [`apps/macos`](apps/macos): native screens and app lifecycle. `NativeRequests.swift` defines requests; `NativeTypes.swift` documents response-field semantics. `Fonts/` bundles Geist, Geist Mono and Pretendard under the SIL Open Font License; the build copies them into the app.
- [`crates/sitta-core/tests`](crates/sitta-core/tests): local protocol peers and opt-in subscription tests of maintained product contracts.
- [`scripts`](scripts): build and check entry points.
- [Product decisions](docs/product-contract.md), [known limits and validation scope](docs/limitations.md), [working instructions](AGENTS.md), and [contributing](CONTRIBUTING.md).
