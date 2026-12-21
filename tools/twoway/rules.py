"""두 판 대조의 알려진 차이 규칙 (이 파일 한 곳에만 둔다).

규칙은 Python 판 출력(과 필요하면 Rust 판 출력)을 고쳐 쓴 뒤 두 출력이 같아지는지 보는 데만 쓴다.
규칙을 더하는 일은 그 차이를 낳는 티켓의 설계 라운드가 정한다.

- 규칙 1 줄 끝: Windows 에서 Python 텍스트 출력은 `\\n` 을 `\\r\\n` 으로 바꾼다. Python 쪽만 되돌린다
  (Rust 가 `\\r\\n` 을 내면 그대로 차이로 남는다). Windows 밖에서는 적용하지 않는다.
- Windows ctypes 오류 글의 마침표: Windows 의 Python 판은 파일을 Win32 호출(ctypes)로 열어, 그 실패 글이 시스템 글 끝의 마침표를
  그대로 둔다(`[WinError 5] 액세스가 거부되었습니다.: '경로'`). Rust 판은 CPython 의 OS 오류처럼 마침표를 뗀다. Python 표준 오류의
  `[WinError N] 글.: '` 에서 그 마침표만 지운다(Rust 표준 오류에 같은 꼴이 있으면 걸지 않는다).
- Windows 파일 열기 오류 글: Windows 의 Python 내장 `open()` 은 실패를 C 런타임 번호 꼴로 낸다(`[Errno 13] Permission denied: '경로'`).
  Rust 판은 Windows 에서 언제나 Win32 번호 꼴이다(`[WinError 5] 액세스가 거부되었습니다: '경로'`). Windows 이고 두 글의 OS 오류 자리
  수가 같고, Python 의 `[Errno 2|13] 글` 자리에 Rust 가 짝이 되는 번호(2 → 2·3, 13 → 5)의 `[WinError N] 글` 을 낼 때만 그 자리를 Rust
  글로 바꾼다.
- Windows 부모 종료 뒤 남은 손자: Windows 의 Python 판은 프로세스 트리를 부모가 살아 있을 때만 끊어(`taskkill /T`), 부모가 먼저
  끝나면 손자가 남는다. Rust 판은 작업 개체로 끊는다(Unix 와 같은 결과). Windows 이고 위임 실행 상태의 남은 프로세스 수가 Python 쪽이
  더 크고 Rust 쪽이 0 일 때만 그 칸을 Rust 값으로 맞춘다. 그 사례의 표준 오류는 Python 쪽이 정리 실패 한 줄, Rust 쪽이 무진행 감시 줄과
  시간 초과 줄이고 그 밖의 줄이 같을 때만 Rust 것으로 바꾼다.
- Windows 경로 정렬 차례: Windows 의 Python 판은 경로를 대소문자를 접어 정렬하고(`pathlib` 의 Windows 경로 비교) Rust 판은 어느
  OS 에서나 바이트 차례다. Windows 이고 두 설치 출력의 줄 집합이 같고 자리가 다른 줄이 모두 설치 계획 줄일 때만 Python 출력을 Rust
  출력으로 바꾼다.
- 규칙 2 YAML 오류 문구: PyYAML 의 여러 줄 오류 문구와 Rust 의 한 줄 문구는 경고 줄 괄호
  `(ScannerError: …)` 안만 다르다. 양쪽 괄호 안을 같은 자리 표시로 바꾼다. 엄격 읽기가 잡지 않은 YAML 오류도 이 규칙이
  본다(T-1113): 종료 코드 1, 표준 출력 같음, Python 표준 오류가 PyYAML 예외(`yaml.` 으로 시작하는 예외 이름)로 끝나는
  traceback 하나이고 Rust 표준 오류가 그 앞 줄들과 같은 줄 뒤에 같은 예외 이름의 `[엔진 오류] <이름>: …` 한 줄로 끝날 때.
- 규칙 3 엔진 오류 줄: Python 이 잡지 않은 예외의 traceback 을 Rust 의 `[엔진 오류] <예외>` 한 줄로 맞춘다. 예외 이름 앞의
  모듈 경로(`subprocess.`, `pm_engine.domain.delegate_errors.`)는 떼고 `…Error` 와 `TimeoutExpired` 를 받는다.
- 규칙 4 인자 해석 오류 문구: 두 판 종료 코드가 모두 2 이고 표준 출력이 같으며, Python 표준 오류 전체가 argparse
  오류 꼴(`usage: …` 로 시작해 `<프로그램> …: error: …` 로 끝남, 프로그램은 Python 파서에 박힌 `board.py`·`pm-config`·
  `worktree_pool.py`·`pm_delegate.py`)이고 Rust 표준 오류 전체가 clap 오류 꼴(`error: …` 로
  시작해 `For more information, try '--help'.` 로 끝남)일 때 두 표준 오류를 같은 자리 표시로 바꾼다.
- 규칙 5 id 없는 티켓(T-1113 다른 동작 1): Python 종료 코드 1 이고 표준 오류 traceback 끝 줄이 `KeyError: 'id'`, Rust 종료
  코드 0, Python 표준 출력이 Rust 표준 출력의 앞부분, traceback 을 뗀 Python 표준 오류가 Rust 표준 오류의 앞부분일 때.
  종료 코드가 다른 사례라 `explain_exit` 로 따로 본다(`judge` 의 종료 코드 비교 앞).
- 규칙 6 머리말이 매핑이 아님(T-1113 다른 동작 2): 두 판 종료 코드 1, 표준 출력 같음, Python traceback 끝 줄이 머리말 첫
  접근 자리의 세 꼴(`AttributeError: '<형>' object has no attribute 'get'`, `TypeError: '<형>' object does not support item
  assignment`, `TypeError: list indices must be integers or slices, not str`(형 list)) 가운데 하나, Rust 표준 오류 끝 줄이
  `[엔진 오류] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — <경로> (<형>)` 이고 두 형 이름이 같을 때. 그 앞 줄들은 같아야 한다.
- 규칙 5 의 lint 갈래(T-1117 다른 동작 4): 종료 코드가 (1, 1) 이고 Rust 표준 출력에 lint 머리 줄(`⚠️  N lint issue(s)`)이
  있을 때도 규칙 5 와 같은 조건(traceback 끝 줄, 두 표준 출력·표준 오류의 앞부분, YAML 글 가리기)으로 설명한다.
- 옮기지 않는 키의 lint 갈래(T-1117 다른 동작 3, 3단계 설계 표 7.7 12번): Rust 키 표에 `runtime.py` 가 없어 Rust `lint` 표준
  출력의 `[local-conf-unknown-key]` 줄 키 목록에 `` `runtime.py` `` 가 더 있다. 그 키를 목록에서 빼고(목록이 비면 줄을 빼고 머리
  줄의 총수를 1 줄임) 비교한다. `refresh` 의 건수 줄은 장치가 같은 상태에서 Rust `lint` 를 한 번 더 돌려 모르는 키 줄이
  `runtime.py` 하나뿐일 때만 Rust 건수에서 1 을 뺀다(`refresh_count_adjust`).
- 보호 훅 모형(R7-06 설계 12.1절, 끝나는 때 없음): Python 판은 보호 훅을 sidecar 와 긴 셸 본문으로, Rust 판은 `pm` 을 부르는 짧은
  훅 파일로 쓴다(사용자 결정 U4·U6 가정). ① `repo protected <이름> <값>`·`upstream set` 단계의 Python 표준 출력
  `✓ 보호 브랜치 pre-push + pre-commit 훅 ` 줄을 Python 쪽에서만 지운다(Rust 는 보호 목록 쓰기에서 훅을 다시 쓰지 않는다, D2).
  ② `repo protected <이름>` 보기 단계의 두 표준 출력에서 `  훅 sidecar: `·`  훅: ` 로 시작하는 줄과 바로 뒤 `    → ` 줄을 지운다
  (`strip_hook_model_output`). ③ 끝 상태에서 `.local/repo-hooks/<저장소>/` 는 `pre-push`·`pre-commit` 있음만, 홈
  `.git/hooks/pre-push` 는 있음과 서명(`pm pre-push gate`)만 견주고 bare `core.hookspath` 값은 그대로 견준다(`hook_model_state`).
  Rust 가 ① 의 단계에서 훅 줄을 내면 차이로 남는다. ④ 부트스트랩 묶음에서 Rust 판은 Python 판이 쓴 훅을 지금 내용과 다르다고 보고
  다시 쓴다(D11). 단계 앞 홈에서 보호 훅 폴더에 Python sidecar `engine-root` 가 있는 저장소의 `[알림·0단계] <저장소> 보호 훅의 훅
  파일이 …` 줄과, 홈 `pre-push` 가 서명 있고 `hook git home-pre-push` 를 부르지 않을 때의 `✓ PM 홈 pre-push 훅을 다시 썼다…` 줄만 Rust
  표준 오류에서 지운다(`strip_hook_migration_notices`, 조건은 `python_written_hooks`). 저장소마다·PM 홈 한 줄씩만 지워 같은 알림이 두 번
  나오면 남은 줄이 차이로 남는다.
- 뒤 단계 현황 절(T-1119 설계 12.4절, R6-03 설계 15.3절·R7-05 가 좁힘): 현황 문서의 `harnesses`(R6-03)와 `conf.ctx_budget`(R7-05)은 옮겨
  그대로 맞댄다. Python 표준 오류에서 Rust 판에 없는 추론 경고(`경고: 설치 기록` 으로 시작하고 `형식이 올바르지 않아`·`유효한 하네스가
  없어`·`보다 새롭습니다 — 해석하지 않고`·`읽을 수 없어 증거 추론` 가운데 하나가 든 줄)만 지운다. Rust 출력에 `harnesses` 나
  `conf.ctx_budget` 이 없으면 차이로 남는다(`strip_later_stage_status`). 명령 표기의 현황 갈래(R7-05, R7-04 다른 동작 1 의 연장):
  Python `conf.ctx_budget` 에서 status 가 error 인 하네스의 사유 글만 `` `pm_config.py add-harness `` 와 `` `pm_config.py apply` `` 를
  `pm config …` 표기로 바꾼다(`_ctx_status_notation`).
- 옮기지 않는 키의 R3-06 갈래(T-1119 설계 12.4절, 9단계까지): 현황 JSON 의 Python `conf.missing_required` 와 Rust `conf.unknown` 에서
  `runtime.py` 를 지운다. init 표준 출력의 `  ⚠ 엔진이 모르는 local.conf 키: …` 줄은 Rust 줄의 목록에서 `` `runtime.py` `` 를 지운
  줄이 Python 줄과 같아야 하고 목록이 비면 Rust 줄을 지운다. `local-conf --keys` 는 Python 표의 `runtime.py` 행, `--keys --json` 은
  Python `keys[]` 의 `runtime.py` 행을 지운다(`strip_unported_key_rows`). 끝 상태의 `local.conf` 는 Python 쪽에만 있는 `runtime.py=`
  줄을 지운다(`unported_state`).
- 인자 해석 오류 문구의 키 표 갈래(T-1119 넓힘): 두 판 종료 코드 2, 표준 출력 같음, Python 표준 오류가 `사용법: local_conf.py
  --keys [--json]` 한 줄이고 Rust 표준 오류가 clap 오류 꼴이면 두 표준 오류를 같은 자리 표시로 바꾼다.
- 출하 핵심 묶음의 규칙 셋(T-1141, `shipcore_python_lines`, Python 구동기 출력만 고쳐 쓴다):
  엔진 사본 자리: Rust 판은 엔진 사본(`.project_manager/tools/` 아래)을 넣지 않는다. Python 목록(`files`)에서 원본 키가 판의
  `.project_manager/tools/` 아래인 줄을 빼고, 원본이 `.project_manager/tools/` 아래인 manifest 항목(`entry`)은 상태 칸을 `engine` 으로
  바꾸고 그 항목의 출하 줄(`ship`)을 뺀다.
  진입 스크립트 자리: Rust 판은 판 맨 위 진입 스크립트 넷(`pm-config.sh`·`.cmd`, `pm-update.sh`·`.cmd`)을 넣지 않는다(R6-07 설계,
  실행 파일 안 틀이 대신한다). Python 목록에서 내는 자리가 그 넷인 줄을 뺀다.
  그리기 원본 표기: Python 그리기 오류 글의 원본 표기는 체크아웃 절대 경로(`(<저장소 뿌리>/<키>)`)이고 Rust 는 출하 파일 키(`(<키>)`)다
  (설계 D1). `draw` 줄에서 저장소 뿌리 앞부분을 떼고 Windows 의 역사선을 `/` 로 본다.
- 6단계 설치 파일 쓰기·에이전트 카드 묶음(R6-02, `stage6_install.py`): 설치 구동기 Python 출력에는 '엔진 사본 자리'·'진입 스크립트
  자리' 를 늘 건다(`strip_install_engine_copy`): 계획 줄 가운데 대상이 홈의 `.project_manager/tools/` 아래이거나 홈 맨 위 진입 스크립트
  넷인 줄을 빼고 `  copied <수>` 를 뺀 계획 줄 수만큼 줄이며, 그 경로의 `[keep]`·`[lacking]` 줄과 끝 상태 트리·`git status` 의 그 경로도
  뺀다. 같은 날 백업 폴더(`.pm_import_backups/<날짜>/`) 아래의 그 자리 사본도 같다. 사례가 적은 이름 붙은 규칙
  여덟(`explain_install_case`)은 그 사례에만 건다.
  출하 파일 자리 링크 거절(D1): Python 0(링크를 백업하고 덮음), Rust 1·표준 출력 없음·표준 오류 `오류: dst 위치가 symlink 입니다: `
  한 줄·Rust 끝 상태가 실행 전과 같을 때.
  카드 자리 링크·폴더 거절(D2~D4): Rust 1·표준 출력 없음·표준 오류가 `[엔진 오류] UnsafeDestPathError: dst 위치가 symlink 입니다: `
  또는 `[엔진 오류] FileVsDirConflict: ` 한 줄·Rust 끝 상태가 실행 전과 같을 때(Python 은 링크를 따라 밖에 쓰거나 traceback).
  쓰기 중 OS 오류 한 줄(D5, D9): 두 판 1, 표준 출력 같음, Python 표준 오류가 앞 줄들 뒤 traceback 하나로 끝나고 그 끝 줄이
  `PermissionError: ` 로 시작하며 Rust 표준 오류가 같은 앞 줄들 뒤 `[엔진 오류] ` + 그 끝 줄 한 줄일 때. 끝 상태는 따로 맞댄다.
  설치 기록 읽기 실패는 엔진 오류(D6, D20): Python 0·표준 오류에 `경고: 설치 기록 형식이 올바르지 않아 ` 줄, Rust 1·표준 출력 없음·
  표준 오류가 `[엔진 오류] InstallReceiptError: 설치 기록 형식이 올바르지 않습니다 (` 한 줄이고 두 글의 괄호 안(경로: 사유)이 같으며
  Rust 끝 상태가 실행 전과 같을 때(board init 앞에서 멈춤).
  설치 기록 schema 를 보지 않음(D7): 두 판 0, Python 표준 오류의 `경고: 설치 기록 schema ` 줄을 뺀 글이 Rust 표준 오류와 같고 Rust
  표준 출력이 Python 표준 출력 뒤에 카드 줄(`  ✓ 에이전트 카드 N개를 …`)과 다시 열기 알림이 붙은 꼴이며, 끝 상태는 어댑터 트리에서 Rust
  쪽에만 있는 파일(그린 카드)을 빼면 같을 때.
  git 저장소가 아닌 설치 대상(D10): Python 0, Rust 1·표준 출력 없음·표준 오류가 `[엔진 오류] RuntimeError: git 저장소 최상위가
  아닙니다(`.git` 없음): ` 한 줄·Rust 끝 상태가 실행 전과 같을 때.
  init 인자 해석(clap)(D14): 종료 코드가 같고 0 이면 Python 표준 출력이 `usage: pm-config init` 으로, Rust 가 `Usage: pm config init`
  으로 시작하며 표준 오류가 같을 때, 2 면 표준 출력이 같고 Python 표준 오류가 `usage: pm-config` 로 시작해
  `error: unrecognized arguments: ` 를 담고 Rust 표준 오류가 clap 오류 꼴일 때.
  그리기 오류 글의 카드 원본 표기(D15): 두 판 1, Python 표준 오류의 `렌더 산출물 (<…>/pm_engine/agent_cards/<하네스>/<이름>)` 을 Rust
  표준 오류의 `렌더 산출물 (templates/<판>/<…>/<이름>)` 으로 바꾸면(이름이 같을 때만) 두 표준 오류가 같을 때.
  설치 기록 경고 줄 차례(D20): 두 판 0, Python 표준 오류에 `경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: ` 줄이 하나
  있고 Rust 표준 오류가 그 줄을 맨 앞으로 옮긴 Python 표준 오류와 같을 때(Rust 는 설치 기록을 board init 앞에서 읽는다).
- 규칙 10 닫힌 표준 출력 슬롯 만들기(T-1118 설계 D2, 9단계까지): 닫힌 표준 출력 사례에서 Python 종료 코드 1, Python 표준 오류에
  `git worktree add failed for '` 와 `(rc=141` 이 있고, Rust 종료 코드 0 이며 Rust 끝 상태에만 있는 슬롯이 대여 기록에 있을 때.
- 리뷰 집계 티켓 항목 형식 오류(D19, T-1134 F-001, Python 판은 고치지 않음): 추가 리뷰어 명령의 리뷰 집계 티켓 항목 값이 객체가 아닌
  사례에서만. Python 종료 코드 0·가짜 하네스 호출 1·기록 바뀜, Rust 종료 코드 1·호출 0·기록이 넣은 그대로·표준 출력 빔, Rust 표준
  오류가 `[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: <경로> <이름> — 리뷰 집계 티켓 항목 형식 오류(str)` 한 줄로 끝나고
  그 앞 줄들이 Python 표준 오류의 앞부분일 때(`explain_review_ticket_entry_not_object`).
- 부트스트랩 대조의 규칙 넷(T-1140 설계 20장, `bootstrap_outputs`·`bootstrap_state`, 9단계 표기 바꾸기까지):
  명령 표기: Python 표준 출력·오류의 `python3 .project_manager/tools/<도구>.py`·맨 `<도구>.py`(board·pm_config·worktree_pool·
  ticket_finish·pm_handoff·pm_log·pm_delegate·additional_reviewer)와 `pm-config`·`pm-config.py` 를 `pm <명령>` 으로 바꾼다. Rust 글은
  앞 티켓 공용 옛 꼴 둘(`python3 .project_manager/tools/pm_config.py task branch `, `pm-config verify `)만 `pm` 표기로 보고 나머지는
  그대로 맞댄다(Rust 가 옛 꼴로 돌아가면 차이). Python 환경 줄의 ` · python=<…>` 몫과 Python JSON `environment` 의 `python`·
  `python_argv`·`python_source` 칸도 이 규칙으로 뺀다.
  KST 시각: 머리 줄 `## PM …차 부트스트랩 (<YYYY-MM-DD HH:MM> KST)` 과 JSON `timestamp` 가 두 판에서 다르고 그 차가 2분 안일 때만 Python
  값을 Rust 값으로 둔다(시 단위로 다르면 차이).
  기록 시각: 두 글의 기록 시각(`YYYY-MM-DDTHH:MM:SS+00:00` 꼴만)을 차례로 맞댄다. 사례 시작 사본의 대여 기록에 있던 값은 두 판이 같아야
  하고, 새로 생긴 값만 Python 값을 같은 차례의 Rust 값으로 둔다.
  현지 날짜: 그 단계 TZ 로 잰 Python 실행 날짜와 Rust 실행 날짜가 다를 때만 끝 상태 pm_state 의 Python 실행 날짜를 Rust 실행 날짜로 둔다.
  인자 해석 오류 문구의 프로그램 이름에 `pm_bootstrap.py` 를 더한다.
  옮기지 않는 키의 부트스트랩 갈래(9단계까지): 같은 홈에서 Rust `pm board lint` 의 모르는 키 줄이 `runtime.py` 하나뿐이면
  (`refresh_count_adjust` 가 1) Rust 글의 lint 수(`N warnings`, 0 이면 `clean`)와 막는 lint 경고의 총계·대표 항목(그 줄이 대표에
  있으면 줄을 빼고 대표 수, 없으면 생략 수)에서 그 몫 하나를 뺀다.
- 핸드오프 묶음의 규칙 셋(T-1139, `handoff_python_outputs`·`handoff_python_state`, Python 쪽만 고쳐 쓴다):
  명령 표기(설계 D15): Python 안내 글의 옛 명령 표기 여섯(`` `board.py live-test record` ``, `` `pm_delegate.py raw --unfinished` ``,
  `` `pm-config.py task reopen `` , `` `pm_log.py archive --before `` , `` `domain.py capture `` , `` `pm-config task todo done `` )을 Rust 판
  표기(`pm board …`, `pm delegate …`, `pm config …`, `pm log …`, `pm domain …`)로 바꾼다. 백틱으로 시작하는 그 꼴만 바꾼다.
  현지 날짜: 장치가 실행 환경(TZ 포함)으로 잰 현지 날짜(Python 실행 직전, Rust 실행 직후)가 다를 때(두 실행 사이에 자정이 지남)만.
  두 표준 출력의 `[참고] 날짜: <날짜>,` 가 저마다 그 실행의 잰 날짜와 같을 때 Python 출력과 끝 상태(log·대시보드·pm_state)의 Python
  날짜를 Rust 날짜로 바꾼다. 잰 날짜가 같으면 출력 날짜가 달라도 설명하지 않는다(Rust 가 UTC 날짜를 쓰는 잘못이 드러난다).
  기록 시각: 대여 기록의 `"recorded_at": "<시각>"` 값은 실행한 초라 두 판이 다르다. 두 끝 상태의 값 수가 같고 값마다 시각 오프셋이 같고
  차가 60초 안일 때만 Python 값을 차례대로 Rust 값으로 바꾼다(두 판을 차례로 돌리는 사이의 초다. 느린 Windows 에서 10초를 넘는다).
  그 밖의 칸은 그대로 맞댄다.
  인자 해석 오류 문구(규칙 4)의 프로그램 이름에 `pm_handoff.py` 를 더한다.
- log·adr·domain 묶음의 규칙 둘(R5-02, `logadr_python_outputs`·`logadr_python_tree`, Python 쪽만 고쳐 쓴다):
  명령 표기(R5-02 다른 동작 15): archive 조각 머리 `` > `pm_log.py archive -- ``, checkpoint 중단 글의 `pm_bootstrap.py --task 이름`,
  모순 안내 재생성 줄의 `python3 .project_manager/tools/contradiction_lint.py` 를 `pm log archive`·`pm bootstrap`·
  `pm adr contradiction-lint` 로 바꾼다. 끝 파일은 log/archive 아래 파일만, 두 판이 다를 때만 본다.
  R7-04(T-1146 다른 동작 1)가 더한 대상: ctx 안내·전언 경고의 `` `python3 .project_manager/tools/pm_log.py `` 둘(tail, checkpoint),
  `(Windows는 `py -3`)` 지우기, 진행 중 작업 두 줄의 `` `python3 .project_manager/tools/pm_delegate.py `` 꼬리(ticket copies·raw),
  할 일 두 줄의 `` `pm-config task todo ``, 복구 포인터의 `` `python3 .project_manager/tools/pm_bootstrap.py --task ``, 한도 기록
  안내의 `` `pm_config.py apply` ``. 모두 백틱으로 시작하는 그 꼴만 바꾼다.
  현지 날짜: 장치가 실행 환경으로 잰 현지 날짜(Python 실행 직전, Rust 실행 직후)가 다를 때만 Python 출력과 두 판이 다른 끝 파일의
  Python 날짜를 Rust 날짜로 바꾼다.
  인자 해석 오류 문구(규칙 4)의 프로그램 이름에 `pm_log.py`·`pm_adr.py`·`contradiction_lint.py`·`domain` 을 더한다(R7-04 가
  `pm_principles.py` 를 더함).
- 묶음 종결 묶음의 규칙(R4-13 설계 13장, `close_cases.py`, `explain_close`). 두 판이 따로 지은 홈의 단계마다 (종료 코드, 표준
  출력, 표준 오류)와 끝 상태를 맞댄다. 규칙은 그 D 번호 동작이 실제로 나는 꼴에서만 건다:
  D1 옛 인자·복구 인자: Rust 2·표준 출력 없음·표준 오류가 clap 꼴이고 옮기지 않는 인자(`--section`, 복구 인자 넷, `--repo`/`--slot`) 가운데
  하나를 모르는 인자로 들 때. 그 사례의 Rust 끝 상태는 시작 상태와 같아야 한다(Python 은 받아 돌거나 다른 글로 거절).
  D3 `.git` 없는 대여 슬롯: 두 판 1, Rust 표준 오류가 `[엔진 오류] RuntimeError: 슬롯 '…' 의 폴더 … 에 `.git` 이 없다` 한 줄이고 Rust 끝 상태가
  시작 상태와 같을 때.
  D4 재배치 충돌을 그대로 둠: 두 판 1, 표준 출력 같음, 두 표준 오류가 git 글(G)만 같은 두 꼴(`재배치 충돌 — 원상 복구했다. …: G`,
  `재배치 충돌 — 그대로 두었다(<트리>). …: G`)일 때. 끝 상태의 작업 트리 칸(상태·index·진행 중 표지·HEAD)과 코드 커밋 목록은 Python 표지가
  없고 Rust 표지가 `rebase-merge` 하나이며 Python 코드 커밋 목록이 Rust 목록 안에 같은 차례로(메시지·부모·바뀐 경로·트리가 모두 같게)
  있을 때만 빼고 맞댄다.
  D5 머지 실패를 그대로 둠: D4 와 같은 꼴(`머지 충돌 — 원상 복구했다(merge --abort). …: G`, `머지 실패 — 그대로 두었다(<트리>). …: G`)에서
  통합 트리 칸을 Rust 표지가 `MERGE_HEAD` 하나일 때만 뺀다.
  D6 dry-run 계획 끝까지: dry-run 인자이고 Python 1·Rust 0, Python 표준 오류가 `[5/7]` 남은 변경 막음 두 줄뿐, Rust 표준 오류 없음, Python
  표준 출력이 Rust 표준 출력의 앞부분이고 나머지에 `git rebase` 계획 줄이 있을 때.
  D7 커밋 단계가 남은 경로를 올림: Python 1·Rust 0, Python 표준 오류가 `[4/7]` 의 `error: pathspec '…' did not match any file(s) known to git`
  커밋 실패 두 줄뿐, Python 표준 출력이 Rust 표준 출력의 앞부분일 때. 끝 상태는 맞대지 않고 Rust 끝 상태가 끝난 꼴인지 본다(묶음 기록
  closed, 저장소 넷 깨끗, 표지 없음, 작업 트리 HEAD 가 묶음 브랜치, 멤버마다 log 머리 기록 하나, 멤버 명세가 done 폴더에만, board·PM 홈·
  코드의 새 커밋 메시지가 `_CLOSE_COMPLETED_MESSAGES` 와 같음).
  D8 묶음 ID 꼴: `--cluster` 값이 `C-` 로 시작하지 않고 Rust 2·표준 출력 없음·clap 꼴 표준 오류가 `--cluster는 board 묶음 기록 id 형식이어야
  합니다` 를 들며 Rust 끝 상태가 시작 상태와 같을 때.
  D10 board 완료 엔진 오류: 두 판 1, Python 표준 출력이 Rust 표준 출력에서 `[2/4]` 의 받아 둔 빈 줄(`  `)을 board 완료 traceback 으로 바꾼
  꼴이고, Rust 표준 오류가 그 traceback 끝 줄 앞에 `[엔진 오류] ` 를 붙인 한 줄, Python 표준 오류가 board 완료 실패·완료 기록 중단·`[3/7]`
  세 덩이일 때.
  D12 `[완료]` 꼬리 건수: Python `[완료] <T> 기록 완료.` 줄의 꼬리를 그 멤버 덩이의 `⚠` 머리 줄 건수로 다시 써서 Rust 줄과 같아질 때.
  D14 인자 오류 글 꼴: 두 판 2, 표준 출력 같음, Python 표준 오류가 `ticket_finish.py` argparse 오류 꼴, Rust 표준 오류가 clap 오류 꼴일 때.
  D15 도움말 꼴: 두 판 0, `--help` 인자, Python 표준 출력이 `usage: ticket_finish.py` 로, Rust 표준 출력이 `ticket 완료 시 PM 기록` 으로
  시작하고 둘 다 dry-run 도움말 글(`묶음 검증 명령은 실제로 실행한다`)을 들 때.
  완료 시각(맞대기 정규화, 알려진 차이로 세지 않음): board 명세의 `completed_at` 값은 실행한 초라 두 판이 다르다. 같은 파일의 값 수가 같고
  차가 `CLOSE_TIME_WINDOW_SECONDS` 안일 때만 Python 값을 Rust 값으로 둔다.
- 실행 파일 배포 묶음의 규칙(R6-07, `dist_outputs`): '판 기록' 에 `upstream show` 의 Rust 마지막 `release: ` 줄, '미룬 훅 세트 검사' 에
  `upstream set` 의 Python 보호 훅 sidecar 경고 두 줄 짝.
- 갱신 묶음의 규칙(T-1149, `update_outputs`·`update_tree`): 판 기록·미룬 훅 세트 검사·갱신 잠금·임시 자리·사용자 수정 백업을 새로
  두고 엔진 사본 자리·출하 파일 기록에 끝 트리 대상을 더한다. 조건은 두 함수 설명과 README "R6-06 규칙" 절에 있다. 인자 해석 오류
  문구의 프로그램 이름에 `pm_update.py` 를 더한다.
- 설치 묶음의 규칙(T-1152, `import_outputs`·`import_state`, R6-05 설계 표 10.2): 출하 원본 줄·board 분리 복사 줄·
  local.conf 백업 줄을 새로 두고 엔진 사본 자리·진입 스크립트 자리·판 기록·출하 파일 기록·갱신 잠금·임시 자리·그리기 오류 글의 카드
  원본 표기에 설치 갈래를 더한다. 조건은 두 함수 설명에 있다.
- 옮기지 않는 키의 R9-03 넓힘(T-1177, R9-05 가 지운다): Rust 판은 v1.10 구표기 키를 따로 읽지 않고 모르는 키로 보며, `upstream.rev`·
  `upstream.seen_rev` 키 표 행과 키 속성 `readonly` 를 지웠다. 대상 키는 `runtime.py`, `upstream.rev`, `upstream.seen_rev` 와 Python
  `conf_schema.is_legacy_key` 가 참인 키다(`_is_unported_key`). lint·init 의 Rust 모르는 키 줄 목록과 현황 JSON 의 Rust
  `conf.unknown` 에서 대상 키를 빼고, Python lint 의 구표기 안내 줄(`[local-conf] <경로>: · `키` → …`)을 지우고 머리 줄 총수를 지운 줄
  수만큼 줄인다(`refresh` 건수 줄도 같은 상태의 Python `lint` 로 같은 수를 뺀다). 현황 JSON 은 Python `conf.legacy` 칸을 지운다. 키 표
  JSON 은 Python 행의 대상 키 행과 `readonly` 칸을 지우고 두 쪽 `upstream.path` 행의 `description`·`unset` 을 뺀다. 키 표 글은 Python
  대상 키 행을 지우고 두 쪽 `[upstream]` 절의 머리 줄과 `upstream.path` 행을 뺀다(열 너비와 설명 글이 바뀌었다).
- 닫은 차수 칸(T-1177 K4, R9-05 가 지운다): Rust 판은 핸드오프 종료 기록이 task 행에 `closed_session` 을 적는다. 끝 상태의
  `worktree-leases.json` 에서 Rust task 행의 그 칸을 지운 글이 Python 글과 같을 때만 맞춘다(`closed_session_state`).
"""
import datetime
import json
import os
import re
from pathlib import Path

RULE_LINE_ENDING = "줄 끝"
RULE_CTYPES_ERROR_DOT = "Windows ctypes 오류 글의 마침표"
RULE_WINDOWS_LEFT_DESCENDANT = "Windows 부모 종료 뒤 남은 손자"
RULE_WINDOWS_PATH_ORDER = "Windows 경로 정렬 차례"
RULE_WINDOWS_BYPASS_LOG_SEPARATOR = "Windows 우회 기록 경로의 구분자"
RULE_WINDOWS_OPEN_ERRNO = "Windows 파일 열기 오류 글"
RULE_YAML_ERROR_TEXT = "YAML 오류 문구"
RULE_ENGINE_ERROR_LINE = "엔진 오류 줄"
RULE_PARSE_ERROR_TEXT = "인자 해석 오류 문구"
RULE_NO_ID = "id 없는 티켓"
RULE_NON_MAPPING = "머리말이 매핑이 아님"
# 쓰는 명령 시나리오의 끝 상태 규칙 — Rust `prefix delete` 는 비운 등록부를 board git 에 커밋한다(Python 은 커밋하지 않아
# 다음 동기에도 원격에 오르지 않는다, T-1115 설계와 다른 점). 작업 트리와 원격이 같고 board git 커밋만 다를 때만 맞는다.
RULE_PREFIX_DELETE_COMMIT = "prefix delete 커밋"
# `idea list` 의 글 아닌 title — Python 은 값 꼴마다 다른 traceback(`'int' object is not subscriptable`, list 는 format 오류,
# dict 는 `KeyError: slice(…)`), Rust 는 칸·파일·형 이름을 말하는 엔진 오류 한 줄. 형 이름이 같을 때만 맞는다.
RULE_IDEA_TITLE = "idea 제목 꼴"
RULE_UNPORTED_KEY = "옮기지 않는 키"
RULE_HOOK_MODEL = "보호 훅 모형"
RULE_CLOSED_STDOUT_SLOT = "닫힌 표준 출력 슬롯 만들기"
RULE_LATER_STAGE_STATUS = "뒤 단계 현황 절"
RULE_ENGINE_COPY = "엔진 사본 자리"
RULE_ENTRY_SCRIPTS = "진입 스크립트 자리"
RULE_RENDER_SOURCE = "그리기 원본 표기"
RULE_COMMAND_NOTATION = "명령 표기"
RULE_KST_TIME = "KST 시각"
RULE_RECORD_TIME = "기록 시각"
RULE_LOCAL_DATE = "현지 날짜"
RULE_DEST_LINK_REFUSAL = "출하 파일 자리 링크 거절"
RULE_CARD_PLACE_REFUSAL = "카드 자리 링크·폴더 거절"
RULE_WRITE_OS_ERROR = "쓰기 중 OS 오류 한 줄"
RULE_RECEIPT_READ_ERROR = "설치 기록 읽기 실패는 엔진 오류"
RULE_RECEIPT_SCHEMA = "설치 기록 schema 를 보지 않음"
RULE_NOT_GIT_TARGET = "git 저장소가 아닌 설치 대상"
RULE_INIT_CLAP = "init 인자 해석(clap)"
RULE_CARD_RENDER_SOURCE = "그리기 오류 글의 카드 원본 표기"
RULE_RECEIPT_WARNING_ORDER = "설치 기록 경고 줄 차례"
RULE_REVIEW_TICKET_ENTRY_NOT_OBJECT = "리뷰 집계 티켓 항목 형식 오류(D19)"
RULE_SHIPPED_RECORD = "출하 파일 기록"
RULE_ADAPTER_SOURCE = "어댑터 원본 표기"
RULE_CHECK_TAIL = "검사 끝 줄"
RULE_CLOSE_RETIRED_ARGUMENT = "D1 옛 인자·복구 인자"
RULE_CLOSE_SLOT_WITHOUT_GIT = "D3 .git 없는 대여 슬롯"
RULE_CLOSE_REBASE_LEFT = "D4 재배치 충돌을 그대로 둠"
RULE_CLOSE_MERGE_LEFT = "D5 머지 실패를 그대로 둠"
RULE_CLOSE_DRY_RUN_PLAN = "D6 dry-run 계획 끝까지"
RULE_CLOSE_COMMIT_STAGES = "D7 커밋 단계가 남은 경로를 올림"
RULE_CLOSE_CLUSTER_ID_FORM = "D8 묶음 ID 꼴"
RULE_CLOSE_BOARD_COMPLETE_ENGINE = "D10 board 완료 엔진 오류"
RULE_CLOSE_FINISHED_TAIL = "D12 [완료] 꼬리 건수"
RULE_CLOSE_ARGUMENT_TEXT = "D14 인자 오류 글 꼴"
RULE_CLOSE_HELP = "D15 도움말 꼴"
RULE_REVISION_RECORD = "판 기록"
RULE_DEFERRED_HOOK_CHECK = "미룬 훅 세트 검사"
RULE_UPDATE_LOCKS = "갱신 잠금·임시 자리"
RULE_USER_EDIT_BACKUP = "사용자 수정 백업"
RULE_SHIPPED_SOURCE_LINE = "출하 원본 줄"
RULE_BOARD_SPLIT_COPY = "board 분리 복사 줄"
RULE_CONF_BACKUP_LINE = "local.conf 백업 줄"
# 하네스 설정 반영 묶음(R7-05 D2): Python 갱신은 전송·완료 두 프로세스가 각각 계획해 가짜 하네스 호출이 두 벌이다. 갱신 단계에서 Python 호출
# 목록이 Rust 호출 목록을 그대로 두 번 이은 것일 때만 한 벌로 맞댄다(`harness_ctx_cases.calls_rule`).
RULE_UPDATE_QUERY_ONCE = "갱신 조회 한 번"
RULE_ENTRY_SCRIPT_BODY = "진입 스크립트 본문"
RULE_NO_VERDICT_REASON = "판정 실패 사유"
# 훅 세트 판정 대상이 두 판에서 다르다(R7-09 다른 동작 D1·D2·D8): Python 은 옛 래퍼·디스패처 진입점을, Rust 는 출하본의 `pm hook` 진입점을 본다.
RULE_HOOK_JUDGMENT_DIFFERS = "두 판 훅 판정 다름"
# 다리 클론 단계(R9-02, v2.1.0 까지): 쓰는 Rust `pm update` 는 local.conf 의 v1 전용 키(`runtime.py`·`upstream.*`)를 백업 뒤 지운다. Python
# 판은 그 줄을 두고 쓴다(`update_outputs`·`update_tree`).
RULE_BRIDGE_CLONE = "다리 클론 단계"
RULE_CLOSED_SESSION = "닫은 차수 칸"
RULE_NAMES = (RULE_CLOSED_SESSION, RULE_LINE_ENDING, RULE_CTYPES_ERROR_DOT, RULE_WINDOWS_LEFT_DESCENDANT, RULE_WINDOWS_PATH_ORDER,
              RULE_WINDOWS_BYPASS_LOG_SEPARATOR, RULE_WINDOWS_OPEN_ERRNO,
              RULE_YAML_ERROR_TEXT, RULE_ENGINE_ERROR_LINE, RULE_PARSE_ERROR_TEXT, RULE_NO_ID,
              RULE_NON_MAPPING, RULE_PREFIX_DELETE_COMMIT, RULE_IDEA_TITLE, RULE_UNPORTED_KEY,
              RULE_HOOK_MODEL, RULE_CLOSED_STDOUT_SLOT, RULE_LATER_STAGE_STATUS, RULE_ENGINE_COPY, RULE_ENTRY_SCRIPTS,
              RULE_RENDER_SOURCE, RULE_COMMAND_NOTATION, RULE_KST_TIME, RULE_RECORD_TIME, RULE_LOCAL_DATE,
              RULE_DEST_LINK_REFUSAL, RULE_CARD_PLACE_REFUSAL, RULE_WRITE_OS_ERROR, RULE_RECEIPT_READ_ERROR,
              RULE_RECEIPT_SCHEMA, RULE_NOT_GIT_TARGET, RULE_INIT_CLAP, RULE_CARD_RENDER_SOURCE,
              RULE_RECEIPT_WARNING_ORDER, RULE_REVIEW_TICKET_ENTRY_NOT_OBJECT, RULE_SHIPPED_RECORD, RULE_ADAPTER_SOURCE, RULE_CHECK_TAIL,
              RULE_CLOSE_RETIRED_ARGUMENT, RULE_CLOSE_SLOT_WITHOUT_GIT, RULE_CLOSE_REBASE_LEFT,
              RULE_CLOSE_MERGE_LEFT, RULE_CLOSE_DRY_RUN_PLAN, RULE_CLOSE_COMMIT_STAGES, RULE_CLOSE_CLUSTER_ID_FORM,
              RULE_CLOSE_BOARD_COMPLETE_ENGINE, RULE_CLOSE_FINISHED_TAIL, RULE_CLOSE_ARGUMENT_TEXT, RULE_CLOSE_HELP,
              RULE_REVISION_RECORD, RULE_DEFERRED_HOOK_CHECK, RULE_UPDATE_LOCKS, RULE_USER_EDIT_BACKUP,
              RULE_SHIPPED_SOURCE_LINE, RULE_BOARD_SPLIT_COPY, RULE_CONF_BACKUP_LINE, RULE_UPDATE_QUERY_ONCE,
              RULE_ENTRY_SCRIPT_BODY,
              RULE_NO_VERDICT_REASON, RULE_HOOK_JUDGMENT_DIFFERS, RULE_BRIDGE_CLONE)
