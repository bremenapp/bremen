# 구조

Bremen 0.1의 작업 경로는 기존 실행 소유권과 공식 CLI 어댑터를 재사용한다. 화면은 데스크톱 호스트와 Native 계약으로 연결하며, 사용자 결정과 알려진 한계는 [제품 기준](product-contract.md)에 둔다.

## 계층과 의존 방향

- `crates/app-core`는 SQLite 기록·팀 설정 사본·입력 전달·공식 CLI 연결·프로세스 소유권·워크트리를 관리한다.
- `crates/app-desktop`은 로컬 호스트 요청, 백그라운드 생성·메타데이터 조회와 앱 종료를 관리하며 코어를 호출한다. `crates/app-desktop/src/bridge.rs`의 `request`가 JSON 요청 하나를 받아 `{ok, data | error}` 응답을 돌려주고, `observe`가 변경 알림을 넘긴다.
- 실행 사실은 Native 응답에서 읽고 화면 문자열로 실행 여부를 판단하지 않는다.
- `apps/web`은 TypeScript와 Preact로 쓴 페이지다. `scripts/build-web.sh`가 esbuild로 페이지와 `apps/web/fonts`의 글꼴을 묶고, `apps/shell`이 빌드할 때 묶인 페이지를 실행 파일에 넣는다. 페이지가 화면 상태를 가지며, `apps/web/src/native/requests.ts`가 호스트 요청을, `apps/web/src/native/types.ts`의 스키마 하나가 Native 응답의 타입·런타임 검사와 화면 데이터의 의미를 함께 정의한다.
- `apps/shell`은 Tauri 껍데기다. `scripts/build-macos.sh`가 이 실행 파일에 `apps/shell/Info.plist`와 아이콘을 붙여 번들을 만들고 `product.json`의 번들 ID와 서명으로 서명한다. 창 하나에 웹뷰 하나를 앱이 끝날 때까지 두고, 페이지의 `core` 요청을 전용 스레드에서 `app-desktop`의 `request`로 그대로 넘기며, 변경 알림은 `observe`로 받아 이벤트로 전한다. 메인 창의 권한(`apps/shell/capabilities/main.json`)은 Bremen 명령과 이벤트 수신뿐이고, 플러그인은 Rust에서만 부른다.
- 첨부 그림은 `apps/shell/src/attachments.rs`의 `attachment` 스킴이 메인 창에만, 데이터 폴더의 첨부 안 파일만 준다. 사용자 정의 스킴은 브라우저 탭을 포함한 모든 웹뷰가 보므로 Tauri의 asset 프로토콜은 쓰지 않는다.
- 껍데기에는 창·메뉴·종료 확인·절전·Dock 아이콘·배지·메뉴 막대 항목·작업 링크·파일 선택·클립보드·알림·외부 링크와 경로 열기만 남긴다. 메뉴 막대 항목(`apps/shell/src/tray.rs`)은 페이지가 Home에서 골라 `set_status`로 보낸 목록만 그리고, 알림 클릭·링크(`apps/shell/src/link.rs`)·메뉴 막대 선택은 모두 `window::open_task`로 작업을 연다. 페이지가 듣기 전에 온 작업은 `ready`가 넘긴다. tao가 처리하지 않는 `applicationShouldTerminate:`는 `apps/shell/src/native.rs`가 앱 델리게이트에 더해, 메뉴의 Quit·Dock·로그아웃의 종료가 모두 페이지의 확인을 거친다. 이 요청은 나중에 답하고, 페이지가 실행 중인 일을 확인해 질문할 것이 없으면 코어를 멈춘 뒤 `end_quit`으로 종료를 허락해 로그아웃이 이어지며, 질문할 것이 있으면 먼저 거절한 뒤 창을 띄워 묻는다. 어떤 경로로 끝나든 종료 이벤트에서 코어 종료를 끝까지 부른다.

## 웹 화면

