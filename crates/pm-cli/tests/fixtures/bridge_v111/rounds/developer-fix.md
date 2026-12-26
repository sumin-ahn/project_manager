## 구현 보충 (developer · 2026-12-20)

## 변경 파일
- `<경로>`: <변경 내용과 이유>

## 신규 테스트
- 추가한 테스트: <N개 · 파일/케이스>

<!-- 이 절의 비어 있지 않은 줄은 커맨드·결과 두 행뿐이다. 커맨드 줄은 빈 양식에 적힌 검증 명령 그대로 두고 결과는 rc=0 을 포함한다. -->
## 회귀
- 커맨드: `cargo test`
- 결과: <rc=0 · 실행 결과 요약>

## DoD evidence
- <완료 조건>: <충족 근거>

## 민감도
- <상수/가드 임시 변경 → red, 복원 → green 실측>

<!-- reason 은 machine_verifiable=false 일 때만 채운다. expected 는 그 커맨드 output 에 그대로 나오는 짧은 부분 문자열만 적는다(수치·핵심 토큰 — 산문 설명은 이 자리가 아니라 라운드 본문에 쓴다). 확인은 rc 0 이고 expected 가 출력에 포함돼야 통과다 — 부재 단언은 `grep -L`/`-c 0` 이 rc 1 이라 통과할 수 없으니 실제 남은 건수를 기대값으로 쓴다. -->
```pm-review-verify-v1
{"version":1,"verifications":[{"id":"F-001","machine_verifiable":<true|false>,"command":"<machine_verifiable=true 면 금지 토큰(개행 `;` `&` `|` `>` `<` 백틱 `$(`) 없는 단일 명령(cwd 무관하게 대상을 절대경로로 쓰고 `cd X &&` 는 쓰지 않는다 — `&`가 금지 문자다), 아니면 빈 문자열>","expected":"<machine_verifiable=true 면 fix 후 그 커맨드 output 의 기대값, false 면 무엇이 참이어야 하는지 한 줄, reason=prescription-gap 이면 빈틈 요지 한 줄>","before":"<machine_verifiable=true 면 fix 전 실값, 아니면 빈 문자열>","reason":"<design-judgment|adversarial-probing|not-reproducible|prescription-gap|pm-owned 중 하나 또는 빈 문자열>"}]}
```
