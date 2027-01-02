<p align="right"><b>English</b> | <a href="README.ko.md">한국어</a></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.gif">
  <img src="docs/assets/banner-light.gif" alt="Bremen, with its four-part B coming together">
</picture>

<h3 align="center">Choose your AI models. Keep the work connected.</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/TypeScript-6.0-B8842F?labelColor=22252A" alt="TypeScript 6.0">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen is a local macOS app for working with a team of AI models through a Lead. You give the Lead your goal; it delegates to roles as needed and brings their results together. Bremen connects official coding CLIs and uses their tools, settings and approval flows.

Bremen 0.1 uses one task execution path for Lead and team work and for one role working alone. See the [product contract](docs/product-contract.md) for decisions and limitations, and [architecture](docs/architecture.md) for the layers and structural invariants.

## Workflow

1. Start with a goal, choose who works (Auto, a saved team or one role), and choose a Git folder or no folder. The two choices are independent.
2. Send instructions to the Lead. Read role conversations as the Lead delegates work and collects results; follow the saved Plan and file changes.
3. Add instructions during execution for delivery at the next safe input boundary, or stop and resume the work. One role working alone can change models or hand the task to a team while keeping its messages and history.

## Install

Bremen needs a Mac with Apple silicon and macOS 26. It runs the official Claude Code and Codex CLIs with your own subscriptions; Bremen installs them and signs you in from the app. Bremen is not affiliated with Anthropic or OpenAI.

Install it from Terminal:

```sh
curl -fsSL https://github.com/bremenapp/bremen/releases/latest/download/install.sh | sh
```

The script installs Bremen in Applications and opens it. Bremen then updates itself.

You can also download `Bremen.dmg` from [Releases](https://github.com/bremenapp/bremen/releases/latest) and drag Bremen to Applications. Bremen is not notarized by Apple, so macOS blocks the first launch of a downloaded copy:

1. Open Bremen. When macOS says it cannot verify Bremen, click Done.
2. Open Privacy & Security in System Settings. This command opens it:

   ```sh
   open "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension"
   ```

3. Under Security, click Open Anyway, then confirm. The button stays for about an hour after the block.

## First task

1. In Subscriptions, click **Connect** for either Claude (Claude Code) or ChatGPT (Codex). If you’re already signed in through that CLI on this Mac, Bremen uses that account. If your browser opens, sign in and return to Bremen.
2. Click **Choose a folder**. Select a project and click **Use this folder**, or click **Continue without a folder** to let Bremen create one.
3. Describe the goal in New task. Leave **Auto** selected to have the Lead propose a team.

## Build and run

Requires macOS 26, Xcode 26 or its Command Line Tools, the [pinned Rust toolchain](rust-toolchain.toml), and Node.js 20 or later with npm for the web screens.

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

The build reads the display name and fixed installation IDs from [product.json](product.json). To run with separate test data, set `DESKTOP_APP_DATA` to an absolute directory path.

The app is a Tauri shell (`apps/shell`) that draws every screen from a web page (`apps/web`). `./scripts/build-macos.sh --debug` builds a debug app that validates every core reply.

Run `./scripts/check.sh` during development and before opening a PR. It checks changes against `origin/main`. PR checks use the proposed merge and its base commit. If the script cannot determine which checks apply, it runs the full suite. `./scripts/check-contract.sh` checks the core's Native data contract offline against the web page's schemas. `./scripts/build-web.sh --check` type-checks and tests the web page.

CI runs the full suite on `main`. To run it locally, use `./scripts/check.sh --all`. Ordinary tests use fixture CLIs. The full suite and changes to the pinned CLIs or their captures also run offline compatibility checks for Codex and Claude. This stage requires Node.js and npm and installs both CLIs from [the test dependency lockfile](tools/test-cli/package-lock.json). Run `./scripts/check-cli.sh` to check it directly. Both drivers use isolated CLI homes and local mock servers, with no login or real subscription calls.
