# Sitta desktop foundation

macOS용 실행 기반이다. 현재 화면과 아이콘은 임시이며 실제 모델이나 사용자 프로젝트를 수정하지 않는다. 모의 제공사가 로컬 파일을 쓰고 자식 프로세스를 실행하므로 구독 없이 중단·폴백·복구를 검증할 수 있다.

## 실행

Node.js 22.12 이상, Rustup, Xcode Command Line Tools가 필요하다. Rust 버전과 도구는 루트의 `rust-toolchain.toml`을 따른다. 저장소 루트에서:

```sh
npm ci --prefix apps/desktop
npm run tauri --prefix apps/desktop -- dev
```

작업과 기록은 앱 데이터 경로의 `foundation/sitta.sqlite`, 모의 파일은 같은 경로의 `workspaces/`에 저장한다. 창 닫기는 숨기기이며 Dock에서 다시 열 수 있다. 앱 종료 또는 ⌘Q는 실행기 정리 후 종료한다. 두 앱이 같은 저장소를 동시에 열 수 없다.

## 확인할 동작

정상 완료, 80% 한도에 따른 폴백, 종료 불명확 시 쓰기 차단, 오래된 사용량과 유료 API 배정 차단을 선택할 수 있다. 같은 작업 공간은 한 작업만 쓰며 동시 실행은 최대 2개다. 폴백을 허용하면 주 제공사의 오래된 값·한도 도달 시 모의 폴백을 평가한다. 유료 API 경로는 항상 차단한다.

모의 사용량은 앱 실행 중 같은 버킷의 모든 작업에 공유된다. 한도 도달 이후 새 작업도 이를 적용하며, 모든 작업이 끝난 뒤 **모의 한도 초기화**로 다시 시험할 수 있다. 이 값은 실제 계정 조회가 아니며 앱 재시작 시 초기화된다.

비정상 종료 후 작업은 일시정지하고 해당 작업 공간을 잠근다. 현재는 범용 실행기 소유권을 재확인하는 기능이 없어 자동 재개·잠금 해제를 제공하지 않는다. 다른 이름의 모의 작업 공간에서 계속 시험할 수 있다. 종료 불명확 시나리오도 실제 프로세스를 정리한 뒤 근거 부족을 주입해 이 잠금을 시험한다.

## 검증

```sh
npm run build --prefix apps/desktop
npm run format:check --prefix apps/desktop
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml --check
cargo clippy --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml -- --test-threads=2
```

Rust 테스트는 정책·중복/늦은 이벤트·저장 복구와 실제 모의 부모/자식 프로세스 종료, 동시 배정, 공유 한도, 폴백, 쓰기 중지를 확인한다. CI에서도 모델을 호출하지 않는다.

## 범위

현재 실행 경로는 앱 내부 모의 제공사뿐이다. 80%·신선도 30초·최대 2개·8초 실행 제한은 fixture 설정이다. 모의 파일을 쓰는 프로세스 그룹만 추적하며 임의의 분리·원격 작업이나 악의적인 코드를 격리하는 보안 장치는 아니다. 실제 제공사·Git 작업 공간·유료 예산 예약/정산·사용자 설정·독립 모델 검증·완전한 작업 재개는 다음 단계다. 테스트용 완료 파일 검사는 개발 과제의 품질 검증을 대체하지 않는다.
