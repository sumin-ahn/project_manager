---
name: pm-dev-delegate
description: "orchestrator dev/code-reviewer 위임 표준 프롬프트 + touches disjoint 안전성 cross-check + background 옵션. claim 은 별도 (pm-cluster-claim). reviewer 위임 시 status.md/log/current.md 갱신 책임 명시. Triggers: 'dev 위임', 'reviewer 위임', 'T-NNNN 위임', 'pm-dev-delegate'."
audience: pm-internal
---

# /pm-dev-delegate T-NNNN [--role architect|developer|code-reviewer] — orchestrator 위임

> **harness 노트:** 아래 위임 블록은 **claude**(`Agent` 툴 · `subagent_type` · `run_in_background`) 표기다. **opencode** 는 native `subagent` 도구에 `agent`(=`subagent_type` 값)·`description`·`prompt` 를 주고, 호출이 늘 백그라운드라 background 필드가 없으며 결과는 `<subagent>` 메시지로 온다. **codex** 는 `spawn_agent(agent_type=…)` 를 쓰며 카드를 `.agents/skills/pm-dev-delegate/SKILL.md` 로 따로 출하한다. 필드 이름만 다르고 prepare→spawn→collect 절차와 프롬프트 본문은 세 하네스가 같다. ticket 본문이 self-contained 의무 충족 시 위임 프롬프트는 한 줄.

환경별 명령 문법은 부트스트랩의 "현재 환경" 표시에 맞춰 [Windows 안내](../references/environment-windows.md) 또는 [Linux/macOS 안내](../references/environment-posix.md)를 참조한다.

상황별 운영 상세는 [references/operational-details.md](../../.claude/skills/pm-dev-delegate/references/operational-details.md)를 해당 상황에서 읽는다.

## 클러스터 단계 표 (운영 단위 = 티켓 묶음)

운영 단위는 티켓 하나가 아니라 **묶음(클러스터)** 이다. 설계·리뷰·fix 는 묶음당 1회, 개발만
티켓당 1회다. 티켓 하나짜리 묶음도 **크기 1 클러스터**이고 같은 경로를 그대로 탄다(특례 없음).
**라운드 순번이 곧 단계**이며 묶음 멤버 전부가 같은 순번을 쓴다.

| 단계 | 실행 | 단위 | 라운드 순번 |
|---|---|---|---|
| 묶음 선언 | `board.py cluster new` | 묶음 1 | — |
| 작업 폴더 전환 | `worktree_pool.py switch <slot> task/<ticket-group>`(`<slot>=work/<repo>_<N>` · claim 뒤, 코드 변경이 없어도 · 작업·종결 전) | 묶음 1 | — |
| 설계 | `ticket prepare --cluster --role architect` | 세션 1 · 라운드 파일 N | `01-architect` |
| 구현 | `ticket prepare --cluster --role developer` | 티켓당 1 | `02-developer` |
| 리뷰 | `ticket prepare --cluster --role code-reviewer`(같은 하네스) 또는 `--role code-reviewer --cluster`(다른 하네스) | 세션 1 · 라운드 파일 N | `03-code-reviewer` |
| fix | `ticket prepare --cluster --role developer` | 묶음 브랜치 1명 | `04-developer` |
| 종결 | `ticket_finish.py --cluster`(종결이 `rounds resolve --cluster` 를 부른다) | 묶음 1 | — |

```bash
python3 .project_manager/tools/board.py cluster new <ticket-group> --tickets <T-NNNN,T-NNNN> --spike <설계 문서 경로> --task <task>
python3 .project_manager/tools/pm_delegate.py ticket prepare --cluster C-<ticket-group> --role architect --cwd <worktree 절대경로>
python3 .project_manager/tools/pm_delegate.py ticket prepare --cluster C-<ticket-group> --role developer --cwd <worktree 절대경로>
python3 .project_manager/tools/pm_delegate.py ticket prepare --cluster C-<ticket-group> --role code-reviewer --cwd <worktree 절대경로> --focus <검토 중점 파일>
python3 .project_manager/tools/pm_delegate.py --role code-reviewer --cluster C-<ticket-group> --cwd <worktree 절대경로> --focus <검토 중점 파일>
python3 .project_manager/tools/ticket_finish.py --cluster C-<ticket-group> --task <task>
```

- 수열·테스트·종결의 규범은 [`pm_principles.md`](../../../.project_manager/wiki/pm_principles.md)
  §"티켓과 위임"만 소유한다. 이 카드는 위 표의 prepare/collect 호출 절차만 제공한다.
- 리뷰 행의 두 명령은 하네스로 고른다 — 같은 하네스면 준비(`ticket prepare`), 다르면 교차 실행이다(§code-reviewer 위임).
- 현재 묶음 기록 단계는 `python3 .project_manager/tools/board.py cluster show C-<ticket-group>`으로 확인한다.
- **리뷰 집계 티켓 처분은 종결이 실행한다** — 종결 2단계가 `pm_delegate.py rounds resolve --cluster C-<ticket-group> --pm-verified` 를 부르고 확인 커맨드도 엔진이 돌린다. PM 이 따로 부를 일은 처분만 먼저 확인할 때뿐이다.
- 자동 크기 1 묶음 기록을 실행 묶음으로 사용하기 전에 기존 `board.py cluster new`로 실제 제품 트리의 branch/base_branch와 멤버를 명시해 연결한다. 연결되지 않은 branch 없는 옛 묶음 기록은 기준 브랜치 이름만으로 제품 출처를 입증할 수 없어 실행·종결 전에 거부한다. 동명 main·PM 홈·created_by·현재 cwd·단일 슬롯을 연결 근거로 사용하지 않으며 묶음 기록을 자동 덮어쓰지 않는다. 코드 트리 없는 draft 작성은 유지하고 공유 승격 전에 같은 명령으로 연결한다.

