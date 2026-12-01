# Tickets — 멀티 세션 개발 작업 보드

여러 Claude Code 세션이 **충돌 없이 병렬로** 작업할 수 있게 하는 가벼운 ticket 시스템.

## 핵심 약속

- **디렉토리 = 상태.** 한 ticket 파일은 `open/`, `claimed/`, `blocked/`, `done/`, `discarded/` 중 정확히 한 곳에 있다.
- **종결은 둘이다.** `done/` 은 작업이 실제로 끝난 완료, `discarded/` 는 **처분**(다른 ticket 으로 병합했거나 폐기·취소). 처분을 done 으로 닫으면 done 이 "작업 완료" 를 뜻하지 못한다.
- **claimed ticket 은 소유자만 만진다.** `complete`·`block`·`unclaim`·`unblock`·`discard` 는 `claimed_by` 와 실행 세션 정체성을 대조하고, 어긋나면 거부하며 이동 경로를 안내한다.
- **`mv` 가 atomic 한 lock.** POSIX rename(2) 은 동일 파일시스템에서 atomic 이라, 두 세션이 동시에 claim 시도해도 한 쪽만 성공한다 (`.project_manager/tools/board.py claim` 이 wrapping).
- **`board.py list` 가 라이브 상태.** tickets/ 디렉토리가 단일 진실이고 `board.py list` 는 항상 그걸 직접 읽는다. `board.md` 는 `board.py` 명령마다 갱신되는 로컬 파생 대시보드(git-untracked) — clone 간 공유 안 됨.
- **frontmatter 가 진실.** 본문 변경은 자유, 헤더는 `board.py` 가 관리.

## 워크플로

### 새 세션 시작 시
```bash
# 1) 현재 상황 확인 (라이브 — board.md 파일 없어도 동작)
python3 .project_manager/tools/board.py list

# 2) 세션 정체성 = task 이름 (new·claim 에 --task <task> 로 전달 · 없으면 귀속 쓰기가 멈춘다
#    — task 의 폴더가 2개 이상이면 --repo <repo> --slot <N> 위치 인자를 함께 준다)
```

### Ticket 잡고 작업
```bash
# 3) open/ 에서 하나 골라 claim — atomic
python3 .project_manager/tools/board.py claim T-0003 --task <task>

# 4) 코드 작업

# 5) 다 끝나면 완료 처리 (묶음 검증 단계를 지난 뒤 --tests-pass)
python3 .project_manager/tools/ticket_finish.py --cluster C-T-0003 --task <task>

# 또는 막혔으면
python3 .project_manager/tools/board.py block T-0003 --reason "외부 키 발급 대기"

# 막힘이 풀렸으면 다시 open 으로
python3 .project_manager/tools/board.py unblock T-0003

# 잘못 잡았으면 원위치
python3 .project_manager/tools/board.py unclaim T-0003

# 소유 세션이 없어 손댈 수 없으면 — 소유자 이전의 유일한 문 (사유는 본문·board-git 에 남는다)
python3 .project_manager/tools/board.py unclaim T-NNNN --takeover --reason "소유 세션 종료" --task <task>
```

### 처분으로 종결 · 오처리 복구
```bash
# 구현이 아니라 처분이면 (병합·폐기) — done/ 이 아니라 discarded/ 로 닫는다
python3 .project_manager/tools/board.py discard T-NNNN merged --reason "T-MMMM 에 받아 반영"
python3 .project_manager/tools/board.py discard T-NNNN dropped --reason "취소 — 대체 ticket 이 처리"

# 잘못 종결했으면 되돌리기 (done/ · discarded/ → open/ · 종결을 빠져나가는 유일한 문)
python3 .project_manager/tools/board.py reopen T-NNNN --reason "오처리 복구"
```

### 새 ticket 발행
```bash
python3 .project_manager/tools/board.py new "모듈 X 구현 + 통합" --task <task> \
    --touches src/x.py,tests/test_x.py \
    --depends T-0001 \
    --tag phase-1
```

### 조회
```bash
python3 .project_manager/tools/board.py list                    # 전체 상태
python3 .project_manager/tools/board.py list --status open      # open 만
python3 .project_manager/tools/board.py list --tag phase-1      # phase-1 태그
python3 .project_manager/tools/board.py show T-0003             # 한 ticket 상세
python3 .project_manager/tools/board.py refresh                 # board.md 강제 재생성
```

