# codex 어댑터 타깃

Claude Project Framework 의 **codex(OpenAI Codex CLI) 어댑터** 타깃. 루트 엔진(`.project_manager/`)을
공유하고 어댑터층(`.codex/`·`.agents/skills`·`AGENTS.md`)만 이 타깃에서 다르다. (ADR-0005·ADR-0006·ADR-0070)

> 프레임워크 **전체 가이드**(네 기둥·도입 절차·placeholder 표·워크플로·이식성 등급·계보)는
> 하니스 무관 공통 문서 — **루트 [`README.md`](../../README.md)**. 이 문서는 *codex 어댑터
> 고유분*만 담는다 (claude_code [`../claude_code/README.md`](../claude_code/README.md)·opencode
> [`../opencode/README.md`](../opencode/README.md) 타깃과 대칭).

## 어댑터층

codex CLI 세션(`codex` 대화형·`codex exec` 비대화)이 `AGENTS.md`(공통 코어)를 진입으로 PM 을
self-driven 으로 구동한다. claude_code 의 `CLAUDE.md`+`.claude/`·opencode 의 `AGENTS.md`+`.opencode/`
에 대응하는 codex 등가물 — 엔진은 루트와 공유하고 여기 어댑터만 타깃 고유다.

- **PM = 메인세션** (ADR-0070 D1) — codex 세션이 `AGENTS.md` 를 자동 로드해 그 세션이 곧 PM 이다.
  codex 는 headless 명명-agent 타깃(`codex exec --agent` 플래그 부재)이 없어, opencode 의
  `pm.md`(mode: primary) 에 해당하는 파일이 **없다**(load-bearing 부재).
- **`AGENTS.md`** (공통 코어·instance-owned) — PM 부트스트랩·엔진 호출(인코딩)·완료
  기록·결정 권한·안전 가드를 제공한다. 하네스 여럿이 같은 파일을 함께 쓴다.
- **codex 전용 정적 진입 doc 없음** (ADR-0070 D3 C-v2) — `AGENTS.override.md`·`.codex/AGENTS.md`
  같은 codex 전용 진입 문서를 두지 않는다.
  - **위임 역할** = `.codex/agents/{architect,code-reviewer,developer,developer-hard,researcher}.toml` (아래 §위임).
- **`.codex/config.toml`·`.codex/hooks.json`** (instance-owned·채택자 소유) — ctx checkpoint 안내
  (문서화된 `model_auto_compact_token_limit` + 비차단 PreCompact 구조화 메시지). manifest 밖이라
  byte-copy 전파를 타지 않고, 대신 전용 채널(아래 §어댑터 config 도달 채널)로 도달한다
  (settings.json/opencode.jsonc 대칭).

## Context safety: direct TUI

`model_auto_compact_token_limit`은 auto-compaction을 유발하는 숫자 threshold일 뿐 off 스위치가 아니다.
`hooks.json`도 compaction을 차단하지 않는다. PreCompact 진입점은 `trigger` 값(`manual`·`auto`)과
무관하게 checkpoint 빈 양식을 자동 생성한 뒤 JSON `systemMessage` 안내를 내고 transaction을 통과시킨다.
Codex CLI 0.147.0 로컬 바이너리의 hook event enum에서 `PostCompact` 지원을 확인했고,
압축 뒤 글은 다음 도구 호출의 `additionalContext` 로 넣는다. 이 이벤트의 `systemMessage` 는 모델에
닿지 않으므로 여기서는 압축했다는 표시만 남긴다.
`PostCompact` 실제 실행은 메인테이너 실측(codex-cli 0.147.0)에서 확인했다 — 격리
`CODEX_HOME`에 `model_auto_compact_token_limit`을 낮춰 `codex exec` 1회에서 auto 압축을 유도하자
`PreCompact` 12회·`PostCompact` 12회가 실행됐고 payload의 `trigger`는 전부 `auto`였다
(캡처본: `crates/pm-core/tests/data/codex_0_147_0_live_hook_payloads.json`의 `compaction_events`).
도구 호출 앞의 `additionalContext` 는 `codex exec` 와 direct TUI 모두에서 같은 턴의 다음 요청에 들고
다음 턴에도 남는다(메인테이너 실측, codex-cli 0.166.0).
compaction 횟수를 세는 영속 상태는 두지 않는다. 각 진입점은 POSIX `command`와 native Windows
PowerShell-safe `commandWindows`에서 동일한 checkpoint 의미의 JSON 하나만 stdout으로 낸다. checkpoint
단계의 stdout/stderr는 엔진이 전량 폐기하며 PowerShell 5.x 호환을 위해 명령은 `;`로 분리한다. Windows payload는
PowerShell 5.1 리다이렉션의 cp949 기본값에서도 JSON이 깨지지 않도록 ASCII 안내문을 쓴다.

