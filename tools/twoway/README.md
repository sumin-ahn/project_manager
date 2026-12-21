# 두 판 대조 장치 (전환 기간 전용)

Python 판(`board.py`)과 Rust 판(`pm board`)을 같은 홈에서 실행해 종료 코드, 표준 출력, 표준 오류와
머리말 왕복 결과, 설정·등록부·대여 기록 읽기 결과를 비교한다. 교체 단계에서 Python 판과 함께 지운다.

## 실행

```bash
python3 tools/twoway/twoway.py [--work <없는 폴더>] [--real-home <PM 홈>]
```

- Windows: `py -3.12 tools\twoway\twoway.py …`
- 첫 단계로 저장소 뿌리에서 `cargo build --release --locked --bins --examples` 를 돌린다.
- `--work` 를 주지 않으면 임시 폴더를 쓰고, 종료 코드 0 이면 지우고 1 이면 남긴 뒤 경로를 표준 오류에 적는다.
- `--real-home` 은 PM 홈의 `.project_manager` 사본으로 대조를 한 번 더 돈다(PM 로컬 전용, 저장소·CI 에서는 쓰지 않는다).

## 구성

| 파일 | 내용 |
|---|---|
| `twoway.py` | 홈 만들기, 사례 실행, 비교, 보고 |
| `rules.py` | 알려진 차이 규칙(줄 끝, Windows ctypes 오류 글의 마침표, Windows 부모 종료 뒤 남은 손자, Windows 경로 정렬 차례, Windows 파일 열기 오류 글, Windows 우회 기록 경로의 구분자, YAML 오류 문구, 엔진 오류 줄, 인자 해석 오류 문구, id 없는 티켓, 머리말이 매핑이 아님, prefix delete 커밋, idea 제목 꼴, 옮기지 않는 키, 보호 훅 모형, 닫힌 표준 출력 슬롯 만들기, 뒤 단계 현황 절, 출하 핵심의 엔진 사본 자리·진입 스크립트 자리·그리기 원본 표기, 부트스트랩의 명령 표기·KST 시각·기록 시각·현지 날짜, 핸드오프의 명령 표기·현지 날짜·기록 시각). YAML 오류 문구는 경고 줄 괄호 안과, 종료 코드 1·표준 출력 같음에서 PyYAML 예외(`yaml.…`)로 끝나는 traceback 하나와 같은 예외 이름의 Rust 엔진 오류 한 줄의 쌍을 본다. 규칙은 이 파일에만 둔다. T-1117 이 더한 둘은 아래 "lint 규칙" 절, R7-06 이 더한 하나는 "보호 훅 모형" 절, T-1119 가 더하거나 넓힌 넷은 "R3-06 규칙" 절, T-1140 이 더한 넷은 "부트스트랩 규칙" 절, T-1139 가 더한 셋은 "핸드오프 규칙" 절, R6-03 이 더한 셋(출하 파일 기록·어댑터 원본 표기·검사 끝 줄)은 "R6-03 규칙" 절, R6-06 이 더한 넷(판 기록·미룬 훅 세트 검사·갱신 잠금·임시 자리·사용자 수정 백업)은 "R6-06 규칙" 절, R6-05 가 더한 셋(출하 원본 줄·board 분리 복사 줄·local.conf 백업 줄)은 "R6-05 규칙" 절, R7-05 가 더한 하나(갱신 조회 한 번)와 넓힌 하나(명령 표기)는 "R7-05 규칙" 절, R6-07 이 더한 하나(진입 스크립트 본문)는 "R6-07 규칙" 절, R7-09 가 더한 하나(두 판 훅 판정 다름)는 "R7-09 규칙" 절, R9-02 가 더한 하나(다리 클론 단계)는 "R9-02 규칙" 절, R9-03 이 넓힌 하나(옮기지 않는 키)와 더한 하나(닫은 차수 칸)는 "R9-03 규칙" 절 |
| `cases/stage2.json` | 사례 목록(list 37개, 홈의 티켓마다 show, 이상한 ID 8개)과 사례 묶음 다섯(인자 48, 홈 찾기, 닫힌 표준 출력 2, PowerShell, 소유 홈) |
| `fm_roundtrip.py` | Python 판 머리말 왕복(Rust 쪽은 `crates/pm-infra/examples/fm_roundtrip.rs`) |
| `conf_read.py` | Python 판 설정·등록부 읽기 결과 글(Rust 쪽은 `crates/pm-infra/examples/conf_read.rs`, 형식이 같다) |
| `conf_write.py` | Python 판 설정·등록부 쓰기를 홈 사본에 돌린 결과 글(Rust 쪽은 `crates/pm-infra/examples/conf_write.rs`, 형식이 같다). init 병합, 행 더하기, 칸 고치기 셋, 저장소별 보호 목록·base·verify, 쓴 뒤 local.conf·areas.md 의 줄, `.project_manager` 아래 파일 목록(`.git` 아래 뺌). 인터프리터 탐지는 `twoway-runtime` 으로 고정한다 |
| `lease_read.py` | Python 판 대여 기록 읽기 결과 글(Rust 쪽은 `crates/pm-infra/examples/lease_read.rs`, 형식이 같다). 기록 경로, 행 수, leased_sessions, session_name, user_name, identity_tag, 행마다 `<slot>/x` 의 normalize_repo_path 결과 |
| `gen_board_git_cases.py` | Python 판 board git 동기의 순수 규칙(.gitattributes·.gitignore 판정, 상태 출력 해석, 안내 글)을 입력마다 돌린 결과를 `crates/pm-core/tests/fixtures/board_git_cases.hex` 로 적는다. 대상 함수마다 지나지 않은 줄 수와 합계를 찍고, 0건인 묶음이 있으면 실패로 끝난다 |
| `gen_git_parse_cases.py` | Python 판 슬롯 git 조작의 git 출력 해석·검사 규칙(작업 폴더 목록, submodule 상태, 상태 줄, 폴더 목록 검사, git 판, 트리 폴더, 폴더 목록 읽기, gitlink 표시, 부모·보존 기록, stash, 앞뒤 개수, 현재 브랜치, 원격 정체, submodule 시간 제한, git 상태 적용, 표준 오류 섞임)을 입력마다 돌린 결과를 `crates/pm-core/tests/fixtures/git_parse_cases.hex` 로 적는다(묶음 18개). 실측 git 출력은 상수로 옮겨 git 을 부르지 않으며 어느 OS 에서 만들어도 같은 바이트다. 대상 함수마다 지나지 않은 줄 수와 합계를 찍고, 0건인 묶음이 있으면 실패로 끝난다 |
| `gen_logrule_cases.py` | Python 판 기록·세션 순수 규칙(핸드오프 뼈대·기록 목록·같은 차수 갱신·기계 줄, 세션 구간 정리·절 찾기·차수 추론, 대시보드 절, board·lint·git 출력 해석, handoff 머리 소유, 0단계 사유, head 관계, 신선도, log 항목 가르기, 부트스트랩 글)을 입력마다 돌린 결과를 `crates/pm-core/tests/fixtures/logrule_cases.hex` 로 적는다(묶음 32개). Rust 판이 다르게 가는 입력(D1·D2·D12)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 옮기지 않는 줄 범위를 뺀 지나지 않은 줄이 0 이 아니거나 묶음이 0줄이면 실패로 끝난다. 시계·파일·환경을 읽지 않아 어느 OS 에서 만들어도 같은 바이트다 |
| `slot_git_drive.py` | Python 판 슬롯 git 조작 구동기(Rust 쪽은 `crates/pm-infra/examples/slot_git_drive.rs`, 출력이 같다). `--home <홈> --repo <이름> --out <파일>` 로 bare 검사, 대화형 작업 폴더 더하기와 submodule 받기, 작업 폴더 목록·현재 브랜치·dirty·submodule 상태, git 상태 기록, 부모 기록·비교 ref·기준 커밋·부모 상태, 지우기 판정 아홉 갈래, 보존 기록, 재동기, 폴더 제한 슬롯, 되돌리기를 차례로 돌려 단계마다 JSON 한 줄을 쓴다. 시각은 두 판 모두 고정한다 |
| `slot_ops.py`, `stage3.py`, `cases/stage3.json` | 3단계 슬롯·task 조작 대조(T-1116). `slot_ops.py` 는 Python 판 예제(Rust 쪽은 `crates/pm-infra/examples/slot_ops.rs`, 출력이 같다)로 `--home <홈> --clock <UTC 초> <조작> [인자…]` 를 받아 조작 하나를 돌린다(성공 JSON 한 줄과 0, 거절 `<형 이름>: <글>` 과 1, 엔진 오류 `[엔진 오류] …` 와 1). `stage3.py` 의 `compare_slot_ops` 가 사례 파일의 단계를 두 예제로 돌려 맞댄다 |
| `stage3_cmd_drive.py`, `gen_config_arg_cases.py`, `gen_width_table.py` | `pm config`·`pm worktree` 대조(T-1118). `stage3_cmd_drive.py` 는 Python 판 명령 드라이버(`<엔진 tools> <홈 뿌리> -- <config\|worktree\|board\|local-conf> <인자…>`, 시각은 `PM_DRIVE_NOW`, Rust 쪽은 `pm_drive -- config\|worktree\|board\|local-conf …`. `board`·`local-conf` 와 `config_status`·`board_init`·`add_task_todo` 의 시계 고정은 T-1119). `stage3.py` 의 `compare_config_commands` 가 사례 파일의 `config_*` 묶음을 홈 B·N·A 에서 두 판으로 돈다. `gen_config_arg_cases.py` 는 인자 해석 사례의 Python 판 결과(`crates/pm-cli/tests/fixtures/config_arg_cases.tsv`), `gen_width_table.py` 는 표시 폭 표 두 묶음(콘솔 `console`, 키 표 `local_conf`, `crates/pm-pycompat/src/width_table.rs`)과 비교 자료를 만든다(Python 3.12·unicodedata 15.0.0, `--out <폴더>` 로 다른 자리에 쓴다) |
| `gen_task_arg_cases.py` | R3-06(T-1119) 인자 해석 사례 139개(`pm config` task·현황, `pm local-conf`, `pm board init`)의 Python 판 결과를 `crates/pm-cli/tests/fixtures/task_arg_cases.tsv` 로 적는다(`--out <파일>`). 줄은 `묶음<TAB>도구<TAB>인자 JSON<TAB>결과<TAB>값 JSON`. 처리 함수는 돌리지 않는다(`status` 의 `--with-remote` 만 처리 함수 첫 줄의 종료 코드 2). 어느 묶음이 0건이면 rc 1, 다시 돌리면 같은 바이트다 |
| `board_cmd_drive.py` | Python 판 명령 드라이버(Rust 쪽은 `crates/pm-cli/examples/pm_drive.rs`). 시계를 `PM_DRIVE_NOW` 값으로 고정하고 `board.py` 와 같은 진입으로 board 하위 명령을 돌린다. `PM_DRIVE_TIMEOUT_AT`(`<인자 앞부분>@<몇 번째>`)이 있으면 그 board git 호출 하나를 시간 초과로 답한다 |
| `board_cmd_cases.py` | 쓰는 명령 사례. 시나리오 1~6·세션 환경 변수·S 거절(홈 묶음을 tar 로 떠 두고 같은 자리에 되놓아 단계마다 출력·파일 트리·board git 커밋·원격 참조 비교), board git 동기 사례 38개(사례마다 PM 홈 꼴 최소 홈 두 벌에서 명령으로 돌려 출력(홈 경로는 `{홈}`)과 끝 상태 비교), 실제 홈 사본의 쓰는 명령 7단계(안전 조건 넷 확인 뒤) |
| `board_sub_cases.py` | 4단계 하위 명령(`cluster new`·`show`, `section-add`, `regression run`·`check`, `live-test record`·`check`) 사례(R4-04 설계 표 11-4, M15~M29). 홈 B 의 쓰는 명령 시나리오 아홉으로 돌고, 검증·라이브 시험 명령과 플랫폼 칸은 홈 뿌리에 쓰는 가짜 스크립트(`fakeverify.py`)다 |
| `py_imports_reference.py` | import 읽기의 Python 기준(`ast.walk` 순회, 엔진 `_shared_tool_code` 와 같은 규칙). 대조 장치의 import 읽기 단계와 생성기가 쓴다 |
| `gen_board_cmd_cases.py` | 대시보드·완료 조건·import 읽기·묶음 기록의 Python 결과를 `crates/pm-infra/tests/fixtures/board_cmd_cases.hex` 로 적는 생성기(대상 함수마다 지나지 않은 줄 0 이 아니면 종료 코드 1) |
| `bootstrap.py`, `cases/bootstrap.json` | 5단계 `pm bootstrap` 대조(T-1140). 작업 폴더 안 `bootstrap/` 에 홈 B 를 만들어 떠 두고, 사례마다 되살려 준비 동작(`prep`)을 한 뒤 Python 판(`pm_bootstrap.py`)과 Rust 판(`pm bootstrap`, `--home` 없이 단계의 cwd 에서)을 같은 절대 경로에서 돈다. 단계마다 바로 앞에 세션 기록 바이트를 두 판에 같게 쓴다. 종료 코드·표준 출력·오류·끝 상태(대여 기록, pm_state, 세션 기록 목록, PM 홈·board·슬롯 HEAD)를 맞댄다. 홈 경로에 `T-<숫자>` 꼴이 들면 멈춘다. 출력 줄 `부트스트랩 대조: 사례 N개(같음 S, 규칙으로 설명 K) · 묶음 M`(사례 = 맞댄 단계) |
| `shipcore_drive.py`, `gen_shipcore_rules_cases.py` | 출하 핵심 대조(T-1141). `shipcore_drive.py` 는 Python 판 구동기(`<저장소 뿌리> <빈 폴더>`, Rust 쪽은 `crates/pm-infra/examples/shipcore_drive.rs <저장소 뿌리>`)로 저장소 뿌리를 실행 홈으로 삼아 판마다 출하 파일 목록·실행 권한, 합친 manifest, 호출 표기 판 표, manifest 항목 출하(board 를 나눈 홈과 아닌 홈), 그리기 갈래와 설정 변형 V0~V5 의 그린 글 sha256 을 줄마다 찍는다. `twoway.py` 의 `compare_shipcore` 가 Python 쪽 줄에 규칙 엔진 사본 자리·진입 스크립트 자리·그리기 원본 표기(`rules.py`)를 걸어 맞대고, Windows 에서는 실행 권한 칸을 뺀다. `gen_shipcore_rules_cases.py` 는 그리기·중화·채우기·누출, 카드 하네스, local.conf 값, 평탄 명령·codex 상세, manifest 글 규칙, 하네스 고르기, lite 고르기, 표의 Python 결과를 `crates/pm-core/tests/fixtures/shipcore_rules_cases.hex` 로 적는다(묶음 10개). Python 판과 다르게 가는 입력(core 경로 읽기)은 파이썬으로만 돌려 수를 찍고, 대상 함수마다 옮기지 않는 줄을 뺀 지나지 않은 줄 수와 합계를 찍는다. 0줄 묶음이나 지나지 않은 줄이 있으면 rc 1. `--check` 는 저장소 자료와 바이트로 견준다. 어느 OS 에서 만들어도 같은 바이트다 |
| `stage6_install.py`, `install_drive.py`, `cases/stage6_install.json`, `gen_upstream_rule_cases.py` | 6단계 설치 파일 쓰기·에이전트 카드 대조(R6-02). `stage6_install.compare_install` 이 두 묶음을 돈다. 설치 파일 쓰기(12사례)는 사례마다 git 홈과 홈 밖 폴더를 준비해 `install_drive.py <저장소 뿌리> <대상>` 과 `crates/pm-infra/examples/install_drive.rs <대상>` 을 같은 절대 경로에서 돌리고(복사 계획 줄·`[keep]`·`[lacking]`·`  copied N`, 계획 거절은 `오류: …` 와 rc 1) 종료 코드·출력·홈 트리(sha256, 실행 비트, 링크 대상)·홈 밖 트리·`git status` 를 맞댄다. 에이전트 카드(23사례)는 Python `pm_import --new` 로 만든 claude·opencode·셋 모두 홈에서 Python `config init`(고정 시계 드라이버)과 Rust `pm_drive -- --home <홈> config init` 을 돌려 R3-06 init 비교에 어댑터 트리·홈 밖 트리·`git status` 를 더해 맞댄다. 사례가 적은 이름 붙은 규칙(`rules.explain_install_case`)과 설치 갈래의 엔진 사본·진입 스크립트 자리(`rules.strip_install_engine_copy`)를 건다. 권한을 바꾼 사례는 상태를 읽은 뒤 권한을 되돌린다. `gen_upstream_rule_cases.py` 는 upstream 값 분류·검증 사유, `git status` 바뀐 경로, 카드 다시 열기 알림, 표기 대체 범위의 Python 결과를 `crates/pm-core/tests/fixtures/upstream_rule_cases.hex` 로 적는다(같은 엔진이면 같은 바이트) |
| `stage6_adapter.py`, `install_receipt_v3.py`, `cases/stage6.json`, `gen_difflib_cases.py`, `gen_toml_cases.py` | 6단계 어댑터 설정 판정·받아들이기와 현황 어댑터 절 대조(R6-03, 설계 15장). `stage6_adapter.compare_adapter` 가 홈 A(`--harness all`)·B(codex, board 하위 모듈)를 Python `pm_import --new` 로 만들고 사례마다 홈 사본을 두 판에 하나씩 둔다. Rust 쪽 사본은 `install_receipt_v3.convert` 로 설치 기록을 schema 3 꼴(출하 파일 기록, `adapter_baseline.json` 지움)로 바꾼다. Python 은 R3-05·R3-06 구동기(시계 고정, 원본이 필요한 단계에 `--from <슬롯>`), Rust 는 `pm_drive -- --home <홈>` 이다. 준비 동작 `@write`·`@crlf`·`@rm`·`@mkdir`·`@record`. 종료 코드·출력·끝 상태(설정 파일 바이트, `.pm_import_backups/` 트리, `install.json`, Python 쪽 `adapter_baseline.json`, `local.conf`)를 맞댄다. 홈 폴더 환경 변수는 작업 폴더 안 빈 폴더다. `adapter_config` 사례가 0건이면 장치가 시작 전에 rc 1 이다. `gen_difflib_cases.py` 는 `difflib` opcodes·unified diff 결과를 `crates/pm-pycompat/tests/fixtures/difflib_cases.txt` 로, `gen_toml_cases.py` 는 `tomllib.loads` 결과와 오류 글을 `crates/pm-core/tests/fixtures/toml_cases.txt` 로 적는다(같은 Python 이면 같은 바이트, 묶음 0건이면 rc 1) |
| `update.py`, `cases/update.json` | 6단계 `pm update` 대조(R6-06, 설계 17장). `update.compare_update` 가 하네스마다(claude·codex·opencode·all) 홈을 Python `pm_import --new` 로 만들어 커밋하고(설치 기록 둘은 추적하지 않는다) 사례(U01~U17)마다 두 판에 하나씩 복사한다. Rust 쪽 사본은 `install_receipt_v3.convert` 로 설치 기록을 바꾼다. Python 은 홈 엔진의 `pm_update.py`(`config update` 는 `pm_config.py update`), Rust 는 `pm --home <홈> update`(`config update`)다. 준비 동작 `@first`(그 판으로 한 번 갱신하고 커밋)·`@write`·`@rm`·`@commit`. 종료 코드·출력·끝 트리(`.git` 제외, 내용 해시, 설치 기록은 JSON, `local.conf` 는 글)를 맞댄다. 사례가 0건이면 장치가 시작 전에 rc 1 이다 |
| `harness_ctx_cases.py`, `cases/stage7-r705.json` | 7단계 하네스 설정 반영과 압축 한도 기록 대조(R7-05, 설계 9.5절). 27사례: apply(다시·값 바꿈·`--json`·사용자 편집 LF/CRLF·비율 위반·Claude 창 범위·Claude 갈래 넷·Codex 캐시 없음·기본 모델 행·90% 초과·opencode 목록 실패·목록에 없는 모델·전역 설정 모델·깨진 opencode.jsonc·PATH 에 claude 만), 현황 셋, add-harness 둘, 수용 하나, 갱신 미리보기·쓰기. Python `pm_import.py` 로 만든 홈(all·claude)을 사례마다 두 판에 복사하고(Rust 는 설치 기록 schema 3) 같은 경로에서 돈다. 맞대는 칸: 종료 코드, 표준 출력·오류(현황은 `conf.ctx_budget`), 하네스 설정 파일 다섯·압축 한도 기록·local.conf 내용, 추적 설정 파일마다 어댑터 설정 기록의 증언 여부, 가짜 하네스 호출 기록(인자·작업 폴더·받은 줄·opencode 조회 환경). 사례·판마다 가짜 상태 폴더(`TWOWAY_FAKE_STATE`)를 따로 둔다. 출력 `하네스 설정 반영 대조: 사례 N개(…)` |
| `protocol_fake.py` | 전역 가짜 하네스(R7-05). `install(폴더)` 가 claude·codex·opencode 감싼 실행 파일(POSIX sh·Windows `.cmd`)을 만들고 그 파일이 이 파일을 부른다. 하네스 설정 반영의 모델 한도 조회(claude `--autocompact` 무턴 조회, codex `app-server --stdio`, opencode `OPENCODE_DISABLE_PROJECT_CONFIG=1` 의 `api GET /api/model --standalone`)에만 답하고 그 밖의 부름은 rc 91 이다(다른 묶음은 이전처럼 하네스 실패를 본다). 상태 폴더의 `<하네스>.mode`·`opencode.listing` 으로 갈래를 고르고 `calls.jsonl` 에 부름을 적는다 |
| `stage6_dist.py`, `cases/stage6_dist.json` | 6단계 `pm config upstream show\|set` 대조(R6-07 설계 20장, 사례 d01~d10). 홈은 Python `pm_import --new --harness codex` 에 판 고정을 둔 것이고, 옆에 git checkout·git 아닌 폴더·없는 자리를 둔다. 사례마다 홈 묶음 사본을 두 판에 하나씩 두고 Python 은 R3-05 구동기, Rust 는 `pm_drive -- --home <홈>` 으로 돈다. 준비 동작 `@drop-key`·`@rm`. 종료 코드·출력(사본 뿌리는 `{뿌리}`)·local.conf 바이트·판 고정 바이트·checkout 확인 git 호출 수(Unix, PATH 앞 git 감싸개)를 맞댄다. 규칙은 '판 기록'·'미룬 훅 세트 검사'(`rules.dist_outputs`, 아래 "R6-07 규칙" 절) |
| `import_cases.py`, `cases/stage6_import.json` | 6단계 `pm import`·`config add-harness`·`config apply` 대조(R6-05, 설계 10장). 사례(S1 새 홈, S2 `--into`, S4 하네스 추가와 반영)마다 빈 뿌리에서 Python `pm_import.py … --from <슬롯>`·홈 엔진 `pm_config.py`, Rust `pm --home <뿌리> import …`·`pm --home <홈> config …` 를 같은 자리에서 차례로 돈다. 준비 동작 `@repo`·`@bare`·`@write`·`@commit`. 종료 코드·출력·끝 상태(뿌리 아래 파일, `.git` 안은 `config`·`HEAD`, bare 저장소는 HEAD 트리 해시, 홈마다 `git status --porcelain`)를 맞댄다. 사례가 0건이면 장치가 시작 전에 rc 1 이다 |
| `githooks.py` | 7단계 git 훅 대조(R7-06 설계 12.2절). 두 판의 홈을 같은 절차(`pm_import.py --new`, `repo add code`, 슬롯, task 브랜치)로 따로 만들고, Rust 쪽은 Python 이 쓴 훅을 지운 뒤 `<홈>/.project_manager/bin/pm` 과 `pm config repo add code`·`pm board init` 으로 짧은 훅을 쓴다. 설계 측정 1 의 보호 push(P01~P18b, P20), release(R01~R03·R05~R08), commit(C01~C06b), PM 홈(H01, H05~H07) 사례를 실제 `git push`·`git commit` 으로 돌려 종료 코드, 표준 출력, 표준 오류(경로·시각 가림), `.local` 아래 바뀐 파일(보호 훅 폴더는 우회 기록만), 코드 원격 ref 와 홈 원격 ref 이름을 맞댄다. 출력 차이에는 기존 규칙만 그 조건에서 건다(홈 lint·init 의 '옮기지 않는 키'). 사례 0개면 rc 1 |
| `gen_yaml_cases.py` | `crates/pm-pycompat/tests/fixtures/yaml_cases.hex` 를 다시 만든다. `--flow` 는 흐름 꼴(`default_flow_style=True`, 키 차례 그대로) 사례를 `crates/pm-pycompat/tests/fixtures/yaml_flow_cases.hex` 로 쓴다(R5-02, 고정 난수 씨앗이라 같은 바이트) |
| `gen_round_form_cases.py` | `crates/pm-core/tests/fixtures/round_form_cases.hex` 를 다시 만든다 |
| `gen_conf_cases.py` | `crates/pm-infra/tests/fixtures/conf_cases.hex` 를 다시 만든다(local.conf·areas.md 읽기와 구표기 키 규칙의 Python 결과. 대상 함수마다 지나지 않은 줄 수를 찍는다. OS 오류 번호의 예외 이름 줄은 도는 OS(linux·windows) 몫만 새로 만들고 다른 OS 몫은 그대로 둔다) |
| `gen_conf_write_cases.py` | `crates/pm-infra/tests/fixtures/conf_write_cases.hex` 를 다시 만든다(설정 키 표·`_set_conf_keys`, local.conf 읽기와 init 쓰기, areas.md 행 더하기·칸 고치기·저장소별 읽기, 보호 목록 검사, origin 사용자 정보 판정, 검증 값 표기의 Python 결과, 묶음 16개). 키 표와 init 에서 `runtime.py` 를 뺀다(3단계 설계 P4). Python 판과 다르게 가는 입력과 Rust 에 꼴이 없는 입력은 파이썬으로만 돌려 수를 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 묶음이 0건이면 rc 1. 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_store_cases.py` | `crates/pm-infra/tests/fixtures/store_cases.hex` 를 다시 만든다(좌표 정규화, 대여 기록·세션 읽기, 개행, 머리말 글, canonical ID, 묶음 멤버, `ls-files --stage` 해석의 Python 결과. Python 판과 다르게 가는 입력은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 어느 OS 에서 만들어도 같은 바이트다) |
| `gen_rule_cases.py` | `crates/pm-core/tests/fixtures/rule_cases.hex` 를 다시 만든다(티켓·설계·묶음 순수 규칙의 Python 결과. 대상 함수마다 지나지 않은 줄 수를 찍는다) |
| `gen_drules_cases.py` | `crates/pm-core/tests/fixtures/drules_cases.hex` 를 다시 만든다(위임·종결 순수 규칙의 Python 결과, 묶음 13개: 상수, 묶음 이름, 플랫폼 명령, 채널, 프롬프트, 라운드 예산·회귀 기록, raw 첨부·세션 재사용·계약 경로, 범위 감시, 종결, diff 경로, 정체성, 설치, 계약 경로 무작위 글 1,200. Python 판과 다르게 가는 입력은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 묶음 이름을 `git check-ref-format --branch` 와 맞대며, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 0줄 묶음이면 rc 1. 어느 환경에서 만들어도 같은 바이트다) |
| `gen_regression_rule_cases.py` | `crates/pm-core/tests/fixtures/regression_rule_cases.hex` 를 다시 만든다(회귀·라이브 시험 기록 순수 판정 — stale 사유, green, 슬롯 상태 라벨, 결과 줄 읽기, 플랫폼 칸 판정, 라이브 시험 기록 확인, rev 비교의 Python 결과. 0줄 묶음은 실패) |
| `gen_review_cases.py` | `crates/pm-core/tests/fixtures/review_cases.hex` 를 다시 만든다(리뷰 기록 읽기의 Python 기록. 대상 함수마다 지나지 않은 줄을 찍는다). `--tickets <폴더>` 를 주면 리뷰 기록 묶음의 Python 쪽 기록을 쓴다(Rust 쪽은 `crates/pm-core/examples/review_records/`) |
| `gen_review_state_cases.py` | `crates/pm-core/tests/fixtures/review_state_cases.hex` 를 다시 만든다(리뷰 상태와 라운드 검증 판정의 Python 기록. 묶음 `tests` 는 Python 시험 6개 파일을 기록 장치와 함께 돌려 모은 입력, `branch` 는 손 입력, `rounds` 는 라운드 폴더. 대상 함수마다 지나지 않은 줄과 합계를 찍는다). `--tickets <폴더>` 를 주면 리뷰 상태 묶음의 Python 쪽 기록을 쓴다(Rust 쪽은 `crates/pm-core/examples/review_state_records/`) |
| `review_state_inputs.py` | `gen_review_state_cases.py` 가 pytest 에 싣는 기록 장치. 리뷰 상태 함수 10개를 감싸 들어간 (명세 글, 라운드)를 모은다 |
| `gen_rvrules_cases.py` | `crates/pm-core/tests/fixtures/rvrules_cases.hex` 를 다시 만든다(리뷰 계약·추가 리뷰어 규칙의 Python 결과, 묶음 11개: 긴 글 표, 상수, 안내 글, 예산·지문·셈, 판정·오염, 블록 요구·명세 고르기, 시험 계약, 머리 줄·빈 양식, 명세·라운드마다 상태 기록, 확인 절 합치기·블록 검증·해결 안내 글, finding ID 무작위 글 400. 입력은 손 입력, R2-07 자료의 명세·라운드, 기록 장치로 모은 Python 시험 131개의 호출이다. 기록 호출 가운데 이 기계 경로나 실제 보드 자료(`tests/fixtures/legacy_review_blocks_v1.json` 글, 전자우편 꼴)가 든 것은 싣지 않는다. Python 판과 다르게 가는 입력은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 0줄 묶음이나 지나지 않은 줄이 있으면 rc 1. 어느 환경에서 만들어도 같은 바이트다) |
| `rvrules_inputs.py` | `gen_rvrules_cases.py` 가 pytest 에 싣는 기록 장치. 리뷰 계약·추가 리뷰어 규칙 함수 29개를 감싸 들어간 인자를 모은다 |
| `drecords_write.py` | Python 판 위임·리뷰·회귀 기록 구동기(Rust 쪽은 `crates/pm-infra/examples/drecords_write.rs`, 하는 일과 출력이 같다). `<일> --tools <엔진 tools 폴더> --out <폴더> [--role <역할>]`. 일은 `write`(빈 홈에 raw 기록·리뷰 라운드 기록·라운드 파일·회귀 기록·log 쓰기와 판정), `observe`(장치가 만든 저장소·홈을 읽기만 하는 git 관측), `concurrent`(라운드 순번 예약 25번과 raw 시작 15번), `rewrite`(그 홈 `.local` 기록을 잠금 안에서 다시 쓰기)다. 첫 줄은 `pid <n>`, 단계마다 `<이름>: ok`·`<이름>: 오류 <종류>`, 값은 `<이름> = <JSON>`. 시각은 고정 시계 T0·T1(엔진 모듈의 `datetime` 을 바꿔 끼운다) |
| `dexec_drive.py` | 위임 시도 한 번(R4-06) 대조. `fake <하네스> <상태 폴더> …` 는 가짜 하네스(감싼 `sh`·`.cmd` 가 부른다. 상태 폴더의 `mode` 로 동작을 고르고 인자·받은 환경 키 이름·입력 본문을 `calls.jsonl` 에 남긴다. 환경 값은 적지 않는다), `attempt <엔진 tools 폴더> <홈> <하네스> <모델> <역할> <작업 폴더> <시간 상한> <재개 id\|-> <티켓\|->` 는 Python 판 `_execute_attempt` 한 번(Rust 쪽은 `crates/pm-infra/examples/dexec_drive.rs`, 출력 JSON 꼴이 같다). `compare_dexec` 가 사례 20개를 두 판에 돌리고 정규화를 이 파일 한 곳에서 한다 |
| `reviewer_drive.py` | 추가 리뷰어 바탕(R4-07) 대조. `fake <하네스> <상태 폴더> …` 는 가짜 하네스(감싼 `sh`·`.cmd` 가 부른다. 상태 폴더의 `mode` 로 동작을 고르고 인자·받은 환경 키 이름·입력 길이와 요약 값을 `calls.jsonl` 에 남긴다. 환경 값은 적지 않는다), `diff <엔진 tools 폴더> <저장소> <base> <경로…>`·`scope <엔진 tools 폴더> <PM 홈> <엔진 저장소> <base> <티켓 0\|1> <경로…>`·`run <엔진 tools 폴더> <PM 홈> <작업 폴더> <하네스> <벽시계> <무진행\|-> <before\|none>` 는 Python 판 한 번(Rust 쪽은 `crates/pm-infra/examples/reviewer_drive.rs`, 출력 JSON 꼴이 같다). `compare_reviewer` 가 사례 31개를 두 판에 돌리고 정규화를 이 파일 한 곳에서 한다 |
| `dprep_drive.py` | 위임 사본 준비·돌려받기·조회·놓기(R4-08) 대조. `<엔진 tools 폴더> --home <홈> --bundle <묶음> --out <결과 파일>` 은 Python 판 구동기(엔진 함수를 직접 부른다. Rust 쪽은 `crates/pm-infra/examples/dprep_drive.rs`, 단계 목록과 줄 꼴이 같다). `make_home` 이 두 판의 홈(PM 홈 git, board git, 코드 bare 와 슬롯 `work/code_1`)을 같은 명령으로 따로 만들고, `compare_dprep` 가 묶음 6개를 돌리고 정규화(홈 경로, run_id, 커밋 해시, UTC 시각, 사본 목록·슬롯 상태 줄 차례)를 이 파일 한 곳에서 한다 |
| `guard_drive.py`, `gen_guard_cases.py`, `cases/guard.json` | 도구 호출 가드 판정(R7-02) 대조. `<엔진 tools 폴더> --home <홈> --cases <사례 파일> --out <결과 파일>` 은 Python 판 구동기(판정 함수를 직접 부른다. Rust 쪽은 `crates/pm-infra/examples/guard_drive.rs`, 줄 꼴이 같다). `gen_guard_cases.py` 가 사례 파일을 다시 만들고(`--check` 는 바이트 비교), 두 판이 다르게 가는 입력(엔진 호출 판정, 부트스트랩 호출 꼴, 판정을 얻지 못하는 실패, 괄호 묶음 속 파괴 명령)은 넣지 않는다. `compare_guard_drive` 가 두 쪽 폴더에 홈 A 덧붙임(기록 밖 worktree, 홈 밖 저장소, 교차 경로 파일, alias, task 행 둘)을 따로 만들고, 사례마다 판정 JSON·허용 목록·거절 글과 허용 기록 이름·바이트를 맞댄다. 기록 이름은 내용에서 다시 셈한 sha256 과 같을 때만 가리고 홈 경로를 가린다 |
| `delegate_run_cases.py`, `fake_harness.py`, `cases/stage4-r409.json` | 위임 실행과 범위 감시(R4-09) 대조. 사례마다 같은 경로에 새 홈(`dprep_drive.make_home` 꼴 + 엔진 Python 판 사본)을 한 판씩 만들어 `pm_delegate.py <평면 인자>` 와 `pm delegate <평면 인자>` 를 같은 가짜 하네스(Rust 예제 `crates/pm-cli/examples/fake_harness.rs`, 감싼 실행 파일은 `fake_harness.install`)로 돌린다. 종료 코드, 표준 출력·오류, 가짜 하네스 호출, raw 기록 행, 위임 라운드 기록, board 라운드와 커밋 제목, 슬롯 상태·HEAD, 남은 프로세스 수를 맞대고, 출력 차이는 기존 규칙(3·4)만으로 설명한다 |
| `finrec_drive.py`, `finrec_cases.py` | 완료 기록(R4-12) 대조. `finrec_drive.py <엔진 tools 폴더> --home <홈> --tree <코드 트리> --cluster <묶음> --task <task> --ticket <T> --action <preflight\|plans\|run\|run-dry> --out <결과 파일>` 은 Python 판 구동기(`TicketFinisher` 를 직접 부른다. Rust 쪽은 `crates/pm-cli/examples/finrec_drive.rs`, 인자와 결과 꼴이 같다). `finrec_cases.py` 가 사례 17개(F01~F17)마다 두 판의 홈(분리 구성은 board git·PM 홈 저장소·대여 슬롯 `work/code_1`, 임베디드 구성은 홈이 코드 트리)을 같은 명령으로 따로 만들고, 동작마다의 결과와 끝 상태(티켓, log, 저장소마다 상태·index, board HEAD 제목)를 정규화(홈 경로, 커밋 해시, `completed_at`)해 맞댄다. 사례 이름의 조건 표시이 출력에 없으면 차이로 센다 |
| `close_cases.py` | 묶음 종결(R4-13) 대조. 사례 46개마다 두 판의 홈(board git·원격 bare, PM 홈 저장소, 공용 bare `.repos/code.git` 과 작업 트리 둘 `work/code_1`(묶음 브랜치)·`work/code_2`(통합 브랜치), 티켓 둘의 묶음 `C-rc`, 라운드, 검증 값 `command: exit 0`)을 같은 방법으로 따로 만들고, Python `ticket_finish.py` 와 Rust `pm --home <홈> finish` 를 단계(꾸미기 뒤 실행) 차례로 돈다. 커밋 작성자·시각을 고정해 코드 커밋은 해시까지 같다. 단계마다 종료 코드·표준 출력·표준 오류(사례 폴더 경로를 `{W}` 로)와 끝 상태(board 티켓·묶음 기록 바이트, log, 저장소 넷의 상태·index·진행 중 표지·HEAD, board·PM 홈·코드의 새 커밋 메시지·부모·바뀐 경로, 코드 커밋 트리)를 `rules.explain_close` 로 판정한다 |
| `delegate_sub_cases.py`, `channel_drive.py`, `cases/stage4-r410.json` | 위임 하위 명령과 설정 조회(R4-10) 대조. 시나리오마다 같은 경로에 새 홈(`dprep_drive.make_home` 꼴 + 엔진 Python 판 사본)을 한 판씩 만들어 `pm_delegate.py`·`pm_config.py <하위 명령>` 과 `pm delegate`·`pm config <하위 명령>` 을 단계 차례로 돌린다. 단계마다 종료 코드, 표준 출력·오류, board 라운드 파일, 위임 라운드 기록, raw 기록, 열린 명세, board 커밋 제목, 리뷰 프롬프트 파일, 가짜 모델 목록 조회기 호출을 맞대고 출력 차이는 기존 규칙(3·4)만으로 설명한다. 다른 동작(D5 기계 줄 `verify_missing`, R4-03 기록 파일 원인 줄, R4-08 다시 돌려받기 글)이 드러나는 단계는 돌리되 비교하지 않는다(사례 파일의 `exclude`). 채널 판정 대조는 같은 입력(설정 변형 × 하네스 × 역할 × 등급, 카드 변형, 이상한 입력)으로 Python `channel_drive.py` 와 Rust 예제 `crates/pm-infra/examples/channel_drive.rs` 가 `decide` 를 불러 결과 줄을 바이트로 맞춘다 |
| `reviewer_cmd_cases.py`, `reviewer_cmd_drive.py` | 추가 리뷰어 명령(R4-11) 대조. 사례마다 같은 경로에 새 홈(`dprep_drive.make_home` 꼴)을 한 판씩 만들어 Python 판은 `reviewer_cmd_drive.py <엔진 tools 폴더> <홈> -- <인자>`(엔진 모듈을 불러 `clock.now_utc` 와 라운드 파일 머리 날짜를 `PM_DRIVE_NOW` 로 고정, 인자 해석 오류 글의 프로그램 이름은 `additional_reviewer.py`), Rust 판은 `pm_drive -- --home <홈> additional-reviewer <인자>` 로 같은 가짜 하네스에 돌린다. 종료 코드, 표준 출력·오류, `review_rounds.json`, 남은 must-fix 표시 파일, board 라운드 파일 이름과 바이트, board 커밋 제목, raw 기록 행과 raw 파일 바이트, 가짜 하네스 호출(인자, 작업 폴더 이름, 환경 키 이름, 표준 입력 길이, 모드)을 맞대고, 출력 차이는 사례가 적은 규칙(인자 해석 오류 문구, 엔진 오류 줄)만으로 설명한다. 리뷰 집계 티켓 항목 값이 객체가 아닌 사례(D19)만 종료 코드와 상태가 갈리는 전용 규칙(`rules.py` 의 `RULE_REVIEW_TICKET_ENTRY_NOT_OBJECT`·`explain_review_ticket_entry_not_object`)(Python 은 빈 항목으로 읽어 한 번 부름, Rust 는 호출 0·기록 그대로·형식 오류 한 줄)을 그 조건이 모두 맞을 때 건다. 사례마다 조건 글이 Rust 출력에 있어야 하고, 첫 같음 `run` 사례의 Rust 결과를 칸마다 바꿔 판정이 다름을 내는지(민감도) 본다 |
| `hook_channel_cases.py`, `gen_hook_channel_cases.py` | 위임 채널 훅과 Codex 관측(R7-03) 대조. `hook_channel_cases.py` 는 두 쪽 폴더에 같은 꼴의 홈을 따로 만들고(py 홈에만 엔진 사본) 사례 136개(Claude 훅 53, decide 20, Codex PreToolUse 44, SubagentStart 7, 돌리기·줄이기 10, 짝 2)마다 같은 `local.conf`·카드·관측 폴더 상태를 놓은 뒤 Python 진입 파일 `delegate_channel_guard.py` 와 Rust 예제 `crates/pm-infra/examples/hook_channel_drive.rs` 를 같은 인자·표준 입력으로 돌려 종료 코드, 표준 출력, 표준 오류, 관측 폴더(정렬한 이름, 크기, Unix 모드, 줄)를 맞댄다. 홈 경로는 `{홈}`, 이 실행이 돌린 파일 이름의 `<19자리 ns>.<pid>` 는 두 판 모두 `<ns>.<pid>` 로 바꾼다. 차이 설명은 기존 규칙만 쓴다(표준 오류의 엔진 오류 줄, 관측 줄 `recorded_at` 이 두 판 모두 `+00:00` 초 꼴이고 10초 안일 때만 기록 시각). Python 판과 다른 동작 D1~D6 과 R7-07 이 받는 인자 해석 사례, 권한 바꾸기 사례는 넣지 않는다. `gen_hook_channel_cases.py` 는 `crates/pm-infra/tests/fixtures/hook_channel_cases.hex` 를 다시 만든다(`--out <파일>`, 묶음 7개: 에이전트 이름 정규화, 두 OS 절대경로, 두 OS cwd 채우기, 관측 글 자르기, 역할 칸, Codex 응답 여섯 꼴, 시각을 고정한 관측 줄. 다시 만들면 같은 바이트) |
| `gen_hook_set_py_lines.py` | 훅 세트 검사 출력 틀의 Python 바이트(R7-09). Python 판의 소견 만들기와 출력 함수(`_report_hook_set_findings`, `_print_adapter_hook_set_finding`)를 고정 소견으로 돌리고 `update_cmd.py` 의 막는 문 원문을 `ast` 로 읽어 `crates/pm-infra/tests/data/hook_set_py_lines.txt` 를 다시 만든다(`--out <파일>`, 묶음 다섯: check, update, update-dry-run, block-after-apply, block-no-change. 다시 만들면 같은 바이트) |
| `hook_cases.py` | 하네스 훅 진입(R7-07) 대조. 묶음 여섯(Claude git-check·delegate-channel·ctx·statusline, Codex 이벤트·기능 표, OpenCode `board hook-tool`·`hook-context`·`git-grant`·`decide`·`judge-recall`)마다 홈 A 를 새로 만들고 Python 단계를 차례로 돌린 뒤 같은 절대경로에 복사본을 되돌려 Rust 단계(`pm --home <홈> hook …`·`pm board …`)를 같은 차례로 돌린다. Python 쪽은 어댑터 `.py` 를 이 해석기로 직접 부르고, HOME 은 작업 폴더 안 빈 폴더, `PM_` 변수는 뺀다. 단계마다 종료 코드·표준 출력·표준 오류를, 묶음 끝에 홈 파일 트리(`.git`·`.repos` 밖)를 맞댄다. 차이 설명은 Python 출력의 명령 표기(`rules.hook_python_notation`), 판정 실패 사유(`rules.explain_no_verdict`, 새 규칙), 그 밖 `rules.explain`, 끝 트리의 기록 시각(`rules.hook_python_tree`, 관측 줄 시각과 implicit 경계 id)이다. Rust 만의 동작(D1·D2 깨진 입력, D4 부작용 실패, D7 camelCase, 상대 `--cwd`)은 넣지 않는다(cargo 시험 `crates/pm-cli/tests/hook_cli.rs`). 묶음마다 첫 단계와 끝 트리의 Rust 값을 바꿔 다름으로 잡히는지 본다. 혼자 돌리기: `python3 -B hook_cases.py --out <없는 폴더> [묶음…]` |
| `record_rewrite.py` | Python 판 기록 다시 쓰기(Rust 쪽은 `crates/pm-infra/examples/record_rewrite.rs`, 하는 일과 출력이 같다). 대여 기록 잠금 안에서 `leases`·`tasks` 를, task 마다 할 일 잠금 안에서 할 일 문서를 읽어 그대로 다시 쓴다 |
| `clock_read.py` | Python 판 시각 글(Rust 쪽은 `crates/pm-infra/examples/clock_read.rs`, 형식이 같다). 표준 입력의 순간마다 현지 시각, 현지 날짜, UTC 시각, UTC 8자리 |
| `gen_json_cases.py` | `crates/pm-pycompat/tests/fixtures/json_dump_cases.txt` 를 다시 만든다(`json.dumps(ensure_ascii=False[, indent=2])` 두 꼴의 Python 결과. 값 종류, 글 escape, 겹침, 키 순서, 실수 표기(17자리 반올림 경계 포함), 큰 정수. 빈 묶음이 있으면 실패로 끝난다. 어느 OS 에서 만들어도 같은 바이트다) |
| `gen_record_cases.py` | `crates/pm-infra/tests/fixtures/record_cases.txt` 를 다시 만든다(대여 기록 다시 쓰기, 할 일 문서, task 이름, 슬롯 번호, 시각 글의 Python 결과. Python 판과 다르게 가는 입력은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 자료에 이 PC 의 경로가 들어가면 실패로 끝난다. 어느 OS 에서 만들어도 같은 바이트다) |
| `handoff.py`, `cases/handoff.json` | `pm handoff` 대조(T-1139 설계 20장). 작업 폴더 안 `handoff/` 에 홈 B 를 만들고 board 와 홈을 커밋해 떠 둔 뒤, 사례 26개(H01~H26: 미리보기·실제·같은 차수·순환, 시간대 `XXX-14`·`XXX+11`, 정체성 셋, 미등록·보관, 해석 오류, 확인 값, PM 홈·슬롯·많은 변경·board 변경, 출하 변경, 검증 기록, raw, 긴 log·pm_state, 대시보드 다른 절, 슬롯 둘·보유 0, 미push, CRLF log, codex 표기)마다 떠 둔 폴더를 같은 절대 경로에 되놓고 준비 동작(`prep`, 한 번) 뒤 Python 판(`pm_handoff.py`)과 Rust 판(`pm --home <홈> handoff`)을 차례로 돈다. 기본 `TZ=KST-9`, 준비 커밋은 고정 이름·시각. 미리보기가 아닌 실행 앞에서는 앞 기록(준비 동작이나 앞 실행)이 끝난 시각의 초가 바뀔 때까지만 기다린다(상태 다시 기록 줄이 `recorded_at` 초를 견준다). 실행마다 그 실행의 환경으로 현지 날짜를 Python 실행 직전과 Rust 실행 직후에 잰다(규칙 '현지 날짜'). 실행마다 종료 코드·출력과 끝 상태(log, 대시보드, 대여 기록, task 마다 pm_state, `.local` 잠금 파일 이름)를 맞댄다. 규칙 '명령 표기'·'현지 날짜'·'기록 시각'(아래 "핸드오프 규칙" 절)과 인자 해석 오류 문구. 출력 줄 `핸드오프 대조: 사례 N개(같음 S, 규칙으로 설명 K)`(S·K 는 실행 수), 실행이 0건이면 0건 묶음이다. `python3 tools/twoway/handoff.py --work <없는 폴더>` 는 이 묶음만 돈다(빌드한 `target/release/pm` 이 있어야 한다). 15장의 다른 동작(D1~D7, D9~D14, D16~D18)과 git 실패는 넣지 않는다(cargo 시험이 본다) |
| `logadr.py`, `cases/logadr.json` | 5단계 `pm log`·`pm adr`·`pm domain`·`pm board verified-at-repin` 대조(R5-02 설계 13.1절). 작업 폴더 안 `logadr/` 에 홈 A 를 만들고 커밋해 떠 둔 뒤, 사례(log L01~L49, adr A04~A45, 모순 lint C01~C10, domain D01~D28, 재핀 V01~V14 가운데 같은 동작인 것)마다 떠 둔 폴더를 같은 절대 경로에 되놓고 준비 동작(`prep`, 한 번) 뒤 Python 판(`pm_log.py`·`pm_adr.py new`·`contradiction_lint.py`·`domain.py`·`board.py verified-at-repin`)과 Rust 판(`pm --home <홈> …`)을 차례로 돈다. 기본 `TZ=KST-9`, 사례 다섯은 `XXX-14`(UTC+14)이고 같은 사례를 `XXX+11`(UTC-11)로 한 번 더 둔다(서울과 날짜가 갈리는 시각이 둘이 겹치지 않아 어느 시각에 돌려도 하나는 갈린다). 준비 커밋은 고정 이름·시각. 종료 코드·표준 출력·오류와 사례 폴더 아래 모든 파일의 바이트(`.git` 안 제외, `.local/log.lock` 포함)를 맞댄다. 규칙 '명령 표기'·'현지 날짜'(아래 "log·adr·domain 규칙" 절)·인자 해석 오류 문구·엔진 오류 줄. 처음 같음 판정 사례의 Rust 값을 사본에서 하나씩 망가뜨려(종료 코드, 표준 출력, 표준 오류, 파일 바이트, 파일 더함) 차이로 잡히는지 본다(비교 감도). 출력 줄 `log·adr·domain 대조: 사례 N개(같음 S, 규칙으로 설명 K), 비교 감도 5항목`. `python3 tools/twoway/logadr.py --work <없는 폴더>` 는 이 묶음만 돈다(빌드한 `target/release/pm` 이 있어야 한다). 다른 동작 30곳(R5-02 설계 10장 1~26과 수정 라운드의 27~30)은 넣지 않는다(cargo 시험이 본다) |
| `doc_freshness.py` | Python 판 문서 검사 함수 넷(`lint_domain`, `lint_architecture_freshness`, `lint_status_freshness`, `lint_domain_freshness`)을 board `lint` 차례로 부른 finding 글(Rust 쪽은 `crates/pm-infra/examples/doc_freshness.rs`, 형식이 같다). 경고는 `이름: 글` 한 줄로 찍고, git 호출 수와 걸린 시간을 수 파일에 적는다 |
| `doc_home.py` | 문서 신선도 사례의 홈: 생성 홈 D(`pm_import --new` 뒤 domain 페이지 33장·현재-진실 문서·manifest 항목을 덧씌우고 뿌리를 git 저장소로 만듦, upstream `D-upstream` 은 fast-import 이력 약 600커밋), 실패 홈 둘(정수 제목 페이지, 목록 머리말 architecture.md), 실제 홈 사본의 뿌리를 저장소로 만드는 단계(`ls-files` 로 받은 추적 목록만 커밋하고 upstream 은 `clone --shared --no-checkout` 뒤 원격을 지움). Windows 에서는 Git for Windows 가 받지 않는 이름(`?`, 역사선)을 upstream 이력에서 뺀다 |
| `gen_doc_rules_cases.py` | `crates/pm-core/tests/fixtures/doc_rules_cases.hex` 를 다시 만든다(covers 글롭, 날짜, 본문 이력 lead-in, coverage 산문, manifest 줄, 고정 커밋 사유, `repo:` 사유, upstream 분류, `~` 펼치기의 Python 결과, 묶음 25개). 대상 함수마다 지나지 않은 줄 수와 합계를 찍고, 입력에 정해 둔 글자 집합 밖 글자가 있거나 묶음이 0건이면 실패로 끝난다. `--check` 는 다시 만들어 저장소 자료와 바이트로 견준다. 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_git_pathspec_cases.py` | `crates/pm-core/tests/fixtures/git_pathspec_cases.hex` 를 다시 만든다(실제 git 의 `:(glob)`·`:(literal)` 경로 조건 맞추기 답, 묶음 5개). `--check` 는 바이트 비교. Linux 전용(Windows 의 대괄호·역사선 뜻이 달라 Windows 에서는 거절하고 끝난다) |
| `lint_cases.py` | lint 손상 묶음(생성 홈 A·B 에 설계 표 12-2 의 내용을 넣고 `lint`, `lint --blocking`, `refresh`, UTF-8 아닌 local.conf 뒤 `lint`. Python 출력에 표의 종류가 하나라도 없으면 0건 묶음)과 `rglob` 순서 사례(폴더 이름 `x.md`, 심볼릭 링크 폴더, 3단 하위 폴더, 대문자 `.MD` 를 섞은 나무를 Python `Path.rglob("*.md")` 와 Rust 예제 `rglob_order` 로 맞댐) |
| `gen_lint_rules_cases.py` | `crates/pm-core/tests/fixtures/lint_rules_cases.hex` 를 다시 만든다(lint 순수 판정의 Python 결과, 묶음 25개: 권고 종류 표, 호출 표기 표, 순환, 의존, 소유 잔존, 구 역할 절, 링크 조각, 앞 숫자, scaffold 출처, wikilink·불안정 참조 모으기, status, id 목록, ADR 작성자 꼴, ADR 수명·작성자, scope, 위임 모델, 설정 주석 재진술, 어댑터 drift, render 토큰, 호출 표기 렌더, 등록부 중복, Codex 관측, `cmd_lint` 출력). 파일을 읽는 Python 함수는 그 자리를 입력 값으로 바꿔 끼운다. 대상 함수마다 지나지 않은 줄 수와 합계를 찍고 0 이 아니면 rc 1. 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_lint_home_cases.py` | `crates/pm-infra/tests/fixtures/lint_home_cases.hex` 를 다시 만든다(파일을 읽는 lint 검사 23개와 `lint_tickets` 전체를 홈 10개(손상, 깨끗, 경고 다시 내기, UTF-8 아닌 티켓, board 분리, 빈 홈, render 면제, 토큰 꼴 소스 트리, render 둘째, render 탈출 링크)에서 돌린 Python 결과. 홈 절대 경로는 `{홈}`, YAML 오류 경고의 괄호 안은 `YAML 오류`). 옮기지 않는 줄은 까닭과 함께 빼고 지나지 않은 줄이 0 이 아니면 rc 1. Linux 에서 만든다(경로 글이 OS 표기) |
| `gen_git_history_cases.py` | `crates/pm-core/tests/fixtures/git_history_cases.hex` 를 다시 만든다(무작위 저장소 24개의 일괄 조회 이력 출력 전체와 범위·날짜·부모별 바뀐 잎에 대한 git 의 답, 묶음 5개). 이력 인자는 Rust `doc_git::HISTORY_ARGS` 와 같다. 범위 답이 한쪽뿐이거나 분포가 0 이면 실패로 끝난다. `--check` 는 바이트 비교. Linux 전용 |
| `gen_hrun_cases.py` | `crates/pm-infra/tests/fixtures/hrun_cases.hex` 를 다시 만든다(하네스 실행 바탕의 Python 결과, 묶음 14개: 명령 줄 쪼개기(무작위 글 1,000 포함), 하네스 명령 줄, 역할 설정, 세션 재사용, 하네스 출력 읽기, codex·opencode·claude 판독, 모델 목록 판독과 조회 뒤 판정, 시간 값, 프로필, 예산, 부분 출력, 가짜 시계·대본 프로세스로 돈 감시 시나리오). Python 판과 다르게 가는 입력은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다(옮기지 않는 갈래의 줄은 `NOT_PORTED` 로 뺀다). 묶음이 0건이면 rc 1. 실제 하네스를 부르지 않으며 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_fill_cases.py` | `crates/pm-infra/tests/fixtures/fill_cases.hex` 를 다시 만든다(자리 표시 치환과 자유서술 채우기 R6-04 의 Python 결과, 묶음 18개: 치환 제외, 치환 지도, 치환(출하 파일은 sha256), TODO 표시, 자유서술 토큰 판정, opencode 모델 고르기, 그리기 채널, playbook 스텁, 채우기 프롬프트, 실행 argv, 자동 채우기 켜기 값, 채우기 하네스 고르기, 모델 번호 입력, 상한 줄, 실행 끝 가르기, 호출층 상한 안내, 결과 줄, 안내 줄·다시 그리기 문맥). `fill_parity.rs` 가 읽는다. 엔진 사본(`.project_manager/tools/`)은 Rust 판이 싣지 않아 출하 파일 입력에서 뺀다. Python 판과 다르게 가는 입력(설계 6장 D1~D6·D12·D15)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다(옮기지 않는 갈래의 줄은 `NOT_PORTED` 로 뺀다). D16(결과 줄 실패 메모와 stall raw 머리의 "(fail-soft)")은 Python 글에서 그 낱말 한 곳만 뺀 바이트로 맞대고 그 꼴이 없으면 rc 1. 0줄 묶음이나 지나지 않은 줄이 있으면 rc 1. `--check` 는 바이트 비교, `--out <경로>` 로 다른 곳에 쓸 수 있다. 환경 변수는 이름만 잠깐 바꿨다 되돌리며 실제 하네스를 부르지 않으며 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_dexec_cases.py` | `crates/pm-infra/tests/fixtures/dexec_cases.hex` 를 다시 만든다(위임 시도 바탕의 Python 결과, 묶음 9개: 안내 명령 렌더, 자식 환경 키 이름, 실패 분류·재개 판정, 감시 실패를 결과로 바꾸기, 위임 설정 해소, raw 머리(`# at:` 뺌), 실행 예산, 하네스 argv 와 git 을 부르지 않는 메타데이터 판정, 읽기 역할 안내 글). result·note 묶음은 crate 안 단위 시험이, 나머지는 `dexec_parity.rs` 가 읽는다. Python 판과 다르게 가는 입력(D1·D2·D6·D7)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 묶음이 0건이면 rc 1. `--out <경로>` 로 다른 곳에 쓸 수 있고 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_reviewer_cases.py` | `crates/pm-infra/tests/fixtures/reviewer_cases.hex` 를 다시 만든다(추가 리뷰어 바탕의 Python 결과, 묶음 8개: 대상 해소, 실행 설정, raw 감사 머리, 감시 실패를 결과 글로 바꾸기, 호출층 상한 안내, diff 단계 표, 해소 tuple 글, 프롬프트 조립). outtext 묶음은 crate 안 단위 시험이, 나머지는 `reviewer_parity.rs` 가 읽는다. Python 판과 다르게 가는 입력(설계 10장 D5·D8·D10·D12, R4-05 D12 깨진 하네스 시간 키)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고, 대상 함수마다 지나지 않은 줄 수와 합계를 찍는다. 묶음이 0건이면 rc 1. `--out <경로>` 로 다른 곳에 쓸 수 있고 어느 OS 에서 만들어도 같은 바이트다 |
| `gen_shell_cases.py`, `shell_inputs.py`, `cases/shell_commands.json` | `crates/pm-core/tests/fixtures/shell_cases.hex` 를 다시 만든다(셸·git 명령 판정 규칙 R7-01 의 Python 결과, 묶음 24개: 명령 × 문법 셋의 판독 합본, 같은 합본의 Windows 경로 이름판, 낱말 나누기 설정 다섯 × 무작위 글 600, `fnmatchcase` 무작위 2,000쌍, 드라이브 꼴, 미확장 변수, 이음 판정, 삭제 형태·보호 대상·삭제 호출, 판독 합치기, git 인자·줄임·pathspec·형태 10·슬롯 쓰기, 거부 경우·멈춤 글·허용 위조·도구 입력 글·판정 합치기, 세션 task, 훅 입력 형·셸 값). 표본은 `--collect` 가 `cases/shell_commands.json` 에 고정한다(손 표본 `shell_inputs.HAND`, 출하 문서의 git·삭제·cd·pm 명령 줄, 기록 장치 `shell_inputs.py` 로 Python 시험 7개 파일에서 모은 입력. 시험 임시 폴더는 `/t`, 저장소 뿌리는 `/r` 로 바꾸고 이 기계의 경로가 남은 입력은 뺀다). Rust 판이 다르게 가는 입력(설계 D2·D4·D6·D7·D8, 좁은 D5(간접 글에서 git 바로 뒤 삭제 낱말), find 의 삭제 동작 뒤 이름 식 `F2`, PM 확인 2 의 이름)은 파이썬으로만 돌려 묶음마다 수를 찍는다. D4·D5·D8·F2 로만 빠진 판독은 앞 다섯 칸(heredoc·줄 이음·앞 거르기)만 `shell_read_head` 줄로 싣는다. 까닭: 그 입력은 판독이 Python 판과 일부러 달라 같은 값을 기대할 수 없고, 같은 입력은 Rust 단위 시험이 Rust 기대값으로 덮는다. `--check` 는 바이트 비교, 지나지 않은 줄이 0 이 아니거나 0줄 묶음이면 rc 1. Linux 전용 |

