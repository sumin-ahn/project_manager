# /pm-cluster-claim 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

## claim 전 PM 검증

전부 충족할 때만 claim한다. 실패하면 ticket 본문부터 보강한다(pm_playbook.md §메타 정책 "Ticket 본문").

- [ ] **표준 섹션** — 목표 / 인터페이스 / 결정 / 완료 조건 / 참고 / 메모(6절). lint는 **목표·완료 조건·참고 3개만** 누락 차단(`_REQUIRED_SECTIONS`)하므로 인터페이스·결정·메모는 PM이 채운다. `<...>` placeholder도 0개여야 한다(lint 차단).
- [ ] **depends_on 모두 done** — open/claimed 의존이면 차단. blocked 의존은 reason 확인.
- [ ] **touches 명시** — 병렬 위임의 touches disjoint 안전성 검증에 필요. 누락 시 보강.
- [ ] **wikilink dangling 0개** — `[[name]]`이 실제 페이지·메모리·ADR·ticket을 가리키는지 lint 또는 별도 회귀 가드로 확인.
- [ ] **DoD verify-able** — 충족 evidence 측정 방법(테스트, 단위 수, 라이브 검증 절차, spec 일치 확인 등)이 본문에 명시.
- [ ] **컨텍스트 예산** — 대형 파일/광범위 읽기가 필요하면 분할하거나 정확한 함수/라인·패턴 reference를 본문에 넣어 cold dev의 읽기 범위를 줄인다.
- [ ] **PM 자율 vs 사용자 승인** — 보호 영역 / mission scope / 외부 비가역 행위 영향 시 사용자 승인 확인(pm_role.md §사용자 승인).
  - 보호 영역: `.project_manager/wiki/pm_role.local.md` §보호 영역

## claim 분기

PM 자율 claim 가능(pm_role.md §"자율 + 사후 로그"):

- `scope: internal-process` ADR 산출 ticket
- 핵심 안전 경계·자본·외부 비가역 무영향·가역
- 사용자 승인 항목 무관

사용자 승인 후보는 **claim 보류 + 사용자 결정 대기**.

실패 시:

- **본문 부족** → PM이 cold dev가 본문만 보고 시작 가능하도록 직접 보강.
- **depends_on 미충족** → 의존 ticket 우선 진행 또는 본 ticket blocked 처리.
- **lint warning** → 의존성 모순 fix.
- **wikilink dangling** → log/current.md 메타 entry 인용을 link 형태 또는 raw 단어로 재작성.

## 제약

- pm board lint 자동 검증은 placeholder·표준 섹션 중 목표/완료 조건/참고·순환 의존이다. DoD verify-able·self-containment·사용자 승인 분류는 PM이 수동 검증한다.
- 묶음 안 **1 ticket 1 claim**. 동시 다중 claim 금지.
- dev/reviewer 위임 ticket도 PM이 claim한다(pm board claim은 orchestrator/PM 영역). 서브에이전트는 구현/검토만 한다.
- ticket 본문 self-contained 의무와 claim 워크플로의 단일 진실은 `.project_manager/wiki/pm_role.md`.