## 사전 조건

- 묶음이 선언돼 있고 멤버 티켓이 claim 됐다 (`/pm-cluster-claim` 통과 · claim 정체성 `--task <task>`).
- claim 뒤 작업 폴더를 `worktree_pool.py switch <slot> task/<ticket-group>`(`<slot>=work/<repo>_<N>`)로 묶음 브랜치에 옮겼다(코드 변경이 없어도 · 작업·종결 전).
- 예외 — **draft의 architect 본문 점검 라운드는 claim 이전**이다. 엔진이 draft × architect만 허용하고(developer·code-reviewer의 draft 라운드는 거부) 이 경로는 board-git sync 0회다.
- depends_on 모두 done.
- touches 명시.
- DoD verify-able.
- **컨텍스트 예산 확인** — touches 대형 파일·광범위 읽기 필요 시 dev truncation 위험. claim 전에 본문이 정확한 함수/라인·패턴 reference로 읽기 범위를 좁혔는지 확인한다. 티켓 생성·목표 확대 판단은 [`pm_principles.md`](../../../.project_manager/wiki/pm_principles.md) §"티켓과 위임"을 참조한다.

## domain 불러오기 (dev 위임 전)

ticket 의 covers 매칭 domain 페이지를 띄워 dev 에게 전달한다:

```bash
python3 .project_manager/tools/domain.py affected --ticket T-NNNN
```

- 출력은 ticket touches ∩ 페이지 `covers`. `⚠ `는 담당 코드가 페이지 갱신 후 커밋된 **stale**.
- `(영향 domain 페이지 없음)`이면 생략.
- 매칭 경로를 developer 프롬프트에 인용한다. ⚠ stale 은 담당 코드 변경 후 미갱신이므로 **맹신 말 것** 경고를 붙인다(enforcement 아닌 visibility).

## 작업 위치 주입

dev 작업 worktree를 PM이 해소한 **절대경로**로 프롬프트에 넣는다. cwd는 해소에 참여하지 않는다:

```bash
python3 .project_manager/tools/board.py regression run --task <task>
# 출력: "regression: 작업공간(task <task>) → <worktree 절대경로>"
```

- 출력된 `<worktree 절대경로>`를 developer 프롬프트의 **작업 위치**에 넣는다.
- task가 슬롯을 여럿 보유하면 실행 대상을 `--task <task> --repo <repo> --slot <N>`으로 지정한다. 지목하는 폴더는 switch 로 묶음 브랜치에 옮긴 작업 폴더다(통합 폴더 아님). 예: `python3 .project_manager/tools/board.py regression run --task main --repo project_manager --slot 2`. 귀속은 main이며 실행 대상만 슬롯2(묶음 브랜치로 switch 한 작업 폴더)이다. 선택 없는 다중 슬롯, 같은 repo의 슬롯이 여럿인데 repo만 지정한 경우, 타 task·idle·쓰기용 readonly 슬롯은 부작용 전에 거부한다. 암묵 선택과 반납을 통한 위치 선택은 사용하지 않는다.

## 위임 설정 조회와 transport 선택 (`pm_delegate`)

transport 규칙은 한 문장이다. 설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면
`pm_delegate.py` cross 다.

`local.conf`의 `delegate.<role>[.<tier>]` 매핑은 native transport와 cross transport가 모두 읽는 위임
설정의 단일 진실이다. native agent 카드의 모델은 conf와 일치해야 하며 가드가 불일치를 경고하되 spawn을 막거나 카드를 자동 수정하지 않는다. `delegate.enabled`는
위임 전체의 마스터 스위치(기본 허용·채널 무관)이며 native/cross 어느 쪽도 예외가 아니다.
cross 위임은 통상 과금이 발생하는 유료 호출이다 — 그 승인은 도구 승인 기준이 소유하며 이
스위치가 대신하지 않는다.
1차 판정은 이 카드이며 `pm_delegate.py` same-harness 경고는 never-block 백스톱이다.

### 라운드 파일 — 모든 위임의 준비/돌려받기

developer·code-reviewer·architect·researcher는 PM 홈 티켓을 직접 편집하지 않는다. PM은 단계마다
`ticket prepare --cluster`로 board 에 **묶음 멤버 전부의** 라운드 순번을 예약하고, 엔진이 run-dir
하나에 티켓마다 **쓸 수 있는 파일 하나**(`<티켓>/NN-<역할>.md`)와 읽기 전용 입력(`spec.md`=티켓
명세 · `rounds/`=이전 라운드)을 깐다. 에이전트는 프롬프트에 주입된 그 절대경로들만 채우고 파일
이름·순번은 엔진이 만든다.

