<p align="right"><a href="README.md">English</a> | <b>한국어</b></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.gif">
  <img src="docs/assets/banner-light.gif" alt="네 조각이 모여 B가 되는 Bremen 표식">
</picture>

<h3 align="center">쓰던 AI 코딩 CLI들이 한 작업을 팀으로 맡는다.</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/Swift-6.2-B8842F?labelColor=22252A" alt="Swift 6.2">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen은 이미 쓰는 AI 코딩 CLI들을 한 팀으로 묶는 로컬 macOS 앱이다. 작업을 맡기면 리드 에이전트가 일을 역할에 나누고, 역할마다 사용자가 고른 CLI와 모델로 실행해 검증된 결과까지 이어 간다. CLI는 자기 도구·설정·로그인을 그대로 쓰고, Bremen은 사용자의 선택과 승인을 전한다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/app-ko-dark.png">
  <img src="docs/assets/app-ko-light.png" alt="Bremen 작업 화면: Codex의 리드가 Claude의 Architecture로 원인을 찾고 Codex의 Coding에 수정을 맡기며, 오른쪽에 바뀐 파일이 보인다">
</picture>

## 동작 방식

1. 로그인해 둔 CLI를 연결한다: Codex, Claude Code, Antigravity 중 하나면 된다.
2. Lead가 작업을 계획하고 팀의 다른 역할(Architecture, Coding 등)을 부른다. 역할마다 사용자가 고른 모델과 effort로 실행된다.
3. 역할은 Lead에게 보고하고, Lead는 실제 실행으로 결과를 확인하며 사용자가 정할 선택일 때만 묻는다.

## 빌드와 실행

macOS 26, Swift 6.2가 든 Xcode 26 또는 그 Command Line Tools, [고정한 Rust 툴체인](rust-toolchain.toml)이 필요하다.

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

빌드는 [product.json](product.json)에서 표시명과 고정 설치 식별자를 읽는다. 별도 테스트 데이터로 실행하려면 `DESKTOP_APP_DATA`에 절대 경로를 지정한다.
