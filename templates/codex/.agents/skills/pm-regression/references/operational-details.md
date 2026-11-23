# $pm-regression 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

## red 처리

- 백그라운드 red 알림 → 해당 ticket인지 확인하고 고친다. 이미 done이면 done→open 복구 CLI가 없으므로 follow-up ticket으로 처리한다.
- **flaky**면 근본 원인 ticket을 발행해 고친다. 엔진은 특정 시험을 빼고 돌리는 기능을 두지 않는다(검증 명령 자체는 `pm-config verify` 로 바꾼다).