아래 두 실측은 이벤트별 `^auto$`/`^manual$` matcher 시절의 기록이다 — 현행 등록은 §훅 범용 진입점이 설명하는 진입점 하나다.

- direct TUI: 메인테이너 실측(2026-08-06, codex-cli 0.146.0)에서 `^manual$`은 TUI의
  `/compact` 전용임을 확인했다. `systemMessage`의 direct TUI 표시는 미검증이다. trusted project와
  `/hooks` 승인이 없으면 PreCompact 자체가 조용히 실행되지 않는다.
- headless exec: 같은 메인테이너 실측의 `--oss` 프로브(`reach-probe/`)에서 `^auto$` 비차단
  훅 marker 실행을 확인했고, `turn_aborted` 0건·`context_compacted` 기록과 후속 turn 정상 계속으로
  compaction 통과를 확인했다. 단, compaction 훅의 `systemMessage`는 `codex exec`의
  stdout JSONL·stderr·rollout·`CODEX_HOME` 전수 grep 어디에도 나타나지 않았고 모델 자기보고도 음성이었다. 따라서
  **exec 경로에서 `systemMessage` 안내는 모델에 닿지 않는다(관측만 가능)**.
  도달 여부는 **채널별로 다르다** — 진입점 훅(`PreToolUse`·`UserPromptSubmit`)의
  `hookSpecificOutput.additionalContext`는 **모델에 닿는다**. 격리 `CODEX_HOME` 라이브 실측
  (codex-cli 0.147.0)에서 세션 안 ctx 경고 문구가 rollout에 `role:"developer"` 입력 레코드로
  남고 모델이 그 문구를 verbatim 인용했다. 그래서 세션 안 안내는 `systemMessage`가 아니라
  이 채널을 쓴다. **단, 이 경고는 새 thread 첫 turn 은 보호하지 못한다** — 점유의 첫 기록은
  첫 모델 응답 뒤 `token_count` 라 첫 요청 시점엔 측정치가 없고, 훅 payload 스키마에도 대체
  신호가 없다(라이브 실측). 그 구간은 사용률을 만들어 내지 않고 침묵한다(0%로 오보하지 않음).
  `codex exec resume`·compaction 은 같은 rollout 을 이어 써서 이미 보호되므로, 무방비는 새
  thread 첫 요청 1회뿐이다. **이 실측 범위는 `codex exec`/`exec resume`/auto-compaction 뿐이다
  — direct TUI 는 미실측이다.** 코어 rollout writer 공유라 같은 양상일 것으로 예상하나
  확인된 사실이 아니다.

2026-07-22~23 장기 TUI rollout에서는 `context_compacted`가 네 번 기록됐고, 해당 event stream에
`hook_started`/`hook_completed` 및 기존 echo tripwire 출력은 없었다. 따라서 이전 echo-only tripwire는
false-green이었다. direct TUI rollout의 token_count는 관측되지만 stable post-turn usage callback은 없다.

## 훅 진입점 (PreToolUse 비용 경계)

`hooks.json`이 선언하는 이벤트(`PreToolUse`·`UserPromptSubmit`·`PostToolUse`·`PreCompact`·
`PostCompact`)는 이벤트당 진입점을 **하나씩만** 연다. 실행 대상은 홈의 엔진 실행 파일
`pm --home <홈> hook codex <이벤트>`다. 홈은 세션 폴더에서 위로 올라가며 처음
만나는 `.project_manager/install.json` 이 있는 폴더이고, 슬롯의 `.git` 은 이 탐색을 멈추지 않는다.
`PreToolUse`의 native matcher는 `^(Bash|apply_patch)$`이고, 나머지 네 이벤트만 `.*`다.
따라서 대기·일반 도구는 PreToolUse 진입점 프로세스를 시작하지 않는다.
"이 payload에 어떤 가드를 돌릴지"의 판단은 엔진 코드 안의 registry가 쥔다. git 명령 검사,
압축 checkpoint·안내·snapshot이 전부 그 registry의 항목이다. 압축 이벤트의 옛 `^auto$`·`^manual$` matcher 판정은 값 그대로 진입점 뒤 분기로
옮겨 왔다(`^auto$`+`^manual$`는 `trigger` enum 전수라 `.*` 하나와 값이 같다).

