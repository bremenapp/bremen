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

Bremen은 여러 AI 모델과의 작업을 한곳에서 진행하는 로컬 macOS 앱이다. 사용자가 어떤 모델에 무엇을 맡길지 정하고, 각 대화를 독립적으로 이어가며, 선택한 메시지나 결과를 다른 대화에 전달한다. Bremen은 공식 코딩 CLI를 연결하고 그 도구·설정·승인 흐름을 활용한다.

Rust 코어와 데스크톱 호스트에는 독립 대화 실행 경로가 있다. 아래 동작은 합의한 설계이며, 화면은 아직 팀과 Lead 구조를 사용한다. 결정과 한계는 [제품 기준](docs/product-contract.md), 새 구조와 현재 코드 배치는 [구조](docs/architecture.md)에 정리한다.

## 설계한 동작

1. 모델을 골라 대화를 바로 시작한다. 관련 대화는 필요할 때 작업으로 묶는다.
2. 각 모델은 사용자가 맡긴 범위에서 일한다. 사용자는 지시를 추가하거나 다음 실행의 설정을 바꾸고, 필요하면 실행을 중단한다.
3. 선택한 내용과 출처를 다른 대화에 전달한다. 같은 대화에서는 모델을 바꿔도 최신 진행을 이어간다.

## 빌드와 실행

macOS 26, Swift 6.2가 든 Xcode 26 또는 그 Command Line Tools, [고정한 Rust 툴체인](rust-toolchain.toml)이 필요하다.

```sh
./scripts/build-macos.sh
open target/macos/release/Bremen.app
```

빌드는 [product.json](product.json)에서 표시명과 고정 설치 식별자를 읽는다. 별도 테스트 데이터로 실행하려면 `DESKTOP_APP_DATA`에 절대 경로를 지정한다.

작업 중에는 `./scripts/check.sh`를 실행한다. `./scripts/check-native-core.sh`는 코어와 Native 데이터 계약을 오프라인으로 확인하며, 실구독 시험은 화면 통합 뒤 별도 지시로 진행한다.
