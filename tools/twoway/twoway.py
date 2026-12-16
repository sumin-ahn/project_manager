"""두 판 대조 장치 — 같은 홈에서 Python 판 `board.py` 와 Rust 판 `pm board` 를 실행해 비교한다.

사용: python3 tools/twoway/twoway.py [--work <없는 폴더>] [--real-home <PM 홈>]

1. 저장소 뿌리에서 `cargo build --release --locked --bins --examples` 로 Rust 판을 만든다.
2. 작업 폴더 안에 홈을 만든다: 생성 홈 A(보드 폴더 그대로), 생성 홈 B(보드 git 분리), B 위에 상태를
   덧씌운 합성 홈 S, `--real-home` 을 주면 그 PM 홈의 `.project_manager` 사본.
3. 홈마다 `cases/stage2.json` 의 사례를 두 판으로 실행해 종료 코드·표준 출력·표준 오류를 비교하고,
   보드 폴더의 머리말 왕복 결과 트리(원본과 줄 끝을 CRLF 로 바꾼 사본)와 대여 기록 읽기 결과 글을 비교한다.
   사례 묶음: 목록·조회, 인자, 홈(현재 폴더를 바꿔 Rust 판의 홈 찾기를 본다), 닫힌 표준 출력, Windows 에서만
   PowerShell 5.1 받아 가기(생성 홈 A·B·S), 소유 홈(생성 홈의 연결 작업 폴더와 공용 저장소 작업 폴더에서 소유 PM 홈
   해석을 본다)과 소유 홈 거절 자리 3개. A 의 사례가 모두 끝난 뒤 대소문자만 다른 접두 ID 티켓을 더해 목록 줄
   순서를 한 번 더 본다(Windows 의 Path 정렬은 대소문자를 접는다).
4. A 를 만든 직후 설치 결과에 Rust 쪽 경로가 없는지 확인한다(출하 확인).
5. 홈마다 기록 다시 쓰기(대여 기록·할 일 문서를 두 판이 읽어 그대로 다시 쓴 바이트)를, 생성 홈 비교 뒤 한 번 시계(TZ 값 7개의
   현지 시각·현지 날짜)를 비교한다(둘 다 명령이 아닌 사례).
6. 쓰는 명령(`board_cmd_cases.py`): 명령 드라이버(`board_cmd_drive.py`, Rust 예제 `pm_drive`)로 시나리오 1~6(A·B·원격 없는
   홈), 세션 환경 변수 조합(A), S 거절, board git 동기 사례 38개(B 차례), 실제 홈 사본의 쓰는 명령 7단계(안전 조건 넷을
   확인한 뒤)를 돌려 단계마다 출력·파일 트리·board git 커밋·원격 참조를 맞댄다. 홈마다 `tier-signals` 읽기 사례를 더하고,
   엔진 tools 아래 `.py` 전부의 import 읽기(Python `ast` 기준 함수와 Rust 예제 `py_imports`)를 한 번 맞댄다.
7. 위임·리뷰·회귀 기록(`drecords_write.py`, Rust 예제 `drecords_write`): 기록 쓰기, git 관측, 두 판 동시 쓰기, 기록 다시 쓰기
   사례 넷을 슬롯 작업 뒤 한 번 돈다(uuid·pid·사본 홈 뿌리만 가린다).
7. lint(T-1117): 홈마다 읽기 사례 묶음 `lint`, 시나리오 2·실제 홈 쓰기 끝의 `refresh` 단계, 생성 홈 A·B 의 손상 묶음(`lint_cases.py`,
   표 12-2 종류가 Python 출력에 모두 있어야 한다), `rglob` 순서 사례(Rust 예제 `rglob_order`)를 맞댄다.

알려진 차이 규칙은 `rules.py` 에만 있다. 종료 코드 0 은 사례 1개 이상, 설명 안 된 차이 0, 출하 확인
통과일 때뿐이다. 홈마다 명령이 아닌 사례(`NON_COMMAND_CASES`: 머리말 왕복, 머리말 왕복(CRLF), 설정·등록부 읽기,
대여 기록 읽기)도 사례로 세지만, 사례 파일의 명령 사례가 0건이면 종료 코드는 1 이다.
사례 파일의 사례 목록 가운데 빈 것이 있으면 비교를 시작하지 않고, 사례를 0건 만든 묶음이 있으면 끝에 종료 코드 1 이다.
장치가 띄우는 프로세스는 작업 폴더 안 git 설정과 `GIT_CEILING_DIRECTORIES=<작업 폴더>` 로 돌고, PATH 맨 앞의
가짜 claude·codex·opencode(하네스 설정 반영의 모델 한도 조회에 답하고 그 밖은 rc 91, `protocol_fake.py`), 작업 폴더 안 빈
`XDG_CONFIG_HOME`, 모델 캐시 한 행을 둔 `CODEX_HOME=<작업 폴더>/codex-home` 을 쓴다. PATH 에서 실제 하네스가 든 폴더는 뺀다. 물려받은
하네스 세션 변수(`CLAUDE`·`CODEX`·`OPENCODE` 로 시작하는 변수와 `AI_AGENT`)은 지운다. 원본 PM 홈에는 쓰지 않으며
실제 하네스, 사용자 하네스 설정 폴더, 네트워크를 쓰지 않는다.
"""
import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

import board_cmd_cases
import bootstrap
import delegate_run_cases
import delegate_sub_cases
import dexec_drive
import import_cases
import dprep_drive
import engine_pin
import finrec_cases
import close_cases
import githooks
import lint_cases
import board_sub_cases
import py_imports_reference
import real_copy_safety_check
import reviewer_cmd_cases
import reviewer_drive
import rules
import handoff
import harness_ctx_cases
import protocol_fake
import logadr
import hook_cases
import hook_channel_cases
import stage3
import stage6_adapter
import stage6_dist
import stage6_install
import update

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage2.json"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{EXECUTABLE_SUFFIX}"
RUST_FM_ROUNDTRIP = REPO_ROOT / "target" / "release" / "examples" / f"fm_roundtrip{EXECUTABLE_SUFFIX}"
RUST_REVIEW_RECORDS = REPO_ROOT / "target" / "release" / "examples" / f"review_records{EXECUTABLE_SUFFIX}"
RUST_REVIEW_STATE_RECORDS = REPO_ROOT / "target" / "release" / "examples" / f"review_state_records{EXECUTABLE_SUFFIX}"
RUST_LEASE_READ = REPO_ROOT / "target" / "release" / "examples" / f"lease_read{EXECUTABLE_SUFFIX}"
RUST_RECORD_REWRITE = REPO_ROOT / "target" / "release" / "examples" / f"record_rewrite{EXECUTABLE_SUFFIX}"
RUST_SHIPCORE_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"shipcore_drive{EXECUTABLE_SUFFIX}"
RUST_CLOCK_READ = REPO_ROOT / "target" / "release" / "examples" / f"clock_read{EXECUTABLE_SUFFIX}"
RUST_PY_IMPORTS = REPO_ROOT / "target" / "release" / "examples" / f"py_imports{EXECUTABLE_SUFFIX}"
RUST_DOC_FRESHNESS = REPO_ROOT / "target" / "release" / "examples" / f"doc_freshness{EXECUTABLE_SUFFIX}"
RUST_SLOT_OPS = stage3.RUST_SLOT_OPS
RUST_BODY_LINT_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"body_lint_drive{EXECUTABLE_SUFFIX}"
RUST_RGLOB_ORDER = REPO_ROOT / "target" / "release" / "examples" / f"rglob_order{EXECUTABLE_SUFFIX}"
RUST_DEXEC_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"dexec_drive{EXECUTABLE_SUFFIX}"
RUST_REVIEWER_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"reviewer_drive{EXECUTABLE_SUFFIX}"
RUST_DPREP_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"dprep_drive{EXECUTABLE_SUFFIX}"
RUST_GUARD_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"guard_drive{EXECUTABLE_SUFFIX}"
RUST_FAKE_HARNESS = REPO_ROOT / "target" / "release" / "examples" / f"fake_harness{EXECUTABLE_SUFFIX}"
RUST_FINREC_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"finrec_drive{EXECUTABLE_SUFFIX}"
RUST_CHANNEL_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"channel_drive{EXECUTABLE_SUFFIX}"
RUST_HOOK_CHANNEL_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"hook_channel_drive{EXECUTABLE_SUFFIX}"

# 장치가 띄우는 프로세스에 물려주지 않는 Python 표준 입출력 인코딩 변수. PYTHONIOENCODING 은 UTF-8 모드보다 앞선다.
INHERITED_STDIO_ENCODING_VARIABLES = ("PYTHONIOENCODING", "PYTHONLEGACYWINDOWSSTDIO")

# 저장소에서 Rust 쪽으로 치는 경로(출하 확인 대상).
RUST_SIDE_FILES = ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".github/workflows/rust.yml")
RUST_SIDE_DIRS = ("crates/", "tools/twoway/")

FAKE_HARNESS_COMMANDS = ("claude", "codex", "opencode")
# 실제 하네스가 든 폴더를 PATH 에서 찾는 이름(확장자 없는 꼴과 Windows 확장자 꼴).
HARNESS_EXTENSIONS = ("", ".exe", ".cmd", ".bat", ".ps1")

GIT_CONFIG_KEY_MISSING = 1
SESSION_VARIABLES = ("PM_SESSION_NAME", "CLAUDE_SESSION_NAME")
# 하네스 세션 변수(초안 P7) — 대조 대상 프로세스에 넘기지 않는다.
HARNESS_SESSION_PREFIXES = ("CLAUDE", "CODEX", "OPENCODE")
HARNESS_AGENT_MARKER = "AI_AGENT"
GIT_CONFIG_TEXT = (
    "[user]\n\tname = synth\n\temail = synth@example.com\n"
    "[init]\n\tdefaultBranch = main\n"
    "[core]\n\tlongpaths = true\n"
    "[protocol \"file\"]\n\tallow = always\n"
)
TASK_NAME = "t1"
CODE_REPO_NAME = "code"
CODE_SLOT = "work/code_1"
CLUSTER_NAME = "gen"
TICKET_TITLES = ("열린 티켓 하나", "잡을 티켓", "막을 티켓", "잡아 둘 티켓", "버릴 티켓", "남겨 둘 티켓")
TICKET_TAGS = "a,2026"
TICKET_TOUCHES = "x.py"
STATE_REASON = "대조 상태"
OTHER_USER_CLAIM = "bob@example.com/other"
DONE_COMPLETED_AT = "'2026-01-02T00:00:00+00:00'"
# 명령이 아닌 사례(홈마다 1건) 이름. 사례 수 판정의 명령 사례에서 빠진다. 사례 이름 옆에서 등록한다.
NON_COMMAND_CASES: set[str] = set()
ROUNDTRIP_CASE = "머리말 왕복"
NON_COMMAND_CASES.add(ROUNDTRIP_CASE)
ROUNDTRIP_CRLF_CASE = "머리말 왕복(CRLF)"
NON_COMMAND_CASES.add(ROUNDTRIP_CRLF_CASE)
# PowerShell 이 받아 가는 사례에서 지우는 환경 변수(Python 판이 UTF-8 로 쓰게 만드는 값).
PYTHON_UTF8_VARIABLES = ("PYTHONUTF8", "PYTHONIOENCODING")
ENGINE_FOLDER = Path(".project_manager") / "tools" / "pm_engine"
POWERSHELL_SCRIPT = (
    "$all = & {command} 2>&1; $rc = $LASTEXITCODE; "
    "$o = @($all | Where-Object {{ $_ -isnot [System.Management.Automation.ErrorRecord] }} | ForEach-Object {{ \"$_\" }}); "
    "$e = @($all | Where-Object {{ $_ -is [System.Management.Automation.ErrorRecord] }} | ForEach-Object {{ $_.ToString() }}); "
    "$o | Out-File -Encoding utf8 {stdout_file}; $e | Out-File -Encoding utf8 {stderr_file}; exit $rc"
)
TICKET_STATUS_DIRS = ("open", "claimed", "blocked", "done", "discarded", ".drafts")
TICKET_ID_RE = re.compile(r"^(T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+))(?=-|\.md$)")
DRAFT_BODY = (
    "\n# {title}\n\n## 목표\n생성 홈 상태 확인용 티켓.\n\n## 인터페이스\n없음.\n\n## 결정\n없음.\n\n"
    "## 설계\n해당 없음.\n\n## 완료 조건 (Definition of Done)\n- [ ] 상태가 보인다\n\n## 참고\n- 없음\n\n## 메모\n없음.\n"
)
# 합성 홈에 커밋하지 않고 두는 손상 파일 (상태 폴더 기준 상대 경로, 내용).
SYNTH_DAMAGED_FILES = (
    ("open/T-9001-broken.md", '---\nid: T-9001\ntitle: "깨진: 머리말\n---\n본문\n'),
    ("open/T-9002-list-fm.md", "---\n- 목록\n- 머리말\n---\n본문\n"),
    ("open/T-9003-001-prefixed.md", "---\nid: T-9003-001\ntitle: prefixed 와 legacy 번호 겹침\nstatus: open\ntags: [2026, x]\n---\n본문\n"),
    (".drafts/T-9004-draft.md", "---\nid: T-9004\ntitle: 초안\nstatus: open\n---\n초안 본문\n"),
    ("blocked/T-9005-legacy-noid.md", "---\ntitle: id 없는 옛 티켓\nstatus: open\nclaimed_by: pm\n---\n본문\r\n둘째 줄\r\n"),
)


class Comparison:
    """홈별 사례 결과와 합계."""

    def __init__(self, report_dir: Path):
        self.report_dir = report_dir
        self.rows: list[dict] = []
        self.homes: list[str] = []
        self.shipping_ok = True
        # PowerShell 받아 가기 합계(Python 판 기준): 사례, 표준 출력 줄, 표준 오류 줄.
        self.powershell = {"cases": 0, "stdout_lines": 0, "stderr_lines": 0}
        # 사례를 0건 만든 사례 묶음("홈 이름: 묶음 이름"). 하나라도 있으면 종료 코드 1 이다.
        self.empty_groups: list[str] = []

    def require_cases(self, home: str, group: str, count: int) -> None:
        if count == 0:
            self.empty_groups.append(f"{home}: {group}")
            sys.stderr.write(f"[twoway] 사례 0건인 묶음: {home}: {group}\n")

    def add(self, row: dict, outputs: tuple[bytes, bytes, bytes, bytes] | None) -> None:
        if row["verdict"] != "같음" and outputs is not None:
            slug = f"{len(self.rows):04d}-{row['home']}-" + re.sub(r"[^A-Za-z0-9_.-]+", "_", row["case"])[:80]
            for suffix, data in zip(("py.out", "py.err", "rs.out", "rs.err"), outputs):
                (self.report_dir / f"{slug}.{suffix}").write_bytes(data)
            row["files"] = slug
        if row["verdict"] == "설명 안 된 차이":
            print(f"  설명 안 된 차이: [{row['home']}] {row['case']} {row.get('detail', '')}")
        self.rows.append(row)

    def count(self, verdict: str) -> int:
        return sum(row["verdict"] == verdict for row in self.rows)

    def known_by_rule(self) -> dict[str, int]:
        counts = {name: 0 for name in rules.RULE_NAMES}
        for row in self.rows:
            for name in row.get("rules", ()):
                counts[name] += 1
        return counts

    def exit_code(self) -> int:
        command_cases = sum(row["case"] not in NON_COMMAND_CASES for row in self.rows)
        ok = (command_cases > 0 and not self.empty_groups and self.count("설명 안 된 차이") == 0
              and self.shipping_ok)
        return 0 if ok else 1


def isolated_environment(work: Path) -> dict[str, str]:
    """장치가 띄우는 모든 프로세스의 환경. 사용자·시스템 git 설정과 작업 폴더 위의 저장소를 읽지 않는다."""
    config = work / "gitconfig"
    config.write_text(GIT_CONFIG_TEXT, encoding="utf-8", newline="\n")
    environment = {
        key: value for key, value in os.environ.items() if not key.startswith("GIT_") and key not in SESSION_VARIABLES
    }
    for name in [key for key in environment if key.startswith(HARNESS_SESSION_PREFIXES) or key == HARNESS_AGENT_MARKER]:
        environment.pop(name)
    for name in INHERITED_STDIO_ENCODING_VARIABLES:
        environment.pop(name, None)
    opencode_global_config = work / "xdg-config-home"
    opencode_global_config.mkdir()
    codex_home = work / "codex-home"
    codex_home.mkdir()
    (codex_home / "models_cache.json").write_text(json.dumps(protocol_fake.CODEX_MODEL_CACHE), encoding="utf-8", newline="\n")
    environment.update(
        GIT_CONFIG_GLOBAL=str(config),
        GIT_CONFIG_NOSYSTEM="1",
        GIT_CEILING_DIRECTORIES=str(work),
        PYTHONUTF8="1",
        PM_NONINTERACTIVE="1",
        # 하네스 자리에 모델 한도 조회에만 답하는 가짜를 먼저 두고(실제 하네스가 든 폴더는 뺀다), opencode 전역 설정은 빈 폴더,
        # Codex 모델 캐시는 작업 폴더 안 한 행으로 둔다(사용자 `~/.codex` 를 읽지 않는다).
        PATH=os.pathsep.join([str(protocol_fake.install(work / "harness-bin")), *harness_free_path(environment.get("PATH", ""))]),
        XDG_CONFIG_HOME=str(opencode_global_config),
        CODEX_HOME=str(codex_home),
    )
    return environment


def harness_free_path(path: str) -> list[str]:
    """PATH 글에서 실제 하네스(claude·codex·opencode) 실행 파일이 든 폴더를 뺀 항목들."""
    return [entry for entry in path.split(os.pathsep) if entry and not any(
        (Path(entry) / f"{name}{extension}").exists() for name in FAKE_HARNESS_COMMANDS for extension in HARNESS_EXTENSIONS)]


def raise_command_failure(argv: list[str], cwd: Path, completed: subprocess.CompletedProcess) -> None:
    sys.stderr.write(f"[twoway] 명령 실패 rc={completed.returncode}: {argv} (cwd={cwd})\n")
    sys.stderr.write(completed.stdout.decode("utf-8", "replace"))
    sys.stderr.write(completed.stderr.decode("utf-8", "replace"))
    raise subprocess.CalledProcessError(completed.returncode, argv, completed.stdout, completed.stderr)


def run_checked(argv: list[str], cwd: Path, environment: dict[str, str]) -> str:
    """홈 만들기 명령. 실패하면 출력을 표준 오류에 남기고 그 자리에서 예외로 끝난다."""
    completed = subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise_command_failure(argv, cwd, completed)
    return completed.stdout.decode("utf-8", "replace")


