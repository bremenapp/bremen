# Sitta

Sitta is a local macOS ADE that connects AI coding agents by role and preserves work and verification across handoffs.

## Build and run

Use macOS 14 or later, Swift 6 or later, and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh --debug
open target/macos/debug/Sitta.app
```

Omit `--debug` for a release build at `target/macos/release/Sitta.app`. The bundle has a local ad hoc signature. In Settings, choose a provider and click Connect. Sitta installs its supported CLI and checks the existing sign-in; if needed, Open Login launches the provider's official login in Terminal. Finish signing in, close that window, and check the connection in Sitta. Choose each role's model and effort after connecting. Update downloads run alongside work and apply when work is idle. Version information and recovery actions are under Details. Sitta keeps its CLI in its own folder and preserves your terminal installation.

App data lives in `~/Library/Application Support/Sitta`. To run with separate test data:

```sh
SITTA_APP_DATA=/absolute/test/directory target/macos/debug/Sitta.app/Contents/MacOS/Sitta
```

## Checks

```sh
./scripts/check.sh
```

Run on macOS. The script checks Rust formatting, Clippy, Rust tests, the timeline viewer's Node tests, and Swift/native protocol tests. Real-subscription tests are ignored by default; their annotations list the required environment variables. Run them with `--ignored` only when subscription use is authorized.

To check upstream releases against the adapter allowlists without installing or calling a model:

```sh
python3 scripts/check-cli-releases.py
```

Exit status 1 means a newer release needs compatibility work; 2 means a feed could not be checked. The `CLI release compatibility` workflow runs this check daily and on demand, with results in its job summary. It never expands the allowlists. Before supporting a new version, verify authentication, model metadata, tool permissions, billing limits, cancellation, shutdown and session resume, then update the adapter and run the full checks. GitHub's billing and Actions availability determine whether scheduled checks can run.

The optional installation check downloads the currently supported official macOS packages into a temporary directory, verifies their hashes and versions, and makes no model calls:

```sh
cargo test -p sitta-desktop official_supported_packages_install_without_changing_global_clients -- --ignored --nocapture
```

## Code and documents

- [`crates/sitta-core/src`](crates/sitta-core/src): task storage, roles and crews, orchestration, verification, process ownership, and provider adapters.
- [`crates/sitta-desktop/src`](crates/sitta-desktop/src): app host, settings, and Swift bridge.
- [`apps/macos`](apps/macos): native screens and app lifecycle. `NativeRequests.swift` defines requests; `NativeTypes.swift` documents response-field semantics. `Fonts/` bundles Geist, Geist Mono and Pretendard under the SIL Open Font License; the build copies them into the app.
- [`crates/sitta-core/tests`](crates/sitta-core/tests): local protocol peers and opt-in subscription tests of maintained product contracts.
- [`scripts`](scripts): build and check entry points.
- [Product decisions](docs/product-contract.md), [known limits and validation scope](docs/limitations.md), [working instructions](AGENTS.md), and [contributing](CONTRIBUTING.md).
