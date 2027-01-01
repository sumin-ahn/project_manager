# agy 어댑터 타깃

Claude Project Framework 의 **agy(Google Antigravity CLI) 어댑터** 타깃. 루트 엔진(`.project_manager/`)을 공유하고
어댑터층(`.agents/skills/`·`.agents/hooks.json`·`AGENTS.md`)만 이 타깃에서 다르다.

> 프레임워크 **전체 가이드**는 하네스 무관 공통 문서인 **루트 [`README.md`](../../README.md)** 다. 이 문서는 *agy 어댑터
> 고유분*만 담는다.

## 어댑터층

- **`AGENTS.md`** (진입): agy 가 자동으로 읽는다. agy 는 규칙 파일 하나를 24,000바이트에서 자르므로 그 안에 둔다.
  홈에 `GEMINI.md` 가 있으면 agy 가 그것도 함께 읽는다. 엔진은 그 파일을 만들거나 고치지 않는다.
- **`.agents/skills/`**: 입구 `/pm` 과 `/pm-qa` 둘. 원본은 저장소 뿌리의 `.claude/skills/` 다.

- **`.agents/hooks.json`**: `pm hook agy` 를 부르는 훅. 도구 호출을 막고, 모델을 부르기 전에 알릴 글을 넣고, 턴이
  끝난 때를 적는다. 고치지 않은 파일은 `pm update` 가 새 판으로 바꾼다.

## 지원 판과 설치 자리

확인한 판은 Linux 1.6.7, Windows 1.6.4 다. 1.5.30 보다 낮은 판은 지원하지 않는다. `pm` 은 PATH 에서 `agy` 를 찾는다.

| OS | 실행 파일 |
|---|---|
| Linux | `~/.local/bin/agy` |
| Windows | `%LOCALAPPDATA%\agy\bin\agy.exe` |

## 이 PC 에서 처음 여는 차례

1. `agy` 를 한 번 연다. 색 고르기, 약관, 자료 사용 동의 화면이 차례로 나온다. 약관과 자료 사용은 직접 정한다. 세션이 대신
   고르지 않으며, 엔진은 agy 설정 파일을 읽지도 쓰지도 않는다.
2. 프로젝트 폴더에서 `agy` 를 연다. 폴더를 신뢰하는지 물으면 신뢰를 고른다.

## 권한

agy 는 권한을 사용자 설정에서만 읽어 저장소에 실어 보낼 수 없다. 명령 실행과 파일 쓰기를 허용할지는 agy 가 물을 때 정한다.

Windows 의 Auto 모드는 `pm` 을 샌드박스 안에서 `Access is denied.` 로 한 번 실패시킨 뒤 밖에서 돌릴지 묻는다. 묻지 않게 하려면 agy 설정
파일(`~/.gemini/antigravity-cli/settings.json`)의 `permissions.allow` 에 다음 규칙을 직접 넣는다. `pm` 은 그 파일을 읽지도 쓰지도 않는다.