def git_config_value(config_file: Path, key: str, work: Path, environment: dict[str, str]) -> str | None:
    """설정 파일 하나에서 키 값을 읽는다. rc 0 은 값, rc 1 은 키 없음, 그 밖의 rc 는 그 자리에서 실패로 끝난다."""
    argv = ["git", "config", "--file", str(config_file), "--get", key]
    completed = subprocess.run(argv, cwd=work, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode == GIT_CONFIG_KEY_MISSING:
        return None
    if completed.returncode != 0:
        raise_command_failure(argv, work, completed)
    return completed.stdout.decode("utf-8", "replace").strip()


def engine_tool(home: Path, name: str) -> str:
    return str(home / ".project_manager" / "tools" / name)


def build_rust() -> None:
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "--bins", "--examples"], cwd=REPO_ROOT, check=True,
        stdin=subprocess.DEVNULL,
    )
    for executable in (RUST_PM, RUST_FM_ROUNDTRIP, RUST_LEASE_READ, RUST_RECORD_REWRITE, RUST_CLOCK_READ,
                       board_cmd_cases.RUST_DRIVER, RUST_PY_IMPORTS, RUST_DOC_FRESHNESS, RUST_SLOT_OPS, RUST_BODY_LINT_DRIVE,
                       RUST_DRECORDS_WRITE, RUST_RGLOB_ORDER, RUST_DEXEC_DRIVE, RUST_SHIPCORE_DRIVE, RUST_REVIEWER_DRIVE, RUST_DPREP_DRIVE,
                       RUST_GUARD_DRIVE, RUST_FAKE_HARNESS, RUST_FINREC_DRIVE, RUST_CHANNEL_DRIVE,
                       RUST_HOOK_CHANNEL_DRIVE):
        if not executable.is_file():
            raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {executable}")


def tickets_dir(home: Path) -> Path:
    board_tickets = home / ".project_manager" / "board" / "tickets"
    wiki_tickets = home / ".project_manager" / "wiki" / "tickets"
    if board_tickets.is_dir():
        return board_tickets
    if wiki_tickets.is_dir():
        return wiki_tickets
    raise RuntimeError(f"보드 자리를 찾지 못했습니다(두 자리 모두 없음): {board_tickets}, {wiki_tickets}")


def board_dir(home: Path) -> Path:
    return tickets_dir(home).parent if (home / ".project_manager" / "board" / "tickets").is_dir() else tickets_dir(home)


def ticket_ids(home: Path) -> list[tuple[str, str]]:
    found = []
    for status in TICKET_STATUS_DIRS:
        for path in sorted((tickets_dir(home) / status).glob("T-*.md")):
            match = TICKET_ID_RE.match(path.name)
            if match:
                found.append((status, match.group(1)))
    return found


def make_code_repository(work: Path, name: str, environment: dict[str, str]) -> Path:
    bare = work / f"{name}-code.git"
    source = work / f"{name}-code-src"
    run_checked(["git", "init", "-q", "--bare", str(bare)], work, environment)
    run_checked(["git", "init", "-q", str(source)], work, environment)
    run_checked(["git", "commit", "-q", "--allow-empty", "-m", "init"], source, environment)
    run_checked(["git", "push", "-q", str(bare), "HEAD:main"], source, environment)
    return bare


def register_code_slot(home: Path, bare: Path, environment: dict[str, str]) -> None:
    config = [sys.executable, engine_tool(home, "pm_config.py")]
    run_checked(["git", "add", "-A"], home, environment)
    run_checked(["git", "commit", "-q", "-m", "생성 홈"], home, environment)
    run_checked([*config, "repo", "add", CODE_REPO_NAME, "--git", str(bare)], home, environment)
    run_checked([*config, "worktree", "add", CODE_REPO_NAME, "--user-ack", CODE_REPO_NAME], home, environment)
    run_checked([*config, "task", "new", TASK_NAME], home, environment)
    run_checked([*config, "alloc", CODE_REPO_NAME, "--task", TASK_NAME], home, environment)
    run_checked([*config, "task", "branch", TASK_NAME, CODE_SLOT, TASK_NAME, "--from", "main"], home, environment)


def issue_tickets(home: Path, environment: dict[str, str]) -> list[str]:
    """`board.py new` 를 제목 수만큼 돌리고 발행 순서대로 ID 를 돌려준다."""
    issued: list[str] = []
    for title in TICKET_TITLES:
        before = {ticket_id for _, ticket_id in ticket_ids(home)}
        run_checked(
            [sys.executable, engine_tool(home, "board.py"), "new", title, "--task", TASK_NAME, "--tag", TICKET_TAGS,
             "--touches", TICKET_TOUCHES],
            home, environment,
        )
        added = sorted({ticket_id for _, ticket_id in ticket_ids(home)} - before)
        if len(added) != 1:
            raise RuntimeError(f"`new {title}` 뒤 새 티켓이 1개가 아닙니다: {added}")
        issued.append(added[0])
    return issued


def apply_states(home: Path, issued: list[str], environment: dict[str, str]) -> None:
    """open 2, claimed 2, blocked 1, discarded 1 과 tier 하나를 만든다.

    라운드 파일은 만들지 않는다. 발행한 티켓마다 묶음 기록이 라운드 순서를 갖고 있어 `section-add` 가 거절된다.
    """
    board = [sys.executable, engine_tool(home, "board.py")]
    run_checked([*board, "claim", issued[1], "--task", TASK_NAME], home, environment)
    run_checked([*board, "block", issued[2], "--reason", STATE_REASON, "--task", TASK_NAME], home, environment)
    run_checked([*board, "claim", issued[3], "--task", TASK_NAME], home, environment)
    run_checked([*board, "discard", issued[4], "dropped", "--reason", STATE_REASON, "--task", TASK_NAME], home, environment)
    run_checked([*board, "tier", issued[1], "hard"], home, environment)


def make_home_a(work: Path, environment: dict[str, str]) -> tuple[Path, list[str]]:
    home = work / "A"
    run_checked(
        [sys.executable, engine_tool(REPO_ROOT, "pm_import.py"), "--new", str(home), "--harness", "all",
         "--from", str(REPO_ROOT)],
        work, environment,
    )
    engine_pin.write_engine_pin(home)
    engine_pin.drop_drift_baseline(home)
    register_code_slot(home, make_code_repository(work, "A", environment), environment)
    issued = issue_tickets(home, environment)
    apply_states(home, issued, environment)
    return home, issued


def fill_draft_bodies(home: Path, issued: list[str], titles: tuple[str, ...]) -> None:
    """초안의 머리말은 두고 본문만 채운다(promote 가 본문 미충전 초안을 거절한다)."""
    drafts = tickets_dir(home) / ".drafts"
    for ticket_id, title in zip(issued, titles):
        (path,) = sorted(drafts.glob(f"{ticket_id}-*.md"))
        head, separator, _ = path.read_text(encoding="utf-8").partition("\n---\n")
        if not separator:
            raise RuntimeError(f"초안 머리말 끝을 찾지 못했습니다: {path}")
        path.write_text(head + separator + DRAFT_BODY.format(title=title), encoding="utf-8", newline="\n")


def make_home_b(work: Path, environment: dict[str, str]) -> tuple[Path, list[str]]:
    home = work / "B"
    board_remote = work / "B-board.git"
    run_checked(["git", "init", "-q", "--bare", str(board_remote)], work, environment)
    run_checked(
        [sys.executable, engine_tool(REPO_ROOT, "pm_import.py"), "--new", str(home), "--harness", "codex",
         "--from", str(REPO_ROOT), "--board-submodule", "--board-remote", str(board_remote)],
        work, environment,
    )
    engine_pin.write_engine_pin(home)
    engine_pin.drop_drift_baseline(home)
    register_code_slot(home, make_code_repository(work, "B", environment), environment)
    issued = issue_tickets(home, environment)
    fill_draft_bodies(home, issued, TICKET_TITLES)
    board = [sys.executable, engine_tool(home, "board.py")]
    run_checked([*board, "cluster", "new", CLUSTER_NAME, "--tickets", ",".join(issued), "--task", TASK_NAME],
                home, environment)
    for ticket_id in issued:
        run_checked([*board, "promote", ticket_id], home, environment)
    apply_states(home, issued, environment)
    return home, issued


def replace_frontmatter_line(path: Path, key: str, value: str) -> None:
    text = path.read_text(encoding="utf-8")
    pattern = re.compile(rf"^{re.escape(key)}: .*$", re.M)
    new_text, replaced = pattern.subn(f"{key}: {value}", text, count=1)
    if replaced != 1:
        raise RuntimeError(f"머리말 `{key}` 줄을 찾지 못했습니다: {path}")
    path.write_bytes(new_text.encode("utf-8"))


def overlay_synthetic_state(home: Path, issued: list[str], environment: dict[str, str]) -> None:
    """B 위에 끝난 티켓·다른 사용자 claim(보드 git 커밋, 원격보다 1 앞섬)과 커밋하지 않는 손상 파일을 덧씌운다."""
    board = board_dir(home)
    tickets = tickets_dir(home)
    (claimed_path,) = sorted((tickets / "claimed").glob(f"{issued[3]}-*.md"))
    done_relative = f"{tickets.name}/done/{claimed_path.name}"
    run_checked(["git", "mv", f"{tickets.name}/claimed/{claimed_path.name}", done_relative], board, environment)
    done_path = board / done_relative
    replace_frontmatter_line(done_path, "status", "done")
    replace_frontmatter_line(done_path, "completed_at", DONE_COMPLETED_AT)
    (other_claim,) = sorted((tickets / "claimed").glob(f"{issued[1]}-*.md"))
    replace_frontmatter_line(other_claim, "claimed_by", OTHER_USER_CLAIM)
    run_checked(["git", "add", "-A", tickets.name], board, environment)
    run_checked(["git", "commit", "-q", "-m", "synth: 상태"], board, environment)
    for relative, content in SYNTH_DAMAGED_FILES:
        target = tickets / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content.encode("utf-8"))
    bad_round = tickets / "rounds" / issued[0] / "1-developer.md"
    bad_round.parent.mkdir(parents=True, exist_ok=True)
    bad_round.write_bytes(b"x\n")
    overlay_round_files(home, issued)
    overlay_review_state_rounds(home, issued)


def copy_real_home(source: Path, work: Path, environment: dict[str, str]) -> Path:
    """PM 홈의 `.project_manager` 를 작업 폴더로 복사하고 보드 git 의 원격을 작업 폴더 안 bare 로 바꾼다."""
    home = work / "real"
    shutil.copytree(source / ".project_manager", home / ".project_manager", symlinks=True)
    board = home / ".project_manager" / "board"
    dot_git = board / ".git"
    if dot_git.is_file():
        pointer = (source / ".project_manager" / "board" / ".git").read_text(encoding="utf-8").strip()
        if not pointer.startswith("gitdir:"):
            raise RuntimeError(f"보드 .git 파일 형식이 아닙니다: {pointer!r}")
        module_dir = Path(pointer[len("gitdir:"):].strip())
        if not module_dir.is_absolute():
            module_dir = source / ".project_manager" / "board" / module_dir
        dot_git.unlink()
        shutil.copytree(module_dir, dot_git, symlinks=True)
        # 모듈 git 의 core.worktree 는 원본 자리를 가리켜 사본에서는 git 이 열리지 않는다. 설정 파일을 직접 고친다.
        if git_config_value(dot_git / "config", "core.worktree", work, environment) is not None:
            run_checked(["git", "config", "--file", str(dot_git / "config"), "--unset", "core.worktree"],
                        work, environment)
    if dot_git.is_dir():
        if git_config_value(dot_git / "config", "remote.origin.url", work, environment) is not None:
            origin = work / "real-board-origin.git"
            run_checked(["git", "init", "-q", "--bare", str(origin)], work, environment)
            refs = run_checked(["git", "for-each-ref", "--format=%(refname)", "refs/remotes/origin/"], board, environment)
            for ref in refs.split():
                if ref != "refs/remotes/origin/HEAD":
                    branch = ref[len("refs/remotes/origin/"):]
                    run_checked(["git", "push", "-q", str(origin), f"{ref}:refs/heads/{branch}"], board, environment)
            run_checked(["git", "remote", "set-url", "origin", str(origin)], board, environment)
    print(f"  실제 홈 사본 뿌리 저장소: {doc_home.make_real_root_repository(source, home, work, environment)}")
    # 실제 홈은 v1.x 홈이라 판 고정이 없다. 사본에 써 두지 않으면 Rust 판은 명령마다 "판 고정 파일이 없다" 로 멈춘다(R6-07).
    engine_pin.write_engine_pin(home)
    return home


def rust_side_paths(environment: dict[str, str]) -> set[str]:
    listed = run_checked(["git", "ls-files", "--cached", "--others", "--exclude-standard"], REPO_ROOT, environment)
    return {
        path for path in listed.splitlines()
        if path in RUST_SIDE_FILES or path.startswith(RUST_SIDE_DIRS)
    }


def installed_paths(home: Path) -> set[str]:
    paths = set()
    for root, directories, files in os.walk(home):
        directories[:] = [d for d in directories if d != ".git"]
        for name in files:
            paths.add((Path(root) / name).relative_to(home).as_posix())
    return paths