## 홈

| 이름 | 만드는 법 |
|---|---|
| A | `pm_import.py --new --harness all` 뒤 Python 판 명령으로 코드 저장소 등록, 슬롯, task, 티켓 6개와 상태(open 2, claimed 2, blocked 1, discarded 1) |
| B | `pm_import.py --new --harness codex --board-submodule` 로 보드 git 을 분리한 홈. 초안 본문을 채우고 묶음 기록을 만든 뒤 promote, 상태는 A 와 같다 |
| S | B 의 대조 뒤 B 위에 끝난 티켓·다른 사용자 claim(보드 git 커밋, 원격보다 1 앞섬)과 커밋하지 않는 손상 파일 5개, 이름 규칙을 어긴 라운드 파일 1개를 덧씌운 홈. 막힌 티켓의 rounds 폴더에 그 홈 엔진으로 만든 라운드 파일 3개(`01-architect.md` 빈 양식 그대로, `02-developer.md` 산출 한 줄, `03-code-reviewer.md` must-fix finding 하나의 판 3 블록)도 커밋하지 않고 둔다 |
| real | `--real-home` 을 줄 때만. 보드 git 의 원격은 작업 폴더 안 bare 로 바꾼다 |

A 를 만든 직후 설치 결과에 Rust 쪽 경로(`Cargo.*`, `rust-toolchain.toml`, `crates/`, `tools/twoway/`,
`.github/workflows/rust.yml`)와 `.rs` 파일이 없는지 확인한다(출하 확인).