- 파일은 네 층으로 나눈다. `apps/web/src/native`는 Native 계약(스키마·요청·껍데기 호출), `apps/web/src/app`은 화면 상태와 화면이 쓰는 계산, `apps/web/src/ui`는 여러 화면이 함께 쓰는 부품과 토큰, `apps/web/src/screens`는 창의 뿌리(`App.tsx`)와 화면이다. 아래 층은 위 층을 가져오지 않고, 한 화면에서만 쓰는 부품은 그 화면 파일이나 화면 이름의 하위 폴더에 둔다.
- 앱 상태는 `apps/web/src/app/store.ts`의 `Store`에 둔다. 앱 전체(Home, 새 작업, 설정, 팀, 칸 목록과 포커스)는 `apps/web/src/app/model.ts`의 `AppModel`이, 칸 하나에 보이는 작업(코어 보기, 대화, 작성기 초안, 오른쪽 패널, 그 작업의 동작)은 `apps/web/src/app/taskView.ts`의 `TaskView`가 자기 `Store`로 들고, 값은 두 클래스의 메서드만 바꾼다. 분할 보기는 `TaskView` 둘을 나란히 두며 작업 화면 컴포넌트는 `AppModel` 대신 `TaskView`를 받는다. 칸을 바꾸면 새 `TaskView`를 만들고, 초안·첨부·답 영수증처럼 작업에 묶인 값은 `AppModel`이 작업 ID로 보관한다. 화면은 `useStore(store, 고르기)`로 필요한 조각만 읽어 그 조각이 바뀔 때만 다시 그린다. 상태를 모델 도우미에 넘기는 화면은 `useStoreKeys`에 자기와 도우미가 읽는 필드를 모두 적는다. 바뀌지 않는 패치는 아무 화면도 깨우지 않으므로, 새 객체를 만들지 말고 바뀐 값만 넘긴다.
- 대화 항목은 양이 많아 `apps/web/src/app/thread.ts`의 `ThreadStore`가 따로 들고 `version`만 상태에 올린다. 항목 행은 리비전이 같으면 다시 그리지 않는다. 대화 화면(`apps/web/src/screens/thread/Thread.tsx`)은 보이는 곳에서 600pt 안의 항목만 그리고, 나머지 자리는 그렸던 행의 높이를 항목 ID로 기억해(`window.ts`) 여백으로 채운다. 찾기 막대가 열린 동안은 찾기가 페이지 글을 읽도록 불러온 항목을 모두 그린다.
- 코어 요청은 `apps/web/src/native/requests.ts`의 요청 함수와 `call`로만 보낸다. 디버그 빌드는 모든 응답을 스키마로 검사하고 릴리스 빌드는 검사하지 않는다. 껍데기 기능은 `apps/web/src/native/host.ts`의 `native`, 껍데기 이벤트는 `on`으로 받는다.
- 코어의 변경 알림은 `core-changed` 이벤트로 오고 `AppModel.changed`가 범위별로 다시 읽을 것을 표시한다. 알림은 바뀐 작업을 밝히고 칸은 자기 작업이 바뀔 때만 다시 읽는다. 저장소는 연결마다 임시 트리거로 바뀐 행의 작업을 모으고, 팀·계정처럼 여러 작업이 보여 주는 행이 바뀌면 모든 칸이, 계정 사용량처럼 Home만 보여 주는 행이 바뀌면 Home만 다시 읽는다. 다시 읽기는 앱과 칸마다 타이머 하나가 모아 범위마다 한 번만 보내고, 실패한 범위만 따로 물러난다. 화면은 직접 다시 읽지 않는다.
- 공통 부품은 `apps/web/src/ui`에 있다. 버튼은 `Button`(`tactile`로 row·ghost·solid·plain, `data-tip`으로 도움말, 세로로 쌓인 컨트롤은 `data-tip-side`로 옆에), 고르기는 `Chooser` 팝오버 하나, 동작 메뉴와 오른쪽 클릭은 `showMenu`의 시스템 메뉴, 확인 창은 `showDialog`·`present`, 모델 글은 `Markdown`, 접는 긴 글은 `Folded`, 역할 표시는 `RoleTile`, 상태 표시는 `Spinner`·`TurnDot`·`ProblemMark`, 기호는 `Icon`·`Glyph`·`ProviderMark`, 둘이나 셋 중 하나 고르기는 `Segments`, 사용량 다시 읽기는 `UsageRefreshButton`을 쓴다. 바뀐 파일 줄은 `FileRow`·`FileCounts`, diff는 `DiffView`, 워크스페이스 파일 미리보기는 `FilePreview`·`DraftPreview`, 입력창 공통 부분(높이, 붙여 넣은 파일, 첨부 칩, 오류 줄)은 `messageBox`, 초 단위로 바뀌는 시각은 `useNow`가 맡는다. 글을 보내는 입력창은 `sendsOnReturn`을 붙여 한글 조합 중 Return을 조합 확정 뒤 보내기로 처리하고, Return이나 화살표를 받는 다른 처리기는 먼저 `composingKey`로 조합 중인 키를 거른다. `@`로 고른 경로 알약은 `pillEditing`이 지킨다. 입력기가 Backspace를 가져가면 WebKit이 keydown 뒤에 지우므로 삭제는 `beforeinput`에서 받고, 이미 포커스된 입력창의 클릭에는 click이 오지 않으므로 캐럿 보정은 `selectionchange`에서 한다. 창 이동과 확대는 화면마다 드래그 영역을 두지 않고 `titleBar`가 창 맨 위 띠 하나에서 처리한다.
- 색·글자·간격 토큰은 `apps/web/src/ui/theme.css`의 CSS 변수이고, 밝은 모양과 어두운 모양을 같은 이름으로 정의한다. 화면 CSS는 모양에 따라 달라지는 색을 직접 쓰지 않고 토큰을 쓴다. 화면 치수와 동작 상수에는 그 CSS나 코드 옆에 `Product decision:` 주석을 둔다.
- effort 값과 한도 카드의 판단(다시 확인 가능 여부, 답의 전송 형태)은 `apps/web/src/app/effort.ts`의 순수 함수로 두고 시험한다.
- 팀 제안은 질문 시트(`apps/web/src/screens/WaitSheet.tsx`)가 Native 작업 응답의 `team_proposal`로 그리고, 승인은 `approve_team` 동작으로, 반려는 질문에 대한 답글로 보낸다. 모델 이름과 effort 레일은 Teams와 함께 `apps/web/src/ui/RoleSettings.tsx`를 쓴다. 승인 때 타일은 작성기 아래 `[data-who-chip]` 칩으로 내려가며, 칩이 없거나 동작 줄이기면 움직이지 않는다.
- 페이지 시험은 `apps/web/tests`에 `node:test`로 쓰고 `scripts/build-web.sh --check`가 형 검사와 함께 돌린다. 껍데기와 코어가 필요한 시험은 `apps/web/tests/support/shell.ts`의 가짜 껍데기로 명령과 코어 응답을 정해 `AppModel`을 그대로 돌린다. 화면 그리기는 실제 앱에서 확인한다.

## 작업