- **native prepare → spawn → collect**:

  ```bash
  python3 .project_manager/tools/pm_delegate.py ticket prepare \
      --cluster C-<ticket-group> --role <developer|architect> \
      --cwd <작업 worktree 절대경로>
  # 티켓마다 stdout JSON 한 줄 — `copy`(라운드 파일 절대경로)만 native Agent 프롬프트에 주입한다.
  # native 위임 종료 뒤(rc/판정과 무관) — run-dir 을 주면 그 run 의 티켓 전부를 한 번에 돌려받는다:
  python3 .project_manager/tools/pm_delegate.py ticket collect \
      --copy <prepare JSON의 copy 또는 그 run-dir> --cwd <작업 worktree 절대경로>
  # 돌려받지 않은 준비 조회(컴팩션·세션 교체 뒤 복구 진입점):
  #   python3 .project_manager/tools/pm_delegate.py ticket copies --uncollected
  ```

  prepare가 실패하면 spawn하지 않는다. 돌려받기가 실패하면 티켓을 다음 단계로 넘기지 않고 같은
  `--copy`로 재실행한다. 돌려받기 성공 = run-dir 삭제 = run 닫힘이라 다시 돌려받기 개념이 없고, 닫힌 run에
  다시 부르면 파일이 없어 자연 실패한다. 준비마다 새 run-dir 을 쓰므로 서로 덮지 않는다.
  거부 판정(역할·상태·예산·순서)은 **전부 예약 앞**이라 거부된 준비가 board 에 고아 라운드를
  남기지 않는다.
  **`ticket prepare`는 역할이 native(하네스가 PM 하네스와 일치)일 때만 통과한다** — cross 역할은
  주인 없는 빈 양식을 막기 위해 rc≠0 으로 거부되며, 아래 실 실행(리뷰 `--cluster C-<ticket-group>`, 그 밖
  `--ticket <T-NNNN>`)이 자동 준비하라는 해결 방법을 낸다. 리뷰 준비는 `--cluster` 로만 받는다
  (`--ticket` 리뷰 준비는 rc 2).

- **cross 자동 후처리**: 아래 실 실행에 `--ticket T-NNNN`(리뷰는 `--cluster C-<ticket-group>`)을 주면 `pm_delegate.py`가 prepare,
  라운드 파일 경로 preamble 합성, subprocess 실행, `finally` 돌려받기를 한 호출에서 수행한다.
  하네스 rc 비정상·runner 예외에도 돌려받기를 시도하며, 돌려받기 실패는 원래 rc보다 강한 비정상 종료와
  진단을 stderr에 낸다. 실패 시 남은 run-dir 을 진단한 뒤 같은 `--copy`로 다시 돌려받거나 새
  prepare/위임을 수행한다. resume 때 덧붙이는 차이, 세션 불일치 뒤 fresh retry, 인프라 fallback도 이번
  호출에서 준비한 **같은 라운드 파일 경로** 지시를 매 wire에 다시 싣고, 전 시도가 끝난 뒤 한 번
  돌려받는다. `--dry-run`은 무부수효과라 준비하지 않는다.

- **실패 판정**: PM 홈 위임 라운드 기록에 준비 항목이 없는 경로, 그 기록의 board 경로와 라운드 이름 불일치,
  예약 소실(board 라운드 파일 부재)은 board 를 바꾸지 않고 rc=1이다. run-dir 과 board 라운드를
  보존한 채 원인을 고친 뒤 출력된 copy 경로로 `ticket collect --copy <copy> --cwd <worktree>` 를
  다시 실행한다. 산출이
  **빈 양식 그대로**면 board 를 바꾸지 않고 경고만 내며 run-dir 을 남긴다(막는 것이 아니라 같은 세션을
  이어 시킬 여지다). run-dir 루트 `.project_manager/.local/delegate-ticket-copies/`는 tracked
  `.project_manager/.gitignore`의 `.local/` 규칙으로 무시되어 `git status --short`와 커밋 대상에
  나타나지 않는다(prepare가 `git check-ignore`로 확인하고 규칙 부재 시 fail-loud). 돌려받기는 board
  라운드 파일을 원자 교체하고 JSON의 `changed`와 `sync_ready`를 별도 반환한다.

### 1. 매핑 조회 (dry-run)

실 스폰 없이 하네스·모델을 확인한다(rc=0):

```bash
python3 .project_manager/tools/pm_delegate.py --dry-run \
    --role <developer|researcher|architect> \
    --prompt-file <task 프롬프트 파일 절대경로> --cwd <작업 worktree 절대경로> [--tier normal|hard]
# 리뷰 미리보기는 프롬프트 파일 없이 묶음으로 준다:
python3 .project_manager/tools/pm_delegate.py --dry-run \
    --role code-reviewer --cluster C-<ticket-group> --cwd <작업 worktree 절대경로>
```

