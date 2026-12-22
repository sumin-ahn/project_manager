# /pm-release 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

## 불변·보고

- 태그 push·태그 지움·릴리즈 공개·main push 는 저마다 대화 승인을 받는다(private만 자율). main push 는 보호훅/live-test 이중 안전도 유지한다. `PM_ALLOW_PROTECTED_PUSH=1`은 7단계에서 승인을 받은 뒤에만 쓰고, `PM_SKIP_LIVE_TEST=1`은 PM이 스스로 쓰지 않는다(사용자 명시 OK의 escape hatch이며 환경 문제는 우회 사유가 아니다).
- live-test record는 설정된 릴리즈 라이브 시험 명령(PM 홈 local.conf `qa.live.cmd`, claude·opencode·codex 3 하네스)을 실행해 rc로 기록하고 보호훅은 push HEAD의 green을 `live-test check`로 재확인한다(record=기록·check=소비).
- 라이브 시험 묶음은 저장소의 `crates/pm-cli/tests/live.rs` 다. 하네스가 없으면 건너뛰지 않고 실패한다. 실패한 장면은 작업 폴더를 남기고 그 경로를 실패 글에 적는다.
- PM은 각 단계 stdout, 특히 live-test 결과 줄과 `gh release view` 결과를 읽어 보고한다.
- CHANGELOG 문안·GitHub Release 본문은 PM/사용자가 확정·승인한다.
- backbone: `pm board live-test record`/`live-test check` · `pm update`([[pm-update]]) · `git`/`gh`; 보호훅은 보호 브랜치 push 차단 + `live-test check` green을 요구한다(pm_role §릴리즈 절차).

## 플랫폼 검증 경계

이 절은 추가 플랫폼 전체 검증의 실행 시점을 정의한다.

개발 regression run/check는 core만 소비한다. 릴리즈 live-test record는 같은 rev의 core green 뒤 qa.platforms에 선언된 wrapper 전부를 실행한다. 플랫폼 red/미실행과 수집·HEAD·선언·명령·좌표 불일치는 라이브 테스트 전에 거부한다. live-test check는 현재 선언과 같은 rev의 전체 결과를 재검증한다. Windows 전체 검증은 구현·통합 완료 후 릴리즈 직전에 수행한다.

## 1.11.0 과 v2.0.0 을 같은 날 내는 차례

이 절은 v2.0.0 을 낼 때만 쓴다. 1.x 홈은 1.11.0 을 거쳐 2.x 로 넘어오고, 1.11.0 의 넘어가기 코드는 v2.0.0 의 자산 이름·`SHA256SUMS`·명령에 기댄다. 먼저 내면 그 꼴을 바꿀 수 없으므로 후보와 맞춰 본 뒤 같은 날 낸다.

1. v2.0.0 릴리즈 커밋을 만들고(2단계) 3단계 확인을 모두 마친다. 1.x 넘어오기 검증은 1.11 브랜치 끝을 준다: `bash tools/bridge/uplift-check.sh --v111 task/v1.11.0`.
2. 1.11.0 을 낸다. 태그는 검증한 1.11 브랜치 끝 커밋에 달고, 그 커밋을 main 에 올리지 않는다. 태그 push 와 릴리즈 만들기는 저마다 사용자 승인을 받는다. `--latest=false` 를 주어 최신 판으로 보이지 않게 한다.

   ```bash
   # 사용자 승인 필요
   git tag -a v1.11.0 -m v1.11.0 <1.11 브랜치 끝 커밋>
   git push origin refs/tags/v1.11.0:refs/tags/v1.11.0
   gh release create v1.11.0 --verify-tag --latest=false --title v1.11.0 --notes-file <1.11.0 본문 파일>
   ```

3. 태그를 기준으로 1.x 넘어오기 검증을 한 번 더 돌린다(`--v111 v1.11.0`). 멈춤 줄의 안내가 이 태그를 받는다.
4. v2.0.0 의 4~8단계를 이어서 한다. 1.x 갱신기는 main 이 v2.0.0 이 된 뒤에 멈춤 줄을 만나므로, 공개(6단계)를 main push(7단계)보다 먼저 한다.