```json
"permissions": {"allow": ["command(regex:pm( [^;&|<>`$()\\r\\n]*)?)"]}
```

- 이미 `permissions` 가 있으면 그 안의 `allow` 에 규칙 하나만 더한다. `command(pm)` 은 명령 줄 전체가 `pm` 일 때만 맞아 소용이 없다.
- 줄이 둘 이상이거나 `;`, `&`, `|`, `<`, `>`, 백틱, `$`, 괄호가 든 명령은 맞지 않아 전처럼 묻는다. 다른 명령을 이어 붙이지 못하게 하려는 것이다.
- `pm config verify` 에 적은 검증 명령처럼 `pm` 이 돌리는 명령도 함께 허용하는 것이다.

## 터미널에서 연 세션

- 등록 한 번(`pm session join <이름>`, PM 은 `pm bootstrap --task <task>`)으로 그 뒤의 메시지가 창에 계속 들어온다. 등록이 창마다 작은
  프로세스 하나를 뒤에 띄우고, 그것이 `agy agentapi send-message` 로 넣는다. 따로 칠 명령은 없다.
- 쉬는 창은 새 턴을 시작하고, 일하는 창은 도는 도구 명령이 끝난 뒤에 읽는다.
- 메시지는 창이 아니라 등록한 대화가 받는다. `/new` 나 `/resume` 으로 다른 대화로 옮기면 앞 대화가 화면에 보이지 않는 채 받아서 일한다.
  옮긴 대화로 받으려면 거기서 `pm session end <이름> --task <task>` 뒤에 다시 등록한다. PM 은 `pm bootstrap --task <task> --force` 다.
- 창을 닫으면 그 프로세스도 끝난다. 같은 대화를 다시 열었으면 `pm session` 을 한 번 부른다. 그동안 온 메시지는 남아 있다가 들어온다.
- 창에 접속하는 열쇠는 agy 가 도구 명령에 주는 환경 변수로만 받아, 그 프로세스의 환경에만 둔다. 파일이나 기록에 적지 않는다.

## `pm` 이 띄우는 세션

`pm session assign` 이 agy 로 띄우는 세션은 메시지마다 창 없는 `agy` 하나를 돌린다. 설정은 `.project_manager/.local/agy-settings.json`
으로만 주고, 턴을 띄울 때마다 `pm` 이 맞춰 쓴다. 이 설정은 묻지 않고 도구를 실행하게 하며, 막는 일은 `pm` 의 훅과 그 안의 지우기 규칙이
한다. 사용자의 agy 설정은 바꾸지 않는다. 찬 정도는 답에 든 사용량으로 알므로 상태줄이 필요 없다.

## 상태줄

agy 는 대화가 찬 정도를 상태줄 명령에만 알려 준다. agy 설정 파일(`~/.gemini/antigravity-cli/settings.json`)의 맨 위 객체에 다음 줄을 직접
넣는다.

```json
"statusLine": {"type": "command", "command": "pm hook agy statusline"}
```

- 아래쪽에 `ctx 44%` 처럼 보인다. 100 은 agy 가 대화를 자동으로 압축하는 자리다.
- 이 줄이 있어야 압축이 가까울 때의 안내와 압축 뒤의 맡은 일이 저절로 들어온다. `/compact` 로 압축했으면 맡은 일은 다음 답 뒤에
  들어온다.
- agy 의 기본 상태줄이나 전에 정한 명령을 대신한다. 기본 줄도 함께 보려면 `statusLine` 에 `"stack_with_default": true` 를 더한다.
  되돌리려면 `statusLine` 을 지운다.
- `pm` 은 agy 설정 파일을 읽지도 쓰지도 않는다. 상태줄 입력에 든 계정 정보는 적지 않는다.

## 차단 범위의 한계

`pm hook agy pre-tool` 은 다른 하네스와 같은 규칙으로 도구 호출을 막고, 셸로 파일을 지우는 명령도 막는다. 다음은 막지 못한다.

| 막지 못하는 경우 | 까닭 |
|---|---|
| PATH 에 `pm` 이 없음, `.agents/hooks.json` 을 지우거나 `enabled` 를 끔 | agy 는 실패한 훅을 없는 것으로 보고 도구를 실행한다 |
| 기계가 느려 15초 안에 답이 없음 | 같다. `pm` 은 12초에 스스로 거부하므로 프로세스가 제때 뜨지 못한 때만 남는다 |
| 폴더 신뢰를 거절한 세션, `/btw`, 슬롯 폴더에서 연 agy | 이 홈의 훅 파일을 읽지 않는다 |
| `send_command_input`, `run_workflow`, `schedule`, `manage_task`, `define_subagent`, `browser_subagent`, `notebook_edit`, MCP 도구 | 허용 줄을 지어낸 글만 막는다. 하는 일은 판정하지 않는다. 권한 자원이 없는 도구의 거부는 터미널 세션에서 사용자에게 한 번 묻는 창이 된다(agy 변경 기록) |
| 해석기에 넘긴 지우는 코드, 스크립트 파일, `cat … \| sh` 의 본문, 변수에 든 명령 이름, 함수 본문, `trap` 의 글, 값을 받는 감싸는 명령(`timeout 5s`, `sudo -u 이름`, `env -u 이름`)과 `setsid` 처럼 `pm` 이 모르는 감싸는 명령 뒤의 지우기, 옵션 없이 `powershell` 에 넘긴 글, 스위치를 붙여 쓴 cmd 명령(`del/q x`) | 셸 글로 읽지 않는다 |

터미널에서 연 세션의 지우기를 agy 의 규칙으로도 막으려면 agy 설정 파일의 `permissions.deny` 에 규칙을 직접 넣는다. Linux 는 넷, Windows
는 하나다. JSON 에 넣을 때는 `\` 를 `\\` 로 적는다.

```text
command(rm)
command(rmdir)
command(unlink)
command(shred)
```

```text
command(regex:(?i)\s*(.*[;&|{(]\s*|cmd(\.exe)?\s+/c\s+)?(rm|rmdir|unlink|shred|remove-item|ri|rd|del|erase)(\.exe)?(\s(?s:.*))?)
```

## 채택 (`pm import`)

이 PC 에 `pm` 이 없으면 루트 [`README.md`](../../README.md) §"도입과 엔진 관리" 의 설치 줄로 먼저 설치한다.

```bash
pm import --new <PATH> --harness agy       # 신규 프로젝트
pm import --into <PATH> --harness agy      # 기존 프로젝트 (비파괴·충돌 파일 백업)
pm config add-harness agy                  # 다른 하네스를 쓰는 홈에 더하기
```

## 다른 하네스와 함께 쓰기

`AGENTS.md` 와 `.agents/skills/` 는 다른 하네스도 읽는다. 함께 깔면 아래 하네스 판의 파일을 쓴다.
이미 있는 `AGENTS.md` 는 그대로 둔다.

| 함께 깐 하네스 | `AGENTS.md` | `.agents/skills/` |
|---|---|---|
| Codex | Codex 판 | Codex 판 |
| OpenCode | OpenCode 판 | agy 판 |
| Codex 와 OpenCode | Codex 판 | Codex 판 |

하네스 하나만 빼려면 `.project_manager/install.json` 의 `harnesses` 에서 그 이름을 지우고 `pm update` 를 실행한다. 그 하네스만 쓰던
엔진 파일은 지우고, 함께 쓰던 파일은 남은 하네스의 판으로 다시 만든다. 고친 파일과 하네스 설정,
진입 문서는 남는다.

## 출하 파일의 원본 (메인테이너)

이 폴더에는 이 타깃 고유 파일만 둔다. `.project_manager/engine.manifest` 가 저장소 뿌리에서 읽는 행의 파일은 뿌리에서 고친다. 그
자리에 사본이 추적되면 빌드가 실패한다. 고친 뒤 저장소 뿌리에서 확인한다:

```bash
cargo test --workspace --locked
```

## 참고

- 루트 [`README.md`](../../README.md): 프레임워크 전체 가이드.
