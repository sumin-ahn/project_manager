# /pm-cluster-finish 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

## 종결 7단계 (고정 순서 · 관측 기반 멱등)

| # | 단계 | 하는 일 | 건너뛰기 관측 |
|---|---|---|---|
| 1 | 기계 확인 생성·리뷰 집계 티켓 처분 | `rounds resolve --cluster --pm-verified`가 기계/PM-owned terminal 확인을 만들고 처분 | 처분할 남은 리뷰 항목 없음 |
| 2 | 묶음 검증 | 묶음 작업 트리의 검증 방법대로 묶음당 한 번: `none` 은 건너뜀, `command:` 는 실행하고 red 면 정지(정하지 않음은 선검사에서 정지) | 완료 기록이 남은 멤버 없음 |
| 3 | 티켓별 완료 기록 | log 스켈레톤·`board complete`·선언 경로 stage | 이미 done |
| 4 | 슬롯 커밋 | 티켓마다 그 티켓이 stage 한 경로를 **티켓 제목 문안**으로 커밋 | 커밋할 변경 없음 |
| 5 | 통합 브랜치로 재배치 | 묶음 브랜치를 통합 브랜치 위로 rebase(충돌은 abort 후 정지) | 이미 통합 브랜치 위 |
| 6 | 통합 브랜치 머지 | 통합 브랜치에서 묶음 브랜치를 `--no-ff` 로 받음 | 전부 폐기된 묶음 · 이미 조상 |
| 7 | board·포인터 커밋 | board 커밋 + PM 홈 서브모듈 포인터 커밋 | 포인터 미대상 |

- **막는 조건은 첫 부작용 앞에서 한 번에 전부 나온다(선검사).** 1단계를 시작하기 전에 읽기만으로
  판정 가능한 차단 사유를 전건 모아 번호를 붙여 보고하고 rc=1 로 멈춘다 — 그 실행은 board·git·
  위임 어디에도 손대지 않는다. 편입 기준은 **단조성**이다: 앞 단계가 해소할 수 있는 조건(작업
  트리 dirty·log entry 부재·리뷰 집계 티켓 미처분)은 선검사 대상이 아니고, 실행해야 아는 것(머지 충돌·
  검증 red·커밋 rc)도 아니다. 선검사가 통과시킨 종결은 읽기로 알 수 있는 사유로는 중간에
  멈추지 않는다. `--dry-run` 에서도 항상 먼저 돈다. `--dry-run` 은 묶음 검증 명령도 실제로 실행한다.
- 선검사가 보는 것: 묶음 작업 트리의 검증 값(정하지 않음·표기 오류·대상 판정 불능) ·
  final-fix 확인 입력의 완전성·실행 가능성 · 완료 기록의 diff 폭/사설 참조/
  완료 조건(DoD)/스코프 밖 남은 변경 · 티켓이 claimed 인가 · 묶음 연결과 claim 소유 · 라운드 순번 ·
  `base_branch` 선언과 통합 브랜치 존재 · 통합 브랜치를 체크아웃한 트리의 존재와 clean 여부 ·
  board 기록 대상 경로 해소.
- **작업 트리 해소는 선검사 앞에서 단독으로 멈춘다.** 살아 있는 멤버의 branch/base_branch 연결을 확인하고 묶음 브랜치를
  보유한 작업 트리가 없거나 둘 이상이면 선검사를 돌리기 전에 `[중단] 작업 트리 해소` 로 rc=1
  멈춘다. 트리 없이는 트리를 보는 선검사를 돌릴 수 없으므로 이 사유는 다른 차단 사유와 한 번에
  나오지 않는다.

- **관측이 기록보다 앞선다.** 묶음 기록에 적힌 단계는 사람이 읽는 값이고, 건너뛰기 판정은 실제 상태
  관측이다. 기록과 실제가 어긋나면(중단·외부 원복) 기록을 믿는 재개는 없는 커밋 위에서 진행한다.
- **관측 실패는 정지다.** "관측했는데 대상이 없다"(커밋할 변경 없음)와 "관측 자체가
  실패했다"는 다르다. 뒤쪽을 무대상으로 바꾸면 근거 없는 종결 기록만 남는다.
