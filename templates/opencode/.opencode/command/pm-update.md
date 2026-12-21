---
name: pm-update
description: "엔진 갱신 PM front door — 이 PC 의 pm 올리기(pm update) + upstream freshness(경로 upstream 은 pull/경고 · URL 은 맞춘 판 기록의 받는 곳) + 프로젝트 파일 맞추기 확인 + manifest reconcile(harness-correct·PM-주도·사용자 개입 0). 채택자가 upstream 프레임워크 변경을 받아 반영할 때. Triggers: '엔진 갱신', 'pm-update', '프레임워크 업데이트', 'upstream 동기'."
audience: pm-internal
---

# /pm-update — 엔진 갱신 (PM front door)

upstream 엔진 변경을 `pm update` 로 받아 반영한다. `pm` 은 이 PC 에 하나만 설치된다(Linux `~/.local/bin/pm`, Windows `%LOCALAPPDATA%\project_manager\bin\pm.exe`). `pm update` 는 그 설치본을 받는 곳의 새 판으로 바꾸고, 프로젝트 안에서 실행하면 이 프로젝트 파일도 새 판으로 맞춘다. 다른 프로젝트는 그 프로젝트에서 `pm` 을 처음 실행할 때 자동으로 맞춘다. 이 스킬은 개발 checkout 경로 upstream 의 pull 판단과 받아 반영하는 절차를 이끈다.

환경별 명령 문법은 부트스트랩의 "현재 환경" 표시에 맞춰 [Windows 안내](../references/environment-windows.md) 또는 [Linux/macOS 안내](../references/environment-posix.md)를 참조한다.

상황별 운영 상세는 [references/operational-details.md](../../.claude/skills/pm-update/references/operational-details.md)를 해당 상황에서 읽는다.

## 범위

- **pm-update** = 이 PC 의 pm + 이 프로젝트의 엔진 파일·기본 하네스 어댑터 갱신(upstream→채택자).
- upstream 값 전환은 [[pm-env]], 세션 시작 상태점검은 [[pm-bootstrap]].
- **두 하네스 구성의 추가 하네스**(`add-harness`로 얹은 `.opencode/*` 등)도 engine.manifest 추가 하네스 절째로 pm-update가 전파한다 — 한 줄의 `@render` 유무가 **전파 방식**을 정한다(채널은 하나다).
  - **어댑터 렌더물**(`@render @target-owned`, 예 `.opencode/agents`·`.claude/agents`): pm-update가 채택자 `local.conf` 값으로 **다시 렌더**한다. 카드의 `model`을 손으로 고쳐도 다음 pm-update가 conf 값으로 되돌린다 — 값을 바꾸는 자리는 `local.conf`의 `delegate.<role>[.<tier>].{model,reasoning}`다. 추가 하네스 구획은 pm-update가 갱신마다 그 하네스의 상류 manifest에서 다시 만들므로, 상류가 어댑터 파일을 더하거나 지워도 `add-harness`를 다시 실행하지 않는다.
  - **어댑터 엔진 파일**(`@source=templates/<harness>/… @target-owned`, 예 `.opencode/lib`): pm-update가 byte-copy로 갱신한다. 엔진 실행 파일과 짝인 파일들이라 이 채널이 없으면 엔진↔어댑터 skew가 쌓인다.
- 구획에 손으로 넣은 행은 갱신 때 관리에서 빠지고 파일은 그대로 남는다. 갱신 출력이 그 목록을 알린다.

사용 시점: upstream 변경/주기적 freshness 점검, 또는 `pm config status` 의 `## 맞춘 판:` 줄이 이 PC 의 pm 보다 새 판이라고 알릴 때.

## 실행 절차

### 1. upstream 값 확인

```bash
pm config upstream show
```

URL(`https://`·`file://`) 또는 로컬 경로 모양으로 분기한다.

### 2. upstream freshness

- **URL**: 맞춘 판 기록의 받는 곳이다. 스킬이 할 일이 없다. 새 판이 있는지는 `pm update --check` 로 보고, `pm update` 가 그 주소에서 실행 파일을 받아 이 PC 의 pm 을 바꾼다. 받기가 실패하면 엔진이 rc≠0으로 멈춘다 — 네트워크·URL을 확인하고 다시 실행한다.

- **로컬 경로**:

  ```bash
  git -C <path> pull          # 또는 "뒤처짐" 경고만 (공동개발 worktree 면 pull 생략 가능)
  ```

  pull 뒤 그 checkout 에서 `cargo build --release --locked -p pm-cli` 로 빌드한다. `pm update` 는 checkout 의 `target/release/pm`(Windows `pm.exe`) 을 받으며, 그 파일의 커밋이 checkout HEAD 와 다르면 멈춘다.

### 3. 엔진 갱신

```bash
pm update                      # local.conf upstream.path= 자동(URL·경로 모두)
```

이 PC 의 pm 을 바꾼 뒤 이 프로젝트 파일을 맞춘다(manifest 경로만 byte-overwrite 하며 `@render` path 는 operational 토큰을 재치환한다). 다른 checkout 에서 받을 때만 `--from <checkout>` 을 명시한다. 하네스 설정이 바뀌었다는 줄이 나오면 하네스 세션을 다시 연다.

동기 뒤 managed config 완료 통과 조건을 확인한다. red면 안내된 `--accept <경로>` 또는 pm-update
재실행으로 일치시킨 뒤 다시 검사하며, rc=0 전에는 받아 반영 완료로 기록하지 않는다.

```bash
pm config sync-adapter-config --check
```

### 4. 커밋

맞추기는 커밋하지 않는다. `git status` 로 바뀐 파일을 보고 PM 이 커밋한다.

## 프로젝트가 이 PC 의 pm 보다 새 판일 때

다른 PC 에서 더 새 pm 으로 맞춘 프로젝트를 받으면 명령은 `[중단] 이 프로젝트는 pm … 으로 맞춰져 있다` 로 멈추고 훅은 경고만 낸다. `pm update` 로 이 PC 의 pm 을 올린 뒤 다시 실행한다.

## 이번 호출 인자

`$ARGUMENTS` — 사용자가 슬래시 명령 뒤에 준 값이다(하네스가 치환한다). 비어 있으면 인자 없이 부른 것이다. 이 카드가 인자를 받는 진입이면 그 값을 그대로 backbone 에 넘기고, 인자를 받지 않는 진입이면 값이 붙어 온 것을 사용자에게 알리고 인자 없이 다시 부르게 안내한다.
