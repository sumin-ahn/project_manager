# AGENTS.md — PM 어댑터 공통 코어

> 세션 진입점의 **harness-neutral 공통 코어**. 프로젝트 정체성·엔진 호출·완료 기록·결정 권한·안전 가드를 공유하며, 하네스별 실행·위임 지침과 함께 적용한다.

## 프로젝트 한 줄

한 줄 프로젝트 설명
<!-- TODO: probe 가 무엇을 하는 시스템인지 1~2 문장. -->

## 1. 엔진 호출 규약 (인코딩)

env prefix 없이 호출한다:

```bash
python3 .project_manager/tools/board.py list
```

- 엔진이 파일 IO `encoding="utf-8"`·콘솔 stdout reconfigure를 처리하므로 Windows/CP949·PowerShell에서도 env prefix가 불필요하다.
- 구버전 Windows·서드파티 파이프에서 필요할 때만 셸 문법으로 붙인다: PowerShell `$env:PYTHONUTF8='1';`, bash `PYTHONUTF8=1`. bash 문법을 강제하지 않는다.
- **PowerShell 5.x는 `&&` 체이닝 미지원**(ParseError)이다. `cd X && cmd` 금지; 도구 workdir 파라미터나 명령 분리로 실행한다. Windows 루트 facade는 `.\pm-config.cmd`·`.\pm-update.cmd`(bash 불요).

아래 `python3 …` 명령은 이 PC 의 인터프리터로 실행한다. 실제 런처는 부트스트랩 `현재 환경` 줄의 `python=` 값이다(clone 마다 다른 `.project_manager/local.conf` 의 `runtime.py=`, `pm-config init` 이 이 PC 에서 찾아 적는다). Windows 는 `py` 런처가 1순위다.

## 2. PM 부트스트랩 (세션 시작 시 순서)

**Read tool로 파일을 읽을 땐 절대 경로를 쓴다.**

<!-- pm-bootstrap-preread:start -->
세션 시작 필독 셋은 이미 로드된 진입문서, 현재 정체성의 `pm_state`, `/pm-bootstrap`(opencode) / `$pm-bootstrap`(codex) dump 한 번뿐이다.

1. **이 문서(AGENTS.md·공통 코어)** — 이미 로드된 프로젝트 규칙·구성.
2. **현재 정체성의 `pm_state`** — `.project_manager/.local/tasks/<task>/pm_state.md`다(git-ignored).
   신규 task는 bootstrap 진입 전 파일이 없어도 정상이다.
3. **`/pm-bootstrap`(opencode) / `$pm-bootstrap`(codex) dump 한 번** — board·git·차수·직전 handoff 본문·남은 작업을 한꺼번에
   surface한다. Python backbone은 `python3 .project_manager/tools/pm_bootstrap.py`다.
<!-- pm-bootstrap-preread:end -->

정식 계약은 `.project_manager/wiki/pm_role.md` §부트스트랩이 단일 진실이다.
`architecture.md`·`status.md`·`decisions/`·`roadmap.md`·전체 보드·타 슬롯 log는 시작 시
통독하지 않고 실제 필요가 생길 때 해당 절만 읽는다.

**현재 진실:** `architecture.md`는 현재 아키텍처 단일 진실이며, 옛 ADR 또는 현재 의도·실측과
충돌하면 기준으로 따른다. 바뀐 것은 읽는 시점뿐이다.

### 세션 식별

