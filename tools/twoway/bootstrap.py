"""5단계 `pm bootstrap` 두 판 대조 사례 (T-1140 설계 20장). `twoway.py` 의 `main` 이 `compare_bootstrap` 을 부른다.

- 홈: 작업 폴더 안 `bootstrap/` 에 `make_home_b` 로 홈 B 를 만들고 홈 저장소를 커밋해 깨끗하게 둔다. 그 폴더를 `bootstrap.base` 로
  떠 두고 사례마다 되살린다. 홈 절대 경로에 `T-<숫자>` 꼴이 들면 멈춘다(Python 판이 경로의 티켓 번호를 claim 티켓으로 줍는다,
  설계 D10).
- 사례(`cases/bootstrap.json`): 준비 동작(`prep`, 이 파일의 `PREPARATIONS` 이름)을 한 번 한 뒤 그 상태를 떠 두고, Python 판
  (`python3 -B <홈>/.project_manager/tools/pm_bootstrap.py …`)으로 단계를 모두 돈다. 그 폴더를 옆으로 옮기고 사본을 같은 절대 경로에
  되놓아 Rust 판(`target/release/pm bootstrap …`)으로 같은 단계를 돈다. 두 판 모두 `--home` 없이 단계의 cwd 에서 홈을 찾는다.
- 단계마다 바로 앞에 세션 기록 바이트(`{"task": "<t>", "session": "<s>"}` 와 LF)를 두 판에 같게 쓴다(가드 훅 대신).
- 비교: 종료 코드, 표준 출력·오류(규칙 `rules.bootstrap_outputs`·`rules.explain`), 끝 상태(대여 기록, `tasks/*/pm_state.md`,
  세션 기록 폴더 파일 목록, PM 홈·board·슬롯의 HEAD).
- fetch 는 작업 폴더 안 bare 원격에만 간다. 시간 초과(20초)·git 실패 사례는 넣지 않는다(cargo 시험이 본다).
"""
import datetime
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import rules

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "bootstrap.json"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{EXECUTABLE_SUFFIX}"
CASE = "부트스트랩"
DEFAULT_TZ = "KST-9"
TICKET_IN_PATH_RE = re.compile(r"T-\d")
# 사례 파일이 쓰는 POSIX TZ 꼴(`KST-9`, `XXX-14`, `XXX+11`). 부호는 UTC 에서 뺄 시간이다.
POSIX_TZ_RE = re.compile(r"\A[A-Z]{3}([+-]?\d{1,2})\Z")
LOCAL = Path(".project_manager") / ".local"
CLAIMS = LOCAL / "task-session-claims"
LEASES = LOCAL / "worktree-leases.json"
SLOT = Path("work") / "code_1"
SECOND_SLOT = Path("work") / "code_2"
BOARD = Path(".project_manager") / "board"
LOG = Path(".project_manager") / "wiki" / "log" / "current.md"
DASHBOARD = Path(".project_manager") / "wiki" / "log" / "dashboard.md"
SESSION_SECTION = "## 세션 식별 (현재까지 사용된 이름)"
DASHBOARD_TEXT = ("# slot 대시보드 (수정형·현재 상태 기록·타 슬롯 byte 불변)\n\n## t2\n\n- 차수: PM 3차 (2026-12-01)\n"
                  "- 세션 요약: 다른 task\n\n## gone\n\n- 차수: PM 1차\n")
FIRST_HANDOFF = "\n## [2026-12-10] handoff | PM 1차 (task:t1) → 다음 PM 세션\n- 남은작업: 둘째 세션이 이어 간다\n"