- `crates/app-core/src/roles.rs`는 공유 역할 정의와 기본 팀을, `crates/app-core/src/crews.rs`는 저장된 팀과 작업별 설정 사본을 관리한다. 팀 수정은 이미 시작한 작업의 설정을 바꾸지 않는다. 팀 사본의 역할은 그 팀의 지침·모델·effort(`RoleOverride`)를 함께 저장하고, `roles::customize`가 이를 공유 값 위에 덮어 실행 값과 역할 지침을 정한다. 프롬프트와 Lead의 팀 명단은 그 결과를 읽으므로, 공유 역할을 고쳐 팀 revision을 새로 써도 팀의 값은 남는다.
- `crates/app-core/src/task_settings.rs`는 데스크톱 실행 설정을 작업 생성과 같은 트랜잭션에서 한 번 저장하고, 사본이 없는 기존 작업은 상속 켬으로 읽는다. 후속 역할 실행·재개·팀으로 넘기기는 같은 사본을 사용한다.
- `crates/app-core/src/orchestration`은 Lead의 공식 세션과 역할 도구 호출을 이어 주며, 새 Task Lead 실행마다 읽기 전용 purpose를 적용한다. 기존 실행과 팀 설정 사본은 보존하고 혼자 일하는 역할은 쓰기를 허용한다. 역할 선택·Review 시점·완료는 Lead의 판단이며 코드가 고정된 리뷰 순서를 강제하지 않는다. `crates/app-core/src/orchestration/direct.rs`는 받는 역할 호출(`user_messages.to_attempt`)이 있는 메시지를 Lead 턴 사이에 그 호출의 대화와 목적으로 실행하고(`Attempt.question_for`), Lead의 `action`은 건드리지 않는다. Lead가 받은 마지막 직접 턴은 `Workflow.delivered_exchange`, Lead의 일을 멈춰 세운 호출은 `Workflow.paused_for`에 두며, 다음 Lead 입력의 `role_exchanges` 조각이 넘기지 않은 대화를 싣는다.
- `crates/app-core/src/role_tools`는 역할 호출(`team_call`)·질문·제목·완료·Plan 저장 도구를 제공하며 역할 호출 설명에는 필요한 결과와 관련 경로·참조를 지정하도록 안내한다. 도구 정의에는 역할 이름을 넣지 않는다. Codex의 dynamicTools는 스레드를 시작할 때만 정해지므로, 작업 중 팀이 바뀌어도 같은 도구로 부르기 위해서다. `team_call`은 역할 ID나 이름을 받고, 코드는 그 역할이 작업의 현재 팀 사본에 하나만 있는지와 Lead가 아닌지만 확인한다. `team_call` 이전에 시작한 세션의 `team_role_N` 호출도 팀 사본의 위치로 받는다. `team_history`는 호출 식별자와 보고 바이트 위치로 저장된 보고 전문을 나누어 읽되 기존 기록 조회를 유지한다. Lead가 부른 `review` 호출만 역할 도구 `team_block` 하나를 받으며, Lead의 도구 목록은 바뀌지 않는다.
- `crates/app-core/src/blocking_problem.rs`는 Review가 연 문제와 해결 표시를 `blocking_problems` 표에 두고, 해결할 때 두 Review 사이의 쓰기 호출을 `Store::calls_diff`로 비교해 줄 수와 diff 한 덩어리를 같은 기록에 저장한다. 작업 응답은 저장된 기록만 읽고 diff를 다시 계산하지 않는다. 화면에서는 `apps/web/src/app/catches.ts`가 Review 줄에 문제를 붙이고 고친 호출과 재검사를 접는다.
- 팀 명단(역할 ID·이름·지침 앞 320자)은 `crates/app-core/src/orchestration/prompt.rs`가 Lead 입력에 넣는다. 새 세션에는 늘 넣고, 재개한 세션에는 마지막으로 전한 팀 사본 revision(`Workflow.roster`)과 달라졌을 때만 다시 넣는다.
- `crates/app-core/src/orchestration/auto_team.rs`는 팀 제안을 맡는다. Auto 작업은 Lead만 있는 `auto` 구성으로 시작하고, 첫 Lead 턴은 명단 대신 저장된 역할 목록을 받아 `team_propose`로 저장된 역할과 새 역할을 이유와 함께 제안한다. 제안을 받을 때 새 역할의 표식이 팀이나 저장된 역할과 겹치면 거절하고, 없으면 비어 있는 첫 표식을 붙인다. 제안은 `team_ask`처럼 턴을 멈추고 질문의 선택지처럼 `Workflow.team_proposal`에 저장된다. 승인 여부는 `Workflow.auto_team`에 두며, 승인 전 `team_call`은 이 저장 상태를 보고 거절한다. 제안에 대한 답글은 반려로 기록하고, Auto 승인 전이면 다음 Lead 입력에 다시 제안하라는 줄을 붙인다. 승인 뒤와 저장된 팀의 Lead도 같은 `team_propose`로 팀에 없는 역할을 제안하며, 명단에 팀에 없는 저장된 역할의 id와 이름 한 줄을 받는다. `Store::approve_team`은 제안 경계에서 한 트랜잭션으로 새 역할을 역할 생성 규칙대로 저장하고, 승인한 팀을 같은 팀의 다음 revision으로 작업에 연결하며, 승인 문장을 사용자 메시지로 남긴다. 역할과 다르게 고른 모델·effort는 팀의 값으로 기록하고, `Store::copy_crew`가 승인한 팀을 현재 역할 revision의 저장된 팀으로 복사한다. 저장된 팀의 첫 추가는 `CrewConfig.origin`에 출처 팀을 적은 작업 전용 사본(`ad_hoc`)을 만들어 연결하므로 저장된 팀은 바뀌지 않고, 기록부는 사본의 호출을 출처 팀에 센다. 역할 하나의 작업을 Add a team으로 넘길 때도 `task_chat::seat_lead`가 같은 Auto 상태로 Lead를 앉힌다.
- `crates/app-core/src/task_plan.rs`는 제목·Archive·역할 하나 표시(`chat` 열, 이름은 옛것)와 Lead가 작성한 Plan 사본을 보관한다. 할 일의 역할·진행 상태와 결정의 출처는 구조화된 도구 입력을 저장하며, 역할 이름·표식은 작업에 고정된 팀에서 읽는다.
- `crates/app-core/src/task_chat.rs`는 혼자 일하는 역할의 다음 턴 모델 설정을 바꾸고, `hand_to_team`으로 그 작업을 같은 폴더의 팀에 넘긴다. 둘 다 실행 중에는 받지 않고 기존 기록을 보존한다.
- New task의 `who`는 Auto·저장된 팀·역할 하나이고 어디서(폴더 없음·Git 폴더)와 독립이다. 폴더가 없으면 앱 관리 폴더, Git 폴더면 같은 워크트리 생성 경로를 쓴다.
- 역할 하나는 `roles::alone`이 그 역할만 담은 ad hoc 팀 사본을 고정하고 그 역할이 스스로 이끈다. `require_lead`는 역할이 하나뿐인 ad hoc 사본만 예외로 두고 저장된 팀에는 Lead를 요구한다.
- 팀으로 넘기기는 작업 ID를 유지한다. 폴더가 있으면 같은 폴더에서 팀 사본만 바꾸고, 폴더가 없던 작업은 고른 Git 폴더의 새 워크트리로 옮긴다. Lead의 배정이 바뀌므로 Native 세션은 재사용하지 않고 저장된 대화로 문맥을 구성한다.

## 입력과 승인

