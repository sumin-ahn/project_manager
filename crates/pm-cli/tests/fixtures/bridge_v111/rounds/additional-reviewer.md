## 추가 리뷰 (additional-reviewer · 2026-12-20)

<!-- 모든 finding의 fix_contract 여섯 문자열은 구체값으로 채운다 — angle-bracket metavariable와 parser 금지어(todo·tbd·placeholder·n/a·na·none·미정·미기재)를 쓰지 않는다. fix_contract.test는 새 시험 추가·수정이면 그 시험 파일 경로로 시작한다(구분자 / 가 든 경로, 최상위 파일은 ./이름). 기존 시험 재실행은 existing: 다음 공백 뒤에 그 경로를 적는다. 경로 뒤 설명에 적은 다른 파일은 연결하지 않는다. 트리 안 경로는 새 시험이면 그 파일의 변경을, 기존 시험이면 실재 파일과 location 수정 경로 변경을 요구한다. 절대 경로와 트리 밖 경로는 파일을 보지 않는다. command는 실제 실행한다. 시험 경로가 없는 지적은 location 수정 경로 변경을 요구한다. -->
## must-fix
<!-- 이번 라운드의 새 finding 은 `X-001` 부터 연번으로 매긴다 — finding ID 는 티켓 전역 유일이라 명세·앞 라운드에 이미 있는 번호를 다시 선언하면 이 라운드를 돌려받지 못한다. -->
- <없음 또는 finding ID 나열(X-NNN)·증거와 권고는 아래 블록>

## 판정
판정: <통과|반려> · finding <N>건(must-fix <N>건)

```pm-review-v1
{"version":3,"findings":[{"id":"X-001","class":"<implementation-defect|spec-violation|design-proposal>","severity":"<must-fix|should-fix|suggestion>","authority":"","evidence":"","recommendation":"","fix_contract":{"location":"<잘못된 코드 위치(file:line 또는 symbol)>","failure":"<현재 잘못된 거동과 재현 조건>","design":"<수정 설계와 보존할 불변식>","test":"<추가할 회귀 테스트 파일/케이스 · 첫 공백 구분 토큰 하나만 결속한다(여러 파일은 계약 행을 여러 개 쓴다)>","command":"<추가 테스트 실행 명령(shell 메타문자 없는 단일 명령)>","expected":"<성공 output에 포함될 짧은 문자열>"},"design_change":false}],"confirmations":[{"id":"X-NNN","status":"<resolved|unresolved|regressed>","evidence":""}]}
```
