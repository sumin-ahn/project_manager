# /pm-ticket 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

## 설계 (`design: required` 티켓)

| 값 | 뜻 |
| --- | --- |
| `required` | 구현을 맡기기 전에 설계와 설계 리뷰가 필요하다 (발행 기본값: `--estimate large`) |
| `n/a` | 필요하지 않다 (발행 기본값: small/medium). **필드 부재도 `n/a`** |

설계는 `pm session assign architect <티켓> '<글>'`, 그 리뷰는 `pm session assign code-reviewer <티켓> --design '<글>'` 로 맡긴다. 둘이 없으면 구현을 맡길 때 까닭과 명령을 낸다.

## 규칙

- 발행·격리·검증·승격은 모두 `pm board`가 처리한다.
- `promote`는 `pm board new`와 같은 placeholder 검사(`_body_lint_issues`)를 재사용하며 목표/인터페이스/결정/DoD/참고 전부에 placeholder 0을 강제한다.
- 승격 전 draft는 로컬 `pm board show <id>`로만 조회된다.

## 참고

- `pm board`: backbone CLI (`new`/`lint`/`promote`).
- `.project_manager/wiki/tickets/_template.md`: 6절 티켓 뼈대(목표/인터페이스/결정/DoD/참고/메모) + `design:` 필드.