- `crates/app-core/src/messages.rs`는 사용자 입력의 접수·전송 준비·확인을 구분한다. 전송 여부가 불확실한 입력을 자동으로 다시 보내지 않는다.
- `crates/app-core/src/orchestration/prompt.rs`는 Lead가 쓴 지침을 보존하고 역할의 매 호출 입력에 공통 보고 계약과 목적별 형식을 붙인다. 새 Lead 세션은 호출별·전체 바이트 상한 안에서 최근 호출의 지침·보고를 우선 복원하고 잘림·생략과 전문 조회 방법을 표시하며, 재개한 Lead에는 보고를 다시 넣지 않고 기존 새 입력 전달을 유지한다. 이전 Lead 응답은 새 세션의 문맥 복원에만 넣는다. `scripts/analyze-claude-context.py`는 저장된 앱 입력 바이트와 Claude 요청별 토큰을 구분하고, Lead 입력을 앱 조각·자기 명령 출력·전달된 역할 보고·새 세션에 다시 넣은 보고로 귀속하고, 역할 호출의 요청·시작·종료 시각으로 지연을 계산하며 모델이나 토큰 계산 API를 호출하지 않는다.
- `crates/app-core/src/attachment.rs`는 일반 파일을 앱 저장소에 복사하고 해시·소속·이름을 기록한다. 새 작업의 선택된 첨부만 최초 입력에 넣고, Task에 붙이지 않은 초안 파일은 보존 기간 뒤 정리한다.
- `crates/app-core/src/interactive`는 화면과 분리된 작업자·입력 대기·취소·종료 복구를 관리한다. 조회나 화면 전환은 작업을 시작하지 않는다.
- `crates/app-core/src/role_identity.rs`는 요청과 알림의 역할 이름·표식을 작업의 팀 사본에서 읽는다. 대기 수는 현재 요청 뒤에 도착한 플랫폼 요청만 센다.
- Native 승인에는 실제 제공사 요청과 현재 실행에만 유효한 영수증을 붙인다. 제공사가 제안한 권한 응답만 전달하고, stale·중복·다른 실행의 응답을 거절한다.
- `crates/app-core/src/claude/native.rs`는 기본적으로 사용자 확장을 상속하며, Task Lead에는 `--disallowedTools`로 Bremen과 겹치거나 작업 밖 세션에 닿는 내장 도구 열을, `read_only`·`work`·`review` 역할에는 Agent를 뺀 아홉을 제외한다. 시스템 프롬프트에서 Lead에는 Bremen 역할 도구로 위임하도록, 역할에는 플랫폼 도구·스킬·확장·내부 위임을 맡은 역할 안에서 쓰고 결과를 Bremen에 보고하도록 안내하며 Chat의 기존 지시는 유지한다. 적용 여부와 목록은 `crates/app-core/src/claude/protocol.rs`의 세션 상태에 저장해 재개 시 보존한다. `crates/app-core/src/claude/claude_attempt.rs`는 입력 전 샌드박스 검증과 함께 CLI가 보고한 활성 거부 규칙을 세션의 목록으로 확인하고, 새 실행과 재개 실행의 init 도구 목록에 제외 대상이 있으면 실행을 오류로 끝낸다. init의 Agent 호환 이름인 Task 검사는 Lead에만 적용한다. 작업의 상속 설정을 끄면 선택된 CLI 프로필과 작업 폴더에서 `plugin list --json`으로 읽은 사용자 플러그인 ID를 `enabledPlugins`에서 끄고, `--disable-slash-commands`와 `--strict-mcp-config`로 스킬·사용자 MCP를 제외한다. 설정 소스와 지침 파일·설정 파일 hook은 유지하고 플러그인 hook은 해당 플러그인과 함께 제외하며, Bremen 역할 도구는 기존 SDK MCP 연결로 등록한다.
- `crates/app-core/src/claude/sandbox.rs`는 읽기 전용 실행의 쓰기 도구를 거절하고 워크트리·Git 메타데이터를 공식 sandbox denyWrite에 넣으며 Read·검색·Bash는 유지한다. 이 파일 쓰기 경계는 Task Lead의 내장 도구 제외와 별도로 적용한다. `crates/app-core/src/claude/session.rs`와 `crates/app-core/src/claude/claude_attempt.rs`는 읽기 전용 Lead도 세션을 저장·재사용하고 Review의 새 세션 정책은 유지한다.
- `crates/app-core/src/codex/isolation.rs`는 Task Lead에 공식 `:read-only` 프로필을 적용하며 모든 역할에서 Bremen 제어 DB의 접근 금지를 공식 파일 권한에 넣어 저장된 명령 허용 규칙의 샌드박스 우회를 막는다. 명령의 인라인 추가 권한은 끄고 공식 `request_permissions` 도구를 켜며, 적용된 프로필과 권한 기능을 모델 실행 전에 확인한다.
- `crates/app-core/src/codex/resume_guard.rs`는 Task Lead가 아닌 Codex 실행에 `resume_agent`를 막는 session-flag `PreToolUse` hook과 그 hook 하나의 신뢰 해시를 넣고, 입력 전에 app-server의 config/read로 hook 기능과 선언을, hooks/list로 신뢰 상태와 해시를 확인한다. 해시는 고정한 CLI 버전의 값이며 `scripts/check-cli.sh`의 실제 CLI 검사가 다시 확인한다. Task Lead는 `crates/app-core/src/codex/runtime.rs`가 Codex 하위 에이전트를 끄고 그 설정을 입력 전에 확인한다.
- `crates/app-core/src/codex/codex_attempt.rs`는 제공사 설정의 지시·작업 지시와 DB 차단 프로필의 공식 권한 요청 지시를 합쳐 `developerInstructions`로 전달한다. 처음 실행과 재개 모두 `request_permissions`로 추가 파일 권한을 요청하도록 안내하며, `crates/app-core/src/codex/native.rs`는 읽기 전용 Lead의 다음 턴에도 공식 세션을 재사용한다. Codex의 사용자 MCP·스킬 상속은 기존 동작을 유지하며 Claude 상속 스위치를 적용하지 않는다.
- Codex 질문은 `crates/app-core/src/codex/user_input.rs`에서 질문 ID별 답변을 검증한다. Claude AskUserQuestion은 `crates/app-core/src/claude/approval_choice.rs`에서 원래 질문 입력을 보존한 채 답변을 추가한다.
- `crates/app-core/src/interactive/task_controller.rs`는 제공사별 검증 함수로 사용자 응답 형식을 확인한다. 선택값이나 질문 답을 앱이 미리 정하지 않으며, 거절에 붙인 지시는 영수증 확인 후 저장하고 공식 거절 뒤 전달한다.

