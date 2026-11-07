<p align="right"><a href="README.md">English</a> | <b>한국어</b></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.gif">
  <img src="docs/assets/banner-light.gif" alt="네 조각이 모여 B가 되는 Bremen 표식">
</picture>

<h3 align="center">원하는 AI 모델을 고르고, 작업의 흐름을 연결한다.</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26-B8842F?labelColor=22252A" alt="macOS 26">
  <img src="https://img.shields.io/badge/Swift-6.2-B8842F?labelColor=22252A" alt="Swift 6.2">
  <img src="https://img.shields.io/badge/Rust-1.98-B8842F?labelColor=22252A" alt="Rust 1.98">
</p>

Bremen은 Lead를 통해 여러 AI 모델로 구성된 팀에 일을 맡기는 로컬 macOS 앱이다. 사용자가 목표를 전하면 Lead가 필요한 역할에 일을 맡기고 결과를 종합한다. Bremen은 공식 코딩 CLI를 연결하고 그 도구·설정·승인 흐름을 사용한다.

Bremen 0.1은 Lead와 팀 작업에 하나의 Task 실행 경로를 사용한다. 결정과 한계는 [제품 기준](docs/product-contract.md), 현재 코드 배치는 [구조](docs/architecture.md)에 정리한다.

## 사용 흐름

1. 목표와 팀, 필요한 경우 Git 폴더를 골라 시작한다. Let Lead choose와 폴더 없음을 고르면 모델 하나로 대화하는 Chat이 된다.
2. Lead에게 지시한다. Lead가 역할에 일을 맡기고 결과를 받는 동안 역할 대화를 읽고, 저장된 Plan과 파일 변경을 확인한다.
3. 실행 중 추가한 지시는 다음 안전한 입력 경계에서 전달한다. 필요하면 중단하거나 재개하며, Chat은 메시지와 이력을 유지한 채 모델을 바꾸거나 Task로 전환할 수 있다.

## 빌드와 실행

macOS 26, Swift 6.2가 든 Xcode 26 또는 그 Command Line Tools, [고정한 Rust 툴체인](rust-toolchain.toml), 웹 화면을 빌드할 Node.js 20 이상과 npm이 필요하다.

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

빌드는 [product.json](product.json)에서 표시명과 고정 설치 식별자를 읽는다. 별도 테스트 데이터로 실행하려면 `DESKTOP_APP_DATA`에 절대 경로를 지정한다.

앱은 SwiftUI에서, 모든 화면을 웹 페이지(`apps/web`)로 그리는 Tauri 껍데기(`apps/shell`)로 옮기는 중이다. 옮기기를 마칠 때까지 스크립트는 Swift 앱을 빌드하고, `./scripts/build-macos.sh --tauri`는 같은 번들 ID와 서명 정체성으로 Tauri 앱을 빌드한다.

작업 중에는 `./scripts/check.sh`를 실행한다. `./scripts/check-native-core.sh`는 코어와 Native 데이터 계약을 Swift 타입과 웹 페이지의 스키마 양쪽에서 오프라인으로 확인한다. `./scripts/build-web.sh --check`는 웹 페이지의 타입을 검사하고 테스트를 실행한다.

PR을 열기 전에는 `./scripts/check.sh --all`을 실행한다. 일반 검사는 모의 CLI를 사용하며, 전체 검사는 Codex·Claude의 CLI 호환성 단계를 별도로 실행한다. 이 단계에는 Node.js와 npm이 필요하고 [테스트 의존성 잠금 파일](tools/test-cli/package-lock.json)의 두 CLI를 설치한다. `./scripts/check-cli.sh`로 이 단계만 실행할 수도 있다. 두 제공사 모두 별도 CLI 홈과 로컬 모의 서버를 사용하며 로그인이나 실구독 호출이 필요하지 않다.
