---
name: pm-release
description: "릴리즈 절차 명령어化 — PM 홈 미리 받기 → 릴리즈 커밋(판 값) → 릴리즈 전 확인(core 회귀 · 1.x 넘어오기 검증 · live-test record) → 태그 push(승인) → 워크플로가 만든 초안 릴리즈의 자산 6개 확인 → 공개(승인) → main push(승인) → PM 홈 받기 → audience 라벨. backbone = pm board live-test record/check + pm update(= pm-update 스킬) + git/gh. 태그 push·공개·main push 는 사용자 승인 유지. Triggers: '릴리즈 내', 'release vX.Y.Z', '태그·GitHub Release', 'pm-release'."
audience: pm-internal
---

# /pm-release — 릴리즈 절차 (순서 고정·명령어化)

기존 엔진 CLI(`pm board live-test record/check` · `pm update`=[[pm-update]])와 `git`/`gh`를 순서대로 호출한다. **태그 push·태그 지움·릴리즈 공개·main push 는 저마다 사용자 승인을 받는다. 이 스킬이 승인 없이 대신 실행하지 않는다.** 청중은 릴리즈를 내는 PM(`pm-internal`)이다.

환경별 명령 문법은 부트스트랩의 "현재 환경" 표시에 맞춰 [Windows 안내](../references/environment-windows.md) 또는 [Linux/macOS 안내](../references/environment-posix.md)를 참조한다.

상황별 운영 상세는 [references/operational-details.md](references/operational-details.md)를 해당 상황에서 읽는다.

## 차례와 승인

| 단계 | 할 일 | 승인 |
|---|---|---|
| 1 | PM 홈을 후보로 미리 받기 | 없음 |
| 2 | 릴리즈 커밋 (판 값, CHANGELOG) | 없음 |
| 3 | 릴리즈 전 확인 (core 회귀, 1.x 넘어오기 검증, 실제 세션 기록) | 시작 전 알림 |
| 4 | 태그 push | 사용자 승인 |
| 5 | 초안 릴리즈 확인 | 없음 |
| 6 | 공개 | 사용자 승인 |
| 7 | main push | 사용자 승인 |
| 8 | PM 홈 받기 | 없음 |
| 9 | audience 라벨 | 없음 |

- 후보 커밋은 main 으로 갈 통합 브랜치의 끝 커밋이고, 릴리즈 커밋은 그 위에 판 값을 바꾼 커밋이다. 태그가 릴리즈 커밋을 가리킨다.
- 초안 릴리즈는 공개되지 않고 `latest` 가 아니다. 공개 전까지 채택자가 받는 최신 판은 바뀌지 않는다.
- v2.0.0 을 낼 때는 1.11.0 을 같은 날 먼저 낸다(운영 상세의 "1.11.0 과 v2.0.0 을 같은 날 내는 차례").

## 실행 절차 (순서 고정)

### 1. PM 홈 미리 받기 ([[pm-update]])

후보로 만든 엔진을 PM 홈에서 먼저 쓴다. PM 홈이 1.x 면 이 단계를 하지 않고, 공개 뒤 8단계에서 채택자와 같은 길로 올린다.

```bash
cargo build --release --locked -p pm-cli        # 후보 checkout 에서
pm update --from <후보 checkout 절대경로>          # PM 홈에서
pm config sync-adapter-config --check
```

마지막 명령 rc=0 이 완료 조건이다. red 면 다음 단계로 가지 않고, 차이를 보고 `--accept` 로 받아들이거나 `pm update` 를 다시 실행해 먼저 맞춘다.

### 2. 릴리즈 커밋

통합 브랜치에서 판 값을 바꿔 한 번에 커밋한다. 커밋 뒤에 3단계 기록을 남겨야 기록과 태그가 같은 커밋이다.

- `crates/pm-core/src/lib.rs` 의 `ENGINE_REV` → `vX.Y.Z`
- `.project_manager/engine.manifest` 와 `templates/<타깃>/.project_manager/engine.manifest` 셋의 첫 줄(1.x 갱신기를 멈추는 줄)의 판 → `vX.Y.Z`
- `CHANGELOG.md` 의 `[Unreleased]` → `## [X.Y.Z] - YYYY-MM-DD`, 위에 새 빈 `[Unreleased]`. 채택자 관점으로 요약하고 티켓·내부 세션 용어를 넣지 않는다.

세 값이 서로 같은지는 `cargo test --workspace --locked` 가 본다. 태그와 같은지는 워크플로가 본다.