열린 도구·이벤트 안의 **가드 기능 추가는 엔진 코드 변경뿐**이다. 채택자는 `.codex/hooks.json`을
다시 고치지 않고 `/hooks` 재승인도 다시 하지 않는다. 등록된 기능 목록은
`pm --home <홈> hook codex features`가 JSON으로 낸다.

진입점 집합 자체는 릴리즈 간 불변이다. 늘리려면 채택자 config 변경 + 재승인이 다시 필요하므로
1회 마이그레이션으로만 바꾼다. 진입점이 빠진 채택자는 `pm update`가 이벤트 이름을 지목해
알린다(advisory — 훅을 의도적으로 끈 채택자를 차단하지 않는다). `PreToolUse` 기능이 판정을 내지 못하면
그 도구 호출은 `[hook-dispatch/판정 실패]` 로 막힌다. `pm` 을 찾지 못하거나 비정상 종료한 경우도
`PreToolUse` 래퍼가 같은 문구로 그 호출을 막는다. 이때는 Codex 안의 Bash·apply_patch 가 모두
막히므로 Codex 밖 터미널에서 `pm --home <홈> hook codex features` 로 원인을 보고, `pm` 을 찾지 못하면
릴리즈에서 받은 pm 실행 파일로 `pm import` 를 한 번 실행해 이 PC 에 설치한다. 그 밖의 이벤트는 도구 호출을 판정하지 않으므로 기능 실패와
실행 파일 부재 모두 `adapter-fallback` 마커를 단 경고를 남기고 진행한다.

엔진은 PreToolUse 기능을 15초 훅 제한보다 짧은 12초 예산 안에서 돌린다. 막지 못하는 길은 둘이다. 훅이 15초를 넘거나
`sh` 를 띄우지 못하면 Codex 가 도구를 그대로 실행하고(0.166.0, 막는 설정 없음), 바뀐 `hooks.json`을 다시 신뢰하기
전에는 PreToolUse 진입점 자체가 돌지 않는다(§어댑터 config 도달 채널).

진입점 밖에 남은 이벤트는 없다. 열린 matcher 범위 안에서 두 번째 기능을 얹을 때는
`.codex/hooks.json`과 `/hooks` 재승인이 다시 필요하지 않다.

## 어댑터 config 도달 채널 (managed / report)

instance-owned 어댑터 config는 manifest 밖이라 byte-copy 전파를 타지 않는다. 대신 상류 fix가
도달하는 전용 채널이 분류별로 갈린다.

| 파일 | 분류 | 도달 방식 |
| --- | --- | --- |
| `.codex/hooks.json` | `managed` | 무편집이면 `pm update` 가 백업 후 자동 갱신 + `/hooks` 재승인 안내 |
| `.codex/config.toml` | `report` | 갱신 0 · drift 한 줄 보고 |
| `.claude/settings.json` | `report` | 동상 |
| `.opencode/opencode.jsonc` | `report` | 동상 |

`report` 세 파일에는 권한 allowlist·모델·threshold 같은 채택자 노브가 실재해 자동 갱신이 그
값을 지울 수 있다. 그래서 **이 세 파일의 이벤트 등록은 수동 1커맨드로 남는다** —
`pm config sync-adapter-config --accept <경로>`(백업 후 이 엔진 버전의 값으로 교체). 자동화
대상이 아니라는 것이 결정이며, 상류가 그 파일의 등록을 바꿔도 채택자가 이 커맨드를 칠 때까지
반영되지 않는다. 편집분(`edited`)은 어느 분류에서도 자동 갱신되지 않고 보존된다.

`managed` 갱신 뒤에는 trusted project에서 `/hooks` 승인을 다시 확인한다 — hook trust는 현재 hook
정의의 hash에 연결되므로 정의가 바뀌면 재승인 전까지 실행되지 않는다. 신뢰는 hook 항목마다 기록되므로
바뀐 항목만 멈추고 나머지 항목은 계속 돈다. 예를 들어 `PreToolUse` 항목만 바뀌면 재승인 전까지 git 명령
검사가 돌지 않는다. 대화형 `codex`는 시작할 때 "Hooks need review"(바뀐 hook 수와
`Review hooks`·`Trust all and continue`·`Continue without trusting` 선택지)를 보이고, `codex exec`(다른
하네스가 Codex 로 위임한 실행 포함)는 묻지 않고 바뀐 hook을 건너뛴다(codex-cli 0.166.0 실측).

## 채택 (`pm import`)