## 워크트리와 정리

- `crates/app-core/src/git_workspace`는 선택 브랜치의 커밋에서 Git의 공식 worktree 명령으로 브랜치와 폴더를 만든다. 원본 index·dirty 파일은 입력으로 사용하지 않는다.
- `crates/app-core/src/git_workspace/git_setup.rs`는 저장소가 아닌 폴더의 첫 커밋 내용을 임시 Git 디렉터리로 세고, 확인받은 뒤 `git init`과 첫 커밋을 만든다. 호스트의 `project_info`가 그 미리보기를, `set_up_git`이 실행을 맡는다.
- 소유 경로·디렉터리 정체성·Git 관리 경로·실행 lease를 확인한 뒤 생성·복원·제거한다. 중단된 체크아웃은 자동 재실행으로 부분 파일을 덮어쓰지 않는다.
- `crates/app-core/src/git_workspace/workspace_retry.rs`는 중단된 체크아웃의 명시적 재시도를 맡는다. 경로·소유권·시작 커밋을 확인한 사본에 토큰을 붙이고, 같은 작업에 새 경로와 브랜치를 배정한다. 이전 경로와 Git 등록은 별도 기록으로 보존하고, 복원할 커밋과 전체 변경의 기준 커밋을 구분한다.
- `.env`와 `.worktreeinclude` 복사는 Git의 ignored 목록에서 일반 파일만 고르며 링크를 따라 읽거나 목적지 파일을 덮어쓰지 않는다. `.worktreeinclude` 패턴 판정은 `git ls-files --exclude-from`에 맡기고, 그 결과 중 Git이 무시하는 파일만 복사한다. 이 복사의 실패는 작업 생성을 막지 않고 `GitWorkspace.include_error`에 남는다. 복사한 파일 내용은 모델 입력이나 데이터베이스에 복제하지 않는다.
- 깨끗한 워크트리를 제거해도 Git 브랜치와 작업 이력을 보존한다. 새 입력이 오면 병합 전에는 같은 브랜치를 복원하고, 새 병합 관측 뒤에는 저장된 시작 브랜치에서 새 브랜치로 이어 간다.
- `crates/app-core/src/git_workspace/workspace_snapshot.rs`는 기존 tree 생성기로 호출 시작·끝과 복원 전 백업을 만들고 숨은 ref로 고정하며 호출별 diff·복원·취소·ref 정리를 맡는다. `crates/app-core/src/store.rs`는 입장·종료 경계에서 실행 lease를 유지한 채 SQLite 쓰기 트랜잭션 밖에서 캡처하고, 짧은 트랜잭션에서 소유권을 다시 확인해 checkpoint JSON에 지문과 스냅숏을 별도로 저장한다. 시작 캡처와 저장은 CLI 실행 전에 끝낸다.
- 복원은 Git 작업 잠금 안에서 checkpoint에 실행 배제 상태를 먼저 영속화한다. SQLite 쓰기 트랜잭션 밖에서 백업을 캡처해 파일 변경 전에 저장하고, 백업과 대상의 차이 경로만 임시 인덱스로 복원한다. 실제 인덱스를 HEAD에 맞추고 새 지문을 저장한 뒤 배제를 해제한다. 중간 종료로 남은 배제 상태는 백업을 이용한 명시적 복구까지 유지하며, 백업 저장 전에 중단됐으면 복원을 재시도한다. `crates/app-core/src/interactive/task_controller.rs`는 실행 중이거나 오래된 화면 요청을 거절하고 `crates/app-core/src/orchestration/prompt.rs`는 복원 사실을 입력에 붙이며 수신 확인은 대화별 `prompt_inputs`에 남긴다.
- `crates/app-core/src/git_protection.rs`는 작업별 Git 메타데이터 쓰기 범위와 hook을 관리한다. hook은 원격 승인 경계를 대신하지 않는다.
- 변경 패널의 조회는 실행 중 작성자나 관측 경합을 준비 중 상태로 반환한다. 비교 엔진의 실행·소유권 검사는 유지하며, 준비 중 응답으로 부분 파일 목록이나 작성자 귀속을 확정하지 않는다.
- `crates/app-core/src/trash.rs`는 복구 기간·영구 삭제·중단된 정리를 관리한다. dirty 워크트리와 소유권을 확인하지 못한 폴더는 기록 삭제와 별개로 보존한다.

## 사용량과 수명주기

