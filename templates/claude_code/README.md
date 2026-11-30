# Claude Code 어댑터 타깃

Claude Project Framework 의 **Claude Code 어댑터** 타깃. 루트 엔진(`.project_manager/`)을 공유하고
어댑터층(`.claude/`·`CLAUDE.md`)만 이 타깃에서 다르다. (ADR-0005)

> 프레임워크 **전체 가이드**(네 기둥·도입 절차·placeholder 표·워크플로·이식성 등급·계보)는
> 하니스 무관 공통 문서 — **루트 [`README.md`](../../README.md)**. 이 문서는 *Claude Code 어댑터
> 고유분*만 담는다 (opencode 타깃 [`../opencode/README.md`](../opencode/README.md) 과 대칭).

## 어댑터층

claude_code LLM 세션이 `CLAUDE.md` 를 진입으로 PM 을 구동한다 — opencode 의 `AGENTS.md`+`.opencode/`
에 대응하는 Claude Code 등가물. 엔진은 루트와 공유하고 여기 어댑터만 타깃 고유다.

- **`CLAUDE.md`** (진입) — 세션 부트스트랩·작업 원칙·자주 쓰는 명령. Claude Code 가 자동 로드.
- **`.claude/agents/`** — researcher · architect · developer · code-reviewer 서브에이전트 정의.
- **`.claude/skills/`** — PM workflow slash command (`/pm-bootstrap` · `/pm-cluster-claim` · `/pm-dev-delegate` ·
  `/pm-cluster-finish` · `/pm-handoff`). 목록·역할 단일 진실 = `pm_role.md` §"skill 카탈로그".
- **`.claude/settings*.json`** — PM 세션 권한(allow/deny) + 훅 등록(ctx 가드·위임 채널 가드·compaction breadcrumb).

### 위임 기제 = `Agent` 툴 `subagent_type`

PM(메인 세션)이 `Agent` 툴을 `subagent_type=developer|architect|code-reviewer|researcher` 로
호출하면 `.claude/agents/*.md` 정의가 별도 자식 세션에서 구동된다. 설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면 `pm_delegate.py` cross 다. 표준 위임 프롬프트는
`/pm-dev-delegate` skill. (위임 *개념*·generate≠evaluate 는 루트 README 사용법·특징 절.)

## 채택 (pm_import — 정규 경로)

manager 루트의 `pm-import.sh`(`/.cmd`) 파사드로 한다 (`--harness`를 생략하면 이 PC 의 PATH 에
실행 파일이 있는 하네스의 어댑터만 채택하고, `--harness all` 은 등록 전부다):

```bash
<manager>/pm-import.sh --new <dest>             # 신규 프로젝트 + PATH 에 있는 하네스의 어댑터
<manager>/pm-import.sh --into <dest>            # 기존 프로젝트에 같은 어댑터 도입 (비파괴·충돌 백업)
<manager>/pm-import.sh --new <dest> --dry-run   # 같은 어댑터 적용 계획만 — 파일 미변경 (권장)
```

(Windows 는 `pm-import.cmd`. `--from` 은 manager 루트 auto-default.) 파사드 없이 푸는 수동
longhand·placeholder 표는 루트 [`docs/manual-import.md`](../../docs/manual-import.md)·[`docs/placeholders.md`](../../docs/placeholders.md).

### trust 확인 (미승인 시)

이 디렉토리를 아직 trust 승인하지 않았다면 출하 `.claude/settings.json`의
`permissions.allow`가 적용되지 않아 전역 설정에 의존한다. 콘솔의
`Ignoring N permissions.allow entries` 경고가 이 상태의 실측 신호다. 첫 대화형 `claude`
세션에서 trust 다이얼로그를 수락하면 적용된다. import는 이 보안 경계를 자동 승인하거나
`~/.claude.json`을 조작·검사하지 않는다.

## Context safety: native compaction + checkpoint

Claude Code의 native auto-compaction을 켠 채 사용한다. 메인 PM 세션의
`PreToolUse`/`UserPromptSubmit` 훅은 컨텍스트가 warn·강화·final 구간에 들어갈 때
`additionalContext`로 checkpoint 안내를 사이클당 한 번씩 주입한다. 모든 구간은 비차단이며 prompt,
도구 실행, compaction을 거부하지 않는다. 압축 기록은 압축 이벤트가 아니라 같은 훅이 맡는다(압축
이벤트 입력으로는 주 세션 압축과 서브에이전트 압축을 가를 수 없다). 압축 뒤 첫
`PreToolUse`/`UserPromptSubmit`이 주 대화 기록 끝부분에서 새 압축 경계 항목(경계의 `uuid`)을 보고,
경계마다 한 번 breadcrumb와 checkpoint 빈 양식을 남기고 엔진 `pm_log.py snapshot`의 최종 텍스트를 `additionalContext`로
주입한다. 기록 대상 task 는 이 세션이 `/pm-bootstrap --task <task>` 으로 연 task 다. 판정하지 못하면
엔진 사유 한 줄을 `systemMessage`로 보인다. 서브에이전트의 도구 호출(훅 입력 `agent_id`)은 어떤
상태도 바꾸지 않고 native compaction으로 독립 정리된다. 훅은 대화 기록을 끝에서부터 읽으므로(끝 약
4 MiB) 기록이 커져도 호출마다 쓰는 메모리와 시간이 늘지 않는다.

자동 빈 양식의 구간·서사 불릿은 PM이 채운다. `ctx_stop_hook`은 framework-owned(`@source`)라
`pm_update`가 갱신한다. instance-owned는 `settings.json`뿐이므로 기존 채택자는 자기 파일에 남은
압축 전·압축 후 이벤트 훅 항목을 지운다(CHANGELOG 안내).

## 엔진 동기화 (메인테이너 · 루트 → 이 타깃)

엔진 경로만 덮어쓴다 — 어댑터·CLAUDE.md·README 는 보존(manifest 밖). 전체 엔진 변경은 이 타깃만
손으로 골라 실행하지 말고, 루트에서 `--all-targets`로 `templates/` 아래의 **존재하는 모든 타깃**에
전파한다. 아래 `--target claude_code`는 이 타깃만 의도적으로 재동기화할 때 쓴다.

```bash
# 루트에서 전체 전파, 또는 이 타깃만 의도적으로 갱신 (--target)
python3 .project_manager/tools/pm_update.py --from . --all-targets --dry-run
python3 .project_manager/tools/pm_update.py --from . --target claude_code --dry-run

# 타깃 내부에서 (self-location)
cd templates/claude_code && python3 .project_manager/tools/pm_update.py --from ../../ --dry-run
```

## 참고

- `CLAUDE.md` — 채택자 세션 진입(부트스트랩·작업 원칙·명령) 단일 진실 (= opencode 의 `AGENTS.md`).
- 루트 [`README.md`](../../README.md) — 프레임워크 전체 가이드(네 기둥·도입·워크플로·이식성·계보).
- ADR-0005 — 모노레포 multi-target 구조.