- 출력: 해소된 `(harness, model, reasoning)` + 합성 프롬프트 + argv. 하네스를 부르지 않는다.
- dry-run은 opt-in 통과 조건을 건너뛰며 항상 rc=0 미리보기. opt-in OFF의 `rc=3`은 실 실행에서만 발생.
- 역할 매핑 미설정은 `rc=1` fail-loud. `local.conf`에 `delegate.<role>.harness/.model`을 채운다. 말없는 대체 동작은 없다. 단 `delegate.<role>[.<tier>].fallback.harness/.model[/.reasoning]`을 명시하면 **인프라 실패**(스폰 실패·한도·타임아웃·stall)에만 대체 하네스·모델로 한 번 넘어가고 사유를 stderr에 표기한다. 판정 반려에는 발동하지 않는다. 권장 조합은 claude/opus.
- `--tier`는 developer 전용. 비-개발 역할에 주면 usage error.

### developer 티어

- **hard**: 하나라도 해당하면 선택 — 엔진 코어 로직, 파서/문법 변경, 비파괴(하위호환) 계약, cross-module(여러 모듈 동시 변경), 보안 경계, **회귀 광범위**(넓은 blast-radius).
- **normal**: 단일 모듈 변경, docs, 기계적 sweep(rename·표기 통일), 테스트 추가, 자명한 fix.
- 경계가 애매하면 **hard 상향**.

cross는 **`--tier hard`**, native는 그 하네스의 hard 카드(`developer-hard`)를 선택한다. 세 하네스가 모두 그 카드를 출하한다(claude `.claude/agents/developer-hard.md` · codex `.codex/agents/developer-hard.toml` · opencode `.opencode/agents/developer-hard.md`). 티어 매핑은 하네스-중립이며 각 하네스가 normal/hard 프로필을 가진다(예: `delegate.developer.harness=claude`·`.model=sonnet` / `delegate.developer.hard.harness=claude`·`.model=opus`).

**hard 프로필 미설정은 fail-loud·대체 동작 없음.** `delegate.developer.hard.*`가 없으면 normal로 낮추지 않고 `rc=1`로 거부한다. native hard 카드는 세 하네스에 모두 출하되므로 하네스를 이유로 hard 를 normal 로 대신하지 않는다 — 카드가 없는 트리면 명시 추가한다.

### 2. native/cross

- **target harness == PM 하네스**: 아래 실행 패턴대로 native 위임(claude=Agent 툴 `subagent_type`, codex=`spawn_agent`, opencode=subagent). 리뷰도 같다 — 준비가 낸 프롬프트 파일을 code-reviewer 서브에이전트에 넘긴다(§code-reviewer 위임).
- **target harness != PM 하네스**: 아래 `pm_delegate` 호출(리뷰는 `--role code-reviewer --cluster`).

### 3. cross 실행

target이 다른 하네스면 `--dry-run`을 떼고 실행한다(유료 호출):

**Claude PM은 아래 실 실행 커맨드를 Bash 툴로 호출할 때 `timeout: 29300000`(ms)을 반드시
명시한다.** 이는 CLI `--timeout`(위임 turn 벽시계)이 아니라 호출층 Bash 툴 파라미터다.
`BASH_DEFAULT_TIMEOUT_MS=1800000`은 일반 무-파라미터 명령용이라 cross 위임에 의존하지 않는다.

```bash
python3 .project_manager/tools/pm_delegate.py --role <역할> \
    --prompt-file <프롬프트 파일 절대경로> --cwd <작업 worktree 절대경로> [--tier normal|hard] [--ticket T-NNNN]
```

- `--prompt-file`: self-contained task 프롬프트 파일. 아래 developer 위임 본문을 그대로 저장한다(리뷰 프롬프트는 엔진이 조립한다). 해소된 `--cwd` 하위 또는 이 repo `.project_manager/` 하위만 허용하며 repo 밖은 fail-loud·유출 차단.
- `--cwd`: 구현할 worktree **절대경로**. 모든 역할 필수(기본값 없음). task-mode 해소값을 실값으로 넣는다.
- `--tier`: developer에만 사용.
- role preamble(역할 정체성, commit/push 등 git 비가역·board 조작·어댑터 `.claude/.codex/.opencode` 수정 금지)은 엔진이 자동 합성한다. 프롬프트 파일에는 작업만 담고 금지 문구를 중복하지 않는다.
- developer·architect의 정식 실행은 `--ticket`, code-reviewer 는 `--cluster` 를 받아 라운드 파일을 자동 준비하고, 그 절대경로만 편집한다. Codex reviewer는 실행 root를 격리 tmp로 옮긴 `workspace-write`와 정확한 copy run-dir `--add-dir`만 사용해 원 worktree를 read-only로 둔다. OpenCode는 native에서 `mode: all` custom 역할 카드, cross에서 `run --agent <role>`와 엔진 소유 런타임 role config를 쓴다. 수신 저장소에 `.opencode/agents`가 없어도 정제된 env에 이번 역할 하나의 mode/permission을 주입하고 모델은 CLI로 명시해 default build/plan 으로 대신하는 것을 막는다. reviewer는 라운드 파일 기록을 위해 edit 가능하며 추가-dir 기능이 없어 repo 쓰기 범위를 경고한다. Claude·OpenCode처럼 단일 경로 쓰기 격리를 보장하지 못해도 경고 후 사용자가 고른 target으로 계속 실행하며, 역할 규약과 위임 전후 git/touches 감사가 범위 밖 변경을 loud하게 드러낸다. target 자동 대체·새 reviewer opt-in·새 sandbox는 추가하지 않는다.
- 병렬 위임은 호출측 PM 하네스의 background 실행(claude Bash `run_in_background` 등)으로 동기·stateless `pm_delegate` 호출을 병렬화한다.
- 같은 세션이 claim 중인 다른 ticket과 `touches`가 겹치면(dry-run 포함) `pm_delegate`가 이미 `=== 병렬 위임 touches 겹침 ===` 경고를 stderr에 낸다(never-block·해결 방법: 순차 실행 또는 슬롯 분리). 이 경고 하나만으로 "겹치니 직렬"로 판단하지 않는다 — `board.py new`/`promote`가 발행 시점에 낸 가용(idle) 슬롯 수 재료를 함께 보고, 슬롯이 남아 있으면 순차 대신 슬롯 분리로 병렬을 유지한다.
- 결과: `rc=0` 성공(stdout 첫 줄=실행 provenance, 대체 하네스로 실행하면 실제 하네스 포함; 이후 최종 reply; raw 파일 기록), `rc=1` 실패(loud·raw 경로 stderr), `rc=3` 위임 스위치 off. PM이 reply를 검토하고 board를 갱신하며 위임 대상은 board를 조작하지 않는다.
- `--ticket T-NNNN`은 해당 ticket `touches`를 허용 집합으로 전후 워크스페이스를 비교해 범위 밖 신규/변경/커밋을 stderr 경고한다(차단 아님·rc 불변). 생략 시 허용 0이라 모든 변경을 경고한다. **dev 위임에는 `--ticket`이 표준**.

