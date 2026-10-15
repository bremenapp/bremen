# 알려진 한계와 검증 범위

현재 개발·유지보수에 필요한 결론만 남긴다. 작은 과제와 로컬 프로토콜 피어의 통과를 실제 제공사의 모든 동작이나 일반 개발 과제의 품질로 확대하지 않는다.

## 종료와 쓰기 관측

새 작업의 자동 종료 확인은 실행 전 같은 사용자 프로세스의 정체성을 기록하고, 소유한 그룹 종료·최종 도구 결과·출력 종료 뒤 남은 프로세스를 대조하는 로컬 관측에 근거한다. 마지막 관측에서 새 PID가 나타나면 살아 있는 부모 계보를 조회해 실행 전 기록한 정체성까지 연결되는지 확인한다. 새 고아 프로세스나 출처를 설명할 수 없는 프로세스, 관측 중 정체성 변화·소실, 조회 실패는 확인 불가다. 다른 앱의 변화라도 출처를 확인하지 못하면 보수적으로 질문할 수 있다. 재시작으로 실행 전 관측을 잃으면 저장한 종료 코드만으로 자동 확인하지 않는다.

임의의 스크립트가 기존 데몬에 넘긴 작업, 다른 사용자로 실행한 작업, 원격 쓰기는 이 관측으로 증명할 수 없다. 인식한 분리·원격·데몬 위임 명령은 자동 확인을 막지만 명령 문자열 검사는 실행 위치의 알려진 명령만 살피며, 변수·별칭·함수·heredoc 등 셸 문법을 완전히 해석하지 않는다. 숨겨진 위임이나 모든 외부 클라이언트를 찾아내지 못하며, 단서가 없다는 사실은 종료 근거가 아니다. 기존 데몬의 자식은 새 고아 프로세스가 아니므로 로컬 프로세스 대조만으로 위임을 구별할 수 없다. 파일이 잠시 변하지 않았다는 사실도 이후 쓰기 중지의 증거가 아니다. 프로세스 관측은 보안 샌드박스가 아니며, macOS의 PID 조회와 신호 전송은 원자적인 프로세스 핸들이 아니다. 외부 프로그램의 파일 수정까지 막는 잠금도 아니다.