- **task 사용자 경로** — 시작/재개는 `/pm-bootstrap --task <task>`(opencode) / `$pm-bootstrap --task <task>`(codex), 종료는 `/pm-handoff`(opencode) / `$pm-handoff`(codex)(무인자 · 스킬은 인자를 받지 않는다)만 쓴다. 이 표기는 스킬 진입 표기이며 자체 slash command를 뜻하지 않는다. 신규 task는 작업공간 0개로 시작하고 task 진입 시 pm_state를 즉시 만든 뒤 PM이 슬롯을 별도로 대여한다. 기존 task는 보유 슬롯 집합과 task pm_state를 수령한다. Python backbone은 `pm_bootstrap.py --task <task>`·`pm_handoff.py --task <task> --user-ack <값>`을 사용하며, 종료 시 그 값은 PM 이 부트스트랩에서 사용자와 확인한 정체성으로 채운다. task와 repo/slot 혼합 진입은 엔진이 거부한다.
- 실행 위치 선택은 regression run·live-test record·claim 대상 저장소·new/cluster new 코드 트리·rounds resolve에 한정한다. 다중 작업공간 task는 `--task <task> --repo <repo> --slot <N>`으로 자기 실행 대상을 지정하며 귀속 task는 유지한다. 미소유·타 task·idle·쓰기용 readonly 및 선택 없는 다중 슬롯은 부작용 전에 거부한다. `--repo`/`--slot` 은 `--task` 와 함께일 때만 받는 위치 인자다. bootstrap·handoff·init·reid는 task 단독 입력이고, finish의 `--repo`/`--slot` 은 복구 문(`--reconcile-integrated`) 전용이며, finish 내부 확인은 묶음 브랜치로 작업 트리를 찾는다.
- **PM 세션 정체성은 task 이름 하나다.** board 귀속 쓰기(new·claim 등)는 `--task <task>`를 전달한다:
  ```bash
  python3 .project_manager/tools/board.py claim T-NNNN --task <task>   # task 의 폴더가 2개 이상이면 --repo <repo> --slot <N> 추가
  ```
  `--task`가 없으면 귀속 쓰기는 fail-loud 한다. 조회·소유 대조의 식별 우선순위는 `--task` > `$PM_SESSION_NAME`(구 `$CLAUDE_SESSION_NAME` deprecated alias) > 활성 슬롯 lease가 정확히 1개면 그 세션(단일-lease 유도) > 미해소다. 슬롯 대여 기록에 행이 하나도 없는 홈은 아직 작업 폴더가 없는 것이며, `pm-config worktree add <repo> --user-ack <repo>` 로 작업 폴더를 만든 뒤 `pm-config alloc <repo> --task <task>` 로 task 에 빌리고 `pm-config task branch <task> <slot> <branch> --from <base>` 로 작업 브랜치를 만든다(새 폴더는 브랜치 없이 만들어진다).
- 위임 식별 라벨: `orch-dev-TNNNN` / `orch-review-TNNNN`.

### 첫 turn 권장 보고 (부트스트랩 직후)

1. board 1줄: `done N / open N / claimed N / blocked N` + 회귀·lint·git 상태.
2. CLI가 dump한 handoff에서 핵심 산출물·메타 학습 3~5줄 요약.
3. pm_state "남은 작업" + open ticket 기반 다음 옵션.
4. *무엇부터 갈까요?* 결정 요청 + 권장 시퀀스 1줄. 결정은 사용자 몫이다.

## 4. 작업 완료 기록 (PM 손)

ticket을 닫을 때:

```bash
python3 .project_manager/tools/ticket_finish.py --cluster C-<ticket-group> --task <task>
```

추가로 PM이:

- `.project_manager/wiki/status.md` 해당 모듈 행 갱신.
- log에 handoff entry append(`pm_handoff.py`가 skeleton 생성).
- 묶음 검증 통과 확인(red면 닫지 않는다 · 검증 방법은 `pm-config verify <repo>` 로 본다).
- 논리적 체크포인트를 커밋하되 경로를 명시:
  ```bash
  git add <이번에 새로 만든 파일 경로들>          # 미추적 경로는 add 선행 필수
  git commit -m "T-NNNN — <요약>" -- \
    <ticket touches 의 실경로들> \
    .project_manager/wiki/status.md .project_manager/wiki/log/current.md \
    .project_manager/wiki/tickets/claimed/T-NNNN-<slug>.md \
    .project_manager/wiki/tickets/done/T-NNNN-<slug>.md
  ```
  bare commit은 남이 stage한 변경까지 싣는다. 공유 워킹트리는 선언 경로만 커밋한다. ⚠️ 미추적 파일을 pathspec에 바로 주면 `error: pathspec '…' did not match any file(s) known to git`로 전체 커밋이 rc=1이므로 먼저 `git add`한다. ⚠️ `claimed/`→`done/` 이동은 옛/새 경로를 함께 지정한다. 메시지 말미에 `Co-Authored-By` 트레일러를 둔다.