## 사례 묶음

| 묶음 | 내용 |
|---|---|
| 목록·조회 | `list` 37개, 홈의 티켓마다 `show`, 이상한 ID 8개. 현재 폴더 = 홈, Rust 판은 위로 찾기로 홈을 정한다 |
| 인자 | 해석 오류 10개와 해석은 되지만 갈리기 쉬운 8개(홈마다 18) |
| 홈 찾기 | 현재 폴더 = 작업 폴더(Rust 판만 `--home <홈>`) 2개, `<홈>/.project_manager/tools/pm_engine` 1개, `<홈>/work/code_1` 1개(그 폴더가 있는 홈만). Python 판은 언제나 홈의 `board.py` 를 절대 경로로 부른다 |
| 닫힌 표준 출력 | 읽는 쪽을 먼저 닫은 파이프를 표준 출력으로 주고 종료 코드와 표준 오류만 비교한다(홈마다 2) |
| PowerShell | Windows 에서만, 생성 홈 A·B·S. 두 판 모두 PowerShell 5.1 을 거쳐 돌리고 `PYTHONUTF8`·`PYTHONIOENCODING` 을 뺀다. 종료 코드, 표준 출력 줄, 표준 오류 줄(규칙 2·3 적용)을 비교한다 |
| 리뷰 기록 | 홈마다(A, B, S, real) tickets 아래 `.md` 전부. 블록 읽기·행 해석·판정을 두 판이 같은 기록 꼴(JSON 한 줄)로 적어 파일마다 비교한다(사례 이름 `리뷰 기록: <상대 경로>`). 기록 줄 수가 다르면 그 자리에서 실패로 끝난다 |
| 리뷰 상태 | 홈 S 와 real 에서만. 라운드가 있고 읽기 오류가 없는 티켓마다 리뷰 요약, 수락한 지적, 선언 수집, 남은 리뷰 건수, 완료 판정 사유, pm-verified 증거를 두 판이 같은 기록 꼴로 적어 비교한다(사례 이름 `리뷰 상태: <상대 경로>`). S 는 덧씌우기 때 open 티켓(`issued[5]`)에 라운드 9개, done 티켓(`issued[3]`)에 라운드 3개와 두 티켓 파일 끝의 판정·확인 블록을 커밋하지 않고 더하고, 요약 줄 종류 열 가지가 모두 나오는지 확인한다. 기록 줄 수가 다르면 그 자리에서 실패로 끝난다 |
| 머리말 왕복(CRLF) | 홈마다 1건. 보드 폴더의 `.md` 를 줄 끝 CRLF 로 바꿔 작업 폴더에 복사하고 머리말 왕복과 같은 방법으로 두 판의 결과 트리를 바이트로 비교한다 |
| 설정·등록부 쓰기 | 홈마다 1건. 그 홈의 `.project_manager`(맨 위 `tools` 뺌)를 두 벌 복사해 두 판(`conf_write.py` 와 `conf_write` 예제)이 같은 쓰기를 하고 찍은 글이 바이트로 같아야 한다. Python 쪽 글에서 규칙 12(Rust 판은 `runtime.py` 를 쓰지 않는다)의 `runtime.py=twoway-runtime` 줄만 빼고 비교하고 뺀 줄 수를 행 요약에 적는다 |
| 대여 기록 읽기 | 홈마다 1건. 두 판(`lease_read.py` 와 `lease_read` 예제)이 그 홈의 `worktree-leases.json` 을 읽은 결과 글이 바이트로 같아야 한다 |
| 기록 다시 쓰기 | 홈마다 1건. 그 홈의 `worktree-leases.json` 과 `tasks/*/todo.json` 을 작업 폴더의 사본 홈 둘(py, rs)에 복사하고 두 판(`record_rewrite.py` 와 `record_rewrite` 예제)이 읽어 그대로 다시 쓴 뒤 출력 줄, `.local` 파일 목록(잠금 파일 포함), 기록 파일 바이트를 비교한다. 비교한 기록 파일이 0개면 0건 묶음이다 |
| 시계 | 장치 실행마다 1번(생성 홈 비교 뒤). TZ 값 7개(없음, `UTC`, `Asia/Seoul`, `America/New_York`, `EST5EDT`, `XXX-5:30:15`, `XXX+5:30:15`)마다 2026년 일광 절약 경계 앞뒤와 하루 간격 순간 385개를 두 판(`clock_read.py` 와 `clock_read` 예제)에 주고 찍은 글을 비교한다(사례 7) |
| 시계(하루 경계 TZ) | 시계 사례의 TZ 값 7개에 더해 오프셋이 하루 경계 양쪽인 TZ 값 6개(`XXX-23:59:59`, `XXX+23:59:59`, `XXX-24`, `XXX+24`, `XXX-24:30`, `XXX+24:00:01`)를 같은 순간으로 돌린다. 오프셋이 하루 이상이면 Python 은 현지 시각에서 `ValueError` 이고 두 판 모두 그 줄에 `오류<TAB>ValueError: <글>` 을 찍는다(시계 사례는 모두 13) |
| board git 동기 | 생성 홈 B 차례에 38건(원격이 있는 홈 21, 원격 없는 홈 3, 인라인 홈 2, 시간 초과·실패 안내 9, 받기 줄 3). 명령이 아닌 사례로 센다. 두 드라이버의 종료 코드·출력이 같거나 알려진 차이 규칙으로 설명되고 끝 상태가 같아야 같음이다. 원격 없는 홈의 claim 은 두 판 결과가 달라(로컬 claim) 넣지 않는다. claim 커밋 구간·되돌리기의 시간 초과는 두 판 모두 엔진 오류로 끝나는데 Python 의 `subprocess.TimeoutExpired` traceback 이 규칙 3 꼴(`…Error:`)이 아니라 넣지 않는다 |
| 슬롯 git 조작 | 장치 실행마다 1번(시계 뒤). 같은 원본(파일 이름에 공백·한글, submodule `vendor/sub`·`libs/한 글`, 커밋 시각 고정)에서 홈 두 벌(`.repos/R.git` bare clone)을 만들고 두 구동기(`slot_git_drive.py` 와 `slot_git_drive` 예제)를 돌린다. 단계 결과 줄(홈 경로는 `{홈}`)을 단계마다, 끝 상태(공용 저장소의 `worktree list --porcelain`, 브랜치 설정, 브랜치 끝, 대여 기록)를 한 번 비교한다. 명령이 아닌 사례로 세고, 같은 단계가 0개면 0건 묶음이다 |
| 슬롯 작업 | 장치 실행마다 1번(끝). 작업 폴더 안 `slot-home/`(submodule 원격·코드 원격·`pm_import.py --new` 홈과 `repo add`)을 한 번 만들어 사본을 떠 두고, Python 예제로 `slot_ops` 단계(준비 동작 `@write`·`@git`·`@move` 포함)를 돈 뒤 사본을 같은 절대 경로에 되돌려 Rust 예제로 같은 단계를 돈다. 단계마다 종료 코드·표준 출력(마지막 줄 JSON 값)·표준 오류·끝 상태(대여 기록, `tasks/`·`work/` 파일, 공용 저장소의 참조·작업 폴더 목록·설정, 슬롯마다 HEAD·변경·폴더 제한·submodule 상태)를 비교한다. `--real-home` 이면 실제 홈 사본에서 읽기(`slot_ops_real`)와 다시 뜬 사본에서 git 을 부르지 않는 쓰기(`slot_ops_real_writes`)를 더한다. 묶음이 비었거나 같은 단계가 0개면 0건 묶음이다 |
| 위임·리뷰·회귀 기록 | 장치 실행마다 1번(슬롯 작업 뒤), 사례 넷. 위임 기록 쓰기: 빈 홈 둘에서 두 구동기의 `write` 를 돌려 출력 줄, 파일 목록, 기록 바이트, Unix 권한을 비교한다. git 관측: 장치가 `drecords/observe/` 에 만든 저장소(남은 변경 여러 꼴, 빈 브랜치, 작업 트리 둘과 사라진 트리)·라이브 시험 자리 일곱·묶음 기록 홈 둘을 두 구동기가 읽은 출력 줄을 비교한다. 두 판 동시 쓰기: 한 홈에서 두 구동기의 `concurrent` 를 함께 띄워 라운드 파일 50개의 순번이 모두 다르고 raw 행 30개가 모두 남고 `.tmp` 가 남지 않아야 같음이다. 위임 기록 다시 쓰기: 위임 기록 쓰기의 Python 결과 홈과 생성 홈 A·B, `--real-home` 이면 실제 홈 사본의 `.local` 기록(raw 기록, 리뷰 라운드 기록, 회귀·라이브 시험 기록)을 사본 둘에 복사해 두 구동기의 `rewrite` 결과를 비교하고 원본과 같은 파일 수를 찍는다. 가리는 값은 16진 32자 토큰(처음 나온 차례로 `<uuid1>`…), 구동기 pid, 사본 홈 뿌리(JSON 이스케이프 꼴 포함)뿐이다. 명령이 아닌 사례로 세고, 단계·구동기·기록 파일이 0개인 사례는 0건 묶음이다 |
| 위임 한 번 | 장치 실행마다 1번(위임 기록 뒤), 사례 20개(설계 표 5-2: 세 하네스의 쓰기·읽기 역할, 읽기 역할 임시 폴더에 쓰기, 실패·한도·인증, 무진행, 벽시계, 손자가 출력을 쥠, 빈 출력, 홈·git 밖 작업 폴더, 재개, opencode 첫 이벤트 멈춤, 실행 파일 없음). 사례마다 두 판에 같은 꼴의 새 홈과 가짜 하네스(`dexec_drive.py fake`)를 만들고, PATH 는 가짜 하네스 폴더와 git·시스템 폴더뿐이다(실제 하네스를 찾지 못한다). 정규화(사례 폴더 경로, pid, uuid, `# at:`, 경과·침묵 초) 뒤 argv, 세션 id, 결과 칸, 분류, raw 머리·stderr 절, 엔진이 낸 표준 출력·표준 오류, 가짜 하네스가 본 것(인자, 환경 키 이름, 입력 길이·요약 값), 기록 행을 비교한다. 남은 격리·전달 폴더나 살아 있는 손자가 있으면 같아도 설명 안 된 차이다. Windows 에서는 Python 판 쪽 표준 오류와 하네스가 받은 표준 입력에 규칙 1(줄 끝)만 적용하고, 손자가 출력을 쥔 사례는 R4-05 D1(작업 개체가 손자까지 끊음)이라 사례에서 빼고 "다른 동작으로 뺀 사례" 로 찍는다. 명령이 아닌 사례로 센다 |
| 추가 리뷰어 | 장치 실행마다 1번(위임 한 번 뒤), 사례 31개: diff 7(설계 측정 B: 커밋만 있는 HEAD, 커밋 하나 저장소, 작업 트리 변경(잘못된 UTF-8·CRLF·스테이징·추적 안 된 파일), 커밋 범위, 리비전, 없는 base, 경로 일부), scope 8(측정 C 에서 D1·D2 입력을 뺀 것: 후보 판정, 절대 경로 하나·둘, touches 슬롯 하나·둘·저장소 상대, 엔진 저장소가 슬롯, 바뀐 후보 없음), run 16(측정 E 에서 D8~D11 입력을 뺀 것: 세 하네스 정상, rc 2, quota, 빈·JSON 아닌 출력, 무진행, 손자가 출력을 쥔 무진행, 벽시계, opencode 첫 이벤트 멈춤, 실행 파일 없음, 실행 권한 없음, 띄우기 앞 Ctrl+C, 실행 중 Ctrl+C 둘). 사례마다 두 판에 같은 꼴의 새 홈과 가짜 하네스(`reviewer_drive.py fake`)를 만들고, PATH 는 가짜 하네스 폴더와 git·시스템 폴더뿐이다. 실행 중 Ctrl+C 는 가짜 하네스가 불린 뒤 대조가 구동기 하나에만 SIGINT 를 보낸다. 정규화(사례 폴더 경로, pid, uuid, 현지 시각 토막, 침묵 초) 뒤 diff 는 글 요약 값·지문·단계·대상·경로·읽기 명령, scope 는 diff 뿌리·검토 경로·거절 글, run 은 결과 칸, raw 글, 기록 행(id·시각·pid·경과·침묵 값 뺌), 가짜 하네스가 본 것을 비교한다. 남은 전달 폴더나 살아 있는 손자가 있으면 같아도 설명 안 된 차이다. Windows 에서는 Ctrl+C 사례 셋과 실행 권한 사례를 만들 수 없어 "이 OS 에서 뺀 사례" 로 찍는다. 명령이 아닌 사례로 센다 |
| 위임 사본 | 장치 실행마다 1번(위임 한 번 뒤), 묶음 6개(M08 준비, M09 빈 양식 돌려받기, M10 채운 양식 돌려받기, M11 조회, 놓기, 거절과 지우기). 단계마다 값 또는 위임 거절 글, 엔진이 낸 표준 출력·오류, 단계 뒤 상태(board 라운드 이름과 본문, 위임 라운드 기록 행, board·슬롯 커밋 제목, 슬롯 상태, 사본 트리의 경로·종류·권한)를 비교한다. 단계 줄 하나와 묶음마다 끝 상태 한 번이 사례이고 `  위임 사본 대조: 단계 N개(같음 K), 끝 상태 같음` 줄을 찍는다. 알려진 차이 규칙은 쓰지 않는다. 결정으로 달라진 동작(D1·D3·D5·D7 등)은 단계에 넣지 않고 `delegate_copy_flow.rs` 가 본다. Windows 에서는 권한 칸이 빈 글이다. 명령이 아닌 사례로 센다 |
| 추가 리뷰어 명령 | 장치 실행마다 1번(위임 실행 뒤), 묶음 일곱 사례 64개: args 5(종료 2), refuse 12(예약 키 둘, opt-out 충돌, `--pm-verified` 홀로, 티켓 없음, 안전하지 않은 id, 집계 지정 없음, 대상 tuple 없음, 빈 diff, 쉼표 경로, 없는 base, 인자 없음), dry 8, run 16(통과·반려 돌려받기와 커밋, 블록 없는 회신, blocked 티켓, 실패 둘, 쓰레기·빈 출력, 실행 파일 없음 환불, 무진행 2초, `--output-dir`, `--output-dir` 이 파일, 손자 프로세스, 티켓 꼴 리뷰 집계 티켓), budget 7(발산, 미완 상한, 예산 마지막·거절·재개, 항목 값이 객체 아님, 리뷰 집계 티켓 없는 재개), report 7, resolve 9. 묶음마다 0건이면 실패다. Ctrl+C 와 Python 판과 다르게 정한 동작(D1~D18)은 사례에 넣지 않는다(D19 는 위 전용 규칙 사례 하나)(cargo 실제 프로세스·흐름 시험이 본다). 명령 사례로 센다 |
| 설정 명령 | 장치 실행마다 1번(끝). 홈 B(board submodule·원격)·N(원격 없음)·A(board 가 wiki 안)를 묶음마다 새로 만들어(`repo add` 전) 사본을 떠 두고 Python 드라이버로 `config_repo`·`config_slots`·`config_fail`·`config_args`(B·N), `config_mixed`(N, 모두 Python·앞 다섯 Python·앞 다섯 Rust 를 모두 Python 과 맞댐), `config_repo`(A) 단계(준비 동작 `@write`·`@git`·`@rmtree`·`@mkdir`·`@task-new`, 닫힌 표준 출력 `@closed`)를 돈 뒤 사본을 되돌려 Rust 드라이버로 같은 단계를 돈다. 단계마다 종료 코드·표준 출력·표준 오류(홈 경로 가림)와 끝 상태(슬롯 작업 끝 상태, `.project_manager` 트리, board·홈 git, board 원격 참조, bare `info/exclude`·`.repos/.gitignore`)를 비교한다. 규칙 '보호 훅 모형'·'닫힌 표준 출력 슬롯 만들기'·'인자 해석 오류 문구'. Windows 는 `config_powershell`, `--real-home` 이면 `config_real`·`config_real_writes` 를 더한다 |
| task·현황·init 명령 | 장치 실행마다 1번(설정 명령 뒤, T-1119 설계 12장). 홈 B·N·A(`repo add code`, 슬롯 둘, 커밋)마다 `config_tasks`(41단계)와 이어서 `config_status`(현황 10 — 추적 원격 브랜치 없는 task 브랜치 슬롯의 `status --json --with-remote` 포함, 키 표 4 — 키 표는 홈을 쓰지 않아 세 홈에서 같다), init 홈 BI·NI·AI(자기 행·local.conf·pm_state 를 지운 홈)마다 `board_init`(17단계), 폴더 이름이 canonical 이 아닌 홈 `I.dot`(A 꼴)의 `board init` 1단계, 홈 B 의 `config_task_mixed`(12단계를 모두 Python·앞 여섯 Python 뒤 Rust·앞 여섯 Rust 뒤 Python 으로 돌려 모두 Python 과 맞댐), 홈 B 의 인자 사례(`task_arg_cases.tsv` 가운데 Python 해석 성공과 종료 코드 2 사례. Rust 판만 다른 13개, D2 텍스트 사례 둘, 도움말 사례는 넣지 않는다). 준비 동작은 설정 명령의 것에 `@pm`(Python 드라이버 명령), `@task-session`·`@lease-state`(대여 기록 칸), `@remove`, `@areas-strip` 을 더했고, `@with 이름=값` 은 그 단계에만 환경 변수를 준다. 자리 표시 `{tickets}`·`{areas}`·`{home_dir}`·`{home_name}`. 끝 상태는 설정 명령 끝 상태에 local.conf 글과 홈 `.git/hooks` 이름 목록(`pre-push` 는 보호 훅 모형이 본다)을 더한다. 규칙 '뒤 단계 현황 절'·'옮기지 않는 키'·'보호 훅 모형'·'인자 해석 오류 문구'. Windows 는 `config_status_powershell`(기계 JSON 둘은 `Start-Process -RedirectStandardOutput` 원 바이트로 엄격한 UTF-8·고친 Python 바이트·같은 판 직접 실행 바이트와 맞대고, 사람 글 둘은 PowerShell 받기 꼴), `--real-home` 이면 `config_real` 에 `status`·`whoami`·`status --json`·`local-conf --keys`·`local-conf --keys --json` 을 더했다. D4·D5·D7·D8 은 넣지 않는다(Rust 시험이 본다) |
| 묶음 종결 | 장치 실행마다 1번(홈 B 차례, 위임 하위 명령 뒤), 사례 46개(`close_cases.CASES`): 실제 종결·성공 뒤 다시 실행·티켓 꼴, 처분만 남은 묶음, dry-run 넷, 단계마다 실패 첫 실행과 다시 실행(1·2·3·4·7단계, 5단계 충돌, 6단계 머지 훅), 선검사 막음 넷, 부적합 task 둘, 없는 묶음·티켓, 인자 오류·옛 인자 아홉, 도움말, 틀린 저장소, `.git` 없는 트리 둘. 명령이 아닌 사례로 센다. 0건이면 0건 묶음이다 |
| 대소문자만 다른 티켓 순서 | 생성 홈 A 의 사례가 모두 끝난 뒤 1번. open 폴더에 대소문자만 다른 접두 ID 티켓 3개(`T-PAY-001`, `T-pay-002`, `T-Pay-003`)를 커밋하지 않고 더해 `list --all`, `list --all --status all` 을 비교한다(2). Windows 의 Python `sorted(Path)` 는 대소문자를 접어 글자 순과 줄 순서가 갈린다 |
| 소유 홈 | 생성 홈 A·B·S 마다 홈 git 의 연결 작업 폴더(`git worktree add --detach`, 커밋된 엔진)와 `.repos/code.git` 의 두 번째 작업 폴더(홈 밖 자리, 엔진 사본)에서 `list --all --status all`, `list --mine --status all`, `show <첫 티켓>`(홈마다 6). 두 자리에는 막는 구표기 키 한 줄(`user=decoy`)의 `.project_manager/local.conf` 를 두므로 어느 판이든 그 자리의 local.conf 를 읽으면 rc 1 로 갈린다. 거절 자리 3개(`.repos` 밖 공용 저장소의 작업 폴더, `.git` 내용이 포인터가 아닌 폴더, `.project_manager` 없는 홈의 `.repos/code.git` 작업 폴더, 셋 다 엔진 사본)에서 `owning_home.argv` 의 두 꼴(자리마다 2). Python 판은 그 자리의 엔진(`<자리>/.project_manager/tools/board.py`), Rust 판은 `pm --home <자리> board` 로 부른다 |
| lint | 홈마다(A, B, S, real) `lint`, `lint --blocking`, `lint --b`, `lint --blocking --blocking`. 드라이버 없이 두 판을 같은 홈에서 돌린다. 인자 사례에는 `lint`·`refresh` 해석 오류 16개를 더했다(`lint --`·`refresh --` 는 T-1096 PM 판단 4 의 예외라 넣지 않는다). 쓰는 명령 시나리오 2(A·B)와 실제 홈 쓰기의 끝 단계로 `refresh` 를 돈다 |
| lint 손상 묶음 | 생성 홈 A·B 마다 4단계(`lint_cases.py`). Python `lint` 출력의 종류를 세어 표 12-2 의 종류(A 는 `dangling-wikilink-scaffold` 포함)가 하나라도 0건이면 0건 묶음이다 |
| rglob 순서 | 장치 실행마다 1번. Python 목록과 Rust 예제 목록이 바이트로 같아야 같음이다. 항목이 0개면 0건 묶음이다 |
| 어댑터 설정 | 장치 실행마다 1번(6단계 설치 대조 뒤, R6-03 설계 15.2절). 홈 A 14단계(목록·검사·현황, 설정 편집 뒤 목록·검사·세트·현황, 단건 받기·목록, 진입 문서·채널 밖 받기 거절, 인자 오용 둘), 홈 B 18단계(A 와 같은 앞 열 단계, hooks.json 무편집 기록 뒤 검사·세트·검사, CRLF 뒤 검사·세트, hooks.json 지운 뒤 목록·검사·현황). 다른 동작 D3·D7·D8·D9·D10·D13·D17·D20 은 넣지 않는다(Rust 시험이 본다). Windows PowerShell 원 바이트 단계는 아직 넣지 않았다(PM VM 확인) |
| 문서 신선도 | 홈마다 1건(A, B, S, 생성 홈 D, 실패 홈 둘 `D-title`·`D-architecture`, real). 두 드라이버(`doc_freshness.py` 와 `doc_freshness` 예제)의 종료 코드·출력을 규칙 1~4 로 비교하고 `문서 신선도: 홈 <이름> git 호출 Python <수>, Rust <수>, 시간 <초>, <초>` 를 찍는다. Rust git 호출 수가 Python 보다 많으면 설명 안 된 차이다. 생성 홈 D 와 real 은 Python finding 과 페이지 합이 0 이면 0건 묶음이다. real 은 사본 뿌리를 저장소로 만든 뒤 돈다(`doc_home.py`) |

