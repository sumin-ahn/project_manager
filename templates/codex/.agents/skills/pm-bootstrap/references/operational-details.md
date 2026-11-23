# $pm-bootstrap 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

## 출력 검증

- **board**: `done / open / claimed / blocked`는 내 세션 스코프(open=내 세션 생성 스트림, claim=내 세션)다. 타 세션분은 기본 dump에 없다. 공유 풀 전체는 `board.py list --all`, 내 전 세션은 `--mine`으로 조회한다. 숫자는 그 시점 상태 기록이므로 옵션 제시 전 `board.py list --mine`으로 claim 주체를 교차 확인한다(부분 push/오프라인 창).
- **검증**: 검증 명령을 실행하지 않는다. 정하지 않은 저장소와 정하는 명령, 보유 슬롯마다 적용 값·출처·최근 회귀 기록의 상태(green, red, stale, 기록 없음)를 보인다. red 와 기록 없음은 세션 시작을 막지 않는다. 다시 재려면 PM 홈 엔진의 `board.py regression run --task <task>` 다.
- **git**: 브랜치, 최근 5 commit, working tree clean 여부. task-only는 task 소유 작업공간만 수집하고 다중 슬롯 대표 cwd·전수 freshness 범위를 표시한다.
- **차수**: `## PM N차 부트스트랩`. task pm_state 또는 bound slot pm_state의 세션식별 절에서 추론하며 미해소면 placeholder다.
- **마지막 entry**: `log/current.md` 제목(date·type·title) + 본문 전체를 `<details>`로 dump한다. `handoff`면 직전 PM 종료 일치, `complete`면 묶음 진행 중일 수 있다.
- **열린 todo**: 이 task 의 열린 todo(`.local/tasks/<task>/todo.json`)를 ID·등록일과 함께 surface한다(등록·완료는 `pm-config task todo add|list|done`, 완료는 번호가 아니라 ID 로 지목한다).

## PM 보고

pm_role.md §인계 후 첫 turn template에 따라 CLI 출력 뒤 다음만 요약·판단한다:

1. board 1줄: `done / open / claimed / blocked` + 검증·lint·git.
2. 직전 세션 3~5줄: dump된 handoff의 핵심 산출물·메타 학습.
3. 다음 옵션 N개: surface된 열린 todo + open ticket 우선순위.
4. 결정 요청: *무엇부터 갈까요?* + 권장 시퀀스 1줄.

CLI subprocess 실패는 fail-soft가 아니므로 즉시 중단·보고한다. 이 skill은 비즈니스 로직 없는 thin wrapper이며 자동 trigger는 frontmatter description의 한국어 명령(예: `"부트스트랩"`)으로 매칭한다.

참고: `.project_manager/tools/pm_bootstrap.py`(backbone), `.project_manager/wiki/pm_role.md`(부트스트랩 절차 단일 진실).