- 살아 있는 멤버의 branch 또는 base_branch 부재는 연결되지 않은 상태이며 무대상으로 처리하지 않는다. 기준을 추측하지 않고 첫 부작용 전에 거부하며 기존 명시 연결 명령을 안내한다.
- 명시 제품 발행의 자동 크기 1 묶음 기록은 실제 제품 base_branch를 보존할 수 있으나 branch가 없으면 실행·종결 전에 기존 `board.py cluster new`로 연결한다. PM 홈과 제품의 동명 main만으로 출처를 판단하거나 기존 묶음 기록을 자동 덮어쓰지 않는다.
- 다시 연결할 때는 기존 `python3 .project_manager/tools/board.py cluster new <ticket-group> --tickets <T-NNNN> --task <task>`을 사용한다. task의 폴더가 2개 이상이면 `--task <task> --repo <repo> --slot <N>`으로 제품 트리를 지정한다. 새 선택 인자나 묶음 기록 필드는 없다.

## all-done recovery (반쪽 종결 전용)

`ticket done`, `cluster closed`는 독립 상태다. 모든 멤버가 이미 done인데 묶음 기록만
open이면 정상 7단계를 다시 돌리거나 `board complete`를 직접 호출하지 않는다. PM이 선택한 clean
제품 worktree의 exact HEAD와 티켓별 evidence commit을 명시해 다음 제한된 문만 사용한다.

```bash
python3 .project_manager/tools/ticket_finish.py --cluster C-<ticket-group> \
  --reconcile-integrated \
  --integrated-rev T-NNNN=<commit> \
  --legacy-base-rev T-OLD=<기준-커밋> \
  --user-ack C-<ticket-group> --repo <repo> --slot <N>
```

- `--integrated-rev`는 묶음 기록 멤버마다 정확히 하나다. 선택 제품 HEAD에서
  `claimed_rev <= evidence <= HEAD`를 검증하며 ref 이름이나 PM 홈 git으로 낮추지 않는다.
- `claimed_rev`가 없는 legacy 멤버만 `--legacy-base-rev`가 필수이고, audit에는
  `anchor_source=operator-supplied`로 남는다. branch·시각·commit message로 기준 커밋을 추론하지 않는다.
- `--repo`와 `--slot`을 둘 다 명시한다. `--task`·암묵 slot은 recovery에서 거부하고
  `--user-ack`은 cluster ID와 정확히 같아야 한다.
- 성공은 묶음 기록 `closure.mode=reconciled`·exact `integration_head`·멤버 revision·기준 커밋을 기록할
  뿐 제품/slot을 쓰지 않는다. 같은 증거 재실행은 no-op, 다른 증거는 fail-loud다.
- 선택 slot이 dirty면 첫 write 전에 정지한다. 비선택 dirty slot은 path·branch·dirty를 보고만 하고
  byte 보존한다. reset/stash/release 처분은 별도 사용자 판단이다.

## 3단계(완료 기록)가 티켓마다 하는 일

1. **log/current.md 단일 entry 확보** — `## [YYYY-MM-DD] complete | [[T-NNNN]] — <title>`.
   같은 heading의 선작성 entry가 있으면 append를 건너뛰고, 없으면 `<PM: 무엇을·왜>` skeleton을 만든다.
2. **board complete** — `--tests-pass` 가드 + **DoD 기록 통과 조건** 확인 후 claimed→done.
3. **git stage** — ticket frontmatter `touches` ∪ 이 실행이 실제 쓴 산출물만 `git add`:
   - `.project_manager/wiki/log/current.md`
   - 옛 구성(board 미분리·**출하 기본**)에서 옮긴 ticket의 옛/새 경로

ADR(`decisions/`)·domain 페이지·`architecture.md`·`status.md`는 다른 실행의 산출물이므로 자동 stage하지 않는다. 이번 작업에서 고쳤다면 아래 PM 손작업에서 경로를 직접 `git add` 한다 — 4단계 커밋은 stage 된 선언 경로만 싣는다.

