//! 설계 측정(T-1139 설계 1.2절, 측정 홈 `make_home_b`)의 바이트 — 표준 출력의 홈 경로는 `{홈}`, 슬롯 HEAD 는 `{HEAD}` 자리 표시다.
//! 측정 시각은 2026-12-11(서울 11:30)이다. 이 파일은 고정 자료라 다시 만들지 않는다.
#![allow(dead_code)]

/// 측정 c01(`--task t1 --dry-run`)의 표준 출력. 명령 표기는 Rust 판(설계 D15).
pub const C01_STDOUT: &str = r##"[dry-run] 쓰기 0 미리보기는 사용자 ack 없이 허용한다. 실제 task 't1' 핸드오프를 실행하려면 사용자 명시 승인이 필요하다 — 먼저 사용자에게 핸드오프 여부를 확인하라. 승인한 사용자만 `--user-ack t1`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지).
[pm_handoff] task t1 핸드오프 시작 (dry_run=True, 보유 작업 폴더 1개)

[0/7] dirty-tree 통과 조건 (남은 미커밋 변경 — 첫 mutation 전 판정)...
  ✓ clean — 미커밋/untracked 없음 (판정 트리 3개).

[1/7] 검증 기록 (바뀐 슬롯의 최근 기록 · 실행하지 않음)...
  · work/code_1 — 변경 흔적 없음(head match·clean)·검증 기록 생략.
  · task 't1' 보유 1슬롯 전부 무변경 — 변경 슬롯 없음(검증 기록·출하 변경 대상 0).

[1b/7] 출하 변경 surface (비차단·릴리즈 라이브 시험은 따로)...
  [dry-run] 출하 변경 surface skip (미리보기).
  ✓ task state+log 차수 자동 복구: 1차

[세션] 종료 기록(닫힘) (log write 전)...
  [dry-run] 종료 기록 예고: t1 (실행 생략).

[2/7] log/current.md handoff entry append/갱신...
  [dry-run] log/current.md 에 append 할 skeleton:
  ## [2026-12-11] handoff | PM 1차 (task:t1) → 다음 PM 세션
  
  - 이 세션 기록 entries: (이 세션 기록 entry 없음)
  - 메타 학습: <PM 손 — ticket 상태에서 도출 불가한 교훈만. 없으면 "없음".>
  - pending user intent: <PM 손 — 다음 우선순위 + 사용자 결정 대기. board open ticket 재열거 금지.>
  - 검증: 바뀐 슬롯 없음
  - 회귀/incident: <PM 손 — 검증 줄로 알 수 없는 사정(red 원인 등)과 비-자명 incident. 없으면 "없음". (board/git/log 대량 재열거 금지.)>
  

[2b/7] 대시보드 자기 섹션 overwrite (수정형)...
  [dry-run] 대시보드 자기 섹션 overwrite 예고: ## t1

[3/7] pm_state.md 세션 식별 sliding window 정리...
  [dry-run] pm_state.md 세션 식별 절 변경 예고:
  -   - (아직 완료된 task 세션 없음)
  +   - **1차** (2026-12-11 · task t1 세션 핸드오프): task t1 세션 핸드오프.

[4/7] pm_state.md 길이 검증...
  ✓ pm_state.md 39 라인 (임계값 700 이하).

[5/7] 인계 프롬프트 출력...
=== 인계 프롬프트 (PM 1차 → 다음 PM 세션) ===
--- 아래를 복사해 다음 PM 세션에 붙여넣기 ---
(인계 본문은 /pm-bootstrap 이 log entry 에서 자동 dump — 프롬프트는 트리거만)

```
/pm-bootstrap --task t1
```
--- 복사 끝 ---
[참고] 날짜: 2026-12-11, 세션 요약: task t1 세션 핸드오프


[6/7] git status dump...
  변경 파일 수: 0
  (변경 없음)
  (미push commit 수 미해소 — upstream 미설정·detached·원격 부재)

[6b/7] 미마감 raw sweep (비차단·경고)...
  이 기록 파일 기준: {홈}/.project_manager/.local/raw_outputs.json
  raw 출력 기록 없음 — 미마감 raw 0건.