## lint 규칙 (T-1117)

- id 없는 티켓의 lint 갈래: 종료 코드 (1, 1) 이고 Rust 표준 출력에 lint 머리 줄(`⚠️  N lint issue(s)`)이 있으면 규칙 5 와 같은 조건으로
  설명한다(Rust 는 파일 이름 ID 로 끝까지 검사한다). 합성 홈 S 의 `lint` 가 이 갈래다.
- 옮기지 않는 키의 lint 갈래: Rust 키 표에 `runtime.py` 가 없어 Rust `lint` 의 `[local-conf-unknown-key]` 줄 키 목록에
  `` `runtime.py` `` 가 더 있다. 그 키를 빼고(목록이 비면 줄을 빼고 머리 줄 총수를 1 줄임) 비교한다. `refresh` 의 건수 줄은 같은
  상태에서 Rust `lint` 를 한 번 더 돌려 모르는 키 줄의 목록이 `runtime.py` 하나뿐일 때만 Rust 건수에서 1 을 뺀다
  (`board_cmd_cases.refresh_unported_key`, 다른 모르는 키가 함께 있으면 finding 수가 같다).
  9단계 다리가 그 줄을 지우면 이 규칙도 지운다.

## R3-06 규칙 (T-1119)

- 뒤 단계 현황 절(R6-03·R7-05 가 좁힘): `status --json` 의 `harnesses`(R6-03)와 `conf.ctx_budget`(R7-05)은 옮겨 그대로 맞댄다. Python
  표준 오류에서는 Rust 판에 없는 설치 기록 추론 경고(`형식이 올바르지 않아`, `유효한 하네스가 없어`, `보다 새롭습니다 — 해석하지 않고`,
  `읽을 수 없어 증거 추론`)만 지운다(미등록 하네스·유령 경고는 두 판이 같은 글을 낸다). Rust 출력에 `harnesses` 나 `conf.ctx_budget` 이
  없으면 차이로 남는다. 규칙 '명령 표기' 의 현황 갈래(R7-05, R7-04 다른 동작 1 의 연장): Python `conf.ctx_budget` 에서 status 가 error 인
  하네스의 사유 글만 `` `pm_config.py add-harness `` 와 `` `pm_config.py apply` `` 를 `pm config …` 표기로 바꾼다.
- 옮기지 않는 키의 R3-06 갈래(9단계까지, 3단계 설계 P4): Rust 판은 `runtime.py` 를 모르는 키로 본다. 현황 JSON 의 Python
  `conf.missing_required` 와 Rust `conf.unknown` 에서 `runtime.py` 를 지운다. init 표준 출력의 `  ⚠ 엔진이 모르는 local.conf 키: …`
  줄은 Rust 목록에서 `` `runtime.py` `` 를 빼고(비면 줄을 빼고) 맞댄다. `local-conf --keys` 는 Python 표의 `runtime.py` 행, `--keys
  --json` 은 Python `keys[]` 의 `runtime.py` 행을 지운다. 끝 상태의 local.conf 는 Python 쪽에만 있는 `runtime.py=` 줄을 지운다(Rust 쪽에만
  있으면 차이다).
- 인자 해석 오류 문구의 키 표 갈래: 두 판 종료 코드 2, 표준 출력 같음, Python 표준 오류가 `사용법: local_conf.py --keys [--json]` 한
  줄이고 Rust 표준 오류가 clap 오류 꼴이면 두 표준 오류를 같은 자리 표시로 바꾼다(Rust 판은 clap 인자 꼴, 설계 D12).
- 시각 규칙은 두지 않는다. 두 드라이버의 고정 시각으로 `generated_at`·`started`·할 일 `created`·보관 폴더 날짜·`pm_state.md` 날짜가 같다.

## 보호 훅 모형 (R7-06)

Python 판은 보호 훅을 sidecar(`protected`·`engine-root`·`gate-contract`)와 긴 셸 본문으로, Rust 판은 `pm` 을 절대 경로로 부르는 세 줄
훅 파일로 쓴다(사용자 결정 U4·U6 가정). 끝나는 때가 없는 규칙이다.

- ① `repo protected <이름> <값>`·`upstream set` 단계의 Python 표준 출력 `✓ 보호 브랜치 pre-push + pre-commit 훅 ` 줄을 Python 쪽에서만
  지운다(Rust 는 보호 목록 쓰기에서 훅을 다시 쓰지 않는다. 바뀐 목록은 push 때 `areas.md` 에서 읽는다). Rust 가 그 줄을 내면 차이다.
- ② `repo protected <이름>` 보기 단계의 두 표준 출력에서 `  훅 sidecar: `·`  훅: ` 로 시작하는 줄과 바로 뒤 `    → ` 줄 하나를 지운다.
- ③ 끝 상태의 `.local/repo-hooks/<저장소>/` 는 `pre-push`·`pre-commit` 있음만, 홈 `.git/hooks/pre-push` 는 있음과
  서명(`pm pre-push gate`)만 견준다. bare `core.hookspath` 값은 그대로 견준다. 바이트가 같으면 규칙을 걸지 않는다.
- ④ 부트스트랩 묶음: 대조 홈의 훅은 Python 판이 쓴 것이라 Rust 부트스트랩이 다시 쓰고 알림 줄을 낸다(D11). 단계 앞 홈에서 보호 훅
  폴더에 Python sidecar `engine-root` 가 있는 저장소의 `[알림·0단계] <저장소> 보호 훅의 훅 파일이 …` 줄과, 홈 `pre-push` 가 서명 있고
  `hook git home-pre-push` 를 부르지 않을 때의 `✓ PM 홈 pre-push 훅을 다시 썼다…` 줄만 Rust 표준 오류에서 지운다.
- 옛 규칙 '미룬 검사'(R2-12)와 '미룬 훅 설치'(R3-05·R3-06)는 지웠다. Python 이 내는 `pre-push 훅: ` 줄은 이제 차이로 남는다.

## 부트스트랩 규칙 (T-1140)

- 명령 표기(9단계 표기 바꾸기까지): Python 표준 출력·오류의 `python3 .project_manager/tools/<도구>.py`·맨 `<도구>.py` 와
  `pm-config`·`pm-config.py` 를 `pm <명령>` 으로 바꾼다. Rust 글은 앞 티켓 공용 옛 꼴 둘(main-참조 해소
  `python3 .project_manager/tools/pm_config.py task branch …`, 검증 절 `pm-config verify …`)만 `pm` 표기로 보고 나머지는 그대로
  맞댄다. Python 환경 줄의 ` · python=<…>` 몫과 Python JSON `environment` 의 `python`·`python_argv`·`python_source` 칸도 이 규칙으로
  뺀다(설계 D14·D15).
- KST 시각: 머리 줄과 JSON `timestamp` 가 두 실행에서 다르고 그 차가 2분 안일 때만 Python 값을 Rust 값으로 둔다.
- 기록 시각: `YYYY-MM-DDTHH:MM:SS+00:00` 꼴만 본다. 사례 시작 사본의 대여 기록에 있던 값은 두 판이 같아야 하고, 새로 생긴 값(대여 기록
  `started`, JSON `task.started`, 다른 창 글의 task 시작)만 차례대로 Python 값을 Rust 값으로 둔다.
- 현지 날짜: 그 단계 TZ 로 잰 두 실행 날짜가 다를 때만 끝 상태 pm_state 의 Python 실행 날짜를 Rust 실행 날짜로 둔다.
- 옮기지 않는 키의 부트스트랩 갈래: 같은 홈에서 Rust `pm board lint` 의 모르는 키 줄이 `runtime.py` 하나뿐일 때만 Rust 글의 lint 수와
  막는 lint 경고의 총계·대표 항목에서 그 몫 하나를 뺀다.
- 인자 해석 오류 문구의 프로그램 이름에 `pm_bootstrap.py` 를 더한다.

## R6-02 규칙 (T-1143)

- 설치 갈래의 엔진 사본·진입 스크립트 자리: Rust 판은 엔진 사본(`.project_manager/tools/`)과 진입 스크립트 넷을 넣지 않는다. 설치
  구동기 Python 출력의 그 경로 계획 줄·`[keep]`·`[lacking]` 줄과 끝 상태의 그 경로(같은 날 백업 사본 포함)를 빼고 `copied` 수를 줄인다.
- 사례별 이름 붙은 규칙 아홉(설계 10장 D1~D20): 출하 파일 자리 링크 거절, 카드 자리 링크·폴더 거절, 쓰기 중 OS 오류 한 줄, 설치 기록
  읽기 실패는 엔진 오류, 설치 기록 schema 를 보지 않음, git 저장소가 아닌 설치 대상, init 인자 해석(clap), 그리기 오류 글의 카드 원본
  표기, 설치 기록 경고 줄 차례. 조건은 `rules.py` 머리 설명에 있고, 사례 파일이 적은 사례에만 건다. 결과가 갈리는 거절 규칙은 Rust 끝
  상태가 실행 전과 같음을 본다. 조건이 맞지 않으면 설명 안 된 차이다.

## log·adr·domain 규칙 (R5-02)

- 명령 표기(R5-02 다른 동작 15): archive 조각 머리 `` > `pm_log.py archive -- `` …, checkpoint 중단 글의 `pm_bootstrap.py --task 이름`,
  모순 안내 재생성 줄의 `python3 .project_manager/tools/contradiction_lint.py` 를 `pm log archive`·`pm bootstrap`·`pm adr contradiction-lint`
  로 바꾼 뒤 맞댄다. 끝 파일은 `log/archive/` 아래 파일만 본다. 9단계 표기 바꾸기 뒤 Python 판이 사라지면 규칙도 지운다.
