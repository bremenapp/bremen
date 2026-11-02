# 구조

Bremen 0.1의 Task·Chat 경로는 기존 실행 소유권과 공식 CLI 어댑터를 재사용한다. 화면은 데스크톱 호스트와 Native 계약으로 연결하며, 사용자 결정과 알려진 한계는 [제품 기준](product-contract.md)에 둔다.

## 계층과 의존 방향

- `crates/app-core`는 SQLite 기록·팀 설정 사본·입력 전달·공식 CLI 연결·프로세스 소유권·워크트리를 관리한다.
- `crates/app-desktop`은 로컬 호스트 요청, 백그라운드 생성·메타데이터 조회, C 브리지와 앱 종료를 관리하며 코어를 호출한다.
- `apps/macos/NativeRequests.swift`는 호스트 요청을, `apps/macos/NativeTypes.swift`는 응답과 화면 데이터의 의미를 정의한다. `apps/macos/NativeClient.swift`와 `apps/macos/Bridge`가 Swift와 C 경계를 연결한다.
- 나머지 `apps/macos`는 화면·알림·창·절전 처리를 맡는다. 실행 사실은 Native 응답에서 읽고 화면 문자열로 실행 여부를 판단하지 않는다.
- 코어의 제공사별 처리는 `crates/app-core/src/providers` 경계를 거쳐 `crates/app-core/src/codex`, `crates/app-core/src/claude`, `crates/app-core/src/antigravity`에 둔다. Antigravity 구현과 저장 이력은 남기고 데스크톱의 새 선택 목록에서 숨긴다.

## Task와 Chat

- `crates/app-core/src/roles.rs`는 공유 역할 정의와 기본 팀을, `crates/app-core/src/crews.rs`는 저장된 팀과 작업별 설정 사본을 관리한다. 팀 수정은 이미 시작한 작업의 설정을 바꾸지 않는다.
- `crates/app-core/src/orchestration`은 Lead의 공식 세션과 역할 도구 호출을 이어 준다. 역할 선택·Review 시점·완료는 Lead의 판단이며 코드가 고정된 리뷰 순서를 강제하지 않는다.
- `crates/app-core/src/role_tools`는 역할 호출·질문·제목·완료·Plan 저장 도구를 제공한다. 도구는 현재 실행의 작업·역할·팀 범위 안에서 처리한다.
- `crates/app-core/src/task_plan.rs`는 제목·Archive·Chat 구분과 Lead가 작성한 Plan 사본을 보관한다. 할 일이나 결정은 구조화된 도구 입력을 저장하며 모델의 일반 응답을 해석하지 않는다.
- `crates/app-core/src/task_chat.rs`는 다음 Chat 턴의 모델 설정을 바꾼다. 설정 변경은 실행 중 허용하지 않고 기존 기록을 보존한다.
- Let Lead choose와 폴더 없음은 Lead 역할 하나를 복사한 Chat이며 조율 도구를 주지 않는다. 명시적 팀과 폴더 없음은 앱 관리 폴더의 Task다.
- Chat 승격은 기존 작업 ID를 유지한 채 Git 워크트리와 팀을 연결한다. 이전 작업 폴더의 Native 세션은 재사용하지 않고 저장된 대화로 문맥을 구성한다.

## 입력과 승인

- `crates/app-core/src/messages.rs`는 사용자 입력의 접수·전송 준비·확인을 구분한다. 전송 여부가 불확실한 입력을 자동으로 다시 보내지 않는다.
- `crates/app-core/src/attachment.rs`는 일반 파일을 앱 저장소에 복사하고 해시·소속·이름을 기록한다. 새 작업의 선택된 첨부만 최초 입력에 넣고, Task에 붙이지 않은 초안 파일은 보존 기간 뒤 정리한다.
- `crates/app-core/src/interactive`는 화면과 분리된 작업자·입력 대기·취소·종료 복구를 관리한다. 조회나 화면 전환은 작업을 시작하지 않는다.
- Native 승인에는 실제 제공사 요청과 현재 실행에만 유효한 영수증을 붙인다. 제공사가 제안한 권한 응답만 전달하고, stale·중복·다른 실행의 응답을 거절한다.
- Codex 질문은 `crates/app-core/src/codex/user_input.rs`에서 질문 ID별 답변을 검증한다. Claude AskUserQuestion은 `crates/app-core/src/claude/approval_choice.rs`에서 원래 질문 입력을 보존한 채 답변을 추가한다.
- `crates/app-core/src/providers/approval_choice.rs`는 호스트 접수 전에 응답 형식을 확인한다. 선택값이나 질문 답을 앱이 미리 정하지 않는다.