def check_shipping(home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    rust_paths = rust_side_paths(environment)
    installed = installed_paths(home)
    overlap = sorted(rust_paths & installed)
    rust_sources = sorted(path for path in installed if path.endswith(".rs"))
    if overlap or rust_sources:
        comparison.shipping_ok = False
        print(f"  출하 확인 실패: Rust 쪽 경로 {overlap}, .rs 파일 {rust_sources}")
    else:
        print(f"  출하 확인 통과: 설치 파일 {len(installed)}개, Rust 쪽 경로 {len(rust_paths)}개와 겹침 없음")


# 사례 파일에서 사례를 만드는 목록(키 경로). 하나라도 비면 비교를 시작하지 않고 종료 코드 1 이다.
CASE_GROUP_KEYS = (("list",), ("show_status_dirs",), ("show_odd_ids",), ("argument",), ("lint",), ("home_lookup", "work_folder"),
                   ("home_lookup", "engine_folder"), ("home_lookup", "code_slot"), ("closed_stdout",), ("powershell",),
                   ("owning_home", "argv"))


def empty_case_definitions() -> list[str]:
    """사례 파일에서 빈 사례 목록의 키 경로."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    empty = []
    for keys in CASE_GROUP_KEYS:
        value = spec
        for key in keys:
            value = value[key]
        if not value:
            empty.append(".".join(keys))
    return empty


def load_cases(home: Path) -> list[tuple[str, list[str], dict[str, str]]]:
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    cases = []
    for entry in spec["list"]:
        session = entry.get("env", {})
        label = " ".join(f"{key}={value}" for key, value in session.items())
        cases.append(((label + " " if label else "") + " ".join(entry["argv"]), entry["argv"], session))
    for status in spec["show_status_dirs"]:
        for path in sorted((tickets_dir(home) / status).glob("T-*.md")):
            match = TICKET_ID_RE.match(path.name)
            if match:
                cases.append((f"show {match.group(1)}", ["show", match.group(1)], {}))
    for odd in spec["show_odd_ids"]:
        cases.append((f"show {odd!r}", ["show", odd], {}))
    return cases


def python_board(home: Path) -> list[str]:
    return [sys.executable, engine_tool(home, "board.py")]


def rust_board(home: Path | None) -> list[str]:
    """Rust 판 `pm board`. `home` 을 주면 `--home <홈>` 을 붙인다(주지 않으면 현재 폴더에서 위로 찾는다)."""
    return [str(RUST_PM), *(["--home", str(home)] if home is not None else []), "board"]


def run_case(argv: list[str], cwd: Path, environment: dict[str, str]) -> subprocess.CompletedProcess:
    return subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)


def run_with_closed_stdout(argv: list[str], cwd: Path, environment: dict[str, str]) -> subprocess.CompletedProcess:
    """읽는 쪽을 먼저 닫은 파이프를 표준 출력으로 주고 돌린다. 표준 출력은 빈 값으로 돌려준다."""
    read_end, write_end = os.pipe()
    os.close(read_end)
    try:
        completed = subprocess.run(argv, cwd=cwd, env=environment, stdin=subprocess.DEVNULL, stdout=write_end,
                                   stderr=subprocess.PIPE)
    finally:
        os.close(write_end)
    return subprocess.CompletedProcess(argv, completed.returncode, b"", completed.stderr)


def judge(row: dict, python: subprocess.CompletedProcess, rust: subprocess.CompletedProcess) -> None:
    """종료 코드는 언제나 같아야 하고, 출력은 같거나 알려진 차이 규칙으로 설명되어야 한다."""
    if (python.returncode, python.stdout, python.stderr) == (rust.returncode, rust.stdout, rust.stderr):
        row["verdict"] = "같음"
    elif python.returncode != rust.returncode:
        applied = rules.explain_exit(python.stdout, python.stderr, rust.stdout, rust.stderr, python.returncode,
                                     rust.returncode)
        if applied is None:
            row.update(verdict="설명 안 된 차이", detail=f"rc {python.returncode} != {rust.returncode}")
        else:
            row.update(verdict="알려진 차이", rules=applied)
    else:
        applied = rules.explain(python.stdout, python.stderr, rust.stdout, rust.stderr, python.returncode)
        if applied is None:
            row.update(verdict="설명 안 된 차이", detail="출력 다름")
        else:
            row.update(verdict="알려진 차이", rules=applied)


def compare_case(name: str, case: str, python_argv: list[str], rust_argv: list[str], cwd: Path,
                 environment: dict[str, str], comparison: Comparison,
                 closed_stdout: bool = False) -> subprocess.CompletedProcess:
    """두 판을 돌려 판정을 더하고 Python 판 실행 결과를 돌려준다."""
    run = run_with_closed_stdout if closed_stdout else run_case
    python = run(python_argv, cwd, environment)
    rust = run(rust_argv, cwd, environment)
    row = {"home": name, "case": case, "rc": [python.returncode, rust.returncode]}
    judge(row, python, rust)
    comparison.add(row, (python.stdout, python.stderr, rust.stdout, rust.stderr))
    return python


def run_cases(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    cases = load_cases(home)
    for case, argv, session in cases:
        compare_case(name, case, [*python_board(home), *argv], [*rust_board(None), *argv], home,
                     dict(environment, **session), comparison)
    comparison.require_cases(name, "목록·조회", len(cases))
    print(f"  홈 {name}: 사례 {len(cases)}")


def run_lint_cases(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """읽기 사례 묶음 `lint`(T-1117) — 드라이버 없이 `board.py` 와 `pm board` 를 같은 홈에서 돌린다(lint 경로는 지금 시각을 읽지 않는다)."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    for argv in spec["lint"]:
        compare_case(name, " ".join(argv), [*python_board(home), *argv], [*rust_board(None), *argv], home, environment,
                     comparison)
    comparison.require_cases(name, "lint", len(spec["lint"]))
    print(f"  홈 {name}: lint 사례 {len(spec['lint'])}")


def run_lint_damage(name: str, home: Path, work: Path, places: list[Path], bares: list[Path], environment: dict[str, str],
                    comparison: Comparison) -> None:
    """lint 손상 묶음(T-1117, `lint_cases.py`) — Python 출력에 없는 표 12-2 종류는 0건 묶음으로 센다(장치 종료 1)."""
    count, missing = lint_cases.run_damage(name, home, work, places, bares, environment, judge, comparison.add)
    comparison.require_cases(name, lint_cases.LINT_DAMAGE_SCENARIO, count)
    for kind in missing:
        comparison.require_cases(name, f"{lint_cases.LINT_DAMAGE_SCENARIO} 종류 {kind}", 0)
    print(f"  홈 {name}: {lint_cases.LINT_DAMAGE_SCENARIO} 단계 {count}, 나오지 않은 종류 {len(missing)}")


def run_argument_cases(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    for argv in spec["argument"]:
        compare_case(name, "인자: " + (" ".join(argv) or "(없음)"), [*python_board(home), *argv],
                     [*rust_board(None), *argv], home, environment, comparison)
    comparison.require_cases(name, "인자", len(spec["argument"]))
    print(f"  홈 {name}: 인자 사례 {len(spec['argument'])}")


def run_home_lookup_cases(name: str, home: Path, work: Path, environment: dict[str, str],
                          comparison: Comparison) -> None:
    """현재 폴더를 바꿔 Rust 판의 홈 찾기를 본다. Python 판은 언제나 홈의 board.py 를 절대 경로로 부른다."""
    lookup = json.loads(CASES_FILE.read_text(encoding="utf-8"))["home_lookup"]
    places = [("작업 폴더", work, home, lookup["work_folder"]),
              ("엔진 폴더", home / ENGINE_FOLDER, None, lookup["engine_folder"])]
    code_slot = home / CODE_SLOT
    if code_slot.is_dir():
        places.append(("코드 슬롯", code_slot, None, lookup["code_slot"]))
    count = 0
    for label, cwd, rust_home, cases in places:
        for argv in cases:
            compare_case(name, f"홈({label}): {' '.join(argv)}", [*python_board(home), *argv],
                         [*rust_board(rust_home), *argv], cwd, environment, comparison)
            count += 1
    comparison.require_cases(name, "홈 찾기", count)
    print(f"  홈 {name}: 홈 찾기 사례 {count}")


def run_closed_stdout_cases(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    cases = json.loads(CASES_FILE.read_text(encoding="utf-8"))["closed_stdout"]
    for argv in cases:
        compare_case(name, f"닫힌 표준 출력: {' '.join(argv)}", [*python_board(home), *argv],
                     [*rust_board(None), *argv], home, environment, comparison, closed_stdout=True)
    comparison.require_cases(name, "닫힌 표준 출력", len(cases))
    print(f"  홈 {name}: 닫힌 표준 출력 사례 {len(cases)}")


BOARD_SYNC_HOME = "B"


def compare_board_sync(name: str, work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """board git 동기 사례 38개(명령). 사례 폴더 안의 PM 홈 꼴 최소 홈 두 벌에서 출력과 끝 상태가 같아야 한다(생성 홈 B 차례)."""
    if name != BOARD_SYNC_HOME:
        return
    count = board_cmd_cases.compare_sync_cases(work, environment, judge, comparison.add, name)
    comparison.require_cases(name, "board git 동기", count)
    print(f"  홈 {name}: board git 동기 사례 {count}")


def run_tier_signals_cases(name: str, home: Path, environment: dict[str, str], comparison: Comparison,
                           real: bool = False) -> None:
    """`tier-signals` 읽기 — 생성 홈은 티켓 전부, 실제 홈 사본은 touches 에 엔진 tools 가 든 티켓 ID 순 앞 20개, 둘 다 없는 ID 하나."""
    ids = sorted({ticket_id for _, ticket_id in ticket_ids(home)})
    if real:
        tools = []
        for ticket_id in ids:
            paths = [p for status in TICKET_STATUS_DIRS for p in (tickets_dir(home) / status).glob(f"{ticket_id}-*.md")]
            if any(".project_manager/tools" in p.read_text(encoding="utf-8", errors="replace") for p in paths):
                tools.append(ticket_id)
        ids = tools[:REAL_TIER_SIGNALS_LIMIT]
    argvs = [["tier-signals", ticket_id] for ticket_id in ids] + [["tier-signals", "T-9999"]]
    for argv in argvs:
        compare_case(name, " ".join(argv), [*python_board(home), *argv], [*rust_board(None), *argv], home, environment,
                     comparison)
    comparison.require_cases(name, "tier-signals", len(ids))
    print(f"  홈 {name}: tier-signals 사례 {len(argvs)}")


REAL_TIER_SIGNALS_LIMIT = 20


def run_command_scenarios(name: str, home: Path, work: Path, places: list[Path], bares: list[Path],
                          scenarios: list[tuple[str, list[dict]]], environment: dict[str, str],
                          comparison: Comparison) -> None:
    """쓰는 명령 시나리오 — 홈 묶음을 떠 두고 시나리오마다 두 판을 같은 자리에서 돌린 뒤 떠 둔 상태로 되놓는다."""
    bundle = board_cmd_cases.Bundle(work, name, places)
    try:
        for scenario, steps in scenarios:
            count = board_cmd_cases.run_scenario(name, scenario, steps, bundle, home, bares, environment, judge,
                                                 comparison.add)
            comparison.require_cases(name, scenario, count)
            print(f"  홈 {name}: {scenario} 단계 {count}")
    finally:
        bundle.restore()
        bundle.discard()


def run_mixed_scenarios(name: str, home: Path, work: Path, places: list[Path], bares: list[Path],
                        scenarios: list[tuple[str, list[dict], int]], environment: dict[str, str],
                        comparison: Comparison) -> None:
    """섞인 시나리오 — 시나리오마다 Python→Rust, Rust→Python 두 순서로 `switch_at` 에서 판을 바꿔 Python 만의 실행과 맞댄다."""
    bundle = board_cmd_cases.Bundle(work, f"{name}-mixed", places)
    try:
        for scenario, steps, switch_at in scenarios:
            for first in board_cmd_cases.SIDES:
                count = board_cmd_cases.run_mixed_scenario(name, scenario, steps, bundle, home, bares, environment, judge,
                                                           comparison.add, switch_at, first)
                comparison.require_cases(name, f"{scenario} 섞임 {first}", count)
                print(f"  홈 {name}: {scenario} 섞임({first} 먼저) 단계 {count}")
    finally:
        bundle.restore()
        bundle.discard()


IMPORT_READ_CASE = "import 읽기"


def compare_import_reading(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """엔진 tools 아래 `.py` 전부를 Python `ast` 기준 함수와 Rust 예제 `py_imports` 로 읽어 파일마다 맞댄다(0개면 실패)."""
    listed = run_checked(["git", "ls-files", "--", ".project_manager/tools"], REPO_ROOT, environment)
    paths = [REPO_ROOT / line for line in listed.splitlines() if line.endswith(".py")]
    rust_lines = run_with_input([str(RUST_PY_IMPORTS)], environment, "".join(f"{p}\n" for p in paths)).splitlines()
    if len(rust_lines) != len(paths):
        raise RuntimeError(f"import 읽기 줄 수가 다릅니다: 파일 {len(paths)}, Rust {len(rust_lines)}")
    differing = 0
    for path, rust_line in zip(paths, rust_lines):
        try:
            names, targets = py_imports_reference.scan(path.read_text(encoding="utf-8"))
            python = {"names": names, "targets": targets}
        except SyntaxError as error:
            python = {"skip": str(error)}
        row = {"home": "-", "case": f"{IMPORT_READ_CASE}: {path.relative_to(REPO_ROOT).as_posix()}"}
        if json.loads(rust_line) == python:
            row["verdict"] = "같음"
        else:
            differing += 1
            row.update(verdict="설명 안 된 차이", detail="import 다름")
        comparison.add(row, None)
    comparison.require_cases("-", IMPORT_READ_CASE, len(paths))
    print(f"  {IMPORT_READ_CASE}: 파일 {len(paths)}개, 다른 파일 {differing}개")


def powershell_quote(text: str) -> str:
    return "'" + text.replace("'", "''") + "'"


def run_in_powershell(argv: list[str], cwd: Path, environment: dict[str, str], stem: Path) -> tuple[int, list[str], list[str]]:
    """PowerShell 5.1 이 하위 명령의 출력을 받아 가게 해 (종료 코드, 표준 출력 줄, 표준 오류 줄)."""
    stdout_file, stderr_file = stem.with_suffix(".out"), stem.with_suffix(".err")
    script = POWERSHELL_SCRIPT.format(command=" ".join(powershell_quote(part) for part in argv),
                                      stdout_file=powershell_quote(str(stdout_file)),
                                      stderr_file=powershell_quote(str(stderr_file)))
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    completed = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded], cwd=cwd,
                               env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    lines = [path.read_bytes().decode("utf-8-sig").splitlines() for path in (stdout_file, stderr_file)]
    return completed.returncode, lines[0], lines[1]


def run_powershell_cases(name: str, home: Path, work: Path, environment: dict[str, str],
                         comparison: Comparison) -> None:
    """Windows 에서 PowerShell 5.1 이 받아 가는 출력. 두 판 모두 `PYTHONUTF8`·`PYTHONIOENCODING` 없이 돈다."""
    folder = work / "powershell" / name
    folder.mkdir(parents=True)
    case_environment = {key: value for key, value in environment.items() if key not in PYTHON_UTF8_VARIABLES}
    argv_list = json.loads(CASES_FILE.read_text(encoding="utf-8"))["powershell"]
    argv_list = [*argv_list, *(["show", ticket_id] for _, ticket_id in ticket_ids(home))]
    for number, argv in enumerate(argv_list):
        python_rc, python_out, python_err = run_in_powershell(
            [*python_board(home), *argv], home, case_environment, folder / f"{number:03d}-py")
        rust_rc, rust_out, rust_err = run_in_powershell(
            [*rust_board(None), *argv], home, case_environment, folder / f"{number:03d}-rs")
        python_stderr = "".join(line + "\n" for line in python_err).encode("utf-8")
        rust_stderr = "".join(line + "\n" for line in rust_err).encode("utf-8")
        row = {"home": name, "case": f"PowerShell: {' '.join(argv)}", "rc": [python_rc, rust_rc]}
        judge(row,
              subprocess.CompletedProcess(argv, python_rc, "\n".join(python_out).encode("utf-8"), python_stderr),
              subprocess.CompletedProcess(argv, rust_rc, "\n".join(rust_out).encode("utf-8"), rust_stderr))
        comparison.add(row, None)
        comparison.powershell["cases"] += 1
        comparison.powershell["stdout_lines"] += len(python_out)
        comparison.powershell["stderr_lines"] += len(python_err)
    comparison.require_cases(name, "PowerShell", len(argv_list))
    print(f"  홈 {name}: PowerShell 받아 가기 사례 {len(argv_list)}")


def tree_bytes(root: Path) -> dict[str, bytes]:
    if not root.is_dir():
        return {}
    return {path.relative_to(root).as_posix(): path.read_bytes() for path in root.rglob("*") if path.is_file()}


def compare_frontmatter_roundtrip(name: str, home: Path, work: Path, environment: dict[str, str],
                                  comparison: Comparison, source: Path | None = None,
                                  case: str = ROUNDTRIP_CASE) -> int:
    """보드 폴더(또는 `source`)의 `.md` 를 두 판의 머리말 왕복 도구로 다시 쓰고 결과 트리를 바이트로 비교한다.

    비교한 파일 수(Python 판 결과 트리의 파일, 곧 머리말이 있는 `.md` 수)를 돌려준다.
    """
    source = board_dir(home) if source is None else source
    python_out = work / "roundtrip" / name / case / "py"
    rust_out = work / "roundtrip" / name / case / "rs"
    python_summary = run_checked(
        [sys.executable, str(TWOWAY_DIR / "fm_roundtrip.py"), str(home / ".project_manager" / "tools"), str(source),
         str(python_out)],
        home, environment,
    )
    run_checked([str(RUST_FM_ROUNDTRIP), str(source), str(rust_out)], home, environment)
    python_tree, rust_tree = tree_bytes(python_out), tree_bytes(rust_out)
    differing = sorted(path for path in python_tree.keys() | rust_tree.keys()
                       if python_tree.get(path) != rust_tree.get(path))
    row = {"home": name, "case": case, "summary": python_summary.splitlines()[0] if python_summary else ""}
    if differing:
        row.update(verdict="설명 안 된 차이", detail=f"다른 파일 {differing}")
    else:
        row["verdict"] = "같음"
    comparison.add(row, None)
    print(f"  홈 {name}: {case} 파일 {len(python_tree)}개, 다른 파일 {len(differing)}개")
    return len(python_tree)


def compare_frontmatter_roundtrip_crlf(name: str, home: Path, work: Path, environment: dict[str, str],
                                       comparison: Comparison) -> None:
    """보드 폴더의 `.md` 를 줄 끝 CRLF 로 바꿔 작업 폴더에 복사하고 그 사본으로 머리말 왕복을 비교한다.

    0건 기준은 비교한 파일 수(사본 가운데 머리말이 있는 `.md`)다.
    """
    source = board_dir(home)
    copy = work / "roundtrip-crlf" / name
    copied = 0
    for path in sorted(source.rglob("*.md")):
        relative = path.relative_to(source)
        if ".git" in relative.parts:
            continue
        target = copy / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(path.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
        copied += 1
    compared = compare_frontmatter_roundtrip(name, home, work, environment, comparison, source=copy,
                                             case=ROUNDTRIP_CRLF_CASE)
    comparison.require_cases(name, ROUNDTRIP_CRLF_CASE, compared)


CONF_READ_CASE = "설정·등록부 읽기"
NON_COMMAND_CASES.add(CONF_READ_CASE)


def compare_conf_read(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """설정·등록부 읽기. 두 판이 그 홈의 local.conf·areas.md 를 읽은 결과 글(`conf_read`)이 바이트로 같아야 한다."""
    rust_conf_read = REPO_ROOT / "target" / "release" / "examples" / f"conf_read{EXECUTABLE_SUFFIX}"
    python_text = run_checked([sys.executable, str(TWOWAY_DIR / "conf_read.py"), str(home / ".project_manager" / "tools"),
                               str(home)], home, environment)
    rust_text = run_checked([str(rust_conf_read), str(home)], home, environment)
    row = {"home": name, "case": CONF_READ_CASE, "summary": f"줄 {len(python_text.splitlines())}"}
    if python_text == rust_text:
        row["verdict"] = "같음"
    else:
        row.update(verdict="설명 안 된 차이", detail="읽은 결과 글이 다름")
    comparison.add(row, (python_text.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    print(f"  홈 {name}: 설정·등록부 읽기 {len(python_text.splitlines())}줄, {row['verdict']}")


CONF_WRITE_CASE = "설정·등록부 쓰기"
NON_COMMAND_CASES.add(CONF_WRITE_CASE)
# 규칙 12(Rust 판은 `runtime.py` 를 쓰지 않는다): Python 쪽 출력에서 빼는 local.conf 줄(`conf_write.py` 의 고정 탐지 값).
CONF_WRITE_RUNTIME_LINE = "  runtime.py=twoway-runtime\\n"


def compare_conf_write(name: str, home: Path, work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """설정·등록부 쓰기. 홈의 `.project_manager`(맨 위 `tools` 뺌) 사본 두 벌에 두 판이 같은 쓰기를 하고 찍은 글이 같아야 한다.

    Python 쪽 글에서 규칙 12 의 `runtime.py=` 줄만 빼고 비교한다. 0건 기준은 비교한 줄 수다.
    """
    source = home / ".project_manager"
    copies = {}
    for side in ("py", "rs"):
        copy = work / "conf-write" / name / side
        shutil.copytree(source, copy / ".project_manager", symlinks=True,
                        ignore=lambda folder, names: ["tools"] if Path(folder) == source else [])
        copies[side] = copy
    python_text = run_checked([sys.executable, str(TWOWAY_DIR / "conf_write.py"), str(source / "tools"),
                               str(copies["py"])], home, environment)
    rust_conf_write = REPO_ROOT / "target" / "release" / "examples" / f"conf_write{EXECUTABLE_SUFFIX}"
    rust_text = run_checked([str(rust_conf_write), str(copies["rs"])], home, environment)
    python_lines = python_text.splitlines(keepends=True)
    kept = [line for line in python_lines if line.rstrip("\n") != CONF_WRITE_RUNTIME_LINE]
    dropped = len(python_lines) - len(kept)
    compared = "".join(kept)
    comparison.require_cases(name, CONF_WRITE_CASE, len(kept))
    row = {"home": name, "case": CONF_WRITE_CASE, "summary": f"줄 {len(kept)}, 규칙 12 로 뺀 줄 {dropped}"}
    if compared == rust_text:
        row["verdict"] = "같음"
    else:
        row.update(verdict="설명 안 된 차이", detail="쓴 결과 글이 다름")
    comparison.add(row, (compared.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    print(f"  홈 {name}: 설정·등록부 쓰기 {len(kept)}줄(규칙 12 로 뺀 줄 {dropped}), {row['verdict']}")


LEASE_READ_CASE = "대여 기록 읽기"
NON_COMMAND_CASES.add(LEASE_READ_CASE)
LEASE_ROW_COUNT_LABEL = "  행 수: "
LEASE_RECORD_ABSENT = "없음"


def lease_row_count(python_text: str) -> int:
    """`lease_read.py` 출력의 행 수 줄 — Python 판이 읽은 그 홈 대여 기록의 행 수(기록이 없으면 0)."""
    (line,) = [line for line in python_text.splitlines() if line.startswith(LEASE_ROW_COUNT_LABEL)]
    value = line[len(LEASE_ROW_COUNT_LABEL):]
    return 0 if value == LEASE_RECORD_ABSENT else int(value)


def compare_lease_read(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """대여 기록 읽기. 두 판이 그 홈의 worktree-leases.json 을 읽은 결과 글(`lease_read`)이 바이트로 같아야 한다."""
    python_text = run_checked([sys.executable, str(TWOWAY_DIR / "lease_read.py"), str(home / ".project_manager" / "tools"),
                               str(home)], home, environment)
    rust_text = run_checked([str(RUST_LEASE_READ), str(home)], home, environment)
    rows = lease_row_count(python_text)
    comparison.require_cases(name, LEASE_READ_CASE, rows)
    row = {"home": name, "case": LEASE_READ_CASE, "summary": f"줄 {len(python_text.splitlines())}, 행 {rows}"}
    if python_text == rust_text:
        row["verdict"] = "같음"
    else:
        row.update(verdict="설명 안 된 차이", detail="읽은 결과 글이 다름")
    comparison.add(row, (python_text.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    print(f"  홈 {name}: 대여 기록 읽기 {len(python_text.splitlines())}줄(대여 기록 행 {rows}), {row['verdict']}")


BODY_LINT_CASE = "본문 검사"
NON_COMMAND_CASES.add(BODY_LINT_CASE)
# Python `_ticket_id_from_filename` 의 ID 문법.
TICKET_FILE_ID = re.compile(r"^(T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+))(?=-|\.md$)")


def body_lint_targets(home: Path) -> list[tuple[str, Path]]:
    """홈의 티켓 전부(상태 폴더와 `.drafts`)를 파일 경로 순으로. ID 는 파일 이름에서."""
    found = []
    for path in sorted(tickets_dir(home).glob("*/T-*.md")):
        match = TICKET_FILE_ID.match(path.name)
        if match:
            found.append((match.group(1), path))
    return found


def lines_by_ticket(text: str) -> dict[str, list[str]]:
    grouped: dict[str, list[str]] = {}
    for line in text.splitlines():
        grouped.setdefault(line.split("\t", 1)[0], []).append(line)
    return grouped


def compare_body_lint(name: str, home: Path, environment: dict[str, str], comparison: Comparison, real: bool) -> None:
    """본문 검사(승격 통과 조건). 두 구동기(`body_lint_drive`)가 홈의 티켓 전부를 검사한 issue 줄이 티켓마다 같아야 한다.
    열거 경고(표준 오류)는 비교하지 않는다. 실제 홈 사본은 `.project_manager` 만 옮겨 git 저장소가 아닌데 실제 홈은 git 저장소다.
    파일 열거가 git 을 쓰므로(비 git 홈은 Rust 엔진 오류, 다른 동작 E) 사본을 git 저장소로 만든 뒤 비교한다. 실제 홈 사본에서만
    하고 홈의 마지막 단계라 앞 단계는 바뀌지 않은 사본을 본다(생성 홈은 뒤 시나리오가 다시 쓰므로 그대로 둔다)."""
    if real and not (home / ".git").exists():
        for argv in (["init", "-q"], ["add", "-A"], ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "home"]):
            run_checked(["git", *argv], home, environment)
    targets = body_lint_targets(home)
    comparison.require_cases(name, BODY_LINT_CASE, len(targets))
    listing = "".join(f"{tid}\t{path}\n" for tid, path in targets)
    python_text = run_with_input([sys.executable, str(TWOWAY_DIR / "body_lint_drive.py"),
                                  str(home / ".project_manager" / "tools"), str(home)], environment, listing)
    rust_text = run_with_input([str(RUST_BODY_LINT_DRIVE), str(home)], environment, listing)
    python_lines, rust_lines = lines_by_ticket(python_text), lines_by_ticket(rust_text)
    same = issues = 0
    for tid, _ in targets:
        left, right = python_lines.get(tid, []), rust_lines.get(tid, [])
        issues += len(left)
        row = {"home": name, "case": f"{BODY_LINT_CASE} {tid}", "summary": f"issue {len(left)}"}
        if left == right:
            row["verdict"] = "같음"
            same += 1
        else:
            row.update(verdict="설명 안 된 차이", detail="issue 줄이 다름")
        comparison.add(row, ("\n".join(left).encode("utf-8"), b"", "\n".join(right).encode("utf-8"), b""))
    print(f"  홈 {name}: 본문 검사 티켓 {len(targets)}개(issue {issues}줄), 같은 티켓 {same}개")


RECORD_REWRITE_CASE = "기록 다시 쓰기"
NON_COMMAND_CASES.add(RECORD_REWRITE_CASE)
LEASES_RELATIVE = "worktree-leases.json"
TODO_GLOB = "tasks/*/todo.json"


def record_files(local: Path) -> list[str]:
    """`.local` 아래 기록 파일(대여 기록과 task 할 일 문서)의 상대 경로."""
    found = [LEASES_RELATIVE] if (local / LEASES_RELATIVE).is_file() else []
    return found + sorted(path.relative_to(local).as_posix() for path in local.glob(TODO_GLOB) if path.is_file())


def compare_record_files(python_local: Path, rust_local: Path, relatives: list[str]) -> list[str]:
    """두 판이 쓴 `.local` 의 파일 이름 목록(잠금 파일 포함)과 `relatives` 파일 바이트를 비교해 다른 것을 돌려준다.

    3단계 쓰기 명령 시나리오가 기록 파일을 비교할 때도 이 함수를 쓴다(홈 두 개의 `.local` 과 상대 경로 목록).
    """
    python_names, rust_names = tree_bytes(python_local).keys(), tree_bytes(rust_local).keys()
    differing = [f"파일 목록: Python 만 {sorted(python_names - rust_names)}, Rust 만 {sorted(rust_names - python_names)}"
                 ] if python_names != rust_names else []
    for relative in relatives:
        python_file, rust_file = python_local / relative, rust_local / relative
        if not python_file.is_file() or not rust_file.is_file() or python_file.read_bytes() != rust_file.read_bytes():
            differing.append(relative)
    return differing


def compare_record_rewrite(name: str, home: Path, work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """기록 다시 쓰기. 그 홈의 대여 기록과 할 일 문서를 사본 홈 둘에 복사하고, 두 판(`record_rewrite.py`·`record_rewrite` 예제)이
    읽어 그대로 다시 쓴 결과(출력 줄, `.local` 파일 목록, 기록 파일 바이트)를 비교한다. 원 홈은 고치지 않는다.

    0건 기준은 비교한 기록 파일 수(대여 기록 1 과 할 일 문서 수)다.
    """
    source = home / ".project_manager" / ".local"
    relatives = record_files(source)
    copies = {}
    for side in ("py", "rs"):
        local = work / "record-rewrite" / name / side / ".project_manager" / ".local"
        for relative in relatives:
            (local / relative).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source / relative, local / relative)
        copies[side] = local
    tasks = [Path(relative).parent.name for relative in relatives if relative != LEASES_RELATIVE]
    python_text = run_checked([sys.executable, str(TWOWAY_DIR / "record_rewrite.py"), str(home / ".project_manager" / "tools"),
                               str(copies["py"].parents[1]), *tasks], home, environment)
    rust_text = run_checked([str(RUST_RECORD_REWRITE), str(copies["rs"].parents[1]), *tasks], home, environment)
    differing = compare_record_files(copies["py"], copies["rs"], relatives)
    if python_text != rust_text:
        differing.append("출력 줄")
    unchanged = sum((copies["py"] / relative).read_bytes() == (source / relative).read_bytes() for relative in relatives)
    comparison.require_cases(name, RECORD_REWRITE_CASE, len(relatives))
    row = {"home": name, "case": RECORD_REWRITE_CASE,
           "summary": f"기록 파일 {len(relatives)}, 원본과 같은 파일 {unchanged}, 출력 줄 {len(python_text.splitlines())}, "
                      f"오류 줄 {python_text.count(': 오류')}"}
    if differing:
        row.update(verdict="설명 안 된 차이", detail=f"다른 것 {differing}")
    else:
        row["verdict"] = "같음"
    comparison.add(row, (python_text.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    print(f"  홈 {name}: 기록 다시 쓰기 파일 {len(relatives)}개(원본과 같은 파일 {unchanged}), 다른 것 {len(differing)}개")


SLOT_GIT_CASE = "슬롯 git 조작"
NON_COMMAND_CASES.add(SLOT_GIT_CASE)
RUST_SLOT_GIT_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"slot_git_drive{EXECUTABLE_SUFFIX}"
SLOT_GIT_REPO = "R"
SLOT_GIT_HOME_MARK = "{홈}"
# 원본 저장소(폴더 이름에 공백·한글)와 submodule 둘(경로에 공백·한글), 커밋 시각 고정.
SLOT_GIT_ORIGIN_FILES = ("a/x.txt", "b/y.txt", "한글 폴더/z.txt", "sp ace/w.txt", "top.txt")
SLOT_GIT_SUBMODULES = ("vendor/sub", "libs/한 글")
SLOT_GIT_FIXED_DATES = {"GIT_AUTHOR_DATE": "2026-12-10T00:00:00+0000", "GIT_COMMITTER_DATE": "2026-12-10T00:00:00+0000"}
# 끝 상태 조회(공용 저장소에서).
SLOT_GIT_END_STATE = (("worktree", "list", "--porcelain"), ("config", "--get-regexp", r"^branch\."),
                      ("for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"))


def slot_git_origin(work: Path, environment: dict[str, str]) -> Path:
    """submodule 원본과 원본(파일 5개, submodule 둘, 브랜치 release)."""
    sub = work / "suborigin"
    origin = work / "origin"
    for repo in (sub, origin):
        repo.mkdir()
        run_checked(["git", "-C", str(repo), "init", "-q", "-b", "main"], work, environment)
    (sub / "s.txt").write_text("s\n", encoding="utf-8", newline="\n")
    run_checked(["git", "-C", str(sub), "add", "-A"], work, environment)
    run_checked(["git", "-C", str(sub), "commit", "-q", "-m", "sub init"], work, environment)
    for relative in SLOT_GIT_ORIGIN_FILES:
        path = origin / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(relative + "\n", encoding="utf-8", newline="\n")
    run_checked(["git", "-C", str(origin), "add", "-A"], work, environment)
    run_checked(["git", "-C", str(origin), "commit", "-q", "-m", "init 한글"], work, environment)
    for path in SLOT_GIT_SUBMODULES:
        run_checked(["git", "-C", str(origin), "submodule", "add", "-q", str(sub), path], work, environment)
    run_checked(["git", "-C", str(origin), "commit", "-q", "-m", "subs"], work, environment)
    run_checked(["git", "-C", str(origin), "branch", "release"], work, environment)
    return origin


def slot_git_home(folder: Path, origin: Path, environment: dict[str, str]) -> Path:
    """한 쪽의 홈 — `.project_manager/.local`, `.repos/<repo>.git`(bare clone, origin 추적 받기), 빈 `work`."""
    for relative in (".project_manager/.local", ".project_manager/wiki", "work", ".repos"):
        (folder / relative).mkdir(parents=True)
    bare = folder / ".repos" / f"{SLOT_GIT_REPO}.git"
    run_checked(["git", "clone", "-q", "--bare", str(origin), str(bare)], folder, environment)
    run_checked(["git", "-C", str(bare), "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"],
                folder, environment)
    run_checked(["git", "-C", str(bare), "fetch", "-q", "origin"], folder, environment)
    return folder.resolve()


def slot_git_masked(text: str, home: Path) -> str:
    """홈 경로(그대로, `/` 꼴, JSON 안의 escape 꼴)를 `{홈}` 으로 바꾼다."""
    for shown in (str(home), home.as_posix()):
        text = text.replace(json.dumps(shown, ensure_ascii=False)[1:-1], SLOT_GIT_HOME_MARK)
        text = text.replace(shown, SLOT_GIT_HOME_MARK)
    return text


def slot_git_end_state(home: Path, environment: dict[str, str]) -> str:
    bare = home / ".repos" / f"{SLOT_GIT_REPO}.git"
    parts = [run_checked(["git", "-C", str(bare), *args], home, environment) for args in SLOT_GIT_END_STATE]
    parts.append((home / ".project_manager" / ".local" / "worktree-leases.json").read_text(encoding="utf-8"))
    return slot_git_masked("\n".join(parts), home)


def compare_slot_git_drive(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """슬롯 git 조작(T-1114 설계 13장). 같은 원본에서 두 홈을 따로 만들고 Python 구동기(`slot_git_drive.py`)와 Rust 구동기
    (`slot_git_drive` 예제)를 돌린다. 단계 결과 줄(홈 경로는 `{홈}`)을 단계마다, 끝 상태(공용 저장소의 작업 폴더 목록·브랜치
    설정·브랜치 끝, 대여 기록)를 한 번 맞댄다. 시각은 두 구동기가 같은 값으로 고정한다. 맞댄 단계가 0개면 0건 묶음이다.
    """
    if not RUST_SLOT_GIT_DRIVE.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_SLOT_GIT_DRIVE}")
    folder = work / "slot-git"
    folder.mkdir()
    drive_environment = {**environment, **SLOT_GIT_FIXED_DATES}
    origin = slot_git_origin(folder, drive_environment)
    texts = {}
    for side in ("py", "rs"):
        home = slot_git_home(folder / side, origin, drive_environment)
        out = folder / f"{side}.jsonl"
        if side == "py":
            argv = [sys.executable, str(TWOWAY_DIR / "slot_git_drive.py"), str(REPO_ROOT / ".project_manager" / "tools")]
        else:
            argv = [str(RUST_SLOT_GIT_DRIVE)]
        run_checked([*argv, "--home", str(home), "--repo", SLOT_GIT_REPO, "--out", str(out)], folder, drive_environment)
        texts[side] = (slot_git_masked(out.read_text(encoding="utf-8"), home).splitlines(), slot_git_end_state(home, drive_environment))
    python_lines, rust_lines = texts["py"][0], texts["rs"][0]
    compared = 0
    for index in range(max(len(python_lines), len(rust_lines))):
        python_line = python_lines[index] if index < len(python_lines) else ""
        rust_line = rust_lines[index] if index < len(rust_lines) else ""
        step = json.loads(python_line or rust_line)["step"]
        row = {"home": SLOT_GIT_CASE, "case": SLOT_GIT_CASE, "summary": step}
        if python_line == rust_line:
            row["verdict"] = "같음"
            compared += 1
        else:
            row.update(verdict="설명 안 된 차이", detail=f"단계 {step} 의 결과가 다름")
        comparison.add(row, (python_line.encode("utf-8"), b"", rust_line.encode("utf-8"), b""))
    row = {"home": SLOT_GIT_CASE, "case": SLOT_GIT_CASE, "summary": "끝 상태"}
    if texts["py"][1] == texts["rs"][1]:
        row["verdict"] = "같음"
    else:
        row.update(verdict="설명 안 된 차이", detail="끝 상태가 다름")
    comparison.add(row, (texts["py"][1].encode("utf-8"), b"", texts["rs"][1].encode("utf-8"), b""))
    comparison.require_cases(SLOT_GIT_CASE, SLOT_GIT_CASE, compared)
    print(f"  슬롯 git 조작: 단계 {len(python_lines)}개(같음 {compared}), 끝 상태 {row['verdict']}")


GUARD_CASE = "도구 호출 가드"
NON_COMMAND_CASES.add(GUARD_CASE)
GUARD_CASES_FILE = TWOWAY_DIR / "cases" / "guard.json"
# 4.1절 홈의 덧붙임(T-1144 설계): 공용 저장소 alias 셋, 홈·슬롯 양쪽의 tests/shared.txt, 홈에만 tests/only_home.txt.
GUARD_ALIASES = (("alias.nuke", "reset --hard"), ("alias.sh", "!git reset --hard"), ("alias.st", "status"))
GUARD_TASKS = ({"name": "t1", "prefix": None, "session": "S", "started": "2026-12-11T00:00:00+00:00"},
               {"name": "t2", "prefix": None, "session": "S2", "started": "2026-12-11T00:00:00+00:00"})


def guard_home(folder: Path, environment: dict[str, str]) -> Path:
    """한 쪽의 4.1절 홈 — 홈 A(슬롯 work/code_1 을 task t1 이 잡음)에 기록 밖 worktree work/code_9, 홈 부모의 foreign(남의
    저장소)·nonrepo, 교차 경로 파일, alias, task 행 둘(t1 세션 S, t2 세션 S2)을 더한다."""
    folder.mkdir(parents=True)
    home, _ = make_home_a(folder, environment)
    bare = home / ".repos" / f"{CODE_REPO_NAME}.git"
    foreign = folder / "foreign"
    foreign.mkdir()
    run_checked(["git", "init", "-q", "-b", "main", str(foreign)], folder, environment)
    (folder / "nonrepo").mkdir()
    run_checked(["git", "-C", str(bare), "worktree", "add", "-q", "--detach", str(home / "work" / "code_9")], folder, environment)
    for root in (home, home / CODE_SLOT):
        (root / "tests").mkdir(exist_ok=True)
        (root / "tests" / "shared.txt").write_text("x\n", encoding="utf-8", newline="\n")
    (home / "tests" / "only_home.txt").write_text("x\n", encoding="utf-8", newline="\n")
    for key, value in GUARD_ALIASES:
        run_checked(["git", "-C", str(bare), "config", key, value], folder, environment)
    leases = home / ".project_manager" / ".local" / "worktree-leases.json"
    document = json.loads(leases.read_text(encoding="utf-8"))
    document["tasks"] = list(GUARD_TASKS)
    leases.write_text(json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
    return home.resolve()


GUARD_RECORD_NAME = "{기록 이름}"
GUARD_RECORD_UNREADABLE = "{기록 꼴 아님}"
GUARD_OUTSIDE_MARK = "{밖}"


def guard_line(line: str, home: Path) -> str:
    """구동기 줄 하나 — 허용 기록 파일 이름이 그 내용의 `json.dumps([세션, cwd, argv], ensure_ascii=False)` sha256 과 같으면
    `{기록 이름}` 으로 바꾸고(다르면 실제 이름이 남아 두 판이 갈린다), 홈 경로를 `{홈}`·홈 부모를 `{밖}` 으로 가린다. 이름을
    바꾼 뒤 파일을 이름·내용 차례로 다시 늘어놓는다."""
    row = json.loads(line)
    files = []
    for name, content in row.get("files", {}).items():
        folder, _, base = name.rpartition("/")
        try:
            record = json.loads(content)
            key = json.dumps([record["session"], record["cwd"], record["argv"]], ensure_ascii=False)
        except (ValueError, KeyError, TypeError):
            files.append((f"{folder}/{GUARD_RECORD_UNREADABLE}", content))
            continue
        expected = hashlib.sha256(key.encode("utf-8")).hexdigest() + ".json"
        files.append((f"{folder}/{GUARD_RECORD_NAME}" if base == expected else name, content))
    def masked(text: str) -> str:
        text = slot_git_masked(text, home)
        for shown in (str(home.parent), home.parent.as_posix()):
            text = text.replace(json.dumps(shown, ensure_ascii=False)[1:-1], GUARD_OUTSIDE_MARK).replace(shown, GUARD_OUTSIDE_MARK)
        return text

    # 파일 내용은 그 자체가 JSON 글이라, 줄 전체를 JSON 으로 싸면 Windows 경로의 `\\` 가 두 번 escape 된다. 싸기 전에 먼저 가린다.
    row["files"] = {name: masked(content) for name, content in sorted(files)}
    return masked(json.dumps(row, ensure_ascii=False))


def compare_guard_drive(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """도구 호출 가드(T-1144 설계 10.4절). 두 쪽 폴더에 4.1절 홈을 따로 만들고 Python 구동기(`guard_drive.py`)와 Rust 구동기
    (`guard_drive` 예제)가 같은 사례 파일(`cases/guard.json`)을 돈다. 사례마다 판정 JSON·허용 목록·거절 글과 그 뒤 허용 기록·
    세션 기록 폴더의 파일 이름과 바이트(홈 경로는 `{홈}`)를 맞댄다. 맞댄 사례가 0개면 0건 묶음이다.
    """
    if not RUST_GUARD_DRIVE.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_GUARD_DRIVE}")
    folder = work / "guard"
    texts = {}
    for side in ("py", "rs"):
        home = guard_home(folder / side, environment)
        out = folder / f"{side}.jsonl"
        if side == "py":
            argv = [sys.executable, str(TWOWAY_DIR / "guard_drive.py"), str(REPO_ROOT / ".project_manager" / "tools")]
        else:
            argv = [str(RUST_GUARD_DRIVE)]
        run_checked([*argv, "--home", str(home), "--cases", str(GUARD_CASES_FILE), "--out", str(out)], folder, environment)
        texts[side] = [guard_line(line, home) for line in out.read_text(encoding="utf-8").splitlines()]
    python_lines, rust_lines = texts["py"], texts["rs"]
    compared = 0
    for index in range(max(len(python_lines), len(rust_lines))):
        python_line = python_lines[index] if index < len(python_lines) else ""
        rust_line = rust_lines[index] if index < len(rust_lines) else ""
        case = json.loads(python_line or rust_line)["id"]
        row = {"home": GUARD_CASE, "case": GUARD_CASE, "summary": case}
        if python_line == rust_line:
            row["verdict"] = "같음"
            compared += 1
        else:
            row.update(verdict="설명 안 된 차이", detail=f"사례 {case} 의 판정이나 기록이 다름")
        comparison.add(row, (python_line.encode("utf-8"), b"", rust_line.encode("utf-8"), b""))
    comparison.require_cases(GUARD_CASE, GUARD_CASE, compared)
    print(f"  도구 호출 가드: 사례 {len(python_lines)}개(같음 {compared})")


CLOCK_CASE = "시계"
NON_COMMAND_CASES.add(CLOCK_CASE)
# 두 OS 에서 Python 과 같음을 잰 TZ 값(None 은 TZ 없음, 곧 시스템 시간대).
CLOCK_TZ_VALUES = (None, "UTC", "Asia/Seoul", "America/New_York", "EST5EDT", "XXX-5:30:15", "XXX+5:30:15")
# 오프셋이 하루 경계 양쪽인 TZ 값(하루 이상이면 두 판 모두 현지 시각에서 ValueError 오류 줄을 찍는다).
CLOCK_TZ_VALUES += ("XXX-23:59:59", "XXX+23:59:59", "XXX-24", "XXX+24", "XXX-24:30", "XXX+24:00:01")
# 2026년 일광 절약 경계(UTC 초): 미국 3월·11월, 유럽 3월·10월.
CLOCK_DST_BOUNDARIES = (1772953200, 1793512800, 1774746000, 1792890000)
CLOCK_BOUNDARY_STEPS = (-3600, -1, 0, 1, 3600)
CLOCK_YEAR_START = 1767225600  # 2026-01-01T00:00:00Z
CLOCK_DAYS = 365
SECONDS_PER_DAY = 86400
CLOCK_TIME_OF_DAY_STEP = 3607  # 날마다 다른 하루 안 시각


def clock_instants() -> list[int]:
    """경계 초의 앞뒤 1초·1시간과 2026년 하루 간격(하루 안 시각을 바꿔 가며) 순간."""
    instants = [boundary + step for boundary in CLOCK_DST_BOUNDARIES for step in CLOCK_BOUNDARY_STEPS]
    instants += [CLOCK_YEAR_START + day * SECONDS_PER_DAY + day * CLOCK_TIME_OF_DAY_STEP % SECONDS_PER_DAY
                 for day in range(CLOCK_DAYS)]
    return instants


def run_with_input(argv: list[str], environment: dict[str, str], text: str) -> str:
    completed = subprocess.run(argv, cwd=REPO_ROOT, env=environment, input=text.encode("utf-8"), capture_output=True)
    if completed.returncode != 0:
        raise_command_failure(argv, REPO_ROOT, completed)
    return completed.stdout.decode("utf-8", "replace")


def compare_clock(environment: dict[str, str], comparison: Comparison) -> None:
    """시계. TZ 값마다 두 판(`clock_read.py`·`clock_read` 예제)이 같은 순간 목록의 현지 시각·현지 날짜·UTC 시각·UTC 8자리를
    찍은 글이 바이트로 같아야 한다. 장치 실행마다 한 번, 0건 기준은 돌린 TZ 값 수다.
    """
    instants = "".join(f"{instant}\n" for instant in clock_instants())
    compared = 0
    for tz in CLOCK_TZ_VALUES:
        run_environment = {key: value for key, value in environment.items() if key != "TZ"}
        if tz is not None:
            run_environment["TZ"] = tz
        python_text = run_with_input([sys.executable, str(TWOWAY_DIR / "clock_read.py")], run_environment, instants)
        rust_text = run_with_input([str(RUST_CLOCK_READ)], run_environment, instants)
        compared += 1
        shown = "없음" if tz is None else tz
        row = {"home": CLOCK_CASE, "case": CLOCK_CASE, "summary": f"TZ {shown}, 줄 {len(python_text.splitlines())}"}
        if python_text == rust_text and python_text.count("\n") == instants.count("\n"):
            row["verdict"] = "같음"
        else:
            row.update(verdict="설명 안 된 차이", detail=f"TZ {shown} 의 시각 글이 다름")
        comparison.add(row, (python_text.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    comparison.require_cases(CLOCK_CASE, CLOCK_CASE, compared)
    same = sum(row["case"] == CLOCK_CASE and row["verdict"] == "같음" for row in comparison.rows)
    print(f"  시계: TZ 값 {compared}개, 순간 {instants.count(chr(10))}개, 같은 TZ {same}개")


SHIPCORE_CASE = "출하 핵심"
NON_COMMAND_CASES.add(SHIPCORE_CASE)
# 출하 핵심 구동기 줄의 첫 칸(사례 묶음). `files` 의 끝 칸은 실행 권한이다.
SHIPCORE_GROUPS = ("skills", "files", "merged", "notation", "entry", "ship", "draw")


def shipcore_without_mode(lines: list[str]) -> list[str]:
    """Windows 에서는 `files` 줄의 실행 권한 칸을 두 판 모두에서 뺀다(Python 판 `st_mode` 는 Windows 에서 확장자로 정해진다)."""
    return [line.rsplit("\t", 1)[0] if line.startswith("files\t") else line for line in lines]


def compare_shipcore(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """출하 핵심(T-1141). 두 구동기(`shipcore_drive.py`·`shipcore_drive` 예제)가 이 저장소 뿌리를 실행 홈으로 찍은 출하 파일 목록·
    실행 권한, 합친 manifest, 호출 표기 판 표, manifest 항목 출하(board 를 나눈 홈과 아닌 홈), 그리기 갈래와 설정 변형 V0~V5 의
    그린 글이 같아야 한다. Python 쪽 줄에는 규칙 엔진 사본 자리·진입 스크립트 자리·그리기 원본 표기를 건다. 묶음마다 줄 수가 0 이면
    0건 묶음이다."""
    folder = work / "shipcore"
    python_text = run_checked([sys.executable, "-B", str(TWOWAY_DIR / "shipcore_drive.py"), str(REPO_ROOT), str(folder)],
                              REPO_ROOT, environment)
    rust_text = run_checked([str(RUST_SHIPCORE_DRIVE), str(REPO_ROOT)], REPO_ROOT, environment)
    python_lines, counts = rules.shipcore_python_lines(python_text.splitlines(), str(REPO_ROOT))
    rust_lines = rust_text.splitlines()
    if os.name == "nt":
        python_lines, rust_lines = shipcore_without_mode(python_lines), shipcore_without_mode(rust_lines)
    for group in SHIPCORE_GROUPS:
        comparison.require_cases(SHIPCORE_CASE, group, sum(line.split("\t", 1)[0] == group for line in python_lines))
    applied = [name for name, count in counts.items() if count]
    row = {"home": SHIPCORE_CASE, "case": SHIPCORE_CASE,
           "summary": f"줄 {len(python_lines)}, " + ", ".join(f"{name} {count}" for name, count in counts.items())}
    if python_lines == rust_lines:
        row.update(verdict="알려진 차이" if applied else "같음", rules=applied)
    else:
        first = next((index for index, pair in enumerate(zip(python_lines, rust_lines)) if pair[0] != pair[1]),
                     min(len(python_lines), len(rust_lines)))
        row.update(verdict="설명 안 된 차이", detail=f"{first + 1}번째 줄부터 다름")
    comparison.add(row, ("\n".join(python_lines).encode("utf-8"), b"", "\n".join(rust_lines).encode("utf-8"), b""))
    print(f"  출하 핵심: {row['summary']}, {row['verdict']}")


import doc_home  # noqa: E402 — 문서 신선도 사례의 홈(생성 홈 D, 실패 홈, 실제 홈 사본 뿌리 저장소)

DOC_FRESHNESS_CASE = "문서 신선도"
NON_COMMAND_CASES.add(DOC_FRESHNESS_CASE)
DOC_FRESHNESS_HEADER = "## "
DOC_NON_PAGE_FILES = ("README.md", "_template.md")


def read_counts(path: Path) -> dict[str, float]:
    """드라이버 수 파일(`이름 값` 줄들)."""
    return {name: float(value) for name, value in (line.split() for line in path.read_text(encoding="utf-8").splitlines())}


def compare_doc_freshness(name: str, home: Path, work: Path, environment: dict[str, str], comparison: Comparison,
                          require_findings: bool = False) -> None:
    """문서 신선도. 두 판 드라이버(`doc_freshness.py`·`doc_freshness` 예제)가 문서 검사 함수 넷을 board `lint` 차례로 부른
    표준 출력·표준 오류·종료 코드를 `judge` 로 비교한다. Rust 판의 git 호출 수가 Python 판보다 많으면 설명 안 된 차이다.
    `require_findings` 홈(생성 홈 D, 실제 홈 사본)은 Python finding 수와 페이지 수의 합이 0 이면 사례 0건으로 친다.
    """
    folder = work / "doc-freshness" / name
    folder.mkdir(parents=True)
    python_counts, rust_counts = folder / "py.counts", folder / "rs.counts"
    python = run_case([sys.executable, str(TWOWAY_DIR / "doc_freshness.py"), str(home / ".project_manager" / "tools"),
                       str(home), str(python_counts)], home, environment)
    rust = run_case([str(RUST_DOC_FRESHNESS), str(home), str(rust_counts)], home, environment)
    counts = {"py": read_counts(python_counts), "rs": read_counts(rust_counts)}
    lines = python.stdout.decode("utf-8", "replace").splitlines()
    findings = sum(not line.startswith(DOC_FRESHNESS_HEADER) for line in lines)
    domain = home / ".project_manager" / "wiki" / "domain"
    pages = sum(path.name not in DOC_NON_PAGE_FILES for path in domain.rglob("*.md")) if domain.is_dir() else 0
    row = {"home": name, "case": DOC_FRESHNESS_CASE, "rc": [python.returncode, rust.returncode],
           "summary": f"finding {findings}, 페이지 {pages}"}
    judge(row, python, rust)
    if counts["rs"]["calls"] > counts["py"]["calls"] and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="설명 안 된 차이", detail=f"git 호출 수 Rust {counts['rs']['calls']:.0f} > Python {counts['py']['calls']:.0f}")
    comparison.add(row, (python.stdout, python.stderr, rust.stdout, rust.stderr))
    if require_findings:
        comparison.require_cases(name, DOC_FRESHNESS_CASE, findings + pages)
    print(f"  문서 신선도: 홈 {name} git 호출 Python {counts['py']['calls']:.0f}, Rust {counts['rs']['calls']:.0f}, "
          f"시간 {counts['py']['seconds']:.3f}, {counts['rs']['seconds']:.3f} (finding {findings}, 페이지 {pages}, {row['verdict']})")


def compare_home(name: str, home: Path, work: Path, environment: dict[str, str], comparison: Comparison,
                 generated: bool = True, require_findings: bool = False) -> None:
    comparison.homes.append(name)
    run_cases(name, home, environment, comparison)
    run_tier_signals_cases(name, home, environment, comparison, real=not generated)
    run_argument_cases(name, home, environment, comparison)
    run_lint_cases(name, home, environment, comparison)
    run_home_lookup_cases(name, home, work, environment, comparison)
    run_closed_stdout_cases(name, home, environment, comparison)
    compare_board_sync(name, work, environment, comparison)
    if generated and os.name == "nt":
        run_powershell_cases(name, home, work, environment, comparison)
    compare_frontmatter_roundtrip(name, home, work, environment, comparison)
    compare_frontmatter_roundtrip_crlf(name, home, work, environment, comparison)
    if generated:
        run_owning_home_cases(name, home, work, environment, comparison)
    compare_review_records(name, home, work, environment, comparison)
    compare_conf_read(name, home, environment, comparison)
    compare_conf_write(name, home, work, environment, comparison)
    compare_lease_read(name, home, environment, comparison)
    compare_record_rewrite(name, home, work, environment, comparison)
    compare_doc_freshness(name, home, work, environment, comparison, require_findings=require_findings)
    compare_body_lint(name, home, environment, comparison, real=not generated)


MIXED_CASE_ORDER_CASE = "대소문자만 다른 티켓 순서"
# 대소문자만 다른 접두 ID 티켓(open 폴더 기준 파일 이름, ID). Windows 의 Python `sorted(Path)` 는 소문자 글 순
# (PAY-001, pay-002, Pay-003), 글자 순이면 PAY-001, Pay-003, pay-002 라 Windows 에서만 줄 순서가 갈린다.
MIXED_CASE_TICKETS = (("T-pay-002-b.md", "T-pay-002"), ("T-PAY-001-a.md", "T-PAY-001"), ("T-Pay-003-c.md", "T-Pay-003"))
MIXED_CASE_ORDER_ARGV = (["list", "--all"], ["list", "--all", "--status", "all"])


def compare_mixed_case_order(name: str, home: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """대소문자만 다른 접두 ID 티켓을 open 폴더에 커밋하지 않고 더한 뒤 목록 줄 순서를 비교한다.

    그 홈의 다른 사례가 모두 끝난 뒤에 부른다(더한 티켓이 앞선 사례 결과를 바꾸지 않게). 0건 기준은 Python 판
    목록에 나온 더한 티켓 줄 수(사례 전체 합)다.
    """
    for file_name, ticket_id in MIXED_CASE_TICKETS:
        text = (f"---\nid: {ticket_id}\ntitle: 대소문자 {ticket_id}\nstatus: open\nclaimed_by: null\n"
                "depends_on: []\ntouches: []\ntags: []\n---\n본문\n")
        (tickets_dir(home) / "open" / file_name).write_bytes(text.encode("utf-8"))
    listed = 0
    for argv in MIXED_CASE_ORDER_ARGV:
        python = compare_case(name, f"{MIXED_CASE_ORDER_CASE}: {' '.join(argv)}", [*python_board(home), *argv],
                              [*rust_board(None), *argv], home, environment, comparison)
        lines = python.stdout.decode("utf-8").splitlines()
        listed += sum(bool(re.search(rf"\] {re.escape(ticket_id)}\s", line))
                      for line in lines for _, ticket_id in MIXED_CASE_TICKETS)
    comparison.require_cases(name, MIXED_CASE_ORDER_CASE, listed)
    print(f"  홈 {name}: {MIXED_CASE_ORDER_CASE} 사례 {len(MIXED_CASE_ORDER_ARGV)}, 목록에 나온 더한 티켓 줄 {listed}")


def engine_copy(place: Path) -> None:
    """그 자리에 엔진 사본을 둔다(추적하지 않는 파일). Python 판을 그 자리 기준으로 부르기 위해서다."""
    shutil.copytree(REPO_ROOT / ".project_manager" / "tools", place / ".project_manager" / "tools",
                    ignore=shutil.ignore_patterns("__pycache__"), dirs_exist_ok=True)


def run_owning_home_cases(name: str, home: Path, work: Path, environment: dict[str, str],
                          comparison: Comparison) -> None:
    """소유 PM 홈 해석. Python 판은 그 자리의 엔진(`<자리>/.project_manager/tools/board.py`), Rust 판은 `--home <자리>`."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))["owning_home"]
    base = work / f"{name}-owning"
    base.mkdir()
    linked = base / "linked"
    run_checked(["git", "-C", str(home), "worktree", "add", "-q", "--detach", str(linked)], work, environment)
    slot = base / "slot"
    bare = home / ".repos" / f"{CODE_REPO_NAME}.git"
    run_checked(["git", "-C", str(bare), "worktree", "add", "-q", "--detach", str(slot), "main"], work, environment)
    engine_copy(slot)
    # 두 자리의 local.conf 는 막는 구표기 키라 어느 판이 읽으면 실패한다. 두 판 모두 소유 PM 홈의 것을 읽어야 같다.
    for place in (linked, slot):
        (place / ".project_manager" / "local.conf").write_text("user=decoy\n", encoding="utf-8", newline="\n")
    first = ticket_ids(home)[0][1]
    count = 0
    for label, place in (("홈 git 의 연결 작업 폴더", linked), ("공용 저장소 작업 폴더", slot)):
        for argv in [*spec["argv"], ["show", first]]:
            compare_case(name, f"소유 홈({label}): {' '.join(argv)}", [sys.executable, engine_tool(place, "board.py"), *argv],
                         [*rust_board(place), *argv], place, environment, comparison)
            count += 1
    comparison.require_cases(name, "소유 홈", count)
    print(f"  홈 {name}: 소유 홈 사례 {count}")


def run_owning_home_reject_cases(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """소유 PM 홈을 정하지 못하는 자리 셋. 두 판 모두 `[중단]` 과 종료 코드 1 이어야 한다."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))["owning_home"]
    base = work / "owning-reject"
    base.mkdir()
    outside = base / "outside"
    run_checked(["git", "-C", str(make_code_repository(base, "outside", environment)), "worktree", "add", "-q",
                 "--detach", str(outside), "main"], work, environment)
    broken = base / "broken"
    broken.mkdir()
    (broken / ".git").write_text("not a pointer\n", encoding="utf-8")
    homeless = base / "homeless"
    homeless_bare = homeless / ".repos" / f"{CODE_REPO_NAME}.git"
    homeless_bare.parent.mkdir(parents=True)
    run_checked(["git", "clone", "-q", "--bare", str(make_code_repository(base, "homeless", environment)),
                 str(homeless_bare)], work, environment)
    homeless_slot = homeless / "work" / "code_1"
    run_checked(["git", "-C", str(homeless_bare), "worktree", "add", "-q", "--detach", str(homeless_slot), "main"],
                work, environment)
    places = (("공용 저장소가 .repos 밖", outside), ("깨진 .git 포인터", broken), (".project_manager 없는 홈", homeless_slot))
    for label, place in places:
        engine_copy(place)
        for argv in spec["argv"]:
            compare_case("거절", f"소유 홈({label}): {' '.join(argv)}", [sys.executable, engine_tool(place, "board.py"), *argv],
                         [*rust_board(place), *argv], place, environment, comparison)
    comparison.require_cases("거절", "소유 홈 거절", len(places) * len(spec["argv"]))
    print(f"  소유 홈 거절 사례 {len(places) * len(spec['argv'])}")


# 합성 홈의 code-reviewer 라운드 본문(must-fix finding 하나, 판 3 블록).
SYNTH_REVIEW_FINDING = {
    "id": "F-001", "class": "implementation-defect", "severity": "must-fix", "authority": "티켓 완료 조건",
    "evidence": "x.py 의 값이 틀린다", "recommendation": "값을 고친다",
    "fix_contract": {"location": "x.py:1", "failure": "값이 틀린다", "design": "값을 고친다", "test": "tests/test_x.py",
                     "command": "python3 -m pytest tests/test_x.py -q", "expected": "1 passed"},
    "design_change": False,
}
SYNTH_ROUND_DATE = "2026-12-10"


def overlay_round_files(home: Path, issued: list[str]) -> None:
    """막힌 티켓(`issued[2]`)의 rounds 폴더에 그 홈 엔진으로 만든 라운드 파일 셋을 커밋하지 않고 둔다.

    01-architect 는 빈 양식 그대로(대기), 02-developer 는 빈 양식 뒤에 산출 한 줄, 03-code-reviewer 는 must-fix 절과
    판정 줄과 판 3 `pm-review-v1` 블록이다.
    """
    engine = str(home / ".project_manager" / "tools")
    sys.path.insert(0, engine)
    try:
        from pm_engine.app import round_form
        from pm_engine.domain import review_form, round_rules
    finally:
        sys.path.remove(engine)

    def header(role: str) -> str:
        return round_rules.render_round_header(role, today=SYNTH_ROUND_DATE) + "\n\n"

    payload = {"version": review_form.PM_REVIEW_VERSION, "findings": [SYNTH_REVIEW_FINDING], "confirmations": []}
    review_body = (
        "## must-fix\n- F-001 x.py 의 값이 틀린다\n\n판정: 반려\n\n"
        f"```{review_form.PM_REVIEW_BLOCK}\n{json.dumps(payload, ensure_ascii=False)}\n```\n"
    )
    files = (
        ("01-architect.md", header("architect") + round_form.render_ticket_growth_section_form("architect", "")),
        ("02-developer.md", header("developer") + round_form._render_developer_round_form_body((), None) + "\n실산출\n"),
        ("03-code-reviewer.md", header("code-reviewer") + review_body),
    )
    rounds = tickets_dir(home) / "rounds" / issued[2]
    rounds.mkdir(parents=True, exist_ok=True)
    for name, text in files:
        (rounds / name).write_bytes(text.encode("utf-8"))


# 리뷰 상태 덧씌우기가 S 의 요약에 만들어야 하는 줄 종류(하나라도 없으면 덧씌우기가 실패로 끝난다).
REVIEW_SUMMARY_LINE_KINDS = (
    "돌려받기 거부(판정 범위 제외)", "PM=accepted", "PM=rejected", "PM=decision-required", "PM=미판정",
    "severity=미기재", "확인=", "versioned block 없음", "finding 0건", "⚠ 요약 불가",
)


def overlay_review_state_rounds(home: Path, issued: list[str]) -> None:
    """S 의 open 티켓(`issued[5]`)과 done 티켓(`issued[3]`)에 판정·확인 블록 라운드를 커밋하지 않고 둔다.

    라운드는 그 홈 엔진의 헤더·빈 양식·거부 표시로 만들고, 두 티켓 파일 끝에 판정 블록(accepted, rejected,
    decision-required, finding_zero)과 기계 확인 블록을 덧붙인다. 덧씌운 뒤 그 홈 엔진의 요약에 줄 종류
    `REVIEW_SUMMARY_LINE_KINDS` 가 모두 있는지 확인한다(갈래가 조용히 빠지지 않게).
    """
    engine = str(home / ".project_manager" / "tools")
    sys.path.insert(0, engine)
    try:
        from pm_engine.app import round_form
        from pm_engine.domain import review_contract, review_form, review_state, round_rules
    finally:
        sys.path.remove(engine)

    def header(role: str) -> str:
        return round_rules.render_round_header(role, today=SYNTH_ROUND_DATE) + "\n\n"

    def fence(kind: str, payload: dict) -> str:
        return f"```{kind}\n{json.dumps(payload, ensure_ascii=False)}\n```\n"

    def finding(finding_id: str, severity: str | None, version: int = 3) -> dict:
        value = dict(SYNTH_REVIEW_FINDING, id=finding_id)
        if severity is None:
            del value["severity"]
        else:
            value["severity"] = severity
        if version < 3:
            del value["fix_contract"]
        return value

    def review(payload_findings: list, confirmations: list, version: int = 3) -> dict:
        return {"version": version, "findings": payload_findings, "confirmations": confirmations}

    def verify(finding_id: str) -> str:
        row = {"id": finding_id, "machine_verifiable": True, "command": SYNTH_REVIEW_FINDING["fix_contract"]["command"],
               "expected": "1 passed", "before": "1 failed", "reason": ""}
        return fence(review_form.PM_REVIEW_VERIFY_BLOCK, {"version": 1, "verifications": [row]})

    def decision(finding_id: str, verdict: str, prerequisite: str = "") -> dict:
        return {"id": finding_id, "decision": verdict, "reason": "대조", "scope": "x.py" if verdict == "accepted" else "",
                "prerequisite": prerequisite}

    resolved = {"id": "F-001", "status": "resolved", "evidence": "다시 돌려 통과"}
    machine = {"id": "F-001", "status": "resolved", "command": SYNTH_REVIEW_FINDING["fix_contract"]["command"],
               "observed": "1 passed in 0.10s"}
    reject = "## must-fix\n- F-001 x.py 의 값이 틀린다\n\n판정: 반려\n\n"
    passed = "## must-fix\n- 없음\n\n판정: 통과\n\n"
    open_rounds = (
        ("01-code-reviewer.md", header("code-reviewer") + "거부한 산출\n"
         + review_contract.pm_review_refused_line("code-reviewer") + "\n"),
        ("02-code-reviewer.md", header("code-reviewer") + reject + fence(review_form.PM_REVIEW_BLOCK, review(
            [finding("F-001", "must-fix"), finding("F-002", "should-fix"), finding("F-003", "suggestion"),
             finding("F-004", "must-fix")], []))),
        ("03-developer.md", header("developer") + "구현 산출\n\n" + verify("F-001")),
        ("04-code-reviewer.md", header("code-reviewer") + passed + fence(review_form.PM_REVIEW_BLOCK,
                                                                           review([], [resolved]))),
        ("05-additional-reviewer.md", header("additional-reviewer") + fence(review_form.PM_REVIEW_BLOCK, review(
            [finding("X-001", None, version=1)], [], version=1))),
        ("06-code-reviewer.md", header("code-reviewer") + "산문만 남긴 리뷰\n"),
        ("07-additional-reviewer.md", header("additional-reviewer") + passed + fence(review_form.PM_REVIEW_BLOCK,
                                                                                       review([], []))),
        ("08-code-reviewer.md", header("code-reviewer") + reject
         + fence(review_form.PM_REVIEW_BLOCK, review([], [])) + fence(review_form.PM_REVIEW_BLOCK, review([], []))),
        ("09-developer.md", header("developer") + round_form._render_developer_round_form_body((), None)),
    )
    open_tail = (
        fence(review_form.PM_REVIEW_DISPOSITION_BLOCK, {"version": 1, "reviewer_ordinal": 2, "dispositions": [
            decision("F-001", "accepted"), decision("F-002", "rejected"),
            decision("F-003", "decision-required", "[[ADR-0001]] 결정 대기")]})
        + fence(review_form.PM_REVIEW_DISPOSITION_BLOCK, {"version": 1, "reviewer_role": "additional-reviewer",
                                                          "reviewer_ordinal": 7, "finding_zero": "accepted"})
        + fence(review_form.PM_REVIEW_CONFIRMATION_BLOCK, {"version": 1, "round": 3, "confirmations": [machine]})
    )
    done_rounds = (
        ("01-code-reviewer.md", header("code-reviewer") + reject + fence(review_form.PM_REVIEW_BLOCK, review(
            [finding("F-001", "must-fix")], []))),
        ("02-developer.md", header("developer") + "구현 산출\n\n" + verify("F-001")),
        ("03-code-reviewer.md", header("code-reviewer") + passed + fence(review_form.PM_REVIEW_BLOCK,
                                                                           review([], [resolved]))),
    )
    # done 티켓은 03 리뷰의 해소 확인으로 닫는다(수락한 지적이 정상으로 읽히는 갈래). 기계 확인 블록을 두면 03 확인이
    # 올린 확인 하한(3) 뒤가 아닌 round 2 라 손상이 된다.
    done_tail = fence(review_form.PM_REVIEW_DISPOSITION_BLOCK, {"version": 1, "reviewer_ordinal": 1, "dispositions": [
        decision("F-001", "accepted")]})
    tickets = tickets_dir(home)
    summaries = []
    for ticket_id, status, rounds, tail in ((issued[5], "open", open_rounds, open_tail),
                                            (issued[3], "done", done_rounds, done_tail)):
        (ticket_path,) = sorted((tickets / status).glob(f"{ticket_id}-*.md"))
        ticket_text = ticket_path.read_text(encoding="utf-8")
        ticket_path.write_bytes((ticket_text + "\n" + tail).encode("utf-8"))
        folder = tickets / "rounds" / ticket_id
        folder.mkdir(parents=True, exist_ok=True)
        for file_name, text in rounds:
            (folder / file_name).write_bytes(text.encode("utf-8"))
        summaries.append(review_state.render_pm_review_summary(
            ticket_path.read_text(encoding="utf-8"), round_form.load_rounds(tickets, ticket_id)))
    missing = [kind for kind in REVIEW_SUMMARY_LINE_KINDS if not any(kind in summary for summary in summaries)]
    if missing:
        raise RuntimeError(f"리뷰 상태 덧씌우기가 만들지 못한 요약 줄 종류: {missing}")
    # done 티켓은 수락한 지적이 정상으로 읽혀야 한다(리뷰 상태 비교에 정상 갈래가 있게). 손상이면 여기서 실패로 끝난다.
    (done_path,) = sorted((tickets / "done").glob(f"{issued[3]}-*.md"))
    review_state.parse_pm_review_accepted(done_path.read_text(encoding="utf-8"), round_form.load_rounds(tickets, issued[3]))


def compare_review_records(name: str, home: Path, work: Path, environment: dict[str, str],
                           comparison: Comparison) -> None:
    """홈의 tickets 아래 `.md` 마다 리뷰 기록 해석(블록 읽기·행 해석·판정)을 두 판으로 적어 비교한다.

    Python 쪽은 저장소 엔진의 `gen_review_cases.py --tickets`(비교 대상은 옮기는 Python 코드다), Rust 쪽은
    `review_records` 예제가 같은 줄 순서로 적는다. 줄 수가 다르면 그 자리에서 실패로 끝난다.
    """
    python_out = work / f"{name}-review.hex"
    rust_out = work / f"{name}-review-rs.hex"
    run_checked([sys.executable, str(TWOWAY_DIR / "gen_review_cases.py"), "--tickets", str(tickets_dir(home)),
                 "--out", str(python_out)], home, environment)
    run_checked([str(RUST_REVIEW_RECORDS), str(python_out), str(rust_out)], home, environment)
    python_lines = python_out.read_text(encoding="utf-8").splitlines()
    rust_lines = rust_out.read_text(encoding="utf-8").splitlines()
    if len(python_lines) != len(rust_lines):
        raise RuntimeError(f"리뷰 기록 줄 수가 다릅니다({name}): Python {len(python_lines)}, Rust {len(rust_lines)}")
    differing = 0
    for python_line, rust_line in zip(python_lines, rust_lines):
        group, input_hex, python_record = python_line.split("\t")
        relative = json.loads(bytes.fromhex(input_hex).decode("utf-8"))[0]
        row = {"home": name, "case": f"리뷰 기록: {relative}"}
        # 묶음·입력·기록 세 칸이 모두 같아야 같음이다.
        if group == "real" and rust_line == python_line:
            row["verdict"] = "같음"
            comparison.add(row, None)
            continue
        differing += 1
        row.update(verdict="설명 안 된 차이", detail="기록 다름")
        rust_record = rust_line.split("\t")[-1]
        comparison.add(row, (bytes.fromhex(python_record), b"", bytes.fromhex(rust_record), b""))
    comparison.require_cases(name, "리뷰 기록", len(python_lines))
    print(f"  홈 {name}: 리뷰 기록 파일 {len(python_lines)}개, 다른 기록 {differing}개")


def compare_review_state(name: str, home: Path, work: Path, environment: dict[str, str],
                         comparison: Comparison) -> None:
    """라운드가 있는 티켓마다 리뷰 상태(요약, 수락한 지적, 선언, 남은 건수, 완료 판정 사유, 증거)를 두 판으로 적어 비교한다.

    Python 쪽은 저장소 엔진의 `gen_review_state_cases.py --tickets`, Rust 쪽은 `review_state_records` 예제가 같은 줄
    순서로 적는다. 줄 수가 다르면 그 자리에서 실패로 끝난다. 라운드가 있는 홈(S, real)에서만 부른다.
    """
    python_out = work / f"{name}-review-state.hex"
    rust_out = work / f"{name}-review-state-rs.hex"
    run_checked([sys.executable, str(TWOWAY_DIR / "gen_review_state_cases.py"), "--tickets", str(tickets_dir(home)),
                 "--out", str(python_out)], home, environment)
    run_checked([str(RUST_REVIEW_STATE_RECORDS), str(python_out), str(rust_out)], home, environment)
    python_lines = python_out.read_text(encoding="utf-8").splitlines()
    rust_lines = rust_out.read_text(encoding="utf-8").splitlines()
    if len(python_lines) != len(rust_lines):
        raise RuntimeError(f"리뷰 상태 줄 수가 다릅니다({name}): Python {len(python_lines)}, Rust {len(rust_lines)}")
    differing = 0
    for python_line, rust_line in zip(python_lines, rust_lines):
        group, input_hex, python_record = python_line.split("\t")
        relative = json.loads(bytes.fromhex(input_hex).decode("utf-8"))[0]
        row = {"home": name, "case": f"리뷰 상태: {relative}"}
        # 묶음·입력·기록 세 칸이 모두 같아야 같음이다.
        if group == "real" and rust_line == python_line:
            row["verdict"] = "같음"
            comparison.add(row, None)
            continue
        differing += 1
        row.update(verdict="설명 안 된 차이", detail="기록 다름")
        rust_record = rust_line.split("\t")[-1]
        comparison.add(row, (bytes.fromhex(python_record), b"", bytes.fromhex(rust_record), b""))
    comparison.require_cases(name, "리뷰 상태", len(python_lines))
    print(f"  홈 {name}: 리뷰 상태 티켓 {len(python_lines)}개, 다른 기록 {differing}개")


def remove_tree(path: Path) -> None:
    def make_writable_and_retry(function, target, _error):
        # Windows 의 git 객체 파일은 읽기 전용이라 지우기 전에 쓰기 권한을 준다.
        os.chmod(target, stat.S_IWRITE)
        function(target)

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=make_writable_and_retry)
    else:
        shutil.rmtree(path, onerror=make_writable_and_retry)


def compare_real_writes(real: Path, work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """실제 홈 사본에서 슬롯이 필요 없는 쓰는 명령 7단계. 안전 확인의 자체 시험과 안전 조건 넷을 모두 확인한 뒤에만 돌리고 어긋나면
    그 자리에서 실패로 끝난다(쓰는 단계 0, 종료 코드 1)."""
    count = real_copy_safety_check.run_self_check(copy_real_home, isolated_environment)
    print(f"  {real_copy_safety_check.PASS_LINE}: 갈래 {count}")
    board_cmd_cases.ensure_real_copy_safe(real, work, environment)
    origin = work / "real-board-origin.git"
    bares = [origin] if origin.exists() else []
    run_command_scenarios("real", real, work, [real, *bares], bares,
                          [("실제 홈 쓰기", board_cmd_cases.real_write_steps(real))], environment, comparison)


# ── 위임·리뷰·회귀 기록 쓰기 (R4-03, 구동기 `drecords_write.py`·Rust 예제 `drecords_write`) ──────────────
DRECORDS_PYTHON = TWOWAY_DIR / "drecords_write.py"
RUST_DRECORDS_WRITE = REPO_ROOT / "target" / "release" / "examples" / f"drecords_write{EXECUTABLE_SUFFIX}"
DRECORDS_WRITE_CASE = "위임 기록 쓰기"
DRECORDS_OBSERVE_CASE = "git 관측"
DRECORDS_CONCURRENT_CASE = "두 판 동시 쓰기"
DRECORDS_REWRITE_CASE = "위임 기록 다시 쓰기"
NON_COMMAND_CASES.update({DRECORDS_WRITE_CASE, DRECORDS_OBSERVE_CASE, DRECORDS_CONCURRENT_CASE, DRECORDS_REWRITE_CASE})
# 가리는 값: 16진 32자 토큰(uuid), 구동기 pid, 사본 홈 뿌리. 그 밖(시각·키 차례·이스케이프·권한)은 가리지 않는다.
DRECORDS_UUID_RE = re.compile(r"(?<![0-9a-f])[0-9a-f]{32}(?![0-9a-f])")
DRECORDS_PID_RE = re.compile(r"\Apid (\d+)\n")
# 두 판 동시 쓰기: 구동기마다 라운드 순번 예약 25번과 raw 기록 시작 15번(구동기 상수와 같다).
DRECORDS_CONCURRENT_RESERVATIONS = 25
DRECORDS_CONCURRENT_RAW_STARTS = 15
DRECORDS_CONCURRENT_TICKET = "T-0002"
# 다시 쓰기 대상(`.local` 기준): raw 기록, 리뷰 라운드 기록, 회귀·라이브 시험 기록.
DRECORDS_REWRITE_PATTERNS = ("raw_outputs.json", "review_rounds.json", "regression*.json", "live-test.json")


def drecords_python(job: str, tools: Path, out: Path, environment: dict[str, str], role: str = "py") -> list[str]:
    return [sys.executable, "-B", str(DRECORDS_PYTHON), job, "--tools", str(tools), "--out", str(out), "--role", role]


def drecords_rust(job: str, out: Path, role: str = "rs") -> list[str]:
    return [str(RUST_DRECORDS_WRITE), job, "--out", str(out), "--role", role]


def drecords_mask_pid(text: str, pid: str) -> str:
    """구동기 pid 를 설계 10.5절의 자리에서만 가린다: 출력 첫 줄, JSON 칸 `"pid": <n>`, 원문 예약 이름의 `_<n>_`
    (`pm_delegate_<하네스>_<n>_<uuid>`), 교체 임시 이름의 `.<n>.`(`.<라운드 이름>.<n>.<uuid>.tmp`). 그 밖의 같은 숫자는 두지 않는다."""
    text = re.sub(rf"\Apid {pid}\n", "pid <pid>\n", text)
    text = re.sub(rf'"pid": {pid}(?!\d)', '"pid": <pid>', text)
    text = re.sub(rf"(pm_delegate_[A-Za-z0-9-]+_){pid}_(?=[0-9a-f]{{32}})", r"\g<1><pid>_", text)
    return re.sub(rf"(\.md)\.{pid}\.(?=[0-9a-f]{{32}}\.tmp)", r"\g<1>.<pid>.", text)


class DrecordsMask:
    """한 판의 출력과 파일에서 uuid(처음 나온 차례), pid(설계 10.5절의 자리), 홈 뿌리를 가린다."""

    def __init__(self, stdout: str, roots: list[Path]):
        found = DRECORDS_PID_RE.match(stdout)
        self.pid = found.group(1) if found else None
        texts = {str(root) for root in roots} | {str(root.resolve()) for root in roots}
        # JSON 안의 이스케이프 꼴(Windows 역슬래시)을 먼저, 긴 뿌리를 먼저 바꾼다.
        self.roots = sorted(texts | {json.dumps(text)[1:-1] for text in texts}, key=len, reverse=True)
        self.uuids: dict[str, str] = {}

    def __call__(self, text: str) -> str:
        for root in self.roots:
            text = text.replace(root, "<HOME>")
        if self.pid is not None:
            text = drecords_mask_pid(text, self.pid)
        return DRECORDS_UUID_RE.sub(lambda found: self.uuids.setdefault(found.group(0), f"<uuid{len(self.uuids) + 1}>"), text)


def drecords_snapshot(root: Path, stdout: str) -> tuple[str, list[tuple[str, str, int | None]]]:
    """가린 출력과 `root` 아래 파일 (가린 상대 경로, 가린 내용, Unix 권한) 목록."""
    mask = DrecordsMask(stdout, [root])
    masked_stdout = mask(stdout)
    files = sorted((path for path in root.rglob("*") if path.is_file()),
                   key=lambda path: DRECORDS_UUID_RE.sub("U", path.relative_to(root).as_posix()))
    entries = []
    for path in files:
        mode = None if os.name == "nt" else stat.S_IMODE(path.stat().st_mode)
        relative = mask(path.relative_to(root).as_posix())
        entries.append((relative, mask(path.read_bytes().decode("utf-8", "surrogateescape")), mode))
    return masked_stdout, entries


def drecords_differences(python: tuple, rust: tuple) -> list[str]:
    differing = [] if python[0] == rust[0] else ["출력 줄"]
    python_files, rust_files = {item[0]: item for item in python[1]}, {item[0]: item for item in rust[1]}
    if python_files.keys() != rust_files.keys():
        differing.append(f"파일 목록: Python 만 {sorted(python_files.keys() - rust_files.keys())}, "
                         f"Rust 만 {sorted(rust_files.keys() - python_files.keys())}")
    for name in sorted(python_files.keys() & rust_files.keys()):
        if python_files[name][1] != rust_files[name][1]:
            differing.append(f"{name} 바이트")
        if python_files[name][2] != rust_files[name][2]:
            differing.append(f"{name} 권한 {python_files[name][2]:o} {rust_files[name][2]:o}")
    return differing


def drecords_row(comparison: Comparison, case: str, count: int, summary: str, differing: list[str],
                 outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
    comparison.require_cases("drecords", case, count)
    row = {"home": "drecords", "case": case, "summary": summary}
    if differing:
        row.update(verdict="설명 안 된 차이", detail=f"다른 것 {differing}")
    else:
        row["verdict"] = "같음"
    comparison.add(row, outputs)
    print(f"  {case}: {summary}, 다른 것 {len(differing)}개")


def compare_drecords_write(base: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> Path:
    """묶음 1 — 빈 홈 둘에서 두 구동기의 `write` 를 돌려 출력 줄, 파일 목록, 기록 바이트, 권한을 맞댄다. 0건 기준은 단계 줄 수다."""
    python_root, rust_root = base / "write-py", base / "write-rs"
    python_text = run_checked(drecords_python("write", tools, python_root, environment), base, environment)
    rust_text = run_checked(drecords_rust("write", rust_root), base, environment)
    python, rust = drecords_snapshot(python_root, python_text), drecords_snapshot(rust_root, rust_text)
    steps = sum(": ok" in line or ": 오류 " in line or " = " in line for line in python_text.splitlines())
    drecords_row(comparison, DRECORDS_WRITE_CASE, steps, f"단계 {steps}, 파일 {len(python[1])}",
                 drecords_differences(python, rust),
                 (python[0].encode("utf-8"), b"", rust[0].encode("utf-8"), b""))
    return python_root


def drecords_git(folder: Path, args: list[str], work: Path, environment: dict[str, str]) -> None:
    run_checked(["git", "-C", str(folder), *args], work, environment)


def make_drecords_observe(root: Path, environment: dict[str, str]) -> None:
    """묶음 2 의 저장소와 홈 — 커밋 있는 저장소(남은 변경 여러 꼴), 빈 브랜치, 작업 트리 둘과 사라진 트리, 라이브 시험 자리 일곱,
    묶음 기록 홈 둘(대여 기록 정상·손상)."""
    repos = root / "repos"
    committed = repos / "c"
    committed.mkdir(parents=True)
    git = lambda folder, *args: drecords_git(folder, list(args), root, environment)  # noqa: E731 — 짧은 도우미
    git(committed, "init", "-q", "-b", "main")
    (committed / "a.txt").write_text("1\n2\n", encoding="utf-8", newline="\n")
    (committed / "old.txt").write_text("o\n", encoding="utf-8", newline="\n")
    git(committed, "add", "-A")
    git(committed, "commit", "-qm", "c")
    (committed / "a.txt").write_text("1\n2\nnew\n", encoding="utf-8", newline="\n")
    git(committed, "mv", "old.txt", "new.txt")
    (committed / "s.txt").write_text("s\n", encoding="utf-8", newline="\n")
    git(committed, "add", "s.txt")
    for relative in ("한글-파일.md", "a b.md", "raw/spikes/new.md"):
        (committed / relative).parent.mkdir(parents=True, exist_ok=True)
        (committed / relative).write_text("x\n", encoding="utf-8", newline="\n")
    unborn = repos / "u"
    unborn.mkdir()
    git(unborn, "init", "-q", "-b", "main")
    git(committed, "worktree", "add", "-q", "-b", "task/x", str(repos / "w2"))
    git(committed, "worktree", "add", "-q", "--detach", str(repos / "gone"))
    shutil.rmtree(repos / "gone")
    (repos / "outside").mkdir()

    # 라이브 시험 기록 자리(R4-03, R7-06 설계 12.1절): 보호 훅 폴더는 꼴 `<뿌리>/.project_manager/.local/repo-hooks/<이름>` 에 두고, 뿌리에
    # Python 표지(`tools/board.py`)·Rust 표지(`install.json`)와 Python 이 읽는 `engine-root` 를 함께 둔다. wt-noboard 는 두 표지가 다 없는
    # 뿌리, wt-none 은 꼴이 다른 폴더, wt-rel 은 `..` 없는 상대 꼴 경로다(빈 첫 줄 사례는 sidecar 가 없어져 지웠다).
    live = root / "live"

    def hook_folder(engine_root: Path, name: str, markers: bool) -> Path:
        pm_dir = engine_root / ".project_manager"
        folder = pm_dir / ".local" / "repo-hooks" / name
        folder.mkdir(parents=True)
        if markers:
            (pm_dir / "tools").mkdir()
            (pm_dir / "tools" / "board.py").write_text("# 표지\n", encoding="utf-8")
            (pm_dir / "install.json").write_text("{}", encoding="utf-8")
        (folder / "engine-root").write_text(f"{engine_root}\n", encoding="utf-8", newline="\n")
        return folder

    hooks_ok = hook_folder(live / "engine", "ok", True)
    hooks_noboard = hook_folder(live / "noboard", "nb", False)
    (live / "hooks-none").mkdir()
    for name, hooks in (("wt-nohook", None), ("wt-ok", hooks_ok), ("wt-noboard", hooks_noboard),
                        ("wt-none", live / "hooks-none"), ("wt-rel", "rel")):
        folder = live / name
        folder.mkdir()
        git(folder, "init", "-q", "-b", "main")
        if hooks == "rel":
            hook_folder(folder / "rel", "r", True)
            git(folder, "config", "core.hooksPath", "rel/.project_manager/.local/repo-hooks/r")
        elif hooks is not None:
            git(folder, "config", "core.hooksPath", str(hooks))
    (live / "plain").mkdir()

    homes = root / "homes"
    seed = homes / "seed"
    seed.mkdir(parents=True)
    git(seed, "init", "-q", "-b", "main")
    (seed / "a.txt").write_text("1\n", encoding="utf-8", newline="\n")
    git(seed, "add", "-A")
    git(seed, "commit", "-qm", "c")
    other = homes / "other"
    other.mkdir()
    git(other, "init", "-q", "-b", "task/x")
    (other / "o.txt").write_text("o\n", encoding="utf-8", newline="\n")
    git(other, "add", "-A")
    git(other, "commit", "-qm", "o")
    clusters = {"a": "branch: ' task/y '\n", "main": "branch: main\n", "gone": "branch: task/none\n",
                "unlinked": "branch: '  '\n", "x": "branch: task/x\n"}
    for home_name, leases in (("h", None), ("broken", "{")):
        home = homes / home_name
        (home / ".project_manager" / "board" / "tickets" / "open").mkdir(parents=True)
        cluster_dir = home / ".project_manager" / "board" / "tickets" / "clusters"
        cluster_dir.mkdir()
        for cluster, body in clusters.items():
            (cluster_dir / f"C-{cluster}.md").write_text(f"---\nid: C-{cluster}\n{body}---\n", encoding="utf-8",
                                                          newline="\n")
        local = home / ".project_manager" / ".local"
        local.mkdir()
        if leases is None:
            for index, branch in ((1, "task/x"), (2, "task/y")):
                git(seed, "worktree", "add", "-q", "-b", branch, str(home / "work" / f"code_{index}"))
            slots = ["work/code_1", "work/code_2", "work/code_2", str(other), "", "work/absent_9"]
            leases = json.dumps({"leases": [{"slot": slot, "state": "leased"} for slot in slots]})
        (local / "worktree-leases.json").write_text(leases, encoding="utf-8", newline="\n")


def compare_drecords_observe(base: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """묶음 2 — 같은 저장소·홈을 두 구동기가 읽기만 하고 출력 줄을 맞댄다(가리는 값은 pid 뿐). 0건 기준은 단계 줄 수다."""
    root = base / "observe"
    make_drecords_observe(root, environment)
    python_text = run_checked(drecords_python("observe", tools, root, environment), base, environment)
    rust_text = run_checked(drecords_rust("observe", root), base, environment)
    python, rust = DrecordsMask(python_text, [])(python_text), DrecordsMask(rust_text, [])(rust_text)
    steps = sum(": ok" in line or ": 오류 " in line or " = " in line for line in python_text.splitlines())
    drecords_row(comparison, DRECORDS_OBSERVE_CASE, steps, f"단계 {steps}", [] if python == rust else ["출력 줄"],
                 (python.encode("utf-8"), b"", rust.encode("utf-8"), b""))


def compare_drecords_concurrent(base: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """묶음 3 — 한 홈에서 두 구동기를 함께 띄워 각자 라운드 순번 예약과 raw 기록 시작을 한다. 순번이 모두 다르고 raw 행이 모두
    남고 임시 파일이 남지 않아야 같음이다. 0건 기준은 끝난 구동기 수다."""
    root = base / "concurrent"
    (root / ".project_manager").mkdir(parents=True)
    argvs = (drecords_python("concurrent", tools, root, environment), drecords_rust("concurrent", root))
    children = [subprocess.Popen(argv, cwd=base, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE) for argv in argvs]
    results = [(child.communicate(), child.returncode) for child in children]
    finished = sum(code == 0 for _outputs, code in results)
    folder = root / "board" / "tickets" / "rounds" / DRECORDS_CONCURRENT_TICKET
    names = sorted(path.name for path in folder.iterdir()) if folder.is_dir() else []
    ordinals = {name.split("-", 1)[0] for name in names}
    record = root / ".project_manager" / ".local" / "raw_outputs.json"
    rows = json.loads(record.read_text(encoding="utf-8"))["records"] if record.is_file() else []
    models = {row.get("model") for row in rows}
    leftovers = sorted(path.name for path in root.rglob("*") if path.name.endswith(".tmp"))
    expected_rounds = DRECORDS_CONCURRENT_RESERVATIONS * len(argvs)
    expected_rows = DRECORDS_CONCURRENT_RAW_STARTS * len(argvs)
    differing = []
    if finished != len(argvs):
        differing.append(f"끝난 구동기 {finished}")
    if (len(names), len(ordinals), max(ordinals, default="")) != (expected_rounds, expected_rounds, f"{expected_rounds:02d}"):
        differing.append(f"라운드 파일 {len(names)}, 다른 순번 {len(ordinals)}")
    if (len(rows), len(models)) != (expected_rows, expected_rows):
        differing.append(f"raw 행 {len(rows)}, 다른 모델 {len(models)}")
    if leftovers:
        differing.append(f"남은 임시 파일 {leftovers}")
    (python_out, python_err), _ = results[0]
    (rust_out, rust_err), _ = results[1]
    drecords_row(comparison, DRECORDS_CONCURRENT_CASE, finished,
                 f"구동기 {finished}, 라운드 파일 {len(names)}, raw 행 {len(rows)}, 남은 임시 파일 {len(leftovers)}",
                 differing, (python_out, python_err, rust_out, rust_err))


def compare_drecords_rewrite(base: Path, tools: Path, sources: list[tuple[str, Path]], environment: dict[str, str],
                             comparison: Comparison) -> None:
    """묶음 4 — 홈마다 `.local` 의 raw 기록·리뷰 라운드 기록·회귀·라이브 시험 기록을 사본 둘에 복사하고 두 구동기가 잠금 안에서
    읽어 그대로 다시 쓴 결과(출력 줄, 파일 목록, 바이트)를 맞댄다. 원 홈은 고치지 않는다. 0건 기준은 비교한 기록 파일 수다."""
    total = unchanged = 0
    differing: list[str] = []
    outputs = [b"", b"", b"", b""]
    for name, home in sources:
        source = home / ".project_manager" / ".local"
        relatives = sorted({path.name for pattern in DRECORDS_REWRITE_PATTERNS for path in source.glob(pattern)
                            if path.is_file()})
        if not relatives:
            continue
        snapshots = []
        for side, argv_of in (("py", lambda out: drecords_python("rewrite", tools, out, environment)),
                              ("rs", lambda out: drecords_rust("rewrite", out))):
            root = base / "rewrite" / name / side
            local = root / ".project_manager" / ".local"
            local.mkdir(parents=True)
            for relative in relatives:
                shutil.copyfile(source / relative, local / relative)
            text = run_checked(argv_of(root), base, environment)
            snapshots.append(drecords_snapshot(root, text))
            outputs[0 if side == "py" else 2] += text.encode("utf-8")
            if side == "py":
                unchanged += sum((local / relative).read_bytes() == (source / relative).read_bytes()
                                 for relative in relatives)
        total += len(relatives)
        differing += [f"{name}: {item}" for item in drecords_differences(*snapshots)]
    drecords_row(comparison, DRECORDS_REWRITE_CASE, total, f"기록 파일 {total}, 원본과 같은 파일 {unchanged}", differing,
                 tuple(outputs))


def compare_drecords(work: Path, tools: Path, homes: list[tuple[str, Path]], environment: dict[str, str],
                     comparison: Comparison) -> None:
    """위임·리뷰·회귀 기록의 사례 묶음 넷. 묶음 4 의 대상은 묶음 1 의 Python 결과 홈과 `homes`(대조 홈, 실제 홈 사본)다."""
    base = work / "drecords"
    base.mkdir()
    written = compare_drecords_write(base, tools, environment, comparison)
    compare_drecords_observe(base, tools, environment, comparison)
    compare_drecords_concurrent(base, tools, environment, comparison)
    compare_drecords_rewrite(base, tools, [("write", written), *homes], environment, comparison)


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Python 판과 Rust 판의 board list·show 대조")
    parser.add_argument("--work", type=Path, help="작업 폴더(없는 자리). 주면 끝나도 남긴다")
    parser.add_argument("--real-home", type=Path, help="PM 홈. 그 .project_manager 사본으로 대조를 더 돈다")
    arguments = parser.parse_args(argv)
    if arguments.work is not None and arguments.work.exists():
        parser.error(f"--work 자리가 이미 있습니다: {arguments.work}")
    if arguments.real_home is not None and not (arguments.real_home / ".project_manager").is_dir():
        parser.error(f"--real-home 에 .project_manager 가 없습니다: {arguments.real_home}")
    return arguments


def r210_scenarios(home: Path, drafts: bool) -> list[tuple[str, list[dict]]]:
    """R2-10 시나리오(설계 표 11-2) — 만들기 앞부분과 거절, idea, 접두, promote-scope."""
    cases = board_cmd_cases
    return [("R2-10 시나리오 1 앞부분", cases.r210_scenario_one(home, drafts)),
            ("R2-10 시나리오 1 거절", cases.r210_rejects(home, drafts)),
            ("R2-10 시나리오 3 idea", cases.r210_idea()),
            ("R2-10 시나리오 4 접두", cases.r210_prefix(home)),
            ("R2-10 시나리오 5 promote-scope", cases.r210_promote_scope())]


def r210_mixed(home: Path, drafts: bool) -> list[tuple[str, list[dict], int]]:
    """섞인 시나리오 — 시나리오 1 앞부분은 claim 까지, 접두 시나리오는 승인한 rename 까지 앞 판으로 돈다."""
    cases = board_cmd_cases
    one = cases.r210_scenario_one(home, drafts)
    prefix = cases.r210_prefix(home)
    claim_at = next(index for index, one_step in enumerate(one) if one_step["argv"][0] == "claim") + 1
    rename_at = next(index for index, one_step in enumerate(prefix) if one_step["label"] == "rename 승인") + 1
    return [("R2-10 섞인 시나리오 1", one, claim_at), ("R2-10 섞인 시나리오 4", prefix, rename_at)]


DEXEC_CASES = [f"{dexec_drive.CASE_NAME} {case[0]}" for case in dexec_drive.CASES]
NON_COMMAND_CASES.update(DEXEC_CASES)


def compare_dexec(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """위임 시도 한 번 — 사례(`dexec_drive.CASES`)마다 두 판의 결과(정규화 뒤)가 같고 남은 파일·손자가 없어야 같음이다."""
    def row_for(name: str, differing: list[str], applied: list[str], outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        row = {"home": "dexec", "case": f"{dexec_drive.CASE_NAME} {name}", "summary": name}
        if differing:
            row.update(verdict="설명 안 된 차이", detail=f"다른 것 {differing}")
        elif applied:
            row.update(verdict="알려진 차이", rules=applied)
        else:
            row["verdict"] = "같음"
        comparison.add(row, outputs)

    dexec_drive.compare_dexec(work, tools, RUST_DEXEC_DRIVE, environment, comparison, row_for)


NON_COMMAND_CASES.update(reviewer_drive.case_names())


def compare_reviewer(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """추가 리뷰어(R4-07) — diff 만들기·대상 저장소 해소·리뷰어 실행 사례마다 두 판의 결과(정규화 뒤)가 같고, 실행 사례는 남은 전달
    폴더·손자가 없어야 같음이다."""
    def row_for(name: str, differing: list[str], outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        row = {"home": "reviewer", "case": f"{reviewer_drive.CASE_NAME} {name}", "summary": name}
        if differing:
            row.update(verdict="설명 안 된 차이", detail=f"다른 것 {differing}")
        else:
            row["verdict"] = "같음"
        comparison.add(row, outputs)

    reviewer_drive.compare_reviewer(work, tools, RUST_REVIEWER_DRIVE, environment, comparison, row_for)


def compare_dprep(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """위임 사본 준비·돌려받기·조회·놓기(R4-08) — 묶음(`dprep_drive.BUNDLES`)마다 두 판의 단계 줄과 끝 상태가 같아야 같음이다."""
    def row_for(name: str, equal: bool, outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        case = f"{dprep_drive.CASE_NAME} {name}"
        NON_COMMAND_CASES.add(case)
        row = {"home": "dprep", "case": case, "summary": name, "verdict": "같음" if equal else "설명 안 된 차이"}
        if not equal:
            row["detail"] = "단계 줄이나 끝 상태가 다르다"
        comparison.add(row, outputs)

    total, same, ends_equal = dprep_drive.compare_dprep(work, tools, RUST_DPREP_DRIVE, environment, row_for)
    comparison.require_cases("dprep", dprep_drive.CASE_NAME, total)
    print(f"  위임 사본 대조: 단계 {total}개(같음 {same}), 끝 상태 {'같음' if ends_equal else '다름'}")


def compare_delegate_run(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """위임 실행(R4-09) — 사례(`cases/stage4-r409.json`)마다 `pm_delegate.py` 와 `pm delegate` 를 같은 홈·같은 가짜 하네스로 돌린다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(name: str, verdict: str, applied: list[str] | None, detail: str | None,
                outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        counts[verdict] += 1
        row = {"home": "delegate-run", "case": f"{delegate_run_cases.CASE_NAME} {name}", "verdict": verdict}
        if applied:
            row["rules"] = applied
        if detail:
            row["detail"] = detail
        comparison.add(row, outputs)

    total = delegate_run_cases.compare_delegate_run(work, tools, RUST_PM, RUST_FAKE_HARNESS, environment, rules.explain, row_for)
    comparison.require_cases("delegate-run", delegate_run_cases.CASE_NAME, total)
    print(f"  위임 실행 대조: 사례 {total}개(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']})")

def compare_finrec(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """완료 기록(R4-12) — 사례(`finrec_cases.CASES`)마다 두 판이 같은 꼴로 따로 만든 홈에서 구동기를 돌려 결과와 끝 상태를 맞댄다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(name: str, differing: list[str], outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        case = f"{finrec_cases.CASE_NAME} {name}"
        NON_COMMAND_CASES.add(case)
        verdict = "설명 안 된 차이" if differing else "같음"
        counts[verdict] += 1
        row = {"home": "finrec", "case": case, "summary": name, "verdict": verdict}
        if differing:
            row["detail"] = f"다른 것 {differing}"
        comparison.add(row, outputs)

    total = finrec_cases.compare_finrec(work, tools, RUST_FINREC_DRIVE, environment, row_for)
    comparison.require_cases("finrec", finrec_cases.CASE_NAME, total)
    print(f"  완료 기록 대조: 사례 {total}개(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']})")


def compare_close(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """묶음 종결(R4-13) — 사례(`close_cases.CASES`)마다 두 판이 같은 꼴로 따로 지은 홈에서 `ticket_finish.py` 와 `pm finish` 를 돌려
    출력·종료 코드·끝 상태를 맞댄다. 알려진 차이는 `rules.explain_close` 의 D 번호 규칙이다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(name: str, verdict: str, applied: list[str] | None, detail: str | None,
                outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        case = f"{close_cases.CASE_NAME} {name}"
        NON_COMMAND_CASES.add(case)
        counts[verdict] += 1
        row = {"home": "B", "case": case, "summary": name, "verdict": verdict}
        if applied:
            row["rules"] = applied
        if detail:
            row["detail"] = detail
        comparison.add(row, outputs)

    total = close_cases.compare_close(work, tools, RUST_PM, environment, rules.explain_close, row_for)
    comparison.require_cases("B", close_cases.CASE_NAME, total)
    print(f"  홈 B: 묶음 종결 사례 {total}(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']})")


def compare_delegate_sub(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """위임 하위 명령(R4-10) — 시나리오(`cases/stage4-r410.json`)마다 `pm_delegate.py`·`pm_config.py` 와 `pm delegate`·`pm config` 를
    같은 홈에서 차례로 돌리고, 채널 판정은 두 판 구동기가 같은 입력으로 `decide` 를 부른다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(name: str, verdict: str, applied: list[str] | None, detail: str | None,
                outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        counts[verdict] += 1
        row = {"home": "delegate-sub", "case": f"{delegate_sub_cases.CASE_NAME} {name}", "verdict": verdict}
        if applied:
            row["rules"] = applied
        if detail:
            row["detail"] = detail
        comparison.add(row, outputs)

    total, excluded = delegate_sub_cases.compare_delegate_sub(work, tools, RUST_PM, environment, rules.explain, row_for)
    comparison.require_cases("delegate-sub", delegate_sub_cases.CASE_NAME, total)
    print(f"  위임 하위 명령 대조: 사례 {total}개(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']}), 뺀 단계 {len(excluded)}: {', '.join(excluded)}")
    inputs, same, differing = delegate_sub_cases.compare_channel(work, tools, RUST_CHANNEL_DRIVE, environment)
    comparison.require_cases("delegate-sub", delegate_sub_cases.CHANNEL_CASE_NAME, inputs)
    for index, line in enumerate(differing):
        comparison.add({"home": "delegate-sub", "case": f"{delegate_sub_cases.CHANNEL_CASE_NAME} {index}", "verdict": "설명 안 된 차이",
                        "detail": line}, None)
    print(f"  채널 판정 대조: 입력 {inputs}개(같음 {same}, 설명 안 된 차이 {len(differing)})")


def compare_reviewer_cmd(work: Path, tools: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """추가 리뷰어 명령(R4-11) — 사례(`reviewer_cmd_cases.cases()`)마다 Python 드라이버와 `pm_drive -- additional-reviewer` 를 같은 홈·
    같은 가짜 하네스·같은 고정 시각으로 돌린다. 묶음 일곱마다 0건이면 실패이고, 비교 칸마다 민감도를 본다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(group: str, name: str, verdict: str, applied: list[str] | None, detail: str | None,
                outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        counts[verdict] += 1
        row = {"home": "reviewer-cmd", "case": f"{reviewer_cmd_cases.CASE_NAME} {name}", "verdict": verdict}
        if applied:
            row["rules"] = applied
        if detail:
            row["detail"] = detail
        comparison.add(row, outputs)

    total, per_group, blind = reviewer_cmd_cases.compare_reviewer_cmd(
        work, tools, board_cmd_cases.RUST_DRIVER, RUST_FAKE_HARNESS, environment, rules.explain, row_for)
    for group, count in per_group.items():
        comparison.require_cases("reviewer-cmd", f"{reviewer_cmd_cases.CASE_NAME} {group}", count)
    if blind:
        comparison.add({"home": "reviewer-cmd", "case": f"{reviewer_cmd_cases.CASE_NAME} 민감도", "verdict": "설명 안 된 차이",
                        "detail": f"바꿔도 같음으로 판정한 칸: {', '.join(blind)}"}, None)
    print(f"  추가 리뷰어 명령 대조: 사례 {total}개(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']}), 민감도 빈 칸 {len(blind)}")


def compare_hook_channel(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """위임 채널 훅(R7-03, `hook_channel_cases.py`) — 사례마다 두 쪽 홈에 같은 설정·카드·관측 폴더를 놓고 Python 진입 파일과 Rust
    구동기를 같은 인자·표준 입력으로 돌려 종료 코드·표준 출력·표준 오류·관측 폴더를 맞댄다. 맞댄 사례가 0개면 0건 묶음이다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(name: str, verdict: str, applied: list[str] | None, detail: str | None,
                outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        counts[verdict] += 1
        case = f"{hook_channel_cases.CASE_NAME} {name}"
        NON_COMMAND_CASES.add(case)
        row = {"home": "hook-channel", "case": case, "verdict": verdict}
        if applied:
            row["rules"] = applied
        if detail:
            row["detail"] = detail
        comparison.add(row, outputs)

    total = hook_channel_cases.compare_hook_channel(work, RUST_HOOK_CHANNEL_DRIVE, environment, rules.explain,
                                                    rules._recorded_at_close, rules.RULE_RECORD_TIME, row_for)
    comparison.require_cases("hook-channel", hook_channel_cases.CASE_NAME, total)
    print(f"  위임 채널 훅 대조: 사례 {total}개(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']})")


def compare_hook_entries(work: Path, environment: dict[str, str], comparison: Comparison) -> None:
    """훅 진입(R7-07, `hook_cases.py`) — 묶음마다 같은 홈 A 에서 Python 어댑터 훅·기계 입력 명령과 Rust `pm hook …`·`pm board
    hook-tool|hook-context` 를 같은 차례로 돌려 단계마다 종료 코드·표준 출력·표준 오류를, 묶음 끝에 홈 파일 트리를 맞댄다. 민감도(Rust
    값을 바꿔도 "다름" 으로 잡히는가)가 비면 그 칸을 설명 안 된 차이로 남긴다."""
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}

    def row_for(name: str, verdict: str, applied: list[str] | None, detail: str | None,
                outputs: tuple[bytes, bytes, bytes, bytes]) -> None:
        counts[verdict] += 1
        case = f"{hook_cases.CASE_NAME} {name}"
        NON_COMMAND_CASES.add(case)
        row = {"home": "hooks", "case": case, "verdict": verdict}
        if applied:
            row["rules"] = applied
        if detail:
            row["detail"] = detail
        comparison.add(row, outputs)

    group_counts, blind = hook_cases.compare_hooks(work, make_home_a, remove_tree, environment, rules.explain, rules.explain_no_verdict,
                                                   rules.hook_python_notation, rules.hook_python_tree, row_for)
    for group, count in group_counts.items():
        comparison.require_cases("hooks", f"{hook_cases.CASE_NAME} {group}", count)
    for field in blind:
        row_for(f"민감도 {field}", "설명 안 된 차이", None, "Rust 값을 바꿔도 다름으로 잡지 못함", (b"", b"", b"", b""))
    print(f"  훅 진입 대조: 사례 {sum(group_counts.values())}개(같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']})")


def main(argv: list[str]) -> int:
    arguments = parse_arguments(argv)
    empty = empty_case_definitions()
    if empty:
        sys.stderr.write(f"[twoway] 사례 0건인 묶음(사례 파일 {CASES_FILE.name}): {', '.join(empty)}\n")
        return 1
    if not stage6_adapter.load_cases():
        sys.stderr.write(f"[twoway] 사례 0건인 묶음(사례 파일 {stage6_adapter.CASES_FILE.name}): adapter_config\n")
        return 1
    if not stage6_dist.load_cases():
        sys.stderr.write(f"[twoway] 사례 0건인 묶음(사례 파일 {stage6_dist.CASES_FILE.name}): upstream\n")
        return 1
    if not update.load_cases():
        sys.stderr.write(f"[twoway] 사례 0건인 묶음(사례 파일 {update.CASES_FILE.name}): update\n")
        return 1
    if not import_cases.load_cases():
        sys.stderr.write(f"[twoway] 사례 0건인 묶음(사례 파일 {import_cases.CASES_FILE.name}): import\n")
        return 1
    if not harness_ctx_cases.load_cases():
        sys.stderr.write(f"[twoway] 사례 0건인 묶음(사례 파일 {harness_ctx_cases.CASES_FILE.name}): harness_ctx\n")
        return 1
    build_rust()
    keep_work = arguments.work is not None
    if keep_work:
        arguments.work.mkdir(parents=True)
        work = arguments.work.resolve()
    else:
        work = Path(tempfile.mkdtemp(prefix="twoway-")).resolve()
    report_dir = work / "report"
    report_dir.mkdir()
    environment = isolated_environment(work)
    comparison = Comparison(report_dir)
    print(f"  규칙 자체 시험: {rules.self_check()}쌍")

    home_a, _ = make_home_a(work, environment)
    check_shipping(home_a, environment, comparison)
    compare_home("A", home_a, work, environment, comparison)
    cases = board_cmd_cases
    run_command_scenarios("A", home_a, work, [home_a, work / "A-cmd-linked"], [], [
        ("시나리오 1", cases.scenario_one(home_a, "C-T-0006", cases.A_DOD_OPEN)),
        ("시나리오 2", cases.scenario_two(home_a)),
        ("시나리오 5", cases.scenario_five(home_a, "../A-cmd-linked")),
        *cases.session_steps(),
        *r210_scenarios(home_a, drafts=False),
    ], environment, comparison)
    run_mixed_scenarios("A", home_a, work, [home_a], [], r210_mixed(home_a, drafts=False), environment, comparison)
    run_lint_damage("A", home_a, work, [home_a], [], environment, comparison)
    compare_mixed_case_order("A", home_a, environment, comparison)
    home_b, issued_b = make_home_b(work, environment)
    compare_home("B", home_b, work, environment, comparison)
    b_remote = work / "B-board.git"
    run_command_scenarios("B", home_b, work, [home_b, b_remote, work / "B-cmd-linked"], [b_remote], [
        ("시나리오 1", cases.scenario_one(home_b, "C-gen", cases.B_DOD_OPEN)),
        ("시나리오 2", cases.scenario_two(home_b)),
        ("시나리오 4", cases.scenario_four()),
        ("시나리오 5", cases.scenario_five(home_b, "../B-cmd-linked")),
        ("시나리오 6", cases.scenario_six(home_b, "C-gen")),
        *r210_scenarios(home_b, drafts=True),
        *board_sub_cases.scenarios(home_b),
    ], environment, comparison)
    run_mixed_scenarios("B", home_b, work, [home_b, b_remote], [b_remote], r210_mixed(home_b, drafts=True), environment,
                        comparison)
    run_lint_damage("B", home_b, work, [home_b, b_remote], [b_remote], environment, comparison)
    run_command_scenarios("원격 없는 홈", home_b, work, [home_b, b_remote], [b_remote],
                          [("시나리오 3", cases.scenario_three())], environment, comparison)
    overlay_synthetic_state(home_b, issued_b, environment)
    compare_home("S", home_b, work, environment, comparison)
    compare_review_state("S", home_b, work, environment, comparison)
    run_command_scenarios("S", home_b, work, [home_b, b_remote], [b_remote], [("S 거절", cases.s_reject_steps())],
                          environment, comparison)
    run_owning_home_reject_cases(work, environment, comparison)
    compare_clock(environment, comparison)
    compare_slot_git_drive(work, environment, comparison)
    compare_import_reading(work, environment, comparison)
    lint_cases.compare_rglob(work, environment, RUST_RGLOB_ORDER, comparison)
    home_d = doc_home.make_home_d(work, environment, REPO_ROOT, engine_tool)
    compare_doc_freshness("D", home_d, work, environment, comparison, require_findings=True)
    for name, failure_home in doc_home.make_failure_homes(work, home_d, environment):
        compare_doc_freshness(name, failure_home, work, environment, comparison)
        # 문서 판정 실패 홈의 `pm board lint` 명령 대조(T-1117 F-010).
        run_lint_cases(name, failure_home, environment, comparison)
    # 문서 판정 넷이 finding 을 내는 홈의 `pm board lint` 명령 대조(T-1117 F-010). 실패 홈을 만든 뒤에 돌린다(`refresh` 가
    # board.md 를 쓴다).
    run_lint_cases("D", home_d, environment, comparison)
    if arguments.real_home is not None:
        real = copy_real_home(arguments.real_home.resolve(), work, environment)
        compare_home("real", real, work, environment, comparison, generated=False, require_findings=True)
        compare_review_state("real", real, work, environment, comparison)
        compare_real_writes(real, work, environment, comparison)
    # 3단계 슬롯·task 조작(T-1116, `stage3.py`·`cases/stage3.json`). 실제 홈 사본이 있으면 그 사본에서도 돈다.
    stage3.compare_slot_ops(work, environment, comparison, work / "real" if arguments.real_home is not None else None)
    # 4단계 위임·리뷰·회귀 기록(R4-03). 다시 쓰기 대상은 대조 홈 A·B 와 실제 홈 사본이다.
    record_homes = [("A", home_a), ("B", home_b)] + ([("real", work / "real")] if arguments.real_home is not None else [])
    compare_drecords(work, Path(engine_tool(home_a, "")), record_homes, environment, comparison)
    # 4단계 위임 시도 한 번(R4-06). 가짜 하네스로 두 판이 같은 사례를 돈다.
    compare_dexec(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 4단계 추가 리뷰어 바탕(R4-07). 가짜 하네스로 두 판이 같은 diff·대상 저장소·실행 사례를 돈다.
    compare_reviewer(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 4단계 위임 사본 준비·돌려받기(R4-08). 두 판이 같은 꼴로 따로 만든 홈에서 같은 단계를 돈다.
    compare_dprep(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 4단계 위임 실행과 범위 감시(R4-09). 같은 홈·같은 가짜 하네스로 두 판의 평면 실행을 돈다.
    compare_delegate_run(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 4단계 완료 기록(R4-12, `finrec_cases.py`). 두 판이 같은 꼴로 따로 만든 홈에서 같은 사례를 돈다.
    compare_finrec(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 4단계 위임 하위 명령·설정 조회와 채널 판정(R4-10). 같은 홈에서 두 판의 하위 명령 시나리오를 돈다.
    compare_delegate_sub(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 4단계 추가 리뷰어 명령(R4-11). 같은 홈·같은 가짜 하네스로 두 판의 명령을 고정 시각 드라이버로 돈다.
    compare_reviewer_cmd(work, Path(engine_tool(home_a, "")), environment, comparison)
    # 7단계 위임 채널 훅과 Codex 관측(R7-03, `hook_channel_cases.py`). 두 쪽 홈에서 Python 진입 파일과 Rust 구동기가 같은 사례를 돈다.
    compare_hook_channel(work, environment, comparison)
    # 4단계 묶음 종결(R4-13, `close_cases.py`). 두 판이 같은 꼴로 따로 지은 홈에서 같은 사례를 돈다.
    compare_close(work, Path(engine_tool(home_a, "")), environment, comparison)
    stage3.compare_config_commands(work, environment, comparison, work / "real" if arguments.real_home is not None else None)
    # R3-06 task·현황·키 표·board init(T-1119, `stage3.py` 의 `compare_r306_commands`). 실제 홈 사본 단계는 `config_real` 에 있다.
    stage3.compare_r306_commands(work, environment, comparison)
    # 5단계 `pm handoff`(T-1139, `handoff.py`·`cases/handoff.json`).
    handoff.compare_handoff(work, environment, comparison)
    compare_shipcore(work, environment, comparison)
    # 5단계 `pm bootstrap`(R5-04, `bootstrap.py`·`cases/bootstrap.json`).
    bootstrap.compare_bootstrap(work, environment, comparison, make_home_b)
    # 5단계 `pm log`·`pm adr`·`pm domain`·`pm board verified-at-repin`(R5-02, `logadr.py`·`cases/logadr.json`).
    logadr.compare_logadr(work, environment, comparison)
    # 6단계 설치 파일 쓰기·에이전트 카드(R6-02, `stage6_install.py`·`cases/stage6_install.json`).
    stage6_install.compare_install(work, environment, comparison)
    # 6단계 어댑터 설정 판정·받아들이기와 현황 어댑터 절(R6-03, `stage6_adapter.py`·`cases/stage6.json`).
    stage6_adapter.compare_adapter(work, environment, comparison)
    # 6단계 `pm update`(R6-06, `update.py`·`cases/update.json`).
    update.compare_update(work, environment, comparison)
    # 6단계 `pm import`·`config add-harness`·`config apply`(R6-05, `import_cases.py`·`cases/stage6_import.json`).
    import_cases.compare_import(work, environment, comparison)
    # 7단계 하네스 설정 반영과 압축 한도 기록(R7-05, `harness_ctx_cases.py`·`cases/stage7-r705.json`).
    harness_ctx_cases.compare_harness_ctx(work, environment, comparison)
    # 6단계 `pm config upstream show|set`(R6-07 설계 20장, `stage6_dist.py`·`cases/stage6_dist.json`).
    stage6_dist.compare_dist(work, environment, comparison)
    # 7단계 도구 호출 가드 판정(R7-02, `guard_drive.py`·`cases/guard.json`).
    compare_guard_drive(work, environment, comparison)
    # 7단계 git 훅(R7-06, `githooks.py`). 두 판이 따로 만든 홈에서 실제 `git push`·`git commit` 이 훅을 거친다.
    githooks.compare_githooks(work, environment, comparison)
    # 7단계 하네스 훅 진입(R7-07, `hook_cases.py`). 같은 홈 A 에서 Python 어댑터 훅과 `pm hook …` 이 같은 단계를 돈다.
    compare_hook_entries(work, environment, comparison)

    (report_dir / "results.json").write_text(
        json.dumps(comparison.rows, ensure_ascii=False, indent=1), encoding="utf-8", newline="\n"
    )
    rc = comparison.exit_code()
    known = ", ".join(f"{name} {count}" for name, count in comparison.known_by_rule().items())
    print(f"  알려진 차이 규칙별 사례 수: {known}")
    if os.name == "nt":
        totals = comparison.powershell
        print(f"  PowerShell 받아 가기: 사례 {totals['cases']}, 표준 출력 줄 {totals['stdout_lines']}, "
              f"표준 오류 줄 {totals['stderr_lines']}")
    if rc == 0 and not keep_work:
        remove_tree(work)
    else:
        sys.stderr.write(f"[twoway] 작업 폴더: {work}\n")
    print(
        f"대조 결과: 홈 {len(comparison.homes)}, 사례 {len(comparison.rows)}, 같음 {comparison.count('같음')}, "
        f"알려진 차이 {comparison.count('알려진 차이')}, 설명 안 된 차이 {comparison.count('설명 안 된 차이')}"
    )
    return rc


if __name__ == "__main__":
    # 표준 출력·표준 오류를 UTF-8 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
