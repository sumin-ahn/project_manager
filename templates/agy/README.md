# agy 어댑터 타깃

Claude Project Framework 의 **agy(Google Antigravity CLI) 어댑터** 타깃. 루트 엔진(`.project_manager/`)을 공유하고
어댑터층(`.agents/skills/`·`AGENTS.md`)만 이 타깃에서 다르다.

> 프레임워크 **전체 가이드**는 하네스 무관 공통 문서인 **루트 [`README.md`](../../README.md)** 다. 이 문서는 *agy 어댑터
> 고유분*만 담는다.

## 어댑터층

- **`AGENTS.md`** (진입): agy 가 자동으로 읽는다. agy 는 규칙 파일 하나를 24,000바이트에서 자르므로 그 안에 둔다.
  홈에 `GEMINI.md` 가 있으면 agy 가 그것도 함께 읽는다. 엔진은 그 파일을 만들거나 고치지 않는다.
- **`.agents/skills/`**: PM 스킬. `/<이름>` 으로 부른다. 원본은 저장소 뿌리의 `.claude/skills/` 다.

## 지원 판과 설치 자리

확인한 판은 Linux 1.5.32, Windows 1.6.2 다. 1.5.30 보다 낮은 판은 지원하지 않는다. `pm` 은 PATH 에서 `agy` 를 찾는다.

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

## 채택 (`pm import`)

이 PC 에 `pm` 이 없으면 루트 [`README.md`](../../README.md) §"도입과 엔진 관리" 의 설치 줄로 먼저 설치한다.

```bash
pm import --new <PATH> --harness agy       # 신규 프로젝트
pm import --into <PATH> --harness agy      # 기존 프로젝트 (비파괴·충돌 파일 백업)
pm config add-harness agy                  # 다른 하네스를 쓰는 홈에 더하기
```

## 다른 하네스와 함께 쓰기

`AGENTS.md` 와 `.agents/skills/` 는 다른 하네스도 읽는다. 함께 깔면 아래 하네스 판의 파일을 쓰고, 부르는 표기가 다르면 둘을 나란히
적는다. 이미 있는 `AGENTS.md` 는 그대로 두고 부르는 표기만 고친다.

| 함께 깐 하네스 | `AGENTS.md` | `.agents/skills/` |
|---|---|---|
| Codex | Codex 판 | Codex 판 |
| OpenCode | OpenCode 판 | agy 판 |
| Codex 와 OpenCode | Codex 판 | Codex 판 |

하네스 하나만 빼려면 `.project_manager/install.json` 의 `harnesses` 에서 그 이름을 지우고 `pm update` 를 실행한다. 그 하네스만 쓰던
엔진 파일은 지우고, 함께 쓰던 파일은 남은 하네스의 판으로 다시 만든다. 고친 파일과 하네스 설정, 역할
카드, 진입 문서는 남는다.

## 출하 파일의 원본 (메인테이너)

이 폴더에는 이 타깃 고유 파일만 둔다. `.project_manager/engine.manifest` 가 저장소 뿌리에서 읽는 행의 파일은 뿌리에서 고친다. 그
자리에 사본이 추적되면 빌드가 실패한다. 고친 뒤 저장소 뿌리에서 확인한다:

```bash
cargo test --workspace --locked
```

## 참고

- 루트 [`README.md`](../../README.md): 프레임워크 전체 가이드.