PARSE_ERROR_EXIT_CODE = 2

_PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE = os.name == "nt"
# 경고 줄의 괄호는 다음 안내 줄(`  · frontmatter …`) 바로 앞에서 닫힌다.
_YAML_ERROR_RE = re.compile(
    r"\((ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): .*?\)\n(?=  · )", re.S
)
# 잡지 않은 PyYAML 예외 — 프레임 줄 뒤 첫 들여쓰지 않은 줄이 `yaml.…<이름>: …` 이고 그 뒤 위치 글 줄들이 끝까지 이어진다.
# 위치 글 줄에 다른 traceback 이나 예외 연쇄 안내가 끼면 맞지 않는다(traceback 중간에만 YAML 예외가 있는 꼴).
_YAML_TRACEBACK_RE = re.compile(
    r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*yaml\.(?:[a-z_]+\.)*"
    r"(ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): [^\n]*\n"
    r"(?:(?!Traceback \(most recent call last\):|During handling of the above exception|"
    r"The above exception was the direct cause)[^\n]*\n)*\Z"
)
_YAML_ENGINE_LINE_RE = re.compile(
    r"\[엔진 오류\] (ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): [^\n]*\n\Z"
)
_YAML_TRACEBACK_PLACEHOLDER = "<YAML 예외 {}>\n"
# `[WinError N] 글.: '경로'` 의 글 끝 마침표(ctypes 로 만든 OS 오류의 꼴).
_CTYPES_ERROR_DOT_RE = re.compile(r"(\[WinError \d+\] [^\n\[\]:']*[^\n\[\]:'.])\.(: ')")
_TRACEBACK_RE = re.compile(
    r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*(?:[A-Za-z_][A-Za-z0-9_]*\.)*((?:[A-Za-z]+Error|TimeoutExpired): [^\n]*)\n"
)
# traceback 덩어리 하나(끝 줄 포함) — 규칙 5·6 이 끝 줄을 읽고 떼는 데 쓴다.
_TRACEBACK_BLOCK_RE = re.compile(r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*([^\n]*)\n\Z")
_NO_ID_LAST_LINE = "KeyError: 'id'"
_NON_MAPPING_PYTHON_RES = (
    re.compile(r"\AAttributeError: '([a-z]+)' object has no attribute 'get'\Z"),
    re.compile(r"\ATypeError: '([a-z]+)' object does not support item assignment\Z"),
    re.compile(r"\ATypeError: list indices must be integers or slices, not str\Z"),
)
_NON_MAPPING_RUST_RE = re.compile(r"\[엔진 오류\] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — [^\n]* \(([a-z]+)\)\n\Z")
_NON_MAPPING_PLACEHOLDER = "<머리말 매핑 아님 {}>\n"
_IDEA_TITLE_PYTHON_RES = (
    (re.compile(r"\ATypeError: '([a-z.]+)' object is not subscriptable\Z"), None),
    (re.compile(r"\ATypeError: unsupported format string passed to list\.__format__\Z"), "list"),
    (re.compile(r"\AKeyError: slice\(None, 60, None\)\Z"), "dict"),
)
_IDEA_TITLE_RUST_RE = re.compile(r"\[엔진 오류\] TypeError: idea 머리말 title 이 글이 아닙니다 — [^\n]* \(([a-z.]+)\)\n\Z")
_IDEA_TITLE_PLACEHOLDER = "<idea 제목 꼴 {}>\n"
_ARGPARSE_ERROR_RE = re.compile(
    r"\Ausage: [^\n]*\n(?:[^\n]*\n)*?(?:board\.py|pm-config|worktree_pool\.py|pm_bootstrap\.py|pm_handoff\.py|pm_delegate\.py|additional_reviewer\.py|pm_log\.py|pm_adr\.py|contradiction_lint\.py|domain|pm_principles\.py|pm_update\.py)(?: [a-z-]+)*: error: [^\n]*\n\Z")
_PERMISSION_PREFIX = "PermissionError: [Errno 13] Permission denied: "
_CLAP_ERROR_RE = re.compile(r"\Aerror: [^\n]*\n(?:[^\n]*\n)*For more information, try '--help'\.\n\Z")
_PARSE_ERROR_PLACEHOLDER = "<인자 해석 오류>\n"
_LINT_HEAD_RE = re.compile(r"^⚠️  (\d+) lint issue\(s\)(.*)$", re.M)
_UNPORTED_KEY = "`runtime.py`"
# lint 0건 줄.
_NO_LINT_ISSUES = "✓ no lint issues"
_UNKNOWN_KEY_LINE_RE = re.compile(r"^(\s*(?:✗ )?\[local-conf-unknown-key\] [^\n]*?엔진이 모르는 local\.conf 키: )([^\n]*?)"
                                  r"( \(오타 또는 폐기 키[^\n]*)\n", re.M)


_HOOK_STDOUT_PREFIX = "✓ 보호 브랜치 pre-push + pre-commit 훅 "
# 보호 훅 모형 ② — `repo protected <이름>` 보기의 훅 줄(두 판)과 바로 뒤 고칠 길 줄.
_HOOK_VIEW_PREFIXES = ("  훅 sidecar: ", "  훅: ")
_HOOK_VIEW_FOLLOW = "    → "
# 보호 훅 모형 ① 의 단계 — 보호 목록 쓰기(`repo protected <이름> <값>`)와 `upstream set`.
_PROTECTED_ARGV = ("config", "repo", "protected")
_UPSTREAM_SET_ARGV = ("config", "upstream", "set")
# 보호 훅 모형 ③ — 끝 상태에서 있음만 견주는 보호 훅 파일 이름과 홈 훅 서명.
HOOK_MODEL_FILES = ("pre-push", "pre-commit")
HOME_HOOK_SIGNATURE = b"pm pre-push gate"
# 보호 훅 모형 ④ — Rust 가 Python 판 훅을 다시 쓸 때의 알림 줄과 Python 판 훅을 알아보는 표지.
_HOME_HOOK_REWRITTEN = "✓ PM 홈 pre-push 훅을 다시 썼다(설치된 훅이 지금 pm 이 쓸 내용과 달랐다).\n"
_HOOK_RECONCILED = "[알림·0단계] {} 보호 훅의 훅 파일이 지금 값과 달라 이 clone 의 훅을 다시 설치했습니다.\n"
_PYTHON_HOOK_SIDECAR = "engine-root"
_RUST_HOME_HOOK_CALL = b" hook git home-pre-push\n"
_KEYS_USAGE = "사용법: local_conf.py --keys [--json]\n"
_INIT_UNKNOWN_KEY_RE = re.compile(r"^(  ⚠ 엔진이 모르는 local\.conf 키: )([^\n]*?)( \(오타 또는 폐기 키[^\n]*)\n", re.M)
_INSTALL_RECORD_WARNING = "경고: 설치 기록"
# Rust 판에 없는 설치 기록 추론 경고(R6-03 설계 C1). 미등록 하네스·유령 경고는 두 판이 같은 글을 낸다.
_INFERENCE_WARNINGS = ("형식이 올바르지 않아", "유효한 하네스가 없어", "보다 새롭습니다 — 해석하지 않고", "읽을 수 없어 증거 추론")
# 규칙 '명령 표기' 의 현황 갈래(R7-05, R7-04 다른 동작 1 의 연장): `conf.ctx_budget.<하네스>.reason`(status error) 글의 백틱 명령 둘.
_CTX_STATUS_NOTATIONS = (("`pm_config.py add-harness ", "`pm config add-harness "), ("`pm_config.py apply`", "`pm config apply`"))
_UNPORTED_KEY_NAME = "runtime.py"
_UNPORTED_CONF_LINE = "runtime.py="
# R9-03 이 Rust 키 표에서 지운 키(옮기지 않는 키에 더함).
_UNPORTED_KEY_NAMES = (_UNPORTED_KEY_NAME, "upstream.rev", "upstream.seen_rev")
_UPSTREAM_PATH_KEY = "upstream.path"
_UPSTREAM_GROUP_HEAD = "[upstream]"
_READONLY_FIELD = "readonly"
_PYTHON_CONF_SCHEMA = Path(__file__).resolve().parents[2] / ".project_manager" / "tools" / "pm_engine" / "domain" / "conf_schema.py"
# Python lint 의 구표기 안내 줄(`[local-conf] <경로>: · `키` → …`).
_LEGACY_GUIDANCE_RE = re.compile(r"^ *(?:✗ )?\[local-conf\] [^\n]*?: · `([^`\n]+)` → [^\n]*\n", re.M)
_python_conf_schema_module = None


def _python_conf_schema():
    """Python 판 `conf_schema` 모듈(구표기 판정). 한 번만 읽는다."""
    global _python_conf_schema_module
    if _python_conf_schema_module is None:
        import importlib.util
        spec = importlib.util.spec_from_file_location("twoway_python_conf_schema", _PYTHON_CONF_SCHEMA)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        _python_conf_schema_module = module
    return _python_conf_schema_module


def _is_unported_key(key: str) -> bool:
    """옮기지 않는 키 — R9-03 이 Rust 키 표에서 지운 키와 Python 구표기 키."""
    return key in _UNPORTED_KEY_NAMES or _python_conf_schema().is_legacy_key(key)


def _is_unported_listed(listed: str) -> bool:
    """모르는 키 줄 목록의 한 칸(`` `키` ``)이 옮기지 않는 키인가."""
    return listed.startswith("`") and listed.endswith("`") and _is_unported_key(listed[1:-1])
_CLOSED_STDOUT_MARKS = ("git worktree add failed for '", "(rc=141")


def _without_view_hook_lines(data: bytes) -> bytes:
    """보호 훅 모형 ② — 보기의 훅 줄과 바로 뒤 `    → ` 줄 하나를 지운다."""
    kept, skip_follow = [], False
    for line in data.decode("utf-8", "replace").splitlines(keepends=True):
        if skip_follow and line.startswith(_HOOK_VIEW_FOLLOW):
            skip_follow = False
            continue
        skip_follow = line.startswith(_HOOK_VIEW_PREFIXES)
        if not skip_follow:
            kept.append(line)
    return "".join(kept).encode("utf-8")


def strip_hook_model_output(argv: list[str], python_stdout: bytes, rust_stdout: bytes) -> tuple[bytes, bytes, bool]:
    """보호 훅 모형 ①② — 단계 인자 `argv`(`config …`)에 따라 두 표준 출력을 고쳐 쓴다. (Python, Rust, 고쳐 쓴 줄이 있었나)."""
    head = tuple(argv[:3])
    python_out, rust_out = python_stdout, rust_stdout
    if (head == _PROTECTED_ARGV and len(argv) == 5) or head == _UPSTREAM_SET_ARGV:
        python_out = "".join(line for line in python_stdout.decode("utf-8", "replace").splitlines(keepends=True)
                             if not line.startswith(_HOOK_STDOUT_PREFIX)).encode("utf-8")
    elif head == _PROTECTED_ARGV and len(argv) == 4:
        python_out, rust_out = _without_view_hook_lines(python_stdout), _without_view_hook_lines(rust_stdout)
    return python_out, rust_out, (python_out, rust_out) != (python_stdout, rust_stdout)


def _hook_model(hooks: dict) -> dict:
    """보호 훅 모형 ③ — `{상대 경로: 바이트}` 를 (`<저장소>/pre-push` 있음, 홈 `pre-push` 있음·서명) 꼴로 줄인다."""
    model = {}
    for relative, data in hooks.items():
        parts = relative.split("/")
        if parts[0] == "repo-hooks" and len(parts) == 3 and parts[2] in HOOK_MODEL_FILES:
            model[relative] = "있음"
        elif relative == "home/pre-push":
            model[relative] = "서명 있음" if HOME_HOOK_SIGNATURE in data else "서명 없음"
    return model


def python_written_hooks(home) -> tuple[frozenset[str], bool]:
    """보호 훅 모형 ④ 의 조건 — (보호 훅 폴더에 Python sidecar 가 있는 저장소들, 홈 `pre-push` 가 Python 판이 쓴 서명 있는 훅인가)."""
    hooks_root = home / ".project_manager" / ".local" / "repo-hooks"
    repos = frozenset(path.parent.name for path in hooks_root.glob(f"*/{_PYTHON_HOOK_SIDECAR}")) if hooks_root.is_dir() else frozenset()
    home_hook = home / ".git" / "hooks" / "pre-push"
    data = home_hook.read_bytes() if home_hook.is_file() else b""
    return repos, HOME_HOOK_SIGNATURE in data and _RUST_HOME_HOOK_CALL not in data


def strip_hook_migration_notices(rust_stderr: bytes, repos: frozenset[str], home_python: bool) -> tuple[bytes, list[str]]:
    """보호 훅 모형 ④ — 조건에 맞는 다시 쓰기 알림 줄을 Rust 표준 오류에서 지운다. 저장소 알림은 저장소마다, PM 홈 알림은 한 번씩만
    지우고(줄마다 첫 일치 하나) 같은 알림이 더 나오면 남겨 차이로 드러낸다. (고친 표준 오류, 적용한 규칙)."""
    drop = [_HOOK_RECONCILED.format(repo) for repo in sorted(repos)] + ([_HOME_HOOK_REWRITTEN] if home_python else [])
    lines = rust_stderr.decode("utf-8", "replace").splitlines(keepends=True)
    kept = []
    for line in lines:
        if line in drop:
            drop.remove(line)
        else:
            kept.append(line)
    if len(kept) == len(lines):
        return rust_stderr, []
    return "".join(kept).encode("utf-8"), [RULE_HOOK_MODEL]


def hook_model_state(python_state: dict, rust_state: dict) -> tuple[dict, dict, list[str]]:
    """보호 훅 모형 ③ — 두 끝 상태의 `hooks`(보호 훅 폴더와 홈 `.git/hooks/pre-push` 의 바이트)를 모형으로 바꾼 사본과 적용한 규칙.
    바이트가 같으면 규칙을 걸지 않는다."""
    python_hooks, rust_hooks = python_state.get("hooks"), rust_state.get("hooks")
    if not isinstance(python_hooks, dict) or not isinstance(rust_hooks, dict):
        return python_state, rust_state, []
    applied = [] if python_hooks == rust_hooks else [RULE_HOOK_MODEL]
    return {**python_state, "hooks": _hook_model(python_hooks)}, {**rust_state, "hooks": _hook_model(rust_hooks)}, applied


def _machine_document(data: bytes):
    """JSON 한 줄(`\n` 으로 끝남)이면 그 값, 아니면 None."""
    text = data.decode("utf-8", "replace")
    if not text.endswith("\n") or "\n" in text[:-1]:
        return None
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return None


def _dumped(value) -> bytes:
    return (json.dumps(value, ensure_ascii=False) + "\n").encode("utf-8")


def _ctx_status_notation(budget: object) -> bool:
    """현황 `conf.ctx_budget` 의 error 사유 글에서 Python 명령 표기 둘을 Rust 표기로 바꾼다(제자리). 바꿨으면 참."""
    changed = False
    if not isinstance(budget, dict):
        return False
    for entry in budget.values():
        if isinstance(entry, dict) and entry.get("status") == "error" and isinstance(entry.get("reason"), str):
            reason = entry["reason"]
            for old, new in _CTX_STATUS_NOTATIONS:
                reason = reason.replace(old, new)
            if reason != entry["reason"]:
                entry["reason"] = reason
                changed = True
    return changed


def strip_later_stage_status(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes) -> tuple[bytes, bytes, bytes, list[str]]:
    """뒤 단계 현황 절과 옮기지 않는 키(현황 JSON) — (Python 표준 출력, Python 표준 오류, Rust 표준 출력, 적용한 규칙)."""
    applied: set[str] = set()
    python_document = _machine_document(python_stdout)
    if isinstance(python_document, dict) and "schema" in python_document:
        conf = python_document.get("conf")
        if isinstance(conf, dict):
            if _ctx_status_notation(conf.get("ctx_budget")):
                applied.add(RULE_COMMAND_NOTATION)
            missing = conf.get("missing_required")
            if isinstance(missing, list) and _UNPORTED_KEY_NAME in missing:
                conf["missing_required"] = [key for key in missing if key != _UNPORTED_KEY_NAME]
                applied.add(RULE_UNPORTED_KEY)
            if "legacy" in conf:
                del conf["legacy"]
                applied.add(RULE_UNPORTED_KEY)
        if applied:
            python_stdout = _dumped(python_document)
        lines = python_stderr.decode("utf-8", "replace").splitlines(keepends=True)
        kept = [line for line in lines
                if not (line.startswith(_INSTALL_RECORD_WARNING) and any(mark in line for mark in _INFERENCE_WARNINGS))]
        if len(kept) != len(lines):
            applied.add(RULE_LATER_STAGE_STATUS)
            python_stderr = "".join(kept).encode("utf-8")
    rust_document = _machine_document(rust_stdout)
    if isinstance(rust_document, dict) and "schema" in rust_document and isinstance(rust_document.get("conf"), dict):
        unknown = rust_document["conf"].get("unknown")
        if isinstance(unknown, list) and any(isinstance(key, str) and _is_unported_key(key) for key in unknown):
            rust_document["conf"]["unknown"] = [key for key in unknown if not (isinstance(key, str) and _is_unported_key(key))]
            applied.add(RULE_UNPORTED_KEY)
            rust_stdout = _dumped(rust_document)
    return python_stdout, python_stderr, rust_stdout, [name for name in RULE_NAMES if name in applied]


def _key_document_rows(document, python: bool) -> bool:
    """키 표 JSON 한 쪽 — Python 쪽이면 대상 키 행과 `readonly` 칸을 지우고, 두 쪽 모두 `upstream.path` 행의 설명·안 정함 글을 뺀다."""
    changed = False
    rows = document["keys"]
    if python:
        kept = [row for row in rows if not (isinstance(row, dict) and row.get("key") in _UNPORTED_KEY_NAMES)]
        changed = len(kept) != len(rows)
        rows = document["keys"] = kept
        for row in rows:
            for item in [row, *(row.get("members") or [] if isinstance(row, dict) else [])]:
                if isinstance(item, dict) and _READONLY_FIELD in item:
                    del item[_READONLY_FIELD]
                    changed = True
    for row in rows:
        if isinstance(row, dict) and row.get("key") == _UPSTREAM_PATH_KEY:
            for field in ("description", "unset"):
                if field in row:
                    del row[field]
                    changed = True
    return changed


def _key_text_rows(text: str, python: bool) -> str:
    """키 표 글 한 쪽 — Python 쪽이면 대상 키 행을 지우고, 두 쪽 모두 `[upstream]` 절의 머리 줄과 `upstream.path` 행을 뺀다."""
    lines = text.splitlines(keepends=True)
    if python:
        lines = [line for line in lines if not any(line.startswith(name + " ") for name in _UNPORTED_KEY_NAMES)]
    kept, in_upstream, head_seen = [], False, False
    for line in lines:
        if line.rstrip("\r\n") == _UPSTREAM_GROUP_HEAD:
            in_upstream, head_seen = True, False
            kept.append(line)
            continue
        if in_upstream and line.startswith("["):
            in_upstream = False
        if in_upstream and not head_seen and line.strip():
            head_seen = True
            continue
        if in_upstream and line.startswith(_UPSTREAM_PATH_KEY + " "):
            continue
        kept.append(line)
    return "".join(kept)


def strip_unported_key_rows(python_stdout: bytes, rust_stdout: bytes) -> tuple[bytes, bytes, bool]:
    """옮기지 않는 키(키 표) — (Python 표준 출력, Rust 표준 출력, 고쳤는가). Python 표·기계 JSON `keys[]` 의 대상 키 행(`runtime.py`,
    `upstream.rev`, `upstream.seen_rev`)과 Python 행의 `readonly` 칸을 지우고, 두 쪽 `upstream.path` 행의 설명·안 정함 글(JSON)이나
    `[upstream]` 절의 머리 줄·`upstream.path` 행(글)을 뺀다. Rust 쪽이 Python 판이면 `rust_stdout` 에 빈 값을 주고 따로 부른다."""
    document = _machine_document(python_stdout)
    if isinstance(document, dict) and isinstance(document.get("keys"), list):
        changed = _key_document_rows(document, True)
        rust_document = _machine_document(rust_stdout)
        if isinstance(rust_document, dict) and isinstance(rust_document.get("keys"), list):
            if _key_document_rows(rust_document, False):
                rust_stdout = _dumped(rust_document)
        return (_dumped(document), rust_stdout, True) if changed else (python_stdout, rust_stdout, False)
    python_text = python_stdout.decode("utf-8", "replace")
    stripped = _key_text_rows(python_text, True)
    if stripped == python_text:
        return python_stdout, rust_stdout, False
    rust_text = rust_stdout.decode("utf-8", "replace")
    rust_stripped = _key_text_rows(rust_text, False)
    return stripped.encode("utf-8"), rust_stripped.encode("utf-8") if rust_stripped != rust_text else rust_stdout, True


def unported_state(python_state: dict, rust_state: dict) -> tuple[dict, list[str]]:
    """끝 상태의 옮기지 않는 키 — Python 쪽에만 있는 `local.conf` 의 `runtime.py=` 줄을 Python 상태에서 지운 사본과 적용한 규칙.
    Rust 쪽에만 있거나 두 쪽에 다 있으면 그대로다."""
    applied: set[str] = set()
    state = dict(python_state)
    python_conf, rust_conf = python_state.get("local_conf"), rust_state.get("local_conf")
    if isinstance(python_conf, str) and isinstance(rust_conf, str):
        rust_lines = rust_conf.splitlines(keepends=True)
        kept = [line for line in python_conf.splitlines(keepends=True)
                if not (line.startswith(_UNPORTED_CONF_LINE) and line not in rust_lines)]
        if len(kept) != len(python_conf.splitlines(keepends=True)):
            state["local_conf"] = "".join(kept)
            applied.add(RULE_UNPORTED_KEY)
    return state, [name for name in RULE_NAMES if name in applied]


def explain_closed_stdout_slot(python_returncode: int, python_stderr: bytes, rust_returncode: int,
                               rust_has_new_slot: bool) -> bool:
    """규칙 10 — 닫힌 표준 출력의 `worktree add`: Python 은 git 이 SIGPIPE(141)로 죽어 1, Rust 는 슬롯을 만들고 0."""
    text = python_stderr.decode("utf-8", "replace")
    return (python_returncode == 1 and all(mark in text for mark in _CLOSED_STDOUT_MARKS) and rust_returncode == 0
            and rust_has_new_slot)


_ENTRY_NOT_OBJECT_LINE_RE = re.compile(
    r"\[엔진 오류\] ValueError: 리뷰 라운드 기록 형식 오류: \S+ (\S+) — 리뷰 집계 티켓 항목 형식 오류\(str\)\n\Z")


def explain_review_ticket_entry_not_object(review_ticket: str, seeded_records: str, python: tuple, rust: tuple) -> bool:
    """D19 — `python`·`rust` 는 (종료 코드, 표준 출력, 표준 오류, 하네스 호출 수, 끝 기록 글). Python 은 손상 항목을 빈 항목으로 읽어 한 번
    부르고 기록을 바꾸며(종료 0), Rust 는 호출 0·기록 그대로·형식 오류 한 줄로 종료 1. 그 줄 앞 표준 오류는 Python 의 앞부분이어야 한다."""
    python_rc, _python_out, python_err, python_calls, python_records = python
    rust_rc, rust_out, rust_err, rust_calls, rust_records = rust
    rust_text = rust_err.decode("utf-8", "replace")
    python_err = _line_ending(python_err, set())
    line = _ENTRY_NOT_OBJECT_LINE_RE.search(rust_text)
    return (python_rc == 0 and rust_rc == 1 and line is not None and line.group(1) == review_ticket
            and python_calls == 1 and rust_calls == 0 and rust_records == seeded_records and python_records != seeded_records
            and rust_out == b"" and python_err.decode("utf-8", "replace").startswith(rust_text[:line.start()]))


def _line_ending(python_bytes: bytes, applied: set[str]) -> bytes:
    if not _PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE or b"\r\n" not in python_bytes:
        return python_bytes
    applied.add(RULE_LINE_ENDING)
    return python_bytes.replace(b"\r\n", b"\n")


def _python_line_endings(python: tuple[bytes, bytes], applied) -> tuple[bytes, bytes]:
    """묶음 출력 규칙의 첫 걸음 — Windows 의 Python 표준 출력·오류(CRLF)를 LF 로 바꾸고 규칙 '줄 끝' 을 적는다.

    묶음 규칙은 줄 단위로 글을 맞대므로 이 걸음이 먼저다(`applied` 는 set 이나 list)."""
    marks: set[str] = set()
    result = (_line_ending(python[0], marks), _line_ending(python[1], marks))
    for mark in marks:
        if isinstance(applied, set):
            applied.add(mark)
        elif mark not in applied:
            applied.append(mark)
    return result


def _yaml_traceback(python_text: str, rust_text: str) -> tuple[str, str] | None:
    """규칙 2(잡지 않은 YAML 오류) — 두 표준 오류 끝의 오류 덩어리를 같은 자리 표시로 바꾼다(예외 이름이 같을 때)."""
    python_block = _YAML_TRACEBACK_RE.search(python_text)
    rust_line = _YAML_ENGINE_LINE_RE.search(rust_text)
    if python_block is None or rust_line is None or python_block.group(1) != rust_line.group(1):
        return None
    placeholder = _YAML_TRACEBACK_PLACEHOLDER.format(python_block.group(1))
    return python_text[:python_block.start()] + placeholder, rust_text[:rust_line.start()] + placeholder


def _idea_title(python_text: str, rust_text: str) -> tuple[str, str] | None:
    """규칙 8 — 두 표준 오류 끝의 오류 덩어리를 같은 자리 표시로 바꾼다(형 이름이 같을 때)."""
    python_block = _TRACEBACK_BLOCK_RE.search(python_text)
    rust_line = _IDEA_TITLE_RUST_RE.search(rust_text)
    if python_block is None or rust_line is None:
        return None
    python_type = None
    for pattern, fixed in _IDEA_TITLE_PYTHON_RES:
        found = pattern.match(python_block.group(1))
        if found:
            python_type = fixed or found.group(1)
            break
    if python_type is None or python_type != rust_line.group(1):
        return None
    placeholder = _IDEA_TITLE_PLACEHOLDER.format(python_type)
    return python_text[:python_block.start()] + placeholder, rust_text[:rust_line.start()] + placeholder


def _non_mapping(python_text: str, rust_text: str) -> tuple[str, str] | None:
    """규칙 6 — 두 표준 오류 끝의 오류 덩어리를 같은 자리 표시로 바꾼다(형 이름이 같을 때)."""
    python_block = _TRACEBACK_BLOCK_RE.search(python_text)
    rust_line = _NON_MAPPING_RUST_RE.search(rust_text)
    if python_block is None or rust_line is None:
        return None
    python_type = None
    for index, pattern in enumerate(_NON_MAPPING_PYTHON_RES):
        found = pattern.match(python_block.group(1))
        if found:
            python_type = "list" if index == 2 else found.group(1)
            break
    if python_type is None or python_type != rust_line.group(1):
        return None
    placeholder = _NON_MAPPING_PLACEHOLDER.format(python_type)
    return python_text[:python_block.start()] + placeholder, rust_text[:rust_line.start()] + placeholder


def _without_unported_key(rust_stdout: bytes, applied: set[str]) -> bytes:
    """옮기지 않는 키의 lint 갈래 — Rust 모르는 키 줄에서 `runtime.py` 를 빼고, 목록이 비면 줄을 빼고 머리 줄 총수를 줄인다. 총수가
    0 이 되면 머리 줄을 lint 의 0건 줄(`✓ no lint issues`)로 바꾼다(R6-07: 대조 홈의 다른 finding 이 없어진 뒤 드러난 갈래)."""
    text = rust_stdout.decode("utf-8", "replace")
    removed_lines = 0

    def strip_key(match: re.Match) -> str:
        nonlocal removed_lines
        keys = match.group(2).split(", ")
        if not any(_is_unported_listed(key) for key in keys):
            return match.group(0)
        kept = [key for key in keys if not _is_unported_listed(key)]
        if not kept:
            removed_lines += 1
            return ""
        return f"{match.group(1)}{', '.join(kept)}{match.group(3)}\n"

    stripped = _UNKNOWN_KEY_LINE_RE.sub(strip_key, text)
    if stripped == text:
        return rust_stdout
    applied.add(RULE_UNPORTED_KEY)
    if removed_lines:
        head = _LINT_HEAD_RE.search(stripped)
        total = int(head.group(1)) - removed_lines if head else 0
        if head is None or total < 0:
            return rust_stdout
        line = _NO_LINT_ISSUES if total == 0 else f"⚠️  {total} lint issue(s){head.group(2)}"
        stripped = stripped[:head.start()] + line + stripped[head.end():]
    return stripped.encode("utf-8")


def _without_init_unported_key(rust_stdout: bytes, applied: set[str]) -> bytes:
    """옮기지 않는 키의 init 갈래 — Rust `  ⚠ 엔진이 모르는 local.conf 키: …` 줄 목록에서 `runtime.py` 를 빼고 목록이 비면 줄을 뺀다."""
    text = rust_stdout.decode("utf-8", "replace")

    def strip_key(match: re.Match) -> str:
        keys = match.group(2).split(", ")
        if not any(_is_unported_listed(key) for key in keys):
            return match.group(0)
        kept = [key for key in keys if not _is_unported_listed(key)]
        return f"{match.group(1)}{', '.join(kept)}{match.group(3)}\n" if kept else ""

    stripped = _INIT_UNKNOWN_KEY_RE.sub(strip_key, text)
    if stripped == text:
        return rust_stdout
    applied.add(RULE_UNPORTED_KEY)
    return stripped.encode("utf-8")


def refresh_count_adjust(rust_lint_stdout: bytes) -> int:
    """옮기지 않는 키의 `refresh` 갈래 — 같은 상태의 Rust `lint` 표준 출력에서 모르는 키 줄의 목록이 `runtime.py` 하나뿐이면 Rust
    건수에서 뺄 수 1(그 finding 은 Python 에 없다). 다른 키가 함께 있으면 finding 수가 같아 0."""
    for found in _UNKNOWN_KEY_LINE_RE.finditer(rust_lint_stdout.decode("utf-8", "replace")):
        if all(_is_unported_listed(key) for key in found.group(2).split(", ")):
            return 1
    return 0


def _without_legacy_guidance(python_stdout: bytes, applied: set[str]) -> bytes:
    """옮기지 않는 키의 Python lint 갈래(R9-03) — 구표기 안내 줄을 지우고 머리 줄 총수를 지운 줄 수만큼 줄인다(0 이면 0건 줄)."""
    text = python_stdout.decode("utf-8", "replace")
    stripped, removed = _LEGACY_GUIDANCE_RE.subn("", text)
    if not removed:
        return python_stdout
    head = _LINT_HEAD_RE.search(stripped)
    total = int(head.group(1)) - removed if head else -1
    if head is None or total < 0:
        return python_stdout
    applied.add(RULE_UNPORTED_KEY)
    line = _NO_LINT_ISSUES if total == 0 else f"⚠️  {total} lint issue(s){head.group(2)}"
    return (stripped[:head.start()] + line + stripped[head.end():]).encode("utf-8")


def legacy_guidance_count(python_lint_stdout: bytes) -> int:
    """옮기지 않는 키의 Python `refresh` 갈래 — 같은 상태의 Python `lint` 표준 출력의 구표기 안내 줄 수(Python 건수에서 뺄 수)."""
    return len(_LEGACY_GUIDANCE_RE.findall(python_lint_stdout.decode("utf-8", "replace")))


# 규칙 '판정 실패 사유'(R7-07): 훅이 판정을 얻지 못했을 때의 글에서 괄호 안 사유만 같은 자리 표시로 바꾼다. 가드 이름과 주체(기능 id)는 남긴다.
# Claude 는 표준 오류 한 줄, Codex 는 표준 출력 JSON 의 글(막는 응답의 세 사유 칸과 경고 응답의 systemMessage)이다.
_CLAUDE_NO_VERDICT_RE = re.compile(r"(\[[a-z-]+/판정 실패\] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다\().*?(\)\. 같은 호출을 )")
_CODEX_NO_VERDICT_RE = re.compile(r"(\([^\s()]+ 판정 불가: ).*?(\)\. 같은 호출을 )")
_CODEX_FALLBACK_RE = re.compile(r"(adapter-fallback: [^\s()]+ 판정 불가\().*?(\) — 가드 없이 통과)")
_NO_VERDICT_PLACEHOLDER = r"\1<사유>\2"


def _no_verdict_masked(text: str, patterns) -> str:
    for pattern in patterns:
        text = pattern.sub(_NO_VERDICT_PLACEHOLDER, text)
    return text


def _no_verdict_json(value):
    if isinstance(value, str):
        return _no_verdict_masked(value, (_CODEX_NO_VERDICT_RE, _CODEX_FALLBACK_RE))
    if isinstance(value, dict):
        return {key: _no_verdict_json(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_no_verdict_json(item) for item in value]
    return value


def explain_no_verdict(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
                       python_returncode: int, rust_returncode: int) -> list[str] | None:
    """규칙 '판정 실패 사유' — 두 판 종료 코드가 같고 판정 실패 글의 괄호 안 사유만 다를 때 설명한다(다른 곳은 바이트로 같아야 한다).

    Claude 가드는 표준 출력이 둘 다 비고 종료 코드 2 일 때 표준 오류를, Codex 는 표준 오류가 둘 다 비었을 때 표준 출력 JSON 한 줄을
    풀어(키 차례 그대로) 본다. 바꾼 자리가 두 쪽에 다 있어야 한다."""
    if python_returncode != rust_returncode:
        return None
    if python_stdout == rust_stdout == b"" and python_returncode == 2:
        python_text, rust_text = python_stderr.decode("utf-8", "replace"), rust_stderr.decode("utf-8", "replace")
        python_masked = _no_verdict_masked(python_text, (_CLAUDE_NO_VERDICT_RE,))
        rust_masked = _no_verdict_masked(rust_text, (_CLAUDE_NO_VERDICT_RE,))
        changed = python_masked != python_text and rust_masked != rust_text
        return [RULE_NO_VERDICT_REASON] if changed and python_masked == rust_masked else None
    if python_stderr != rust_stderr or python_stderr or python_returncode != 0:
        return None
    try:
        python_value, rust_value = json.loads(python_stdout), json.loads(rust_stdout)
    except ValueError:
        return None
    python_masked, rust_masked = _no_verdict_json(python_value), _no_verdict_json(rust_value)
    dumped = lambda value: json.dumps(value, ensure_ascii=False)
    changed = dumped(python_masked) != dumped(python_value) and dumped(rust_masked) != dumped(rust_value)
    same_tail = python_stdout.endswith(b"\n") == rust_stdout.endswith(b"\n")
    return [RULE_NO_VERDICT_REASON] if changed and same_tail and dumped(python_masked) == dumped(rust_masked) else None


def explain_exit(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
                 python_returncode: int, rust_returncode: int) -> list[str] | None:
    """종료 코드가 다른 사례의 규칙 5와 옮기지 않는 키. 설명되면 규칙 이름 목록, 아니면 None.

    옮기지 않는 키(lint 0건 갈래): Python 0·Rust 1 이고 Rust 의 finding 이 `runtime.py` 모르는 키 하나뿐이면(지운 뒤 0건 줄) 나머지
    출력을 `explain` 으로 본다. Rust 1 은 그 finding 하나 때문이다."""
    if (python_returncode, rust_returncode) == (0, 1):
        applied: set[str] = set()
        python_stdout = _without_legacy_guidance(python_stdout, applied)
        stripped = _without_unported_key(rust_stdout, applied)
        if not applied or _NO_LINT_ISSUES not in stripped.decode("utf-8", "replace").splitlines():
            return None
        if (python_stdout, python_stderr) == (stripped, rust_stderr):
            return [RULE_UNPORTED_KEY]
        rest = explain(python_stdout, python_stderr, stripped, rust_stderr, 0)
        return None if rest is None else [name for name in RULE_NAMES if name in applied or name in rest]
    if (python_returncode, rust_returncode) != (1, 0):
        return None
    return _explain_no_id(python_stdout, python_stderr, rust_stdout, rust_stderr)


def _explain_no_id(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes) -> list[str] | None:
    """규칙 5 의 공통 조건(종료 코드는 부르는 쪽이 본다)."""
    applied: set[str] = set()
    python_out = _line_ending(python_stdout, applied)
    python_err = _line_ending(python_stderr, applied).decode("utf-8", "replace")
    block = _TRACEBACK_BLOCK_RE.search(python_err)
    if block is None or block.group(1) != _NO_ID_LAST_LINE:
        return None
    python_prefix = python_err[:block.start()]
    rust_err = _line_ending(rust_stderr, applied).decode("utf-8", "replace")
    python_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", python_prefix)
    rust_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", rust_err)
    if python_masked != python_prefix or rust_masked != rust_err:
        applied.add(RULE_YAML_ERROR_TEXT)
    if not rust_stdout.startswith(python_out) or not rust_masked.startswith(python_masked):
        return None
    applied.add(RULE_NO_ID)
    return [name for name in RULE_NAMES if name in applied]


_OS_ERROR_PLACE_RE = re.compile(r"\[(Errno|WinError) (\d+)\] [^\n\[\]:']*(?=: ')")
_OPEN_ERRNO_TEXTS = {"2": "No such file or directory", "13": "Permission denied"}
_WINERROR_OF_ERRNO = {"2": ("2", "3"), "13": ("5",)}


def _fold_open_errno(python_text: str, rust_text: str, windows: bool = _PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE) -> str | None:
    """규칙 'Windows 파일 열기 오류 글' — Python 의 `[Errno 2|13] 글` 자리를 같은 차례의 Rust `[WinError N] 글` 로 바꾼 Python 글.
    Windows 가 아니거나, OS 오류 자리 수가 다르거나, 번호가 짝이 아니거나, 바꿀 자리가 없으면 None."""
    if not windows:
        return None
    python_places, rust_places = list(_OS_ERROR_PLACE_RE.finditer(python_text)), list(_OS_ERROR_PLACE_RE.finditer(rust_text))
    if len(python_places) != len(rust_places):
        return None
    pieces, last, folded = [], 0, False
    for python_place, rust_place in zip(python_places, rust_places):
        kind, number = python_place.group(1), python_place.group(2)
        if kind != "Errno":
            continue
        if (python_place.group(0) != f"[Errno {number}] {_OPEN_ERRNO_TEXTS.get(number)}" or rust_place.group(1) != "WinError"
                or rust_place.group(2) not in _WINERROR_OF_ERRNO[number]):
            return None
        pieces += [python_text[last:python_place.start()], rust_place.group(0)]
        last, folded = python_place.end(), True
    return "".join(pieces) + python_text[last:] if folded else None


def explain(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
            returncode: int) -> list[str] | None:
    """규칙을 적용해 두 판 출력이 같아지면 적용한 규칙 이름 목록을, 같아지지 않으면 None 을 돌려준다.

    표준 출력에는 규칙 1 과 옮기지 않는 키, 표준 오류에는 규칙 1~4·6·8 을 적용한다. `returncode` 는 두 판에 같은
    종료 코드다(다르면 호출하는 쪽이 규칙 없이 차이로 본다). 종료 코드 1 이고 Rust 표준 출력에 lint 머리 줄이 있으면 규칙 5 의
    lint 갈래도 본다.
    """
    if returncode == 1 and _LINT_HEAD_RE.search(rust_stdout.decode("utf-8", "replace")):
        no_id = _explain_no_id(python_stdout, python_stderr, rust_stdout, rust_stderr)
        if no_id is not None:
            return no_id
    applied: set[str] = set()
    rust_stdout = _without_init_unported_key(_without_unported_key(rust_stdout, applied), applied)
    python_out = _line_ending(_without_legacy_guidance(python_stdout, applied), applied)
    if python_out != rust_stdout:
        # 표준 출력에 실린 Windows 오류 글(훅 응답 JSON 안의 글)도 마침표 규칙과 열기 오류 글 규칙을 본다.
        out_text, rust_out_text = python_out.decode("utf-8", "replace"), rust_stdout.decode("utf-8", "replace")
        out_rules: set[str] = set()
        undotted_out = _CTYPES_ERROR_DOT_RE.sub(r"\1\2", out_text)
        if undotted_out != out_text and _CTYPES_ERROR_DOT_RE.search(rust_out_text) is None:
            out_text = undotted_out
            out_rules.add(RULE_CTYPES_ERROR_DOT)
        folded_out = _fold_open_errno(out_text, rust_out_text)
        if folded_out is not None:
            out_text = folded_out
            out_rules.add(RULE_WINDOWS_OPEN_ERRNO)
        if not out_rules or out_text.encode("utf-8") != rust_stdout:
            return None
        applied |= out_rules
    python_text = _line_ending(python_stderr, applied).decode("utf-8", "replace")
    rust_text = rust_stderr.decode("utf-8", "replace")
    undotted = _CTYPES_ERROR_DOT_RE.sub(r"\1\2", python_text)
    if undotted != python_text and _CTYPES_ERROR_DOT_RE.search(rust_text) is None:
        applied.add(RULE_CTYPES_ERROR_DOT)
        python_text = undotted
    folded = _fold_open_errno(python_text, rust_text)
    if folded is not None:
        applied.add(RULE_WINDOWS_OPEN_ERRNO)
        python_text = folded
    if (returncode == PARSE_ERROR_EXIT_CODE and _ARGPARSE_ERROR_RE.match(python_text)
            and _CLAP_ERROR_RE.match(rust_text)):
        applied.add(RULE_PARSE_ERROR_TEXT)
        python_text = rust_text = _PARSE_ERROR_PLACEHOLDER
    if returncode == PARSE_ERROR_EXIT_CODE and python_text == _KEYS_USAGE and _CLAP_ERROR_RE.match(rust_text):
        applied.add(RULE_PARSE_ERROR_TEXT)
        python_text = rust_text = _PARSE_ERROR_PLACEHOLDER
    if returncode == 1:
        replaced = _non_mapping(python_text, rust_text)
        if replaced is not None:
            applied.add(RULE_NON_MAPPING)
            python_text, rust_text = replaced
        replaced = _idea_title(python_text, rust_text)
        if replaced is not None:
            applied.add(RULE_IDEA_TITLE)
            python_text, rust_text = replaced
        replaced = _yaml_traceback(python_text, rust_text)
        if replaced is not None:
            applied.add(RULE_YAML_ERROR_TEXT)
            python_text, rust_text = replaced
    python_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", python_text)
    rust_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", rust_text)
    if python_masked != python_text or rust_masked != rust_text:
        applied.add(RULE_YAML_ERROR_TEXT)
    python_engine_error = _TRACEBACK_RE.sub(r"[엔진 오류] \1\n", python_masked)
    if python_engine_error != python_masked:
        applied.add(RULE_ENGINE_ERROR_LINE)
    if python_engine_error != rust_masked or not applied:
        return None
    return [name for name in RULE_NAMES if name in applied]


_ENGINE_COPY_PREFIX = ".project_manager/tools/"
_TEMPLATE_ENTRY_SCRIPTS = frozenset({"pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd"})


def shipcore_python_lines(lines: list[str], root: str) -> tuple[list[str], dict[str, int]]:
    """출하 핵심 묶음 Python 구동기 줄에 엔진 사본 자리·진입 스크립트 자리·그리기 원본 표기 규칙을 건다(줄 차례는 그대로).

    돌려주는 것은 고친 줄과 규칙마다 고친 줄 수다. 구동기 줄은 탭으로 나눈 칸이고 그리기 오류 글의 `\\` 는 두 글자로 적혀 있다."""
    flat_root = root.replace("\\", "\\\\")
    source_re = re.compile(r"\(" + re.escape(flat_root) + r"(?:/|\\\\)([^)\t]*)\)")
    counts = {RULE_ENGINE_COPY: 0, RULE_ENTRY_SCRIPTS: 0, RULE_RENDER_SOURCE: 0}
    engine_entries: set[tuple[str, str, str]] = set()
    out: list[str] = []
    for line in lines:
        fields = line.split("\t")
        if fields[0] == "files" and len(fields) > 4:
            if f"/{_ENGINE_COPY_PREFIX}" in fields[4]:
                counts[RULE_ENGINE_COPY] += 1
                continue
            if fields[3] in _TEMPLATE_ENTRY_SCRIPTS:
                counts[RULE_ENTRY_SCRIPTS] += 1
                continue
        if fields[0] == "entry" and len(fields) > 6 and fields[5].startswith(_ENGINE_COPY_PREFIX):
            engine_entries.add((fields[1], fields[2], fields[3]))
            fields[6] = "engine"
            counts[RULE_ENGINE_COPY] += 1
            out.append("\t".join(fields))
            continue
        if fields[0] == "ship" and (fields[1], fields[2], fields[3]) in engine_entries:
            counts[RULE_ENGINE_COPY] += 1
            continue
        if fields[0] == "draw":
            rewritten = source_re.sub(lambda match: "(" + match.group(1).replace("\\\\", "/") + ")", line)
            if rewritten != line:
                counts[RULE_RENDER_SOURCE] += 1
            line = rewritten
        out.append(line)
    return out, counts

# ── 부트스트랩 대조의 규칙 넷(T-1140 설계 20장, `bootstrap.py`) ─────────────────────────────

_TOOL_COMMANDS = {"board": "board", "pm_config": "config", "worktree_pool": "worktree", "ticket_finish": "finish",
                  "pm_handoff": "handoff", "pm_log": "log", "pm_delegate": "delegate",
                  "additional_reviewer": "additional-reviewer"}
_TOOL_ALTERNATION = "|".join(_TOOL_COMMANDS)
_TOOL_PATH_RE = re.compile(r"(?:python3|python|py(?: -3(?:\.\d+)?)?) \.project_manager/tools/(" + _TOOL_ALTERNATION + r")\.py\b")
_TOOL_BARE_RE = re.compile(r"(?<![\w./-])(" + _TOOL_ALTERNATION + r")\.py\b")
_FACADE_RE = re.compile(r"(?<![\w/-])pm-config(?:\.py)?(?= )")
_PYTHON_ENVIRONMENT_RE = re.compile(r"^(현재 환경: [^ \n]+) · python=[^\n]*? · (chain_policy=)", re.M)
_PYTHON_ENVIRONMENT_KEYS = ("python", "python_argv", "python_source")
_KST_HEADER_RE = re.compile(r"^(## PM [^\n]*? 부트스트랩 \()(\d{4}-\d{2}-\d{2} \d{2}:\d{2} KST)(\))$", re.M)
_KST_MINUTE_RE = re.compile(r"\A\d{4}-\d{2}-\d{2} \d{2}:\d{2} KST\Z")
_KST_FORMAT = "%Y-%m-%d %H:%M KST"
# 두 실행의 머리 시각이 이 안에서만 다르면 KST 시각 규칙이 설명한다(두 판을 차례로 돈 시간).
_KST_TOLERANCE_SECONDS = 120
# Python 판이 쓰는 기록 시각 꼴(UTC 초 단위). 다른 꼴(소수 초·Z)은 규칙이 받지 않는다.
_RECORD_TIME_RE = re.compile(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\+00:00")
# Rust 판이 앞 티켓 공용 글로 내는 옛 꼴 둘(설계 12.3절). Rust 글에서는 이 둘만 `pm` 표기로 본다.
_RUST_SHARED_NOTATIONS = (("python3 .project_manager/tools/pm_config.py task branch ", "pm config task branch "),
                          ("pm-config verify ", "pm config verify "))


def _command_notation(text: str) -> str:
    """안내 글의 도구 꼴을 `pm <명령>` 으로(두 판 모두에 적용한다 · 앞 티켓 공용 글은 Rust 도 옛 꼴이다)."""
    text = _TOOL_PATH_RE.sub(lambda match: "pm " + _TOOL_COMMANDS[match.group(1)], text)
    text = _TOOL_BARE_RE.sub(lambda match: "pm " + _TOOL_COMMANDS[match.group(1)], text)
    return _FACADE_RE.sub("pm config", text)


def _rust_shared_notation(text: str) -> str:
    """Rust 글의 앞 티켓 공용 옛 꼴 둘만 `pm` 표기로(그 밖의 Rust 글은 그대로 맞댄다)."""
    for old, new in _RUST_SHARED_NOTATIONS:
        text = text.replace(old, new)
    return text


def record_times(text: str | None) -> set[str]:
    """글에 든 기록 시각(사례 시작 사본의 대여 기록에 이미 있던 값을 모은다)."""
    return set(_RECORD_TIME_RE.findall(text or ""))


def _new_record_times(python_text: str, rust_text: str, known: set[str]) -> str | None:
    """두 글의 기록 시각을 차례로 맞댄다. 사례 시작 사본에 있던 값(`known`)은 두 판이 같아야 하고, 새로 생긴 값만 Python 값을 같은
    차례의 Rust 값으로 바꾼다. 수가 다르거나 있던 값이 다르면 None."""
    python_values, rust_values = _RECORD_TIME_RE.findall(python_text), _RECORD_TIME_RE.findall(rust_text)
    if len(python_values) != len(rust_values):
        return None
    for python_value, rust_value in zip(python_values, rust_values):
        if (python_value in known or rust_value in known) and python_value != rust_value:
            return None
    values = iter(rust_values)
    return _RECORD_TIME_RE.sub(lambda _match: next(values), python_text)


def _kst_close(python_time: str, rust_time: str) -> bool:
    """두 KST 분 글의 차가 허용 안인가(TZ 를 따르는 결함처럼 시 단위로 다르면 거짓)."""
    python_moment = datetime.datetime.strptime(python_time, _KST_FORMAT)
    rust_moment = datetime.datetime.strptime(rust_time, _KST_FORMAT)
    return abs((python_moment - rust_moment).total_seconds()) <= _KST_TOLERANCE_SECONDS


def _bootstrap_text(python_text: str, rust_text: str, applied: set[str], known: set[str]) -> tuple[str, str]:
    """Python 글을 명령 표기·환경 줄로, Rust 글을 공용 옛 꼴 둘로 `pm` 표기에 맞추고, KST 머리 시각(2분 안)·새 기록 시각을 Python
    글에서 Rust 값으로 둔 두 글."""
    changed_python = _PYTHON_ENVIRONMENT_RE.sub(r"\1 · \2", _command_notation(python_text))
    changed_rust = _rust_shared_notation(rust_text)
    if changed_python != python_text or changed_rust != rust_text:
        applied.add(RULE_COMMAND_NOTATION)
    python_text, rust_text = changed_python, changed_rust
    python_header, rust_header = _KST_HEADER_RE.search(python_text), _KST_HEADER_RE.search(rust_text)
    if (python_header and rust_header and python_header.group(2) != rust_header.group(2)
            and _kst_close(python_header.group(2), rust_header.group(2))):
        applied.add(RULE_KST_TIME)
        python_text = _KST_HEADER_RE.sub(lambda match: match.group(1) + rust_header.group(2) + match.group(3), python_text, 1)
    replaced = _new_record_times(python_text, rust_text, known)
    if replaced is not None and replaced != python_text:
        applied.add(RULE_RECORD_TIME)
        python_text = replaced
    return python_text, rust_text


def _bootstrap_json(python_text: str, rust_text: str, applied: set[str], known: set[str]) -> str | None:
    """두 표준 출력이 JSON 문서면 Python 문서의 환경 칸 셋을 빼고 머리 시각·task 시작 시각을 Rust 값으로 둔 뒤 다시 쓴 글."""
    try:
        python_value, rust_value = json.loads(python_text), json.loads(rust_text)
    except json.JSONDecodeError:
        return None
    if not isinstance(python_value, dict) or not isinstance(rust_value, dict):
        return None
    environment = python_value.get("environment")
    if isinstance(environment, dict) and any(key in environment for key in _PYTHON_ENVIRONMENT_KEYS):
        applied.add(RULE_COMMAND_NOTATION)
        for key in _PYTHON_ENVIRONMENT_KEYS:
            environment.pop(key, None)
    python_time, rust_time = python_value.get("timestamp"), rust_value.get("timestamp")
    if (isinstance(python_time, str) and isinstance(rust_time, str) and python_time != rust_time
            and _KST_MINUTE_RE.match(python_time) and _KST_MINUTE_RE.match(rust_time) and _kst_close(python_time, rust_time)):
        applied.add(RULE_KST_TIME)
        python_value["timestamp"] = rust_time
    dumped = json.dumps(python_value, ensure_ascii=False, indent=2) + "\n"
    replaced = _new_record_times(dumped, rust_text, known)
    if replaced is not None and replaced != dumped:
        applied.add(RULE_RECORD_TIME)
        dumped = replaced
    return dumped


_LINT_WARNINGS_RE = re.compile(r"(- lint: |\. lint |\"lint\": \"|board: [^\n]*?\. lint )(\d+) warnings")
_UNPORTED_KEY_ISSUE_RE = re.compile(r"^ *(?:✗ )?\[local-conf-unknown-key\] [^\n]*`(?:runtime\.py|upstream\.rev|upstream\.seen_rev)`[^\n]*\n", re.M)
_BLOCKING_TOTAL_RE = re.compile(r"(총계 )(\d+)(건)")
_BLOCKING_SHOWN_RE = re.compile(r"(대표 항목 )(\d+)(건)")
_BLOCKING_OMITTED_RE = re.compile(r"(  … 나머지 )(\d+)(건 생략\n)")


def _decrement(match: re.Match) -> str:
    return f"{match.group(1)}{int(match.group(2)) - 1}{match.group(3)}"


def _without_unported_key_lint(rust_out: str, rust_err: str) -> tuple[str, str]:
    """옮기지 않는 키의 부트스트랩 갈래 — Rust lint 가 `runtime.py` 하나를 모르는 키로 더 센 몫을 Rust 글에서 뺀다. lint 수(`N warnings`,
    0 이면 `clean`), 막는 lint 경고의 총계·대표 항목(그 줄이 대표에 있으면 줄과 대표 수, 없으면 생략 수)."""
    def warnings(match: re.Match) -> str:
        count = int(match.group(2)) - 1
        return match.group(1) + ("clean" if count == 0 else f"{count} warnings")

    rust_out = _LINT_WARNINGS_RE.sub(warnings, rust_out)
    if _BLOCKING_TOTAL_RE.search(rust_err):
        rust_err = _BLOCKING_TOTAL_RE.sub(_decrement, rust_err, 1)
        dropped = _UNPORTED_KEY_ISSUE_RE.sub("", rust_err, 1)
        if dropped != rust_err:
            rust_err = _BLOCKING_SHOWN_RE.sub(_decrement, dropped, 1)
        else:
            rust_err = _BLOCKING_OMITTED_RE.sub(_decrement, rust_err, 1)
        rust_err = _BLOCKING_OMITTED_RE.sub(lambda match: "" if match.group(2) == "0" else match.group(0), rust_err)
    return rust_out, rust_err


def bootstrap_outputs(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
                      returncode: int, *, unported_key: bool = False, known_times: frozenset[str] = frozenset()
                      ) -> list[str] | None:
    """부트스트랩 한 단계의 두 표준 출력·오류(종료 코드는 같다). 같으면 [], 규칙으로 같아지면 규칙 이름 목록, 아니면 None.

    명령 표기(Python 글 전체와 Rust 글의 공용 옛 꼴 둘을 `pm <명령>` 으로, Python 환경 줄의 ` · python=<…>` 와 JSON `environment` 의
    python 칸 셋), KST 시각(머리 줄·JSON `timestamp` 의 차가 2분 안일 때만), 기록 시각(`known_times` 에 없던 새 값만 차례대로)을
    적용한 뒤 남은 차이는 `explain`(줄 끝·인자 해석 오류 문구·엔진 오류 줄)에 넘긴다.
    """
    if (python_stdout, python_stderr) == (rust_stdout, rust_stderr):
        return []
    applied: set[str] = set()
    python_out = _line_ending(python_stdout, applied).decode("utf-8", "replace")
    python_err = _line_ending(python_stderr, applied).decode("utf-8", "replace")
    rust_out, rust_err = rust_stdout.decode("utf-8", "replace"), rust_stderr.decode("utf-8", "replace")
    if unported_key:
        changed = _without_unported_key_lint(rust_out, rust_err)
        if changed != (rust_out, rust_err):
            applied.add(RULE_UNPORTED_KEY)
            rust_out, rust_err = changed
    known = set(known_times)
    python_out_json = _bootstrap_json(python_out, rust_out, applied, known) if returncode == 0 else None
    if python_out_json is not None:
        python_out = python_out_json
    else:
        python_out, rust_out = _bootstrap_text(python_out, rust_out, applied, known)
    python_err, rust_err = _bootstrap_text(python_err, rust_err, applied, known)
    if (python_out, python_err) == (rust_out, rust_err):
        return [name for name in RULE_NAMES if name in applied]
    rest = explain(python_out.encode("utf-8"), python_err.encode("utf-8"), rust_out.encode("utf-8"), rust_err.encode("utf-8"),
                   returncode)
    if rest is None:
        return None
    return [name for name in RULE_NAMES if name in applied or name in rest]


def bootstrap_state(python_state: dict, rust_state: dict, *, known_times: frozenset[str] = frozenset(),
                    python_date: str | None = None, rust_date: str | None = None) -> list[str] | None:
    """부트스트랩 끝 상태(`leases`·`pm_state`·`claims`·`heads`). 같으면 [], 기록 시각(대여 기록에 새로 생긴 ISO 시각, 사례 시작
    사본에 있던 값은 같아야 함)·현지 날짜(그 단계 TZ 로 잰 두 실행 날짜가 다를 때만 pm_state 의 Python 실행 날짜를 Rust 실행
    날짜로)로 같아지면 규칙 이름 목록, 아니면 None. 세션 기록 목록과 HEAD 는 그대로 같아야 한다."""
    if python_state == rust_state:
        return []
    if python_state["claims"] != rust_state["claims"] or python_state["heads"] != rust_state["heads"]:
        return None
    applied: set[str] = set()
    python_leases, rust_leases = python_state["leases"], rust_state["leases"]
    if python_leases != rust_leases:
        if python_leases is None or rust_leases is None:
            return None
        replaced = _new_record_times(python_leases, rust_leases, set(known_times))
        if replaced != rust_leases:
            return None
        applied.add(RULE_RECORD_TIME)
    python_states, rust_states = python_state["pm_state"], rust_state["pm_state"]
    if python_states.keys() != rust_states.keys():
        return None
    for name, python_text in python_states.items():
        if python_text != rust_states[name]:
            if not python_date or not rust_date or python_date == rust_date:
                return None
            if python_text.replace(python_date, rust_date) != rust_states[name]:
                return None
            applied.add(RULE_LOCAL_DATE)
    return [name for name in RULE_NAMES if name in applied]


# ── 6단계 설치 파일 쓰기·에이전트 카드(R6-02) ──
_INSTALL_ENGINE_COPY = ".project_manager/tools"
_INSTALL_BACKUP_DIR = ".pm_import_backups"
_INSTALL_ENTRY_SCRIPTS = ("pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd")
_PLAN_LINE_RE = re.compile(r"  \[(?:copy|copy · git-safe|backup\+copy)\] (.+?)(?:  \(.*\))?\n?")
# 그대로 두는 줄(`[keep] <경로>`)과 출하본이 없는 줄(`[lacking] <경로> <판>`) — 경로는 홈 상대다.
_KEPT_LINE_RE = re.compile(r"  \[(?:keep|lacking)\] (\S+)(?: \S+)?\n?")
_COPIED_LINE_RE = re.compile(r"  copied (\d+)\n")
_TRACEBACK_HEAD = "Traceback (most recent call last):\n"
_CHAIN_LINES = ("During handling of the above exception, another exception occurred:",
                "The above exception was the direct cause of the following exception:")
_CARD_DRAWN_RE = re.compile(r"  ✓ 에이전트 카드 \d+개를 이 PC 의 local\.conf 값으로 그렸습니다\n(Claude·Codex 세션은 새로 열면 새 카드를 쓴다\.\n)?")
_PYTHON_CARD_SOURCE_RE = re.compile(r"렌더 산출물 \(([^()]*[/\\]pm_engine[/\\]agent_cards[/\\][^/\\()]+[/\\]([^/\\()]+))\)")
_RUST_CARD_SOURCE_RE = re.compile(r"렌더 산출물 \((templates/[^()]*/([^/()]+))\)")
_CLAP_ERROR_RE = re.compile(r"error: .*For more information, try '--help'\.\n", re.S)


def _install_path_rule(relative: str, entry_scripts: bool = True) -> str | None:
    """엔진 사본·진입 스크립트 자리면 그 규칙 이름. 같은 날 백업 폴더(`.pm_import_backups/<날짜>/`) 아래의 그 자리 사본도 같다.
    `entry_scripts` 가 거짓이면 진입 스크립트 자리는 보지 않는다(R6-07 뒤 Rust `pm import` 도 그 넷을 쓴다)."""
    parts = relative.split("/")
    if parts[0] == _INSTALL_BACKUP_DIR and len(parts) > 2:
        relative = "/".join(parts[2:])
    if relative == _INSTALL_ENGINE_COPY or relative.startswith(_INSTALL_ENGINE_COPY + "/"):
        return RULE_ENGINE_COPY
    if entry_scripts and relative in _INSTALL_ENTRY_SCRIPTS:
        return RULE_ENTRY_SCRIPTS
    return None


def strip_install_engine_copy(python_stdout: bytes, python_tree: dict, python_status: str | None,
                              home: str) -> tuple[bytes, dict, str | None, list[str]]:
    """엔진 사본 자리·진입 스크립트 자리의 설치 갈래 — (표준 출력, 트리, git 상태, 적용한 규칙)."""
    applied: set[str] = set()
    prefix = home.rstrip("/\\") + os.sep
    kept, removed = [], 0
    for line in python_stdout.decode("utf-8", "replace").splitlines(keepends=True):
        match = _PLAN_LINE_RE.fullmatch(line)
        rule = None
        if match and match.group(1).startswith(prefix):
            rule = _install_path_rule(match.group(1)[len(prefix):].replace("\\", "/"))
            removed += bool(rule)
        elif kept_match := _KEPT_LINE_RE.fullmatch(line):
            rule = _install_path_rule(kept_match.group(1))
        if rule:
            applied.add(rule)
            continue
        kept.append(line)
    if removed:
        kept = [f"  copied {int(copied.group(1)) - removed}\n" if (copied := _COPIED_LINE_RE.fullmatch(line)) else line
                for line in kept]
    tree = {}
    for relative, value in python_tree.items():
        rule = _install_path_rule(relative)
        if rule:
            applied.add(rule)
        else:
            tree[relative] = value
    status = python_status
    if python_status is not None:
        status_lines = python_status.splitlines(keepends=True)
        status = "".join(line for line in status_lines if not _install_path_rule(line[3:].rstrip("\n")))
    return "".join(kept).encode("utf-8"), tree, status, [name for name in RULE_NAMES if name in applied]


def fold_windows_left_descendant(python_state: dict, rust_state: dict, windows: bool) -> dict | None:
    """Windows 에서 부모가 먼저 끝난 프로세스 트리의 손자 — Python 쪽 남은 프로세스 수가 더 크고 Rust 쪽이 0 일 때만 그 칸을 Rust 값으로
    맞춘 Python 상태. 그 밖에는 None."""
    if not windows or "live" not in python_state or "live" not in rust_state:
        return None
    if not python_state["live"] > rust_state["live"] == 0:
        return None
    return {**python_state, "live": rust_state["live"]}


_LEFT_DESCENDANT_PYTHON_LINE = "오류: 위임 프로세스 정리 실패 — "
_LEFT_DESCENDANT_RUST_LINES = ("[pm-orch] idle watchdog: ", "오류: 위임 turn 타임아웃(")


def fold_windows_left_descendant_stderr(python_stderr: bytes, rust_stderr: bytes) -> bytes | None:
    """남은 손자 규칙이 걸린 사례의 표준 오류 — Python 쪽은 정리 실패 한 줄(트리를 끊지 못함), Rust 쪽은 무진행 감시 줄과 시간 초과 줄
    (트리를 끊음)이고 그 밖의 줄이 같을 때만 Rust 표준 오류. 그 밖에는 None."""
    python_lines = python_stderr.replace(b"\r\n", b"\n").decode("utf-8", "replace").splitlines(keepends=True)
    rust_lines = rust_stderr.decode("utf-8", "replace").splitlines(keepends=True)
    python_rest = [line for line in python_lines if not line.startswith(_LEFT_DESCENDANT_PYTHON_LINE)]
    rust_rest = [line for line in rust_lines if not line.startswith(_LEFT_DESCENDANT_RUST_LINES)]
    if len(python_lines) - len(python_rest) != 1 or len(rust_lines) - len(rust_rest) != 2 or python_rest != rust_rest:
        return None
    return rust_stderr


def fold_windows_path_order(python_stdout: bytes, rust_stdout: bytes, windows: bool) -> bytes | None:
    """Windows 에서 설치 계획 줄의 차례 — 두 출력의 줄 집합이 같고 자리가 다른 줄이 모두 계획 줄(`[copy]`·`[backup+copy]`·`[keep]`·
    `[lacking]`)일 때만 Rust 출력. 그 밖에는 None."""
    if not windows or python_stdout == rust_stdout:
        return None
    python_lines = python_stdout.decode("utf-8", "replace").splitlines(keepends=True)
    rust_lines = rust_stdout.decode("utf-8", "replace").splitlines(keepends=True)
    if len(python_lines) != len(rust_lines) or sorted(python_lines) != sorted(rust_lines):
        return None
    moved = [left for left, right in zip(python_lines, rust_lines) if left != right]
    if not all(_PLAN_LINE_RE.fullmatch(line) or _KEPT_LINE_RE.fullmatch(line) for line in moved):
        return None
    return rust_stdout


_BYPASS_LOG_LINE_RE = re.compile(r"(?m)^(  기록: .*)/(self-test-bypass\.log)(\r?)$")


def fold_windows_bypass_log_separator(python_stderr: str, rust_stderr: str, windows: bool) -> str | None:
    """Windows 에서 우회 기록 경로 한 줄 — Python 판 보호 훅(sh)은 폴더와 파일 이름을 `/` 로 이어 구분자가 섞이고 Rust 는 OS 구분자로 찍는다.
    그 줄의 마지막 구분자를 `\\` 로 바꾼 줄이 Rust 표준 오류에 그대로 있을 때만 그렇게 바꾼 Python 표준 오류. 그 밖에는 None."""
    if not windows:
        return None
    found = _BYPASS_LOG_LINE_RE.search(python_stderr)
    if found is None:
        return None
    line = f"{found.group(1)}\\{found.group(2)}"
    if line not in rust_stderr.splitlines():
        return None
    return python_stderr[:found.start()] + line + found.group(3) + python_stderr[found.end():]


def windows_self_check_cases() -> list:
    """Windows 전용 규칙 셋의 자체 시험 쌍 — 설명하는 쌍과 조건 하나가 어긋나 설명하면 안 되는 쌍."""
    plan = b"plan\n  [keep] a/README.md\n  [keep] a/k/x\n  copied 0\n"
    moved = b"plan\n  [keep] a/k/x\n  [keep] a/README.md\n  copied 0\n"
    left_rust = "앞\n[pm-orch] idle watchdog: 3s 무진행\n오류: 위임 turn 타임아웃(x\n".encode()
    bypass_python = "앞\n  기록: <HOME>\\.local\\repo-hooks\\code/self-test-bypass.log\n뒤\n"
    bypass_rust = "앞\n  기록: <HOME>\\.local\\repo-hooks\\code\\self-test-bypass.log\n뒤\n"
    return [
        (fold_windows_left_descendant({"live": 1, "raw": "x"}, {"live": 0, "raw": "x"}, True), {"live": 0, "raw": "x"}),
        # Windows 가 아니면, Rust 쪽이 더 크면, Rust 쪽이 0 이 아니면 맞추지 않는다.
        (fold_windows_left_descendant({"live": 1}, {"live": 0}, False), None),
        (fold_windows_left_descendant({"live": 0}, {"live": 1}, True), None),
        (fold_windows_left_descendant({"live": 2}, {"live": 1}, True), None),
        (fold_windows_left_descendant_stderr("앞\r\n오류: 위임 프로세스 정리 실패 — x\r\n".encode(), left_rust), left_rust),
        # 그 밖의 줄이 다르면, Rust 쪽 두 줄이 다 있지 않으면 바꾸지 않는다.
        (fold_windows_left_descendant_stderr("뒤\n오류: 위임 프로세스 정리 실패 — x\n".encode(), left_rust), None),
        (fold_windows_left_descendant_stderr("앞\n오류: 위임 프로세스 정리 실패 — x\n".encode(), "앞\n오류: 위임 turn 타임아웃(x\n".encode()), None),
        (fold_windows_path_order(moved, plan, True), plan),
        # Windows 가 아니면, 줄 집합이 다르면, 자리가 다른 줄이 계획 줄이 아니면 바꾸지 않는다.
        (fold_windows_path_order(moved, plan, False), None),
        (fold_windows_path_order(moved, plan.replace(b"a/k/x", b"a/k/y"), True), None),
        (fold_windows_path_order(b"x\nplan\n", b"plan\nx\n", True), None),
        (fold_windows_bypass_log_separator(bypass_python, bypass_rust, True), bypass_rust),
        # Windows 가 아니면, 바꾼 줄이 Rust 쪽에 없으면, 그 줄이 Python 쪽에 없으면 바꾸지 않는다.
        (fold_windows_bypass_log_separator(bypass_python, bypass_rust, False), None),
        (fold_windows_bypass_log_separator(bypass_python, bypass_rust.replace("code\\self", "other\\self"), True), None),
        (fold_windows_bypass_log_separator("앞\n뒤\n", bypass_rust, True), None),
    ]


def _text(data: bytes) -> str:
    return data.decode("utf-8", "replace")


def _single_line(text: str, start: str) -> bool:
    return text.startswith(start) and text.endswith("\n") and "\n" not in text[:-1]


def _traceback_split(text: str) -> tuple[str, str] | None:
    """(첫 traceback 앞 글, 마지막 traceback 끝 줄). 예외 연쇄(`raise exc` 로 다시 올린 꼴)는 traceback 이 여럿이고 그 사이는 연쇄
    안내 줄뿐이다. traceback 이 없거나 끝 줄이 들여쓴 줄이거나 연쇄 사이에 다른 글이 끼면 None."""
    if _TRACEBACK_HEAD not in text or not text.endswith("\n"):
        return None
    before, _, rest = text.partition(_TRACEBACK_HEAD)
    lines = rest.splitlines()
    last = lines[-1]
    if last.startswith((" ", "\t")):
        return None
    for line in lines[:-1]:
        if not line.startswith((" ", "\t")) and line not in _CHAIN_LINES and line + "\n" != _TRACEBACK_HEAD and line:
            # 연쇄 앞 traceback 의 끝 줄(예외 글)은 연쇄 안내 줄 바로 앞에만 있다.
            following = lines[lines.index(line) + 1:lines.index(line) + 3]
            if not any(item in _CHAIN_LINES for item in following):
                return None
    return before, last


def _refusal(rust: tuple, rust_state: dict, before: dict, starts: tuple[str, ...]) -> bool:
    text = _text(rust[2])
    return (rust[0] == 1 and rust[1] == b"" and any(_single_line(text, start) for start in starts)
            and rust_state == before)


def _parenthesized(text: str, start: str) -> str | None:
    """`start (` 바로 뒤에서 짝 맞는 `)` 까지의 글."""
    index = text.find(start + " (")
    if index < 0:
        return None
    depth, begin = 0, index + len(start) + 1
    for position in range(begin, len(text)):
        if text[position] == "(":
            depth += 1
        elif text[position] == ")":
            depth -= 1
            if depth == 0:
                return text[begin + 1:position]
    return None


def explain_install_case(rule: str, before: dict, python: tuple, python_state: dict, rust: tuple,
                         rust_state: dict) -> tuple[tuple, dict] | None:
    """사례에 적은 이름 붙은 규칙 하나 — 조건이 맞으면 설명한 몫을 Rust 것으로 바꾼 (Python (종료 코드, 표준 출력, 표준 오류),
    Python 끝 상태), 아니면 None. 결과(종료 코드·출력)가 갈리는 거절 규칙은 Rust 쪽 전부를 돌려준다(Rust 끝 상태가 실행 전과 같음을 본
    뒤다)."""
    # Windows 의 Python 판은 글 출력의 줄 끝을 CRLF 로 낸다(규칙 '줄 끝'). 이름 붙은 규칙의 조건은 줄 끝을 접은 글로 본다.
    python = (python[0], _line_ending(python[1], set()), _line_ending(python[2], set()))
    python_text, rust_text = _text(python[2]), _text(rust[2])
    whole_rust = (rust, rust_state)
    if rule == RULE_DEST_LINK_REFUSAL:
        return whole_rust if python[0] == 0 and _refusal(rust, rust_state, before, ("오류: dst 위치가 symlink 입니다: ",)) else None
    if rule == RULE_CARD_PLACE_REFUSAL:
        starts = ("[엔진 오류] UnsafeDestPathError: dst 위치가 symlink 입니다: ", "[엔진 오류] FileVsDirConflict: ",
                  "[엔진 오류] AncestorConflict: dst 조상 경로가 symlink 입니다: ")
        return whole_rust if _refusal(rust, rust_state, before, starts) else None
    if rule == RULE_NOT_GIT_TARGET:
        start = "[엔진 오류] RuntimeError: git 저장소 최상위가 아닙니다(`.git` 없음): "
        return whole_rust if python[0] == 0 and _refusal(rust, rust_state, before, (start,)) else None
    if rule == RULE_RECEIPT_READ_ERROR:
        start = "[엔진 오류] InstallReceiptError: 설치 기록 형식이 올바르지 않습니다"
        warning = next((line for line in python_text.splitlines() if line.startswith("경고: 설치 기록 형식이 올바르지 않아 ")), None)
        if python[0] != 0 or warning is None or not _refusal(rust, rust_state, before, (start,)):
            return None
        same = _parenthesized(warning, "경고: 설치 기록 형식이 올바르지 않아 증거 추론으로 판정합니다") == _parenthesized(rust_text, start)
        return whole_rust if same and _parenthesized(rust_text, start) is not None else None
    if rule == RULE_WRITE_OS_ERROR:
        split = _traceback_split(python_text)
        if python[0] != 1 or rust[0] != 1 or split is None:
            return None
        head, last = split
        if not last.startswith(_PERMISSION_PREFIX) or not rust_text.startswith(head):
            return None
        rust_last = rust_text[len(head):]
        python_name = last[len(_PERMISSION_PREFIX):].strip("'")
        if rust_last not in (f"[엔진 오류] {last}\n", f"[엔진 오류] {_PERMISSION_PREFIX}'{python_name.replace(chr(92), '/').rsplit('/', 1)[-1]}'\n"):
            return None
        return (python[0], python[1], rust[2]), python_state
    if rule == RULE_RECEIPT_SCHEMA:
        lines = python_text.splitlines(keepends=True)
        kept = [line for line in lines if not line.startswith("경고: 설치 기록 schema ")]
        if python[0] != 0 or rust[0] != 0 or len(kept) == len(lines) or "".join(kept) != rust_text:
            return None
        drawn = _CARD_DRAWN_RE.search(_text(rust[1]))
        if drawn is None or drawn.end() != len(_text(rust[1])) or _CARD_DRAWN_RE.search(_text(python[1])):
            return None
        python_adapters, rust_adapters = python_state.get("adapters", {}), rust_state.get("adapters", {})
        trimmed = {name: {key: value for key, value in tree.items() if key in python_adapters.get(name, {})}
                   for name, tree in rust_adapters.items()}
        if trimmed != python_adapters or trimmed == rust_adapters:
            return None
        # 카드 줄·다시 열기 알림과 그린 카드만 Rust 것으로 둔다(나머지 출력·상태는 뒤 비교가 맞댄다).
        return (python[0], python[1] + drawn.group(0).encode("utf-8"), rust[2]), {**python_state, "adapters": rust_adapters}
    if rule == RULE_INIT_CLAP:
        if python[0] != rust[0]:
            return None
        if python[0] == 0:
            ok = (_text(python[1]).startswith("usage: pm-config init") and _text(rust[1]).startswith("Usage: pm config init")
                  and python[2] == rust[2])
            return ((python[0], rust[1], rust[2]), python_state) if ok else None
        ok = (python[0] == PARSE_ERROR_EXIT_CODE and python[1] == rust[1] and python_text.startswith("usage: pm-config")
              and "error: unrecognized arguments: " in python_text and bool(_CLAP_ERROR_RE.fullmatch(rust_text)))
        return ((python[0], python[1], rust[2]), python_state) if ok else None
    if rule == RULE_RECEIPT_WARNING_ORDER:
        lines = python_text.splitlines(keepends=True)
        warnings = [line for line in lines if line.startswith("경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: ")]
        if python[0] != 0 or rust[0] != 0 or len(warnings) != 1 or lines.index(warnings[0]) == 0:
            return None
        moved = warnings[0] + "".join(line for line in lines if line is not warnings[0])
        return ((python[0], python[1], rust[2]), python_state) if moved == rust_text else None
    if rule == RULE_CARD_RENDER_SOURCE:
        python_match, rust_match = _PYTHON_CARD_SOURCE_RE.search(python_text), _RUST_CARD_SOURCE_RE.search(rust_text)
        if python[0] != 1 or rust[0] != 1 or not python_match or not rust_match or python_match.group(2) != rust_match.group(2):
            return None
        rewritten = python_text.replace(python_match.group(1), rust_match.group(1))
        return ((python[0], python[1], rewritten.encode("utf-8")), python_state) if rewritten == rust_text else None
    raise ValueError(f"모르는 설치 규칙: {rule}")


def install_self_check_cases() -> list:
    """6단계 설치 규칙의 자체 시험 쌍 — 규칙마다 설명하는 쌍과 조건 하나가 어긋나 설명하면 안 되는 쌍."""
    before = {"home": {"a": "f x 0"}, "outside": {}}
    after = {"home": {"a": "f y 0"}, "outside": {}}
    tb = "Traceback (most recent call last):\n  File \"x.py\", line 1, in <module>\n    f()\n"
    link = (1, b"", "오류: dst 위치가 symlink 입니다: /h/a. 링크를 따라가면\n".encode())
    card = (1, b"", "[엔진 오류] UnsafeDestPathError: dst 위치가 symlink 입니다: /h/a\n".encode())
    folder = (1, b"", "[엔진 오류] FileVsDirConflict: dst 가 디렉토리\n".encode())
    not_git = (1, b"", "[엔진 오류] RuntimeError: git 저장소 최상위가 아닙니다(`.git` 없음): /h\n".encode())
    warning = "앞\n경고: 설치 기록 형식이 올바르지 않아 증거 추론으로 판정합니다 (/h/i.json: bad (char 1)). 수정 경로: x\n"
    receipt = "[엔진 오류] InstallReceiptError: 설치 기록 형식이 올바르지 않습니다 (/h/i.json: bad (char 1)). 수정 경로: x.\n"
    os_python = (1, b"plan\n", f"앞\n{tb}PermissionError: [Errno 13] Permission denied: 'a.md'\n".encode())
    os_rust = (1, b"plan\n", "앞\n[엔진 오류] PermissionError: [Errno 13] Permission denied: 'a.md'\n".encode())
    drawn = "  ✓ 에이전트 카드 1개를 이 PC 의 local.conf 값으로 그렸습니다\nClaude·Codex 세션은 새로 열면 새 카드를 쓴다.\n"
    schema_python = (0, b"init\n", "앞\n경고: 설치 기록 schema 3 는 새롭습니다\n".encode())
    schema_rust = (0, ("init\n" + drawn).encode(), "앞\n".encode())
    cards_python = {"x": 1, "adapters": {".claude": {"agents/a.md": "f 1 0"}}}
    cards_rust = {"x": 1, "adapters": {".claude": {"agents/a.md": "f 1 0", "agents/b.md": "f 2 0"}}}
    leak = "[중단] 에이전트 카드를 그리지 못했습니다: 렌더 산출물 ({}) 위반 — 토큰\n"
    leak_python = (1, b"o\n", leak.format("/h/.project_manager/tools/pm_engine/agent_cards/claude/developer.md").encode())
    leak_rust = (1, b"o\n", leak.format("templates/claude_code/.claude/agents/developer.md").encode())
    leak_windows = (1, b"o\n", leak.format("C:\\h\\.project_manager\\tools\\pm_engine\\agent_cards\\claude\\developer.md").encode())
    leak_other = (1, b"o\n", leak.format("templates/claude_code/.claude/agents/architect.md").encode())
    clap = b"error: unexpected argument '--bogus' found\n\nUsage: pm config init [OPTIONS]\n\nFor more information, try '--help'.\n"
    argparse_error = "usage: pm-config [-h] {list}\npm-config: error: unrecognized arguments: --bogus\n".encode()
    order_python = "  ⚠ 작업 폴더 없음\n경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: zzz (/h/i.json).\n".encode()
    order_rust = "경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: zzz (/h/i.json).\n  ⚠ 작업 폴더 없음\n".encode()
    explain = explain_install_case
    return [
        (explain(RULE_DEST_LINK_REFUSAL, before, (0, b"p", b""), after, link, before), (link, before)),
        (explain(RULE_DEST_LINK_REFUSAL, before, (0, b"p", b""), after, link, after), None),
        (explain(RULE_CARD_PLACE_REFUSAL, before, (0, b"", b""), after, card, before), (card, before)),
        (explain(RULE_CARD_PLACE_REFUSAL, before, (1, b"", b"tb"), after, folder, before), (folder, before)),
        (explain(RULE_CARD_PLACE_REFUSAL, before, (0, b"", b""), after, (1, b"o\n", card[2]), before), None),
        (explain(RULE_NOT_GIT_TARGET, before, (0, b"p", b""), after, not_git, before), (not_git, before)),
        (explain(RULE_NOT_GIT_TARGET, before, (1, b"p", b""), after, not_git, before), None),
        (explain(RULE_RECEIPT_READ_ERROR, before, (0, b"", warning.encode()), before, (1, b"", receipt.encode()), before),
         ((1, b"", receipt.encode()), before)),
        (explain(RULE_RECEIPT_READ_ERROR, before, (0, b"", warning.replace("bad", "other").encode()), before,
                 (1, b"", receipt.encode()), before), None),
        (explain(RULE_WRITE_OS_ERROR, before, os_python, after, os_rust, after), ((1, b"plan\n", os_rust[2]), after)),
        (explain(RULE_WRITE_OS_ERROR, before, os_python, after, (1, b"plan\n", os_rust[2].replace(b"a.md", b"b.md")), after), None),
        (explain(RULE_WRITE_OS_ERROR, before, (1, b"o\n", os_python[2].replace(b"'a.md'", b"'/h/x/a.md'")), after, (1, b"p\n", os_rust[2]),
                 after), ((1, b"o\n", os_rust[2]), after)),
        (explain(RULE_WRITE_OS_ERROR, before, (1, b"plan\n", os_python[2].replace(b"PermissionError", b"KeyError")), after,
                 (1, b"plan\n", os_rust[2].replace(b"PermissionError", b"KeyError")), after), None),
        (explain(RULE_RECEIPT_SCHEMA, before, schema_python, cards_python, schema_rust, cards_rust), (schema_rust, cards_rust)),
        (explain(RULE_RECEIPT_SCHEMA, before, schema_python, {"x": 1, "adapters": {".claude": {"agents/c.md": "f 3 0"}}}, schema_rust,
                 cards_rust), None),
        (explain(RULE_RECEIPT_SCHEMA, before, schema_python, cards_python, (0, b"init\n", b"\xec\x95\x9e\n"), cards_rust), None),
        (explain(RULE_INIT_CLAP, before, (0, b"usage: pm-config init [-h]\n", b""), before, (0, b"Usage: pm config init [OPTIONS]\n", b""),
                 before), ((0, b"Usage: pm config init [OPTIONS]\n", b""), before)),
        (explain(RULE_INIT_CLAP, before, (2, b"", argparse_error), before, (2, b"", clap), before), ((2, b"", clap), before)),
        (explain(RULE_INIT_CLAP, before, (2, b"", argparse_error), before, (1, b"", clap), before), None),
        (explain(RULE_CARD_RENDER_SOURCE, before, leak_python, before, leak_rust, before), ((1, b"o\n", leak_rust[2]), before)),
        (explain(RULE_CARD_RENDER_SOURCE, before, leak_python, before, leak_other, before), None),
        # Windows 경로 구분자의 Python 표기도 같은 카드면 설명한다.
        (explain(RULE_CARD_RENDER_SOURCE, before, leak_windows, before, leak_rust, before), ((1, b"o\n", leak_rust[2]), before)),
        (explain(RULE_RECEIPT_WARNING_ORDER, before, (0, b"o", order_python), before, (0, b"p", order_rust), before),
         ((0, b"o", order_rust), before)),
        (explain(RULE_RECEIPT_WARNING_ORDER, before, (0, b"o", order_rust), before, (0, b"p", order_rust), before), None),
        (strip_install_engine_copy("  [copy] /h/.project_manager/tools/a.py\n  [copy] /h/pm-config.sh\n  [copy] /h/a.md\n"
                                   "  copied 3\n".encode(), {".project_manager/tools": "d", "a.md": "f"}, "?? pm-update.cmd\n?? a.md\n",
                                   "/h") if os.sep == "/" else None,
         ("  [copy] /h/a.md\n  copied 1\n".encode(), {"a.md": "f"}, "?? a.md\n", [RULE_ENGINE_COPY, RULE_ENTRY_SCRIPTS])
         if os.sep == "/" else None),
        (strip_install_engine_copy("  [keep] pm-config.sh\n  [keep] a.md\n  [lacking] pm-update.sh claude_code\n".encode(),
                                   {".pm_import_backups/d/.project_manager/tools/x.py": "f", ".pm_import_backups/d/a.md": "f"},
                                   None, "/h"),
         ("  [keep] a.md\n".encode(), {".pm_import_backups/d/a.md": "f"}, None, [RULE_ENGINE_COPY, RULE_ENTRY_SCRIPTS])),
        (strip_install_engine_copy(b"  [copy] /h/a.md\n  copied 1\n", {"a.md": "f"}, None, "/h"),
         (b"  [copy] /h/a.md\n  copied 1\n", {"a.md": "f"}, None, [])),
    ]


# 핸드오프 안내 글의 옛 명령 표기와 Rust 판 표기(설계 D15).
_HANDOFF_NOTATIONS = (
    ("`board.py live-test record`", "`pm board live-test record`"),
    ("`pm_delegate.py raw --unfinished`", "`pm delegate raw --unfinished`"),
    ("`pm-config.py task reopen ", "`pm config task reopen "),
    ("`pm_log.py archive --before ", "`pm log archive --before "),
    ("`domain.py capture ", "`pm domain capture "),
    ("`pm-config task todo done ", "`pm config task todo done "),
)
_HANDOFF_DATE_RE = re.compile(r"\[참고\] 날짜: (\d{4}-\d{2}-\d{2}),")
_RECORDED_AT_RE = re.compile(r'"recorded_at": "([^"]*)"')


def _handoff_notation(data: bytes) -> tuple[bytes, bool]:
    text = data.decode("utf-8", "replace")
    rewritten = text
    for old, new in _HANDOFF_NOTATIONS:
        rewritten = rewritten.replace(old, new)
    return rewritten.encode("utf-8"), rewritten != text


def _handoff_dates(python_stdout: bytes, rust_stdout: bytes, run_dates: tuple[str, str]) -> tuple[str, str] | None:
    """규칙 '현지 날짜' 를 걸 두 날짜(Python, Rust). `run_dates` 는 장치가 실행 환경으로 잰 현지 날짜(Python 실행 직전, Rust 실행
    직후)다. 그 둘이 다를 때(두 실행 사이에 자정이 지남)만 걸고, 두 출력의 날짜 줄이 저마다 그 실행의 잰 날짜와 같아야 한다.
    출력 날짜는 바꿀 두 값을 고르는 데만 쓴다(Rust 가 UTC 날짜를 쓰면 잰 날짜와 달라 설명하지 않는다)."""
    if run_dates[0] == run_dates[1]:
        return None
    python = _HANDOFF_DATE_RE.search(python_stdout.decode("utf-8", "replace"))
    rust = _HANDOFF_DATE_RE.search(rust_stdout.decode("utf-8", "replace"))
    if python is None or rust is None or (python.group(1), rust.group(1)) != run_dates:
        return None
    return run_dates


def handoff_python_outputs(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes,
                           run_dates: tuple[str, str]) -> tuple[bytes, bytes, list[str]]:
    """핸드오프 묶음의 Python 표준 출력·오류에 규칙 '명령 표기'·'현지 날짜' 를 건다."""
    applied: set[str] = set()
    stdout, out_changed = _handoff_notation(python_stdout)
    stderr, err_changed = _handoff_notation(python_stderr)
    if out_changed or err_changed:
        applied.add(RULE_COMMAND_NOTATION)
    dates = _handoff_dates(python_stdout, rust_stdout, run_dates)
    if dates is not None:
        stdout = stdout.replace(dates[0].encode(), dates[1].encode())
        stderr = stderr.replace(dates[0].encode(), dates[1].encode())
        applied.add(RULE_LOCAL_DATE)
    return stdout, stderr, [name for name in RULE_NAMES if name in applied]


# 규칙 '기록 시각' 이 받는 두 판 기록 시각의 차(초). 두 판은 같은 홈 사본에서 차례로 돈다.
_RECORDED_AT_MAX_GAP_SECONDS = 60


def _recorded_at_close(python_value: str, rust_value: str) -> bool:
    """두 `recorded_at` 이 시각 오프셋이 같고 차가 60초 안인가. 읽지 못하면 아니다."""
    import datetime
    try:
        python_at = datetime.datetime.fromisoformat(python_value)
        rust_at = datetime.datetime.fromisoformat(rust_value)
    except ValueError:
        return False
    if python_at.utcoffset() is None or python_at.utcoffset() != rust_at.utcoffset():
        return False
    return abs((rust_at - python_at).total_seconds()) <= _RECORDED_AT_MAX_GAP_SECONDS


def closed_session_state(python_state: dict, rust_state: dict) -> tuple[dict, list[str]]:
    """닫은 차수 칸(K4) — Rust 끝 상태 `leases` 글에서 task 행의 `closed_session` 칸을 지운 글이 Python 글과 같으면 그 사본과 규칙,
    아니면 그대로와 빈 목록. 글은 Python 판 쓰기 꼴(들여쓰기 2, 끝 줄바꿈)로 다시 쓴다."""
    python_leases, rust_leases = python_state.get("leases"), rust_state.get("leases")
    if not (isinstance(python_leases, str) and isinstance(rust_leases, str)) or python_leases == rust_leases:
        return rust_state, []
    try:
        document = json.loads(rust_leases)
    except json.JSONDecodeError:
        return rust_state, []
    tasks = document.get("tasks") if isinstance(document, dict) else None
    if not isinstance(tasks, list) or not any(isinstance(task, dict) and "closed_session" in task for task in tasks):
        return rust_state, []
    for task in tasks:
        if isinstance(task, dict):
            task.pop("closed_session", None)
    rewritten = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    if rewritten != python_leases:
        return rust_state, []
    return dict(rust_state, leases=rewritten), [RULE_CLOSED_SESSION]


def handoff_python_state(python_state: dict, rust_state: dict, python_stdout: bytes, rust_stdout: bytes,
                         run_dates: tuple[str, str]) -> tuple[dict, list[str]]:
    """핸드오프 묶음의 Python 끝 상태에 규칙 '현지 날짜'·'기록 시각' 을 건다."""
    applied: set[str] = set()
    state = dict(python_state, pm_state=dict(python_state["pm_state"]))
    dates = _handoff_dates(python_stdout, rust_stdout, run_dates)
    if dates is not None:
        for key in ("log", "dashboard"):
            if state[key] is not None and dates[0] in state[key]:
                state[key] = state[key].replace(*dates)
                applied.add(RULE_LOCAL_DATE)
        for task, text in state["pm_state"].items():
            if text is not None and dates[0] in text:
                state["pm_state"][task] = text.replace(*dates)
                applied.add(RULE_LOCAL_DATE)
    python_leases, rust_leases = state["leases"], rust_state["leases"]
    if python_leases is not None and rust_leases is not None:
        rust_values = _RECORDED_AT_RE.findall(rust_leases)
        python_values = _RECORDED_AT_RE.findall(python_leases)
        if (len(rust_values) == len(python_values) and rust_values != python_values
                and all(_recorded_at_close(left, right) for left, right in zip(python_values, rust_values))):
            replacements = iter(rust_values)
            state["leases"] = _RECORDED_AT_RE.sub(lambda _match: f'"recorded_at": "{next(replacements)}"', python_leases)
            applied.add(RULE_RECORD_TIME)
    return state, [name for name in RULE_NAMES if name in applied]


# ── log·adr·domain 묶음의 규칙 둘(R5-02 설계 13.1절, `logadr.py`, Python 쪽만 고쳐 쓴다) ──────────────────────────

# 규칙 '명령 표기' 의 대상 글(R5-02 다른 동작 15). archive 조각 머리, checkpoint 중단 글, 모순 안내의 재생성 줄. R7-04(T-1146 다른
# 동작 1): ctx 안내·전언 경고·진행 중 작업·할 일·복구 포인터·한도 기록 안내의 백틱 명령과 `py -3` 안내 지우기.
_LOGADR_NOTATIONS = (
    ("> `pm_log.py archive --", "> `pm log archive --"),
    ("이 세션에서 pm_bootstrap.py --task 이름 으로 task 를 연다.", "이 세션에서 pm bootstrap --task 이름 으로 task 를 연다."),
    ("  프롬프트 재생성: python3 .project_manager/tools/contradiction_lint.py ", "  프롬프트 재생성: pm adr contradiction-lint "),
    ("(Windows는 `py -3`)", ""),
    ("`python3 .project_manager/tools/pm_log.py tail`", "`pm log tail`"),
    ("`python3 .project_manager/tools/pm_log.py checkpoint --task <task>", "`pm log checkpoint --task <task>"),
    ("`python3 .project_manager/tools/pm_delegate.py ticket copies --uncollected`", "`pm delegate ticket copies --uncollected`"),
    ("`python3 .project_manager/tools/pm_delegate.py raw --unfinished`", "`pm delegate raw --unfinished`"),
    ("`pm-config task todo ", "`pm config task todo "),
    ("`python3 .project_manager/tools/pm_bootstrap.py --task ", "`pm bootstrap --task "),
    ("`pm_config.py apply`", "`pm config apply`"),
)
_LOGADR_ARCHIVE_PREFIX = ".project_manager/wiki/log/archive/"


def _logadr_notation(text: str) -> str:
    for old, new in _LOGADR_NOTATIONS:
        text = text.replace(old, new)
    return text


def _json_layouts(value, data: bytes):
    """`data` 를 바이트 그대로 다시 쓰는 Python `json.dumps` 꼴(ASCII escape 여부, 구분자, 끝 줄바꿈). 찾지 못하면 None."""
    # Windows 의 Python 은 끝 줄바꿈을 CRLF 로 쓴다(줄 끝 자체는 규칙 '줄 끝' 이 뒤에서 본다).
    tail = b"\r\n" if data.endswith(b"\r\n") else b"\n" if data.endswith(b"\n") else b""
    for ascii_only in (True, False):
        for separators in ((", ", ": "), (",", ":")):
            if json.dumps(value, ensure_ascii=ascii_only, separators=separators).encode("utf-8") + tail == data:
                return ascii_only, separators, tail
    return None


def _noted_json(value):
    if isinstance(value, str):
        return _logadr_notation(value)
    if isinstance(value, dict):
        return {key: _noted_json(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_noted_json(item) for item in value]
    return value


def hook_python_notation(python_stdout: bytes, python_stderr: bytes) -> tuple[bytes, bytes, list[str]]:
    """훅 진입 묶음(R7-07)의 Python 출력에 규칙 '명령 표기'(R7-04 의 정한 글 목록)를 건다. 표준 출력이 JSON 한 줄이면 글 값에만 걸고
    Python 이 쓴 꼴(ASCII escape, 구분자, 끝 줄바꿈) 그대로 다시 쓴다. 글을 바꾸지 않았으면 규칙 없이 그대로 돌려준다."""
    out = python_stdout
    try:
        value = json.loads(python_stdout) if python_stdout.strip() else None
    except ValueError:
        value = None
    layout = _json_layouts(value, python_stdout) if value is not None else None
    if layout is not None:
        ascii_only, separators, tail = layout
        out = json.dumps(_noted_json(value), ensure_ascii=ascii_only, separators=separators).encode("utf-8") + tail
    else:
        out = _logadr_notation(python_stdout.decode("utf-8", "replace")).encode("utf-8") if python_stdout else python_stdout
    err = _logadr_notation(python_stderr.decode("utf-8", "replace")).encode("utf-8") if python_stderr else python_stderr
    if (out, err) == (python_stdout, python_stderr):
        return python_stdout, python_stderr, []
    return out, err, [RULE_COMMAND_NOTATION]


_COMPACT_RECORDED_AT_RE = re.compile(r'"recorded_at":"([^"]*)"')
# 압축 경계를 알리지 않는 하네스의 경계 id(`implicit-<UTC 시각>-<임의 hex 32>`) — 실행마다 새로 만든다.
_IMPLICIT_BOUNDARY_RE = re.compile(r"implicit-\d{8}T\d{12}Z-[0-9a-f]{32}")


_HOOK_CHECKPOINT_MARK = ".local/ctx-stop/compact-checkpoint."


def hook_python_tree(python_tree: dict, rust_tree: dict) -> tuple[dict, list[str]]:
    """훅 진입 묶음(R7-07)의 Python 끝 트리(경로 → 글)에 규칙 '기록 시각' 을 건다. 관측 기록 줄의 `recorded_at`(가까운 시각)과 경계
    경계 기록 파일 이름의 implicit 경계 id(이름 차례로 짝, 바이트가 같은 파일만)를 Rust 값으로 바꾼다. 바꾸지 않았으면 규칙 없이 돌려준다."""
    tree = dict(python_tree)
    applied = False
    line_ending = False
    if _PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE:
        # 압축 기록 표지 파일: Windows 의 Python 은 글 모드로 써서 CRLF, Rust 는 LF 다(규칙 '줄 끝').
        for key, text in list(tree.items()):
            if _HOOK_CHECKPOINT_MARK in key and "\r\n" in text:
                tree[key] = text.replace("\r\n", "\n")
                line_ending = True
    python_only = sorted(key for key in tree if key not in rust_tree and _IMPLICIT_BOUNDARY_RE.search(key))
    rust_only = sorted(key for key in rust_tree if key not in tree and _IMPLICIT_BOUNDARY_RE.search(key))
    if len(python_only) == len(rust_only):
        for python_key, rust_key in zip(python_only, rust_only):
            if (_IMPLICIT_BOUNDARY_RE.sub("", python_key) == _IMPLICIT_BOUNDARY_RE.sub("", rust_key)
                    and tree[python_key] == rust_tree[rust_key]):
                tree[rust_key] = tree.pop(python_key)
                applied = True
    for key, text in list(tree.items()):
        rust_text = rust_tree.get(key)
        if rust_text is None or rust_text == text:
            continue
        python_values, rust_values = _COMPACT_RECORDED_AT_RE.findall(text), _COMPACT_RECORDED_AT_RE.findall(rust_text)
        if (python_values and len(python_values) == len(rust_values)
                and all(_recorded_at_close(left, right) for left, right in zip(python_values, rust_values))):
            replacements = iter(rust_values)
            rewritten = _COMPACT_RECORDED_AT_RE.sub(lambda _match: f'"recorded_at":"{next(replacements)}"', text)
            if rewritten == rust_text:
                tree[key] = rewritten
                applied = True
    names = ([RULE_LINE_ENDING] if line_ending else []) + ([RULE_RECORD_TIME] if applied else [])
    return (tree, names) if names else (python_tree, [])


def _logadr_dates(run_dates: tuple[str, str]) -> tuple[str, str] | None:
    """규칙 '현지 날짜' 를 걸 두 날짜 — 두 실행 사이에 자정이 지나 잰 현지 날짜가 다를 때만."""
    return None if run_dates[0] == run_dates[1] else run_dates


def logadr_python_outputs(python_stdout: bytes, python_stderr: bytes,
                          run_dates: tuple[str, str]) -> tuple[bytes, bytes, list[str]]:
    """log·adr·domain 묶음의 Python 표준 출력·오류에 규칙 '명령 표기'·'현지 날짜' 를 건다(글을 바꾼 규칙만 돌려준다)."""
    applied: set[str] = set()
    out, err = python_stdout.decode("utf-8", "replace"), python_stderr.decode("utf-8", "replace")
    noted_out, noted_err = _logadr_notation(out), _logadr_notation(err)
    if (noted_out, noted_err) != (out, err):
        applied.add(RULE_COMMAND_NOTATION)
    dates = _logadr_dates(run_dates)
    if dates is not None and (dates[0] in noted_out or dates[0] in noted_err):
        noted_out, noted_err = noted_out.replace(*dates), noted_err.replace(*dates)
        applied.add(RULE_LOCAL_DATE)
    if not applied:
        return python_stdout, python_stderr, []
    return noted_out.encode("utf-8"), noted_err.encode("utf-8"), [name for name in RULE_NAMES if name in applied]


_LOGADR_CHECKPOINT_MARK = "/.local/ctx-stop/compact-checkpoint."


def logadr_python_tree(python_tree: dict, rust_tree: dict, run_dates: tuple[str, str]) -> tuple[dict, list[str]]:
    """log·adr·domain 묶음의 Python 끝 파일(사례 폴더 기준 `/` 경로)에 규칙을 건다 — archive 조각 머리의 명령 표기, 두 실행의 현지 날짜가 다를 때 두 판이
    다른 파일의 날짜. 규칙이 바꾼 파일만 바뀐다."""
    applied: set[str] = set()
    tree = dict(python_tree)
    dates = _logadr_dates(run_dates)
    for path, data in python_tree.items():
        if rust_tree.get(path) == data:
            continue
        text = data.decode("utf-8", "replace")
        if path.startswith(_LOGADR_ARCHIVE_PREFIX) or "/" + _LOGADR_ARCHIVE_PREFIX in path:
            noted = _logadr_notation(text)
            if noted != text:
                applied.add(RULE_COMMAND_NOTATION)
                text = noted
        if dates is not None and dates[0] in text:
            text = text.replace(*dates)
            applied.add(RULE_LOCAL_DATE)
        if (_PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE and _LOGADR_CHECKPOINT_MARK in path and "\r\n" in text
                and b"\r" not in rust_tree.get(path, b"\r")):
            # 압축 기록 표지 파일: Windows 의 Python 은 글 모드로 써서 CRLF, Rust 는 LF 다(규칙 '줄 끝').
            text = text.replace("\r\n", "\n")
            applied.add(RULE_LINE_ENDING)
        if text.encode("utf-8") != data:
            tree[path] = text.encode("utf-8")
    return tree, [name for name in RULE_NAMES if name in applied]


# ── 어댑터 설정(R6-03, `stage6_adapter.py`) ─────────────────────────────

# 출하 파일 기록 — 두 판 끝 상태 `install.json` 에서 지우는 칸(Python 기록은 먼저 새 꼴로 바꾼다).
_RECEIPT_DROPPED_KEYS = ("schema", "instance_owned_templates")
_ADAPTER_SOURCE_PREFIXES = ("# 어댑터 config 판정 (소스: ", "# 세트 수용 대상 ")
_COMMIT_RE = re.compile(r"\A[0-9a-f]{40}\Z")
_BASELINE_HEAD_RE = re.compile(r"\A(--- [^\n@]+@)([0-9a-f]{40})\n")
_CHECK_TAIL = "버전 요약은 기준 기록별 수명"
_SYNC_ARGV = ("config", "sync-adapter-config")


def _adapter_source_text(text: str, slot: str, version: str) -> str:
    """`(소스: <슬롯>)` 을 `(소스: pm <판>)` 으로 — 목록·세트 머리 줄만."""
    lines = text.splitlines(keepends=True)
    for index, line in enumerate(lines):
        if line.startswith(_ADAPTER_SOURCE_PREFIXES):
            lines[index] = line.replace(f"(소스: {slot})", f"(소스: pm {version})")
    return "".join(lines)


def _adapter_source_document(document: dict, slot: str, version: str) -> bool:
    """현황 JSON `adapters` 의 원본 표기를 Rust 꼴로. 바꾼 것이 있으면 True."""
    adapters = document.get("adapters")
    if not isinstance(adapters, dict):
        return False
    changed = False
    if adapters.get("source") == slot:
        adapters["source"] = f"pm {version}"
        changed = True
    for row in adapters.get("files", []):
        rev = row.get("template_rev")
        if isinstance(rev, str) and _COMMIT_RE.match(rev):
            row["template_rev"] = version
            changed = True
        diff = row.get("diff_vs_baseline")
        if isinstance(diff, str) and _BASELINE_HEAD_RE.match(diff):
            row["diff_vs_baseline"] = _BASELINE_HEAD_RE.sub(lambda match: f"{match.group(1)}{version}\n", diff, count=1)
            changed = True
    return changed


# 두 판 훅 판정 다름(R7-09) — 현황 JSON 기능 표의 훅 행에서 판마다 진입점으로 더한 단위. Python 은 옛 디스패처 단위
# (`<matcher>:.claude/ctx_stop_hook.sh`·`<matcher>:.codex/pm_orch_codex.py`), Rust 는 `<matcher>:.project_manager/bin/pm hook <하네스> <이름>`.
_HOOK_SET_CONFIGS = (".claude/settings.json", ".codex/hooks.json")
_PYTHON_ENTRY_UNIT_RE = re.compile(r"[^:]*:\.(?:claude/ctx_stop_hook\.sh|codex/pm_orch_codex\.py)")
_RUST_ENTRY_UNIT_RE = re.compile(r"[^:]*:\.project_manager/bin/pm hook (?:claude|codex) [A-Za-z][A-Za-z0-9_-]*")
_UNIT_SEPARATOR = ", "


def _without_entry_units(document, pattern) -> bool:
    """현황 JSON 의 훅 세트 설정 행에서 `hooks.*` 기능의 진입점 단위를 빼고 판정·거리를 다시 센다. 뺀 것이 있으면 참."""
    adapters = document.get("adapters") if isinstance(document, dict) else None
    files = adapters.get("files") if isinstance(adapters, dict) else None
    changed = False
    for row in files if isinstance(files, list) else []:
        if not (isinstance(row, dict) and row.get("path") in _HOOK_SET_CONFIGS and isinstance(row.get("features"), list)):
            continue
        for feature in row["features"]:
            if not (isinstance(feature, dict) and str(feature.get("name", "")).startswith("hooks.")):
                continue
            for side in ("project", "latest"):
                value = feature.get(side)
                if isinstance(value, str):
                    units = value.split(_UNIT_SEPARATOR)
                    kept = [unit for unit in units if not pattern.fullmatch(unit)]
                    if len(kept) != len(units):
                        changed = True
                        feature[side] = _UNIT_SEPARATOR.join(kept)
            project, latest = feature.get("project"), feature.get("latest")
            if project is not None and latest is not None:
                feature["verdict"] = "same" if project == latest else "differs"
        row["distance"] = sum(1 for feature in row["features"] if isinstance(feature, dict) and feature.get("verdict") != "same")
    return changed


def hook_feature_units(python_stdout: bytes, rust_stdout: bytes) -> tuple[bytes, bytes, bool]:
    """'두 판 훅 판정 다름'(현황 JSON) — 두 판의 훅 세트 설정 행에서 각 판의 진입점 단위만 빼고 판정·거리를 다시 센다. 두 판 모두
    현황 JSON 이고 어느 쪽이든 뺀 단위가 있을 때만 건다. 남은 단위·판정·거리가 다르면 차이로 남는다."""
    python_document, rust_document = _machine_document(python_stdout), _machine_document(rust_stdout)
    if not (isinstance(python_document, dict) and isinstance(rust_document, dict) and "schema" in python_document and "schema" in rust_document):
        return python_stdout, rust_stdout, False
    python_changed = _without_entry_units(python_document, _PYTHON_ENTRY_UNIT_RE)
    rust_changed = _without_entry_units(rust_document, _RUST_ENTRY_UNIT_RE)
    if not (python_changed or rust_changed):
        return python_stdout, rust_stdout, False
    return _dumped(python_document), _dumped(rust_document), True


def adapter_outputs(argv: list[str], returncode: int, python: tuple[bytes, bytes], rust: tuple[bytes, bytes], slot: str,
                    version: str) -> tuple[bytes, bytes, bytes, bytes, list[str]]:
    """어댑터 묶음의 출력 규칙 — (Python 표준 출력, Python 표준 오류, Rust 표준 출력, Rust 표준 오류, 적용한 규칙).

    '어댑터 원본 표기': Python 목록·세트 머리 줄의 `(소스: <슬롯>)` 과 현황 `adapters.source`(슬롯 경로)·행 `template_rev`(40자리 커밋)·
    `diff_vs_baseline` 첫 줄 `@<커밋>` 을 `pm <판>`·`<판>` 으로. '검사 끝 줄': `--check` 의 Python `버전 요약은 기준 기록별 수명` 줄을
    지운다. '뒤 단계 현황 절'·'옮기지 않는 키' 는 `strip_later_stage_status`, 인자 오용(rc 2)은 '인자 해석 오류 문구'. 훅 세트 줄은
    지우지 않는다(나오면 차이). '두 판 훅 판정 다름' 은 현황 JSON 기능 표의 훅 행에서 각 판의 진입점 단위만 뺀다(`hook_feature_units`)."""
    applied: set[str] = set()
    (python_stdout, python_stderr), (rust_stdout, rust_stderr) = _python_line_endings(python, applied), rust
    text = python_stdout.decode("utf-8", "replace")
    replaced = _adapter_source_text(text, slot, version)
    if replaced != text:
        applied.add(RULE_ADAPTER_SOURCE)
        text = replaced
    if tuple(argv[:2]) == _SYNC_ARGV and "--check" in argv:
        kept = "".join(line for line in text.splitlines(keepends=True) if not line.startswith(_CHECK_TAIL))
        if kept != text:
            applied.add(RULE_CHECK_TAIL)
            text = kept
    python_stdout = text.encode("utf-8")
    document = _machine_document(python_stdout)
    if isinstance(document, dict) and "schema" in document and _adapter_source_document(document, slot, version):
        applied.add(RULE_ADAPTER_SOURCE)
        python_stdout = _dumped(document)
    python_stdout, python_stderr, rust_stdout, status_rules = strip_later_stage_status(python_stdout, python_stderr, rust_stdout)
    applied.update(status_rules)
    python_stdout, rust_stdout, hook_units_changed = hook_feature_units(python_stdout, rust_stdout)
    if hook_units_changed:
        applied.add(RULE_HOOK_JUDGMENT_DIFFERS)
    python_text, rust_text = python_stderr.decode("utf-8", "replace"), rust_stderr.decode("utf-8", "replace")
    if returncode == PARSE_ERROR_EXIT_CODE and _ARGPARSE_ERROR_RE.match(python_text) and _CLAP_ERROR_RE.match(rust_text):
        applied.add(RULE_PARSE_ERROR_TEXT)
        python_stderr = rust_stderr = _PARSE_ERROR_PLACEHOLDER.encode("utf-8")
    return python_stdout, python_stderr, rust_stdout, rust_stderr, [name for name in RULE_NAMES if name in applied]


def adapter_receipt_state(python_state: dict, rust_state: dict, template_sha256, version: str) -> tuple[dict, dict, list[str]]:
    """'출하 파일 기록' — Python 끝 상태의 `install.json`(schema 2)과 `adapter_baseline.json` 을 `install_receipt_v3.convert_document` 와 같은
    규칙(`template_sha256(출하 키)` 는 출하본 내용 해시, `version` 은 Rust 판의 판)으로 새 꼴 문서로 바꿔 Rust 기록의 `shipped` 와 그대로
    맞댄다. 두 쪽에서 지우는 칸은 `schema` 와 `instance_owned_templates` 뿐이고, 옛 기준 기록(`baseline`)은 바꾼 뒤 끝 상태에서 뺀다. 지우거나
    바꾼 것이 있으면 규칙을 적용한 것으로 센다."""
    import install_receipt_v3
    applied = False

    def dropped(receipt):
        nonlocal applied
        if not isinstance(receipt, dict):
            return receipt
        if any(key in receipt for key in _RECEIPT_DROPPED_KEYS):
            applied = True
        return {key: value for key, value in receipt.items() if key not in _RECEIPT_DROPPED_KEYS}

    python_receipt = python_state.get("receipt")
    if isinstance(python_receipt, dict) and install_receipt_v3.COORDINATES_KEY in python_receipt:
        python_receipt = install_receipt_v3.convert_document(python_receipt, python_state.get("baseline"), template_sha256, version)
        applied = True
    python_state = {**python_state, "receipt": dropped(python_receipt), "baseline": None}
    rust_state = {**rust_state, "receipt": dropped(rust_state.get("receipt")), "baseline": rust_state.get("baseline")}
    return python_state, rust_state, [RULE_SHIPPED_RECORD] if applied else []


def adapter_self_check_cases() -> list:
    """어댑터 규칙의 자체 시험 쌍(규칙마다 맞는 쌍과 맞지 않는 쌍)."""
    slot, version = "/s/slot", "v9.9.9"
    commit = "a" * 40
    head_py = "# 어댑터 config 판정 (소스: /s/slot)\n  - x\n".encode()
    head_rs = "# 어댑터 config 판정 (소스: pm v9.9.9)\n  - x\n".encode()
    check_py = head_py + "✓ ok\n버전 요약은 기준 기록별 수명 — x\n".encode()
    check_rs = head_rs + "✓ ok\n".encode()
    hook_line = "[중단] 어댑터 훅 세트 버전 불일치(codex) — x.\n".encode()
    status = {"schema": 2, "harnesses": ["codex"], "conf": {"missing_required": []},
              "adapters": {"source": slot, "files": [{"template_rev": commit, "diff_vs_baseline": f"--- a.json@{commit}\n+++ a.json\n"}]}}
    status_rs = {"schema": 2, "harnesses": ["codex"], "conf": {"missing_required": []},
                 "adapters": {"source": f"pm {version}",
                              "files": [{"template_rev": version, "diff_vs_baseline": f"--- a.json@{version}\n+++ a.json\n"}]}}
    sync = ["config", "sync-adapter-config"]
    hooks = ".codex/hooks.json"
    coordinate = {hooks: {"source": "templates/codex/.codex/hooks.json", "weight": "full"},
                  "AGENTS.md": {"source": "templates/codex/AGENTS.md", "weight": "full"}}
    receipt_py = {"receipt": {"harnesses": ["codex"], "schema": 2, "instance_owned_templates": coordinate},
                  "baseline": {"files": {hooks: {"sha256": "d1", "template_rev": commit, "recorded_at": "2026-12-10T09:00:00+09:00"}}}}
    shipped_rs = {hooks: {"sha256": "d1", "template": "templates/codex/.codex/hooks.json", "template_sha256": "t-hooks", "version": version},
                  "AGENTS.md": {"template": "templates/codex/AGENTS.md", "template_sha256": "t-agents", "version": version}}
    receipt_rs = {"receipt": {"harnesses": ["codex"], "schema": 3, "shipped": shipped_rs}, "baseline": None}
    template_hash = {"templates/codex/.codex/hooks.json": "t-hooks", "templates/codex/AGENTS.md": "t-agents"}.__getitem__
    same = {"receipt": {"harnesses": ["codex"], "shipped": shipped_rs}, "baseline": None}

    def with_entry(**changed) -> dict:
        return {**receipt_rs, "receipt": {**receipt_rs["receipt"], "shipped": {**shipped_rs, hooks: {**shipped_rs[hooks], **changed}}}}

    def feature_status(latest: str, verdict: str, distance: int, both: bool = False, path: str = hooks) -> dict:
        project = latest if both else ".*:a.sh"
        feature = {"name": "hooks.PostCompact", "project": project, "latest": latest, "verdict": verdict}
        return {"schema": 2, "adapters": {"files": [{"path": path, "features": [feature], "distance": distance}]}}
    return [
        (adapter_outputs(sync, 0, (head_py, b""), (head_rs, b""), slot, version)[0] == head_rs, True),
        # Rust 가 `--from` 경로(슬롯)를 내면 맞지 않는다.
        (adapter_outputs(sync, 0, (head_py, b""), (head_py, b""), slot, version)[0] == head_py, False),
        (adapter_outputs([*sync, "--check"], 0, (check_py, b""), (check_rs, b""), slot, version)[0] == check_rs, True),
        # `--check` 가 아닌 갈래의 같은 줄은 지우지 않는다.
        (adapter_outputs(sync, 0, (check_py, b""), (check_rs, b""), slot, version)[0] == check_rs, False),
        (adapter_outputs(["config", "status", "--json", "--with-adapters"], 0, (_dumped(status), b""), (_dumped(status_rs), b""),
                         slot, version)[:3:2], (_dumped(status_rs), _dumped(status_rs))),
        # Rust 현황에 harnesses 가 없으면 같아지지 않는다.
        (adapter_outputs(["config", "status", "--json", "--with-adapters"], 0, (_dumped(status), b""),
                         (_dumped({key: value for key, value in status_rs.items() if key != "harnesses"}), b""), slot, version)[0]
         == _dumped({key: value for key, value in status_rs.items() if key != "harnesses"}), False),
        # 시나리오 홈에서 훅 세트 줄이 나오면 지우지 않는다(차이로 남는다).
        (adapter_outputs([*sync, "--check"], 1, (b"", hook_line), (b"", b""), slot, version)[1], hook_line),
        # 두 판 훅 판정 다름: 각 판의 진입점 단위만 빼면 같아진다(판정·거리도 다시 셈).
        (hook_feature_units(_dumped(feature_status(".*:a.sh, .*:.codex/pm_orch_codex.py", "differs", 1)),
                            _dumped(feature_status(".*:.project_manager/bin/pm hook codex PostCompact, .*:a.sh", "same", 0, both=True))),
         (_dumped(feature_status(".*:a.sh", "same", 0, both=True)), _dumped(feature_status(".*:a.sh", "same", 0, both=True)), True)),
        # 진입점 단위 밖의 차이는 남는다.
        ((lambda got: got[0] == got[1])(hook_feature_units(_dumped(feature_status(".*:a.sh, .*:.codex/pm_orch_codex.py", "differs", 1)),
                                                           _dumped(feature_status(".*:b.sh", "same", 0, both=True)))), False),
        # 훅 세트 설정이 아닌 행은 건드리지 않는다.
        (hook_feature_units(_dumped(feature_status(".*:.codex/pm_orch_codex.py", "differs", 1, path=".codex/config.toml")),
                            _dumped(feature_status(".*:.codex/pm_orch_codex.py", "differs", 1, path=".codex/config.toml")))[2], False),
        (adapter_receipt_state(receipt_py, receipt_rs, template_hash, version), (same, same, [RULE_SHIPPED_RECORD])),
        # Rust 기록 항목의 sha256·template·template_sha256·version 가운데 하나만 달라도 같아지지 않는다.
        *[((lambda got: got[0] == got[1])(adapter_receipt_state(receipt_py, with_entry(**{field: "x"}), template_hash, version)), False)
          for field in ("sha256", "template", "template_sha256", "version")],
        # Rust 기록에 Python 에 없는 항목이 있으면 같아지지 않는다.
        (adapter_receipt_state(receipt_py, {**receipt_rs, "receipt": {**receipt_rs["receipt"], "shipped": {**shipped_rs, ".codex/config.toml": {"sha256": "z"}}}},
                               template_hash, version)[1]["receipt"] == same["receipt"], False),
        # Rust 기록에 다른 칸(`recorded_at`)이 있으면 남아 차이가 된다.
        (adapter_receipt_state(receipt_py, {**receipt_rs, "receipt": {**receipt_rs["receipt"], "recorded_at": "x"}}, template_hash,
                               version)[1]["receipt"].get("recorded_at"), "x"),
    ]


# ── 묶음 종결(R4-13) ──────────────────────────────────────────────────────

CLOSE_TIME_WINDOW_SECONDS = 60
_CLOSE_RESUME = "  · 종결은 [{}/{}] 에서 멈췄다 — 다시 실행하면 끝난 단계는 건너뛰고 이 단계부터 이어간다.\n"
_CLOSE_RETIRED_ARGUMENTS = ("--section", "--reconcile-integrated", "--integrated-rev", "--legacy-base-rev", "--user-ack", "--repo", "--slot")
_CLOSE_UNEXPECTED_RE = re.compile(r"\Aerror: unexpected argument '(--[a-z-]+)' found\n")
_CLOSE_ARGPARSE_RE = re.compile(r"\Ausage: ticket_finish\.py [^\n]*\n(?:[^\n]*\n)*?ticket_finish\.py: error: [^\n]*\n\Z")
_CLOSE_CLUSTER_ID_FORM = "error: --cluster는 board 묶음 기록 id 형식이어야 합니다\n"
# 이 파일 아래쪽에서 `_CLAP_ERROR_RE` 를 느슨한 꼴로 다시 정의하므로(뒤에 붙은 글도 받는다) 종결 규칙은 자기 꼴을 쓴다.
_CLOSE_CLAP_RE = re.compile(r"\Aerror: [^\n]*\n(?:[^\n]*\n)*For more information, try '--help'\.\n\Z")
_CLOSE_SLOT_WITHOUT_GIT_RE = re.compile(r"\A\[엔진 오류\] RuntimeError: 슬롯 '[^'\n]+' 의 폴더 [^\n]* 에 `\.git` 이 없다 — [^\n]*\n\Z")
_CLOSE_DRY_RESIDUE_RE = re.compile(r"\A\n\[중단\] 작업 트리에 남은 변경이 있어 재배치하지 않는다 \([0-9]+건 · [^\n]*\) — 앞 단계가 커밋하지 못한 경로를 확인하라\.\n\Z")
_CLOSE_PATHSPEC_RE = re.compile(r"\A\n\[중단\] T-[0-9]+ 커밋 실패 \(rc=1\): error: pathspec '[^'\n]+' did not match any file\(s\) known to git\n\Z")
_CLOSE_REBASE_PY = "\n[중단] 재배치 충돌 — 원상 복구했다. 충돌을 해소한 뒤 다시 실행하라: "
_CLOSE_REBASE_RS_RE = re.compile(r"\A\n\[중단\] 재배치 충돌 — 그대로 두었다\([^\n]*\)\. 그 트리에서 충돌을 해소해 `git rebase --continue` 로 끝내거나 `git rebase --abort` 로 되돌린 뒤 다시 실행하라: ")
_CLOSE_MERGE_PY = "\n[중단] 머지 충돌 — 원상 복구했다(merge --abort). 충돌을 해소한 뒤 다시 실행하라: "
_CLOSE_MERGE_RS_RE = re.compile(r"\A\n\[중단\] 머지 실패 — 그대로 두었다\([^\n]*\)\. 그 트리에서 충돌을 해소해 커밋하거나 `git merge --abort` 로 되돌린 뒤 다시 실행하라: ")
_CLOSE_BOARD_STEP = "[2/4] board.py complete...\n"
_CLOSE_TRACEBACK_TAIL_RE = re.compile(r"  Traceback \(most recent call last\):\n(?:[^\n]*\n)*?([A-Za-z_.]*Error: [^\n]*)\n\Z")
_CLOSE_RECORD_ABORT_RE = re.compile(r"\A\n\[중단\] board\.py complete 실패 \(rc=1\)\. log/current\.md 는 이미 편집됐다\.\n\n\[중단\] T-[0-9]+ 완료 기록이 중단됐다 \(rc=1\) — [^\n]*\n\Z")
_CLOSE_TAIL_RE = re.compile(r"^\[완료\] (T-[0-9]+) 기록 완료\.[^\n]*$", re.M)
_CLOSE_WARNING_COUNT_RE = re.compile(r"^\s*⚠ (?:\[[^\]\n]*\] )?(남은 미스테이지 변경|스코프 밖 staged) ([0-9]+)건", re.M)
_CLOSE_COMPLETED_AT_RE = re.compile(r"completed_at: '(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)\+00:00'")
_CLOSE_WORK_KEYS = ("work status", "work index", "work markers", "work head")
# D7 처럼 Rust 만 끝까지 간 사례의 저장소마다 새 커밋 메시지(실행 전 커밋 뒤, 위상 차례). 코드의 첫 커밋은 재배치로 다시 쓴 사례
# 꼴의 개발자 커밋이다.
_CLOSE_COMPLETED_MESSAGES = {
    "board": ["complete T-0007\n", "complete T-0008\n", "C-rc board — rc\n"],
    "home": ["C-rc board — rc\n"],
    "code": ["T-0007 developer 산출\n", "종결 대상 하나\n", "종결 대상 둘\n", "C-rc merge — rc\n"],
}
_CLOSE_INTEGRATION_KEYS = ("integration status", "integration index", "integration markers")


def _close_finished_tail(stdout: str) -> str:
    """D12 — 멤버 덩이마다 `[완료]` 꼬리를 그 덩이의 `⚠` 머리 줄 건수로 다시 쓴다."""
    segments = stdout.split("[ticket_finish] ")
    for index, segment in enumerate(segments[1:], start=1):
        counts = {"남은 미스테이지 변경": 0, "스코프 밖 staged": 0}
        for kind, count in _CLOSE_WARNING_COUNT_RE.findall(segment):
            counts[kind] += int(count)
        unstaged, staged = counts["남은 미스테이지 변경"], counts["스코프 밖 staged"]
        tail = "" if unstaged + staged == 0 else f" ⚠ 남은 미스테이지 변경 {unstaged}건 · 스코프 밖 staged {staged}건 — 위 [3/4] 목록 확인."
        segments[index] = _CLOSE_TAIL_RE.sub(lambda found: f"[완료] {found.group(1)} 기록 완료.{tail}", segment)
    return "[ticket_finish] ".join(segments)


def _close_seconds(stamp: str) -> float:
    return datetime.datetime.fromisoformat(stamp).timestamp()


def _close_completed_times(python_state: dict, rust_state: dict) -> None:
    """완료 시각 — 같은 명세의 `completed_at` 값 수가 같고 차가 창 안이면 Python 값을 Rust 값으로 둔다(제자리 고침)."""
    for key, python_text in list(python_state.get("tickets", {}).items()):
        rust_text = rust_state.get("tickets", {}).get(key)
        if rust_text is None or python_text == rust_text:
            continue
        python_times = _CLOSE_COMPLETED_AT_RE.findall(python_text)
        rust_times = _CLOSE_COMPLETED_AT_RE.findall(rust_text)
        if not python_times or len(python_times) != len(rust_times):
            continue
        if any(abs(_close_seconds(a) - _close_seconds(b)) > CLOSE_TIME_WINDOW_SECONDS for a, b in zip(python_times, rust_times)):
            continue
        replaced = iter(rust_times)
        python_state["tickets"][key] = _CLOSE_COMPLETED_AT_RE.sub(lambda _found: f"completed_at: '{next(replaced)}+00:00'", python_text)


def _close_run(python: dict, rust: dict, applied: set[str]) -> str | None:
    """단계 하나의 두 판 결과 — 같거나 규칙으로 설명되면 끝 상태 처리 방식("맞댐", "Rust 그대로", "작업 트리 남김", "통합 트리 남김",
    "Rust 완료"), 아니면 None."""
    argv = python["argv"]
    p_rc, p_out, p_err = python["rc"], python["out"], python["err"]
    r_rc, r_out, r_err = rust["rc"], rust["out"], rust["err"]
    if _PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE and ("\r\n" in p_out or "\r\n" in p_err):
        p_out, p_err = p_out.replace("\r\n", "\n"), p_err.replace("\r\n", "\n")
        applied.add(RULE_LINE_ENDING)
    tail = _close_finished_tail(p_out)
    if tail != p_out and tail == r_out:
        applied.add(RULE_CLOSE_FINISHED_TAIL)
        p_out = tail
    if (p_rc, p_out, p_err) == (r_rc, r_out, r_err):
        return "맞댐"
    unexpected = _CLOSE_UNEXPECTED_RE.match(r_err)
    if r_rc == PARSE_ERROR_EXIT_CODE and r_out == "" and _CLOSE_CLAP_RE.match(r_err):
        if unexpected and unexpected.group(1) in _CLOSE_RETIRED_ARGUMENTS and unexpected.group(1) in argv:
            applied.add(RULE_CLOSE_RETIRED_ARGUMENT)
            return "Rust 그대로"
        cluster = argv[argv.index("--cluster") + 1] if "--cluster" in argv[:-1] else None
        if r_err.startswith(_CLOSE_CLUSTER_ID_FORM) and cluster is not None and not cluster.startswith("C-"):
            applied.add(RULE_CLOSE_CLUSTER_ID_FORM)
            return "Rust 그대로"
        if p_rc == PARSE_ERROR_EXIT_CODE and p_out == "" and _CLOSE_ARGPARSE_RE.match(p_err):
            applied.add(RULE_CLOSE_ARGUMENT_TEXT)
            return "맞댐"
    if ((p_rc, r_rc) == (0, 0) and "--help" in argv and p_err == r_err == "" and p_out.startswith("usage: ticket_finish.py")
            and r_out.startswith("ticket 완료 시 PM 기록") and all("묶음 검증 명령은 실제로 실행한다" in text for text in (p_out, r_out))):
        applied.add(RULE_CLOSE_HELP)
        return "맞댐"
    if (p_rc, r_rc) == (1, 1) and _CLOSE_SLOT_WITHOUT_GIT_RE.match(r_err) and p_out.startswith(r_out):
        applied.add(RULE_CLOSE_SLOT_WITHOUT_GIT)
        return "Rust 그대로"
    if (p_rc, r_rc) == (1, 0) and r_err == "" and r_out.startswith(p_out):
        rest = r_out[len(p_out):]
        if ({"--dry-run", "--dry"} & set(argv) and p_err.endswith(_CLOSE_RESUME.format(5, 7))
                and _CLOSE_DRY_RESIDUE_RE.match(p_err[:-len(_CLOSE_RESUME.format(5, 7))]) and " git rebase " in rest
                and rest.endswith(" 종결 계획만 출력했다.\n")):
            applied.add(RULE_CLOSE_DRY_RUN_PLAN)
            return "맞댐"
        if (p_err.endswith(_CLOSE_RESUME.format(4, 7)) and _CLOSE_PATHSPEC_RE.match(p_err[:-len(_CLOSE_RESUME.format(4, 7))])
                and rest.endswith(" 종결 완료.\n")):
            applied.add(RULE_CLOSE_COMMIT_STAGES)
            return "Rust 완료"
    if (p_rc, r_rc) == (1, 1) and p_out == r_out:
        rebase = _CLOSE_REBASE_RS_RE.match(r_err)
        if rebase and p_err.startswith(_CLOSE_REBASE_PY) and p_err[len(_CLOSE_REBASE_PY):] == r_err[rebase.end():]:
            applied.add(RULE_CLOSE_REBASE_LEFT)
            return "작업 트리 남김"
        merge = _CLOSE_MERGE_RS_RE.match(r_err)
        if merge and p_err.startswith(_CLOSE_MERGE_PY) and p_err[len(_CLOSE_MERGE_PY):] == r_err[merge.end():]:
            applied.add(RULE_CLOSE_MERGE_LEFT)
            return "통합 트리 남김"
    if (p_rc, r_rc) == (1, 1) and _CLOSE_BOARD_STEP in r_out and r_out.endswith(_CLOSE_BOARD_STEP + "  \n"):
        prefix = r_out[:-len("  \n")]
        traceback = _CLOSE_TRACEBACK_TAIL_RE.match(p_out[len(prefix):]) if p_out.startswith(prefix) else None
        exception = traceback.group(1).split(": ", 1) if traceback else None
        if (exception and r_err == f"[엔진 오류] {exception[0].rsplit('.', 1)[-1]}: {exception[1]}\n" and p_err.endswith(_CLOSE_RESUME.format(3, 7))
                and _CLOSE_RECORD_ABORT_RE.match(p_err[:-len(_CLOSE_RESUME.format(3, 7))])):
            applied.add(RULE_CLOSE_BOARD_COMPLETE_ENGINE)
            return "맞댐"
    return None


def _close_completed_end(state: dict) -> str | None:
    """D7 처럼 Rust 만 끝까지 간 사례의 끝 상태 확인 — 묶음 기록 closed, 네 저장소 깨끗, 진행 중 표지 없음, 작업 트리는 묶음 브랜치,
    멤버마다 log 머리 기록 하나, 코드에 묶음 머지 커밋. 어긋난 것의 이름(없으면 None)."""
    if "status: closed" not in state["tickets"].get("clusters/C-rc.md", ""):
        return "묶음 기록이 closed 가 아니다"
    for name in ("home", "board", "work", "integration"):
        if state.get(f"{name} status") != "" or state.get(f"{name} index") != "" or state.get(f"{name} markers") != []:
            return f"{name} 이 깨끗하지 않다"
    if state.get("work head") != "task/rc":
        return "작업 트리 HEAD"
    for ticket in ("T-0007", "T-0008"):
        if state["log"].count(f"| [[{ticket}]] — ") != 1:
            return f"{ticket} log 머리 기록 수"
    tickets = state["tickets"]
    for ticket in ("T-0007", "T-0008"):
        places = sorted(key.split("/", 1)[0] for key in tickets if key.split("/", 1)[-1].startswith(f"{ticket}-"))
        if places != ["done"]:
            return f"{ticket} 명세 자리 {places}"
    for name, expected in _CLOSE_COMPLETED_MESSAGES.items():
        if [commit["message"] for commit in state.get(f"{name} commits", [])] != expected:
            return f"{name} 새 커밋 메시지"
    return None


def _close_is_subsequence(part: list, whole: list) -> bool:
    """`part` 의 항목이 모두 같은 차례로 `whole` 안에 있는가(항목은 메시지·부모·바뀐 경로·트리가 모두 같아야 한다)."""
    remaining = iter(whole)
    return all(any(item == candidate for candidate in remaining) for item in part)


def explain_close(python: dict, rust: dict) -> tuple[str, list[str] | None, str | None]:
    """묶음 종결 사례 하나(`close_cases.run_side` 의 두 결과)의 판정 — (판정, 적용한 규칙, 다른 것)."""
    applied: set[str] = set()
    if len(python["runs"]) != len(rust["runs"]):
        return "설명 안 된 차이", None, "단계 수"
    modes = []
    for index, (python_run, rust_run) in enumerate(zip(python["runs"], rust["runs"])):
        mode = _close_run(python_run, rust_run, applied)
        if mode is None:
            return "설명 안 된 차이", None, f"단계 {index} 출력·종료 코드"
        modes.append(mode)
    python_end = json.loads(json.dumps(python["end"]))
    rust_end = json.loads(json.dumps(rust["end"]))
    _close_completed_times(python_end, rust_end)
    if "Rust 그대로" in modes:
        python_end, python_label = rust["start"], "Rust 시작 상태"
    else:
        python_label = "Python 끝 상태"
    if "Rust 완료" in modes:
        problem = _close_completed_end(rust_end)
        if problem is not None:
            return "설명 안 된 차이", None, f"D7 뒤 Rust 끝 상태: {problem}"
        python_end = rust_end
    if "작업 트리 남김" in modes:
        if python_end.get("work markers") != [] or rust_end.get("work markers") != ["rebase-merge"]:
            return "설명 안 된 차이", None, "D4 진행 중 표지"
        if not _close_is_subsequence(python_end.get("code commits", []), rust_end.get("code commits", [])):
            return "설명 안 된 차이", None, "D4 Python 코드 커밋이 Rust 목록 안에 같은 차례로 없다"
        for key in (*_CLOSE_WORK_KEYS, "code commits"):
            python_end.pop(key, None)
            rust_end.pop(key, None)
    if "통합 트리 남김" in modes:
        if python_end.get("integration markers") != [] or rust_end.get("integration markers") != ["MERGE_HEAD"]:
            return "설명 안 된 차이", None, "D5 진행 중 표지"
        for key in _CLOSE_INTEGRATION_KEYS:
            python_end.pop(key, None)
            rust_end.pop(key, None)
    if python_end != rust_end:
        differing = sorted(key for key in set(python_end) | set(rust_end) if python_end.get(key) != rust_end.get(key))
        return "설명 안 된 차이", None, f"끝 상태({python_label}) {differing}"
    if not applied:
        return "같음", None, None
    return "알려진 차이", [name for name in RULE_NAMES if name in applied], None


def _close_self_check_pairs() -> list:
    """묶음 종결 규칙의 자체 시험 쌍 — 설명할 쌍과 조건 하나가 어긋나 설명하면 안 되는 쌍."""
    state = {"tickets": {"clusters/C-rc.md": "status: closed\n"}, "work markers": [], "integration markers": []}

    def side(runs, end=state, start=state):
        return {"runs": runs, "end": end, "start": start}

    def run(argv, rc, out, err):
        return {"argv": argv, "rc": rc, "out": out, "err": err}

    finish = ["--cluster", "C-rc", "--task", "t1"]
    clap = "error: unexpected argument '--section' found\n\nUsage: pm finish\n\nFor more information, try '--help'.\n"
    resume5, resume4, resume3 = (_CLOSE_RESUME.format(n, 7) for n in (5, 4, 3))
    residue = "\n[중단] 작업 트리에 남은 변경이 있어 재배치하지 않는다 (1건 · {W}/w) — 앞 단계가 커밋하지 못한 경로를 확인하라.\n"
    tail_py = "[ticket_finish] T-1\n  ⚠ 남은 미스테이지 변경 1건 — x\n[완료] T-1 기록 완료. ⚠ 남은 미스테이지 변경 1건 · 스코프 밖 staged 0건 — 위 [3/4] 목록 확인.\n" \
              "[ticket_finish] T-2\n  ✓ 없음\n[완료] T-2 기록 완료. ⚠ 남은 미스테이지 변경 1건 · 스코프 밖 staged 0건 — 위 [3/4] 목록 확인.\n"
    tail_rs = tail_py.replace("[완료] T-2 기록 완료. ⚠ 남은 미스테이지 변경 1건 · 스코프 밖 staged 0건 — 위 [3/4] 목록 확인.", "[완료] T-2 기록 완료.")
    git_text = "자동 병합: src/b.py\n"
    rebase_rs = ("\n[중단] 재배치 충돌 — 그대로 두었다({W}/w). 그 트리에서 충돌을 해소해 `git rebase --continue` 로 끝내거나 `git rebase --abort` 로 "
                 "되돌린 뒤 다시 실행하라: ")
    left = dict(state, **{"work markers": ["rebase-merge"]})
    slot = {"message": "종결 대상 둘\n", "parents": ["a" * 40], "changes": "A\tsrc/b.py\n", "tree": "b" * 40}
    rebased = {"message": "T-0007 developer 산출\n", "parents": ["c" * 40], "changes": "A\tsrc/a.py\n", "tree": "d" * 40}
    tb = "  Traceback (most recent call last):\n  File \"x\", line 1\nFileExistsError: [Errno 17] File exists: 'd'\n"
    messages = {f"{name} commits": [{"message": message} for message in listed] for name, listed in _CLOSE_COMPLETED_MESSAGES.items()}
    done_tickets = {"clusters/C-rc.md": "status: closed\n", "done/T-0007-x.md": "a", "done/T-0008-x.md": "b"}
    closed = dict(state, tickets=done_tickets, log="| [[T-0007]] — a\n| [[T-0008]] — b\n", **{"work head": "task/rc"}, **messages,
                  **{f"{name} {kind}": "" for name in ("home", "board", "work", "integration") for kind in ("status", "index")},
                  **{f"{name} markers": [] for name in ("home", "board")})
    abort = ("\n[중단] board.py complete 실패 (rc=1). log/current.md 는 이미 편집됐다.\n\n[중단] T-1 완료 기록이 중단됐다 (rc=1) — 위 사유.\n")
    return [
        (explain_close(side([run(finish, 0, tail_py, "")]), side([run(finish, 0, tail_rs, "")]))[:2], ("알려진 차이", [RULE_CLOSE_FINISHED_TAIL])),
        (explain_close(side([run(finish, 0, tail_py, "")]), side([run(finish, 0, tail_py, "")]))[:2], ("같음", None)),
        (explain_close(side([run(finish, 0, tail_py, "")]), side([run(finish, 0, tail_rs.replace("T-2 기록 완료.", "T-2 기록 완료. x"), "")]))[0],
         "설명 안 된 차이"),
        (explain_close(side([run([*finish, "--section", "x"], 0, "o", "")]), side([run([*finish, "--section", "x"], 2, "", clap)]))[:2],
         ("알려진 차이", [RULE_CLOSE_RETIRED_ARGUMENT])),
        # 옛 인자가 아닌 모르는 인자는 D1 이 아니다.
        (explain_close(side([run([*finish, "--bogus"], 0, "o", "")]), side([run([*finish, "--bogus"], 2, "", clap.replace("--section", "--bogus"))]))[0],
         "설명 안 된 차이"),
        # D1 이어도 Rust 끝 상태가 시작과 다르면 설명하지 않는다.
        (explain_close(side([run([*finish, "--section", "x"], 0, "o", "")]),
                       side([run([*finish, "--section", "x"], 2, "", clap)], end=left))[0], "설명 안 된 차이"),
        (explain_close(side([run([*finish, "--dry-run"], 1, "a\n", residue + resume5)]),
                       side([run([*finish, "--dry-run"], 0, "a\n  [dry-run] cwd={W}/w git rebase t1\n\n[dry-run] C-rc 종결 계획만 출력했다.\n", "")]))[:2],
         ("알려진 차이", [RULE_CLOSE_DRY_RUN_PLAN])),
        (explain_close(side([run(finish, 1, "a\n", residue + resume5)]), side([run(finish, 0, "a\n  [dry-run] cwd={W}/w git rebase t1\n\n[dry-run] C-rc 종결 계획만 출력했다.\n", "")]))[0],
         "설명 안 된 차이"),
        (explain_close(side([run(finish, 1, "a\n", "\n[중단] T-1 커밋 실패 (rc=1): error: pathspec 'n.py' did not match any file(s) known to git\n" + resume4)]),
                       side([run(finish, 0, "a\n[완료] C-rc 종결 완료.\n", "")], end=closed))[:2], ("알려진 차이", [RULE_CLOSE_COMMIT_STAGES])),
        # D7 이어도 Rust 끝 상태가 끝난 꼴이 아니면(작업 트리에 남은 것) 설명하지 않는다.
        (explain_close(side([run(finish, 1, "a\n", "\n[중단] T-1 커밋 실패 (rc=1): error: pathspec 'n.py' did not match any file(s) known to git\n" + resume4)]),
                       side([run(finish, 0, "a\n[완료] C-rc 종결 완료.\n", "")], end=dict(closed, **{"work status": "?? n.py"})))[0],
         "설명 안 된 차이"),
        (explain_close(side([run(finish, 1, "a\n", "\n[중단] T-1 커밋 실패 (rc=1): 훅\n" + resume4)]), side([run(finish, 0, "a\nb\n", "")]))[0],
         "설명 안 된 차이"),
        (explain_close(side([run(finish, 1, "o", _CLOSE_REBASE_PY + git_text + resume5)]),
                       side([run(finish, 1, "o", rebase_rs + git_text + resume5)], end=left))[:2], ("알려진 차이", [RULE_CLOSE_REBASE_LEFT])),
        # D4 는 Python 코드 커밋이 Rust 목록 안에 같은 차례로 있을 때만 설명한다(슬롯 커밋 메시지가 다르면 차이).
        (explain_close(side([run(finish, 1, "o", _CLOSE_REBASE_PY + git_text + resume5)], end=dict(state, **{"code commits": [slot]})),
                       side([run(finish, 1, "o", rebase_rs + git_text + resume5)], end=dict(left, **{"code commits": [rebased, slot]})))[:2],
         ("알려진 차이", [RULE_CLOSE_REBASE_LEFT])),
        (explain_close(side([run(finish, 1, "o", _CLOSE_REBASE_PY + git_text + resume5)], end=dict(state, **{"code commits": [slot]})),
                       side([run(finish, 1, "o", rebase_rs + git_text + resume5)],
                            end=dict(left, **{"code commits": [rebased, dict(slot, message="다른 제목\n")]})))[0], "설명 안 된 차이"),
        # D7 의 Rust 끝 상태에서 멤버 명세가 done 이 아니면(claimed 로 남음) 설명하지 않는다.
        (explain_close(side([run(finish, 1, "a\n", "\n[중단] T-1 커밋 실패 (rc=1): error: pathspec 'n.py' did not match any file(s) known to git\n" + resume4)]),
                       side([run(finish, 0, "a\n[완료] C-rc 종결 완료.\n", "")],
                            end=dict(closed, tickets={"clusters/C-rc.md": "status: closed\n", "claimed/T-0007-x.md": "a", "done/T-0008-x.md": "b"})))[0],
         "설명 안 된 차이"),
        # git 글이 다르거나 Rust 에 진행 중 표지가 없으면 설명하지 않는다.
        (explain_close(side([run(finish, 1, "o", _CLOSE_REBASE_PY + git_text + resume5)]),
                       side([run(finish, 1, "o", rebase_rs + "다른 글\n" + resume5)], end=left))[0], "설명 안 된 차이"),
        (explain_close(side([run(finish, 1, "o", _CLOSE_REBASE_PY + git_text + resume5)]),
                       side([run(finish, 1, "o", rebase_rs + git_text + resume5)]))[0], "설명 안 된 차이"),
        (explain_close(side([run(finish, 1, "p\n" + _CLOSE_BOARD_STEP + tb, abort + resume3)]),
                       side([run(finish, 1, "p\n" + _CLOSE_BOARD_STEP + "  \n", "[엔진 오류] FileExistsError: [Errno 17] File exists: 'd'\n")]))[:2],
         ("알려진 차이", [RULE_CLOSE_BOARD_COMPLETE_ENGINE])),
        (explain_close(side([run(finish, 1, "p\n" + _CLOSE_BOARD_STEP + tb, abort + resume3)]),
                       side([run(finish, 1, "p\n" + _CLOSE_BOARD_STEP + "  \n", "[엔진 오류] OSError: 다른 글\n")]))[0], "설명 안 된 차이"),
        (explain_close(side([run(["--help"], 0, "usage: ticket_finish.py [-h]\n묶음 검증 명령은 실제로 실행한다\n", "")]),
                       side([run(["--help"], 0, "ticket 완료 시 PM 기록 자동화 헬퍼\n묶음 검증 명령은 실제로 실행한다\n", "")]))[:2],
         ("알려진 차이", [RULE_CLOSE_HELP])),
        (explain_close(side([run(finish, 1, "o", "x\n")]),
                       side([run(finish, 1, "o", "[엔진 오류] RuntimeError: 슬롯 'work/code_1' 의 폴더 {W}/w 에 `.git` 이 없다 — 정리.\n")]))[:2],
         ("알려진 차이", [RULE_CLOSE_SLOT_WITHOUT_GIT])),
        (explain_close(side([run(["--cluster", "rc", "--task", "t1"], 0, "o", "")]),
                       side([run(["--cluster", "rc", "--task", "t1"], 2, "", _CLOSE_CLUSTER_ID_FORM + "\nUsage: pm finish\n\nFor more information, try '--help'.\n")]))[:2],
         ("알려진 차이", [RULE_CLOSE_CLUSTER_ID_FORM])),
        (explain_close(side([run(["--cluster", "C-rc"], 2, "", "usage: ticket_finish.py [-h]\nticket_finish.py: error: x\n")]),
                       side([run(["--cluster", "C-rc"], 2, "", "error: x\n\nUsage: pm finish\n\nFor more information, try '--help'.\n")]))[:2],
         ("알려진 차이", [RULE_CLOSE_ARGUMENT_TEXT])),
        # 완료 시각은 창 안의 차만 맞춘다.
        (explain_close(side([], end={"tickets": {"a": "completed_at: '2026-12-15T00:00:01+00:00'\n"}}),
                       side([], end={"tickets": {"a": "completed_at: '2026-12-15T00:00:03+00:00'\n"}}))[:2], ("같음", None)),
        (explain_close(side([], end={"tickets": {"a": "completed_at: '2026-12-15T00:00:01+00:00'\n"}}),
                       side([], end={"tickets": {"a": "completed_at: '2026-12-15T00:10:03+00:00'\n"}}))[0], "설명 안 된 차이"),
    ]


def self_check() -> int:
    """규칙 자체 시험 — 설명해야 할 쌍과 설명하면 안 되는 쌍(조건 하나씩 어긋남). 확인한 쌍 수를 돌려주고 틀리면 예외."""
    tb = "Traceback (most recent call last):\n  File \"x.py\", line 1, in <module>\n    f()\n"
    rust_nm = "[엔진 오류] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — a/T-9.md (list)\n"
    yaml_tail = ("yaml.scanner.ScannerError: while scanning a quoted scalar\n  in \"<unicode string>\", line 2, column 8:\n"
                 "    title: \"x\n           ^\nfound unexpected end of stream\n")
    rust_yaml = "[엔진 오류] ScannerError: while scanning a quoted scalar, found unexpected end of stream\n"
    noid_py = (b"  [open   ] T-1\n", ("앞\n" + tb + "KeyError: 'id'\n").encode())
    noid_rs = (b"  [open   ] T-1\n  [blocked] T-9\n", "앞\n뒤\n".encode())
    idea_rs = "[엔진 오류] TypeError: idea 머리말 title 이 글이 아닙니다 — w/ideas/open/0001-x.md ({})\n"
    lint_py = "대상 저장소: h (PM 홈)\n⚠️  1 lint issue(s):\n  [thin] T-1: x\n".encode()
    unknown = "  [local-conf-unknown-key] .project_manager/local.conf: 엔진이 모르는 local.conf 키: {} (오타 또는 폐기 키 — x)\n"
    lint_rs_one = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [thin] T-1: x\n"
                   + unknown.format("`runtime.py`")).encode()
    zero_py = "대상 저장소: h (PM 홈)\n✓ no lint issues\n".encode()
    zero_rs = ("대상 저장소: h (PM 홈)\n⚠️  1 lint issue(s):\n" + unknown.format("`runtime.py`")).encode()
    zero_rs_blocking = ("대상 저장소: h (PM 홈)\n⚠️  1 lint issue(s) (0 blocking 차단):\n    "
                        + unknown.format("`runtime.py`").lstrip()).encode()
    lint_py_two = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [thin] T-1: x\n" + unknown.format("`zz`")).encode()
    lint_rs_two = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [thin] T-1: x\n"
                   + unknown.format("`runtime.py`, `zz`")).encode()
    noid_lint_rs = (b"  [open   ] T-1\n\xe2\x9a\xa0\xef\xb8\x8f  3 lint issue(s):\n", "앞\n뒤\n".encode())
    legacy_lint_py = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [local-conf] .project_manager/local.conf: · `session` → 제거(대체 키 없음)\n"
                      + unknown.format("`zz`")).encode()
    legacy_lint_rs = ("대상 저장소: h (PM 홈)\n⚠️  1 lint issue(s):\n" + unknown.format("`runtime.py`, `session`, `zz`")).encode()
    entry_seed = '{"R-1": "garbage"}'
    entry_py = (0, b"summary", "[additional-reviewer] config provenance: x\nmore\n".encode(), 1, '{"R-1": {"count": 1}}')
    entry_rs = (1, b"", "[additional-reviewer] config provenance: x\n[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: /h/rec.json R-1 — 리뷰 집계 티켓 항목 형식 오류(str)\n".encode(), 0, entry_seed)
    cases = [
        (explain(lint_py, b"", lint_rs_one, b"", 1), [RULE_UNPORTED_KEY]),
        (explain(lint_py_two, b"", lint_rs_two, b"", 1), [RULE_UNPORTED_KEY]),
        (explain(lint_py, b"", lint_rs_one.replace(b"runtime.py", b"runtime.px"), b"", 1), None),
        (explain(lint_py, b"", lint_rs_one.replace(b"2 lint", b"3 lint"), b"", 1), None),
        # 0건 갈래(R6-07): Rust finding 이 `runtime.py` 하나뿐이면 0건 줄로, 종료 코드 0·1 도 그 하나 때문일 때만.
        (explain(zero_py, b"", zero_rs_blocking, b"", 0), [RULE_UNPORTED_KEY]),
        (explain_exit(zero_py, b"", zero_rs, b"", 0, 1), [RULE_UNPORTED_KEY]),
        (explain_exit(zero_py, b"", zero_rs.replace(b"runtime.py", b"runtime.px"), b"", 0, 1), None),
        (explain_exit(zero_py, b"", zero_rs, b"", 1, 0), None),
        (explain_exit(zero_py, b"x\n", zero_rs, b"", 0, 1), None),
        (explain(zero_py, b"", lint_rs_one, b"", 0), None),
        # 미룬 검사 규칙이 없어졌다(R7-06): Python 의 `pre-push 훅: ` 줄은 차이로 남는다.
        (explain(b"o", "앞\npre-push 훅: x\n".encode(), b"o", "앞\n".encode(), 1), None),
        (explain(*noid_py, *noid_lint_rs, 1), [RULE_NO_ID]),
        (explain(noid_py[0], noid_py[1], noid_lint_rs[0].replace(b"lint issue", b"lint issues"), noid_lint_rs[1], 1), None),
        (explain(noid_py[0], (tb + "KeyError: 'x'\n").encode(), *noid_lint_rs, 1), None),
        (refresh_count_adjust(lint_rs_one), 1),
        (refresh_count_adjust(lint_rs_two), 0),
        (refresh_count_adjust(lint_py), 0),
        (refresh_count_adjust(lint_rs_one.replace(b"[local-conf-unknown-key]", b"[local-conf]")), 0),
        (explain(b"a\n", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"a\n",
                 idea_rs.format("int").encode(), 1), [RULE_IDEA_TITLE]),
        (explain(b"", (tb + "KeyError: slice(None, 60, None)\n").encode(), b"", idea_rs.format("dict").encode(), 1),
         [RULE_IDEA_TITLE]),
        (explain(b"", (tb + "TypeError: unsupported format string passed to list.__format__\n").encode(), b"",
                 idea_rs.format("list").encode(), 1), [RULE_IDEA_TITLE]),
        (explain(b"", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"", idea_rs.format("float").encode(), 1),
         None),
        (explain(b"", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"", idea_rs.format("int").encode(), 2),
         None),
        (explain(b"x", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"y", idea_rs.format("int").encode(), 1),
         None),
        (explain_exit(*noid_py, *noid_rs, 1, 0), [RULE_NO_ID]),
        (explain_exit(noid_py[0], ("경고: x (ScannerError: 파이썬 글)\n  · 안내\n" + tb + "KeyError: 'id'\n").encode(), noid_rs[0],
                      "경고: x (ScannerError: 러스트 글)\n  · 안내\n뒤\n".encode(), 1, 0), [RULE_YAML_ERROR_TEXT, RULE_NO_ID]),
        (explain_exit(*noid_py, *noid_rs, 1, 1), None),
        (explain_exit(*noid_py, *noid_rs, 2, 0), None),
        (explain_exit(b"  [open   ] T-2\n", noid_py[1], *noid_rs, 1, 0), None),
        (explain_exit(noid_py[0], ("다른\n" + tb + "KeyError: 'id'\n").encode(), *noid_rs, 1, 0), None),
        (explain_exit(noid_py[0], (tb + "KeyError: 'x'\n").encode(), *noid_rs, 1, 0), None),
        (explain(b"", ("경고\n" + tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"",
                 ("경고\n" + rust_nm).encode(), 1), [RULE_NON_MAPPING]),
        (explain(b"", (tb + "AttributeError: 'str' object has no attribute 'get'\n").encode(), b"", rust_nm.encode(), 1), None),
        (explain(b"", (tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"", rust_nm.encode(), 2),
         None),
        (explain(b"x", (tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"y", rust_nm.encode(),
                 1), None),
        (explain(b"", ("다른\n" + tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"",
                 rust_nm.encode(), 1), None),
        (explain(b"", (tb + "subprocess.TimeoutExpired: Command '[x]' timed out after 30 seconds\n").encode(), b"",
                 "[엔진 오류] TimeoutExpired: Command '[x]' timed out after 30 seconds\n".encode(), 1), [RULE_ENGINE_ERROR_LINE]),
        (explain(b"", (tb + "pm_engine.domain.delegate_errors.DelegateError: 글\n").encode(), b"",
                 "[엔진 오류] DelegateError: 글\n".encode(), 1), [RULE_ENGINE_ERROR_LINE]),
        (explain(b"", (tb + "TimeoutExpired: a\n").encode(), b"", "[엔진 오류] TimeoutExpired: b\n".encode(), 1), None),
        (explain(b"o", ("앞\n" + tb + yaml_tail).encode(), b"o", ("앞\n" + rust_yaml).encode(), 1), [RULE_YAML_ERROR_TEXT]),
        (explain(b"o", (tb + "ValueError: while scanning a quoted scalar\n  in x\n").encode(), b"o", rust_yaml.encode(), 1),
         None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", rust_yaml.encode(), 2), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", (rust_yaml + "더\n").encode(), 1), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", ("더\n" + rust_yaml).encode(), 1), None),
        (explain(b"o", (tb + yaml_tail + "\nDuring handling of the above exception, another exception occurred:\n\n" + tb
                        + "KeyError: 'x'\n").encode(), b"o", rust_yaml.encode(), 1), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", rust_yaml.replace("ScannerError", "ParserError").encode(), 1), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"p", rust_yaml.encode(), 1), None),
    ]
    hook_out = "✓ areas.md `protected` 갱신: code  a → b\n✓ 보호 브랜치 pre-push + pre-commit 훅 갱신: code.\n".encode()
    view = "보호 목록: code\n  값: main\n  훅 sidecar: p → ⚠ 다름\n    → 고침\n뒤\n".encode()
    rust_view = "보호 목록: code\n  값: main\n  훅: p → (미설치)\n    → 설치\n뒤\n".encode()
    stripped_view = "보호 목록: code\n  값: main\n뒤\n".encode()
    hooks_py = {"repo-hooks/code/pre-push": b"long", "repo-hooks/code/pre-commit": b"long", "repo-hooks/code/engine-root": b"/h\n",
                "home/pre-push": b"#!/bin/sh\n# pm pre-push gate rev 9\n"}
    hooks_rs = {"repo-hooks/code/pre-push": b"short", "repo-hooks/code/pre-commit": b"short",
                "home/pre-push": b"#!/bin/sh\n# pm pre-push gate (pm)\n"}
    model = {"repo-hooks/code/pre-push": "있음", "repo-hooks/code/pre-commit": "있음", "home/pre-push": "서명 있음"}
    closed_err = b"[\xec\xa4\x91\xeb\x8b\xa8] git worktree add failed for 'work/code_1' (rc=141): x\n"
    cases += [
        (strip_hook_model_output(["config", "repo", "protected", "code", "b"], hook_out, hook_out.splitlines(True)[0]),
         (hook_out.splitlines(True)[0], hook_out.splitlines(True)[0], True)),
        # Rust 가 보호 목록 쓰기에서 훅 줄을 내면 Rust 쪽은 고쳐 쓰지 않아 차이로 남는다.
        (strip_hook_model_output(["config", "repo", "protected", "code", "b"], hook_out, hook_out)[1] == hook_out, True),
        # `repo add` 의 훅 줄은 두 판이 같아야 하므로 고쳐 쓰지 않는다.
        (strip_hook_model_output(["config", "repo", "add", "code"], hook_out, b""), (hook_out, b"", False)),
        (strip_hook_model_output(["config", "repo", "protected", "code"], view, rust_view), (stripped_view, stripped_view, True)),
        (strip_hook_model_output(["config", "repo", "protected", "code"], "  훅: a\n    → b\n    → c\n".encode(), b""),
         ("    → c\n".encode(), b"", True)),
        (hook_model_state({"hooks": hooks_py}, {"hooks": hooks_rs}), ({"hooks": model}, {"hooks": model}, [RULE_HOOK_MODEL])),
        (hook_model_state({"hooks": hooks_rs}, {"hooks": hooks_rs})[2], []),
        (strip_hook_migration_notices((_HOOK_RECONCILED.format("code") + _HOME_HOOK_REWRITTEN + "뒤\n").encode(), frozenset({"code"}), True),
         ("뒤\n".encode(), [RULE_HOOK_MODEL])),
        # 같은 알림이 두 번 나오면 저장소마다·PM 홈 한 번씩만 지우고 남은 줄은 차이로 드러낸다(F-003).
        (strip_hook_migration_notices((_HOOK_RECONCILED.format("code") * 2 + _HOME_HOOK_REWRITTEN * 2).encode(), frozenset({"code"}), True),
         ((_HOOK_RECONCILED.format("code") + _HOME_HOOK_REWRITTEN).encode(), [RULE_HOOK_MODEL])),
        # 조건이 없으면(Rust 가 쓴 훅, 다른 저장소, 연결 원인) 지우지 않는다.
        (strip_hook_migration_notices(_HOME_HOOK_REWRITTEN.encode(), frozenset({"code"}), False), (_HOME_HOOK_REWRITTEN.encode(), [])),
        (strip_hook_migration_notices(_HOOK_RECONCILED.format("code").encode(), frozenset({"other"}), True)[1], []),
        (strip_hook_migration_notices(_HOOK_RECONCILED.format("code").replace("훅 파일", "bare core.hooksPath 등록").encode(),
                                      frozenset({"code"}), True)[1], []),
        # Rust 에 pre-commit 이 없거나 홈 훅 서명이 없으면 모형이 달라 차이로 남는다.
        (hook_model_state({"hooks": hooks_py}, {"hooks": {k: v for k, v in hooks_rs.items() if k != "repo-hooks/code/pre-commit"}})[1]
         ["hooks"] == model, False),
        (hook_model_state({"hooks": hooks_py}, {"hooks": {**hooks_rs, "home/pre-push": b"#!/bin/sh\n"}})[1]["hooks"] == model, False),
        (explain_review_ticket_entry_not_object("R-1", entry_seed, entry_py, entry_rs), True),
        (explain_review_ticket_entry_not_object("R-2", entry_seed, entry_py, entry_rs), False),
        (explain_review_ticket_entry_not_object("R-1", entry_seed, entry_py, (1, b"", entry_rs[2], 1, entry_seed)), False),
        (explain_review_ticket_entry_not_object("R-1", entry_seed, entry_py, (0, b"", entry_rs[2], 0, entry_seed)), False),
        (explain_review_ticket_entry_not_object("R-1", entry_seed, entry_py, (1, b"", entry_rs[2], 0, "{}")), False),
        (explain_review_ticket_entry_not_object("R-1", entry_seed, entry_py, (1, b"x", entry_rs[2], 0, entry_seed)), False),
        (explain_review_ticket_entry_not_object("R-1", entry_seed, entry_py, (1, b"", b"[\xec\x97\x94] X\n", 0, entry_seed)), False),
        (explain_closed_stdout_slot(1, closed_err, 0, True), True),
        (explain_closed_stdout_slot(1, closed_err, 1, True), False),
        (explain_closed_stdout_slot(1, closed_err, 0, False), False),
        (explain_closed_stdout_slot(1, closed_err.replace(b"141", b"128"), 0, True), False),
        (explain(b"", "usage: pm-config repo add [-h]\npm-config repo add: error: the following arguments are required: name\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: worktree_pool.py [-h]\nworktree_pool.py: error: x\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: pm_delegate.py [-h] --role\n                      {developer}\npm_delegate.py: error: x\n".encode(),
                 b"", b"error: x\n\nUsage: pm delegate\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: other.py [-h]\nother.py: error: x\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), None),
    ]
    status_py = _dumped({"schema": 2, "harnesses": ["codex"], "conf": {"ctx_budget": {}, "missing_required": ["runtime.py"],
                                                                          "unknown": []}, "board": None})
    status_rs = _dumped({"schema": 2, "harnesses": ["codex"], "conf": {"ctx_budget": {}, "missing_required": [], "unknown": ["runtime.py"]},
                         "board": None})
    status_same = _dumped({"schema": 2, "harnesses": ["codex"], "conf": {"ctx_budget": {}, "missing_required": [], "unknown": []},
                           "board": None})
    warning = "경고: 설치 기록 형식이 올바르지 않아 x\n뒤\n".encode()
    unregistered = "경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: zzz (x).\n".encode()
    keys_py = _dumped({"schema": 6, "keys": [{"key": "a"}, {"key": "runtime.py"}]})
    rev_keys_py = _dumped({"schema": 6, "keys": [
        {"key": "upstream.path", "group": "u", "description": "옛 설명", "unset": "옛 글", "readonly": False},
        {"key": "upstream.rev", "group": "u", "readonly": True},
        {"key": "h", "group": "u", "readonly": False, "members": [{"key": "h.x", "readonly": False}]}]})
    rev_keys_rs = _dumped({"schema": 6, "keys": [
        {"key": "upstream.path", "group": "u", "description": "새 설명", "unset": "새 글"},
        {"key": "h", "group": "u", "members": [{"key": "h.x"}]}]})
    rev_keys_same = _dumped({"schema": 6, "keys": [
        {"key": "upstream.path", "group": "u"}, {"key": "h", "group": "u", "members": [{"key": "h.x"}]}]})
    rev_text_py = ("[upstream]\n키                 필수\nupstream.path      -  옛\nupstream.rev       -  x\n"
                   "upstream.seen_rev  -  y\n\n[ctx]\n키     필수\nctx.a  -\n").encode()
    rev_text_rs = "[upstream]\n키             필수\nupstream.path  -  새\n\n[ctx]\n키     필수\nctx.a  -\n".encode()
    rev_text_same = "[upstream]\n\n[ctx]\n키     필수\nctx.a  -\n".encode()
    legacy_status_py = _dumped({"schema": 2, "conf": {"missing_required": [], "legacy": [{"key": "session", "replacement": None}],
                                                       "unknown": ["zz"]}})
    legacy_status_rs = _dumped({"schema": 2, "conf": {"missing_required": [], "unknown": ["session", "upstream.rev", "zz"]}})
    legacy_status_same = _dumped({"schema": 2, "conf": {"missing_required": [], "unknown": ["zz"]}})
    closed_py = '{\n  "leases": [],\n  "tasks": [\n    {\n      "name": "t",\n      "session": ""\n    }\n  ]\n}\n'
    closed_rs = ('{\n  "leases": [],\n  "tasks": [\n    {\n      "name": "t",\n      "session": "",\n      "closed_session": 2\n'
                 '    }\n  ]\n}\n')
    init_line = "  ⚠ 엔진이 모르는 local.conf 키: {} (오타 또는 폐기 키 — x)\n"
    cases += [
        (strip_later_stage_status(status_py, warning, status_rs),
         (status_same, "뒤\n".encode(), status_same, [RULE_UNPORTED_KEY, RULE_LATER_STAGE_STATUS])),
        # Rust 현황에 harnesses 가 없으면 고쳐 쓴 Python 과 같아지지 않는다(R6-03).
        (strip_later_stage_status(status_py, b"", _dumped({"schema": 2, "conf": {
            "ctx_budget": {}, "missing_required": [], "unknown": []}, "board": None}))[2] == status_same, False),
        # Rust 현황에 conf.ctx_budget 이 없으면 Python 과 같아지지 않는다(R7-05 가 옮겨 지우지 않는다).
        (strip_later_stage_status(status_py, b"", _dumped({"schema": 2, "harnesses": ["codex"], "conf": {
            "missing_required": [], "unknown": []}, "board": None}))[0] == status_same, True),
        # 두 판이 같은 글을 내는 미등록 하네스 경고는 지우지 않는다.
        (strip_later_stage_status(status_py, unregistered, status_rs),
         (status_same, unregistered, status_same, [RULE_UNPORTED_KEY])),
        (strip_later_stage_status(b"x\n", warning, b"x\n"), (b"x\n", warning, b"x\n", [])),
        # 현황 ctx_budget 의 error 사유만 명령 표기를 바꾼다(ok 칸·다른 꼴의 글은 그대로).
        (strip_later_stage_status(_dumped({"schema": 2, "conf": {"ctx_budget": {
            "claude": {"status": "error", "reason": "x `pm_config.py add-harness claude` 를"},
            "codex": {"status": "error", "reason": "y `pm_config.py apply` 를"},
            "opencode": {"status": "ok", "basis_text": "`pm_config.py apply`"}}}}), b"", b"")[::3],
         (_dumped({"schema": 2, "conf": {"ctx_budget": {
             "claude": {"status": "error", "reason": "x `pm config add-harness claude` 를"},
             "codex": {"status": "error", "reason": "y `pm config apply` 를"},
             "opencode": {"status": "ok", "basis_text": "`pm_config.py apply`"}}}}), [RULE_COMMAND_NOTATION])),
        (strip_later_stage_status(_dumped({"schema": 2, "conf": {"ctx_budget": {
            "claude": {"status": "error", "reason": "pm_config.py add-harness claude"}}}}), b"", b"")[3], []),
        (strip_unported_key_rows(keys_py, b"")[::2], (_dumped({"schema": 6, "keys": [{"key": "a"}]}), True)),
        (strip_unported_key_rows("a  1\nruntime.py  2\n".encode(), b"")[::2], ("a  1\n".encode(), True)),
        (strip_unported_key_rows("a  1\nruntime.pyx  2\n".encode(), b"")[::2], ("a  1\nruntime.pyx  2\n".encode(), False)),
        # R9-03: Python 의 rev 두 행·readonly 칸을 지우고 두 쪽 upstream.path 의 설명·안 정함 글을 뺀다.
        (strip_unported_key_rows(rev_keys_py, rev_keys_rs), (rev_keys_same, rev_keys_same, True)),
        (strip_unported_key_rows(rev_keys_py, rev_keys_rs.replace(b'"group": "u"', b'"group": "v"'))[1] == rev_keys_same, False),
        (strip_unported_key_rows(rev_text_py, rev_text_rs), (rev_text_same, rev_text_same, True)),
        (strip_unported_key_rows(rev_text_py, rev_text_rs.replace("ctx.a".encode(), "ctx.b".encode()))[1] == rev_text_same, False),
        # Python conf.legacy 칸을 지우고 Rust conf.unknown 의 구표기 키·rev 키를 뺀다. 그 밖의 모르는 키는 남는다.
        (strip_later_stage_status(legacy_status_py, b"", legacy_status_rs)[::2], (legacy_status_same, legacy_status_same)),
        (strip_later_stage_status(legacy_status_py, b"", legacy_status_rs.replace(b'"zz"', b'"zy"'))[2] == legacy_status_same, False),
        # Python lint 구표기 안내 줄과 Rust 모르는 키 줄의 구표기 키(머리 줄 총수를 함께 맞춘다).
        (explain(legacy_lint_py, b"", legacy_lint_rs, b"", 1), [RULE_UNPORTED_KEY]),
        (explain(legacy_lint_py, b"", legacy_lint_rs.replace("`session`, ".encode(), b""), b"", 1), [RULE_UNPORTED_KEY]),
        (explain(legacy_lint_py.replace("2 lint".encode(), "3 lint".encode()), b"", legacy_lint_rs, b"", 1), None),
        (explain(legacy_lint_py, b"", legacy_lint_rs.replace("`zz`".encode(), "`zy`".encode()), b"", 1), None),
        (legacy_guidance_count(legacy_lint_py), 1),
        (refresh_count_adjust(("⚠️  1 lint issue(s):\n" + unknown.format("`upstream.rev`, `delegate_enabled`")).encode()), 1),
        (refresh_count_adjust(("⚠️  1 lint issue(s):\n" + unknown.format("`upstream.rev`, `zz`")).encode()), 0),
        (explain("✓ a\n".encode(), b"", ("✓ a\n" + init_line.format("`runtime.py`, `upstream.rev`")).encode(), b"", 0), [RULE_UNPORTED_KEY]),
        # 닫은 차수 칸: Rust task 행의 closed_session 만 다를 때.
        (closed_session_state({"leases": closed_py}, {"leases": closed_rs}), ({"leases": closed_py}, [RULE_CLOSED_SESSION])),
        (closed_session_state({"leases": closed_py}, {"leases": closed_rs.replace('"t"', '"u"')})[1], []),
        (closed_session_state({"leases": closed_py}, {"leases": closed_py}), ({"leases": closed_py}, [])),
        (unported_state({"local_conf": "a=1\nruntime.py=python3\n"}, {"local_conf": "a=1\n"}),
         ({"local_conf": "a=1\n"}, [RULE_UNPORTED_KEY])),
        # Rust local.conf 에 runtime.py 줄이 있고 Python 에 없으면 그대로(차이로 남는다).
        (unported_state({"local_conf": "a=1\n", "home_hooks": []}, {"local_conf": "a=1\nruntime.py=x\n", "home_hooks": []}),
         ({"local_conf": "a=1\n", "home_hooks": []}, [])),
        (explain("✓ a\n".encode(), b"", ("✓ a\n" + init_line.format("`runtime.py`")).encode(), b"", 0), [RULE_UNPORTED_KEY]),
        (explain(("✓ a\n" + init_line.format("`zz`")).encode(), b"", ("✓ a\n" + init_line.format("`runtime.py`, `zz`")).encode(),
                 b"", 0), [RULE_UNPORTED_KEY]),
        (explain("✓ a\n".encode(), b"", ("✓ a\n" + init_line.format("`zz`")).encode(), b"", 0), None),
        (explain(b"", _KEYS_USAGE.encode(), b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "사용법: 다른 것\n".encode(), b"", b"error: x\n\nFor more information, try '--help'.\n", 2), None),
        (explain(b"", _KEYS_USAGE.encode(), b"", b"error: x\n\nFor more information, try '--help'.\n", 1), None),
    ]
    shipcore = [
        "files\tcodex\tfull\t.project_manager/tools/a.py\ttemplates/codex/.project_manager/tools/a.py\tx\t0",
        "files\tcodex\tfull\tpm-config.sh\ttemplates/codex/pm-config.sh\tx\t1",
        "files\tcodex\tfull\ta/pm-config.sh\ttemplates/codex/a/pm-config.sh\tx\t1",
        "entry\tcodex\tplain\t0\t.project_manager/tools/pm_engine\t.project_manager/tools/pm_engine\tfiles",
        "ship\tcodex\tplain\t0\t.project_manager/tools/pm_engine/x.py\t.project_manager/tools/pm_engine/x.py\ts",
        "ship\tcodex\tboard\t0\tz\tz\ts",
        "draw\tcodex\tk\tfull\t오류\tRenderLeakError\t렌더 산출물 (/r/templates/k.md) 위반",
        "draw\tcodex\tk\tfull\t오류\tRenderLeakError\t렌더 산출물 (C:\\\\r\\\\templates\\\\k.md) 위반",
        "draw\tcodex\tk\tfull\t오류\tRenderLeakError\t렌더 산출물 (/rx/templates/k.md) 위반",
    ]
    cases += [
        (shipcore_python_lines(shipcore, "/r"), ([
            "files\tcodex\tfull\ta/pm-config.sh\ttemplates/codex/a/pm-config.sh\tx\t1",
            "entry\tcodex\tplain\t0\t.project_manager/tools/pm_engine\t.project_manager/tools/pm_engine\tengine",
            "ship\tcodex\tboard\t0\tz\tz\ts",
            "draw\tcodex\tk\tfull\t오류\tRenderLeakError\t렌더 산출물 (templates/k.md) 위반",
            shipcore[7], shipcore[8],
        ], {RULE_ENGINE_COPY: 3, RULE_ENTRY_SCRIPTS: 1, RULE_RENDER_SOURCE: 1})),
        (shipcore_python_lines(shipcore[7:8], "C:\\r")[0],
         ["draw\tcodex\tk\tfull\t오류\tRenderLeakError\t렌더 산출물 (templates/k.md) 위반"]),
    ]
    head_py = "## PM 1차 부트스트랩 (2026-12-11 12:37 KST)\n현재 환경: linux · python=python3 · chain_policy=and-if (x)\n"
    head_rs = "## PM 1차 부트스트랩 (2026-12-11 12:38 KST)\n현재 환경: linux · chain_policy=and-if (x)\n"
    card_py = "python3 .project_manager/tools/board.py list --task t1  # x(있는 브랜치면 worktree_pool.py switch)\n"
    card_rs = "pm board list --task t1  # x(있는 브랜치면 pm worktree switch)\n"
    started_py = "[중단] task 't1' (task 시작: 2026-12-11T03:37:00+00:00)\n"
    started_rs = "[중단] task 't1' (task 시작: 2026-12-11T03:38:05+00:00)\n"
    json_py = json.dumps({"timestamp": "2026-12-11 12:37 KST", "environment": {"os": "linux", "python": "python3",
                          "python_argv": ["python3"], "python_source": "argv0", "chain_policy": "and-if"},
                          "task": {"started": "2026-12-11T03:37:00+00:00"}}, ensure_ascii=False, indent=2) + "\n"
    json_rs = json.dumps({"timestamp": "2026-12-11 12:38 KST", "environment": {"os": "linux", "chain_policy": "and-if"},
                          "task": {"started": "2026-12-11T03:38:05+00:00"}}, ensure_ascii=False, indent=2) + "\n"
    state = {"leases": '{"started": "2026-12-11T03:37:00+00:00"}', "pm_state": {"t9/pm_state.md": "2026-12-11\n"},
             "claims": [], "heads": {".": "a"}}
    shared_py = "해소: python3 .project_manager/tools/pm_config.py task branch t1 work/code_1 t1 --from main\n" \
                "- 저장소 code: 정하지 않음. 정하는 명령: `pm-config verify code none`\n"
    shared_rs = shared_py + "- 없음 — `pm config task todo add t1 <할 일 한 줄>`\n"
    shared_py += "- 없음 — `pm-config task todo add t1 <할 일 한 줄>`\n"
    cases += [
        (bootstrap_outputs(b"same", b"", b"same", b"", 0), []),
        (bootstrap_outputs((head_py + card_py).encode(), b"", (head_rs + card_rs).encode(), b"", 0),
         [RULE_COMMAND_NOTATION, RULE_KST_TIME]),
        # Rust 카드가 옛 도구 꼴로 돌아가면 차이다(Rust 글은 공용 옛 꼴 둘만 본다, F-005).
        (bootstrap_outputs(card_rs.encode(), b"", card_py.encode(), b"", 0), None),
        (bootstrap_outputs(shared_py.encode(), b"", shared_rs.encode(), b"", 1), [RULE_COMMAND_NOTATION]),
        (bootstrap_outputs(shared_py.encode(), b"", shared_rs.replace("pm-config verify", "pm_config.py verify").encode(), b"", 1),
         None),
        # 머리 시각이 시 단위로 다르면(TZ 를 따르는 결함) 차이다(F-002).
        (bootstrap_outputs(head_py.encode(), b"", head_rs.replace("12:38", "21:37").encode(), b"", 0), None),
        (bootstrap_outputs(json_py.encode(), b"", json_rs.replace("12:38", "21:37").encode(), b"", 0), None),
        # 사례 시작 사본에 있던 기록 시각이 Rust 쪽에서만 바뀌면 차이다.
        (bootstrap_outputs(b"", started_py.encode(), b"", started_rs.encode(), 1,
                           known_times=frozenset({"2026-12-11T03:37:00+00:00"})), None),
        (bootstrap_outputs(b"", started_py.replace("+00:00", ".123456+00:00").encode(), b"", started_rs.encode(), 1), None),
        (bootstrap_outputs(card_py.encode(), b"", card_rs.replace("list", "show").encode(), b"", 0), None),
        (bootstrap_outputs((head_py + "x\n").encode(), b"", (head_rs + "y\n").encode(), b"", 0), None),
        (bootstrap_outputs(b"", started_py.encode(), b"", started_rs.encode(), 1), [RULE_RECORD_TIME]),
        (bootstrap_outputs(b"", started_py.encode(), b"", started_rs.replace("'t1'", "'t2'").encode(), 1), None),
        (bootstrap_outputs(json_py.encode(), b"", json_rs.encode(), b"", 0), [RULE_COMMAND_NOTATION, RULE_KST_TIME, RULE_RECORD_TIME]),
        # Rust JSON 에 python 칸이 남으면 차이다.
        (bootstrap_outputs(json_py.encode(), b"", json_py.replace("12:37", "12:38").encode(), b"", 0), None),
        (bootstrap_outputs(b"", "usage: pm_bootstrap.py [-h] --task TASK\npm_bootstrap.py: error: x\n".encode(), b"",
                           b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (bootstrap_outputs("- lint: clean\n".encode(), b"", "- lint: 1 warnings\n".encode(), b"", 0, unported_key=True),
         [RULE_UNPORTED_KEY]),
        (bootstrap_outputs("- lint: clean\n".encode(), b"", "- lint: 1 warnings\n".encode(), b"", 0), None),
        (bootstrap_outputs("- lint: 2 warnings\n".encode(), b"", "- lint: 2 warnings\n".encode(), b"", 0, unported_key=True), []),
        (bootstrap_outputs(b"o", "[경고] x: 총계 2건 · blocking 1건\n대표 항목 2건:\n  ✗ [a] y\n    [b] z\n끝\n".encode(), b"o",
                           ("[경고] x: 총계 3건 · blocking 1건\n대표 항목 3건:\n  ✗ [a] y\n    [b] z\n"
                            "    [local-conf-unknown-key] c: 엔진이 모르는 local.conf 키: `runtime.py` (x)\n끝\n").encode(), 1,
                           unported_key=True), [RULE_UNPORTED_KEY]),
        (bootstrap_outputs(b"o", "[경고] x: 총계 2건 · blocking 1건\n끝\n".encode(), b"o",
                           "[경고] x: 총계 4건 · blocking 1건\n끝\n".encode(), 1, unported_key=True), None),
        (bootstrap_state(state, state), []),
        (bootstrap_state(state, {**state, "leases": state["leases"].replace("03:37:00", "03:38:05"),
                                 "pm_state": {"t9/pm_state.md": "2026-12-12\n"}}, python_date="2026-12-11", rust_date="2026-12-12"),
         [RULE_RECORD_TIME, RULE_LOCAL_DATE]),
        # 두 실행 날짜가 같은데 pm_state 날짜가 다르면(UTC 날짜 결함) 차이다.
        (bootstrap_state(state, {**state, "pm_state": {"t9/pm_state.md": "2026-12-12\n"}}, python_date="2026-12-11",
                         rust_date="2026-12-11"), None),
        # 사례 시작 사본에 있던 started 가 Rust 끝 상태에서만 바뀌면(재개 때 다시 쓰는 결함) 차이다.
        (bootstrap_state(state, {**state, "leases": state["leases"].replace("03:37:00", "03:38:05")},
                         known_times=frozenset({"2026-12-11T03:37:00+00:00"})), None),
        (bootstrap_state(state, {**state, "leases": state["leases"].replace("started", "begun")}), None),
        (bootstrap_state(state, {**state, "heads": {".": "b"}}), None),
        (bootstrap_state(state, {**state, "claims": ["t1.json"]}), None),
    ]
    cases += install_self_check_cases()
    cases += windows_self_check_cases()
    cases += adapter_self_check_cases()
    cases += update_self_check_cases()
    cases += dist_self_check_cases()
    cases += import_self_check_cases()
    cases += harness_ctx_self_check_cases()
    day_py = "[참고] 날짜: 2026-12-11, 세션 요약\n".encode()
    day_rs = "[참고] 날짜: 2026-12-12, 세션 요약\n".encode()
    crossed = ("2026-12-11", "2026-12-12")
    same_day = ("2026-12-11", "2026-12-11")
    state = {"log": "## [2026-12-11] handoff\n", "dashboard": None, "pm_state": {"t1": "  - **1차** (2026-12-11 · x)\n"},
             "leases": '{"recorded_at": "2026-12-11T23:59:59+09:00"}', "locks": []}
    rust_state = {"log": "## [2026-12-12] handoff\n", "dashboard": None, "pm_state": {"t1": "  - **1차** (2026-12-12 · x)\n"},
                  "leases": '{"recorded_at": "2026-12-12T00:00:01+09:00"}', "locks": []}
    late = dict(state, leases='{"recorded_at": "2026-12-12T00:00:00+09:00"}')
    cases += [
        (handoff_python_outputs("전체 조회: `pm_delegate.py raw --unfinished`\n".encode(), "`pm-config.py task reopen t2` x\n".encode(), b"",
                                same_day),
         ("전체 조회: `pm delegate raw --unfinished`\n".encode(), "`pm config task reopen t2` x\n".encode(), [RULE_COMMAND_NOTATION])),
        # 백틱 없이 쓴 옛 이름은 바꾸지 않는다.
        (handoff_python_outputs("board.py live-test record\n".encode(), b"", b"", same_day),
         ("board.py live-test record\n".encode(), b"", [])),
        # 잰 날짜가 자정을 넘었고 출력 날짜가 저마다 잰 날짜와 같으면 설명한다.
        (handoff_python_outputs(day_py, b"", day_rs, crossed), (day_rs, b"", [RULE_LOCAL_DATE])),
        # 잰 날짜가 같으면 출력 날짜가 하루 달라도 설명하지 않는다(Rust 가 UTC 날짜를 쓴 꼴).
        (handoff_python_outputs(day_py, b"", day_rs, same_day), (day_py, b"", [])),
        # 잰 날짜가 넘었어도 Rust 출력 날짜가 잰 날짜와 다르면 설명하지 않는다.
        (handoff_python_outputs(day_py, b"", day_rs.replace(b"12-12", b"12-13"), crossed), (day_py, b"", [])),
        (handoff_python_state(late, rust_state, day_py, day_rs, crossed),
         (dict(rust_state), [RULE_RECORD_TIME, RULE_LOCAL_DATE])),
        # 날짜 줄이 한쪽에 없으면 날짜를 바꾸지 않는다(기록 시각만).
        (handoff_python_state(late, rust_state, b"", day_rs, crossed)[0]["log"], state["log"]),
        # 기록 시각 수가 다르면 바꾸지 않는다.
        (handoff_python_state(dict(state, leases='{"recorded_at": "a", "recorded_at": "b"}'), rust_state, b"", b"", same_day),
         (dict(state, leases='{"recorded_at": "a", "recorded_at": "b"}'), [])),
        # 오프셋만 다른 기록 시각은 바꾸지 않는다.
        (handoff_python_state(dict(state, leases='{"recorded_at": "2026-12-12T00:00:01+00:00"}'), rust_state, b"", b"",
                              same_day)[1], []),
        # 차가 60초를 넘으면 바꾸지 않는다.
        (handoff_python_state(dict(state, leases='{"recorded_at": "2026-12-11T23:58:40+09:00"}'), rust_state, b"", b"",
                              same_day)[1], []),
        (explain(b"", "usage: pm_handoff.py [-h]\npm_handoff.py: error: x\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
    ]
    # Windows ctypes 오류 글의 마침표: `[WinError N] 글.: '` 의 마침표만. 다른 글이 다르거나 그 꼴이 아니면 설명하지 않는다.
    dot_py = "오류: 읽기 실패: x (PermissionError: [WinError 5] 액세스가 거부되었습니다.: 'D:\\\\h\\\\local.conf')\n".encode()
    dot_rs = "오류: 읽기 실패: x (PermissionError: [WinError 5] 액세스가 거부되었습니다: 'D:\\\\h\\\\local.conf')\n".encode()
    cases.extend([
        (explain(b"", dot_py, b"", dot_rs, 1), [RULE_CTYPES_ERROR_DOT]),
        (explain(b"", dot_py, b"", dot_rs.replace(b"x (", b"y ("), 1), None),
        (explain(b"", dot_py, b"", dot_py, 1), None),
        (explain(b"", "a.: 'x'\n".encode(), b"", "a: 'x'\n".encode(), 1), None),
    ])
    # Windows 파일 열기 오류 글: 같은 차례의 짝 번호만. Windows 밖, 번호가 짝이 아님, 자리 수가 다름, 글이 CRT 글이 아니면 바꾸지 않는다.
    open_py = "실패(PermissionError: [Errno 13] Permission denied: 'D:\\h\\a'); 끝 (OSError: [WinError 5] 가: 'b')\n"
    open_rs = "실패(PermissionError: [WinError 5] 액세스가 거부되었습니다: 'D:\\h\\a'); 끝 (OSError: [WinError 5] 가: 'b')\n"
    cases.extend([
        (_fold_open_errno(open_py, open_rs, True), open_rs),
        (_fold_open_errno(open_py, open_rs, False), None),
        (_fold_open_errno(open_py, open_rs.replace("[WinError 5] 액", "[WinError 32] 액"), True), None),
        (_fold_open_errno(open_py, open_rs.replace(" (OSError: [WinError 5] 가: 'b')", ""), True), None),
        (_fold_open_errno(open_py.replace("Permission denied", "permission denied"), open_rs, True), None),
        (_fold_open_errno(open_rs, open_rs, True), None),
        (_fold_open_errno("x [Errno 2] No such file or directory: 'a'", "x [WinError 3] 지정된 경로를 찾을 수 없습니다: 'a'", True),
         "x [WinError 3] 지정된 경로를 찾을 수 없습니다: 'a'"),
    ])
    # log·adr·domain 묶음(R5-02): 명령 표기는 정한 글만, 현지 날짜는 두 실행의 날짜가 다를 때만.
    slice_py = b"> `pm_log.py archive --keep-last 1` x"
    slice_rs = b"> `pm log archive --keep-last 1` x"
    archive_key = _LOGADR_ARCHIVE_PREFIX + "0001-a_to_b.md"
    same_day, crossed = ("2026-12-11", "2026-12-11"), ("2026-12-11", "2026-12-12")
    cases.extend([
        (logadr_python_outputs(b"", "  프롬프트 재생성: python3 .project_manager/tools/contradiction_lint.py --new-adr ADR-0002 x\n".encode(), same_day),
         (b"", "  프롬프트 재생성: pm adr contradiction-lint --new-adr ADR-0002 x\n".encode(), [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b"python3 .project_manager/tools/contradiction_lint.py\n", b"", same_day),
         (b"python3 .project_manager/tools/contradiction_lint.py\n", b"", [])),
        (logadr_python_outputs(b"created: 2026-12-11\n", b"", crossed), (b"created: 2026-12-12\n", b"", [RULE_LOCAL_DATE])),
        (logadr_python_outputs(b"created: 2026-12-11\n", b"", same_day), (b"created: 2026-12-11\n", b"", [])),
        (logadr_python_tree({archive_key: slice_py}, {archive_key: slice_rs}, same_day), ({archive_key: slice_rs}, [RULE_COMMAND_NOTATION])),
        (logadr_python_tree({"A/" + archive_key: slice_py}, {"A/" + archive_key: slice_rs}, same_day),
         ({"A/" + archive_key: slice_rs}, [RULE_COMMAND_NOTATION])),
        (logadr_python_tree({"x.md": slice_py}, {"x.md": slice_rs}, same_day), ({"x.md": slice_py}, [])),
        (logadr_python_tree({"A/log/archive/x.md": slice_py}, {"A/log/archive/x.md": slice_rs}, same_day), ({"A/log/archive/x.md": slice_py}, [])),
        (logadr_python_tree({"a": b"## [2026-12-11] x"}, {"a": b"## [2026-12-12] x"}, crossed), ({"a": b"## [2026-12-12] x"}, [RULE_LOCAL_DATE])),
        (logadr_python_tree({"a": b"## [2026-12-11] x"}, {"a": b"## [2026-12-12] x"}, same_day), ({"a": b"## [2026-12-11] x"}, [])),
        (explain(b"", "usage: pm_log.py [-h]\npm_log.py: error: x\n".encode(), b"", b"error: x\n\nFor more information, try '--help'.\n", 2),
         [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: domain [-h]\ndomain: error: x\n".encode(), b"", b"error: x\n\nFor more information, try '--help'.\n", 2),
         [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: pm_adr.py new [-h]\npm_adr.py new: error: x\n".encode(), b"", b"error: x\n\nFor more information, try '--help'.\n", 1),
         None),
    ])
    # R7-04(T-1146): ctx 안내·snapshot·한도 기록 안내의 명령 표기와 `pm_principles.py` 인자 오류. 백틱 없는 옛 이름은 바꾸지 않는다.
    guidance_py = "`python3 .project_manager/tools/pm_log.py checkpoint --task <task> --trigger compaction`(Windows는 `py -3`)으로 기록한다."
    guidance_rs = "`pm log checkpoint --task <task> --trigger compaction`으로 기록한다."
    cases.extend([
        (logadr_python_outputs(guidance_py.encode(), b"", same_day), (guidance_rs.encode(), b"", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs("Windows는 py -3 로\n".encode(), b"", same_day), ("Windows는 py -3 로\n".encode(), b"", [])),
        (logadr_python_outputs(b"`python3 .project_manager/tools/pm_log.py tail`, x", b"", same_day), (b"`pm log tail`, x", b"", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b"python3 .project_manager/tools/pm_log.py tail", b"", same_day),
         (b"python3 .project_manager/tools/pm_log.py tail", b"", [])),
        (logadr_python_outputs(b" -> `python3 .project_manager/tools/pm_delegate.py ticket copies --uncollected`", b"", same_day),
         (b" -> `pm delegate ticket copies --uncollected`", b"", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b" -> `python3 .project_manager/tools/pm_delegate.py raw --unfinished`", b"", same_day),
         (b" -> `pm delegate raw --unfinished`", b"", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b"`python3 .project_manager/tools/pm_delegate.py raw --all`", b"", same_day),
         (b"`python3 .project_manager/tools/pm_delegate.py raw --all`", b"", [])),
        (logadr_python_outputs(b"`pm-config task todo list main`", b"", same_day), (b"`pm config task todo list main`", b"", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b"pm-config task todo list main", b"", same_day), (b"pm-config task todo list main", b"", [])),
        (logadr_python_outputs(b"`python3 .project_manager/tools/pm_bootstrap.py --task main`", b"", same_day),
         (b"`pm bootstrap --task main`", b"", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b"", b"`pm_config.py apply` x", same_day), (b"", b"`pm config apply` x", [RULE_COMMAND_NOTATION])),
        (logadr_python_outputs(b"", b"pm_config.py apply x", same_day), (b"", b"pm_config.py apply x", [])),
        (explain(b"", "usage: pm_principles.py judge-recall [-h]\npm_principles.py judge-recall: error: argument --on: x\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: pm_principles.py [-h]\npm_principles.py: error: x\n".encode(), b"", b"error: x\n", 2), None),
    ])
    cases += _close_self_check_pairs()
    # R7-07(T-1153): 판정 실패 사유 — 괄호 안만 다르면 설명하고, 가드·주체·종료 코드·괄호 밖 글이 다르면 설명하지 않는다.
    claude = "[git-check/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다({}). 같은 호출을 한 번 다시 실행하라.\n"
    block = "[hook-dispatch/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다({} 판정 불가: {}). 같은 호출을 한 번 다시 실행하라."
    codex = lambda subject, detail: (json.dumps({"decision": "block", "reason": block.format(subject, detail), "suppressOutput": False})
                                     + "\n").encode()
    warn = lambda subject, detail: (json.dumps({"systemMessage": f"[hook-dispatch/warn] adapter-fallback: {subject} 판정 불가({detail}) — "
                                                "가드 없이 통과(fail-open)", "suppressOutput": False}) + "\n").encode()
    py_reason, rs_reason = "RuntimeError: 판정 프로세스 rc=1: x(y)", "TypeError: z"
    implicit = "c/compact-checkpoint.X.implicit-20261215T071302939820Z-{}"
    hex_a, hex_b = "a" * 32, "b" * 32
    observed = '{{"recorded_at":"2026-12-15T07:13:0{}+00:00","x":1}}\n'
    cases.extend([
        (hook_python_tree({implicit.format(hex_a): "c"}, {implicit.format(hex_b): "c"}), ({implicit.format(hex_b): "c"}, [RULE_RECORD_TIME])),
        (hook_python_tree({implicit.format(hex_a): "c"}, {implicit.format(hex_b): "d"}), ({implicit.format(hex_a): "c"}, [])),
        (hook_python_tree({implicit.format(hex_a): "c"}, {implicit.format(hex_b).replace("X.", "Y."): "c"}), ({implicit.format(hex_a): "c"}, [])),
        (hook_python_tree({"o": observed.format(0)}, {"o": observed.format(4)}), ({"o": observed.format(4)}, [RULE_RECORD_TIME])),
        (hook_python_tree({"o": observed.format(0)}, {"o": observed.format(4).replace("1}", "2}")}), ({"o": observed.format(0)}, [])),
        (hook_python_tree({"o": observed.format(0)}, {"o": observed.format(0).replace("2026-12-15T07:13:00", "2026-12-15T09:13:00")}),
         ({"o": observed.format(0)}, [])),
    ])
    noted_py = json.dumps({"systemMessage": "`pm_config.py apply` 를 \u2014"}).encode() + b"\n"
    noted_rs = json.dumps({"systemMessage": "`pm config apply` 를 \u2014"}).encode() + b"\n"
    cases.extend([
        (hook_python_notation(noted_py, b""), (noted_rs, b"", [RULE_COMMAND_NOTATION])),
        (hook_python_notation(json.dumps({"a": "`pm_config.py apply`"}, ensure_ascii=False).encode(), b""),
         (json.dumps({"a": "`pm config apply`"}, ensure_ascii=False).encode(), b"", [RULE_COMMAND_NOTATION])),
        (hook_python_notation(b'{"a": "pm_config.py apply"}', b""), (b'{"a": "pm_config.py apply"}', b"", [])),
        (hook_python_notation(b"", "`pm_config.py apply` x\n".encode()), (b"", "`pm config apply` x\n".encode(), [RULE_COMMAND_NOTATION])),
        (hook_python_notation("\x1b[31m`pm_config.py apply`".encode(), b""), ("\x1b[31m`pm config apply`".encode(), b"", [RULE_COMMAND_NOTATION])),
    ])
    cases.extend([
        (explain_no_verdict(b"", claude.format(py_reason).encode(), b"", claude.format(rs_reason).encode(), 2, 2), [RULE_NO_VERDICT_REASON]),
        (explain_no_verdict(b"", claude.format(py_reason).encode(), b"", claude.format(rs_reason).encode(), 2, 1), None),
        (explain_no_verdict(b"", claude.format(py_reason).encode(), b"",
                            claude.format(rs_reason).replace("git-check", "delegate-channel").encode(), 2, 2), None),
        (explain_no_verdict(b"", claude.format(py_reason).encode(), b"", (claude.format(rs_reason) + "x\n").encode(), 2, 2), None),
        (explain_no_verdict(b"", claude.format(py_reason).encode(), b"", claude.format(py_reason).encode(), 2, 2), [RULE_NO_VERDICT_REASON]),
        (explain_no_verdict(codex("git-check", "ValueError: 기능 rc=1 · x"), b"", codex("git-check", "LeaseReadError: y"), b"", 0, 0),
         [RULE_NO_VERDICT_REASON]),
        (explain_no_verdict(codex("git-check", "a"), b"", codex("delegate-channel", "b"), b"", 0, 0), None),
        (explain_no_verdict(codex("git-check", "a"), b"", codex("git-check", "b").rstrip(b"\n"), b"", 0, 0), None),
        (explain_no_verdict(warn("compaction-snapshot", "ValueError: 기능 rc=1 · x"), b"", warn("compaction-snapshot", "거절: x"), b"", 0, 0),
         [RULE_NO_VERDICT_REASON]),
        (explain_no_verdict(warn("compaction-snapshot", "a"), b"", warn("compaction-snapshot", "b"), b"x", 0, 0), None),
        (explain_no_verdict(b'{"systemMessage": "a"}\n', b"", b'{"systemMessage": "b"}\n', b"", 0, 0), None),
    ])
    for index, (got, want) in enumerate(cases):
        if got != want:
            raise AssertionError(f"규칙 자체 시험 {index}: {got} != {want}")
    return len(cases)



# ── 6단계 `pm update`(R6-06, `update.py`) ──
_REVISION_LINE = "✓ local.conf upstream.rev baseline 갱신 "
_REVISION_KEYS = ("upstream.rev=", "upstream.seen_rev=")
_PROTECTED_HOOK_LINE = "→ 보호 훅 대상 아님("
_HOOK_ENTRY_HEAD = "⚠️  어댑터 훅 진입점 누락("
_HOOK_ENTRY_FOLLOW = "    → "
_USER_EDIT_HEAD = "→ 사용자가 고친 엔진 소유 파일 "
_USER_EDIT_ITEM = "    - "
_UPDATE_PLAN_PREFIX = "  [update] "
_BACKUP_LINE_RE = re.compile(r"  백업: (\S+) → (\.pm_import_backups/\S+)\n")
_BACKUP_IGNORE = ".pm_import_backups/.gitignore"
_UPDATE_LOCKS = (".project_manager/.local/update.lock", ".project_manager/.local/retired-paths.lock",
                 ".project_manager/.local/install-receipt.lock")
_UPDATE_TEMP_DIR = ".project_manager/.local/tmp/"
_UPDATE_RECEIPT = ".project_manager/install.json"
# 갱신 끝 트리의 `install.json` 에서 지우고 맞대는 칸(R6-03 수정 전 '출하 파일 기록' 의 칸 그대로. R6-06 수정 라운드에서 다시 본다).
_UPDATE_RECEIPT_RECORD_KEYS = ("schema", "shipped", "instance_owned_templates")
_UPDATE_BASELINE = ".project_manager/adapter_baseline.json"
_UPDATE_CONF = ".project_manager/local.conf"
_UPDATE_ENGINE_COPY = ".project_manager/tools/"
# 다리 클론 단계(R9-02): v1 전용 local.conf 키, Rust 표준 출력의 클론 줄(지운 키가 모두 v1 전용이고 옮김이 없는 꼴)과 그 백업 자리.
_BRIDGE_V1_KEYS = ("runtime.py", "upstream.path", "upstream.rev", "upstream.seen_rev")
_BRIDGE_CONF_LINE_RE = re.compile(r"  \[클론\] local\.conf 지움 ([^\n(]+) \(백업: \.pm_import_backups/\d{4}-\d{2}-\d{2}/\.project_manager/local\.conf(?:\.\d+)?\)\n")
_BRIDGE_HOOK_LINE = "  [클론] PM 홈 pre-push 훅 다시 씀\n"
_BRIDGE_CONF_BACKUP_RE = re.compile(r"\.pm_import_backups/\d{4}-\d{2}-\d{2}/\.project_manager/local\.conf(?:\.\d+)?")


def _strip_bridge_clone_lines(text: str) -> tuple[str, bool]:
    """Rust 표준 출력의 클론 단계 local.conf 줄(지운 키가 모두 v1 전용, 옮김 없음)을 지우고, 그 줄이 있었을 때만 같은 출력의 PM 홈 훅
    다시 씀 줄도 지운다(v1 설치가 둔 홈 훅을 같은 클론 단계가 바꾼다)."""
    kept, found = [], False
    for line in text.splitlines(keepends=True):
        match = _BRIDGE_CONF_LINE_RE.fullmatch(line)
        if match and all(key in _BRIDGE_V1_KEYS for key in match.group(1).split(", ")):
            found = True
            continue
        kept.append(line)
    if found:
        kept = [line for line in kept if line != _BRIDGE_HOOK_LINE]
    return "".join(kept), found


def _v1_key_line(line: str) -> bool:
    return any(line.startswith(f"{key}=") for key in _BRIDGE_V1_KEYS)


def _strip_user_edit_notice(text: str) -> tuple[str, set[str]]:
    """Rust 의 N1 묶음과 그 경로의 백업 줄을 지운다 — N1 경로마다 같은 출력에 `  [update] <경로>` 계획 줄이 있을 때만(두 판의
    계획 줄은 따로 맞댄다). 지운 백업 줄의 (경로, 백업 자리) 는 끝 트리 규칙이 바이트로 확인한다."""
    lines = text.splitlines(keepends=True)
    planned = {line[len(_UPDATE_PLAN_PREFIX):].rstrip("\n").replace("\\", "/") for line in lines if line.startswith(_UPDATE_PLAN_PREFIX)}
    kept, edited, index = [], set(), 0
    while index < len(lines):
        line = lines[index]
        if line.startswith(_USER_EDIT_HEAD):
            items = []
            index += 1
            while index < len(lines) and lines[index].startswith(_USER_EDIT_ITEM):
                items.append(lines[index][len(_USER_EDIT_ITEM):].rstrip("\n"))
                index += 1
            if items and set(items) <= planned:
                edited.update(items)
                continue
            kept.append(line)
            kept.extend(f"{_USER_EDIT_ITEM}{item}\n" for item in items)
            continue
        kept.append(line)
        index += 1
    result = [line for line in kept if not ((match := _BACKUP_LINE_RE.fullmatch(line)) and match.group(1) in edited)]
    return "".join(result), edited


def _strip_hook_entry_blocks(text: str, harnesses: set | None) -> tuple[str, set]:
    """`⚠️  어댑터 훅 진입점 누락(<하네스>) — …` 줄과 뒤따르는 `    → ` 줄 덩이를 지운다. `harnesses` 가 있으면 그 하네스의 덩이만.
    (남은 글, 지운 덩이의 하네스)."""
    kept, removed, skipping = [], set(), False
    for line in text.splitlines(keepends=True):
        if line.startswith(_HOOK_ENTRY_HEAD):
            harness = line[len(_HOOK_ENTRY_HEAD):].split(")", 1)[0]
            skipping = harnesses is None or harness in harnesses
            if skipping:
                removed.add(harness)
                continue
        elif skipping and line.startswith(_HOOK_ENTRY_FOLLOW):
            continue
        else:
            skipping = False
        kept.append(line)
    return "".join(kept), removed


def update_outputs(returncode: int, python: tuple[bytes, bytes], rust: tuple[bytes, bytes]
                   ) -> tuple[bytes, bytes, bytes, bytes, list[str]]:
    """갱신 묶음의 출력 규칙 — (Python 표준 출력, Python 표준 오류, Rust 표준 출력, Rust 표준 오류, 적용한 규칙).

    '판 기록': Python 의 `✓ local.conf upstream.rev baseline 갱신 …` 줄을 지운다. '미룬 훅 세트 검사'(7단계): Python 의 `→ 보호 훅 대상
    아님(…)` 줄을 지운다. '두 판 훅 판정 다름'(R7-09 D1·D2·D8): Python 표준 오류의 `⚠️  어댑터 훅 진입점
    누락(<하네스>)` 줄과 뒤따르는 `    → ` 줄을 지우고, Rust 표준 오류에서는 Python 이 덩이를 낸 하네스의 덩이만 지운다(Python 이 내지 않은
    하네스의 Rust 덩이는 차이로 남는다).
    '사용자 수정 백업': Rust 의 N1 묶음과 그 경로의 백업 줄을 지운다(`_strip_user_edit_notice`). '인자 해석 오류 문구': rc 2 의
    argparse 꼴(`pm_update.py`·`pm-config update`)과 clap 꼴을 같은 자리 표시로. '다리 클론 단계': Rust 의 클론 단계 local.conf 줄
    (`_strip_bridge_clone_lines`)."""
    applied: set[str] = set()
    python = _python_line_endings(python, applied)
    python_text, rust_text = _text(python[0]), _text(rust[0])
    python_lines = []
    for line in python_text.splitlines(keepends=True):
        if line.startswith(_REVISION_LINE):
            applied.add(RULE_REVISION_RECORD)
        elif line.startswith(_PROTECTED_HOOK_LINE):
            applied.add(RULE_DEFERRED_HOOK_CHECK)
        else:
            python_lines.append(line)
    python_text = "".join(python_lines)
    stripped, edited = _strip_user_edit_notice(rust_text)
    if edited:
        applied.add(RULE_USER_EDIT_BACKUP)
        rust_text = stripped
    rust_text, cloned = _strip_bridge_clone_lines(rust_text)
    if cloned:
        applied.add(RULE_BRIDGE_CLONE)
    python_error, rust_error = _text(python[1]), _text(rust[1])
    python_error, python_harnesses = _strip_hook_entry_blocks(python_error, None)
    if python_harnesses:
        applied.add(RULE_HOOK_JUDGMENT_DIFFERS)
        rust_error, _ = _strip_hook_entry_blocks(rust_error, python_harnesses)
    if returncode == PARSE_ERROR_EXIT_CODE and _ARGPARSE_ERROR_RE.match(python_error) and _CLAP_ERROR_RE.fullmatch(rust_error):
        applied.add(RULE_PARSE_ERROR_TEXT)
        python_error = rust_error = _PARSE_ERROR_PLACEHOLDER
    return (python_text.encode("utf-8"), python_error.encode("utf-8"), rust_text.encode("utf-8"), rust_error.encode("utf-8"),
            [name for name in RULE_NAMES if name in applied])


def update_tree(python_tree: dict, rust_tree: dict, rust_before: dict, python_stdout: bytes, rust_stdout: bytes
                ) -> tuple[dict, dict, list[str]]:
    """갱신 묶음의 끝 트리 규칙 — (Python 트리, Rust 트리, 적용한 규칙). 트리는 홈 상대 경로 → 내용 해시(설치 기록은 읽은 JSON,
    local.conf 는 글)다. `rust_before` 는 Rust 실행 직전 트리, 출력은 규칙을 걸기 전 원문이다.

    '엔진 사본 자리': 두 트리의 `.project_manager/tools/` 를 뺀다. '출하 파일 기록': 설치 기록의 `schema`·`shipped`·
    `instance_owned_templates` 칸과 Python `adapter_baseline.json` 을 뺀다. '판 기록': Python `local.conf` 의 `upstream.rev`·
    `upstream.seen_rev` 줄을 뺀다. '갱신 잠금·임시 자리': 두 트리의 `update.lock`·`retired-paths.lock`·`install-receipt.lock`·
    `.local/tmp/` 를 뺀다. '사용자 수정 백업': Rust 출력의 N1 경로 백업 줄마다 그 백업 파일이 Python 트리에 없고 실행 직전 dest 와
    같은 해시일 때만 Rust 트리에서 빼고(`.pm_import_backups/.gitignore` 도). '다리 클론 단계': Rust `local.conf` 에 v1 전용 키
    (`runtime.py`·`upstream.*`) 줄이 없고 Python `local.conf` 에서 그 줄만 뺀 글이 Rust 글과 같을 때만 Python 쪽을 Rust 글로 두고, Python
    트리에 없는 Rust 트리의 local.conf 백업(`.pm_import_backups/<날짜>/.project_manager/local.conf`)과 그때의 `.gitignore` 를 뺀다."""
    applied: set[str] = set()

    def without(tree: dict) -> tuple[dict, dict]:
        """규칙 자리를 뺀 트리와 규칙마다 뺀 몫. 규칙은 두 쪽에서 뺀 몫이 다를 때만 적용한 것으로 센다."""
        kept, removed = {}, {RULE_ENGINE_COPY: {}, RULE_UPDATE_LOCKS: {}, RULE_SHIPPED_RECORD: {}}
        for relative, value in tree.items():
            if relative.startswith(_UPDATE_ENGINE_COPY):
                removed[RULE_ENGINE_COPY][relative] = value
            elif relative in _UPDATE_LOCKS or relative.startswith(_UPDATE_TEMP_DIR):
                removed[RULE_UPDATE_LOCKS][relative] = value
            elif relative == _UPDATE_BASELINE:
                removed[RULE_SHIPPED_RECORD][relative] = value
            elif relative == _UPDATE_RECEIPT and isinstance(value, dict):
                removed[RULE_SHIPPED_RECORD][relative] = {key: item for key, item in value.items() if key in _UPDATE_RECEIPT_RECORD_KEYS}
                kept[relative] = {key: item for key, item in value.items() if key not in _UPDATE_RECEIPT_RECORD_KEYS}
            else:
                kept[relative] = value
        return kept, removed

    (python_tree, python_removed), (rust_tree, rust_removed) = without(python_tree), without(rust_tree)
    applied.update(rule for rule in python_removed if python_removed[rule] != rust_removed[rule])
    def revision_lines(text) -> tuple[str, list[str]]:
        lines = text.splitlines(keepends=True) if isinstance(text, str) else []
        return "".join(line for line in lines if not line.startswith(_REVISION_KEYS)), [line for line in lines if line.startswith(_REVISION_KEYS)]

    rust_conf, rust_revision = revision_lines(rust_tree.get(_UPDATE_CONF))
    python_conf, python_revision = revision_lines(python_tree.get(_UPDATE_CONF))
    # Rust 는 판 줄을 쓰지 않는다(K3) — 설치가 남긴 판 줄이 실행 전후 그대로일 때만 두 쪽에서 뺀다.
    if python_revision and isinstance(python_tree.get(_UPDATE_CONF), str) and rust_revision == revision_lines(rust_before.get(_UPDATE_CONF))[1]:
        applied.add(RULE_REVISION_RECORD)
        python_tree[_UPDATE_CONF] = python_conf
        if isinstance(rust_tree.get(_UPDATE_CONF), str):
            rust_tree[_UPDATE_CONF] = rust_conf
    python_conf_text, rust_conf_text = python_tree.get(_UPDATE_CONF), rust_tree.get(_UPDATE_CONF)
    if isinstance(python_conf_text, str) and isinstance(rust_conf_text, str):
        python_lines = python_conf_text.splitlines(keepends=True)
        if (any(_v1_key_line(line) for line in python_lines) and not any(_v1_key_line(line) for line in rust_conf_text.splitlines())
                and "".join(line for line in python_lines if not _v1_key_line(line)) == rust_conf_text):
            applied.add(RULE_BRIDGE_CLONE)
            python_tree[_UPDATE_CONF] = rust_conf_text
            backups = [key for key in rust_tree if _BRIDGE_CONF_BACKUP_RE.fullmatch(key) and key not in python_tree]
            for key in backups:
                del rust_tree[key]
            if backups and _BACKUP_IGNORE in rust_tree and _BACKUP_IGNORE not in python_tree:
                del rust_tree[_BACKUP_IGNORE]
    _, edited = _strip_user_edit_notice(_text(rust_stdout))
    dropped = False
    for match in _BACKUP_LINE_RE.finditer(_text(rust_stdout)):
        relative, backup = match.groups()
        if (relative in edited and backup not in python_tree and backup in rust_tree
                and rust_tree[backup] == rust_before.get(relative)):
            del rust_tree[backup]
            dropped = True
    if dropped:
        applied.add(RULE_USER_EDIT_BACKUP)
        if _BACKUP_IGNORE in rust_tree and _BACKUP_IGNORE not in python_tree:
            del rust_tree[_BACKUP_IGNORE]
    return python_tree, rust_tree, [name for name in RULE_NAMES if name in applied]


def update_self_check_cases() -> list:
    """갱신 규칙의 자체 시험 쌍(규칙마다 맞는 쌍과 하나씩 어긋난 쌍)."""
    clap = b"error: x\n\nFor more information, try '--help'.\n"
    usage = "usage: pm_update.py [-h]\npm_update.py: error: unrecognized arguments: --bogus\n".encode()
    config_usage = "usage: pm-config update [-h]\npm-config update: error: unrecognized arguments: --bogus\n".encode()
    revision = "최신 — 변경 없음.\n✓ local.conf upstream.rev baseline 갱신 (drift-lint 기준점): abc (+upstream.seen_rev 동시 기록)\n".encode()
    hooks = "→ 보호 훅 대상 아님(bare `.repos/<repo>.git` 부재): home — x\n최신 — 변경 없음.\n".encode()
    entry = "⚠️  어댑터 훅 진입점 누락(claude) — x\n    → a\n    → b\n뒤\n".encode()
    rust_codex_entry = "⚠️  어댑터 훅 진입점 누락(codex) — y\n    → c\n".encode()
    role = ".project_manager/wiki/pm_role.md"
    backup = f".pm_import_backups/2026-12-15/{role}"
    n1 = (f"  [update] {role}\n{_USER_EDIT_HEAD}1개는 x:\n    - {role}\n  백업: {role} → {backup}\n✓ 1 파일 동기화\n").encode()
    plain = f"  [update] {role}\n✓ 1 파일 동기화\n".encode()
    base = {role: "new", _UPDATE_CONF: "a=1\n"}
    return [
        (update_outputs(0, (revision, b""), (b"\xec\xb5\x9c", b""))[0], "최신 — 변경 없음.\n".encode()),
        (update_outputs(0, (revision, b""), (revision, b""))[2], revision),
        (update_outputs(0, (hooks, entry), (b"", b"")),
         ("최신 — 변경 없음.\n".encode(), "뒤\n".encode(), b"", b"", [RULE_DEFERRED_HOOK_CHECK, RULE_HOOK_JUDGMENT_DIFFERS])),
        # Python 이 덩이를 낸 하네스의 Rust 덩이만 지운다.
        (update_outputs(0, (b"", entry), (b"", entry + rust_codex_entry))[1:4:2], ("뒤\n".encode(), "뒤\n".encode() + rust_codex_entry)),
        # Python 이 덩이를 내지 않으면 Rust 덩이는 남고 규칙은 걸리지 않는다.
        (update_outputs(0, (b"", b""), (b"", entry))[3:], (entry, [])),
        # 진입점 줄 뒤가 아닌 `    → ` 줄은 남긴다.
        (update_outputs(0, (b"", "    → a\n".encode()), (b"", b""))[1], "    → a\n".encode()),
        (update_outputs(2, (b"", usage), (b"", clap))[1:4:2], (_PARSE_ERROR_PLACEHOLDER.encode(), _PARSE_ERROR_PLACEHOLDER.encode())),
        (update_outputs(2, (b"", config_usage), (b"", clap))[4], [RULE_PARSE_ERROR_TEXT]),
        (update_outputs(1, (b"", usage), (b"", clap))[4], []),
        (update_outputs(0, (plain, b""), (n1, b"")), (plain, b"", plain, b"", [RULE_USER_EDIT_BACKUP])),
        # 계획 줄에 없는 경로의 N1 은 지우지 않는다.
        (update_outputs(0, (b"", b""), (n1.replace(f"  [update] {role}\n".encode(), b""), b""))[4], []),
        (update_tree({**base, _UPDATE_CONF: "a=1\nupstream.rev=x\nupstream.seen_rev=x\n", _UPDATE_BASELINE: "h",
                      _UPDATE_RECEIPT: {"harnesses": ["claude"], "schema": 2, "instance_owned_templates": {}},
                      ".project_manager/tools/x.py": "1", ".project_manager/.local/retired-paths.lock": ""},
                     {**base, _UPDATE_RECEIPT: {"harnesses": ["claude"], "schema": 3, "shipped": {}},
                      ".project_manager/.local/update.lock": "", ".project_manager/.local/install-receipt.lock": "",
                      backup: "edited", _BACKUP_IGNORE: "i"}, {role: "edited"}, b"", n1),
         ({**base, _UPDATE_RECEIPT: {"harnesses": ["claude"]}}, {**base, _UPDATE_RECEIPT: {"harnesses": ["claude"]}},
          [RULE_ENGINE_COPY, RULE_SHIPPED_RECORD, RULE_REVISION_RECORD, RULE_UPDATE_LOCKS, RULE_USER_EDIT_BACKUP])),
        # 백업 바이트가 실행 직전 dest 와 다르면 남는다.
        (backup in update_tree(base, {**base, backup: "other"}, {role: "edited"}, b"", n1)[1], True),
        # Rust 기록에 다른 칸이 있으면 남는다.
        (update_tree({_UPDATE_RECEIPT: {"schema": 2}}, {_UPDATE_RECEIPT: {"schema": 3, "x": 1}}, {}, b"", b"")[:2],
         ({_UPDATE_RECEIPT: {}}, {_UPDATE_RECEIPT: {"x": 1}})),
        # 실행 전에 있던 Rust 판 줄은 두 쪽에서 빼고, Rust 가 새로 쓴 판 줄은 남긴다.
        (update_tree({_UPDATE_CONF: "a=1\nupstream.rev=x\nupstream.seen_rev=x\n"}, {_UPDATE_CONF: "a=1\nupstream.rev=x\n"},
                     {_UPDATE_CONF: "a=1\nupstream.rev=x\n"}, b"", b"")[:2], ({_UPDATE_CONF: "a=1\n"}, {_UPDATE_CONF: "a=1\n"})),
        (update_tree({_UPDATE_CONF: "upstream.rev=y\n"}, {_UPDATE_CONF: "upstream.rev=y\n"}, {_UPDATE_CONF: "upstream.rev=x\n"}, b"",
                     b"")[1], {_UPDATE_CONF: "upstream.rev=y\n"}),
        # 다리 클론 단계: v1 전용 키 줄만 다르면 맞추고 local.conf 백업을 뺀다. 그 밖의 줄이 다르거나 Rust 에 v1 키가 남으면 차이다.
        (update_tree({_UPDATE_CONF: "a=1\nruntime.py=python3\nupstream.path=/x\n"},
                     {_UPDATE_CONF: "a=1\n", f".pm_import_backups/2026-12-20/{_UPDATE_CONF}": "h", _BACKUP_IGNORE: "i"}, {}, b"", b""),
         ({_UPDATE_CONF: "a=1\n"}, {_UPDATE_CONF: "a=1\n"}, [RULE_BRIDGE_CLONE])),
        (update_tree({_UPDATE_CONF: "a=1\nruntime.py=python3\n"}, {_UPDATE_CONF: "a=2\n"}, {}, b"", b"")[2], []),
        (update_tree({_UPDATE_CONF: "a=1\nruntime.py=python3\nupstream.path=/x\n"}, {_UPDATE_CONF: "a=1\nupstream.path=/x\n"}, {}, b"",
                     b"")[2], []),
        (update_tree({_UPDATE_CONF: "a=1\n"}, {_UPDATE_CONF: "a=1\n", f".pm_import_backups/2026-12-20/{_UPDATE_CONF}": "h"}, {}, b"",
                     b"")[1], {_UPDATE_CONF: "a=1\n", f".pm_import_backups/2026-12-20/{_UPDATE_CONF}": "h"}),
        (update_outputs(0, (b"", b""), ("x\n  [클론] local.conf 지움 runtime.py, upstream.path (백업: .pm_import_backups/2026-12-20/"
                                        ".project_manager/local.conf)\n  [클론] PM 홈 pre-push 훅 다시 씀\n".encode(), b""))[2:5:2],
         (b"x\n", [RULE_BRIDGE_CLONE])),
        # 옮김이 있거나 v1 전용이 아닌 키를 지운 줄, 클론 줄 없는 훅 줄은 남는다.
        (update_outputs(0, (b"", b""), ("  [클론] local.conf 지움 session (백업: .pm_import_backups/2026-12-20/.project_manager/local.conf)\n"
                                        .encode(), b""))[4], []),
        (update_outputs(0, (b"", b""), ("  [클론] local.conf 지움 runtime.py, 옮김 a→b (백업: .pm_import_backups/2026-12-20/"
                                        ".project_manager/local.conf)\n".encode(), b""))[4], []),
        (update_outputs(0, (b"", b""), ("  [클론] PM 홈 pre-push 훅 다시 씀\n".encode(), b""))[2], "  [클론] PM 홈 pre-push 훅 다시 씀\n".encode()),
        # 하네스 설정 파일은 두 판이 같은 반영을 쓴다(R7-05) — 다르면 남는다.
        (update_tree({".claude/settings.json": "py"}, {".claude/settings.json": "edit"}, {".claude/settings.json": "edit"},
                     "  ✓ 하네스 설정 반영: .claude/settings.json idleCompaction (없음) → false\n".encode(), b"")[2], []),
    ]



# ── 6단계 `pm import`·`config add-harness`·`config apply`(R6-05, `import_cases.py`) ──
_IMPORT_HOME_MARK = "{홈}/"
_IMPORT_PLAN_RE = re.compile(r"  \[(copy|copy · git-safe|backup\+copy|keep)\] (\S(?:.*?\S)?)(?:  \(.*\))?\n")
_IMPORT_COUNT_RE = re.compile(r"(  → )(\d+)( 파일 복사 \()(\d+)( 백업\) · )(\d+)( 파일 그대로.*\n)")
_IMPORT_COPIED_RE = re.compile(r"(✓ )(\d+)( 파일 복사 · .*\n)")
_IMPORT_OMITTED_RE = re.compile(r"(.*\(추적&미변경 )(\d+)( 백업 생략\).*\n)")
_IMPORT_REVISION_LINES = ("✓ local.conf upstream.path 기록 (", "✓ local.conf upstream.rev baseline 기록 (")
_IMPORT_REVISION_KEYS = ("runtime.py=", "upstream.path=", "upstream.rev=")
_IMPORT_SHIPPED_LINE = "✓ 어댑터 설정 기록 ("
_IMPORT_CONF_BACKUP_LINE = "✓ 기존 local.conf 백업: "
_IMPORT_BOARD_LINE = "✓ board submodule 셋업: "
_IMPORT_BOARD_TICKETS = ".project_manager/wiki/tickets/"
_IMPORT_VANISHED_RE = re.compile(r"  ⚠️ 자유서술 \S+ \S+ 대상 \d+건: 복사 뒤 대상이 사라져\(경쟁 삭제\) 처리를 건너뜁니다\(새로 만들지 않습니다\): (.+)\n")
_PYTHON_SOURCE_RE = re.compile(r"  소스: .+?/(templates/\S+)\n")
_RUST_SOURCE_RE = re.compile(r"  소스: pm \S+ 에 든 출하 파일 \((templates/\S+)\)\n")
_PYTHON_KEPT_SOURCE_RE = re.compile(r"출하본은 \S+?[/\\]templates[/\\](\S+?)/ 의 같은 경로에 있으니")
_RUST_KEPT_SOURCE_RE = re.compile(r"출하본은 빈 폴더에 `pm import --new <빈 폴더> --harness (\S+?)` 로 설치하면 같은 경로에 생기니")
_SOURCE_PLACEHOLDER = "<출하 원본 {}>"
_HARNESS_TEMPLATE_DIRS = {"claude": "claude_code", "codex": "codex", "opencode": "opencode"}
_PYTHON_RENDER_SOURCE_RE = re.compile(r"렌더 \(([^()]*[/\\]pm_engine[/\\]agent_cards[/\\][^/\\()]+[/\\]([^/\\()]+))\)")
_RUST_RENDER_SOURCE_RE = re.compile(r"렌더 \((templates/[^()]*/([^/()]+))\)")
_IMPORT_RECEIPT = ".project_manager/install.json"
_IMPORT_BASELINE = ".project_manager/adapter_baseline.json"
_IMPORT_CONF = ".project_manager/local.conf"
_IMPORT_ENGINE_BIN = ".project_manager/bin/"
_IMPORT_ENGINE_PIN = ".project_manager/engine.pin"
_IMPORT_CONF_BACKUP_RE = re.compile(r"\.pm_import_backups/[^/]+/\.project_manager/local\.conf")


def _plan_relative(path: str) -> str:
    """계획 줄 경로의 홈 상대 꼴 — `{홈}/<홈 폴더>/<상대>` 이면 상대, 이미 상대면 그대로."""
    path = path.replace("\\", "/")  # Windows 의 계획 줄은 `\\` 로 찍힌다(규칙 맞대기에만 `/` 로 본다)
    if path.startswith(_IMPORT_HOME_MARK):
        return path[len(_IMPORT_HOME_MARK):].partition("/")[2]
    return path


def _source_dirs(templates: str) -> frozenset[str]:
    return frozenset(templates.split("+"))


def import_outputs(returncode: int, python: tuple[bytes, bytes], rust: tuple[bytes, bytes]
                   ) -> tuple[bytes, bytes, bytes, bytes, list[str]]:
    """설치 묶음의 출력 규칙 — (Python 표준 출력, Python 표준 오류, Rust 표준 출력, Rust 표준 오류, 적용한 규칙).

    '엔진 사본 자리'·'진입 스크립트 자리': Python 의 그 자리 계획 줄(`[copy]`·`[backup+copy]`·`[keep]`)을 지우고 지운 수만큼 `→ N 파일 복사
    (M 백업) · K 파일 그대로`, `✓ N 파일 복사`, `(추적&미변경 N 백업 생략)` 의 수를 줄인다(생략 수는 지운
    `[copy]` 줄 수만큼의 범위 안일 때만 Rust 수로). 'board 분리 복사 줄': Rust 출력에 `✓ board
    submodule 셋업:` 줄이 있을 때만 Python 의 `.project_manager/wiki/tickets/` 계획 줄(수도 줄인다)과 그 경로만 든 `복사 뒤 대상이 사라져`
    경고 줄을 지우고, 두 판의 셋업 줄이 같은 글이면 두 쪽에서 뺀다(차례만 다르다). '판 기록': Python 의 upstream.path·upstream.rev 기록 줄.
    '출하 파일 기록': Python 의 `✓ 어댑터 설정 기록 (…` 줄. 'local.conf 백업 줄': Python 의 `✓ 기존 local.conf 백업: …` 줄. '출하 원본 줄': 두 판의 `  소스: …` 줄과 그대로 두는 파일 안내의 출하본 자리가 같은
    templates 폴더를 가리킬 때만 같은 자리 표시로. '그리기 오류 글의 카드 원본 표기': 두 판 표준 오류의 `렌더 (…)` 가 같은 이름의 카드를
    가리킬 때만 Python 표기를 Rust 표기로. '인자 해석 오류 문구': rc 2 의 argparse 꼴과 clap 꼴."""
    applied: set[str] = set()
    python = _python_line_endings(python, applied)
    python_text, rust_text = _text(python[0]), _text(rust[0])
    rust_lines = rust_text.splitlines(keepends=True)
    board_lines = [line for line in rust_lines if line.startswith(_IMPORT_BOARD_LINE)]
    # '진입 스크립트 본문': Python 은 있는 진입 스크립트를 그대로 두고(`[keep]`) Rust 는 이 판 본문으로 맞춘다(R6-07 설계 10장).
    # Python `[keep] <이름>` 과 Rust 의 같은 이름 복사 줄이 짝일 때만 두 줄을 지우고 두 쪽 수를 줄인다.
    rust_entry_copies = {}
    for index, line in enumerate(rust_lines):
        if (match := _IMPORT_PLAN_RE.fullmatch(line)) and match.group(1) != "keep" \
                and (relative := _plan_relative(match.group(2))) in _INSTALL_ENTRY_SCRIPTS:
            rust_entry_copies[relative] = (index, match.group(1))
    python_entry_keeps = {_plan_relative(match.group(2)) for line in python_text.splitlines(keepends=True)
                          if (match := _IMPORT_PLAN_RE.fullmatch(line)) and match.group(1) == "keep"}
    paired = sorted(set(rust_entry_copies) & python_entry_keeps)
    if paired:
        applied.add(RULE_ENTRY_SCRIPT_BODY)
        rust_copies = len(paired)
        rust_backups = sum(rust_entry_copies[name][1] == "backup+copy" for name in paired)
        dropped = {rust_entry_copies[name][0] for name in paired}
        rust_lines = [line for index, line in enumerate(rust_lines) if index not in dropped]

        def rust_lowered(line: str) -> str:
            if match := _IMPORT_COUNT_RE.fullmatch(line):
                head, copied, middle, backups, tail, kept_count, rest = match.groups()
                return f"{head}{int(copied) - rust_copies}{middle}{int(backups) - rust_backups}{tail}{kept_count}{rest}"
            if match := _IMPORT_COPIED_RE.fullmatch(line):
                return f"{match.group(1)}{int(match.group(2)) - rust_copies}{match.group(3)}"
            return line

        rust_lines = [rust_lowered(line) for line in rust_lines]
    removed = {"copy": 0, "backup": 0, "keep": 0, "plain": 0}
    kept = []
    for line in python_text.splitlines(keepends=True):
        rule = None
        if match := _IMPORT_PLAN_RE.fullmatch(line):
            relative = _plan_relative(match.group(2))
            rule = _install_path_rule(relative, entry_scripts=False)
            if rule is None and board_lines and relative.startswith(_IMPORT_BOARD_TICKETS):
                rule = RULE_BOARD_SPLIT_COPY
            if rule is None and match.group(1) == "keep" and relative in paired:
                rule = RULE_ENTRY_SCRIPT_BODY
            if rule:
                kind = match.group(1)
                if kind == "keep":
                    removed["keep"] += 1
                else:
                    removed["copy"] += 1
                    removed["backup"] += kind == "backup+copy"
                    removed["plain"] += kind != "backup+copy"
        elif line.startswith(_IMPORT_REVISION_LINES):
            rule = RULE_REVISION_RECORD
        elif line.lstrip(" ").startswith(_IMPORT_SHIPPED_LINE):
            rule = RULE_SHIPPED_RECORD
        elif line.startswith(_IMPORT_CONF_BACKUP_LINE):
            rule = RULE_CONF_BACKUP_LINE
        if rule:
            applied.add(rule)
            continue
        kept.append(line)

    def lowered(line: str) -> str:
        if match := _IMPORT_COUNT_RE.fullmatch(line):
            head, copied, middle, backups, tail, kept_count, rest = match.groups()
            return (f"{head}{int(copied) - removed['copy']}{middle}{int(backups) - removed['backup']}{tail}"
                    f"{int(kept_count) - removed['keep']}{rest}")
        if match := _IMPORT_COPIED_RE.fullmatch(line):
            return f"{match.group(1)}{int(match.group(2)) - removed['copy']}{match.group(3)}"
        if (match := _IMPORT_OMITTED_RE.fullmatch(line)) and rust_omitted is not None:
            # 생략 수는 지운 자리 가운데 추적·미변경인 것만 센다 — Rust 수가 [Python 수 − 지운 [copy] 줄 수, Python 수] 안일 때만 맞춘다.
            if int(match.group(2)) - removed["plain"] <= rust_omitted <= int(match.group(2)):
                return f"{match.group(1)}{rust_omitted}{match.group(3)}"
        return line

    rust_omitted = next((int(match.group(2)) for line in rust_lines if (match := _IMPORT_OMITTED_RE.fullmatch(line))), None)
    if any(removed.values()):
        kept = [lowered(line) for line in kept]
    python_lines = kept
    python_board = [line for line in python_lines if line.startswith(_IMPORT_BOARD_LINE)]
    if board_lines and python_board == board_lines:
        applied.add(RULE_BOARD_SPLIT_COPY)
        python_lines = [line for line in python_lines if not line.startswith(_IMPORT_BOARD_LINE)]
        rust_lines = [line for line in rust_lines if not line.startswith(_IMPORT_BOARD_LINE)]
    python_text, rust_text = "".join(python_lines), "".join(rust_lines)
    python_source, rust_source = _PYTHON_SOURCE_RE.search(python_text), _RUST_SOURCE_RE.search(rust_text)
    if python_source and rust_source and python_source.group(1) == rust_source.group(1):
        applied.add(RULE_SHIPPED_SOURCE_LINE)
        placeholder = f"  소스: {_SOURCE_PLACEHOLDER.format(rust_source.group(1))}\n"
        python_text = python_text.replace(python_source.group(0), placeholder, 1)
        rust_text = rust_text.replace(rust_source.group(0), placeholder, 1)
    python_kept, rust_kept = _PYTHON_KEPT_SOURCE_RE.search(python_text), _RUST_KEPT_SOURCE_RE.search(rust_text)
    if python_kept and rust_kept:
        rust_dirs = frozenset(_HARNESS_TEMPLATE_DIRS.get(name, name) for name in rust_kept.group(1).split(","))
        if _source_dirs(python_kept.group(1)) == rust_dirs:
            applied.add(RULE_SHIPPED_SOURCE_LINE)
            placeholder = _SOURCE_PLACEHOLDER.format(python_kept.group(1))
            python_text = python_text.replace(python_kept.group(0), placeholder, 1)
            rust_text = rust_text.replace(rust_kept.group(0), placeholder, 1)
    python_error, rust_error = _text(python[1]), _text(rust[1])
    if board_lines:
        error_lines = []
        for line in python_error.splitlines(keepends=True):
            match = _IMPORT_VANISHED_RE.fullmatch(line)
            if match and all(path.startswith(_IMPORT_BOARD_TICKETS) for path in match.group(1).split(", ")):
                applied.add(RULE_BOARD_SPLIT_COPY)
                continue
            error_lines.append(line)
        python_error = "".join(error_lines)
    python_render, rust_render = _PYTHON_RENDER_SOURCE_RE.search(python_error), _RUST_RENDER_SOURCE_RE.search(rust_error)
    if python_render and rust_render and python_render.group(2) == rust_render.group(2):
        applied.add(RULE_CARD_RENDER_SOURCE)
        python_error = python_error.replace(python_render.group(1), rust_render.group(1), 1)
    if returncode == PARSE_ERROR_EXIT_CODE and _ARGPARSE_ERROR_RE.match(python_error) and _CLAP_ERROR_RE.fullmatch(rust_error):
        applied.add(RULE_PARSE_ERROR_TEXT)
        python_error = rust_error = _PARSE_ERROR_PLACEHOLDER
    return (python_text.encode("utf-8"), python_error.encode("utf-8"), rust_text.encode("utf-8"), rust_error.encode("utf-8"),
            [name for name in RULE_NAMES if name in applied])


def _split_home(key: str) -> tuple[str, str]:
    home, _, relative = key.partition("/")
    return home, relative


def import_state(python_state: dict, rust_state: dict, rust_before: dict, template_sha256, version: str
                 ) -> tuple[dict, dict, list[str]]:
    """설치 묶음의 끝 상태 규칙 — (Python 상태, Rust 상태, 적용한 규칙). 상태는 `{"files": 뿌리 상대 경로 → 값, "git_status": 홈 폴더 →
    porcelain 글}` 이고 `rust_before` 는 Rust 실행 직전 상태다.

    '엔진 사본 자리'·'진입 스크립트 자리': Python 의 그 자리(같은 날 백업 사본 포함). '갱신 잠금·임시 자리': 두 쪽의 `install-receipt.lock`·
    `update.lock`·`retired-paths.lock`·`.local/tmp/`. '출하 파일 기록': Python `install.json` 과 `adapter_baseline.json` 을
    `install_receipt_v3.convert_document`(`template_sha256`·`version`)로 새 꼴로 바꾸고 두 쪽 `schema` 를 빼며, Rust 기록의 엔진 소유 출하 파일
    항목(`sha256` 한 칸, Python 기록에 없는 경로)을 뺀다. '판 기록': Rust local.conf
    에 없는 Python 의 `runtime.py=`·`upstream.path=`·`upstream.rev=` 줄. 'local.conf 백업 줄': Rust 에 없는 Python 의
    `.pm_import_backups/<날짜>/.project_manager/local.conf`. git 상태는 두 쪽에서 위 규칙이 맞춘 경로의 줄을 뺀다."""
    import install_receipt_v3
    applied: set[str] = set()
    python_files, rust_files = dict(python_state["files"]), dict(rust_state["files"])
    before = rust_before["files"]
    aligned: set[str] = set()

    def drop(files: dict, key: str, rule: str) -> None:
        files.pop(key)
        aligned.add(key)
        applied.add(rule)

    for files in (python_files, rust_files):
        for key in [key for key in files if _split_home(key)[1] in _UPDATE_LOCKS or _split_home(key)[1].startswith(_UPDATE_TEMP_DIR)]:
            drop(files, key, RULE_UPDATE_LOCKS)
    for key in list(python_files):
        _, relative = _split_home(key)
        rule = _install_path_rule(relative, entry_scripts=False)
        if rule:
            drop(python_files, key, rule)
        elif _IMPORT_CONF_BACKUP_RE.fullmatch(relative) and key not in rust_files:
            drop(python_files, key, RULE_CONF_BACKUP_LINE)
    # R6-07: Rust 설치만 실행 파일(`bin/`, 엔진 사본 자리)과 판 고정(판 기록)을 둔다. 진입 스크립트 넷은 있음과 실행 비트만 맞댄다.
    for key in [key for key in rust_files if key not in python_files]:
        relative = _split_home(key)[1]
        if relative.startswith(_IMPORT_ENGINE_BIN):
            drop(rust_files, key, RULE_ENGINE_COPY)
        elif relative == _IMPORT_ENGINE_PIN:
            drop(rust_files, key, RULE_REVISION_RECORD)
    for key in [key for key in rust_files if key in python_files and _split_home(key)[1] in _INSTALL_ENTRY_SCRIPTS]:
        python_value, rust_value = python_files[key], rust_files[key]
        python_bit, rust_bit = (value.rpartition(" ")[2] if isinstance(value, str) else None for value in (python_value, rust_value))
        if python_value != rust_value and python_bit == rust_bit and python_bit is not None:
            applied.add(RULE_ENTRY_SCRIPT_BODY)
            python_files[key] = rust_files[key] = f"<진입 스크립트 {python_bit}>"
    for key in list({*python_files, *rust_files}):
        home, relative = _split_home(key)
        if relative == _IMPORT_RECEIPT:
            receipt = python_files.get(key)
            # 출하 자리 기록이 없는 Python 기록(그대로 둔 파일뿐인 설치)도 바꾼다 — 새 꼴은 빈 `shipped` 다.
            if isinstance(receipt, dict) and "shipped" not in receipt:
                baseline = python_files.get(f"{home}/{_IMPORT_BASELINE}")
                receipt = install_receipt_v3.convert_document(receipt, baseline, template_sha256, version)
                applied.add(RULE_SHIPPED_RECORD)
            rust_receipt = rust_files.get(key)
            if isinstance(rust_receipt, dict) and isinstance(rust_receipt.get("shipped"), dict) and isinstance(receipt, dict):
                # 엔진 소유 출하 파일 항목(`sha256` 한 칸)은 Python 기록에 없는 꼴이다 — Python 쪽에 같은 경로가 없을 때만 뺀다.
                python_shipped = receipt.get("shipped", {}) if isinstance(receipt.get("shipped"), dict) else {}
                engine_owned = [path for path, entry in rust_receipt["shipped"].items()
                                if isinstance(entry, dict) and set(entry) == {"sha256"} and path not in python_shipped]
                if engine_owned:
                    applied.add(RULE_SHIPPED_RECORD)
                    rust_receipt = {**rust_receipt, "shipped": {path: entry for path, entry in rust_receipt["shipped"].items()
                                                                if path not in engine_owned}}
            for files, value in ((python_files, receipt), (rust_files, rust_receipt)):
                if isinstance(value, dict):
                    if "schema" in value:
                        applied.add(RULE_SHIPPED_RECORD)
                    files[key] = {name: item for name, item in value.items() if name != "schema"}
        elif relative == _IMPORT_CONF and isinstance(python_files.get(key), str):
            rust_lines = set(rust_files.get(key, "").splitlines(keepends=True)) if isinstance(rust_files.get(key), str) else set()
            lines = python_files[key].splitlines(keepends=True)
            dropped = [line for line in lines if line.startswith(_IMPORT_REVISION_KEYS) and line not in rust_lines]
            if dropped:
                applied.add(RULE_REVISION_RECORD)
                python_files[key] = "".join(line for line in lines if line not in dropped)
    for key in [key for key in python_files if _split_home(key)[1] == _IMPORT_BASELINE]:
        if key not in rust_files:
            drop(python_files, key, RULE_SHIPPED_RECORD)

    def status(statuses: dict) -> dict:
        kept = {}
        for home, text in statuses.items():
            lines = text.splitlines(keepends=True)
            kept[home] = "".join(line for line in lines
                                 if not (_install_path_rule(line[3:].rstrip("\n").strip('"'), entry_scripts=False)
                                         or f"{home}/{line[3:].rstrip(chr(10))}" in aligned))
        return kept

    return ({"files": python_files, "git_status": status(python_state["git_status"])},
            {"files": rust_files, "git_status": status(rust_state["git_status"])},
            [name for name in RULE_NAMES if name in applied])


def import_self_check_cases() -> list:
    """설치 규칙의 자체 시험 쌍(규칙마다 맞는 쌍과 조건 하나씩 어긋난 쌍)."""
    plan_py = ("[pm_import] --new {홈}/home\n  소스: /slot/templates/claude_code\n  [copy] {홈}/home/.project_manager/tools/a.py\n"
               "  [copy] {홈}/home/pm-config.sh\n  [copy] {홈}/home/CLAUDE.md\n  [keep] pm-update.sh\n"
               "  → 3 파일 복사 (0 백업) · 1 파일 그대로, x\n✓ 3 파일 복사 · 1 파일 placeholder 치환\n"
               "✓ local.conf upstream.path 기록 (x): /slot\n✓ local.conf upstream.rev baseline 기록 (x): abc\n"
               "✓ 어댑터 설정 기록 (.project_manager/adapter_baseline.json): .claude/settings.json\n"
               "✓ 기존 local.conf 백업: .pm_import_backups/d/.project_manager/local.conf\n").encode()
    # R6-07 뒤 Rust 도 진입 스크립트 줄을 낸다 — 그 줄은 두 쪽에 남는다.
    plan_rs = ("[pm_import] --new {홈}/home\n  소스: pm v1 에 든 출하 파일 (templates/claude_code)\n  [copy] {홈}/home/pm-config.sh\n"
               "  [copy] {홈}/home/CLAUDE.md\n  [keep] pm-update.sh\n"
               "  → 2 파일 복사 (0 백업) · 1 파일 그대로, x\n✓ 2 파일 복사 · 1 파일 placeholder 치환\n").encode()
    shared = ("[pm_import] --new {홈}/home\n  소스: <출하 원본 templates/claude_code>\n  [copy] {홈}/home/pm-config.sh\n"
              "  [copy] {홈}/home/CLAUDE.md\n  [keep] pm-update.sh\n"
              "  → 2 파일 복사 (0 백업) · 1 파일 그대로, x\n✓ 2 파일 복사 · 1 파일 placeholder 치환\n").encode()
    every = [RULE_ENGINE_COPY, RULE_SHIPPED_RECORD, RULE_REVISION_RECORD, RULE_SHIPPED_SOURCE_LINE, RULE_CONF_BACKUP_LINE]
    board = "✓ board submodule 셋업: .project_manager/board (remote=r)\n"
    reinstall_py = "  [copy] {홈}/home/a.md\n  [keep] pm-config.sh\n  → 1 파일 복사 (0 백업) · 1 파일 그대로, x\n✓ 1 파일 복사 · 0 x\n".encode()
    reinstall_rs = ("  [copy] {홈}/home/a.md\n  [copy · git-safe] {홈}/home/pm-config.sh\n  → 2 파일 복사 (0 백업) · 0 파일 그대로, x\n"
                    "✓ 2 파일 복사 · 0 x\n").encode()
    reinstall_out = "  [copy] {홈}/home/a.md\n  → 1 파일 복사 (0 백업) · 0 파일 그대로, x\n✓ 1 파일 복사 · 0 x\n".encode()
    omitted = "  백업 위치: d/  · git work tree (추적&미변경 {} 백업 생략)\n"
    board_py = (f"  [copy] {{홈}}/home/.project_manager/wiki/tickets/README.md\n  → 1 파일 복사 (0 백업) · 0 파일 그대로, x\n"
                f"✓ 1 파일 복사 · 0 파일 placeholder 치환\n{board}").encode()
    board_rs = f"{board}  → 0 파일 복사 (0 백업) · 0 파일 그대로, x\n✓ 0 파일 복사 · 0 파일 placeholder 치환\n".encode()
    board_out = "  → 0 파일 복사 (0 백업) · 0 파일 그대로, x\n✓ 0 파일 복사 · 0 파일 placeholder 치환\n".encode()
    vanished = ("  ⚠️ 자유서술 토큰 판정 대상 1건: 복사 뒤 대상이 사라져(경쟁 삭제) 처리를 건너뜁니다(새로 만들지 않습니다): "
                ".project_manager/wiki/tickets/README.md\n").encode()
    kept_py = "⚠️  x 출하본은 /slot/templates/claude_code/ 의 같은 경로에 있으니 y\n".encode()
    kept_rs = "⚠️  x 출하본은 빈 폴더에 `pm import --new <빈 폴더> --harness claude` 로 설치하면 같은 경로에 생기니 y\n".encode()
    render_py = "  - 추론 값 렌더 ({홈}/h/.project_manager/tools/pm_engine/agent_cards/claude/architect.md) 실패\n".encode()
    render_rs = "  - 추론 값 렌더 (templates/claude_code/.claude/agents/architect.md) 실패\n".encode()
    sha = lambda template: "t"  # noqa: E731
    receipt_py = {"harnesses": ["claude"], "schema": 2, "instance_owned_templates": {"CLAUDE.md": {"source": "templates/claude_code/CLAUDE.md"}}}
    receipt_rs = {"harnesses": ["claude"], "schema": 3, "shipped": {"CLAUDE.md": {"template": "templates/claude_code/CLAUDE.md",
                                                                                  "template_sha256": "t", "version": "v1"},
                                                                    ".project_manager/wiki/pm_role.md": {"sha256": "e"}}}
    conf_py = "a=1\nruntime.py=python3\nupstream.path=/slot\nupstream.rev=abc\n"
    tree_py = {"h/.project_manager/tools/a.py": "1", "h/pm-config.sh": "2 x1", "h/CLAUDE.md": "3", "h/.project_manager/install.json": receipt_py,
               "h/.project_manager/adapter_baseline.json": {"files": {}}, "h/.project_manager/local.conf": conf_py,
               "h/.pm_import_backups/d/.project_manager/local.conf": "old"}
    tree_rs = {"h/CLAUDE.md": "3", "h/.project_manager/install.json": receipt_rs, "h/.project_manager/local.conf": "a=1\n",
               "h/.project_manager/.local/install-receipt.lock": "", "h/pm-config.sh": "9 x1", "h/.project_manager/bin/pm": "b",
               "h/.project_manager/engine.pin": "p"}
    status_py = {"h": "?? .project_manager/tools/a.py\n?? pm-config.sh\n?? CLAUDE.md\n"}
    status_rs = {"h": "?? .project_manager/engine.pin\n?? pm-config.sh\n?? CLAUDE.md\n"}
    status_end = {"h": "?? pm-config.sh\n?? CLAUDE.md\n"}
    settings = {"h/.claude/settings.json": "edited"}
    expected = {"h/CLAUDE.md": "3", "h/.project_manager/install.json": {"harnesses": ["claude"], "shipped": {
                    "CLAUDE.md": receipt_rs["shipped"]["CLAUDE.md"]}},
                "h/.project_manager/local.conf": "a=1\n", "h/pm-config.sh": "<진입 스크립트 x1>"}
    state = lambda files, status=None: {"files": files, "git_status": status or {"h": "?? CLAUDE.md\n"}}  # noqa: E731
    return [
        (import_outputs(0, (plan_py, b""), (plan_rs, b"")), (shared, b"", shared, b"", every)),
        # 다른 templates 폴더를 가리키는 출하 원본 줄은 남는다.
        (import_outputs(0, (plan_py, b""), (plan_rs.replace(b"claude_code)", b"codex)"), b""))[0] == shared, False),
        # 지운 수와 맞지 않는 복사 수는 남는다.
        (import_outputs(0, (plan_py, b""), (plan_rs.replace(b"  \xe2\x86\x92 2", b"  \xe2\x86\x92 3"), b""))[0]
         == import_outputs(0, (plan_py, b""), (plan_rs.replace(b"  \xe2\x86\x92 2", b"  \xe2\x86\x92 3"), b""))[2], False),
        (import_outputs(0, (board_py, vanished), (board_rs, b"")), (board_out, b"", board_out, b"", [RULE_BOARD_SPLIT_COPY])),
        # 다시 설치: Python 이 그대로 둔 진입 스크립트와 Rust 가 맞춘 같은 이름 줄은 짝으로 지우고 두 쪽 수를 줄인다.
        (import_outputs(0, (reinstall_py, b""), (reinstall_rs, b"")), (reinstall_out, b"", reinstall_out, b"", [RULE_ENTRY_SCRIPT_BODY])),
        # Rust 에 짝 줄이 없으면 Python 의 `[keep]` 줄은 남는다.
        (import_outputs(0, (reinstall_py, b""), (reinstall_out, b""))[0] == reinstall_py, True),
        (import_outputs(0, (omitted.format(3).encode() + plan_py, b""), (omitted.format(2).encode() + plan_rs, b""))[0][:60],
         (omitted.format(2).encode() + shared)[:60]),
        # 지운 [copy] 줄(1)보다 더 줄어든 생략 수는 남는다.
        (import_outputs(0, (omitted.format(3).encode() + plan_py, b""), (omitted.format(1).encode() + plan_rs, b""))[0].startswith(
            omitted.format(3).encode()), True),
        # Rust 에 셋업 줄이 없으면 tickets 줄과 경고를 지우지 않는다.
        (import_outputs(0, (board_py, vanished), (board_out, b""))[1], vanished),
        # 두 판 셋업 줄 글이 다르면 남는다.
        (import_outputs(0, (board_py, b""), (board_rs.replace(b"remote=r", b"remote=s"), b""))[0] == board_out, False),
        (import_outputs(0, (kept_py, b""), (kept_rs, b""))[0:3:2], (("⚠️  x <출하 원본 claude_code> y\n").encode(),) * 2),
        (import_outputs(0, (kept_py, b""), (kept_rs.replace(b"claude`", b"codex`"), b""))[4], []),
        (import_outputs(3, (b"", render_py), (b"", render_rs))[1:4:2], (render_rs, render_rs)),
        (import_outputs(3, (b"", render_py), (b"", render_rs.replace(b"architect.md", b"developer.md")))[4], []),
        (import_state(state(tree_py, status_py), state(tree_rs, status_rs), state({}), sha, "v1"),
         (state(expected, status_end), state({key: value for key, value in expected.items()}, status_end),
          [RULE_ENGINE_COPY, RULE_SHIPPED_RECORD, RULE_REVISION_RECORD, RULE_UPDATE_LOCKS, RULE_CONF_BACKUP_LINE,
           RULE_ENTRY_SCRIPT_BODY])),
        # Rust 트리의 `bin/` 밖 다른 파일은 남는다.
        (import_state(state({}), state({"h/.project_manager/other": "o"}), state({}), sha, "v1")[1]["files"],
         {"h/.project_manager/other": "o"}),
        # Rust 쪽 진입 스크립트가 없으면 Python 쪽이 남는다.
        (import_state(state({"h/pm-config.sh": "2 x1"}), state({}), state({}), sha, "v1")[0]["files"], {"h/pm-config.sh": "2 x1"}),
        # 실행 비트가 다르면 본문을 맞추지 않는다.
        (import_state(state({"h/pm-config.sh": "2 x1"}), state({"h/pm-config.sh": "9 x0"}), state({}), sha, "v1")[2], []),
        # 하네스 설정 파일은 맞추지 않는다(R7-05 이후 두 판이 같은 반영을 쓴다).
        (import_state(state({**settings}), state({"h/.claude/settings.json": "rust"}), state({"h/.claude/settings.json": "x"}), sha, "v1")[0]
         ["files"], settings),
        # 설정 파일이 아닌 자리는 맞추지 않는다.
        (import_state(state({"h/a.json": "p"}), state({}), state({}), sha, "v1")[0]["files"], {"h/a.json": "p"}),
        # Rust 에도 있는 판 줄과 local.conf 백업은 남긴다.
        (import_state(state({"h/.project_manager/local.conf": "upstream.path=/x\n"}), state({"h/.project_manager/local.conf": "upstream.path=/x\n"}),
                      state({}), sha, "v1")[2], []),
        (import_state(state({"h/.pm_import_backups/d/.project_manager/local.conf": "o"}),
                      state({"h/.pm_import_backups/d/.project_manager/local.conf": "o"}), state({}), sha, "v1")[2], []),
        # 엔진 소유 항목 꼴이 아닌(칸이 더 있는) Rust 항목은 남는다.
        (import_state(state({"h/.project_manager/install.json": receipt_py}),
                      state({"h/.project_manager/install.json": {**receipt_rs, "shipped": {**receipt_rs["shipped"], "x.md": {"sha256": "e", "v": 1}}}}),
                      state({}), sha, "v1")[1]["files"]["h/.project_manager/install.json"]["shipped"].get("x.md"), {"sha256": "e", "v": 1}),
        # 바꾼 Python 기록이 Rust 기록과 다르면 남는다.
        (import_state(state({"h/.project_manager/install.json": receipt_py}), state({"h/.project_manager/install.json": receipt_rs}),
                      state({}), lambda template: "other", "v1")[0] == import_state(
            state({"h/.project_manager/install.json": receipt_py}), state({"h/.project_manager/install.json": receipt_rs}), state({}),
            lambda template: "other", "v1")[1], False),
    ]


# ── 7단계 하네스 설정 반영(R7-05, `harness_ctx_cases.py`) ──
_APPLIED_AT_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\+00:00$")
_APPLIED_AT_MARK = "<applied_at>"
# 규칙 '명령 표기'(R7-04 다른 동작 1): Python 안내 글의 다시 실행 명령(`_CTX_RERUN`). 백틱으로 감싼 이 꼴만 바꾼다.
_HARNESS_CTX_NOTATIONS = (("`pm_config.py apply`", "`pm config apply`"),)


def normalized_applied_at(value):
    """기록·현황 문서의 `applied_at`(초 단위 UTC ISO 꼴 글만)을 자리 표시로 — 실행한 초라 두 판이 다르다. 두 판에 같게 거는 정규화다."""
    if isinstance(value, dict):
        return {key: (_APPLIED_AT_MARK if key == "applied_at" and isinstance(item, str) and _APPLIED_AT_RE.match(item)
                      else normalized_applied_at(item)) for key, item in value.items()}
    if isinstance(value, list):
        return [normalized_applied_at(item) for item in value]
    return value


def _harness_ctx_kind(step: str) -> str:
    words = step.split()
    if words[:1] == ["update"] or words[:2] == ["config", "update"]:
        return "update"
    return "add-harness" if words[:2] == ["config", "add-harness"] else ""


def harness_ctx_outputs(step: str, returncode: int, python: tuple[bytes, bytes], rust: tuple[bytes, bytes]) -> tuple[list, list, list[str]]:
    """하네스 설정 반영 묶음의 출력 — ([Python 표준 출력, 오류], [Rust 표준 출력, 오류], 적용한 규칙). 갱신 단계는 갱신 묶음의 출력 규칙
    (`update_outputs`), add-harness 단계는 설치 묶음의 출력 규칙(`import_outputs`)을 먼저 건다(새 규칙이 아니다, 그 명령의 반영 밖 줄).
    현황(`status`) 단계의 표준 출력은 `conf.ctx_budget` 만 맞댄다(이 묶음의 대상. 나머지 칸은 R3-06·R6-03 묶음이 본다). '명령 표기':
    Python 글의 `` `pm_config.py apply` `` 와 현황 error 사유의 두 꼴(`_ctx_status_notation`)."""
    applied: set[str] = set()
    python = _python_line_endings(python, applied)
    group = {"update": update_outputs, "add-harness": import_outputs}.get(_harness_ctx_kind(step))
    if group is not None:
        python_out, python_err, rust_out, rust_err, group_rules = group(returncode, python, rust)
        python, rust = (python_out, python_err), (rust_out, rust_err)
        applied.update(group_rules)
    python_texts = [_text(python[0]), _text(python[1])]
    for index, text in enumerate(python_texts):
        for old, new in _HARNESS_CTX_NOTATIONS:
            if old in text:
                applied.add(RULE_COMMAND_NOTATION)
                text = text.replace(old, new)
        python_texts[index] = text
    rust_texts = [_text(rust[0]), _text(rust[1])]
    if " status " in f" {step} ":
        documents = []
        for text in (python_texts[0], rust_texts[0]):
            try:
                document = json.loads(text)
            except ValueError:
                documents.append(text)
                continue
            conf = document.get("conf") if isinstance(document, dict) else None
            documents.append(normalized_applied_at(conf.get("ctx_budget")) if isinstance(conf, dict) else text)
        if _ctx_status_notation(documents[0]):
            applied.add(RULE_COMMAND_NOTATION)
        python_texts[0], rust_texts[0] = documents
    return python_texts, rust_texts, [name for name in RULE_NAMES if name in applied]


def harness_ctx_calls(step: str, python_calls: list, rust_calls: list) -> tuple[list, list[str]]:
    """'갱신 조회 한 번'(D2): 갱신 단계에서 Python 가짜 하네스 호출이 Rust 호출을 그대로 두 번 이은 것일 때만 Python 쪽을 한 벌로."""
    if _harness_ctx_kind(step) == "update" and rust_calls and python_calls == rust_calls + rust_calls:
        return list(rust_calls), [RULE_UPDATE_QUERY_ONCE]
    return python_calls, []


def harness_ctx_state(step: str, python_state: dict, rust_state: dict, rust_before: dict, python_stdout: bytes, rust_stdout: bytes
                      ) -> tuple[dict, dict, list[str]]:
    """하네스 설정 반영 묶음의 끝 상태 — 갱신 단계의 local.conf 에만 갱신 묶음의 '판 기록'(`update_tree`)을 건다. 그 밖은 그대로."""
    if _harness_ctx_kind(step) != "update":
        return python_state, rust_state, []
    keep = lambda state: {_UPDATE_CONF: state[_UPDATE_CONF]} if _UPDATE_CONF in state else {}  # noqa: E731
    python_conf, rust_conf, applied = update_tree(keep(python_state), keep(rust_state), keep(rust_before), python_stdout, rust_stdout)
    return {**python_state, **python_conf}, {**rust_state, **rust_conf}, applied


def harness_ctx_self_check_cases() -> list:
    """하네스 설정 반영 규칙의 자체 시험 쌍(맞는 쌍과 조건 하나씩 어긋난 쌍)."""
    notice = "실행 파일을 설치한 뒤 `pm_config.py apply` 를 다시 실행하십시오.\n"
    status = lambda reason, at: json.dumps({"schema": 2, "conf": {"ctx_budget": {  # noqa: E731
        "claude": {"status": "ok", "applied_at": at}, "codex": {"status": "error", "reason": reason}}}}).encode()
    call = {"harness": "codex", "args": ["app-server", "--stdio"]}
    return [
        (harness_ctx_outputs("config apply", 0, (b"", notice.encode()), (b"", b""))[0][1], notice.replace("pm_config.py apply", "pm config apply")),
        (harness_ctx_outputs("config apply", 0, (b"", notice.encode()), (b"", b""))[2], [RULE_COMMAND_NOTATION]),
        # 백틱 없는 꼴은 그대로다.
        (harness_ctx_outputs("config apply", 0, (b"pm_config.py apply\n", b""), (b"", b""))[0][0], "pm_config.py apply\n"),
        # 현황은 ctx_budget 만, applied_at(ISO 꼴)은 두 쪽 모두 자리 표시, 사유의 명령 표기는 Python 쪽만.
        (harness_ctx_outputs("config status --json", 0, (status("`pm_config.py apply`", "2026-12-15T00:00:00+00:00"), b""),
                             (status("`pm config apply`", "2026-12-15T00:00:09+00:00"), b"")),
         ([{"claude": {"status": "ok", "applied_at": _APPLIED_AT_MARK}, "codex": {"status": "error", "reason": "`pm config apply`"}}, ""],
          [{"claude": {"status": "ok", "applied_at": _APPLIED_AT_MARK}, "codex": {"status": "error", "reason": "`pm config apply`"}}, ""],
          [RULE_COMMAND_NOTATION])),
        # ISO 꼴이 아닌 applied_at 은 그대로다.
        (normalized_applied_at({"applied_at": "어제"}), {"applied_at": "어제"}),
        # 갱신 단계는 갱신 묶음 규칙을 먼저 건다('판 기록'), 갱신이 아니면 걸지 않는다.
        (harness_ctx_outputs("update", 0, ("✓ local.conf upstream.rev baseline 갱신 x\n".encode(), b""), (b"", b""))[2], [RULE_REVISION_RECORD]),
        (harness_ctx_outputs("config apply", 0, ("✓ local.conf upstream.rev baseline 갱신 x\n".encode(), b""), (b"", b""))[2], []),
        (harness_ctx_state("update", {_UPDATE_CONF: "a=1\nupstream.rev=x\n"}, {_UPDATE_CONF: "a=1\n"}, {_UPDATE_CONF: "a=1\n"}, b"", b""),
         ({_UPDATE_CONF: "a=1\n"}, {_UPDATE_CONF: "a=1\n"}, [RULE_REVISION_RECORD])),
        (harness_ctx_state("config apply", {_UPDATE_CONF: "upstream.rev=x\n"}, {}, {}, b"", b"")[0], {_UPDATE_CONF: "upstream.rev=x\n"}),
        (harness_ctx_calls("update", [call, call], [call]), ([call], [RULE_UPDATE_QUERY_ONCE])),
        (harness_ctx_calls("config update --dry-run", [call, call], [call])[1], [RULE_UPDATE_QUERY_ONCE]),
        # 갱신이 아니거나, 세 벌이거나, Rust 호출이 없으면 맞추지 않는다.
        (harness_ctx_calls("config apply", [call, call], [call]), ([call, call], [])),
        (harness_ctx_calls("update", [call, call, call], [call]), ([call, call, call], [])),
        (harness_ctx_calls("update", [], []), ([], [])),
    ]


# 실행 파일 배포 묶음(R6-07 설계 20장).
_DIST_RELEASE_LINE = "release: "
_DIST_SIDECAR_HEAD = "[경고] 보호 브랜치 훅 sidecar 를 증거 계약으로 (재)설치하지 못했다: "
_DIST_SIDECAR_FOLLOW = "  → 재실행(멱등): pm-config repo add "


def dist_outputs(argv: list[str], python: tuple[bytes, bytes], rust: tuple[bytes, bytes]
                 ) -> tuple[bytes, bytes, bytes, bytes, list[str]]:
    """실행 파일 배포 묶음의 출력 규칙 — (Python 표준 출력, Python 표준 오류, Rust 표준 출력, Rust 표준 오류, 적용한 규칙).

    '판 기록'(D7): `upstream show` 의 Rust 표준 출력 마지막 줄이 `release: ` 로 시작하면 그 줄 하나를 지운다. '미룬 훅 세트 검사'(7단계,
    D6): `upstream set` 의 Python 표준 오류에서 보호 훅 sidecar 다시 설치 경고 줄과 바로 뒤 `  → 재실행` 줄을 함께 지운다(둘 중 하나만
    있으면 지우지 않는다)."""
    applied: list[str] = []
    python = _python_line_endings(python, applied)
    python_error, rust_text = _text(python[1]), _text(rust[0])
    if argv[:3] == ["config", "upstream", "show"]:
        lines = rust_text.splitlines(keepends=True)
        if lines and lines[-1].startswith(_DIST_RELEASE_LINE):
            rust_text = "".join(lines[:-1])
            applied.append(RULE_REVISION_RECORD)
    if argv[:3] == ["config", "upstream", "set"]:
        lines = python_error.splitlines(keepends=True)
        kept, index = [], 0
        while index < len(lines):
            if (lines[index].startswith(_DIST_SIDECAR_HEAD) and index + 1 < len(lines)
                    and lines[index + 1].startswith(_DIST_SIDECAR_FOLLOW)):
                applied.append(RULE_DEFERRED_HOOK_CHECK)
                index += 2
                continue
            kept.append(lines[index])
            index += 1
        python_error = "".join(kept)
    return python[0], python_error.encode("utf-8"), rust_text.encode("utf-8"), rust[1], applied


def dist_self_check_cases() -> list:
    """실행 파일 배포 규칙의 자체 시험 쌍(규칙마다 맞는 쌍과 하나씩 어긋난 쌍)."""
    show, set_ = ["config", "upstream", "show"], ["config", "upstream", "set", "/x"]
    head = "upstream: /u  (path)\n".encode()
    release = (head.decode() + "release: (없음)\n").encode()
    sidecar = (_DIST_SIDECAR_HEAD + "home — x\n" + _DIST_SIDECAR_FOLLOW + "home\n").encode()
    return [
        (dist_outputs(show, (head, b""), (release, b"")), (head, b"", head, b"", [RULE_REVISION_RECORD])),
        # `set` 에서는 release 줄을 지우지 않는다. 마지막 줄이 아니면 지우지 않는다.
        (dist_outputs(set_, (head, b""), (release, b""))[2], release),
        (dist_outputs(show, (b"", b""), ("release: x\n뒤\n".encode(), b""))[2], "release: x\n뒤\n".encode()),
        (dist_outputs(set_, (b"", sidecar), (b"", b"")), (b"", b"", b"", b"", [RULE_DEFERRED_HOOK_CHECK])),
        # 뒤 줄이 없으면, `show` 이면, Rust 쪽이면 지우지 않는다.
        (dist_outputs(set_, (b"", sidecar.splitlines(True)[0]), (b"", b""))[1], sidecar.splitlines(True)[0]),
        (dist_outputs(show, (b"", sidecar), (b"", b""))[1], sidecar),
        (dist_outputs(set_, (b"", b""), (b"", sidecar))[3], sidecar),
    ]


if __name__ == "__main__":
    # 규칙 자체 시험만 돈다(장치 전체는 `twoway.py`).
    print(f"규칙 자체 시험: {self_check()}쌍")
