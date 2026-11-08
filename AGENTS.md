# Bremen 작업 지침

## 글쓰기

PR·커밋, 문서·이슈·릴리스 노트, UI·오류·도움말 문구는 `$hope:write`로 쓴다. 설치된 Hope의 `skills/write/SKILL.md`를 찾지 못하면 적용했다고 말하지 말고 누락을 알린다.

## 문서의 역할

- [README](README.md)·[README.ko](README.ko.md): 소개와 빌드
- [제품 기준](docs/product-contract.md): 사용자 결정과 알려진 한계. 최신 사용자 지시가 우선한다.
- [구조](docs/architecture.md): 계층·디렉터리·의존 방향·구조 불변 규칙
- 스크립트 사용법은 그 스크립트의 머리 주석, 화면 데이터의 의미는 `apps/web/src/native/types.ts` 주석, 화면 치수·동작 상수는 그 코드의 `Product decision:` 주석, 과거 기록은 Git 이력에 둔다.

## 현황 설명

현황을 말하거나 설계를 바꾸기 전에 작업 브랜치와 구현을 확인한다. 기본 브랜치에 있는 것, 작업 브랜치에서 바뀐 것, 합의했지만 구현하지 않은 것을 구분하고 확인하지 않은 구현을 완료로 단정하지 않는다.

## PR·커밋

커밋 제목은 영어 [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)다. PR 본문은 "이유와 변경"(문제와 결과)과 "검증"(확인 방법과 결과, 실패·미검증)을 문장으로 쓴다.

Bremen 실험 작업이 연 PR은 Bremen이 기록·rebase·리뷰·병합까지 마친다. 다른 에이전트는 그 PR을 읽고 진단만 하며, rebase·push·병합이나 대체 PR은 하지 않는다. Bremen이 끝내지 못하면 Bremen을 고친 뒤 앱에서 작업을 이어 간다.

## 릴리스

버전은 루트 `Cargo.toml`의 `[workspace.package]`에만 두고, PR마다가 아니라 릴리스 PR에서만 올린다. 릴리스 PR을 쓰는 에이전트는 직전 `v*` 태그 이후 커밋의 Conventional Commits를 읽고 단계를 정한다. 깨지는 변경(`!`, `BREAKING CHANGE`)은 major, `feat`는 minor, 나머지는 patch를 올리되 1.0 전에는 깨지는 변경도 minor로 올린다. 버전을 바꾸면 `cargo update --workspace`로 `Cargo.lock`을 맞춘다. 병합한 커밋에 `vX.Y.Z` 태그를 올리면 `.github/workflows/release.yml`이 빌드·서명해 GitHub Release로 공개한다.

## Rust

[Google Rust 스타일 가이드](https://google.github.io/styleguide/rustguide.html)를 따르되 다음을 더하거나 뺀다.

- Chromium·Fuchsia 전용 규칙은 적용하지 않는다.
- 파일과 말단 모듈 이름을 주요 타입에 맞추고, 상위 모듈에는 선언·재공개만 둔다.
- `Result`를 돌려주는 생성자는 `try_new`, extension trait은 `Ext`로 끝낸다.
- `expect`에는 이유를, `allow`·`expect` 속성에는 `reason`을 쓴다.
- `catch_unwind`와 포이즌 복구는 패닉을 오류 응답으로 바꾸는 FFI 경계와, 포이즌 뒤에도 CLI 자식을 정리하는 종료 경로(호스트 종료 요청, 작업 제어 상태와 작업자 핸들, 로그인·업데이트 자식 핸들)에서만 쓴다.
- 앱 내부 타입에 `non_exhaustive`를 붙이지 않는다.
- `tools/rust-style`은 import 묶음, 이유 없는 glob, `try_new` 이름, 코어의 제공사 모듈 직접 사용, 크레이트 의존 방향을 검사한다. 매크로 확장과 타입 별칭은 보지 못한다.

## 검사

작업 중에는 `./scripts/check.sh`, PR 직전에 `./scripts/check.sh --all`을 한 번 돌린다. 실구독 테스트는 승인받았을 때만 `--ignored`로 돌린다. 앱 데이터는 `~/Library/Application Support/io.github.bremenapp.desktop`에 있고, 별도 데이터로 실행하려면 다음과 같이 한다.

```sh
DESKTOP_APP_DATA=/absolute/test/directory target/macos/debug/Bremen.app/Contents/MacOS/DesktopApp
```

깨끗한 작업 트리에서 `--all`을 통과한 커밋은 다시 돌리지 않는다. 다른 PR이 먼저 병합돼 뒤처진 PR은 main을 합친 뒤 인자 없는 `./scripts/check.sh`로 확인한다.

사용자의 Bremen과 디버그 빌드는 번들 ID가 같아서, 화면 조작 도구가 사용자의 창을 잡을 수 있다. 실제 앱은 `.app`을 복사해 `CFBundleIdentifier`를 바꾸고 `codesign --force --deep -s -`로 다시 서명한 사본을 별도 데이터로 띄워 점검한다. 실구독을 쓰는 실행은 테스트가 아니어도 승인받았을 때만 한다.

## 변경 검토

- 사용자 경험: 수정 범위가 작다는 이유가 아니라 사용자 경험으로 방식을 골랐는가. 측정한 메모리·프로세스·지연 비용은 함께 보고하고, 아키텍처나 기술 스택을 바꾸는 일은 착수 전에 사용자가 정한다.
- 경량화: MVP에 필요한 구조·의존성·설정만 남기고 메모리·CPU·디스크·프로세스·모델 호출 비용을 줄였는가. 성능은 같은 조건에서 재고 실측 없이 개선을 단정하지 않는다.
- 모델 판단: 고정 규칙 대신 모델이 문맥으로 정해도 되는가. 그 판단을 위해 모델 호출을 더하지 않는다.
- 설정 최소화: 사용자가 정할 필요가 없는 항목은 고급 설정으로 옮기지 말고 지운다.
- 중복: 같은 책임·설명이 반복되거나 쓰지 않는 코드·설정·문서가 남았는가.

제한을 더할 때는 실제 충돌·기술적 제약을 확인하고 어댑터 미구현을 금지 규칙으로 바꾸지 않는다. 비용·권한·종료는 플랫폼의 공식 경로를 재사용해 코드로 집행한다.

문서는 현재 필요한 것만 둔다. 코드 지도가 바뀌면 구조 문서를, 빌드 명령이 바뀌면 README 두 언어판을 같은 PR에서 고친다. 결정이 바뀌면 제품 기준의 그 글머리표를 덧붙이지 말고 바꾼다. 한계가 생기면 해당 절 `한계`에 한 문장을 더하고, 해결한 PR은 그 문장을 지운다. 치수 상수나 화면 데이터가 바뀌면 그 주석을 고친다. PR 본문에는 어느 문서를 왜 고쳤는지 또는 고칠 것이 없는 이유를 쓰고, 날짜·PR 번호·측정 수치·과정 서사는 문서가 아니라 PR 본문에 둔다.
