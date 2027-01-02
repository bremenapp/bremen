<p align="right"><a href="README.md">English</a> | <b>한국어</b></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.gif">
  <img src="docs/assets/banner-light.gif" alt="네 조각이 모여 B가 되는 Bremen 표식">
</picture>

<h3 align="center">원하는 AI 모델을 고르고, 작업의 흐름을 연결한다.</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/TypeScript-6.0-B8842F?labelColor=22252A" alt="TypeScript 6.0">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen은 Lead를 통해 여러 AI 모델로 구성된 팀에 일을 맡기는 로컬 macOS 앱이다. 사용자가 목표를 전하면 Lead가 필요한 역할에 일을 맡기고 결과를 종합한다. Bremen은 공식 코딩 CLI를 연결하고 그 도구·설정·승인 흐름을 사용한다.

Bremen 0.1은 Lead와 팀 작업, 혼자 일하는 역할 하나에 하나의 작업 실행 경로를 사용한다. 결정과 한계는 [제품 기준](docs/product-contract.md), 계층과 구조 불변 규칙은 [구조](docs/architecture.md)에 정리한다.

## 사용 흐름

1. 목표를 쓰고 누가 일할지(Auto, 저장된 팀, 역할 하나)와 어디서 일할지(Git 폴더 또는 폴더 없음)를 골라 시작한다. 두 선택은 서로 독립이다.
2. Lead에게 지시한다. Lead가 역할에 일을 맡기고 결과를 받는 동안 역할 대화를 읽고, 저장된 Plan과 파일 변경을 확인한다.
3. 실행 중 추가한 지시는 다음 안전한 입력 경계에서 전달한다. 필요하면 중단하거나 재개하며, 혼자 일하는 역할 하나는 메시지와 이력을 유지한 채 모델을 바꾸거나 팀에 넘길 수 있다.

## 설치

Apple silicon Mac과 macOS 26이 필요하다. Bremen은 사용자의 구독으로 공식 Claude Code·Codex CLI를 실행하며, CLI 설치와 로그인은 앱 안에서 한다. Bremen은 Anthropic·OpenAI와 관계가 없다.

터미널에서 설치한다.

```sh
curl -fsSL https://github.com/bremenapp/bremen/releases/latest/download/install.sh | sh
```

스크립트는 Bremen을 응용 프로그램 폴더에 설치하고 연다. 그 뒤에는 Bremen이 스스로 업데이트한다.

[Releases](https://github.com/bremenapp/bremen/releases/latest)에서 `Bremen.dmg`를 받아 Bremen을 응용 프로그램 폴더로 끌어 설치할 수도 있다. Bremen은 Apple 공증을 받지 않아, 내려받은 사본의 첫 실행을 macOS가 막는다.

1. Bremen을 연다. macOS가 Bremen을 확인할 수 없다고 하면 완료를 누른다.
2. 시스템 설정의 개인정보 보호 및 보안을 연다. 다음 명령으로 열 수 있다.

   ```sh
   open "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension"
   ```

3. 보안 항목에서 그래도 열기를 누르고 확인한다. 이 버튼은 막힌 뒤 한 시간쯤 남는다.

## 첫 작업

1. Subscriptions에서 Claude(Claude Code)나 ChatGPT(Codex) 중 하나의 **Connect**를 누른다. 이 Mac에서 해당 CLI에 이미 로그인했다면 그 계정으로 연결된다. 브라우저가 열리면 로그인을 마치고 Bremen으로 돌아온다.
2. **Choose a folder**를 누른다. 프로젝트를 선택하고 **Use this folder**를 누르거나, Bremen이 폴더를 만들도록 **Continue without a folder**를 누른다.
3. New task에 목표를 적는다. **Auto**를 그대로 두면 Lead가 팀을 제안한다.

## 빌드와 실행

macOS 26, Xcode 26 또는 그 Command Line Tools, [고정한 Rust 툴체인](rust-toolchain.toml), 웹 화면을 빌드할 Node.js 20 이상과 npm이 필요하다.

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

빌드는 [product.json](product.json)에서 표시명과 고정 설치 식별자를 읽는다. 별도 테스트 데이터로 실행하려면 `DESKTOP_APP_DATA`에 절대 경로를 지정한다.

앱은 모든 화면을 웹 페이지(`apps/web`)로 그리는 Tauri 껍데기(`apps/shell`)다. `./scripts/build-macos.sh --debug`는 코어 응답을 모두 검사하는 디버그 앱을 빌드한다.

작업 중과 PR을 열기 전에 `./scripts/check.sh`를 실행한다. 로컬에서는 `origin/main`과 비교하고, PR에서는 병합 결과와 대상 브랜치의 기준 커밋을 비교해 변경 범위를 검사한다. 검사 범위를 판단할 수 없으면 전체 검사를 실행한다. `./scripts/check-contract.sh`는 코어의 Native 데이터 계약을 웹 페이지의 스키마로 오프라인에서 확인한다. `./scripts/build-web.sh --check`는 웹 페이지의 타입을 검사하고 테스트를 실행한다.

CI는 `main`에서 전체 검사를 실행한다. 로컬에서 전체를 검사하려면 `./scripts/check.sh --all`을 실행한다. 일반 검사는 모의 CLI를 사용한다. 전체 검사를 실행하거나 CLI 버전이나 실행 기록을 변경하면 Codex·Claude의 오프라인 호환성도 확인한다. 이 단계에는 Node.js와 npm이 필요하고 [테스트 의존성 잠금 파일](tools/test-cli/package-lock.json)의 두 CLI를 설치한다. `./scripts/check-cli.sh`로 이 단계만 실행할 수도 있다. 두 제공사 모두 별도 CLI 홈과 로컬 모의 서버를 사용하며 로그인이나 실구독 호출이 필요하지 않다.
