<p align="right"><b>English</b> | <a href="README.ko.md">한국어</a></p>

<p align="center">
  <img src="docs/assets/bremen-mark.svg" width="88" height="88" alt="Bremen mark">
</p>

<h1 align="center">Bremen</h1>

<p align="center">Your AI coding CLIs, working one task as a crew.</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/Swift-6.2-B8842F?labelColor=22252A" alt="Swift 6.2">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen is a local macOS app that brings the AI coding CLIs you already use into one crew. You give it a task; a lead agent splits the work among roles and carries it through to a verified result. The CLIs keep their own tools, settings and logins, and Bremen relays your choices and approvals.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/app-dark.png">
  <img src="docs/assets/app-light.png" alt="A Bremen task: the lead and its roles at work in the center, the changed files in the panel on the right">
</picture>

## How it works

1. Connect the CLIs you are signed in to: Codex, Claude Code or Antigravity. One is enough.
2. The Lead plans the task and calls the other roles in your crew, such as Implementation and Verification, each on the model and effort you chose.
3. Roles report back to the Lead, which checks the result against real runs and asks you only when the choice is yours.

## Build and run

Requires macOS 26, Xcode 26 or its Command Line Tools with Swift 6.2, and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```