ADR/ticket/idea 참조는 ID-wikilink(`[[ADR-NNNN]]`·`[[T-NNNN]]`·`[[idea-NNNN]]`)만 사용한다. 생파일명·슬러그는 금지되며 `board.py lint --blocking`이 강제한다. 단일 진실은 [[pm_playbook]] §참조 규약이다.

## 5. PM 결정 권한

PM은 *어떻게*를 자율 결정하고, 사용자는 *무엇을·얼마의 비용으로·밖으로 내보낼지* 결정한다.

- **자율 + 사후 로그** — 새 ticket 발행/super-ticket 분할/depends_on 변경/block·unblock/spec 추출/일상 ADR(`scope: internal-process`)/위임.
- **사용자 승인(사전 동의)** — 미션·핵심 안전 경계/유료·한도 API 대량 호출/키 발급·외부 게시·배포/`scope: mission` ADR. 상세: [[pm_role.local.md]] §사용자 승인.
- **금지(PM·사용자 단독 불가)** — 미션 변경/핵심 안전 경계 약화/영구 수동 영역 자동화. 양측 합의+별도 ADR 필요. 상세: [[pm_role.local.md]] §금지.

## 6. 라이브 외부 행위 안전 가드

- 단위 테스트는 모두 mock; 라이브 외부 API 호출은 통합 테스트 마커로만 한다.
- 외부 비가역 행위(네트워크 송신·배포·키 발급)가 가능한 ticket은 사용자 명시 승인 후 진행한다.
- **프로덕션 진입점을 라이브로 실행하지 않는다.** mock 격리 자동 테스트로만 검증한다.
- 새 외부 비가역 행위에는 테스트 중 거부·opt-in 환경변수의 코드 안전 가드를 둔다.

### 프로젝트 고유 제약 (절대 위반 금지)

{{PROJECT_CONSTRAINTS}} <!-- TODO: 손으로 채우세요 -->
<!-- TODO: 이 프로젝트의 아키텍처 불변식·안전 경계. 위임 프롬프트(reviewer)에도 인용된다.
     제약이 없으면 이 절을 통째로 삭제해도 된다. -->

## 7. 자주 쓰는 명령

엔진이 인코딩을 처리하므로 env prefix 없이 호출한다(§1).

```bash
# 보드
python3 .project_manager/tools/board.py list
python3 .project_manager/tools/board.py show T-NNNN
python3 .project_manager/tools/board.py claim T-NNNN --task <task>
python3 .project_manager/tools/ticket_finish.py --cluster C-<ticket-group> --task <task>
python3 .project_manager/tools/board.py new "title" --task <task> --touches a.py,b.py --tag phase-1
python3 .project_manager/tools/board.py lint           # depends_on·thin-ticket 검사

# log
python3 .project_manager/tools/pm_log.py tail          # 마지막 entry (의미단위 읽기)
python3 .project_manager/tools/pm_log.py archive --before YYYY-MM-DD

# 핸드오프 (세션 종료)
python3 .project_manager/tools/pm_handoff.py --dry-run
# task 사용자 경로 — <값>은 사용자 메시지에서 받은 승인값(세션 생성 금지)
python3 .project_manager/tools/pm_handoff.py --task <task> --user-ack <값>

# 엔진 동기화 (메인테이너 · 루트 → 이 타깃)
python3 .project_manager/tools/pm_update.py --from <upstream> --dry-run
```

설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면 `pm_delegate.py` cross 다. 도구·프롬프트·role 매핑은 하네스별 운영 지침이 단일 진실이다.

컨텍스트 압축 기준은 하네스별 희망 기준 `harness.<name>.ctx_window_tokens`(기본 200000토큰)와 공통 비율 3개로 설정한다. 설정한 희망 기준을 보존하며, 실제 적용 기준은 독립 근거로 확인한 모델의 가용 한도 이하로 제한합니다. 모델 가용 한도 C는 적용(`/pm-update`(opencode) / `$pm-update`(codex)·`pm-config apply`·관리자 저장) 때 한 번 조회해 압축 한도 기록에 고정하고, 실제 적용 기준 E=min(W,C)를 체크포인트·경고·압축·relay가 함께 사용한다. 비율은 E 대비 사용률이며 `ctx.checkpoint_at_pct`(체크포인트·기본70%)·`ctx.precompact_at_pct`(압축 임박 경고·기본80%)·`ctx.compact_at_pct`(압축·기본90%)다. C를 조회하지 못하면 적용 전에 거부하고 설정 파일·기록을 바꾸지 않는다. 입력은 local.conf에서 설정한다. 실행 중에는 기록만 읽으며, 세션 모델이 기록 모델과 다르면 경고하고 기록이 없거나 local.conf 입력과 다르면 오류로 알린다. 같은 모델의 한도가 바뀌거나 경고·오류가 나면 `pm-config apply`를 다시 실행한다.