- 현지 날짜: 장치가 실행 환경(TZ 포함)으로 잰 현지 날짜(Python 실행 직전, Rust 실행 직후)가 다를 때만 Python 출력과 두 판이 다른 끝
  파일의 Python 날짜를 Rust 날짜로 바꾼다. 잰 날짜가 같으면 날짜가 달라도 설명하지 않는다.
- 인자 해석 오류 문구(규칙 4): Python 파서의 프로그램 이름 `pm_log.py`·`pm_adr.py`·`contradiction_lint.py`·`domain` 을 더했다.
## R6-03 규칙 (T-1147)

- 출하 파일 기록(9단계까지, R6-05·R6-06 도 같은 규칙에 대상만 더한다, T-1147 리뷰 F-004 로 바꿈): Python 끝 상태의 `install.json` 과
  `adapter_baseline.json` 을 `install_receipt_v3.convert_document` 와 같은 규칙(`template_sha256` 은 슬롯 출하본 내용 해시, `version` 은
  `ENGINE_REV`)으로 새 꼴로 바꿔 Rust 기록의 `shipped` 와 그대로 맞댄다. 두 쪽에서 지우는 칸은 `schema`·`instance_owned_templates` 뿐이다.
  `harnesses` 차례와 그 밖의 칸도 그대로 맞대어 Rust 기록의 항목 값·항목 수·다른 칸(`recorded_at` 등)이 다르면 차이로 남는다.
  `python3 -B tools/twoway/rules.py` 는 규칙 자체 시험만 돌린다.