## 워크트리와 정리

- `crates/app-core/src/git_workspace`는 선택 브랜치의 커밋에서 Git의 공식 worktree 명령으로 브랜치와 폴더를 만든다. 원본 index·dirty 파일은 입력으로 사용하지 않는다.
- 소유 경로·디렉터리 정체성·Git 관리 경로·실행 lease를 확인한 뒤 생성·복원·제거한다. 중단된 체크아웃은 자동 재실행으로 부분 파일을 덮어쓰지 않는다.
- `.env` 복사는 Git의 ignored 목록에서 일반 파일만 고르며 링크를 따라 읽거나 목적지 파일을 덮어쓰지 않는다. 환경 파일 내용은 모델 입력이나 데이터베이스에 복제하지 않는다.
- 깨끗한 워크트리를 제거해도 Git 브랜치와 작업 이력을 보존한다. 새 입력이 오면 병합 전에는 같은 브랜치를 복원하고, 새 병합 관측 뒤에는 저장된 시작 브랜치에서 새 브랜치로 이어 간다.
- `crates/app-core/src/git_protection.rs`는 작업별 Git 메타데이터 쓰기 범위와 hook을 관리한다. hook은 원격 승인 경계를 대신하지 않는다.
- `crates/app-core/src/trash.rs`는 복구 기간·영구 삭제·중단된 정리를 관리한다. dirty 워크트리와 소유권을 확인하지 못한 폴더는 기록 삭제와 별개로 보존한다.

## 사용량과 수명주기

- `crates/app-core/src/report.rs`는 저장된 실행과 공식 사용량을 읽어 보고서를 만든다. 작성기 합계는 실행 구간의 합집합과 input·output 토큰의 보고된 합계이며 cache·reasoning 하위 수치를 중복 합산하지 않는다.
- `crates/app-core/src/interactive/overview.rs`는 페이지와 독립적인 응답 필요 수·실행 수·알림 상태를 만든다. 절전과 종료 확인은 알림 목록이 아닌 전역 실행 수를 사용한다.
- 공식 한도 대기는 같은 모델을 유지하고, 살아 있는 앱 작업자만 해제 시각 뒤 다시 admission을 확인한다. 앱 재시작은 저장된 입력이나 승인을 자동 실행하지 않는다.
- 실행 종료는 공식 종료 상태와 소유 프로세스 정리를 모두 확인한다. 정리 실패 중에는 lease와 종료 증거를 유지하며 취소나 호스트 종료가 정리를 건너뛰지 않는다.

## 데스크톱 연결

- `crates/app-desktop/src/host/app_host.rs`는 0.1의 `new_task`, `chat_settings`, `set_chat_model`, `promote_chat`, 첨부·Plan·Rename·Archive 요청을 받는다. 생성은 `crates/app-desktop/src/task_creation.rs`에서 준비하고 호스트가 선택된 첨부를 연결한 뒤 실행한다.
- Native 요청·응답의 필드와 화면 사용법은 Native 파일의 주석을 기준으로 한다. 새 화면은 NewTask를 사용하고 기존 생성 API의 current-folder·fallback 선택을 노출하지 않는다.
- 화면 담당자는 질문·승인 시트, Chat 모델 변경과 승격, Plan·첨부, Archive, 작업 합계와 전역 실행 수를 연결한다. 코어 구현과 화면 연결·실구독 검증은 별도로 확인한다.

## 별도 기록 API

`crates/app-core/src/work`와 `crates/app-core/src/conversations`에는 작업·일·결정·산출물의 별도 기록 API가 남아 있다. `crates/app-desktop/src/host/work_api.rs`와 `crates/app-desktop/src/host/conversation_api.rs`가 이 경로를 제공하지만, 이것을 0.1 Task 화면의 조율 구현 완료로 간주하지 않는다.

두 실행 경로 모두 기존 제공사 어댑터·프로세스 감독·승인 영수증·사용량 경계를 재사용한다. 서로 다른 작업 ID나 대화 ID를 같은 것으로 추정해 합치거나, 한 경로에서 다른 경로의 실행 권한 검사를 우회하지 않는다.