채택은 `pm import` 로 한다 — 어댑터 복사·placeholder 치환·board init·git init(`--new`)까지 한 번에 처리한다.
이 PC 에 `pm` 이 없으면 루트 [`README.md`](../../README.md) §"도입과 엔진 관리" 의 설치 줄로 먼저 설치한다.

```bash
# 신규 프로젝트 (디렉토리 생성 + git init)
pm import --new <PATH> --harness codex

# 기존 프로젝트에 도입 (비파괴·충돌 파일 백업)
pm import --into <PATH> --harness codex

# 적용 전 계획만 미리보기 (파일시스템 미변경) — 권장
pm import --new <PATH> --harness codex --dry-run
```

> `.codex/agents/*.toml` 의 `model`·`model_reasoning_effort` 는 렌더 토큰
> (`{{DELEGATE_MODEL_<ROLE>}}`·`{{DELEGATE_REASONING_<ROLE>}}`)이다. 설치한 홈에서 이 카드들은 git 이
> 추적하지 않는 파일이고, clone 마다 그 PC 의 local.conf `delegate.<role>.model`·`delegate.<role>.reasoning`
> 값으로 그린다(developer-hard 는 `delegate.developer.hard.model`·`delegate.developer.hard.reasoning`).
> 그리는 실행은 설치·`add-harness`·`pm update`·`pm config init`·`pm config apply`·부트스트랩이고, 새로 받은
> clone 은 `pm config init` 으로 그린다. 값이 없으면 그 줄이 주석(TODO)으로 바뀌어 사용자 config 기본 모델을
> 상속한다. 값은 `pm config apply --set <키>=<값>` 으로 정한다(카드를 손으로 고치면 다음 그리기가 되돌린다).
> opencode 의 `{{OPENCODE_PRO_MODEL}}` 조회 단계는 codex 에 없다. 기존 인스턴스에 codex 를 얹으려면
> `add-harness codex`(이미 있는 `AGENTS.md` 는 덮지 않고 그대로 둔다).

## trust 선행 (codex 고유·2단계·import 직후 1회)