- 어댑터 원본 표기(9단계까지): Rust 판의 원본은 실행 파일 안 출하본이라 `(소스: pm <판>)` 이다. Python 목록·세트 머리 줄의
  `(소스: <슬롯>)`, 현황 `adapters.source`(슬롯 경로)·행 `template_rev`(40자리 커밋)·`diff_vs_baseline` 첫 줄 `@<커밋>` 을 `pm <판>`·`<판>`
  으로 바꾼 뒤 맞댄다(`<판>` 은 `crates/pm-core/src/lib.rs` 의 `ENGINE_REV`). Rust 가 슬롯 경로를 내면 차이로 남는다.
- 검사 끝 줄(9단계까지): `sync-adapter-config --check` 의 Python `버전 요약은 기준 기록별 수명 …` 줄을 지운다(Rust 판은 내지 않는다, D6).
- 미룬 훅 세트 검사(7단계까지): Python 의 훅 세트 불일치·수용 거부·상류 선언 낮춤 줄은 지우지 않는다. 시나리오 홈에서는 나오지 않고,
  나오면 차이로 남는다. 하네스 설정 반영 줄은 R7-05 부터 두 판이 같게 낸다.
- 인자 오용(rc 2)은 '인자 해석 오류 문구' 를 건다.

## R6-06 규칙 (T-1149)