### 3. 릴리즈 전 확인

셋 다 릴리즈 커밋에서 돈다. 고치면 새 릴리즈 커밋을 만들고 이 단계를 처음부터 다시 한다.

```bash
pm board regression run --task <task> --repo <repo> --slot <N>       # core 회귀
bash tools/bridge/uplift-check.sh --v111 <1.11 태그나 브랜치>          # 릴리즈 checkout 에서 (1.x 넘어오기 코드가 있는 동안)
pm board live-test record --task <task> --repo <repo> --slot <N>     # 플랫폼과 실제 세션
```

**1.x 넘어오기 검증.** 1.x 갱신기 넷(v1.8.0·v1.8.4·v1.9.0·v1.10.0)이 이 후보를 받을 때 쓰기 전에 멈추고 그 안내대로 1.11 을 거쳐 넘어오는지, 1.11 홈이 한 번에 넘어오는지 본다. 끝 줄이 `올라오기 검증 끝: N 통과, 0 실패` 이고 rc 0 이어야 한다. Windows 에서 쓰는 인자는 스크립트 머리 주석을 따른다. 1.11 의 넘어가기 코드가 기대는 자산 이름·`SHA256SUMS`·명령이 이 후보와 맞는지도 이 검증이 본다.

**실제 세션 기록.** 태그를 달 커밋의 선언 플랫폼 전체와 릴리즈 라이브 시험을 실측·기록한다. `qa.platforms` 가 선언됐으면 같은 rev 의 core green 을 먼저 확인하고 플랫폼을 선언 순서대로 실제 실행한다. 플랫폼 red/미실행·수집·HEAD·명령·좌표 불일치는 라이브 테스트 전에 거부한다. 이전 green 을 새 실패가 가리지 않게 무효화하며 `live-test check` 도 현재 선언과 같은 rev 의 core·플랫폼 결과를 재검증한다.

- 라이브 시험은 실제 하네스 세션을 띄워 **사용자 계정 사용량을 쓴다. 시작 전에 사용자에게 알린다.** OpenCode 는 한도가 5시간 구간이라 한 구간에 묶음을 두 번 넘게 돌리지 않는다.
- record 는 PM 홈 local.conf `qa.live.cmd` 에 정한 명령을 대상 폴더에서 실행하고 rc 로만 판정한다. 명령이 없으면 실행하지 않고 멈춘다(`pm config apply --set "qa.live.cmd=<명령>"` 로 정한다). 이 저장소의 묶음은 시험 대상 `live` 다: `cargo test --locked --release -p pm-cli --test live -- --ignored --test-threads=1`.
- 대상은 자기 task 의 작업 폴더면 `--task <task> --repo <repo> --slot <N>`, 대여하지 않은 checkout(readonly 공유 슬롯 등)이면 `--cwd <절대경로>` 로 고른다. 두 길을 섞지 않는다. readonly 슬롯 경로는 `pm config status` 의 role=readonly 행이 보인다.
- 시작과 끝의 HEAD 가 같아야 하므로 도는 동안 그 폴더를 바꾸지 않는다. 백그라운드로 실행하고 다른 작업 트리의 개발은 계속한다. Windows 전체 검증은 구현·통합이 끝난 뒤 이 단계에서 하고, 완료·통합 시 결과를 확인한다. 새 작업 큐나 플랫폼 선택 옵션을 추가하지 않는다.
- record 는 추가 리뷰 라운드 기록의 미해소 must-fix 가 있으면 시작하지 않는다(rc 1, 우회 플래그 없음). 고침을 기계로 확인한 리뷰 집계 티켓만 `pm additional-reviewer --resolve-review <T-NNNN> --pm-verified` 로 선언한다. 상태는 `pm additional-reviewer --rounds-report` 로 본다.
- 출력 `live-test: pass @ <커밋> (rc=0) ✓` 의 커밋이 릴리즈 커밋인지 확인해 보고한다.

### 4. 태그 push — 사용자 승인

먼저 원격 main 이 릴리즈 커밋의 조상인지 본다. rc 0 이 아니면 7단계의 main push 가 공개한 뒤에 거절되므로 태그를 올리지 않는다. 통합 브랜치에 main 을 합치고 2단계부터 다시 한다.