- `crates/app-core/src/claude/protocol.rs`는 계정 전체 창을 원래 ID와 표시 정보로 보존하고, 명시적 거절과 모델별 창의 검증되지 않은 매핑을 차단한다. 과금 설정 증거는 나이로 만료시키지 않으며 캐시된 `get_usage`가 생략하면 보존한다. `crates/app-core/src/claude/native.rs`는 갱신 필요 오류를 재조회하되 실행과 승인을 유지하고, 실제 승인 거부는 사유를 기록한 뒤 중단한다. `crates/app-core/src/codex/protocol.rs`는 `primary`·`secondary`의 기간을 실제 한도로 읽고 계정 사용 허용·제품 매핑·명시적 차단을 검증한다.
- `crates/app-core/src/policy.rs`는 Claude의 미등록 계정 전체 창을 승인에서 제외하고, Codex의 미등록 기간에는 앱의 기본 상한과 관측 유효기간을 적용한다. 저장된 기간별 제한은 우선하며 승인 대상 관측이 하나도 없으면 실행을 막는다.
- `crates/app-desktop/src/host/quota_settings.rs`는 앱이 정한 기본 기간만 설정에 등록하며, Claude의 추가 계정 전체 창과 Codex의 새 기간으로 정책 목록을 늘리지 않는다.
- `crates/app-core/src/store.rs`는 쿼터 승인 실패를 기존 시도별 이벤트에 저장하고 오류 타임라인과 진단 로그에 남긴다. `crates/app-core/src/orchestration/workflow.rs`는 정리가 끝난 뒤 저장된 사유를 읽어 Lead의 중단 상태나 역할 실패 보고로 전달하며, 한도 도달은 기존 한도 대기를 유지한다.
- `crates/app-core/src/report.rs`는 저장된 실행과 공식 사용량을 읽어 보고서를 만든다. 작성기 합계는 실행 구간의 합집합과 input·output 토큰의 보고된 합계이며 cache·reasoning 하위 수치를 중복 합산하지 않는다.
- `crates/app-core/src/record_book.rs`는 저장된 실행과 공식 사용량을 역할·팀별로 세어 Teams의 기록을 만든다. 영구 삭제 직전에 그 작업의 호출을 `record_book` 표에 숫자로만 옮기고, 읽을 때는 남은 작업의 실행과 이 표를 합친다. 달력은 `apps/web/src/ui/Grass.tsx`가 보는 사람의 날짜로 그린다.
- `crates/app-core/src/interactive/overview.rs`는 페이지와 독립적인 응답 필요 수·실행 수·알림 상태를 만든다. 절전과 종료 확인은 알림 목록이 아닌 전역 실행 수를 사용한다.
- 공식 한도 대기는 Native 질문을 숨기고 해제 시각과 같은 모델을 유지하며, 살아 있는 앱 작업자만 해제 시각 뒤 다시 admission을 확인한다. 앱 재시작은 저장된 입력이나 승인을 자동 실행하지 않는다.
- `crates/app-core/src/lead_stop_reason.rs`는 구조화된 계정·통신 오류를 로그인 종료와 연결 단절로 구분해 저장한다. CLI 응답 문구를 해석해 분류하지 않는다.
- `crates/app-core/src/interactive/connection_retry.rs`는 확인된 연결 단절 뒤 같은 작업자에서 재시도를 기다린다. 공식 메타데이터를 새로 읽은 뒤 기존 admission을 다시 거치며 계정·모델을 바꾸지 않는다. 입력 전달과 소유권이 확인된 경우에만 이어 가고, Stop·종료·로그인 해제는 대기를 끝낸다. 앱 재시작으로 이 작업자를 복원하지 않는다.
- `crates/app-core/src/role_stop.rs`는 위임된 역할의 현재 lease를 중단한다. 정리 뒤 Lead에게 lease를 돌려주며 전체 취소가 들어오면 Lead 중단을 우선한다.
- `crates/app-core/src/running_command.rs`는 종료하지 않은 도구의 첫 관측 시각을 제공한다. 시각은 이후 상태 갱신에도 유지하며, `crates/app-core/src/agent_tools.rs`는 시도 종료·복구 트랜잭션 안에서 결과를 관측하지 못한 명령을 Interrupted로 닫는다.
- `crates/app-core/src/thread`는 도구 관측을 시도·턴·항목 ID로 합쳐 첫 위치에서 최신 상태를 보여 준다. 이전 캐시의 중복 행은 대화를 열 때 합치고 저널은 보존한다.
- `crates/app-core/src/terminal.rs`는 사용자 전용 PTY와 셸·출력 버퍼·작업자를 소유하며, `crates/app-core/src/interactive/runtime.rs`가 작업별로 보관해 화면을 떼어도 수명을 유지한다. 터미널 바이트는 데이터베이스·타임라인·제공사 입력에 들어가지 않고, 시작·정리 메타데이터만 이벤트로 남겨 겹친 역할 스냅숏·diff의 독점 작성자 추정을 막는다.
- `crates/app-core/src/login_shell.rs`는 `getpwuid_r`로 계정 셸을 읽으며 CLI PATH 조회와 터미널이 함께 쓴다. 터미널은 `openpty`·`setsid`·`TIOCSCTTY`로 제어 터미널을 만들고, `crates/app-core/src/supervisor.rs`가 회수하지 않은 셸 자식으로 세션 ID를 고정한 채 libproc·`getsid`로 작업 제어 그룹 전체의 시작 식별자와 종료를 확인한다.
- 터미널의 백그라운드 읽기는 버퍼 상한을 지키며, Native의 세대 ID·바이트 커서·부분 입력 확인이 기존 직렬 Tauri 요청 경로를 지난다. 화면은 `apps/web/src/app/terminal.ts`가 읽기·쓰기·재시작을 맡고 `apps/web/src/screens/panel/Terminal.tsx`가 xterm.js에 원시 바이트를 쓰며, 렌더 완료 뒤 다음 읽기를 요청하고 터미널 숨기기는 소유권 해제 요청을 보내지 않는다.
- 터미널 소유권 가드는 스냅숏 복원·폴더 이동·정리와 충돌하며 모델 작업은 함께 실행할 수 있다. 복원과 이동의 호스트 경로는 먼저 셸을 정리하고, 정상 앱 종료는 작업과 셸의 정리를 모두 확인하며 새 앱 런타임은 이전 터미널의 미종료 메타데이터만 닫고 셸·출력을 복원하지 않는다.
- `crates/app-core/src/role_server.rs`와 `crates/app-core/src/server_socket.c`는 Darwin libproc으로 소유한 CLI 그룹과 터미널 세션의 TCP 수신 소켓을 읽는다. 서버 중단은 역할 또는 Terminal 소유자·프로세스 시작 식별자·현재 소유권을 다시 확인하고 종료를 관측한다.
- 실행 종료는 공식 종료 상태와 소유 프로세스 정리를 모두 확인한다. 입력을 제출하지 않은 Claude 실행은 시작한 턴·도구·제공사 작업이 없다는 어댑터 상태와 소유 프로세스 종료로 확인한다. 정리 실패 중에는 lease와 종료 증거를 유지하며 취소나 호스트 종료가 정리를 건너뛰지 않는다.

## 데스크톱 연결