- 판 기록(9단계까지): Python 표준 출력의 `✓ local.conf upstream.rev baseline 갱신 …` 줄을 지운다. 끝 트리 `local.conf` 의
  `upstream.rev`·`upstream.seen_rev` 줄은 Rust 쪽 그 줄이 실행 전후 같을 때만 두 쪽에서 뺀다(Rust 판은 쓰지 않는다, K3).
- 출하 파일 기록(갱신 묶음 갈래, `_UPDATE_RECEIPT_RECORD_KEYS`): 어댑터 묶음과 달리 맞대지 않고 끝 트리 두 쪽 `install.json` 의
  `schema`·`shipped`·`instance_owned_templates` 칸과 Python `adapter_baseline.json` 을 뺀다. Python 판에는 출하 파일 전체의 기록이 없어
  맞댈 것이 없다(PM 판단, T-1149 리뷰). Rust 기록의 `shipped` 내용은 cargo 시험(`update_apply`)이 본다. 그 밖의 칸(`harnesses` 등)은 그대로 맞댄다.
- 엔진 사본 자리: 끝 트리 두 쪽의 `.project_manager/tools/` 를 뺀다(Python 이 홈 엔진을 돌리며 만든 `__pycache__` 포함).
- 미룬 훅 세트 검사(7단계까지): Python 표준 출력의 `→ 보호 훅 대상 아님(…)` 줄을 지운다. 하네스 설정 반영 줄과 그 파일은 R7-05 부터 두
  판이 같게 쓰므로 맞추지 않는다. 진입점 누락 줄은 R7-09 규칙 '두 판 훅 판정 다름' 으로 옮겼다.
- 갱신 잠금·임시 자리(9단계까지): 끝 트리 두 쪽의 `.project_manager/.local/` 아래 `update.lock`·`retired-paths.lock`·
  `install-receipt.lock`·`tmp/` 를 뺀다.
- 사용자 수정 백업: Rust 표준 출력의 N1 묶음(`→ 사용자가 고친 엔진 소유 파일 …` 과 `    - <경로>` 줄)은 경로마다 같은 출력에
  `  [update] <경로>` 계획 줄이 있을 때만, 그 경로의 `  백업:` 줄과 함께 지운다. 끝 트리의 그 백업 파일은 Python 트리에 없고 바이트가
  실행 직전 dest 와 같을 때만 빼고 `.pm_import_backups/.gitignore` 도 뺀다.
- 인자 해석 오류 문구: argparse 꼴 프로그램 이름에 `pm_update.py` 를 더했다(`pm-config update` 는 이미 맞는다).
- 규칙은 두 쪽에서 뺀 몫이 다를 때만 적용한 것으로 센다.

## R6-05 규칙 (T-1152)

- 엔진 사본 자리·진입 스크립트 자리: Python 표준 출력의 그 자리 계획 줄(`[copy]`·`[backup+copy]`·`[keep]`)을 지우고 지운 수만큼
  `→ N 파일 복사 (M 백업) · K 파일 그대로`·`✓ N 파일 복사` 의 수를 줄인다. `(추적&미변경 N 백업 생략)` 은 Rust 수가 지운 `[copy]` 줄
  수만큼의 범위 안일 때만 Rust 수로 둔다. 끝 상태에서는 Python 쪽 그 자리 파일과 git 상태 줄을 뺀다.
- 판 기록: Python 표준 출력의 `✓ local.conf upstream.path 기록 …`·`✓ local.conf upstream.rev baseline 기록 …` 줄, Rust local.conf 에
  없는 Python local.conf 의 `runtime.py=`·`upstream.path=`·`upstream.rev=` 줄.
- 출하 파일 기록: Python 표준 출력의 `✓ 어댑터 설정 기록 (…` 줄. 끝 상태의 Python `install.json`(+`adapter_baseline.json`)은
  `install_receipt_v3.convert_document` 로 새 꼴로 바꾸고 두 쪽 `schema` 를 뺀다.
- 갱신 잠금·임시 자리: 끝 상태 두 쪽의 `install-receipt.lock` 등과 `.local/tmp/`.
- 출하 원본 줄(9단계까지): 두 판의 `  소스: …` 줄이 같은 `templates/…` 를 가리킬 때만, 그대로 두는 파일 안내의 출하본 자리(Python 은
  슬롯 templates 폴더, Rust 는 `pm import --new <빈 폴더> --harness <h>`)가 같은 하네스를 가리킬 때만 같은 자리 표시로 둔다.
- board 분리 복사 줄(9단계까지): Rust 표준 출력에 `✓ board submodule 셋업:` 줄이 있을 때만 Python 의
  `.project_manager/wiki/tickets/` 계획 줄(수도 줄인다)과 그 경로만 든 `복사 뒤 대상이 사라져(경쟁 삭제)` 경고 줄을 지우고, 두 판 셋업
  줄이 같은 글이면 두 쪽에서 뺀다(Rust 는 복사 전에 board 를 세워 차례만 다르다).
- local.conf 백업 줄(9단계까지): Python 표준 출력의 `✓ 기존 local.conf 백업: …` 줄과 Rust 에 없는 그 백업 파일.
- 그리기 오류 글의 카드 원본 표기: 표준 오류의 `렌더 (…)` 가 두 판에서 같은 이름의 카드를 가리킬 때만 Python 표기를 Rust 표기로.

## R6-07 규칙 (T-1154)

- 모든 대조 홈: Rust 판은 홈을 읽거나 쓰는 명령마다 `.project_manager/engine.pin` 을 보므로, 홈을 만드는 자리(Python 설치 바로 뒤,
  손으로 짓는 홈)는 `engine_pin.write_engine_pin` 을 부른다(글은 `target/release/pm --version` 한 번으로 만든다, 빈 받는 곳,
  `shipped` = 커밋). Rust 를 `--home <작업 폴더>` 로 부르는 소유 홈·저장소 가드 자리에는 두지 않는다: Rust 판은 가드·소유 홈 해석을
  판 고정 확인보다 먼저 하고 판 고정은 명령이 읽는 홈(소유 홈)에서 본다. R6-06 갱신 묶음의 Rust 명령은 `--finish` 를 붙인다.
- 설치 묶음(R6-05)의 진입 스크립트 넷은 이제 두 판 모두 쓴다 — '진입 스크립트 자리' 를 이 묶음에서는 걸지 않는다(계획 줄·수가 두 판에
  남는다). '진입 스크립트 본문'(새로): 두 판 모두 있는 뿌리 진입 스크립트는 실행 비트가 같을 때만 본문을 같은 자리 표시로 둔다. 다시
  설치에서 Python 은 있는 진입 스크립트를 그대로 두고(`[keep] <이름>`) Rust 는 이 판 본문으로 맞추므로(`[copy…] <경로>`), 같은 이름의
  두 줄이 짝일 때만 두 줄을 지우고 두 쪽의 복사·그대로·백업 수를 줄인다.
- '엔진 사본 자리' 에 더함: Python 트리에 없는 Rust 트리의 `.project_manager/bin/` 아래 파일. '판 기록' 에 더함: Python 트리에 없는
  Rust 트리의 `.project_manager/engine.pin`(git 상태 줄도).
- 어댑터 어긋남(`adapter-drift`): Rust 판은 판 고정 `commit`·`shipped` 를 맞대고 local.conf `upstream.rev`·`upstream.seen_rev` 를 읽지
  않는다(D14·D15). 두 판이 같은 홈에서 lint 를 맞대는 홈(홈 A·B, 문서 홈, git 훅 홈, R3-05 홈 둘)은 판 고정을 둔 뒤
  `engine_pin.drop_drift_baseline` 으로 그 두 줄을 지워 두 판 모두 0건이다. lint 손상 사례는 `upstream.seen_rev` 를 더하지 않고 기대
  종류에서 `adapter-drift` 를 뺐다(세 경우는 cargo 시험 `conf_lint::tests::adapter_drift_compares_the_pin_commit_and_shipped` 가 본다).
- '옮기지 않는 키' 넓힘(lint 0건 갈래): Rust lint 의 finding 이 `runtime.py` 모르는 키 하나뿐이면 지운 뒤 머리 줄을 `✓ no lint issues` 로
  바꾼다. 그 때문에 종료 코드가 Python 0·Rust 1 로 다르면(`lint` 기본 꼴) `rules.explain_exit` 가 같은 규칙으로 본다(다른 finding 이
  있거나 키가 다르면 차이로 남는다). 대조 홈 B 와 git 훅 홈에서 어댑터 어긋남 finding 이 없어지며 드러났다.
- 실행 파일 배포 묶음(`stage6_dist.py`, d01~d10): '판 기록' — `upstream show` 의 Rust 표준 출력 마지막 줄이 `release: ` 로 시작하면
  그 줄 하나를 지운다(D7). '미룬 훅 세트 검사' — `upstream set` 의 Python 표준 오류에서 보호 훅 sidecar 다시 설치 경고 줄과 바로 뒤
  `  → 재실행(멱등): pm-config repo add ` 줄을 짝으로 지운다(7단계, D6). 그 밖의 칸(종료 코드, local.conf 바이트, 판 고정 바이트,
  checkout 확인 git 호출 수)은 그대로 맞댄다.

## R7-09 규칙 (T-1155)

