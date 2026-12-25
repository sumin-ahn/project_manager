---
title: Ideas
created: {{DATE}}
updated: {{DATE}}
type: index
tags: [ideas, backlog]
---

# Ideas

아직 결정되지 않은 후보 (`pre-ADR`) 들이 모이는 곳.

[`decisions/`](../decisions/) 가 **이미 결정된 것** (ADR — Accepted) 이라면,
여기는 **익히고 있는 것**. 한 idea 는 셋 중 하나로 끝난다:

- **promoted** → ADR 로 승격되거나 ticket 으로 분해됨
- **killed** → 지금 안 한다고 결정됨 (사유 본문에 남김)
- **open** → 아직 익는 중

## 파일 규칙

- **디렉토리 = status.** idea 는 `open/` `promoted/` `killed/` 중 하나에 산다
  (`tickets/` 와 같은 구조). 이 `README.md` 만 `ideas/` 직속 (인덱스).
- 파일명: `NNNN-short-slug.md` (4자리 zero-pad, 슬러그는 영문 kebab-case)
- frontmatter 필수: `id / title / created / updated / type: idea / status / tags`
- 본문은 준 글이 그대로 든다. 적을 것: 무엇을 하려는가, 왜 끌리는가, 정하지 못한 것

## 운영 워크플로

idea 의 상태 전이는 `pm board` 가 단독으로 관리한다 — **수동 `mv` 금지**
(디렉토리 ↔ frontmatter `status` drift 방지).

```bash
pm board idea list [--status open|promoted|killed]
pm board idea new '<제목>' '<글>' [--tag a,b]
pm board idea promote NNNN   # open/ → promoted/
pm board idea kill NNNN      # open/ → killed/
```

1. **새 idea** → `pm board idea new '<제목>' '<글>'` 이 `open/NNNN-slug.md` 를 채번·생성한다.
2. **익으면 (promote)** → ADR 작성 또는 ticket 분해 후 `idea promote NNNN`.
   본문 하단에 ADR / ticket 링크를 추가한다. **파일은 지우지 않는다** (역사 보존).
3. **죽이면 (kill)** → `idea kill NNNN` 후 본문에 "사유" 섹션을 추가한다.
4. ticket 으로 분해되었다면 ticket 본문 "참고" 섹션에서 idea 를 역참조.

`pm board lint` 가 디렉토리 ↔ frontmatter `status` 일치를 검사한다.

## 현재 idea 목록

### Open (익히는 중)

| ID | 제목 |
|---|---|
| — | *(아직 없음)* |

### Promoted (실현·분해됨 — 파일은 역사 보존)

*(없음)*

### Killed

*(없음)*
