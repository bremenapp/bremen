# Sitta

Sitta is a local macOS ADE that connects AI coding agents by role and preserves work and verification across handoffs.

## Build and run

Use macOS 14 or later, Swift 6 or later, and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh --debug
open target/macos/debug/Sitta.app
```

Omit `--debug` for a release build at `target/macos/release/Sitta.app`. The bundle has a local ad hoc signature. In the app, connect an installed, signed-in official CLI and select each role's model and effort.

App data lives in `~/Library/Application Support/Sitta`. To run with separate test data:

```sh
SITTA_APP_DATA=/absolute/test/directory target/macos/debug/Sitta.app/Contents/MacOS/Sitta
```

## Checks

```sh
./scripts/check.sh
```

Run on macOS. The script checks Rust formatting, Clippy, Rust tests, the timeline viewer's Node tests, and Swift/native protocol tests. Real-subscription tests are ignored by default; their annotations list the required environment variables. Run them with `--ignored` only when subscription use is authorized.

## Code and documents

- [`crates/sitta-core/src`](crates/sitta-core/src): task storage, roles and crews, orchestration, verification, process ownership, and provider adapters.
- [`crates/sitta-desktop/src`](crates/sitta-desktop/src): app host, settings, and Swift bridge.
- [`apps/macos`](apps/macos): native screens and app lifecycle. `NativeRequests.swift` defines requests; `NativeTypes.swift` documents response-field semantics.
- [`crates/sitta-core/tests`](crates/sitta-core/tests): local protocol peers and opt-in subscription tests of maintained product contracts.
- [`scripts`](scripts): build and check entry points.
- [Product decisions](docs/product-contract.md), [known limits and validation scope](docs/limitations.md), [working instructions](AGENTS.md), and [contributing](CONTRIBUTING.md).