## 디렉토리

```
tickets/
├── README.md               ← 이 파일
├── _template.md            ← 새 ticket 만들 때 board.py 가 복사
├── open/                   누구든 claim 가능 (depends_on 모두 done 일 때)
├── claimed/                작업 중 (frontmatter.claimed_by 가 작업자 식별 — 슬롯 `<pm>` 또는 multi-user 시 `<user>/<pm-slot>`)
├── blocked/                의존성/외부 대기 — claim 불가
├── done/                   완료 (작업이 실제로 끝난 종결)
└── discarded/              처분 종결 — 병합·폐기 (frontmatter `disposition: merged|dropped`)
```

## 충돌 회피

- **세션 시작 전 `board.py list` 확인** — 같은 파일을 건드리는 ticket 이 다른 세션에 claim 되어 있으면 다른 걸 골라라.
- **`touches:` 정확히 적기** — `git status` 가 회피의 마지막 보루.
- **claim 후 진행 없으면** — 소유 세션에서 `unclaim`, 소유 세션이 없으면 `unclaim --takeover --reason <사유> --task <task>` 로 소유를 해제한 뒤 새로 claim (운영 가이드, 자동화 X).

## ID 규칙

- 형식: `T-NNNN` — 4자리 zero-padded.
- 신규는 `board.py new` 가 자동 할당 (현재 최댓값 + 1).
- 파일명: `T-NNNN-<short-slug>.md`.

## 세션 식별

귀속 쓰기(new·claim 등)는 `--task <task>` 로 명시한다 (harness-무관·없으면 fail-loud). 조회·소유 대조의 board.py 식별 우선순위:
1. `--task` 인자
2. `$PM_SESSION_NAME` 환경변수 (구 `$CLAUDE_SESSION_NAME` = deprecated alias·여전히 인식)
3. 활성 슬롯 lease 가 정확히 1개면 그 세션 (단일-lease 유도)
4. 미해소

슬롯 대여 기록에 행이 0개면 이 홈엔 아직 작업 폴더가 없는 것이다 — `pm-config worktree add <repo> --user-ack <repo>` 로 작업 폴더를 만든 뒤 `pm-config alloc <repo> --task <task>` 로 task 에 빌리고 `pm-config task branch <task> <slot> <branch> --from <base>` 로 작업 브랜치를 만든다(새 폴더는 브랜치 없이 만들어진다).

## 보드 새로고침

`board.py` 의 모든 변경 명령 (`claim`, `complete`, `discard`, `reopen`, `block`,
`unclaim`, `unblock`, `new`) 끝에 자동 refresh. 수동 강제는 `board.py refresh`.

## 한계 (의도된 단순성)

- **분산 락 아님.** 같은 파일시스템 한 클론에서만 atomic. 두 머신이 동시에 쓰면 깨질 수 있음 — 운영상 1 머신 기준.
- **자동 unclaim 없음.** TTL 기반 자동 반납은 일부러 빼놨다. 사람이 결정.
- **의존성 그래프 검증.** `depends_on` 은 claim 시점에 한 번 검사. 순환 의존은 `board.py lint` 가 검출.
- **complete 동기화 통과 조건.** `board.py complete` 는 `done/` 으로 옮기기 전에 세 기준을 확인한다 — `log/current.md` entry · 묶음 검증 단계를 지난 뒤 (`--tests-pass`) · **DoD 기록**. DoD 기준은 본문 `## 완료 조건` 절의 체크박스를 보고 `- [x] <원문>` 또는 `- [>] <원문> (이월: <사유·귀속>)` 만 통과시킨다 (미체크·사유 없는 이월은 차단). 앞 두 기준의 정당한 예외는 `--allow-missing-log` / `--allow-untested` 로 우회하고, DoD 기준엔 우회 플래그가 없다 — 이월 표기가 그 자리다. **`## 완료 조건` 절 부재 · 체크박스 0개 (산문 DoD) · 전량 이월도 차단한다** — 전량 이월(체크박스가 전부 사유 있는 `- [>]`)은 완료가 아니라 처분이라, 거부 문구가 `board.py discard` 를 지목한다. 부분 이월(`- [x]` 하나 이상)은 통과한다.
- **thin ticket 차단.** `board.py lint` 는 open/claimed 본문에 `_template.md` placeholder 가 남았거나 표준 섹션 (목표/완료 조건/참고) 이 없으면 실패한다.
