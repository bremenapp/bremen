# 구조

Bremen은 세 계층이며 의존은 위에서 아래로만 흐른다.

| 계층 | 디렉터리 | 책임 |
|---|---|---|
| Rust 코어 `app-core` | `crates/app-core/src` | 작업·역할·팀 저장, 리드와 역할 실행, 제공사 어댑터, 봉쇄·종료 확인, 사용량 판정, 화면에 그릴 표시 항목 |
| 데스크톱 호스트 `app-desktop` | `crates/app-desktop/src` | 앱 설정·계정 연결·CLI 업데이트, 요청과 응답, Swift가 부르는 C FFI |
| Swift 앱 | `apps/macos` | 화면과 앱 수명주기. 요청 정의는 `apps/macos/NativeRequests.swift`, 응답 필드의 의미는 `apps/macos/NativeTypes.swift` |

- 제공사 어댑터는 `crates/app-core/src/codex`, `crates/app-core/src/claude`, `crates/app-core/src/antigravity`이고, 제공사 정체성과 dispatch는 `crates/app-core/src/providers/client.rs`, CLI 성질은 `crates/app-core/src/providers/properties.rs`에 있다.
- 사용량 전용 읽기·실행 전 읽기·연결 검사는 `crates/app-core/src/providers/client.rs`에서 따로 dispatch하며, `crates/app-core/src/providers/rehearsal.rs`는 실행 파일별 리허설 결과를 식별한다. 화면 갱신은 `apps/macos/AppModel.swift`의 스케줄러와 `crates/app-desktop/src/usage_refresh.rs`를 거쳐 기존 메타데이터 파서에 저장한다.
- `crates/app-core/src/providers/connection_evidence.rs`는 연결에서 확인한 실행 파일·모델·기능 증거를, `connection_cache.rs`는 작업자들이 공유하는 연결과 카탈로그를 보관한다. 전체 검사로 갱신한 증거와 새 사용량 상한은 `crates/app-core/src/metadata_policy.rs`의 호스트 쓰기 경계를 거쳐 저장하며, 호스트 종료는 이 경계를 닫는다.
- 역할 도구와 리드 실행은 `crates/app-core/src/role_tools`와 `crates/app-core/src/orchestration`, 표시 항목은 `crates/app-core/src/thread`에 있다. `crates/app-core/src/role_tools/history.rs`는 현재 작업의 저장 기록을 크기 상한 안에서 읽고, `crates/app-core/src/orchestration/role_question.rs`는 직접 질문의 역할 실행과 대기 상태 복귀를 맡는다.
- 모델 추천 표는 `crates/app-core/data/role-recommendations.json`이다.
- 테스트: Rust 단위 테스트는 각 모듈 옆에, 제공사 프로토콜 피어와 통합 테스트는 `crates/app-core/tests`, 네이티브 검사는 `apps/macos/tests`에 있다.
- 제품 메타데이터는 `product.json`에 있으며 코어가 빌드에 포함하고 C 브리지로 Swift에 전달한다. 앱 문구와 macOS 패키징은 같은 표시명을 쓰고, 저장 값·프로토콜 이름·설치 식별자는 표시명과 독립적이다.
- 빌드·검사 진입점은 `scripts`, Rust 구문 검사는 `tools/rust-style`이다. 사용법은 각 스크립트의 머리 주석에 있다.

## 의존 방향

- Swift는 호스트 응답을 그릴 뿐 표시 상태를 계산하지 않는다. 대화의 표시 항목도 코어가 만들어 저장한다.
- 호스트는 코어에만 의존한다. 코어는 UI를 모른다.
- 제공사별 차이는 `crates/app-core/src/providers`의 dispatch와 성질 안에만 둔다. 코어의 다른 모듈은 `codex`·`claude`·`antigravity` 모듈을 직접 쓰지 않는다.
- 역할은 호스트에 도구로만 닿는다. 역할의 결과는 평문 보고다.

## 구조 불변 규칙

- 상주 프로세스가 없다. 앱이 꺼지면 아무것도 돌지 않고, 역할 도구의 HTTP 리스너도 그 연결 동안만 도는 스레드다.
- 판단용 모델 호출이 없다. 모델은 사용자가 맡긴 역할을 실행할 때만 부른다.
- 작업 기록은 SQLite 한 파일(`tasks.sqlite`)에, 앱 설정은 `settings.json`에 둔다. 앱은 DB 파일을 SQLite 밖에서 열지 않는다.
- 봉쇄는 각 CLI의 공식 샌드박스·권한 경로를 재사용한다. 공식 샌드박스가 작업 공간 쓰기까지 막는 Antigravity만 Bremen 울타리로 감싼다.
- 사용자의 CLI 설정은 상속하되 고치지 않는다.
