---
name: pm-handoff
description: "PM 세션 종료 인계. 한 줄로 인계 글을 log 에 남기고 이 세션이 고친 PM 홈 문서와 함께 올린 뒤 task 를 닫는다. backbone CLI pm handoff thin wrapper. Triggers: '핸드오프', '인계', 'PM 세션 종료', 'pm-handoff'."
audience: user-entrypoint
---

# /pm-handoff — PM 세션 종료 핸드오프 자동화

인계 글 하나를 주면 엔진이 log 항목의 나머지(끝난 티켓, 열린 티켓, 작업 폴더의 상태, 열린 할 일)를 적고 이 세션이 고친 PM 홈 문서와 함께 커밋하고 올린다. 끝낸 할 일은 먼저 `pm config task todo done <task> <ID>` 로 닫는다. 인계 글은 다음 세션 부트스트랩이 그대로 보인다. backbone = `pm handoff`.

환경별 명령 문법은 부트스트랩의 "현재 환경" 표시에 맞춰 [Windows 안내](../references/environment-windows.md) 또는 [Linux/macOS 안내](../references/environment-posix.md)를 참조한다.

상황별 운영 상세는 [references/operational-details.md](references/operational-details.md)를 해당 상황에서 읽는다.

## 사용 시점

- **사용자 명시 종료 신호가 유일한 트리거다** (*"세션 종료"·"인계해"*). PM 이 릴리즈 완결·묶음
  종료를 근거로 자의 실행하지 않는다 — 종료 판단은 사용자 몫이며, 마감 시점이 왔다고 보이면
  실행이 아니라 제안한다.
- 컨텍스트 임계(경고·stop 구간)는 핸드오프 트리거가 **아니다** — 그 규약은 checkpoint 기록
  (`pm log add checkpoint '<제목>' --task <task> '<글>'`) 후 컴팩션 통과·세션 계속이다(compaction-native·stop 구간도 비차단
  최종 경고). 임계에서 이 스킬을 부르는 것은 구 계약의 오적용이다.

## 실행

사용자 진입은 **무인자**다:

```text
/pm-handoff
```

- 이 스킬은 **인자를 받지 않는다**. `/pm-handoff --task <task>`·`/pm-handoff <아무 값>` 처럼 인자가 붙어 오면
  거부하고 인자 없이 다시 부르게 안내한다 — 스킬이 인자를 해석하지 않는다(codex 는 스킬 호출에 인자를
  전달하지 못하므로 카드가 인자에 기대면 그 하네스에서 동작하지 않는다).
- 종료 대상 정체성은 **부트스트랩에서 이미 확정돼 있다**(`/pm-bootstrap --task <task>` 의 task identity
  surface 에서 사용자와 확인한 task 이름). 종료 시 다시 받지 않는다.

PM 은 그 정체성으로 backbone 인자를 **스스로 채워** 호출한다(backbone 계약은 무변경 · `--task`·`--user-ack` 필수):

```bash
pm handoff --task <부트스트랩 확인 이름> --user-ack <같은 이름> '<인계 글>'
```

`--user-ack` 값 = 부트스트랩에서 사용자와 확인한 정체성. 사용자의 `/pm-handoff` 호출이 그 정체성에 대한
명시 종료 지시이므로 값을 새로 받거나 추론하지 않는다. 부트스트랩 정체성이 확인되지 않은 세션만
실행 전 사용자에게 핸드오프 대상값을 확인한다.

인계 글에는 다음에 할 일, 사용자가 정할 것, 티켓과 라운드에 없는 배운 점, 시험이 실패한 사정을 적는다. 티켓 목록,
커밋, 시험 결과는 적지 않는다. 글이 길면 `-` 를 주고 표준 입력으로 넣는다. 다음 세션의 첫 줄은
`/pm-bootstrap --task <task>` 다.

옵션:
- `--dry-run`: 쓰지 않고 만들 항목과 올릴 문서를 보인다.
- `--force-handoff`: 누가 고쳤는지 모르는 슬롯의 변경을 그대로 두고 끝낸다. 멈춤 글이 물으라고 할 때 사용자에게 묻고, 사용자가 고른
  때만 붙인다. 남긴 변경은 log 항목에 적힌다.