실제 Codex·Claude의 CLI 강제 종료 후 자식의 지연 쓰기가 살아남은 사례 때문에, 프로세스 그룹 종료만으로 소유권을 넘기지 않는다. 해당 실험은 차단·잠금 보존을 확인한 근거이며 완전한 정리 성공이 아니다. 새 자동 확인 경로의 실제 구독 검증, 앱 강제 종료·절전 복귀·장시간 실행은 미검증이다. 이전 근거는 [#63](https://github.com/getsitta/sitta/pull/63)과 [당시 연동 기록](https://github.com/getsitta/sitta/blob/d93a5f6/docs/integration-notes.md)에 있다.

## 제공사·사용량·비용

Codex effort `ultra`는 Sitta가 하위 에이전트 위임을 통제할 수 없어 MVP에서 지원하지 않는다.

어댑터는 확인한 CLI 버전과 프로토콜만 허용한다. 지원 버전은 각 어댑터의 코드가 기준이며 버전 번호만 넓히지 않는다. Antigravity의 계정 식별과 설정 격리에는 고정 버전의 비공개 진단·플래그 의존성이 남아 있다. 일반 네트워크 격리나 비밀 파일 읽기 차단을 보장하지 않는다. 실제 인증 만료·새 설치·제공사 업데이트와 추가 과금 활성 계정의 조합은 계속 검증해야 한다. [연동 근거](https://github.com/getsitta/sitta/blob/d93a5f6/docs/integration-notes.md)

CLI 업데이트는 공식 출시 정보와 어댑터의 지원 목록을 구분한다. 앱 시작·다시 활성화·설정 열기에서 하루가 지난 출시 정보를 확인하며 수동 확인도 제공한다. 실패하면 마지막 성공 시각과 오류를 함께 남긴다. 다운로드 완료본은 앱 재시작 뒤에도 남지만 적용은 다시 선택해야 한다. 기존에 외부 CLI로 저장한 연결은 계속 사용할 수 있지만 외부 업데이트의 영향을 받는다. 설정의 ‘Sitta에서 관리’로 전용 배포본으로 전환한다. 새 연결은 전용 설치를 사용한다. 이전 연결이 외부 경로라면 해당 파일이 이동·삭제·업데이트됐을 때 복원이 실패할 수 있다. 새 모델에 대한 비용·한도 권한은 CLI 업데이트만으로 추가하지 않는다. 상세 정보의 ‘계정·모델 다시 설정’에서 현재 로그인 계정과 모델을 다시 불러오고 사용률 상한을 확인해 저장한다. 같은 계정의 재로그인 뒤 ‘연결 다시 확인’은 기존 상한과 과금 설정을 유지한다.

2026-10-15에 공식 배포 경로에서 현재 지원하는 Codex·Claude Code·Antigravity의 macOS ARM64 배포본을 임시 폴더에 다운로드하고 SHA-256, 실제 버전, Codex의 동반 실행 파일을 확인했다. 사용자 설치본·로그인 설정은 바꾸지 않았다. 실제 구독 계정의 전용 배포본 전환·복원과 Intel Mac은 미검증이다. 첫 연결은 설치 후 기존 로그인을 확인하며, 실패하면 공식 CLI 로그인을 Terminal에서 열 수 있다. 로그인 명령과 경로 검증은 검사했지만 새 계정의 브라우저 인증 완료는 미검증이다. 로그인 창은 사용자가 완료 후 닫고 Sitta에서 다시 확인한다. 이 창은 Sitta 작업 실행기가 아니며 앱 종료 시 자동으로 닫지 않는다. 새 출시의 프로토콜 호환성은 이 설치 검사로 인정하지 않는다. 배포 경로는 [Codex 설치 문서](https://developers.openai.com/codex/cli), [Claude 설치 문서](https://code.claude.com/docs/en/setup), [Antigravity 설치 문서](https://www.antigravity.google/docs/cli/install/)와 제공사 배포 메타데이터를 기준으로 한다.

외부 동시 사용, 서버·CLI 캐시 지연, CLI 내부 호출과 speed별 사용량 배수 때문에 계정 전체의 정확한 절대 사용률 상한을 보장하지 못한다. 최종 보고가 없는 호출과 숨겨진 내부 호출의 토큰·실제 청구액도 확정할 수 없다. API 과금은 예산 예약·정산이 없어 차단한다. Antigravity는 실제 종료 검증 당시 리셋 시각 모순으로 모델 호출 전에 막혔으며 세 종료 시나리오는 미검증이다. [#71](https://github.com/getsitta/sitta/pull/71)

2026-10-14에 Codex 0.159.2의 생성 스키마와 모델 호출 없는 실제 메타데이터 응답을 확인했다. `model/list.serviceTiers`가 계정의 모델별 단계를 제공하며 현재 계정은 `priority`(Fast)를 보고했다. 턴 지정은 `serviceTierForTurn`의 `default`·`priority`·`ultrafast`를 쓴다. [공식 speed 문서](https://learn.chatgpt.com/docs/agent-configuration/speed)는 Fast의 구독 사용량 배수와 Pro $500의 Ultrafast 포함 사용량, Enterprise/Edu Ultrafast의 별도 과금을 구분한다. Sitta는 계정의 포함 사용량 허용 신호와 단계·요금제 메타데이터를 함께 검사하며, 같은 연결의 다음 턴도 새로 조회한 요금제로 포함 과금을 다시 확인한다. 메타데이터 없는 단계·알 수 없는 요금제는 허용하지 않는다. 이 프로토콜의 턴 설정 응답은 요청 설정이므로 실제 적용값으로 기록하지 않는다. 0.159.0의 speed 메타데이터와 Ultrafast 실행은 미검증이다.

2026-10-15에 사용자 승인으로 Codex 0.159.2·Pro 계정의 포함 사용량 허용과 Fast 지원을 재확인한 뒤, Sitta 네이티브 어댑터에서 `gpt-6-luna / low`, `serviceTierForTurn:priority`로 한 턴을 실행했다. “OK” 응답, 도구 호출·파일 변경 없음, 종료 확인과 최종 사용량 기록을 확인했다. CLI 기본 문맥을 포함한 입력 14,783토큰·출력 5토큰이며 reasoning은 0이었다. 요청 Fast로 실행한 경로는 확인했으나 프로토콜과 저장된 세션에 실제 적용 tier 증거가 없어 적용값은 비워 둔다. 속도 향상이나 최종 청구액은 측정하지 않았다.

Claude 2.1.286의 모델 호출 없는 메타데이터에서 `supportsFastMode`, `fast_mode_state`, `fast_mode_disabled_reason`, `get_usage.subscription_type`·`extra_usage.is_enabled`를 확인했다. 현재 계정은 크레딧이 꺼져 있었고, `fastMode:false`인 SDK 연결은 `sdk_opt_in_required`를 보고했다. [공식 문서](https://code.claude.com/docs/en/fast-mode)는 구독 Fast를 usage credits 전용으로 설명하며, 크레딧 소진 때 표준 속도로 재시도하고 stream-json 알림을 보낸다고 명시한다. 데스크톱의 스위치 표시는 과금·가용성 증거로 사용하지 않는다. Sitta의 허용 설정, 계정의 크레딧 활성 신호, 해당 모델의 시작 메타데이터가 보고한 Fast 가용 신호가 모두 있어야 열고, 확인 불가는 차단한다. 초기 연결의 Fast 상태는 선택 모델에 종속되므로 기본 모델의 상태를 다른 모델에 적용하지 않는다. 크레딧을 허용한 계정에서만 광고된 Fast 모델을 모델별 메타데이터 연결로 확인하며 모델 턴은 보내지 않는다. 허용을 켜도 Standard의 기존 추가 과금 차단은 유지한다.

Claude 실제 speed는 요청별 `usage.speed`로 기록한다. 크레딧 거절 알림은 재시도 전에 발생하므로 사유만 남기고, 이후 사용량 보고가 없으면 실제 적용값은 비워 둔다. 결과의 `fast_mode_state`는 실제 적용값이 아니다. [공식 Fast 단가](https://platform.claude.com/docs/en/build-with-claude/fast-mode)로 확인된 요청의 입력·출력·캐시 비용을 추정하며, 지원 단가나 캐시 기록이 없으면 비워 둔다. 이 추정은 지역별 가산·할인·최종 청구 조정을 포함하지 않으며 CLI 누적 비용에 다시 더하지 않는다. 추가 크레딧 설정을 켜지 않는 사용자 지시에 따라 Claude Fast는 실계정 검증에서 제외했다. 크레딧 허용 계정의 실제 Fast 실행·크레딧 소진 재시도·장기 실행은 미검증이다. 관련 테스트는 로컬 프로토콜 피어이며 실계정 실행 검증을 대신하지 않는다.

2026-10-14에 Antigravity CLI 1.2.14의 `--help`, `models`, `/model`·`/config`·`/usage`를 모델 호출 없이 확인했다. 모델 목록은 ID·이름, `/model`은 `id`·`label`·`effort`·`is_default`를 제공했고 설정·사용량 응답에도 별도 추론 speed 단계·가용성·과금 경로는 없었다. 세 JSON 조회는 모두 `num_turns:0`과 토큰 0을 보고했다. [공식 headless 문서](https://antigravity.google/docs/cli/headless)는 모델·effort·실행 모드 지정을 안내하며 별도 추론 speed 지정은 안내하지 않는다. 이 버전과 조회한 계정에서 speed 지원 경로를 확인하지 못했으므로 선택지·사용 불가 목록을 비우고 Fast·Ultrafast의 저장과 실행을 거절한다. 다른 버전·계정까지 미지원으로 단정하지 않으며 실제 speed 실행·적용값은 미검증이다.

Antigravity의 [CLI reference](https://antigravity.google/docs/cli/reference)는 `/fast`를 계획 생략 모드로 설명하지만, [실행 모드 문서](https://antigravity.google/docs/cli/modes)는 1.1.0에서 제거됐다고 설명한다. 1.2.14의 도움말은 `--mode`의 `accept-edits`·`plan`을 안내한다. `/fast`·`agentMode`를 Sitta의 speed로 바꾸거나, 화면 애니메이션 설정인 `runningLightSpeed`를 추론 속도로 해석하지 않는다. `useG1Credits:false`와 기존 API 과금 차단은 유지한다.

실제 구독에서 작은 과제의 제공사 간 인계와 일부 대화 유지·재개를 확인했다. Claude·Antigravity의 읽기 전용 하위 에이전트는 부모 역할 내부 조사이며 독립 역할의 기여를 대신하지 않는다. 임의 모델·쓰기·제공사 간 하위 에이전트 병렬화와 범용 MCP·스킬 연결은 검증된 지원 범위가 아니다. [당시 검증 범위](https://github.com/getsitta/sitta/blob/d93a5f6/docs/integration-notes.md)

## 제공사 설정 상속의 현재 경계

제품 기준은 상속을 기본으로 정했지만, 현재 어댑터는 세 제공사 모두 기존 격리를 유지한다. 2026-10-15에 작업 브랜치의 실행 옵션·유효 설정 검사와 공식 설정·hook 문서를 대조했다. 문서상 설정 우선순위만으로 권한 중개까지 보장할 수 없어 상속을 켠 제공사는 없다. 사용자 설정 파일을 편집하거나 기능을 일부 복제해 완전한 상속으로 표시하지 않는다.

- **Codex:** 일반 설정은 CLI `-c`가 프로젝트·사용자 설정보다 우선하지만 hook은 여러 출처에서 합쳐 실행된다. `PermissionRequest` hook의 `allow`는 승인 요청을 표시하지 않고 진행할 수 있다. 따라서 `approvalsReviewer:user`만으로 Sitta의 응답을 필수로 만들 수 없다. 현재는 hook·플러그인·MCP를 끄고 유효 설정을 검사한다. 기존 HOME을 사용하고 네이티브 경로의 skill search를 켜는 동작은 유지되지만, 모든 사용자 지침·스킬이 로드된다는 검증은 아니다. [설정 우선순위](https://learn.chatgpt.com/docs/config-file/config-basic), [hook 권한 결정](https://learn.chatgpt.com/docs/hooks#permissionrequest)
- **Claude:** `--settings`는 사용자·프로젝트 설정보다 우선하며 `fallbackModel`은 상위 값을 통째로 적용한다. 다만 관리 설정은 더 우선하고, `PermissionRequest` hook과 `--permission-prompt-tool` 호스트 응답은 먼저 결정한 쪽이 적용된다. Sitta의 ask 규칙과 stdio 응답 경로만으로 임의 hook의 선행 허용을 배제할 수 없다. `--safe-mode`, 빈 `--setting-sources`, `--strict-mcp-config`, hook 비활성화를 유지하며 실제 유효값이 fast·fallback·인증 조건과 다르면 호출 전에 막는다. [설정 우선순위](https://code.claude.com/docs/en/settings#settings-precedence), [권한 hook과 호스트](https://code.claude.com/docs/en/hooks#permissionrequest)
- **Gemini/Antigravity:** CLI 플래그가 대응하는 설정은 세션 동안 우선하지만, 확인한 도움말에는 임의 설정 파일을 최상위로 덮는 옵션이나 `useG1Credits` 고정 옵션이 없다. 사용자·프로젝트·플러그인 hook은 `auto_approve`, `permissionOverrides`, 도구 인수 변경을 반환할 수 있다. Sitta gate가 최종 실행 인수를 검사하도록 순서를 강제하는 계약도 확인하지 못했다. 따라서 별도 `--gemini_dir`의 고정 설정·gate hook과 쓰기 보호를 유지한다. 이 결론은 현 어댑터에서 전환하지 않는 이유이며 다른 버전의 가능성까지 부정하지 않는다. [설정과 CLI 우선순위](https://www.antigravity.google/docs/settings#command-line-overrides), [hook 출력](https://www.antigravity.google/docs/hooks#pretooluse), [CLI 설정](https://www.antigravity.google/docs/cli/reference)

지원 버전은 여전히 Codex 0.159.0·0.159.2, Claude 2.1.286, Antigravity 1.2.14다. 이번 로컬 도움말 확인에 사용한 설치본은 Codex 0.162.0-alpha.17.2, Claude 2.1.300, Antigravity 1.3.2로 일부 다르므로 최신 문서를 지원 버전의 실측 결과로 취급하지 않는다. 실제 구독 조회·모델 호출·전역 설치는 하지 않았다.

기존 로컬 프로토콜 테스트는 유효 설정의 fast·fallback·hook·MCP 변경 거절, 권한 응답, 사용량 한도, 종료 확인과 잠금 보존을 검사한다. 이는 실제 CLI가 임시 HOME의 사용자 스킬·플러그인·MCP·지침을 로드했다는 검증이 아니다. 상속 전환과 해당 로딩 테스트는 남아 있으며, 전환하려면 지원 CLI에서 고정 항목 우선 적용과 최종 도구 요청의 Sitta 중개를 먼저 확인해야 한다. 실제 구독 검증은 사용자 승인 뒤에만 진행한다.

## Computer Use 지원 경계

2026-10-15에 공식 문서와 지원 버전의 Sitta 실행 옵션·도구 허용 목록을 대조했다. 현재 세 어댑터 모두 headless·`per_call` 승인·종료 확인 계약을 만족하는 화면 도구 경로가 없으므로 Computer Use 호출을 시작 전에 차단한다. Lead에는 기존 `unavailable`로 사유를 전달한다. 모델 지정은 저장할 수 있지만 실행 지원을 뜻하지 않는다. 내부 도구 요구사항은 역할 이름·기호를 바꿔도 역할·크루·작업 스냅샷에 보존한다. 짧은 기본 크루와 기존 저장 역할은 바꾸지 않는다.

역할 편집 요청은 내부 도구 요구사항을 변경하지 못한다. 이 값을 모르는 이전 앱이 저장 과정에서 지우지 못하도록 저장소 버전을 32로 올렸다. 한 번 업그레이드한 저장소는 이전 앱에서 열 수 없다.

- **Codex 0.159.0·0.159.2:** [공식 Computer Use 문서](https://learn.chatgpt.com/docs/computer-use)는 데스크톱 앱의 플러그인과 앱 접근 승인을 설명한다. Sitta의 `app-server --listen stdio://` 연결은 `computer_use`·`browser_use`·플러그인·MCP를 끈다. 플래그가 있다는 사실만으로 해당 연결에서 화면 도구와 Sitta의 승인이 작동한다고 볼 수 없어 현재 경로는 지원하지 않는다.
- **Claude Code 2.1.286:** [공식 CLI Computer Use 문서](https://code.claude.com/docs/en/computer-use)는 대화형 세션이 필요하며 `-p`에서는 사용할 수 없다고 명시한다. [Chrome 연동](https://code.claude.com/docs/en/chrome)은 별도 브라우저 확장·연결·사이트 승인을 사용한다. Sitta는 print/stream-json, `--safe-mode`, `--no-chrome`과 개발 도구 허용 목록을 사용하며 이 경로의 화면 도구 승인은 지원하지 않는다.
- **Gemini / Antigravity CLI 1.2.14:** [브라우저 문서](https://www.antigravity.google/docs/ide/browser)는 Chrome 조작을 설명하지만 [headless 문서](https://www.antigravity.google/docs/cli/headless/)와 함께 보아도 Sitta의 gate에서 화면 동작별 승인·종료까지 보장하는 경로는 확인되지 않았다. 현재 어댑터의 개발 도구 허용 목록에 브라우저·데스크톱 도구는 없다. 제공사 전체의 미지원으로 일반화하지 않는다.

이번 확인은 문서·코드 조사와 로컬 계약 테스트다. 구독 모델 호출, 실제 화면 조작·스크린샷, 외부 앱 부작용의 종료 확인은 검증하지 않았다. 새 CLI 버전이나 제공사 앱의 기능을 현재 Sitta 연결의 지원으로 간주하지 않으며, 화면 도구를 열려면 기존 승인·종료 계약과 함께 검증해야 한다.

## 완료·전달·화면

Lead 대화 모델은 별도 문장 필드만 반환할 수 있으며 실행부가 저장한 결정·계획·근거를 수정할 경로는 없다. 문장이 원래 의미를 빠짐없이 보존하는지는 형식 검사만으로 증명하지 못한다. 사실 추가·의미 변경을 금지하는 입력 지침을 적용하지만 의미적 충실도와 실제 구독 호출·품질 비교는 미검증이다.

설정에서 연결 모델·effort를 선택하면 기존 작업 실행 경로로 모든 저장 역할의 모델·effort 추천을 생성한다. 새 설치에서는 여덟 기본 역할이 대상이다. 완료한 작업에서 추천을 확인하고 역할별로 적용하며, 저장 역할이 바뀌었거나 연결 모델이 더는 해당 설정을 지원하지 않으면 적용을 거절한다. 추천은 모델의 조언이며 성능 실측·평가표가 아니다. 구독을 사용한 추천 품질과 실제 화면 조작은 미검증이다. Layers·Nodes는 Swift 경로와 프로토콜 계약으로 검사하며 실제 화면에서의 시각 확인은 미검증이다.

CLI 성공 응답만으로 산출물이 만들어졌다고 볼 수 없어서 완료 판단과 실행·현재 산출물의 근거를 분리한다. 모델 평가의 의미적 충분성, UI·외부 도구의 직접 관측 근거를 일반적으로 입증하지는 못한다. [#70](https://github.com/getsitta/sitta/pull/70)

Git·GitHub 전달은 제공사 기본 도구를 사용한다. 로컬 Git·구조화된 도구 결과 피어로 검사했지만 실제 구독의 원격 push·PR 생성·실패 복구는 새 경로에서 미검증이다. 과거 고정 게시 실행부의 실계정 성공을 새 경로의 검증으로 보지 않는다. 모델의 위임 범위 판단을 실행부가 독립적으로 증명하지도 않는다. [#72](https://github.com/getsitta/sitta/pull/72)

같은 작업 안의 Sitta 역할은 현재 직렬로 인계하며, 역할 간 동시 실행은 미구현이다.

작업 화면(사이드바·리드 줄기와 역할 가지·역할 노트·입력창·응답 카드·변경 패널)과 새 작업·담당 고르기는 캔버스 디자인으로 바꿨고, 설정 창(연결·사용 한도)과 크루 화면(크루 구성·역할 편집·크루별 덮어쓰기·모델 추천)도 캔버스 디자인으로 바꿨다. 휴지통, 한도 질문 카드, 첫 실행 화면도 캔버스 디자인으로 바꿨다. 첫 실행 화면은 앱을 열 때 연결된 제공사가 없고 아직 시작하지 않았을 때만 보인다. 저장 크루는 크루 메뉴에서 삭제하며, 기본 크루를 지울 때 남은 크루가 둘 이상이면 새 기본 크루를 고른다. 담당 고르기에서 새 역할을 만드는 기능은 아직 없다. 글꼴은 캔버스의 Geist·IBM Plex Sans KR 대신 시스템 글꼴을 쓴다. 실제 제공사 실행으로 작업 화면을 확인하지는 않았다. Claude·Antigravity의 native 단계 목록 수집은 미검증이다. [#61](https://github.com/getsitta/sitta/pull/61), [#66](https://github.com/getsitta/sitta/pull/66), [#68](https://github.com/getsitta/sitta/pull/68)

공유 작업 노트의 문맥 손실·재탐색 감소와 결과 품질 개선 효과는 미검증이다. 실제 구독으로 도입 전후를 비교하는 실측은 별도 사용자 승인 뒤에 진행한다. 노트의 사실·근거 참조는 모델이 남긴 주장이며 실행부가 그 내용의 진실성을 보증하지 않는다.

## 저장·성능

파일 확인은 내용을 읽으며 큰 저장소와 여러 실제 제공사를 동시에 실행할 때의 최악 지연·앱 전체 자원 비용은 미검증이다. 동시 작업의 취소 저장이 파일 검사 트랜잭션을 기다리는 문제를 줄였지만 모든 잠금 오류를 제거했다고 보지 않는다. 문맥에서 중복 설정을 뺀 효과는 로컬 입력 크기 비교이며 실제 토큰·캐시 절감이나 품질 향상은 미검증이다. [#67](https://github.com/getsitta/sitta/pull/67), [#71](https://github.com/getsitta/sitta/pull/71)

이전 데이터에 없는 시작 파일 기준·전달 시각·진행 근거는 소급 생성하지 않는다. 이전 실험의 독립 snapshot 작업 공간은 기록 조회만 지원하고 새 실행은 차단한다. DB와 동반 작업·재개 데이터를 함께 보존해야 하며 이전 버전으로의 데이터 되돌리기는 지원하지 않는다. 현재 폴더의 다른 앱 변경은 작성자를 구별할 수 없다. [#62](https://github.com/getsitta/sitta/pull/62), [#71](https://github.com/getsitta/sitta/pull/71)
