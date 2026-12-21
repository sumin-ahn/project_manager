# Area Registry

> per-repo 레지스트리: repo → prefix → git → verify → owner → base → protected → area_owner. 멀티-PM ID 네임스페이스 + worktree base 브랜치 + 보호 브랜치 + user 소유 + 검증 방법의 단일 진실. append-only (`merge=union`).
> `board.py init` / `pm-config repo add` 가 등록. prefix 유일성 = race-free ID 의 전제.

| repo | prefix | git | verify | owner | base | protected | area_owner |
|---|---|---|---|---|---|---|---|
| pmhome |  | @HOME@ |  |  | main |  | probe@example.invalid |
| code |  | file://@HOME@/origin_code.git |  | probe@example.invalid | main | main | probe@example.invalid |