[7/7] PM 이 손으로 할 남은 일:
  [ ] log/current.md handoff entry 본문 채우기 — lean 3섹션(읽기범위·메타학습·다음intent)+회귀/incident(검증 줄은 엔진이 적었다). board/git/log 대량 재열거 금지(/pm-bootstrap 라이브).
  [ ] domain capture 검토 — `pm domain capture --tickets "T-0001,T-0002"`(이 세션 done ticket ID·콤마분리 또는 공백 나열) 출력 보고 ⚠/gap 페이지 갱신/신설(채록·surface-only).
        갱신 = 현재-진실 *교체* — 세션별 차이를 페이지에 덧붙이지 마라('언제 왜 바뀌었나'는 log/ADR 몫·domain lint `history` 기준).
  [ ] pm_state.md '진행 중인 의사결정' 표 갱신
  [ ] 열린 todo 정리 — 끝낸 것은 `pm config task todo done <task> <ID>`. 남은 것은 그대로 다음 세션이 승계한다(등록일이 묵은 정도를 보인다).
  [ ] git commit — **경로를 명시**하라: `git commit -m "<메시지>" -- .project_manager/wiki/log/current.md <이번 세션에 고친 wiki 문서 경로들>` (Co-Authored-By: Claude 트레일러 포함)
  [ ] PM 홈 push(private 자율) — commit 후 `git push`. 보호 브랜치(공개 제품 repo)는 사용자 승인이 필요해 여기서 밀지 마라.

[상태 다시 기록] task 보유 슬롯 git 상태 다시 기록 (집합 전체 두고 간다)...
  [dry-run] git 상태 다시 기록 예고: work/code_1 (실행 생략).

[dry-run] 완료 — 실제 파일 편집은 실행하지 않았다.
"##;

/// 측정 c02(`--task t1 --user-ack t1`)의 표준 출력. 명령 표기는 Rust 판(설계 D15).
pub const C02_STDOUT: &str = r##"[승인 감사] pm_handoff: 사용자 승인 토큰이 task 't1' 대상값 't1'에 연결됨.
[pm_handoff] task t1 핸드오프 시작 (dry_run=False, 보유 작업 폴더 1개)

[0/7] dirty-tree 통과 조건 (남은 미커밋 변경 — 첫 mutation 전 판정)...
  ✓ clean — 미커밋/untracked 없음 (판정 트리 3개).

[1/7] 검증 기록 (바뀐 슬롯의 최근 기록 · 실행하지 않음)...
  · work/code_1 — 변경 흔적 없음(head match·clean)·검증 기록 생략.
  · task 't1' 보유 1슬롯 전부 무변경 — 변경 슬롯 없음(검증 기록·출하 변경 대상 0).

[1b/7] 출하 변경 surface (비차단·릴리즈 라이브 시험은 따로)...
  · task 변경 슬롯 0개 — 출하 변경 surface 대상 없음(미push 변경 없음).
  ✓ task state+log 차수 자동 복구: 1차

[세션] 종료 기록(닫힘) (log write 전)...
  ✓ task 종료 기록: t1 → 닫힘 (재실행=같은 차수·다음 bootstrap=재개/N+1)

[2/7] log/current.md handoff entry append/갱신...
  ✓ log/current.md handoff entry skeleton append (PM 1차)