- 두 판 훅 판정 다름(9단계까지, 갱신 묶음): 훅 세트 판정 대상이 두 판에서 다르다. Python 은 옛 래퍼·디스패처 진입점(Claude 1, Codex 6)을,
  Rust 는 출하본 설정의 `pm hook <하네스> <이름>` 진입점(Claude 5, Codex 6)을 본다(R7-09 다른 동작 D1·D2·D8). Python 표준 오류의
  `⚠️  어댑터 훅 진입점 누락(<하네스>) — …` 줄과 뒤따르는 `    → ` 줄을 지우고, Rust 표준 오류에서는 Python 이 덩이를 낸 하네스의
  덩이만 지운다. Python 이 덩이를 내지 않은 하네스의 Rust 덩이와 정방향 소견(`⚠️  어댑터 훅 세트 버전 불일치`)·막는 문은 차이로 남는다.
  출하 설정을 그대로 둔 v2 홈에서는 Python 만 덩이를 내고(v2 명령을 모름), 설정을 고친 사례(U07·U14)에서는 두 판이 모두 낸다.
  어댑터 설정 묶음의 현황 JSON(`config status --json --with-adapters`)에서는 훅 세트 설정 행(`.claude/settings.json`·`.codex/hooks.json`)의
  `hooks.*` 기능에서 각 판이 진입점으로 더한 단위만 뺀다: Python `<matcher>:.claude/ctx_stop_hook.sh`·`<matcher>:.codex/pm_orch_codex.py`,
  Rust `<matcher>:.project_manager/bin/pm hook <하네스> <이름>`. 뺀 뒤 판정(`same`·`differs`)과 행 거리를 다시 센다. 그 밖의 단위·행이
  다르면 차이로 남는다(`rules.hook_feature_units`).
- 홈의 실행 파일 자리(규칙 아님): 어댑터 설정·갱신 묶음의 생성 홈은 `.project_manager/bin/pm`(Windows `pm.exe`)에 자리 표시 파일을 두고
  홈 git 에서 뺀다(`stage6_adapter.place_home_binary`). v2 홈은 그 자리에 실행 파일을 갖고 Rust 판 훅 세트 검사는 자리만 본다.
- 비교 자료(두 판 대조 밖): `gen_hook_set_py_lines.py --out <파일>` 이 Python 판 훅 세트 출력 틀(검사·갱신·dry-run·막는 문 A·B)을
  `crates/pm-infra/tests/data/hook_set_py_lines.txt` 로 적고, `pm-infra` 의 `hook_sets` 시험이 같은 (하네스, 사유, 고칠 줄)을 Rust 틀에 넣어
  바이트로 맞댄다(막는 문·dry-run 표시는 D7 의 `pm-update` → `pm update`, `rc2 로 ` 지움 둘만 바꾼 뒤).

## 핸드오프 규칙 (T-1139)

- 명령 표기(설계 D15): Python 안내 글의 옛 명령 표기 여섯(`` `board.py live-test record` ``, `` `pm_delegate.py raw --unfinished` ``,
  `` `pm-config.py task reopen `` …, `` `pm_log.py archive --before `` …, `` `domain.py capture `` …, `` `pm-config task todo done `` …)을
  Rust 판 표기(`pm board`·`pm delegate`·`pm config`·`pm log`·`pm domain`)로 바꾼 뒤 맞댄다. 백틱으로 시작하는 그 꼴만 바꾼다. Rust 판은
  `pm` 한 실행 파일이라 옛 도구 이름을 안내할 수 없다. 9단계 표기 바꾸기 뒤 Python 판이 사라지면 규칙도 지운다.
- 현지 날짜: 두 판이 자정을 사이에 두고 돌면 현지 날짜가 하루 다르다. 장치가 실행 환경(TZ 포함)으로 잰 현지 날짜(Python 실행 직전,
  Rust 실행 직후)가 다르고, 두 표준 출력의 `[참고] 날짜: <날짜>,` 가 저마다 그 잰 날짜와 같을 때만 Python 출력과 끝 상태(log·대시보드·
  pm_state)의 Python 날짜를 Rust 날짜로 바꾼다. 잰 날짜가 같으면 출력 날짜가 달라도 설명하지 않는다(Rust 판이 현지 날짜 대신 UTC 날짜를
  쓰면 차이로 남는다).
- 기록 시각: 대여 기록 `recorded_at` 은 실행한 초를 적어 두 판이 다르다. 두 끝 상태의 값 수가 같고 값마다 시각 오프셋이 같고 차가
  60초 안일 때만 Python 값을 차례대로 Rust 값으로 바꾼다(그 밖의 칸은 그대로 맞댄다).
- 인자 해석 오류 문구(규칙 4): Python 파서의 프로그램 이름 `pm_handoff.py` 를 더했다.

## 묶음 종결 규칙 (T-1137)

설계 13장의 다른 동작(D 번호)이 실제로 나는 꼴에서만 건다. 조건은 `rules.py` 머리 설명에 있고 자체 시험 쌍(설명할 쌍과 조건 하나가
어긋난 쌍)이 함께 있다. 종료 코드가 다른 규칙은 D1·D6·D7·D8 뿐이다.

- D1 옛 인자·복구 인자, D8 묶음 ID 꼴: Rust 는 clap 오류 2 로 거절한다. Rust 끝 상태가 시작 상태와 같아야 한다.
- D3 `.git` 없는 대여 슬롯: Rust 는 그 폴더에서 git 을 돌리지 않고 엔진 오류다. Rust 끝 상태가 시작 상태와 같아야 한다.
- D4 재배치 충돌, D5 머지 실패: Rust 는 진행 중 상태를 그대로 둔다. git 글이 같고 Rust 진행 중 표지가 `rebase-merge`·`MERGE_HEAD`
  하나일 때만 그 트리의 상태·index·표지·HEAD 를 빼고 맞댄다. D4 의 코드 커밋 목록은 Python 목록이 Rust 목록 안에 같은 차례로(메시지·
  부모·바뀐 경로·트리가 모두 같게) 있을 때만 뺀다.
- D6 dry-run 계획 끝까지: Python 출력이 Rust 출력의 앞부분이고 나머지에 재배치 계획 줄과 dry-run 끝 줄이 있을 때.
- D7 커밋 단계가 남은 경로를 올림: Python 은 `pathspec` 오류로 4단계에서 멈추고 Rust 는 끝까지 간다. 끝 상태는 맞대지 않고 Rust 끝
  상태가 끝난 꼴(묶음 기록 closed, 저장소 넷 깨끗, 표지 없음, 멤버마다 log 머리 기록 하나, 멤버 명세가 done 폴더에만, board·PM 홈·
  코드의 새 커밋 메시지가 정해 둔 목록과 같음)인지 본다.
- D10 board 완료 엔진 오류, D12 `[완료]` 꼬리 건수, D14 인자 오류 글 꼴, D15 도움말 꼴.
- 완료 시각: board 명세의 `completed_at` 은 값 수가 같고 차가 60초 안일 때만 Python 값을 Rust 값으로 둔다(알려진 차이로 세지 않는다).

## R7-05 규칙 (T-1151)

- 지운 규칙: '미룬 하네스 설정 반영'(R6-05, 설치 묶음)과 R6-06 '미룬 훅 세트 검사' 의 하네스 설정 반영 갈래(갱신 묶음). 전역 가짜가
  모델 한도 조회에 답하고 Rust 명령이 반영을 하므로 두 판이 같은 줄과 파일을 낸다. '뒤 단계 현황 절' 의 `conf.ctx_budget` 지우기는
  단계 A 에서 지웠다.
- 명령 표기(하네스 설정 반영 묶음 갈래, R7-04 다른 동작 1 의 연장): Python 표준 출력·오류의 `` `pm_config.py apply` `` 를
  `` `pm config apply` `` 로, 현황 `conf.ctx_budget` 의 error 사유 두 꼴(`_ctx_status_notation`)을 Rust 표기로. 백틱으로 감싼 그 꼴만 바꾼다.
- 갱신 조회 한 번(D2): Python 갱신은 전송·완료 두 프로세스가 각각 계획해 가짜 하네스 호출이 두 벌이다. 갱신 단계에서 Python 호출
  목록이 Rust 호출 목록을 그대로 두 번 이은 것일 때만 한 벌로 맞댄다(Rust 호출이 없거나 세 벌이면 차이로 남는다).
- 두 판에 같게 거는 정규화(알려진 차이로 세지 않는다): 압축 한도 기록과 현황의 `applied_at`(초 단위 UTC ISO 꼴 글만). 설치 묶음(`import_cases.file_value`)과
  갱신 묶음(`update.tree`)도 끝 상태의 압축 한도 기록을 읽은 JSON 으로 두고 같은 정규화를 건다(두 판이 같은 기록을 쓰게 되어 실행한 초만 다르다).

## 판정

- 사례마다 종료 코드는 언제나 같아야 한다. 표준 출력은 규칙 1 만, 표준 오류는 규칙 1~4 를 적용한 뒤 같아야 한다.
- 머리말 왕복은 홈마다 1건으로 세고, 두 판의 결과 트리가 바이트로 같아야 한다.
- 설정·등록부 읽기는 홈마다 1건으로 세고, 두 판(`conf_read.py` 와 `conf_read` 예제)의 출력이 바이트로 같아야 한다.
- 설정·등록부 쓰기는 홈마다 1건으로 세고 명령이 아닌 사례(`NON_COMMAND_CASES`)로 등록한다. 비교한 줄이 0이면 종료 코드 1 이다.
- 명령이 아닌 사례(머리말 왕복, 머리말 왕복(CRLF), 설정·등록부 읽기, 대여 기록 읽기)는 `twoway.py` 의 `NON_COMMAND_CASES`
  집합에 사례 이름 옆에서 등록한다. 이 사례들은 "명령 사례 1개 이상" 판정에서 빠진다.
- 보고는 `<작업 폴더>/report/`(`results.json` 과 다른 사례의 출력 4종). 표준 출력 마지막 줄은
  `대조 결과: 홈 <N>, 사례 <N>, 같음 <N>, 알려진 차이 <N>, 설명 안 된 차이 <N>` 이다. Windows 에서는 그 앞에
  `PowerShell 받아 가기: 사례 <N>, 표준 출력 줄 <N>, 표준 오류 줄 <N>`(줄 수는 Python 판 기준) 줄이 있다.
- 종료 코드 0 은 명령 사례 1개 이상, 설명 안 된 차이 0, 출하 확인 통과일 때뿐이다.
- 사례 파일의 사례 목록(`list`, `show_status_dirs`, `show_odd_ids`, `argument`, `home_lookup` 셋, `closed_stdout`, `powershell`, `owning_home.argv`)
  가운데 빈 것이 있으면 비교를 시작하기 전에 `[twoway] 사례 0건인 묶음…` 을 표준 오류에 쓰고 종료 코드 1 이다. 돌린 뒤 사례를
  0건 만든 묶음(홈마다 목록·조회, 인자, 홈 찾기, 닫힌 표준 출력, PowerShell, 소유 홈과 소유 홈 거절, Python 판 목록에 더한 티켓 줄이 하나도 나오지 않은 A 의 대소문자만 다른 티켓 순서, 비교한 파일(사본 가운데 머리말이 있는 `.md`)이 0개인 머리말 왕복(CRLF), 그 홈 대여 기록의 행 수(Python 판이 읽은 수, 기록이 없으면 0)가 0인 대여 기록 읽기)이 있어도 종료 코드 1 이다.
- 장치가 띄우는 프로세스는 작업 폴더 안 git 설정(`GIT_CONFIG_GLOBAL`)과 `GIT_CEILING_DIRECTORIES=<작업 폴더>` 로
  돈다. 하네스 실행 파일을 찾고 띄우는 자리는 PATH 맨 앞의 가짜 claude·codex·opencode(`protocol_fake.py`: 모델 한도 조회에만 답하고
  그 밖은 rc 91, Windows 는 `.cmd`)가 받고, PATH 에서 실제 하네스가 든 폴더는 뺀다. Codex 모델 캐시는 작업 폴더 안
  `CODEX_HOME=<작업 폴더>/codex-home`(한 행), opencode 전역 설정은 작업 폴더 안 빈 `XDG_CONFIG_HOME` 을 본다(물려받은
  `OPENCODE_CONFIG_DIR`·`CLAUDE_CONFIG_DIR` 은 지운다). Python 쪽도 같은 가짜로 조회한다(`tests/_known_ctx_site` 를 쓰지 않는다).
  원본 PM 홈, 사용자 하네스 설정 폴더(`~/.claude`·`~/.codex`·`~/.config/opencode`)에는 닿지 않고 실제 하네스와 네트워크를 쓰지 않는다.

## R9-02 규칙 (T-1173)

- 갱신 대조의 Rust 쪽 사본(갱신 묶음, 하네스 설정 반영 묶음): 설치 기록을 바꾼 뒤 v1 엔진 사본 `.project_manager/tools/` 를 지운다
  (`engine_pin.drop_engine_copy`). 판 고정과 v1 엔진 표시이 함께 있는 홈을 Rust `pm update` 는 멈춘 다리로 보고 다리를 잇기 때문이다.
  규칙이 아니라 준비다(두 끝 트리의 그 자리는 '엔진 사본 자리' 가 뺀다).
- 다리 클론 단계(v2.1.0 까지, 갱신 묶음과 하네스 설정 반영 묶음의 갱신 단계): 쓰는 Rust `pm update` 는 local.conf 의 v1 전용 키
  (`runtime.py`·`upstream.path`·`upstream.rev`·`upstream.seen_rev`)를 백업 뒤 지운다. Rust 표준 출력의 `  [클론] local.conf 지움 …`
  줄은 지운 키가 모두 v1 전용이고 옮김이 없을 때만 지우고, 그 줄이 있을 때만 같은 출력의 `  [클론] PM 홈 pre-push 훅 다시 씀` 줄도
  지운다. 끝 트리에서는 Rust `local.conf` 에 v1 전용 키 줄이 없고 Python `local.conf` 에서 그 줄만 뺀 글이 Rust 글과 같을 때만 Python
  쪽을 Rust 글로 두고, Python 트리에 없는 Rust 트리의 local.conf 백업과 그때의 `.pm_import_backups/.gitignore` 를 뺀다.

## R9-03 규칙 (T-1177, R9-05 가 지운다)

- '옮기지 않는 키' 넓힘: Rust 판은 v1.10 구표기 키를 따로 읽지 않고 모르는 키로 보며(PM-5), `upstream.rev`·`upstream.seen_rev` 키 표
  행과 키 속성 `readonly` 를 지웠다(PM-4). 대상 키는 `runtime.py`, `upstream.rev`, `upstream.seen_rev` 와 Python
  `conf_schema.is_legacy_key` 가 참인 키다. lint·init 의 Rust 모르는 키 줄 목록과 현황 JSON 의 Rust `conf.unknown` 에서 대상 키를 빼고,
  Python lint 의 구표기 안내 줄(`[local-conf] <경로>: · `키` → …`)을 지우고 머리 줄 총수를 지운 줄 수만큼 줄인다. `refresh` 건수 줄은
  같은 상태의 Python `lint` 를 한 번 더 돌려 구표기 안내 줄 수만큼 Python 건수에서 뺀다. 현황 JSON 은 Python `conf.legacy` 칸을 지운다.
  키 표 JSON 은 Python 행의 대상 키 행과 `readonly` 칸을 지우고 두 쪽 `upstream.path` 행의 `description`·`unset` 을 뺀다. 키 표 글은
  Python 대상 키 행을 지우고 두 쪽 `[upstream]` 절의 머리 줄과 `upstream.path` 행을 뺀다(열 너비와 원본 설명 글이 바뀌었다).
- '닫은 차수 칸'(새 규칙, K4): Rust 판은 핸드오프의 종료 기록이 task 행에 `closed_session` 을 적는다(다음 `bind_task` 가 지운다).
  핸드오프 묶음의 끝 상태 `worktree-leases.json` 에서 Rust task 행의 그 칸을 지우고 Python 쓰기 꼴(들여쓰기 2)로 다시 쓴 글이 Python
  글과 같을 때만 맞춘다(`closed_session_state`).