codex 의 `.codex/config.toml`·`.codex/hooks.json`·`.codex/agents/*.toml` 은 **trusted project + hook
trust 승인** 후에만 로드·실행한다. hook trust는 **현재 hook 정의의 hash**에 연결되므로 새 hook이나
변경된 hook은 다시 검토할 때까지 skip된다. 재검토가 필요하면 대화형 Codex host가 시작 시 경고하고(`codex exec`는
경고 없이 건너뛴다) `/hooks`에서 source·상태를 확인해 review/trust하거나 개별 hook을 disable할 수 있다. hook command 자신은 미승인일 때
아예 실행되지 않으므로 자기 미승인을 감지하거나 차단할 수 없지만, host 측 감지 수단(startup warning·
`/hooks`)은 존재한다. 승인 전에는 위임 spawn 가드와 PreCompact ctx checkpoint가 설치돼 있어도 무력하다.
([공식 review/trust 계약](https://developers.openai.com/codex/hooks#review-and-trust-hooks))
import/add-harness 직후 1회 수동으로 밟는다:

1. 이 디렉토리에서 대화형 `codex` 를 한 번 열어 **프로젝트 trust 를 수락**한다
   (`.codex/agents/*.toml`·`config.toml` 은 trusted project 한정 로드).
2. codex 안에서 `/hooks` 로 현재 hook 정의와 상태를 확인하고 **hook trust 를 승인**한다
   (위임 spawn 가드·PreCompact ctx checkpoint 실행 전제).
3. 검증 — 위임 스폰 대상 목록에 `architect`/`code-reviewer`/`developer`/`developer-hard`/`researcher` 가 보이면 로드 성공.

격리 `CODEX_HOME`에서 hook 실행만 재현할 때는 `--dangerously-bypass-hook-trust`로 훅 신뢰 승인을 건너뛸 수
있다. 이는 개인 설정을 건드리지 않는 실측용 절차이며, 실제 채택 환경의 `/hooks` 승인을 대신하지 않는다.

> ⚠️ 대화형 승인 없이 한 실행에만 프로젝트 신뢰를 주려면 인라인 표 꼴
> `-c 'projects={"<절대경로>"={trust_level="trusted"}}'` 를 쓴다(codex-cli 0.166.0 실측, 역할 카드를 읽음).
> 따옴표 키 꼴 `-c 'projects."<경로>".trust_level="trusted"'` 은 효과가 없다. 훅 신뢰(`/hooks`)는 대신하지 않는다.

## PM 시작

trust 2단계를 마쳤으면 프로젝트 루트에서 codex 를 연다 — 그 세션이 곧 PM 이다. 하위 폴더에서 연 세션도
훅(도구 호출 판정·ctx 경고·압축 checkpoint 등)은 설치 기록이 있는 가장 가까운 위 폴더의
`pm` 으로 돈다(§훅 진입점).

```bash
codex          # 대화형 — AGENTS.md(공통 코어)를 자동 로드해 그 세션이 PM 으로 부트스트랩
```

- **AGENTS.md 자동 로드** — codex 가 git root→cwd 의 `AGENTS.md` 를 진입으로 병합 로드한다(공통
  코어·`CLAUDE.md` 는 codex 미로드·아래 §주의). 세션은 이 문서대로 board·wiki 를 파악해 PM 을 운영한다.

## 위임 (transport 규칙 · in-session spawn)

설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면 `pm delegate` cross 다. codex 의 native
위임은 **multi_agent in-session spawn** 이다 — PM(메인세션)이 세션 *안에서* 명명 custom agent
(`architect`·`developer`·`developer-hard`·`code-reviewer`·`researcher`)를 스폰한다(부모 sandbox 상속·`codex exec --agent` 플래그 부재).

- 역할 카드 = `.codex/agents/{architect,code-reviewer,developer,developer-hard,researcher}.toml`. 각 TOML 은
  필수 필드 `name`/`description`/`developer_instructions`(≈system prompt), `sandbox_mode`,
  `model`·`model_reasoning_effort` 를 담는다. `sandbox_mode` 는 다섯 역할 모두 `workspace-write` 다
  (developer·developer-hard·architect 는 작업 쓰기, code-reviewer·researcher 는 지정된 라운드 파일만 쓰고
  코드·board·git 수정은 역할 규약과 감사로 금지한다). `model`·`model_reasoning_effort` 는 local.conf 값으로
  채워지는 렌더 토큰이다(값이 없으면 사용자 config 기본 상속).
- 위임 *개념*·generate≠evaluate 는 루트 README.

## 스킬

스킬은 입구 `pm` 과 `pm-qa` 둘이고 `$pm`, `$pm-qa` 로 부른다. `$pm bootstrap --task <task>` 처럼 뒤에 적은 글을
`pm` 명령으로 실행한다. 원본은 저장소 뿌리의 `.claude/skills/` 다.

## 주의 (codex 고유)

- **`CLAUDE.md` 미로드** — codex 는 `AGENTS.md` 를 진입으로 읽고 `CLAUDE.md` 는 기본 로드하지 않는다.
  PM 방법론·프로젝트 정체성은 `AGENTS.md`, `pm` 의 출력, TOML 로 전달된다.
- **`-c` 로 한 실행에만 신뢰 주기** — 대화형 승인 없이 한 실행에만 프로젝트 신뢰를 주려면 인라인 표 꼴
  `-c 'projects={"<절대경로>"={trust_level="trusted"}}'` 를 쓴다(codex-cli 0.166.0 실측, 역할 카드를 읽음).
  따옴표 키 꼴 `-c 'projects."<경로>".trust_level="trusted"'` 은 효과가 없다. 훅 신뢰(`/hooks`)는 대신하지 않는다.

## 출하 파일의 원본 (메인테이너)

이 폴더에는 이 타깃 고유 파일만 둔다. `.project_manager/engine.manifest` 가 저장소 뿌리에서 읽는 행(원본이 `templates/`
밖인 행)의 파일은 여기 두지 않고 뿌리에서 고친다. 빌드가 뿌리 원본으로 이 타깃의 출하 파일을 만들며, `@render` 행은
이 타깃의 모델 값으로 그린다. 그 자리에 사본이 추적되면 빌드가 실패한다. 고친 뒤 저장소 뿌리에서 확인한다:

```bash
cargo test --workspace --locked
```

## 참고

- `AGENTS.md` — PM 부트스트랩·엔진 호출(인코딩)·완료 기록·결정·안전 가드 공통 코어
  (= claude_code 의 `CLAUDE.md`·opencode 의 `AGENTS.md`·byte-identical).
- `.codex/agents/*.toml` — codex 위임 네 역할 custom agent (in-session spawn·`developer_instructions`).
- ADR-0070 — codex 어댑터 타깃 + 어댑터 구성 단일 진실 · ADR-0069 — 진입 doc 공통 코어 + 하네스별
  전달 채널 · ADR-0054 — @source 전파 채널.
- 루트 [`README.md`](../../README.md) — 프레임워크 전체 가이드(네 기둥·도입·워크플로·이식성·계보).
