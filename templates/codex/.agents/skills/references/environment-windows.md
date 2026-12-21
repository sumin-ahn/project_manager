# Windows 환경 명령 문법

부트스트랩이 `현재 환경: windows`를 표시할 때 이 문서를 따른다. 이 판정은 실제 셸 감지가 아니라
Windows에서 안전한 표기 정책이다. 따라서 PowerShell, cmd, Git Bash 중 하나를 추론하지 않는다.

## PowerShell 5.x

문서의 명령은 모두 `pm <명령>` 한 꼴로 적고 Windows 의 어느 셸에서도 같은 꼴로 쓴다.

> **Windows 노트:** **PowerShell 5.x 는 `&&` 체이닝 미지원**(ParseError·실측) — `cd X && cmd` 대신 도구의 workdir
> 파라미터나 명령 분리로 실행한다. 명령은 `&&`로 연결하지 않고 줄별로 분리한다.

## `pm-config` Windows 진입 원문

> **Windows 진입**: `./pm-config.sh` 는 bash 용 — PowerShell/cmd 에선 **`.\pm-config.cmd`**(동일 인자·
> pm import 가 루트로 복사). PowerShell 5.x 는 `&&` 체이닝 미지원(ParseError) — `cd X && …` 대신
> **도구의 workdir 파라미터**나 명령 분리로 실행한다.

## `$pm-update` Windows 진입 원문

> **Windows 진입**: `./pm-update.sh` 는 bash 용 — PowerShell/cmd 에선 **`.\pm-update.cmd`**(동일 인자·아래 `./pm-config.sh` 참조도 같은 방식으로 **`.\pm-config.cmd`**).
> PowerShell 5.x 는 `&&` 체이닝 미지원(ParseError) — `cd X && …` 대신 **도구의 workdir 파라미터**나 명령 분리로 실행한다.

## 릴리즈의 두 facade 합성 원문

> **Windows 노트:** `./pm-update.sh`·`./pm-config.sh` 파사드는 bash 용 — PowerShell/cmd 에선 각각
> **`.\pm-update.cmd`**·**`.\pm-config.cmd`**(동일 인자).
> **PowerShell 5.x 는 `&&` 체이닝 미지원**(ParseError·실측) — `cd X && cmd` 대신 도구의 workdir
> 파라미터나 명령 분리로 실행한다.

## 인코딩

엔진은 실행 파일 하나이고 출력을 UTF-8 로 쓰므로 환경 변수 없이 호출한다. bash 문법을 Windows 전 환경에 강제하지 않는다.

## 출하 경로

이 canonical 문서와 `environment-posix.md`는 Claude/OpenCode 모델 채널의
`.claude/skills/references/`, Codex 모델 채널의 `.agents/skills/references/`, OpenCode 사람 채널의
`.opencode/references/`에 기계 생성한다. 특히 평면 `.opencode/command/<skill>.md`의
`../references/environment-*.md`는 `.opencode/references/environment-*.md`로 해소된다.
