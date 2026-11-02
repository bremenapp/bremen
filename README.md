<p align="right"><b>English</b> | <a href="README.ko.md">한국어</a></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.gif">
  <img src="docs/assets/banner-light.gif" alt="Bremen, with its four-part B coming together">
</picture>

<h3 align="center">Choose your AI models. Keep the work connected.</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/Swift-6.2-B8842F?labelColor=22252A" alt="Swift 6.2">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen is a local macOS app for working with multiple AI models in one place. You choose which model to ask, continue each conversation independently, and pass selected messages or results between conversations. Bremen connects official coding CLIs and uses their tools, settings and approval flows.

The Rust core and desktop host provide an independent conversation execution path. The workflow below describes the agreed design; the screens still use a team and Lead structure. See the [product contract](docs/product-contract.md) for decisions and limitations, and [architecture](docs/architecture.md) for the proposed structure and current code layout.

## Planned workflow

1. Choose a model and start a conversation. Group related conversations into a task when useful.
2. Let each model work within the scope you assign. Add instructions, change the settings for the next run, or stop a run when needed.
3. Send selected context and its source to another conversation. Change models within a conversation while continuing its latest progress.

## Build and run

Requires macOS 26, Xcode 26 or its Command Line Tools with Swift 6.2, and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

The build reads the display name and fixed installation IDs from [product.json](product.json). To run with separate test data, set `DESKTOP_APP_DATA` to an absolute directory path.

Run `./scripts/check.sh` during development. `./scripts/check-native-core.sh` checks the core and Native data contract offline; subscription trials wait for a separate instruction after screen integration.