```bash
git fetch origin main
git merge-base --is-ancestor FETCH_HEAD <릴리즈 커밋>
# 사용자 승인 필요
git tag -a vX.Y.Z -m vX.Y.Z <릴리즈 커밋>
git push origin refs/tags/vX.Y.Z:refs/tags/vX.Y.Z
```

refspec 을 적는다. 브랜치 이름과 태그 이름이 같으면 `git push origin vX.Y.Z` 는 `src refspec matches more than one` 으로 실패한다. 이 push 가 `release.yml` 을 깨우고, 워크플로가 자산을 만들어 초안 릴리즈에 올린다. main 은 아직 그대로다.

### 5. 초안 릴리즈 확인

```bash
gh run list --workflow release.yml --limit 3
gh run view <run-id>                                    # 모든 job 성공
gh release view vX.Y.Z --json isDraft,assets            # 초안이고 자산 6개
gh release download vX.Y.Z --dir <새 임시 폴더>
sha256sum -c SHA256SUMS                                  # 받은 폴더에서, 네 줄 모두 OK
```

- 자산 6개: `pm-x86_64-unknown-linux-musl`, `pm-x86_64-pc-windows-msvc.exe`, `pm-desktop-linux-x86_64`, `pm-desktop-windows-x86_64.exe`, `SHA256SUMS`(앞의 넷), `VERSION`.
- 받은 Linux 엔진 자산의 `--version` 출력과 `VERSION` 이 모두 `pm vX.Y.Z (<릴리즈 커밋>)` 이다.
- **Windows 관리자 창:** `pm-desktop-windows-x86_64.exe` 를 Windows 데스크톱으로 옮겨, 이번 확인 전용으로 아직 없는 `projects.json` 절대경로를 주고 띄운다. 창이 뜨고 `smoke ok` 와 rc 0 으로 끝나는지 본다. 결과는 live-test 기록에 넣지 않고 Windows 버전·커밋·명령·종료 코드로 보고한다.

  ```powershell
  .\pm-desktop-windows-x86_64.exe --smoke --registry "<이번 확인 전용 projects.json 절대경로>"
  ```

- 하나라도 어긋나면 공개하지 않는다. 고친 새 릴리즈 커밋을 만들고, 사용자 승인을 받아 `gh release delete vX.Y.Z --cleanup-tag --yes` 로 초안과 원격 태그를, `git tag -d vX.Y.Z` 로 이 PC 의 태그를 지운 뒤 3단계부터 다시 한다. 러너 사정으로만 실패했으면 그 실행을 다시 돌리기 전에 초안을 지운다(`gh release delete vX.Y.Z --yes`, 태그는 남는다). 지우지 않으면 초안이 둘이 될 수 있다.
- 자산을 손으로 올리거나 덮어쓰지 않는다.

### 6. 공개 — 사용자 승인

릴리즈 본문 파일은 설치 프롬프트 → 업데이트 프롬프트 → 관리자 앱만 설치하는 프롬프트 → CHANGELOG `[X.Y.Z]` 절 순서로 쓴다. 세 프롬프트는 저마다 독립된 `text` 코드 블록이고, CHANGELOG 절은 제목과 본문을 그대로 넣는다. `vX.Y.Z` 를 실제 태그로 채운다. 지난 릴리즈의 특수한 절차는 고정하지 않고 그 판의 업그레이드 노트를 따른다.

```bash
wc -m <본문 파일>                                         # 글자 수를 승인 요청에 적는다
# 사용자 승인 필요
gh release edit vX.Y.Z --notes-file <본문 파일> --draft=false
curl -fsSL https://github.com/sumin-ahn/project_manager/releases/latest/download/VERSION
```

- 마지막 명령의 출력이 5단계의 정체 줄과 같아야 공개가 끝난 것이다.
- 본문이 GitHub 의 상한(125,000자로 알려진 값)을 넘으면 공개하지 않고 사용자에게 알린다.
- gh 미인증이면 생략하지 말고 사용자에게 넘기며 **릴리즈 미완료**로 명시한다.

설치 프롬프트:

```text
project_manager vX.Y.Z로 새 PM 홈을 구성한다.
1. https://github.com/sumin-ahn/project_manager 저장소를 vX.Y.Z 태그로 clone한다.
2. 해당 태그의 ADOPT.md를 읽고 PM 홈 경로 <경로>에 적용한다.
3. ADOPT.md의 첫 커밋까지 수행한다. 이후 작업 폴더 생성은 명령만 제시하고 사용자 승인을 받은 뒤 실행한다.
4. 실패하면 우회하지 않고 출력을 그대로 보고한다. 성공해도 설치 출력 끝의 ⚠️ 안내 줄(하네스의 작업 폴더 신뢰 수락 등)은 사용자에게 그대로 전한다.
5. 설치를 마치면 관리자 앱(프로젝트 관리 창)은 이 PM 홈에서 pm-manager 스킬로 받아 띄운다고 사용자에게 알린다. 설치 중에는 실행하지 않는다.
```