### 위임 마스터 스위치

**위임자는 피위임자에게 자신과 같은 권한을 준다** — 위임 방향·하네스 조합과 무관하다(코덱스가 PM 일 때
클로드에게 위임하든, 오픈코드가 코덱스에게 위임하든 같다). 위임 경로에서 접근 권한·경로·env·볼 수 있는
내용을 좁히는 자리는 만들지 않는다. 남는 비대칭은 CLI 형식과 역할(generate≠evaluate)뿐이다.

`delegate.enabled`는 "PM이 위임을 해도 되는가" 하나만 정한다. **기본은 허용**이고 채널(native/cross)로
갈리지 않는다 — 키를 지우면 허용, 명시적으로 끄려면 `false`:

```ini
# local.conf (per-clone·git-ignored)
delegate.enabled = false
```

끄면 세 층이 막는다: `pm_delegate` 실행 `rc=3` · `pm_delegate ticket prepare` `rc=3`(run-dir·라운드
순번 미생성) · 훅이 깔린 하네스의 역할 spawn `deny`. `ticket collect`/`copies`와 `--dry-run`은 이 통과 조건
밖이다(진행 중 라운드가 고아가 되지 않게).

**차단 범위의 한계**: 훅 등록 파일(`settings.json`·`hooks.json`·`opencode.jsonc`)은 채택자 소유라
엔진이 전파하지 않는다. 가드는 판정을 얻지 못하면 그 위임 호출을 막는다(Claude Code·opencode
`[delegate-channel/판정 실패]`, Codex `[hook-dispatch/판정 실패]`). 훅을 깔지 않은 구성과 하네스가 막을
방법을 주지 않는 실패(Codex 의 훅 시간 초과와 바뀐 `hooks.json`을 `/hooks`로 다시 신뢰하기 전 구간,
v2.1.295 미만 Claude Code 의 훅 시작 실패·시간 초과)에서는 티켓 없는 ad-hoc native spawn을 막지 못한다 —
스위치가 "모든 native를 막는다"고 읽으면 그것이 false-green이다.

## 실행 패턴

### developer 위임

위임 전에 `./pm-config.sh verify work/<repo>_<N>` 로 그 슬롯의 적용 값을 본다. 정하지 않음이면
developer 돌려받기가 멈추므로 먼저 사용자와 정한다([[pm-bootstrap]] §검증 방법을 정하지 않은 저장소).

