---
name: pm-regression
description: "비차단 백그라운드 회귀 — 작업공간의 검증 명령을 run_in_background 로 pre-warm + 완료 알림, red 면 ticket 플래그. self-test 방식 보호 브랜치 push 훅과 코드가 PM 홈 git 에 있는 설치의 PM 홈 push 훅이 같은 기록으로 green 을 확인한다(코드가 슬롯에만 있는 PM 홈 push 는 lint 통과 조건만). Triggers: '회귀 돌려', '백그라운드 테스트', 'regression', 'pm-regression'."
audience: pm-internal
---

# /pm-regression — 비차단 백그라운드 회귀

환경별 명령 문법은 부트스트랩의 "현재 환경" 표시에 맞춰 [Windows 안내](../references/environment-windows.md) 또는 [Linux/macOS 안내](../references/environment-posix.md)를 참조한다.

- 회귀는 대상 트리의 검증 방법(`pm-config verify`)대로 돈다. `command: <명령>` 이면 그 명령을 실행해 rc 0 만 green 으로 기록하고, `none` 이면 실행·기록 없이 rc 0("검증 없음"), 정하지 않았으면 실행 없이 rc 1 과 정하는 명령을 낸다. 다른 명령으로 대신 돌지 않는다.
- self-test 방식 보호 브랜치 push 는 훅이 PM 홈 엔진의 `regression check --cwd <슬롯>`, 실패면 `regression run --cwd <슬롯>` 으로 판정한다(release 방식은 `live-test check`). PM 홈 push 는 코드가 PM 홈 git 에 있는 설치만 같은 판정을 거치고, 코드가 슬롯에만 있는 PM 홈은 "검증 대상 아님" 으로 lint 통과 조건만 본다.
- 회귀는 이 skill로 백그라운드 pre-warm한다. 범위를 좁힌 실행 옵션은 없고, dev 루프는 라운드 안에서 대상 시험을 직접 돌린다.

상황별 운영 상세는 [references/operational-details.md](../../.claude/skills/pm-regression/references/operational-details.md)를 해당 상황에서 읽는다.

## 백그라운드 full 회귀

작업 한 단락 종료 또는 push 전에 기존 하네스의 백그라운드 기능으로 core를 실행한다. 검증 트리의 코드와 HEAD를 고정하고 다른 작업 트리의 독립 개발은 계속한다. `regression run` 은 부를 때마다 검증 명령을 실행한다. 같은 HEAD·명령의 green 기록을 다시 쓰려면 먼저 `board.py regression check --task` 를 부르고 rc 0 이면 run 을 부르지 않는다(pm-qa 1단계와 같다). 해당 후보의 완료·통합 시 결과를 확인하며 pending이면 결과만 기다린다.

```bash
# Bash run_in_background: true 로 호출. 완료되면 하니스가 세션을 재호출(알림).
python3 .project_manager/tools/board.py regression run --task <task>
```

- PM 홈 엔진으로 `--task <task>` 를 붙여 부른다. 슬롯 안 엔진 사본으로 `--task` 없이 부르면 그 슬롯을 PM 홈으로 보고 실행 없이 "검증 대상 아님" rc 0 으로 끝난다(아무것도 검증하지 않았다). 슬롯 안 엔진 사본에 `--task` 를 붙이면 그 슬롯에 대여 기록이 없어 `[중단] ... 슬롯 대여 기록을 읽을 수 없다` rc 1 이다. PM 홈에서 `--task`·`--cwd` 없이 부르면 대여 중인 작업 슬롯이 둘 이상일 때만 슬롯마다 돌고, 하나 이하면 PM 홈이 대상이라 코드가 슬롯에만 있는 설치에서는 "검증 대상 아님" rc 0 이다.

- green → 해당 후보의 완료·통합과 일반 push의 core 증거로 사용한다. 선언 플랫폼 전체는 릴리즈 live-test record에서 같은 커밋으로 검증한다.
- red → 해당 후보의 완료·통합과 core 보호 push를 차단하고 원인을 수정한다. 다른 트리의 독립 개발은 계속한다(코드가 슬롯에만 있는 PM 홈의 push 는 검증 대상 아님).
- 개발 run/check는 현재 플랫폼에서 대상 트리의 검증 명령만 실행·판정하고 qa.platforms의 wrapper는 호출하지 않는다. Windows 전체 검증은 모든 구현·통합 후 릴리즈 직전에 실행한다. 새 scheduler나 작업 큐를 추가하지 않는다.
- 결과는 per-clone `.project_manager/.local/regression.json`에 HEAD 키로 기록된다.

## 이번 호출 인자

`$ARGUMENTS` — 사용자가 슬래시 명령 뒤에 준 값이다(하네스가 치환한다). 비어 있으면 인자 없이 부른 것이다. 이 카드가 인자를 받는 진입이면 그 값을 그대로 backbone 에 넘기고, 인자를 받지 않는 진입이면 값이 붙어 온 것을 사용자에게 알리고 인자 없이 다시 부르게 안내한다.
