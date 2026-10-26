<p align="right"><a href="README.md">English</a> | <b>한국어</b></p>

<p align="center">
  <img src="docs/assets/bremen-mark.svg" width="88" height="88" alt="Bremen 표식">
</p>

<h1 align="center">Bremen</h1>

<p align="center">쓰던 AI 코딩 CLI들이 한 작업을 크루로 맡는다.</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/Swift-6.2-B8842F?labelColor=22252A" alt="Swift 6.2">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen은 이미 쓰는 AI 코딩 CLI들을 한 크루로 묶는 로컬 macOS 앱이다. 작업을 맡기면 리드 에이전트가 일을 역할에 나눠 맡기고 검증된 결과까지 이어 간다. CLI는 자기 도구·설정·로그인을 그대로 쓰고, Bremen은 사용자의 선택과 승인을 전한다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/app-dark.png">
  <img src="docs/assets/app-light.png" alt="Bremen 작업 화면: 가운데에서 리드와 역할이 일하고 오른쪽 패널에 바뀐 파일이 보인다">
</picture>

## 동작 방식

1. 로그인해 둔 CLI를 연결한다: Codex, Claude Code, Antigravity 중 하나면 된다.
2. Lead가 작업을 계획하고 크루의 다른 역할(Implementation, Verification 등)을 부른다. 역할마다 사용자가 고른 모델과 effort로 실행된다.
3. 역할은 Lead에게 보고하고, Lead는 실제 실행으로 결과를 확인하며 사용자가 정할 선택일 때만 묻는다.

## 빌드와 실행

macOS 26, Swift 6.2가 든 Xcode 26 또는 그 Command Line Tools, [고정한 Rust 툴체인](rust-toolchain.toml)이 필요하다.

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```