```
Agent 툴 호출:
  description: "T-NNNN implement"
  subagent_type: developer
  run_in_background: true (병렬 위임 시) | false (직렬·이 결과에 의존 시)
  prompt:
    "T-NNNN 을 구현하라.

     라운드 파일(절대경로): <prepare JSON의 copy> — 이름은 `NN-developer.md`. 산출은 이 파일
     하나에만 쓰고(첫 줄 헤더 유지·그 아래 빈 양식을 채움), 같은 디렉터리의 `spec.md`(티켓 명세)와
     `rounds/`(이전 라운드)는 읽기 전용으로만 읽어라. PM 홈 티켓은 편집하지 마라.

     세션명: orch-dev-TNNNN (board.py 조작은 orchestrator(PM) 담당·dev 는 코드+테스트만).
     작업 위치(worktree 절대경로): <해소 절대경로>.

     ticket 본문은 python3 .project_manager/tools/board.py show T-NNNN 로 확인.
     등록 worktree 에 board 가 없으면 엔진이 그 트리의 `.git` 포인터에서 소유 PM 홈을 유도하고,
     read 명령이 요구하는 PM-owned 입력을 그 홈으로 **함께** 해소한다 — 첫 줄의
     `PM 입력 대상 저장소: <PM 홈> (PM 홈 대체 입력: <입력 목록>)` 을 확인하라(`show` 는 `board`, `lint` 는
     `board·areas·wiki(...)·hooks·local.conf`). 유도가 안 되면(공용 Git 저장소를 못 읽거나, 그
     구성에서 홈을 못 찾거나, 찾은 홈에 `.project_manager` 가 없으면) 추측하지 않고
     `[중단] 소유 PM 홈을 확정할 수 없습니다: …` + rc1 로 멈춘다(read·mutation 같은 문구) — 그때는
     **프롬프트 요약만으로 진행하지 말고 즉시 PM 에게 보고**하라. board mutation 은 다른 홈으로 대신하지 않으며
     PM 홈에서만 실행한다.
     본문이 self-contained — 목표/인터페이스/결정/DoD/참고 절 대로 구현.
     (PM 첨부 — 불러온 domain 페이지: <domain affected 출력 경로·있으면>. ⚠ 표시분은 stale 이니 맹신 말 것.)

     클래스 전수 열거 의무:
     - 구현 전에 결함 클래스의 인스턴스를 진입점·플랫폼·실패 모드·호출 경로 기준으로 전수 나열해 보고.
     - 열거한 인스턴스 전부 처리. 보고된 사례만 처리한 결과는 미완.
     - 전수 열거가 불가능하면 불가능 사실과 열거 경계를 보고.
     - 스코프 확대 금지. 클래스는 해당 결함의 클래스에 한정하며 티켓 밖 기능은 포함 금지.

     역방향 확인 의무:
     - 고침이 반대 방향 실패를 만들지 않았는지 단언.
     - 느슨함을 조인 fix 는 과하게 막음 확인.
     - 조임을 푼 fix 는 누락 확인.
     - 차단을 추가한 fix 는 정상 사용 차단 확인.

     검증 근거(PM 이 실값으로 지정): <무엇으로 재는지 — 실제 git 이 만든 산출물·설치 바이너리에서
     추출한 fixture·fake runner 아닌 층의 동작 단언. 미지정 금지 — cold dev 는 픽스처를 지어낸다.>
     inner-loop 회귀 범위: <티켓 테스트 파일 목록>. 라운드 파일에 `## 회귀` 절이 있으면(검증 방법이
     `command:`) 단계 종료 때 그 커맨드 줄의 명령을 그대로 실행하고 결과 줄에 `rc=0` 결과를 채운다.
     절이 없으면(`none`) 기록하지 않는다. 실행 횟수와 red 처리의
     규범은 `.project_manager/wiki/pm_principles.md` §티켓과 위임을 참조한다.

     완료 시 보고:
     - 변경 파일 목록
     - 열거한 인스턴스 목록과 각각의 처리
     - 신규 테스트 수
     - 지정 시험 결과 (명령·rc · 범위 명시)
     - 검증 방법이 `command:` 면 단계 종료 검증 명령과 `rc=0` 결과
     - DoD 각 항목별 충족 evidence 명시
     - fix 라운드면 엔진이 만든 검증 빈 양식을 accepted ID 전수로 채운다(재현 커맨드·기대값·fix 전
       실값). 기계로 확인할 수 없는 항목은 빈 양식이 제공하는 닫힌 사유로 선언한다. 형식·낱말은 빈 양식이
       단일 진실이다."
```

> ⚠ **kill 되어도 산출은 남는다 — 단 `pm_delegate`/`additional_reviewer` 실행에 한한다.**
> **cross-harness** 위임(`pm_delegate.py`)과 추가 리뷰(`additional_reviewer.py`)는 raw 를 실행 *전*에
> 공유 JSON 기록 파일(`.project_manager/.local/raw_outputs.json`)에 등재하고 종료 시 감사 관측치
> (`rc`·`elapsed_sec`·`silence_sec`)로 마감한다. 백그라운드 호출이 끊겨 stdout(그 안의 raw 경로)을
> 잃어도 `python3 .project_manager/tools/pm_delegate.py raw [--unfinished]` 로 절대경로를 조회하라 —
> **미마감 레코드 자체가 kill 증거**다. 재위임 전에 반드시 확인한다(완성분을 버리고 중복 과금하는 경로).
> **native 위임은 raw 출력 기록에는 남지 않지만 라운드 파일에는 남는다** — 같은 하네스 안에서 도는 위임은
> 위 native prepare→spawn→collect를 수행한다. 하네스 보고/전사가 끊겨도 prepare가 출력한 라운드
> 파일을 먼저 읽고, `ticket collect --copy ... --cwd ...`로 돌려받은 뒤에만 재위임한다. 경로마저
> 잃었으면 `ticket copies --uncollected`가 돌려받지 않은 준비를 열거한다.
> **어느 기록 파일을 봤는지 첫 줄로 확인한다** — `조회 기록 파일: <절대경로>`. 기록 파일은 **엔진 사본별**이라
> `경고: 다른 엔진 사본의 raw 출력 기록 파일이 있습니다(이 조회에서는 읽지 않음): <경로>` 가 뜨면 자동 대체 조회가
> 된 게 아니다 — 표시된 사본에서 **명시적으로 다시 조회**하라. `--output-dir DIR` 로 저장한 산출은
> `pm_delegate.py raw --output-dir DIR` 로 조회한다.

### code-reviewer 위임 (묶음 1회)

리뷰 단위는 묶음이다. **프롬프트 조립·라운드 자리 예약은 엔진이 한다 — PM 이 넣는 것은 검토 중점
문단 하나(`--focus`)뿐이다.** 실행은 다른 역할과 같은 규칙이다 — 리뷰 하네스가 PM 하네스와 같으면
native 서브에이전트, 다르면 `pm_delegate.py` 교차 실행이다.

**같은 하네스 — 준비 → spawn → 돌려받기**:

```bash
python3 .project_manager/tools/pm_delegate.py ticket prepare \
    --cluster C-<ticket-group> --role code-reviewer \
    --cwd <작업 worktree 절대경로> --focus <검토 중점 문단 파일 절대경로>
