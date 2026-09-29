# 기여 지침

PR은 리뷰어가 변경을 판단할 수 있게, 커밋은 나중에 코드를 읽는 사람이 변경 이유를 이해할 수 있게 작성한다. Hope Write로 표현을 다듬되 변경 규모에 맞춰 필요한 내용만 남긴다.

## PR에 담을 내용

| 내용 | 작성 기준 |
|---|---|
| 제목 | 최종 변경의 구체적인 결과를 한 줄로 쓴다. `Update files`, `Fix bug`처럼 대상을 알 수 없는 제목은 피한다. |
| 이유와 결과 | 해결할 문제·필요와 변경 후 동작을 먼저 설명한다. 버그 수정은 발생 조건과 전후 차이가 유용하다. |
| 접근과 범위 | 결과에 영향을 주는 구현 선택과 타협을 설명한다. 파일 목록이나 diff를 그대로 옮기지 않는다. |
| 검증 | 실제 수행한 테스트·수동 확인의 방법과 결과를 적는다. 실패와 미실시 항목은 이유와 함께 구분한다. |
| 중요한 한계 | 남은 실패, 호환성 영향, 배포·마이그레이션·복구 조치가 있으면 적는다. 해당 사항이 없으면 생략한다. |
| 검토 안내 | 관련 이슈·설계·증거를 연결한다. 필요한 경우 검토 순서나 특히 확인할 판단을 짚는다. |

문제·접근·결과를 알 수 있는 제목과 본문, 필요한 검토 안내는 GitHub의 권고를 따른다. [GitHub 리뷰 안내](https://docs.github.com/en/pull-requests/concepts/helping-others-review-your-changes)

본문 길이는 변경의 복잡도에 맞춘다. 작은 수정은 한두 문장과 검증 결과로 충분하다. 큰 변경에는 제목이나 목록을 사용하되, 템플릿을 채우기 위한 빈 항목·반복 설명·관계없는 체크리스트를 남기지 않는다. 중요한 이유는 링크를 열지 않아도 이해할 수 있게 적는다. 변경 범위가 달라지면 제목과 본문도 최종 결과에 맞춰 갱신한다. [Google 변경 설명 지침](https://google.github.io/eng-practices/review/developer/cl-descriptions.html)

상황에 따라 다음 근거를 추가한다. 이는 모든 PR의 필수 항목은 아니다.

- UI 변경: 의미 있는 전후 이미지·영상 또는 확인 경로. 접근성·인터랙션 변화가 있으면 함께 설명한다.
- 성능 변경: 측정 환경·조건·전후 수치와 해석의 한계.
- 데이터·공개 인터페이스 변경: 영향을 받는 사용자와 필요한 이전·복구 절차.
- 실계정·유료 연동: 검증 경로, 필요한 계정·비용, 확인하지 못한 범위. 비밀 정보는 제외한다.

대화 경과, 사용한 도구·스킬의 나열, 자기평가, 의미 없는 완료 선언은 빼고 리뷰 판단에 필요한 사실을 남긴다. 스킬·작성 규칙 자체를 변경했다면 그 변경은 범위에 포함한다. 이슈를 실제로 해결할 때만 `Closes #번호`를 사용하고, 참고만 하는 이슈는 일반 링크로 연결한다. 없는 이슈 번호나 테스트 결과를 만들어 쓰지 않는다.

## 커밋에 담을 내용

한 커밋은 논리적으로 연결된 변경을 담는다. 제목에는 무엇을 바꿨는지, 필요한 본문에는 기존 문제와 변경 이유·접근을 기록한다. 코드만으로 알기 어려운 선택이나 대안의 단점은 관련이 있을 때 설명한다. 모든 커밋에 PR 전체 설명과 테스트 로그를 반복하지 않는다. [Git 기여 지침](https://git-scm.com/docs/SubmittingPatches)

Sitta는 **새 커밋부터 Conventional Commits 형식**을 사용한다. 이는 변경 분류를 일관되게 하려는 프로젝트 선택이며, 좋은 설명을 대신하거나 모든 프로젝트가 따라야 하는 형식은 아니다. [Conventional Commits 1.0.0](https://www.conventionalcommits.org/en/v1.0.0/)

```text
type(scope): 구체적인 변경

필요하면 문제와 변경 이유를 설명한다.
중요한 선택·제약·검증 근거만 덧붙인다.

필요한 참조 또는 호환성 변경 정보
```

- `feat`는 기능 추가, `fix`는 버그 수정이다. 문서는 `docs`, 동작 유지 구조 변경은 `refactor`, 성능은 `perf`, 테스트는 `test`, 빌드·CI는 `build`·`ci`, 그 밖의 유지보수는 `chore`를 사용한다. `scope`는 식별에 도움이 될 때만 붙인다.
- 기존 이력에 맞춰 제목은 영어로 쓴다. 구체적인 동사로 시작하고 마침표를 생략한다. 약 50자를 목표로 하되 정확성을 해치며 줄이지 않는다. 50자는 Git 지침의 권장 길이이며 강제 제한이 아니다.
- 제목 뒤에는 빈 줄을 둔다. 오탈자처럼 자명한 변경은 본문을 생략할 수 있다. 중요한 이유는 PR 링크에만 맡기지 않고 커밋에도 남긴다.
- 호환성을 깨는 변경은 `!` 또는 `BREAKING CHANGE:`로 표시하고 영향과 대응 방법을 설명한다. 실제 관련 참조나 필요한 trailer만 추가한다. 서명·작성자·승인을 지어내지 않는다.
- 리뷰를 위해 이미 공유한 커밋은 문체 정리만을 이유로 재작성하거나 강제 푸시하지 않는다. 필요하면 이후 변경부터 적용하며, 이력 변경은 별도 요청과 협업 상황을 확인한다.

예를 들어, 다음은 파일명만 나열하는 메시지보다 변경 이유를 잘 설명한다. **설명용 예시이며 현재 구현이나 검증 결과가 아니다.**

```text
fix(runtime): wait for writers before fallback

A provider can report an interrupted turn while its command still writes
to the workspace. Starting a fallback then allows both runs to edit it.

Require confirmed command shutdown before transferring write ownership.
Pause when shutdown cannot be confirmed.
```

## 템플릿 사용

[PR 템플릿](.github/pull_request_template.md)은 이유·변경과 검증을 기본으로 둔다. 중요한 한계와 검토 안내는 필요한 경우 추가한다. 작은 PR은 제목을 줄이고 자연스러운 문단으로 작성해도 된다. GitHub의 자동 삽입은 템플릿이 기본 브랜치에 병합된 뒤 적용된다. [GitHub 템플릿 문서](https://docs.github.com/en/communities/using-templates-to-encourage-useful-issues-and-pull-requests/creating-a-pull-request-template-for-your-repository)

[커밋 템플릿](.gitmessage)은 편집기에서 메시지를 작성할 때 사용할 안내다. 다른 체크아웃에서는 필요하면 다음 명령으로 연결한다. 이미 사용하는 템플릿이 있으면 먼저 비교한다.

```sh
git config --local commit.template .gitmessage
```

`git commit -m`이나 `-F`로 메시지를 직접 전달하면 템플릿이 자동 적용되지 않는다. 이때도 위 내용 기준과 Hope Write를 적용한다. 현재는 형식 검사 훅·강제 CI·자동 릴리스·병합 방식을 추가하지 않는다.
