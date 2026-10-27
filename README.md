<p align="right"><b>English</b> | <a href="README.ko.md">한국어</a></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.gif">
  <img src="docs/assets/banner-light.gif" alt="Bremen, with its four-part B coming together">
</picture>

<h3 align="center">Your AI coding CLIs, working one task as a team.</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/Swift-6.2-B8842F?labelColor=22252A" alt="Swift 6.2">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen is a local macOS app that turns the AI coding CLIs you already use into one team. Give it a task, and a lead agent splits the work among roles, each on the CLI and model you chose, and carries it through to a verified result. The CLIs keep their own tools, settings and logins; Bremen relays your choices and approvals.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/app-en-dark.png">
  <img src="docs/assets/app-en-light.png" alt="A Bremen task: the Lead on Codex has Architecture on Claude find the bug, then Coding on Codex fix it, with the changed files on the right">
</picture>

## How it works

1. Connect the CLIs you are signed in to: Codex, Claude Code or Antigravity. One is enough.
2. The Lead plans the task and calls the other roles in your team, such as Architecture and Coding, each on the model and effort you chose.
3. Roles report back to the Lead, which checks the result against real runs and asks you only when the choice is yours.

## Build and run

Requires macOS 26, Xcode 26 or its Command Line Tools with Swift 6.2, and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

The build reads the display name and fixed installation IDs from [product.json](product.json). To run with separate test data, set `DESKTOP_APP_DATA` to an absolute directory path.
