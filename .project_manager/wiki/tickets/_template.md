---
id: T-NNNN
title: <한 줄 제목>
status: open                 # open | claimed | blocked | done — 디렉토리와 일치해야 함
created: YYYY-MM-DD
created_by:                  # 생성 식별자 (pm board new 시 자동 — 슬롯 `<pm>` 또는 multi-user 시 `<user>/<pm-slot>`)
claimed_by:                  # 작업자 식별자 (pm board claim 시 자동 — 슬롯 `<pm>` 또는 multi-user 시 `<user>/<pm-slot>`)
claimed_at:
completed_at:
depends_on: []               # 선행 티켓 ID 들. 모두 done 되어야 claim 가능
blocks: []                   # 이 티켓이 끝나야 풀리는 후속들 (참조용)
touches:                     # 건드릴 파일·디렉토리 (다른 세션과 충돌 가능성 평가용)
  - path/to/file
estimate: small              # small | medium | large
design: n/a                  # required | done | n/a — 설계 단계 상태.
                             # 발행 기본: estimate=large → required, 그 외 n/a (pm board new --design 로 override).
                             # required 면 아래 `## 설계` 절을 채우고 설계 검토를 마친 뒤 done 으로 승격해야 claim 된다.
                             # 면제 값은 없다 — 설계가 몇 줄이면 몇 줄로 쓰고 done 으로 올린다.
tier: normal                 # normal | hard | pm-direct — 맡을 세션과 모델 (pm board new --tier, 나중에는 pm board tier).
cluster:                     # C-<ticket-group> — 이 ticket 이 속한 운영 단위(묶음). pm board new 가 자동으로 채운다:
                             # 활성 묶음이 하나면 거기에 귀속, 없으면 `C-<티켓 ID>` 크기 1 묶음을 함께 만든다.
                             # 비어 있으면 크기 1 묶음으로 읽는다(옛 버전 ticket 은 영향 없음 · pm board cluster show 로 조회).
tags: []                     # phase-1, infra 등 분류
---

# T-NNNN — <제목>

## 목표
무엇을 만들 / 바꿀 / 검증할지 1~3 문장.

## 인터페이스
이 ticket 이 만들거나 바꾸는 함수·클래스·CLI·데이터 형식의 시그니처/규격.

## 결정
구현 방향에 대한 확정 사항 (어떤 방식으로 / 왜). 미정 사항은 "열린 질문" 으로.

## 설계
frontmatter `design: required` 인 ticket 만 채운다 (`n/a` 면 아래 뼈대를 그대로 둔다).

- **경계 실측**: 인터페이스가 가정한 입력·환경을 무엇으로 실측했는지 (실행한 명령·관측 결과).
- **불변식**: 구현이 어떤 입력에도 지켜야 하는 성질을 문장으로.
- **표면 상한**: 입력 공간이 유한한지 판정 — 무한 표면이면 설계를 기각하고 범위를 좁힌다.
- **테스트 전략**: 불변식을 고정할 케이스 (경계값·실패 경로).

## 완료 조건 (Definition of Done)
- [ ] 핵심 산출물 (파일, 동작)
- [ ] 단위 테스트 추가 (회귀 깨지지 않음)
- [ ] `.project_manager/wiki/status.md` 갱신 (해당 모듈 행)
- [ ] (해당 시) `.project_manager/wiki/log/current.md` append

## 참고
- [[architecture]] 관련 절
- 관련 ADR / spec: [[xxxxx]]
- 패턴 reference (이미 done 된 비슷한 ticket): T-XXXX

## 메모
작업 중 발견된 이슈, 결정, 다음 ticket 후보 등 — 끝나기 전 채워서 done 으로 옮길 것.