def git(cwd: Path, environment: dict[str, str], *args: str) -> str:
    completed = subprocess.run(["git", *args], cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        sys.stderr.write(f"[twoway] 준비 git 실패 rc={completed.returncode}: {args} (cwd={cwd})\n")
        sys.stderr.write(completed.stderr.decode("utf-8", "replace"))
        raise subprocess.CalledProcessError(completed.returncode, args)
    return completed.stdout.decode("utf-8", "replace")


def python_tool(home: Path, environment: dict[str, str], tool: str, *args: str) -> None:
    argv = [sys.executable, "-B", str(home / ".project_manager" / "tools" / f"{tool}.py"), *args]
    completed = subprocess.run(argv, cwd=home, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        sys.stderr.write(f"[twoway] 준비 명령 실패 rc={completed.returncode}: {tool} {args}\n")
        sys.stderr.write(completed.stdout.decode("utf-8", "replace") + completed.stderr.decode("utf-8", "replace"))
        raise subprocess.CalledProcessError(completed.returncode, argv)


def write_text(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="\n")


def commit_home(home: Path, environment: dict[str, str], message: str) -> None:
    git(home, environment, "add", "-A")
    git(home, environment, "commit", "-q", "--allow-empty", "-m", message)


def commit_board(home: Path, environment: dict[str, str]) -> None:
    board = home / BOARD
    git(board, environment, "add", "-A")
    git(board, environment, "commit", "-q", "--allow-empty", "-m", "보드 정리")
    git(board, environment, "push", "-q", "origin", "HEAD:main")


# ── 준비 동작 (사례 파일의 `prep` 이름) ────────────────────────────────────────


def prep_second_slot(root: Path, home: Path, environment: dict[str, str]) -> None:
    python_tool(home, environment, "pm_config", "worktree", "add", "code", "--user-ack", "code")
    python_tool(home, environment, "pm_config", "alloc", "code", "--task", "t1")


def remote_commit_on_t1(root: Path, home: Path, environment: dict[str, str]) -> None:
    source = root / "B-code-src"
    bare = str(root / "B-code.git")
    git(source, environment, "push", "-q", bare, "HEAD:refs/heads/t1")
    write_text(source / "new.txt", "x\n")
    git(source, environment, "add", "new.txt")
    git(source, environment, "commit", "-q", "-m", "원격 새 커밋")
    git(source, environment, "push", "-q", bare, "HEAD:refs/heads/t1")
    git(home / SLOT, environment, "fetch", "-q", "origin")
    git(home / SLOT, environment, "branch", "--set-upstream-to=origin/t1", "t1")


def prep_behind_clean(root: Path, home: Path, environment: dict[str, str]) -> None:
    """슬롯·board·PM 홈이 저마다 임시 원격보다 커밋 하나 뒤처지고 깨끗하다(측정 c07)."""
    remote_commit_on_t1(root, home, environment)
    commit_board(home, environment)
    commit_home(home, environment, "홈 정리")
    board_clone = root / "board-clone"
    git(root, environment, "clone", "-q", str(root / "B-board.git"), str(board_clone))
    write_text(board_clone / "note.md", "보드 새 커밋\n")
    git(board_clone, environment, "add", "note.md")
    git(board_clone, environment, "commit", "-q", "-m", "보드 원격 새 커밋")
    git(board_clone, environment, "push", "-q", "origin", "HEAD:main")
    home_bare = root / "B-home.git"
    git(root, environment, "init", "-q", "--bare", str(home_bare))
    git(home, environment, "remote", "add", "origin", str(home_bare))
    git(home, environment, "push", "-q", "origin", "HEAD:main")
    git(home, environment, "branch", "--set-upstream-to=origin/main")
    home_clone = root / "home-clone"
    git(root, environment, "clone", "-q", str(home_bare), str(home_clone))
    write_text(home_clone / "remote-note.md", "홈 원격 새 커밋\n")
    git(home_clone, environment, "add", "remote-note.md")
    git(home_clone, environment, "commit", "-q", "-m", "홈 원격 새 커밋")
    git(home_clone, environment, "push", "-q", "origin", "HEAD:main")


def prep_behind_dirty(root: Path, home: Path, environment: dict[str, str]) -> None:
    remote_commit_on_t1(root, home, environment)
    write_text(home / SLOT / "local.txt", "dirty\n")


def prep_fetch_fail(root: Path, home: Path, environment: dict[str, str]) -> None:
    git(home / SLOT, environment, "remote", "set-url", "origin", str(root / "no-such.git"))


def prep_broken_leases(root: Path, home: Path, environment: dict[str, str]) -> None:
    write_text(home / LEASES, "{broken\n")


def prep_no_session_section(root: Path, home: Path, environment: dict[str, str]) -> None:
    pm_state = home / LOCAL / "tasks" / "t1" / "pm_state.md"
    write_text(pm_state, pm_state.read_text(encoding="utf-8").replace(SESSION_SECTION, "## 다른 절"))


def prep_no_log(root: Path, home: Path, environment: dict[str, str]) -> None:
    (home / LOG).unlink()


def prep_todos(root: Path, home: Path, environment: dict[str, str]) -> None:
    python_tool(home, environment, "pm_config", "task", "todo", "add", "t1", "첫 할 일")
    python_tool(home, environment, "pm_config", "task", "todo", "add", "t1", "둘째 할 일")


def prep_archived_t2(root: Path, home: Path, environment: dict[str, str]) -> None:
    python_tool(home, environment, "pm_config", "task", "new", "t2")
    python_tool(home, environment, "pm_config", "task", "end", "t2")


def prep_creating_row(root: Path, home: Path, environment: dict[str, str]) -> None:
    data = json.loads((home / LEASES).read_text(encoding="utf-8"))
    data["leases"][0]["state"] = "creating"
    write_text(home / LEASES, json.dumps(data, ensure_ascii=False, indent=2) + "\n")


def prep_lint_cycle(root: Path, home: Path, environment: dict[str, str]) -> None:
    """의존 고리 T-0001 ↔ T-0006(막는 lint)."""
    tickets = home / BOARD / "tickets" / "open"
    for ticket, dependency in (("T-0001", "T-0006"), ("T-0006", "T-0001")):
        (path,) = sorted(tickets.glob(f"{ticket}-*.md"))
        write_text(path, path.read_text(encoding="utf-8").replace("depends_on: []", f"depends_on:\n- {dependency}"))


def prep_second_session(root: Path, home: Path, environment: dict[str, str]) -> None:
    """1차 handoff 항목과 pm_state 세션 식별 줄을 글로 쓰고 커밋한다(task 행은 `task new` 로 닫힌 채다)."""
    pm_state = home / LOCAL / "tasks" / "t1" / "pm_state.md"
    text = pm_state.read_text(encoding="utf-8")
    write_text(pm_state, text.replace(SESSION_SECTION, SESSION_SECTION + "\n  - **1차** t1 첫 세션", 1))
    log = home / LOG
    write_text(log, log.read_text(encoding="utf-8") + FIRST_HANDOFF)
    commit_board(home, environment)
    commit_home(home, environment, "핸드오프")


def prep_dashboard(root: Path, home: Path, environment: dict[str, str]) -> None:
    python_tool(home, environment, "pm_config", "worktree", "add", "code", "--user-ack", "code")
    python_tool(home, environment, "pm_config", "task", "new", "t2")
    python_tool(home, environment, "pm_config", "alloc", "code", "--task", "t2")
    write_text(home / DASHBOARD, DASHBOARD_TEXT)


def prep_lease_fallback(root: Path, home: Path, environment: dict[str, str]) -> None:
    prep_dashboard(root, home, environment)
    (home / DASHBOARD).unlink()


def prep_verify_command(root: Path, home: Path, environment: dict[str, str]) -> None:
    areas = home / BOARD / "areas.md"
    head = f"| code |  | {root / 'B-code.git'} |  |"
    text = areas.read_text(encoding="utf-8")
    if head not in text:
        raise ValueError(f"areas.md 에 code 행 꼴이 없다: {head}")
    write_text(areas, text.replace(head, f"| code |  | {root / 'B-code.git'} | command: true |"))


PREPARATIONS = {
    "second_slot": prep_second_slot,
    "behind_clean": prep_behind_clean,
    "behind_dirty": prep_behind_dirty,
    "fetch_fail": prep_fetch_fail,
    "broken_leases": prep_broken_leases,
    "no_session_section": prep_no_session_section,
    "no_log": prep_no_log,
    "todos": prep_todos,
    "archived_t2": prep_archived_t2,
    "creating_row": prep_creating_row,
    "lint_cycle": prep_lint_cycle,
    "second_session": prep_second_session,
    "dashboard": prep_dashboard,
    "lease_fallback": prep_lease_fallback,
    "verify_command": prep_verify_command,
}


# ── 단계 실행과 끝 상태 ─────────────────────────────────────────────────────


def write_claim(home: Path, claim: list[str]) -> None:
    task, session = claim
    path = home / CLAIMS / f"{task}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(json.dumps({"task": task, "session": session}, ensure_ascii=False).encode("utf-8") + b"\n")


def run_step(side: str, home: Path, step: dict, environment: dict[str, str]) -> subprocess.CompletedProcess:
    if step.get("claim"):
        write_claim(home, step["claim"])
    if side == "py":
        argv = [sys.executable, "-B", str(home / ".project_manager" / "tools" / "pm_bootstrap.py"), *step["args"]]
    else:
        argv = [str(RUST_PM), "bootstrap", *step["args"]]
    run_environment = {**environment, "TZ": step.get("tz", DEFAULT_TZ), **step.get("env", {})}
    return subprocess.run(argv, cwd=home / step.get("cwd", "."), env=run_environment, capture_output=True,
                          stdin=subprocess.DEVNULL)


def local_date(tz: str) -> str:
    """그 TZ 로 잰 지금 날짜(현지 날짜 규칙의 두 실행 날짜)."""
    match = POSIX_TZ_RE.match(tz)
    if match is None:
        raise ValueError(f"사례 파일 TZ 꼴을 모른다: {tz}")
    offset = datetime.timedelta(hours=-int(match.group(1)))
    return (datetime.datetime.now(datetime.timezone.utc) + offset).date().isoformat()


def head_of(folder: Path, environment: dict[str, str]) -> str | None:
    if not (folder / ".git").exists():
        return None
    completed = subprocess.run(["git", "rev-parse", "HEAD"], cwd=folder, env=environment, capture_output=True,
                               stdin=subprocess.DEVNULL)
    return completed.stdout.decode("utf-8", "replace").strip() if completed.returncode == 0 else None


def end_state(home: Path, environment: dict[str, str]) -> dict:
    tasks = home / LOCAL / "tasks"
    claims = home / CLAIMS
    leases = home / LEASES
    return {
        "leases": leases.read_text(encoding="utf-8", errors="replace") if leases.is_file() else None,
        "pm_state": {path.relative_to(tasks).as_posix(): path.read_text(encoding="utf-8", errors="replace")
                     for path in sorted(tasks.glob("*/pm_state.md"))} if tasks.is_dir() else {},
        "claims": sorted(path.name for path in claims.iterdir()) if claims.is_dir() else [],
        "heads": {name: head_of(home / name, environment) for name in (".", BOARD.as_posix(), SLOT.as_posix(),
                                                                      SECOND_SLOT.as_posix())},
    }


def unported_key_count(home: Path, environment: dict[str, str]) -> int:
    """Rust `pm board lint` 가 같은 홈에서 `runtime.py` 하나만 모르는 키로 세면 1(규칙 옮기지 않는 키, 읽기만 한다)."""
    completed = subprocess.run([str(RUST_PM), "board", "lint"], cwd=home, env={**environment, "TZ": DEFAULT_TZ},
                               capture_output=True, stdin=subprocess.DEVNULL)
    return rules.refresh_count_adjust(completed.stdout)


def run_side(side: str, home: Path, steps: list[dict], environment: dict[str, str]) -> list:
    """단계마다 (이름, 결과, 끝 상태, Rust lint 의 옮기지 않는 키 수, 그 단계 TZ 로 잰 실행 날짜, 적용한 출력 규칙). Python 쪽 수는 0
    이다. Rust 쪽은 단계 앞 홈의 훅이 Python 판이 쓴 것이면 다시 쓰기 알림 줄을 지운다(보호 훅 모형 ④)."""
    rows = []
    for step in steps:
        written = rules.python_written_hooks(home) if side == "rs" else (frozenset(), False)
        completed = run_step(side, home, step, environment)
        stderr, hook_rules = rules.strip_hook_migration_notices(completed.stderr, *written)
        completed = subprocess.CompletedProcess(completed.args, completed.returncode, completed.stdout, stderr)
        date = local_date(step.get("tz", DEFAULT_TZ))
        unported = unported_key_count(home, environment) if side == "rs" else 0
        rows.append((" ".join(step["args"]) or "(인자 없음)", completed, end_state(home, environment), unported, date, hook_rules))
    return rows


def judge(case: str, name: str, python: tuple, rust: tuple, known_times: frozenset[str], comparison) -> bool:
    """한 단계의 두 판 결과를 맞대 줄 하나를 더한다. 같으면(규칙 없이) 참. `known_times` 는 사례 시작 사본 대여 기록의 기록 시각."""
    _, python_run, python_state, _, python_date, _ = python
    _, rust_run, rust_state, unported, rust_date, hook_rules = rust
    row = {"home": CASE, "case": f"{case}: {name}", "summary": name}
    outputs = (python_run.stdout, python_run.stderr, rust_run.stdout, rust_run.stderr)
    applied: list[str] = list(hook_rules)
    differing = []
    if python_run.returncode != rust_run.returncode:
        differing.append("종료 코드")
    else:
        explained = rules.bootstrap_outputs(*outputs, python_run.returncode, unported_key=unported == 1,
                                            known_times=known_times)
        if explained is None:
            differing.append("출력")
        else:
            applied.extend(explained)
    state_rules = rules.bootstrap_state(python_state, rust_state, known_times=known_times, python_date=python_date,
                                        rust_date=rust_date)
    if state_rules is None:
        differing.append("끝 상태")
    else:
        applied.extend(name for name in state_rules if name not in applied)
    if differing:
        row.update(verdict="설명 안 된 차이", detail="다른 것: " + ", ".join(differing))
        note = json.dumps([python_state, rust_state], ensure_ascii=False).encode("utf-8") if "끝 상태" in differing else b""
        comparison.add(row, (outputs[0], outputs[1] + note, outputs[2], outputs[3]))
        return False
    if applied:
        row.update(verdict="알려진 차이", rules=[name for name in rules.RULE_NAMES if name in applied])
        comparison.add(row, outputs)
        return False
    row["verdict"] = "같음"
    comparison.add(row, None)
    return True


def remove_tree(path: Path) -> None:
    """사례가 끝난 사본을 지운다(Windows 의 읽기 전용 git 객체는 쓰기 권한을 주고 다시 지운다)."""
    def make_writable_and_retry(function, target, _error):
        os.chmod(target, stat.S_IWRITE)
        function(target)

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=make_writable_and_retry)
    else:
        shutil.rmtree(path, onerror=make_writable_and_retry)


def compare_bootstrap(work: Path, environment: dict[str, str], comparison, make_home_b) -> None:
    """사례 파일의 사례마다 두 판을 같은 시작 상태에서 돌고 맞댄다. 출력 줄은 `부트스트랩 대조: 사례 …`."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    cases = spec.get("cases", [])
    if not cases:
        comparison.require_cases(CASE, f"사례 파일 {CASES_FILE.name}", 0)
        return
    root = work / "bootstrap"
    if TICKET_IN_PATH_RE.search(str(root)):
        raise SystemExit(f"[twoway] 부트스트랩 대조 홈 경로에 T-<숫자> 꼴이 있다: {root}")
    root.mkdir()
    home, _ = make_home_b(root, environment)
    commit_home(home, environment, "대조 홈 준비")
    base = root.with_name(root.name + ".base")
    shutil.copytree(root, base, symlinks=True)
    total = same = known = 0
    for case in cases:
        if root.exists():
            remove_tree(root)
        shutil.copytree(base, root, symlinks=True)
        for name in case.get("prep", []):
            PREPARATIONS[name](root, home, environment)
        pristine = root.with_name(root.name + ".pristine")
        shutil.copytree(root, pristine, symlinks=True)
        leases = home / LEASES
        known_times = frozenset(rules.record_times(leases.read_text(encoding="utf-8", errors="replace") if leases.is_file() else None))
        python_rows = run_side("py", home, case["steps"], environment)
        python_copy = root.with_name(root.name + ".py")
        root.rename(python_copy)
        pristine.rename(root)
        rust_rows = run_side("rs", home, case["steps"], environment)
        remove_tree(python_copy)
        for python, rust in zip(python_rows, rust_rows):
            total += 1
            if judge(case["name"], python[0], python, rust, known_times, comparison):
                same += 1
            elif comparison.rows[-1]["verdict"] == "알려진 차이":
                known += 1
    comparison.require_cases(CASE, "사례", total)
    # 사례 수는 맞댄 단계(실행 한 번) 수다. 사례 파일의 묶음 수는 괄호 앞에 둔다.
    print(f"  부트스트랩 대조: 사례 {total}개(같음 {same}, 규칙으로 설명 {known}) · 묶음 {len(cases)}")