## 8. 핵심 디렉토리

| 경로 / 구성요소 | 의미 |
|---|---|
| `.project_manager/tools/` | board.py · ticket_finish.py · pm_bootstrap.py · pm_handoff.py · pm_log.py(공유 엔진 · 0 수정) |
| `.project_manager/wiki/` | 비-코드 산출물(작업/결정/사양/상태/domain 지식 레이어(§10)/pm_role·pm_state·pm_playbook/log/raw) |
| PM-workflow 스킬 | canonical `SKILL.md` 단일 소비. `/pm-bootstrap`(opencode) / `$pm-bootstrap`(codex) 같은 진입 표기로 호출하며 스킬 스캔 비활성화 금지. |
| 하네스 어댑터(하네스별 디렉토리) | subagent 정의 + 하네스별 실행 모델·위임 채널 |
| `AGENTS.md` | 이 파일: PM 부트스트랩·공통 코어 |

## 9. 막혔을 때

- 의존 ticket 미완/외부 키 없음 → `board.py block --reason "..."`.
- 잘못 claim → `board.py unclaim`.
- ticket 본문 부족 → 단일 진실인 본문을 먼저 보강.
- 모르는 결정 필요 → `.project_manager/wiki/decisions/`에 ADR 작성 후 진행.
- 위임 실패/결과 불완전 → 재위임 전에 ticket 본문·컨텍스트 예산 점검.

## 10. domain 지식 레이어 (살아있는 프로젝트 지식)

`.project_manager/wiki/domain/`은 현재 프로젝트의 무엇·어떻게를 계속 갱신하는 지식 그래프다. `architecture.md`가 구조·모듈·구현상태의 현재 단일 진실이고, domain 페이지는 `covers:` 코드 글롭 단위 세부 개념·절차·조사를 다룬다. architecture↔domain 충돌은 의도↔현실 드리프트로 취급한다.

`domain/_template.md`를 `domain/<주제>.md`로 복사해 작성한다:

- `type:` concept(무엇·왜) | guide(어떻게·절차) | research(조사·누적)
- `covers:` 담당 코드 글롭(예 `src/foo/**`), 코드 무관이면 비움.
- `derived:` false(사람 author) | true(코드 자동생성·손대지 마)

한 페이지에는 한 가지만 두고 `[[다른-페이지]]`로 연결한다(wikilink lint 검증).

```bash
python3 .project_manager/tools/domain.py list                      # 페이지 카탈로그 (type·covers·stale)
python3 .project_manager/tools/domain.py affected --ticket T-NNNN  # ticket touches 와 겹치는 covers 페이지 (불러오기)
python3 .project_manager/tools/domain.py capture --tickets T-NNNN  # touch∩covers 갱신 reminder (채록)
python3 .project_manager/tools/domain.py lint                      # freshness — stale 페이지 검사
```

코드 touch → `domain affected`로 겹치는 페이지 불러오기 → `domain capture` reminder → 채록한다. `covers` 코드가 페이지 `updated` 후 바뀌면 `domain lint`가 **stale** ⚠로 가시화하되 막지는 않는다. PM은 위임 전에 영향 페이지를 dev 프롬프트에 동반하고 완료 때 채록한다.

## 참고

- `.project_manager/wiki/pm_role.md` — PM 책임·결정 권한·핸드오프 단일 진실
- `.project_manager/wiki/pm_playbook.md` — 묶음 진행 패턴·메타 정책(필요 시 Read)
- ADR-0006 · ADR-0069 (`.project_manager/wiki/decisions/`) — 진입 doc 공통 코어 + 하네스별 전달 채널 결정