# 멤버마다 stdout JSON 한 줄 — `copy`(그 티켓 라운드 파일)·`prompt`(엔진이 조립한 리뷰 프롬프트 파일·멤버 공통).
# 서브에이전트 종료 뒤(판정과 무관) run-dir 하나로 멤버 전부를 돌려받는다:
python3 .project_manager/tools/pm_delegate.py ticket collect \
    --copy <prepare JSON의 copy 또는 그 run-dir> --cwd <작업 worktree 절대경로>
```

```
Agent 툴 호출:
  description: "C-<ticket-group> review"
  subagent_type: code-reviewer
  run_in_background: false
  prompt:
    "리뷰 프롬프트 파일(절대경로): <prepare JSON의 prompt> — 이 파일을 읽고 그 지시대로 묶음을
     검토하라. 작업 위치·변경 범위·멤버별 라운드 파일 경로는 그 파일이 단일 진실이다."
```

**다른 하네스 — 전경 실행**:

```bash
python3 .project_manager/tools/pm_delegate.py --role code-reviewer \
    --cluster C-<ticket-group> --cwd <작업 worktree 절대경로> \
    --focus <검토 중점 문단 파일 절대경로>
```

엔진이 같은 준비를 한 뒤 리뷰 하네스를 슬롯(`--cwd`)에서 실행하고, 끝나면(rc 와 무관) 멤버 라운드를
돌려받는다. `--prompt-file` 은 이 경로에 주지 않는다.

- **리뷰 입력** = 묶음 기록의 통합 브랜치와 묶음 브랜치의 merge-base 이후 묶음 브랜치 변경 전부다.
  통합 브랜치가 그동안 앞서 갔어도 받아 반영한 부분은 조상이라 빠진다. 리뷰어는 슬롯을 그대로 읽는다.
- **리뷰 트리 검사**: 준비는 슬롯이 묶음 브랜치이고 작업 트리 변경이 0 일 때만 통과한다(커밋하지 않은
  변경이 있으면 예약 전에 거부한다). 돌려받기는 슬롯 HEAD·작업 트리가 준비 시점과 같을 때만 통과한다 —
  리뷰어가 sensitivity 확인으로 파일을 임시로 고쳤다면 종료 전에 원상 복원해야 한다. 무시되는
  `.project_manager/.local/` 아래 라운드 파일만 바뀐 것은 변경이 아니다.
- **프롬프트**는 엔진이 조립한다 — 슬롯 절대경로·입력 범위·변경 파일 목록·diff·멤버 티켓 본문 N·
  PM 검토 중점·멤버별 라운드 파일 경로와 다음 finding ID 가 실값으로 실린다.
- **산출 자리**는 run-dir 하나 안의 티켓별 `NN-code-reviewer.md` N개다. finding 은 그 티켓 파일에
  쓰고, 티켓 경계에 걸친 결함은 그 파일을 touches 로 소유한 티켓 파일에 쓴다. 스키마·다음 finding
  ID 실값은 엔진이 만든 빈 양식이 단일 진실이다(낱말을 손으로 만들지 않는다).
- 판정은 돌려받은 라운드 파일에서 읽는다 — 완료·종결은 그 라운드의 미처분 must-fix 를 거부한다.
- 검토 중점 문단에는 이 묶음에서 특히 볼 기준을 적는다. `status.md`/`log/current.md` 갱신은 PM 담당
  이므로 그 누락은 developer must-fix 가 아니라는 점도 여기에 적는다.

### architect 위임 (묶음 1회)

설계도 묶음 단위다 — **세션 1 · 라운드 파일 N**. `ticket prepare --cluster --role architect` 가
멤버 전부에 `01-architect` 를 예약하고 run-dir 하나에 티켓별 자리를 깐다. 설계 단일 진실은 묶음
묶음 기록이 가리키는 설계 문서 하나이고, 티켓별 라운드 파일에는 그 티켓의 경계 실측·보정이 들어간다.

```
Agent 툴 호출:
  description: "C-<ticket-group> design"
  subagent_type: architect
  run_in_background: false
  prompt:
    "C-<ticket-group> 묶음의 설계를 수행하라.

     라운드 파일(절대경로): <prepare JSON의 copy> — 티켓마다 하나이고 이름은 `NN-architect.md` 다.
     경계 실측·불변식·표면 상한과 developer가 실행할 필수 테스트의 대상·명령·기대값·음성 사례를
     각 티켓 자리에 기록하라(첫 줄 헤더 유지). `spec.md`·`rounds/`는 읽기 전용이다.
     검증 방법이 `command:` 인 저장소는 시험 계약이 필수다(붙일 시험이 없으면 빈 `tests` 와
     `no_tests_reason`). 대상의 첫 토큰은 `/` 가 든 경로다(최상위 파일은 `./이름`).
     구현이 고치지 않고 다시 돌리기만 하는 기존 시험은 `existing: <경로>` 로 쓴다.
     기대값 안의 개수(`3 passed` 처럼 수 뒤에 낱말이 오는 것)는 0 인지 아닌지만 맞춘다."