- `crates/app-desktop/src/usage_refresh.rs`는 같은 CLI 조회에서 받은 검증된 이메일과 사용량 결과를 따로 호스트에 알린다. Claude 초기화 직후 이메일을 반영하고 조회 실패는 기존 사용량 사본을 보존하며, 종료는 이 화면용 조회 작업자를 기다리지 않는다.
- `crates/app-desktop/src/host/app_host.rs`는 보이는 작업마다 코어 보기 하나(분할 보기에서 둘)를 작업 ID로 들고, `open_task`의 `replace`로 같은 칸이 보이던 작업의 보기를, `close_view`로 닫은 칸의 보기를 닫는다. 창을 숨기는 `detach`는 모든 보기를 닫는다.
- `crates/app-desktop/src/host/app_host.rs`는 0.1의 `new_task`, `chat_settings`, `set_chat_model`, `promote_chat`, 첨부·Plan·Rename·Archive 요청을 받는다. 생성은 `crates/app-desktop/src/task_creation.rs`에서 요청 시점의 실행 설정 사본과 함께 준비하고 호스트가 선택된 첨부를 연결한 뒤 실행한다.
- 체크아웃 재시도는 같은 생성 작업자를 사용한다. 재시도 중에는 기존 작업의 실행을 막으며, 취소와 호스트 종료는 기존 작업을 Trash로 옮기지 않는다. 성공 뒤 실행을 시작하는 권한은 호스트에 둔다.
- 데스크톱 설정의 `task_execution`은 앱 설정 파일에 저장하며 `set_task_extensions`로 변경하고 Home으로 반환한다. Settings의 Accounts 아래 토글과 연결 정보의 상속 상태는 새 작업에 적용할 값을 표시하며, 실행 중인 작업이나 기존 작업의 사본은 갱신하지 않는다.
- Native 요청·응답의 필드와 화면 사용법은 Native 파일의 주석을 기준으로 한다. 새 화면은 NewTask를 사용하며 워크트리 생략 요청은 받지 않는다.
- `workspace_files`는 작업 폴더의 Git 추적·미추적 파일(무시 파일과 지워진 파일 제외)과 그 폴더의 상대 경로만 돌려주며 `@` 목록이 쓴다. 파일 내용은 읽지 않는다.
- 검색·파일 트리·프로젝트 이름 변경과 숨기기·추천 역할 추가·CLI 자체 업데이트 요청은 제거한다. 파일 미리보기는 `apps/web/src/ui/FilePreview.tsx` 하나가 맡아 워크스페이스의 이미지·페이지·Markdown·patch를 질문 시트의 선택지 preview와 Changes의 파일 화면에 그린다. 파일은 `apps/shell/src/preview.rs`의 `preview` 스킴이 메인 프레임이 `allow_preview`로 등록한 폴더 안의 실제 파일만 메인 창에 내주고, 페이지는 같은 출처 권한 없이 스크립트만 허용한 sandbox iframe에 그려 창·저장소·IPC에 닿지 못한다. 응답의 CSP에는 IPC 주소가 없고, 셸이 덧붙인 스크립트가 링크·폼 이동을 막고 페이지 폭을 부모에 알린다. 저장된 프로젝트 설정과 계정 연결 검사는 이력 호환과 복구에 남긴다.
- 작업 생성은 `who`를 담은 `new_task`, Thread 열기와 변경 조회는 `open_task`·`poll`, 페이지 조회는 `thread_earlier`·`thread_later`·`thread_around`, 대화 찾기는 `thread_find`로 모은다. 역할·팀·계정 상태 조회는 화면이 사용하는 Crews·Home 응답으로 제공하고, 선택한 첨부는 NewTask가 연결한다. 별도 첨부 목록·현재 폴더 변경·기본 팀 지정·옛 작업 생성 요청은 호스트 경계에서 받지 않는다.
- `crates/app-desktop/src/connections.rs`는 기존 CLI 로그인으로 연결 메타데이터를 확인한다. 앱 안의 계정 로그인·이름 변경·연결 취소·별도 검증 요청은 받지 않으며 저장된 계정·프로필의 조회와 연결 해제는 유지한다.
- 알림은 저장된 `NotificationPreferences`와 기본값을 읽고 변경 요청은 받지 않는다. `home.recommendations`는 Reset 표시에 남기며 자동 배정·기본 역할 복원은 개별 추천 적용 요청 없이 코어에서 수행한다.
- 크레딧 허용 정책 키는 기존 JSON을 읽을 때 무시하고 다음 설정 저장에서 제외한다. 과금 상태 관찰과 과거 실행 기록은 유지하며 SQLite 스키마는 바꾸지 않는다.
- `crates/app-desktop/src/cli_checks.rs`는 앱을 열 때 한 번 계정 연결의 메타데이터를 검사하고 결과 순서를 관리한다. CLI 업데이트 분류·설치 안내와 사용하지 않는 Home 상태는 제공하지 않는다.
- 화면 응답에서 제외한 모델 가용성 정보·작업 폴더 기준값·프롬프트 측정값은 코어 판단과 저장 이력에 남긴다. 역할 편집은 화면에 보이지 않는 실행 속성도 왕복 보존하며 저장 형식은 바꾸지 않는다.
- `apps/web/src/app/attemptFiles.ts`는 열린 역할 호출의 스냅숏·변경 파일을 읽고, 역할 대화(`apps/web/src/screens/thread/RoleConversation.tsx`)와 스레드 끝의 결과·복원 줄(`apps/web/src/screens/thread/Result.tsx`)은 오른쪽 패널(`apps/web/src/screens/panel/Panel.tsx`)의 파일 diff 화면을 재사용한다. diff는 `apps/web/src/app/diff.ts`가 patch를 옛·새 줄 번호가 있는 행으로 바꾸고 `apps/web/src/ui/DiffView.tsx`가 그린다. diff 줄 코멘트는 `apps/web/src/app/review.ts`가 페이지 안에 모으고 위치 정보를 붙인 메시지 글을 결정적으로 만들어 `TaskView.sendReview`로 기존 메시지 요청에 보낸다. 봤음 표시는 `apps/web/src/app/viewed.ts`가 파일 diff의 지문과 함께 페이지 저장소에 두고, 대화 속 파일 경로는 `apps/web/src/app/paths.ts`가 작업 폴더 파일 목록과 변경 목록에 있는 것만 링크로 정한다. Open 메뉴의 앱 아이콘은 셸의 `native::app_icon`이 NSWorkspace 아이콘에서 만든다. 복원 상태와 이후 역할 호출 수는 코어가 저장 기록에서 읽어 Native 작업 응답으로 전달한다. 역할 대화를 열면 `TaskScreen`이 그 호출을 `apps/web/src/app/directChat.ts`로 찾아 작성기의 받는 사람으로 넘기고, 작성기는 `message` 요청에 `to_attempt`를 붙인다.
- Diff의 동시 변경 검사는 `crates/app-core/src/presentation/workspace_read.rs`에 둔다. 비교 뒤 작업 활동이 바뀌면 파일 목록 대신 `updating`을 반환하며, 표시에서 쓰지 않는 파일별 작성자 계산은 하지 않는다.
- `scripts/check-contract.sh`는 화면 없이 실제 호스트 응답을 웹 페이지의 스키마로 검사하고, 페이지가 만든 요청을 Rust로 되돌려 확인한다. 검사 코드는 `apps/web/contract/check.ts`에 둔다.
- `tools/test-cli`는 실제 샌드박스 검사에 쓰는 Codex·Claude의 npm 의존성과 잠금 파일을 둔다. 일반 검사는 모의 CLI를 사용하고, `scripts/check.sh`의 전체 검사는 `scripts/check-cli.sh`를 별도 단계로 실행해 파일·프로세스 보호와 승인 범위를 확인하며, `.github/dependabot.yml`의 업데이트 PR도 같은 전체 검사를 거친다.