> **DoD는 실행 전에 마감한다.** `board.py complete`는 ticket 본문 `## 완료 조건` 절의 체크박스를 전부 본다 — 통과 형태는 두 가지뿐이다.
>
> - `- [x] <원문>` — 실제로 했다.
> - `- [>] <원문> (이월: <사유·귀속>)` — 사용자가 명시적으로 범위에서 제외한 항목만 그 결정과 귀속을 같은 줄에 남겼다.
>
> ticket 본문을 정상 해석해 판정 가능하면 미체크(`- [ ]`)나 사유 없는 `- [>]`를 log append보다
> 앞선 preflight에서 rc=1로 차단하며 log·board·git 부작용은 없다. board load 실패나 ticket
> 손상으로 판정 불가한 경우에만 preflight는 fail-soft다. 이때 뒤의 `board.py complete`가 차단해
> skeleton이 남을 수 있으므로, 재실행 시 detector가 중복 append를 막고 PM은 그 skeleton을
> 수리한다. 어느 경로든 **실행 전에** 본문 DoD를 마감하는 것이 기준이다.

> **stage 남은 변경 보고는 둘 다 확인한다.**
>
> - `⚠ 남은 미스테이지 변경 N건` = **under-stage**. 내 작업 누락이면 ticket `touches`를 보강해 다시 실행하고, 남의 WIP면 둔다. 선언 밖 경로는 4단계 커밋에도 실리지 않는다.
> - `⚠ 스코프 밖 staged N건` = 남이 index에 미리 올린 변경. 4단계 커밋은 선언 경로 pathspec 으로만 커밋하므로 실리지 않는다. 빼려면 `git restore --staged <경로>`.

`status.md`는 자동으로 건드리지 않는다. 테스트 수는 적어 두지 않고 검증 결과·history는 log에 둔다.

### log entry 작성 경로 — 둘 중 하나만

- **선작성:** 검증·리뷰 증거가 이미 확정됐으면 actual finish 전에 canonical
  `| [[T-NNNN]] —` heading으로 아래 "종결 뒤 남은 PM 손작업" 2항의 내용 기준을 갖춘 실제
  entry 하나를 작성한다. detector는 이 heading과 옛
  `| T-NNNN —` heading을 모두 인식하며 skeleton append를 건너뛴다.
- **후작성:** 증거가 아직 없으면 finish가 만든 skeleton의 placeholder를 종결 직후 실제 내용으로
  교체하고 그 경로만 별도 commit한다. 새 entry를 하나 더 append하지 않는다.

어느 경로든 최종 불변식은 ticket당 완료 entry 하나, placeholder 0이다.

## 종결 뒤 남은 PM 손작업

1. **status.md 모듈 판정/비고** — 모듈 상태가 바뀌었으면 architect가 코드 대조로 갱신하고 PM이 점검한다. 테스트 수는 적어 두지 않는다. CLI 자동화 금지.

2. **log/current.md complete entry 서술** — 선작성 entry와 skeleton 치환 모두 다음 내용을
   포함한다. 후작성은 `<PM: 무엇을·왜>` placeholder를 실제 내용으로 교체한다:
   - 변경 파일 목록
   - 검증 결과(묶음 검증 단계의 명령과 rc, `none` 이면 "검증 없음")와 더한 시험
   - 리뷰·fix 라운드 요약(finding 판정 분기)
   - 메타 학습(이번 묶음에서 확인한 마무리 신호)
   - spec/ADR 일치 갱신(있으면)

3. **묶음 산출 밖 파일** — ADR·domain 페이지·`status.md`처럼 티켓 `touches` 밖 산출은 4단계 커밋에
   실리지 않는다. 이번에 고쳤으면 그 경로만 따로 `git add` 하고 별도 커밋으로 싣는다. 종결이 만든
   커밋을 손으로 고쳐 끼워 넣지 않는다.

4. **묶음 종결 entry** — `pm_playbook.md` §"묶음 메타 학습 누적" 표준에 따라 묶음 종결 entry 를 append 한다.

## 제약

- 검증 red 면 완료 기록 전에 멈춘다(fail-soft 아님).
- 모듈 판정은 자동화하지 않는다.
- 커밋 문안은 엔진이 낸다 — 티켓 커밋은 티켓 제목, 머지는 `<단위> merge — <제목>` 이다. 손으로 다시 쓰지 않는다.
- backbone CLI는 `.project_manager/tools/ticket_finish.py`, 묶음 단계 표의 단일 진실은 `/pm-dev-delegate` §클러스터 단계 표다.