```

architect도 위 `ticket prepare --cluster` 뒤 Agent를 호출하고 종료 뒤 `ticket collect --copy <run-dir>`
를 실행한다. architect는 1회이고 돌려받은 뒤 불변이다.

**본문 점검(draft·승격 전)** 도 같은 architect 호출을 쓴다 — 바꾸는 것은 프롬프트 본문 한 곳이다.
"묶음의 설계를 수행하라" 자리에 "각 티켓 초안 본문의 사실성을 점검하라. 새 설계가
아니라 **실측 대조**다" 를 넣고, 기록 항목을 지시한다: 본문이 인용한 `파일:줄`의 실재와 줄 범위 ·
touches 경로의 실재(소유 repo 좌표 기준) · 묶음 안팎 다른 열린 티켓과의 충돌·의존(cross-module) ·
최소 수단(기존 공용 함수 재사용·삭제 대안·새 설정 키/플래그·서브커맨드가 정말 필요한지) · 구현
가능하도록 인터페이스와 DoD 보정. 항목마다 실행한 명령과 관측값으로 판정하고 틀린 주장은 대체
문구까지 적게 한다. 라운드 파일 경로와 읽기 전용 입력(`spec.md`·`rounds/`) 지시는 위 블록 그대로다.

이 라운드는 claim 이전 draft 에서 돌고, PM 은 돌려받은 보정 문구를 본문에 반영(승인)한 뒤 승격한다.
`design: required|done` 티켓은 이 점검 라운드를 돌려받아 채우기 전 `promote` 가 rc=1 로 거부한다.
설계 면제 값은 없다 — 설계가 몇 줄이면 몇 줄로 쓰고 `design: done` 으로 올린다.

> **fix 라운드는 묶음 1회이고 PM 이 수락한 지적만 쓴다.** PM은 판정 블록을 손으로 적지 않는다 —
> `python3 .project_manager/tools/pm_delegate.py review disposition-template --cluster C-<ticket-group>` 이
> 멤버 전부의 미판정 finding ID 를 미리 채운 판정 빈 양식을 내므로, 그 빈 양식의 판정·사유 자리만 채워
> 각 티켓 명세의 PM 영역에 붙인 뒤
> `python3 .project_manager/tools/pm_delegate.py review accepted --cluster C-<ticket-group>`을 실행한다. 출력된
> 수락한 지적 목록을 발췌하지 말고 그대로 developer에게 전달한다(끝의 제약 블록 포함).
> rejected/decision-required·보고서 전문은 출력에 없고 따로 전달하지도 않는다.
> fix 는 묶음 브랜치를 체크아웃한 슬롯에서 **developer 1명**이 accepted 전부를 해소한다
> (`ticket prepare --cluster --role developer` 가 `04-developer` 를 예약한다).
> 검증 방법이 `command:` 면 fix developer가 그 명령을 직접 실행하고 정확한 명령·`rc=0`을 라운드에
> 기록한다(`none` 이면 기록하지 않는다). 돌려받기는 그 기록과 architect/reviewer targeted 계약만 검증하며 검증 명령을 다시 실행하지 않는다.
> cross fix 라운드는
> `pm_delegate --resume-from <T-NNNN>` 으로 **직전 dev 세션을 재사용**한다(cold 재투입은 티켓+코드
> 재섭취를 라운드마다 다시 낸다 — fresh 는 resume 미일치 때의 대체 동작·전사 과대 시에만). 실패 처리는
> [`pm_principles.md`](../../../.project_manager/wiki/pm_principles.md) §"티켓과 위임"을 참조한다.

대상 튜플(`additional_reviewer.harness`/`.model`/`.reasoning`)을 선언한 채택자는 reviewer 라운드와 같은 시점에 추가 리뷰어(additional reviewer) 교차검증을 돌린다. 선언이 없는 채택자에게 이 단계는 없다:
`python3 .project_manager/tools/additional_reviewer.py --ticket T-NNNN --adr ADR-NNNN`
ADR 본문 일치 필요 시 `--paths`에 **코드 경로+ADR을 함께 나열**한다. `--paths`는 `--ticket` touches를 대체한다. 상세: `pm_playbook.md` §"추가 리뷰어 교차검증".

## 이번 호출 인자

`$ARGUMENTS` — 사용자가 슬래시 명령 뒤에 준 값이다(하네스가 치환한다). 비어 있으면 인자 없이 부른 것이다. 이 카드가 인자를 받는 진입이면 그 값을 그대로 backbone 에 넘기고, 인자를 받지 않는 진입이면 값이 붙어 온 것을 사용자에게 알리고 인자 없이 다시 부르게 안내한다.