업데이트 프롬프트:

```text
이 PM 홈의 project_manager 엔진을 vX.Y.Z로 갱신한다.
1. 대상 vX.Y.Z의 CHANGELOG [X.Y.Z] 절에 있는 업그레이드 노트를 먼저 읽는다. pm 명령이 없는 1.x 홈이면 그 노트의 1.x 차례를 끝까지 따르고 2~4번은 하지 않는다.
2. pm config upstream show로 갱신 소스를 조회하고 로컬 경로라면 그 소스를 vX.Y.Z로 맞추고 cargo build --release --locked -p pm-cli 로 빌드한다.
3. 해당 버전 업그레이드 노트 순서에 따라 pm update로 이 PC 의 pm 을 올리고 이 PM 홈 파일을 맞춘다.
4. pm config sync-adapter-config --check의 rc=0을 확인한다. --accept가 필요하면 적용 전에 차이를 제시한다.
5. 이 PM 홈에 적용한 항목과 결과를 보고한다. 실패하면 우회하지 않고 출력을 그대로 보고한다. 하네스 세션을 다시 시작하라는 줄이 나오면 사용자에게 그대로 전한다.
6. 관리자 앱을 쓰고 있었다면 새 판의 관리자 앱은 pm-manager 스킬로 받는다고 사용자에게 알린다. 갱신 중에는 실행하지 않는다.
```

관리자 앱만 설치하는 프롬프트:

```text
이 PC 에 project_manager vX.Y.Z 의 관리자 앱(프로젝트 관리 창)만 설치한다. PM 홈은 만들지 않는다. 지원은 Linux x86_64(Ubuntu 22.04 이상)와 Windows x86_64 다. 그 밖이면 멈추고 알린다.
1. https://github.com/sumin-ahn/project_manager/blob/vX.Y.Z/ADOPT.md 의 설치 1번(이 PC 에 pm 설치)만 한다.
2. pm desktop 을 실행한다. 같은 판의 앱을 받아 sha256 을 맞춘 뒤 띄운다. 다른 길로 받거나 확인을 건너뛰지 않는다.
3. 종료 코드가 3 이면 출력의 설치 명령을 사용자에게 넘기고, 사용자가 설치를 끝내면 같은 명령을 다시 실행한다. sudo 를 실행하지 않고 파일을 지우지 않는다.
4. 0 이면 관리자 창을 띄웠다는 줄을 그대로 보고하고, 다음부터 pm desktop 으로 띄운다고 알린다. 실패하면 우회하지 않고 출력을 그대로 보고한다.
```

### 7. main push — 사용자 승인

보호훅은 push 할 커밋의 `live-test check` green 을 요구한다. 승인 후 PM 이 실행한다.

```bash
# 사용자 승인 필요 — 스킬은 이 명령을 대신 돌리지 않는다(보호훅 + live-test 이중 안전).
PM_ALLOW_PROTECTED_PUSH=1 git push origin <릴리즈 커밋>:refs/heads/main
```

refspec 에 릴리즈 커밋을 적는다. 다른 브랜치에 체크아웃한 상태의 `git push origin main` 은 그 커밋이 아니라 **낡은 로컬 `main` 을 민다**.

### 8. PM 홈 받기 ([[pm-update]])

채택자와 같은 자리에서 받는다. 1단계로 checkout 에서 받았으면 받는 곳을 릴리즈로 되돌린 뒤 갱신한다.

```bash
pm config upstream set https://github.com/sumin-ahn/project_manager/releases
pm update --to vX.Y.Z
pm config sync-adapter-config --check
```

마지막 `--check` rc=0 까지가 완료다. red 상태를 릴리즈 완료로 기록하지 않는다. PM 홈이 1.x 였으면 그 판의 업그레이드 노트대로 올린다.

### 9. audience 라벨

신설/변경한 스킬·커맨드 frontmatter의 `audience: user-entrypoint | pm-internal`를 확정한다(청중=binary, 명령어化로 늘어나는 것은 대개 `pm-internal`).
