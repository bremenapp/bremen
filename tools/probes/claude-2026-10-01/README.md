# Claude 구독 연동 실험 — 2026-10-01

제품 어댑터가 아닌 일회성 실험이다. Claude Code 2.1.286, Agent SDK 0.3.286, macOS arm64, 기존 Pro 로그인으로 실행했다. 근거와 제한은 제품의 `docs/integration-notes.md`에 유지한다.

이 폴더에서 공식 SDK를 내려받고, 검증할 CLI의 절대 경로를 지정한다. 글로벌 설정과 자격 증명을 복사하지 않는다. 원본 결과는 개인정보가 포함될 수 있으므로 커밋하지 않는다.

```sh
npm pack @anthropic-ai/claude-agent-sdk@0.3.286 --ignore-scripts
tar -xzf anthropic-ai-claude-agent-sdk-0.3.286.tgz
SITTA_CLAUDE_BIN=/absolute/path/to/claude node discover.mjs
SITTA_CLAUDE_BIN=/absolute/path/to/claude node usage.mjs
SITTA_CLAUDE_BIN=/absolute/path/to/claude node live.mjs
```

`discover`는 초기화·모델·한도를 읽는다. `usage`는 내장 `/usage`의 구조화 결과를 검사한다. 둘 다 모델 사용량이 보고되지 않았다. `live`는 구독을 소비해 임시 `math.py` 생성·수정·AST 검증과 별도 도구 없는 실행의 중단을 확인한다. 임시 파일 경로를 출력한다. 모델 응답은 테스트 성공 조건이 아니다.

80% 검사, 10초 이벤트 확인, 60초 응답 대기, 턴 수와 1초 파일 관찰은 이 실험의 조건이다. 제품 정책이나 범용 격리 보장으로 재사용하지 않는다. 조회값의 원본 시각, 실행별 추가 과금 금지, 분리·원격 작업의 종료, 중단된 호출의 소비량은 입증하지 못했다. 같은 연결의 최신 제한 이벤트로 추가 과금 차단을 확인해 두 번째 턴을 진행했지만, 이는 제품 정책 집행 구현이 아니다.

보관하면서 CLI 경로를 환경 변수로 바꾸고, 명시적으로 추가 과금이 켜진 응답의 거부를 추가했으며, `/usage` 소비 루프를 종료한 뒤 닫힌 Query에 재조회하던 불필요한 호출을 제거했다. 이 보관 변경은 구문 검사만 수행했고 모델 호출을 반복하지 않았다.