[2b/7] 대시보드 자기 섹션 overwrite (수정형)...
  ✓ 대시보드 자기 섹션 overwrite: {홈}/.project_manager/wiki/log/dashboard.md (## t1)

[3/7] pm_state.md 세션 식별 sliding window 정리...
  ✓ pm_state.md 세션 식별 sliding window 정리 완료 (PM 1차 추가·최근 최대 3개 유지)

[4/7] pm_state.md 길이 검증...
  ✓ pm_state.md 39 라인 (임계값 700 이하).

[5/7] 인계 프롬프트 출력...
=== 인계 프롬프트 (PM 1차 → 다음 PM 세션) ===
--- 아래를 복사해 다음 PM 세션에 붙여넣기 ---
(인계 본문은 /pm-bootstrap 이 log entry 에서 자동 dump — 프롬프트는 트리거만)

```
/pm-bootstrap --task t1
```
--- 복사 끝 ---
[참고] 날짜: 2026-12-11, 세션 요약: task t1 세션 핸드오프


[6/7] git status dump...
  변경 파일 수: 1
  git status -s 출력:
     M .project_manager/wiki/log/current.md
  (미push commit 수 미해소 — upstream 미설정·detached·원격 부재)

[6b/7] 미마감 raw sweep (비차단·경고)...
  이 기록 파일 기준: {홈}/.project_manager/.local/raw_outputs.json
  raw 출력 기록 없음 — 미마감 raw 0건.

[7/7] PM 이 손으로 할 남은 일:
  [ ] log/current.md handoff entry 본문 채우기 — lean 3섹션(읽기범위·메타학습·다음intent)+회귀/incident(검증 줄은 엔진이 적었다). board/git/log 대량 재열거 금지(/pm-bootstrap 라이브).
  [ ] domain capture 검토 — `pm domain capture --tickets "T-0001,T-0002"`(이 세션 done ticket ID·콤마분리 또는 공백 나열) 출력 보고 ⚠/gap 페이지 갱신/신설(채록·surface-only).
        갱신 = 현재-진실 *교체* — 세션별 차이를 페이지에 덧붙이지 마라('언제 왜 바뀌었나'는 log/ADR 몫·domain lint `history` 기준).
  [ ] pm_state.md '진행 중인 의사결정' 표 갱신
  [ ] 열린 todo 정리 — 끝낸 것은 `pm config task todo done <task> <ID>`. 남은 것은 그대로 다음 세션이 승계한다(등록일이 묵은 정도를 보인다).
  [ ] git commit — **경로를 명시**하라: `git commit -m "<메시지>" -- .project_manager/wiki/log/current.md <이번 세션에 고친 wiki 문서 경로들>` (Co-Authored-By: Claude 트레일러 포함)
  [ ] PM 홈 push(private 자율) — commit 후 `git push`. 보호 브랜치(공개 제품 repo)는 사용자 승인이 필요해 여기서 밀지 마라.

[상태 다시 기록] task 보유 슬롯 git 상태 다시 기록 (집합 전체 두고 간다)...
  ✓ git 상태 다시 기록: work/code_1 → branch=`t1` head=`{HEAD}` (실갱신·여기 두고 간다)

[완료] PM 1차 핸드오프 자동화 완료.
"##;

/// 측정 홈의 처음 `wiki/log/current.md`.
pub const INITIAL_LOG: &str = r##"# Project Log

> 프로젝트 운영 작업의 시간순 기록. Append-only. 활성 로그는 이 파일(`log/current.md`).
> 여러 세션/clone 이 동시에 append 해도 OK — `.gitattributes` 의 union merge 가 양쪽 entry 를 보존한다.
> 오래된 entry 는 `pm_log.py archive` 로 `log/archive/` 에 옮겨져 확정된다.
> 형식: `## [YYYY-MM-DD] action | subject`
> Actions: create, update, decide (ADR), ticket, spec, split, handoff, checkpoint, lint

## [2026-12-11] create | Project wiki initialized

- Claude Project Framework 템플릿에서 부트스트랩.
- 구조 생성: README, status, board, log/, architecture, pm_role, pm_state + tickets/ decisions/ specs/ ideas/
- 다음: 진입문서(CLAUDE.md 또는 AGENTS.md)·status.md·architecture.md 의 placeholder 를 채우고 첫 ticket 발행.
"##;

/// 측정 홈의 처음 task `t1` pm_state.
pub const INITIAL_STATE: &str = r##"---
title: PM State (dynamic handoff state)
created: 2026-12-11
updated: 2026-12-11
type: handoff-state
---

# PM State — 동적 핸드오프 상태

> ⚠️ **이 파일은 per-clone 로컬 (git-ignored) — `pm_state.template.md` 에서 task 생성/재개 시 자동 생성.**
> 담는 건 **이 clone/PM 의 연속성**(세션 window · 내 진행 · 다음 액션)뿐. **프로젝트-전역 진실
> (board·status·ADR·log)은 공유 채널에** — 여기 두면 다중 PM 에서 갈라진다.
>
> [`pm_role.md`](pm_role.md)(정적 운영 매뉴얼)에서 분리한 **휘발성 상태**. 매 핸드오프마다 바뀐다.
> PM 세션은 정적 매뉴얼(pm_role.md)을 매번 정독하지 않아도, 이 파일만 보면 "지금 어디까지 왔나"를 안다.
> 일부 절은 `$pm-handoff` (backbone `pm_handoff.py`)가 자동 갱신한다 — 아래 찾는 제목·표 형식을 바꾸면 정규식도 같이.

## 세션 식별 (현재까지 사용된 이름)

> ⚠️ `$pm-handoff` skill (backbone `pm_handoff.py`) 가 이 표를 sliding window 로
> 자동 정리한다. 표 형식·찾는 제목 (`## 세션 식별 (현재까지 사용된 이름)`) 를
> 바꾸면 backbone CLI 의 정규식도 같이 바꿔야 한다.
> 역할 네이밍 규칙(PM 세션 / 구현 세션 / orchestrator)은 [`pm_role.md`](pm_role.md) §"세션 식별 규칙" 참조.

최근 N 차 (sliding window, 기본 3 차):
<!-- $pm-handoff 가 자동 갱신 — 형식: "  - **N차** (YYYY-MM-DD · <session_summary>): ..." -->
  - (아직 완료된 task 세션 없음)

## 진행 중인 의사결정

<!-- TODO: 현재 진행 중인 큰 결정·작업을 표로 추적. 핸드오프마다 갱신. -->

| 항목 | 상태 |
|---|---|
| (예시) board | done 0 / open 0 / claimed 0 / blocked 0 |

<!-- 남은 작업은 여기 적지 않는다 — 이 task 의 열린 todo 가 단일 진실이다.
     `pm-config task todo add <task> <할 일 한 줄>` / `list` / `done <ID>`.
     부트스트랩 dump 와 압축 재주입이 그 목록을 같은 형식으로 보여준다. -->
"##;

/// 측정 c02 뒤 log.
pub const C02_LOG: &str = r##"# Project Log

> 프로젝트 운영 작업의 시간순 기록. Append-only. 활성 로그는 이 파일(`log/current.md`).
> 여러 세션/clone 이 동시에 append 해도 OK — `.gitattributes` 의 union merge 가 양쪽 entry 를 보존한다.
> 오래된 entry 는 `pm_log.py archive` 로 `log/archive/` 에 옮겨져 확정된다.
> 형식: `## [YYYY-MM-DD] action | subject`
> Actions: create, update, decide (ADR), ticket, spec, split, handoff, checkpoint, lint

## [2026-12-11] create | Project wiki initialized

- Claude Project Framework 템플릿에서 부트스트랩.
- 구조 생성: README, status, board, log/, architecture, pm_role, pm_state + tickets/ decisions/ specs/ ideas/
- 다음: 진입문서(CLAUDE.md 또는 AGENTS.md)·status.md·architecture.md 의 placeholder 를 채우고 첫 ticket 발행.

## [2026-12-11] handoff | PM 1차 (task:t1) → 다음 PM 세션

- 이 세션 기록 entries: (이 세션 기록 entry 없음)
- 메타 학습: <PM 손 — ticket 상태에서 도출 불가한 교훈만. 없으면 "없음".>
- pending user intent: <PM 손 — 다음 우선순위 + 사용자 결정 대기. board open ticket 재열거 금지.>
- 검증: 바뀐 슬롯 없음
- 회귀/incident: <PM 손 — 검증 줄로 알 수 없는 사정(red 원인 등)과 비-자명 incident. 없으면 "없음". (board/git/log 대량 재열거 금지.)>
"##;

/// 측정 c02 뒤 pm_state.
pub const C02_STATE: &str = r##"---
title: PM State (dynamic handoff state)
created: 2026-12-11
updated: 2026-12-11
type: handoff-state
---

# PM State — 동적 핸드오프 상태

> ⚠️ **이 파일은 per-clone 로컬 (git-ignored) — `pm_state.template.md` 에서 task 생성/재개 시 자동 생성.**
> 담는 건 **이 clone/PM 의 연속성**(세션 window · 내 진행 · 다음 액션)뿐. **프로젝트-전역 진실
> (board·status·ADR·log)은 공유 채널에** — 여기 두면 다중 PM 에서 갈라진다.
>
> [`pm_role.md`](pm_role.md)(정적 운영 매뉴얼)에서 분리한 **휘발성 상태**. 매 핸드오프마다 바뀐다.
> PM 세션은 정적 매뉴얼(pm_role.md)을 매번 정독하지 않아도, 이 파일만 보면 "지금 어디까지 왔나"를 안다.
> 일부 절은 `$pm-handoff` (backbone `pm_handoff.py`)가 자동 갱신한다 — 아래 찾는 제목·표 형식을 바꾸면 정규식도 같이.

## 세션 식별 (현재까지 사용된 이름)

> ⚠️ `$pm-handoff` skill (backbone `pm_handoff.py`) 가 이 표를 sliding window 로
> 자동 정리한다. 표 형식·찾는 제목 (`## 세션 식별 (현재까지 사용된 이름)`) 를
> 바꾸면 backbone CLI 의 정규식도 같이 바꿔야 한다.
> 역할 네이밍 규칙(PM 세션 / 구현 세션 / orchestrator)은 [`pm_role.md`](pm_role.md) §"세션 식별 규칙" 참조.

최근 N 차 (sliding window, 기본 3 차):
<!-- $pm-handoff 가 자동 갱신 — 형식: "  - **N차** (YYYY-MM-DD · <session_summary>): ..." -->
  - **1차** (2026-12-11 · task t1 세션 핸드오프): task t1 세션 핸드오프.

## 진행 중인 의사결정

<!-- TODO: 현재 진행 중인 큰 결정·작업을 표로 추적. 핸드오프마다 갱신. -->

| 항목 | 상태 |
|---|---|
| (예시) board | done 0 / open 0 / claimed 0 / blocked 0 |

<!-- 남은 작업은 여기 적지 않는다 — 이 task 의 열린 todo 가 단일 진실이다.
     `pm-config task todo add <task> <할 일 한 줄>` / `list` / `done <ID>`.
     부트스트랩 dump 와 압축 재주입이 그 목록을 같은 형식으로 보여준다. -->
"##;

/// 측정 c02 뒤 대시보드.
pub const C02_DASHBOARD: &str = r##"# slot 대시보드 (수정형·현재 상태 기록·타 슬롯 byte 불변)

## t1

- 차수: PM 1차 (2026-12-11)
- 세션 요약: task t1 세션 핸드오프
- claimed: T-0002, T-0004
"##;
