# 기여 지침

Hope Write로 표현을 다듬고, 아래 기준으로 리뷰와 유지보수에 필요한 내용을 남긴다.

## Rust

[Google Rust 스타일 가이드](https://google.github.io/styleguide/rustguide.html)를 따른다. 두 크레이트는 함께 배포하는 애플리케이션 코드이므로 현재 호출부에 필요한 단순한 API를 우선한다. Chromium·Fuchsia 전용 규칙은 적용하지 않는다. 공개 데이터 형식과 실행·권한·종료 동작은 [제품 기준](docs/product-contract.md)을 유지한다.

저장소에 고정한 stable Rust의 `cargo fmt --all`로 포맷한다. import는 한 모듈씩 묶고 필요한 항목을 명시한다. 다른 모듈의 함수는 모듈 이름으로 호출하고, 타입은 이름 충돌이 없으면 직접 import한다. `Result`를 반환하는 생성자는 `try_new`로 이름 짓는다. 실패할 수 있는 외부 입력은 `Result`나 `Option`으로 처리하고, 불변식 위반으로 패닉이 필요한 곳에는 이유를 설명하는 `expect`를 쓴다. 플랫폼 API를 호출하는 `unsafe`에는 유효한 포인터·수명·소유권의 근거를 `SAFETY:` 주석으로 남긴다.

작업 중에는 `./scripts/check.sh`로 변경 범위를 검사한다. 공통 lint는 두 크레이트에 적용되며, 테스트의 `unwrap`은 실패 위치와 값을 드러내는 단언으로 허용한다. stable rustfmt가 지원하지 않는 import 세분화 옵션 때문에 nightly 도구체인을 추가하지 않는다.

패닉은 일반 오류 처리에 쓰지 않는다. C FFI와 실행 작업의 최상위 경계에 있는 `catch_unwind`는 예기치 않은 패닉을 격리하는 방어 수단이며, 정상 실패는 `Result`로 전파한다. 포이즌된 잠금은 일반 경로에서 복구하지 않는다. 기존 실행의 종료를 위한 호스트·작업 상태와 소유 핸들 접근은 [복구 경계](docs/limitations.md#장기-실행과-화면-복구)에 기록한 예외를 유지한다.

## PR

제목과 첫 문단에 해결할 문제·필요와 변경 후 결과를 쓴다. 중요한 구현 선택, 실제 검증 방법과 결과, 남은 실패·미검증·호환성 영향을 설명한다. 관련 이슈·설계·증거를 연결하되 중요한 이유는 본문에도 남긴다. 이슈를 실제 해결할 때만 `Closes`를 사용한다.

본문 길이, 제목·목록 구성, 이미지·성능 수치·이전 절차 등 추가 근거의 필요성은 모델이 변경을 보고 판단한다. 작은 수정은 짧은 설명과 검증 결과면 충분하다. 최종 변경과 무관한 대화 경과, 도구 나열, 빈 항목은 빼고 범위가 바뀌면 설명도 갱신한다. [GitHub](https://docs.github.com/en/pull-requests/concepts/helping-others-review-your-changes) · [Google](https://google.github.io/eng-practices/review/developer/cl-descriptions.html)

## 커밋

한 커밋은 논리적으로 연결된 변경을 담는다. 새 커밋은 `type(scope): description` 형식의 [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)를 사용한다. 제목은 기존 이력에 맞춰 영어로 쓰며 구체적인 변경을 짧게 설명한다.

`scope`, 제목 길이, 본문 유무·상세도는 모델이 판단한다. 본문이 필요하면 빈 줄 뒤에 문제와 변경 이유·중요한 선택을 기록한다. 호환성을 깨는 변경은 `!` 또는 `BREAKING CHANGE:`와 함께 영향·대응 방법을 설명한다. 이미 공유한 이력은 문체 정리만을 위해 재작성하지 않는다. [Git](https://git-scm.com/docs/SubmittingPatches)

## 적용

[PR 템플릿](.github/pull_request_template.md)은 작성 출발점이며 작은 변경은 문단만으로 써도 된다. GitHub 자동 삽입은 기본 브랜치 병합 후 적용된다. [템플릿 문서](https://docs.github.com/en/communities/using-templates-to-encourage-useful-issues-and-pull-requests/creating-a-pull-request-template-for-your-repository)

커밋 메시지는 이 지침을 따라 직접 작성한다. 별도 편집기 템플릿이나 형식 검사 훅은 두지 않는다. 검증 결과·참조·작성자·승인은 실제 근거에 따라 기록한다.
