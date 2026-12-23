# ADOPT.md — 이 프레임워크를 채택하기 (fresh 세션 온보딩 가이드)

> 당신(target-harness LLM 세션·claude·opencode·codex 또는 agy)이 **이 프레임워크(project_manager)를 다른 프로젝트에
> 채택**하도록 안내한다. 사용자는 보통 **이 저장소의 주소 하나만** 준다 — 나머지는 이
> 가이드와 `pm import --help` 를 읽고 당신이 자율 수행한다.

## 설치

1. **이 PC 에 `pm` 설치** (PC 마다 한 번. `pm --version` 이 판을 내면 건너뛴다). 이 저장소를 clone 할 필요는 없다.

   ```bash
   # Linux (x86_64)
   curl -fLo /tmp/pm https://github.com/sumin-ahn/project_manager/releases/latest/download/pm-x86_64-unknown-linux-musl
   chmod +x /tmp/pm
   /tmp/pm import
   ```

   ```powershell
   # Windows (PowerShell)
   curl.exe -fLo "$env:TEMP\pm.exe" https://github.com/sumin-ahn/project_manager/releases/latest/download/pm-x86_64-pc-windows-msvc.exe
   & "$env:TEMP\pm.exe" import
   ```

   받은 파일은 지워도 된다. 출력에 PATH 안내 줄이 있으면 그대로 한 뒤 이어 간다. 이 세션에서 `pm` 이
   보이지 않으면(명령마다 새 셸을 여는 하네스, Windows 에서 이미 열려 있던 세션) 출력의 설치본 전체 경로로 부른다.

2. **프로젝트에 넣기** — 어느 폴더에서 실행해도 된다.

   ```
   pm import --new <대상경로> [--harness <하니스|콤마조합|all>]
   ```

## 자율 판단 3가지

1. **harness — 사용자가 지정하지 않았으면 `--harness` 를 주지 않는다.** 생략하면 이 PC 의 PATH 에
   실행 파일이 있는 하네스만 설치되고, 고른 하네스와 PATH 에 없어 뺀 하네스를 설치 출력이 한 줄로 알린다.
   사용자가 하네스를 지정했으면 그 값을 준다(`--harness claude` | `opencode` | `codex` | `agy`, 조합은 콤마
   `--harness claude,codex`, 등록 전부는 `all`). 지정한 하네스의 실행 파일이 PATH 에 없으면 설치는 파일을
   만들기 전에 멈추고 할 일을 한 줄로 알린다. 기존 채택본에 나중에 추가할 때는 `add-harness` 채널이다.
   (자명하므로 사용자에게 묻지 않는다.)
2. **`--new` vs `--into`** — 맥락으로 고른다:
   - **`--new <dest>`** : 코드 없는 **PM 홈**을 새로 만든다(빈 디렉토리 + `git init`). 표준 채택(ADR-0026).
     "프로젝트 PM 을 새로 시작" / "PM 홈 만들어" 류.
   - **`--into <dest>`** : **기존 프로젝트에 임베드**(비파괴·기존 파일 백업). "이 프로젝트에 프레임워크 얹어" 류.
3. **upstream = future 갱신 소스** (설치 뒤 `pm config upstream set <url|path>`):
   - **권장 기본 = 릴리즈 받는 곳(URL)** — 맞춘 판 기록(`.project_manager/engine.pin`)이 받는 곳을 적고 `pm update` 가 그 주소에서 실행 파일을 받는다. 로컬 clone 관리 불요.
   - **엔진 공동개발**(프레임워크 자체를 같이 고치는 경우)이면 개발 checkout **경로**를 명시(`upstream.path`). 갱신은 `pm update --from <checkout>`.
   - 값은 self-describing(`https://`·`ssh://`·`file://`→URL · 그 외→경로)·안전 검증을 통과해야 한다 —
     scheme allowlist(https/ssh/file *만*·평문 비인증 `git://`·`http://` 는 거부) · credential-in-URL 거부 ·
     leading-dash/transport-helper(`ext::`) 거부. 거부되면 엔진 에러가 사유를 명시한다.
   - 새 판이 있는지는 `pm update --check` 로 본다.

## import 후 다음 단계

채택자 트리에 PM 스킬/command 이 함께 도착한다. 설치 출력 끝의 ⚠️ 안내 줄은 사용자에게 그대로 전한다(예: Claude Code 는
이 PM 홈에서 대화형 `claude` 를 한 번 열어 신뢰 창을 수락해야 출하한 `.claude/settings.json` 의 허용 목록이 적용된다).
순서대로:

0. **scaffold 첫 커밋** — `--new` 직후 트리는 커밋 0 이고 도착 파일 전부가 untracked 다. 먼저 전체를 커밋해 둔다(`git add -A && git commit`). 핸드오프의 dirty-tree 통과 조건이 "커밋 0 + 커밋 안 한 변경"을 정당하게 차단하므로, 이 커밋 없이는 첫 `/pm-handoff` 가 `--ack-dirty` 없이 통과하지 않는다.
1. **작업 폴더 만들기** — `pm config worktree add <repo> --user-ack <repo>`. 코드 checkout 을 늘리는 일이라 사용자가 승인값을 직접 준다. `<repo>` 는 import 가 areas.md 에 등록한 이름(새 홈이면 그 폴더 이름)이고 import 출력도 같은 명령을 안내한다.
2. **`/pm-bootstrap --task <task>`** — 이 세션이 맡을 작업 흐름(task)을 열고 보드·git·회귀·log 마지막 entry 를 한 번에 측정한다. 처음 쓰는 이름이면 새로 만든다. 작업 폴더는 PM 이 `alloc` 으로 빌리고, 새 폴더는 브랜치 없이 만들어지므로 카드의 `task branch` 줄로 작업 브랜치를 만든다.
3. **`/pm-env`** — 환경 관리(repo·작업 폴더·upstream show/switch).
4. 이후 엔진 갱신이 필요할 때 **`/pm-update`** — upstream(위 값)에서 엔진 변경을 받아 반영(릴리즈→받는 곳에서 받기·경로→pull).
5. 관리자 앱(프로젝트 관리 창)이 필요할 때 **`/pm-manager`**(Codex 는 `$pm-manager`)로 이 PC 의 pm 과 같은 판의 앱을 띄운다. 판 확인·받기·띄우기는 `pm desktop` 한 줄이 한다.

설치된 하네스 목록은 `.project_manager/install.json`(git 추적)이 기록한다 — 하네스를 제거했거나
목록을 고치려면 그 파일의 `harnesses` 배열을 편집하고 `pm update` 를 실행한다(엔진 경고문에도 같은 경로가 병기된다).

## 참고

- `pm import --help` — 전체 플래그(`--weight`·`--fill`·`--name`·`--opencode-model` 등).
- 설계 근거: ADR-0026(빈 홈 표준)·ADR-0027(import 의미·두 git)·ADR-0032(upstream 하이브리드·운영 스킬화).
