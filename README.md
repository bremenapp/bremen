# Sitta

Sitta is a local macOS ADE that connects AI coding agents by role and preserves work and verification across handoffs. The app shows the name Bremen; code, the bundle ID and the data folder keep the name Sitta.

## Build and run

Use macOS 26 or later, a macOS 26 SDK with Swift 6.2 or later (Xcode 26 or its Command Line Tools), and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh --debug
open target/macos/debug/Bremen.app
```

Omit `--debug` for a release build at `target/macos/release/Bremen.app`. The script builds the Rust core with `cargo build -p sitta-desktop`, builds the Swift package declared in [Package.swift](Package.swift) with `swift build`, and assembles and signs the bundle. `swift build` recompiles only the changed Swift files, but it does not notice a rebuilt Rust library, so after a Rust change run the script, which removes executables older than the library to force a relink.

The app and native checks use Swift 6 with main actor isolation by default. The Rust bridge keeps requests on its serial background queue. The bundle retains the existing system appearance through `UIDesignRequiresCompatibility`; adopting Liquid Glass is a separate design change.

macOS ties folder access to the app's code signature. The script signs with the `BREMEN_SIGN_IDENTITY` code signing identity (default `Bremen Dev`) when the keychain has it, so access you allow once survives rebuilds; otherwise it signs ad hoc, and macOS asks again after each build. After switching identities, macOS asks once more. To create a local self-signed identity once (keep the key out of the repository):

```sh
openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 3650 -subj "/CN=Bremen Dev" -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=critical,codeSigning"
openssl pkcs12 -export -legacy -inkey key.pem -in cert.pem -name "Bremen Dev" -passout pass:bremen -out bremen-dev.p12
security import bremen-dev.p12 -k ~/Library/Keychains/login.keychain-db -P bremen -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -l "Bremen Dev" ~/Library/Keychains/login.keychain-db
security add-trusted-cert -r trustRoot -p codeSign -k ~/Library/Keychains/login.keychain-db cert.pem
rm key.pem bremen-dev.p12
```

Sitta connects to an existing, signed-in Codex, Claude Code, or Antigravity CLI. It searches PATH and known installation locations or accepts an explicit executable path. Connection checks verify CLI capabilities without model calls: a missing required capability (billing, approval, termination, account, models) refuses the connection, and a missing optional one connects while the settings screen names what was not confirmed.

At launch and once a day, Sitta checks connected CLI versions without model calls or polling on Home reads. Settings offers **Update and reconnect** for an older, untested or rejected version. After showing the exact command and executable path for confirmation, Sitta runs only `claude update`, `codex update` or `agy update`, displays the output and exit code, and checks the connection again. Tasks using that CLI must finish first; new runs using it wait until maintenance ends. Sitta never constructs package-manager commands or falls back to an installer. Missing CLIs and failed self-updates link to official installation instructions with a copyable command for manual use.

Task history and quota identities are preserved; pre-release provider-key compatibility is documented in [known limits](docs/limitations.md#저장성능). GPT and Claude accounts use separate official CLI login profiles; settings supports adding accounts, changing their limits and retrying registration. A usage limit waits for explicit account/model selection and never rotates accounts automatically.

App data lives in `~/Library/Application Support/Sitta`. Its `diagnostics.log` records failed app requests, CLI process starts and exits, protocol failures and connection-check failures for field debugging, without prompts, outputs, file contents or credentials; it rotates once past 4 MiB and keeps one older generation. To run with separate test data:

```sh
SITTA_APP_DATA=/absolute/test/directory target/macos/debug/Bremen.app/Contents/MacOS/Sitta
```

## Checks

```sh
./scripts/check.sh        # what changed from origin/main
./scripts/check.sh --all  # every check, before a PR
```

Run on macOS. The script checks Rust formatting, source rules, Clippy, Rust tests, and the native checks under `apps/macos/tests`, which `swift build` compiles as executables next to the app. Without `--all` it runs only the checks the changed files need. Each step prints one line, and a failed step prints its log tail; full logs are in `target/check/`. Real-subscription tests are ignored by default; their annotations list the required environment variables. Run them with `--ignored` only when subscription use is authorized.

[`tools/rust-style`](tools/rust-style) checks source syntax without building the app and also runs in the Linux CI job. [AGENTS.md](AGENTS.md#rust-작업-규칙) defines the Rust rules that require review; [CONTRIBUTING.md](CONTRIBUTING.md#rust) explains the checks and their limits.

The adapters validate CLI versions at connection and execution time. Before supporting another version, verify authentication, model metadata, tool permissions, billing limits, cancellation, shutdown and session resume, then update the adapter and run the full checks.

Each linked worktree keeps its own `target/` and `.build/`, about 1.3–5 GB. `./scripts/clean-worktrees.sh` removes them from worktrees whose work reached `main` (HEAD in `origin/main` or a merged PR) and keeps the source and uncommitted changes; `--dry-run` only lists them.

## Code and documents

- [`crates/sitta-core/src`](crates/sitta-core/src): task storage, roles (`roles.rs`) and crews (`crews.rs`: saved crews, ad-hoc compositions and the pinned crew revision a task runs with), orchestration, verification, process ownership, and the provider adapters `codex`, `claude` and `antigravity`. Parent modules declare submodules and re-export their APIs; implementations live in the leaf files, such as `codex/codex_attempt.rs` and `interactive/task_controller.rs`.
- [`providers/client.rs`](crates/sitta-core/src/providers/client.rs): provider identity and enum dispatch. [`providers/properties.rs`](crates/sitta-core/src/providers/properties.rs) defines the CLI properties used by account registration, credits, recommendations, usage projection and installation metadata.
- [`orchestration/workflow.rs`](crates/sitta-core/src/orchestration/workflow.rs) runs the lead and nested role sessions. `orchestration/prompt.rs` sends plain instructions and saved reports; `storage.rs` persists execution boundaries; `session.rs` preserves approval and shutdown handling; `activity.rs` supplies timeline events. [`role_tools/tools.rs`](crates/sitta-core/src/role_tools/tools.rs) defines crew roles and the lead tools `sitta_title`, `sitta_ask` and `sitta_finish`; `role_tools/http.rs` carries Antigravity's MCP calls. Provider plans remain in `native_plan.rs` as display events.
- [`thread/item.rs`](crates/sitta-core/src/thread/item.rs), `thread/projection.rs` and `thread/storage.rs`: materialized display items, incremental projection, revision deltas and item-count paging. `timeline/journal.rs` preserves the raw journal for audit and reports. `ThreadStore.swift` applies those display deltas and caches Markdown; `ThreadTypes.swift` decodes them and `TrunkView.swift` renders and scrolls them with SwiftUI.
- [`crates/sitta-desktop/src`](crates/sitta-desktop/src): app host, settings, and Swift bridge. [`host/app_host.rs`](crates/sitta-desktop/src/host/app_host.rs) supplies the ordered provider list and presentation metadata; [`connections.rs`](crates/sitta-desktop/src/connections.rs) and [`cli_updates.rs`](crates/sitta-desktop/src/cli_updates.rs) use the shared CLI properties.
- [`apps/macos`](apps/macos): native screens and app lifecycle, built as the `Sitta` library target. `NativeRequests.swift` defines requests; `NativeTypes.swift` documents response-field semantics. `AppModel.swift` shares host provider metadata with the screens, `Chooser.swift` uses it to group model choices, and `Theme.swift` maps brand keys to colors with a neutral fallback. `App/` holds the entry point, `Bridge/` the C module for the Rust bridge, and `tests/` the native checks. `Fonts/` bundles Geist, Geist Mono and Pretendard under the SIL Open Font License; the build copies them into the app.
- [`crates/sitta-core/tests`](crates/sitta-core/tests): local protocol peers and opt-in subscription tests of maintained product contracts.
- [`scripts`](scripts): build and check entry points.
- [Product decisions](docs/product-contract.md), [known limits and validation scope](docs/limitations.md), [working instructions](AGENTS.md), and [contributing](CONTRIBUTING.md).