## 앱 안 브라우저

- `crates/app-core/src/task_port.rs`는 작업 ID에서 포트 블록을 계산한다. 저장하지 않고 같은 함수로 다시 구하며, Claude·Codex 연결이 CLI 프로세스 환경에 `BREMEN_PORT`를 넣고 `session_instructions`가 범위를 한 줄로 더한다. 브라우저 요청은 그 작업의 개발 서버 주소를 `home`으로 함께 넘긴다.
- `crates/app-core/src/browser.rs`는 `team_browser` 도구의 명세·입력 해석과 코드 규칙을 둔다. 열 수 있는 주소(http·https·about:blank), 프레임이 불러올 수 있는 주소, 프로젝트 폴더에서 정하는 프로필 ID, 다운로드 경로를 결정적인 함수로 정하고, 드라이버가 돌려준 글과 오류를 하나의 표시된 블록에 넣어 신뢰하지 않는 데이터로 넘긴다. 코어는 창을 모르고 호스트가 `browser::attach`로 등록한 `Driver`만 부른다.
- `crates/app-core/src/role_tools`는 드라이버가 등록된 동안 시작한 Task 실행에 브라우저 명세를 더한다. Lead는 팀 도구와 함께, 역할은 브라우저만 받으며 Claude의 도구 제외 목록은 도구 유무가 아니라 Lead 여부로 정한다. 호스트 도구를 지원하지 않는 CLI의 역할은 브라우저 없이 실행한다. 브라우저 호출은 다른 팀 도구와 달리 대화의 도구 단계로 기록하고, Codex에서도 역할 전환 경계를 기다리지 않는다.
- `crates/app-core/src/orchestration/workflow.rs`는 Lead와 역할의 같은 턴 처리에서 브라우저 호출을 실행한다. 프로필은 작업 워크트리가 아닌 원본 프로젝트 폴더로 정하고, 드라이버는 대기 중에도 작업 취소를 확인한다. 스크린숏은 Claude MCP의 `image`, Codex 동적 도구의 `inputImage`로 전달하며 저장 기록에는 넣지 않는다.
- `apps/shell/src/browser`는 Tauri 창 하나를 프로젝트마다 열고 capability를 주지 않는다. `tab.rs`는 프로필·내비게이션·새 창·다운로드 규칙을 WebKit에 적용하고, `chrome.rs`는 뒤로·앞으로·새로고침·주소·기본 브라우저에서 열기·역할 멈춤 버튼과 Clear Browsing Data 메뉴를 AppKit 제목 표시줄 액세서리로 그려 페이지가 건드리지 못하게 하며 작업 중인 역할은 창 부제목에 보인다. `driver.rs`는 작업자 스레드의 요청을 메인 스레드의 WKWebView로 옮기고 Stop·역할 멈춤·앱 종료를 50ms마다 확인하며, `page.js`는 WebKit의 client content world에서 읽기·클릭·입력·스크롤과 동작 위치 표시, 사용자의 요소 짚기·영역 고르기를, `console.js`는 페이지 world에서 콘솔 오류 수집을 맡는다. `note.rs`는 client world에만 등록한 스크립트 메시지 처리기로 짚은 결과를 받아(실제 입력만, `isTrusted`) AppKit 팝오버에서 메모를 받고, 고른 영역을 붙여 넣기 폴더에 잘라 저장한 뒤 `browser-note` 이벤트로 메인 창 페이지에 넘기고, 페이지의 `AppModel.browserNote`가 그 작업의 작성창 글에 더하고 그림을 첨부한다. 페이지는 `open_browser` 명령으로 작업의 창을 앞으로 열고, 셸은 그 작업의 포트를 주소 칸 기본값으로 둔다. 대화에서는 `ToolKind::Browse`가 브라우저 단계를 명령과 따로 세어 보인다. 메모 글은 코어의 `browser::note`가 사용자 글과 페이지 데이터를 나눠 만든다. 앱 종료는 코어 종료 전에 드라이버를 닫고 등록을 해제한다.

## 저장 이력 호환

`crates/app-core/src/store.rs`는 기존 스키마 버전을 유지하고, 과거 독립 대화·작업 기록 테이블을 새로 설치하지 않는다. 기존 테이블과 앱 데이터의 conversations 폴더는 기록과 제공사 정리 정보를 보존하기 위해 남긴다. DB를 열 때 과거 대화 테이블의 존재를 확인하고, 있으면 실행용 Task를 목록과 전역 알림에서 제외한다.

Antigravity의 실행 어댑터는 두지 않는다. DB의 과거 attempt·제공사 상태·작업별 계정 라벨은 기존 저장 형식으로 읽으며 스키마 버전을 올리지 않는다. 설정의 Antigravity 연결과 모델 카탈로그는 역직렬화할 때 제외하고 다음 설정 저장에서 빠진다. 미완료 Antigravity 연결 해제 표식도 제거하되 역할과 작업에 저장된 모델·effort는 보존하며, 지원하지 않는 모델은 자동 추천으로 바꾸지 않는다. 다시 실행하려면 사용자가 지원 모델을 선택해야 한다.

Task의 제공사 세션 정리는 `crates/app-core/src/providers/conversations.rs`가 맡고 `crates/app-core/src/trash.rs`가 사용한다. 옛 Antigravity 작업의 tasks.sqlite.gemini 아래 작업별 프로필과 단독 소유 스냅샷은 기존 소유 경로 검사 뒤 CLI 없이 파일로 삭제하며, 공유 스냅샷은 마지막 작업이 삭제될 때까지 보존한다.
