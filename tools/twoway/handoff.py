"""`pm handoff` 두 판 대조 (T-1139 설계 20장). `twoway.py` 의 `main` 이 `compare_handoff` 를 부른다.

- 홈: 작업 폴더 안 `handoff/` 에 `make_home_b`(board submodule, 코드 저장소 등록, 슬롯 `work/code_1` 을 task `t1` 이 빌림, 티켓
  여섯)로 홈을 만들고 커밋한 뒤 그 폴더 전체를 옆에 떠 둔다. 사례마다 떠 둔 폴더를 같은 절대 경로에 되놓는다.
- 사례(`cases/handoff.json`): `prep` 은 한 번(두 판 앞), `steps` 는 판마다 돈다. 단계는 실행(`args`, 고를 수 있는 `cwd`·`env`)이거나
  준비 동작(`@commit` 처럼 `@` 로 시작하는 배열)이다. 사례 폴더를 떠 두고 Python 판(`python3 -B <홈>/.project_manager/tools/
  pm_handoff.py …`)을 돈 뒤 떠 둔 폴더를 같은 절대 경로에 되놓고 Rust 판(`pm --home <홈> handoff …`)을 돈다. 준비 동작의 커밋은
  고정 이름·시각이라 두 판의 커밋 번호가 같다.
- 비교: 실행마다 종료 코드, 표준 출력·오류(규칙 '명령 표기'·'현지 날짜'·인자 해석 오류 문구 등), 끝 상태(log, 대시보드, 대여 기록,
  task 마다 pm_state 의 글과 `.local` 잠금 파일 이름. 대여 기록의 `recorded_at` 은 규칙 '기록 시각').
- 출력 줄: `  핸드오프 대조: 사례 {n}개(같음 {s}, 규칙으로 설명 {k})`. 사례가 0건이면 0건 묶음(rc 1)이다.
"""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

import board_cmd_cases
import rules

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "handoff.json"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{EXECUTABLE_SUFFIX}"
CASE = "핸드오프"
TASK = "t1"
DEFAULT_TZ = "KST-9"
PREP_PREFIX = "@"
LOG = ".project_manager/wiki/log/current.md"
DASHBOARD = ".project_manager/wiki/log/dashboard.md"
LEASES = ".project_manager/.local/worktree-leases.json"
RAW = ".project_manager/.local/raw_outputs.json"
STATE = ".project_manager/.local/tasks/{task}/pm_state.md"
# 검증 값으로 쓰는 명령(종료 코드 0). 검증 명령 실행은 준비 동작 `@regression` 의 Python `board.py regression run` 뿐이다.
VERIFY_PASS = f'"{sys.executable}" -c "raise SystemExit(0)"'
VERIFY_MARK = "{verify_pass}"
# 상태 다시 기록 줄은 기록 전후 `git` 칸(`recorded_at` 초 포함)을 견주므로, 앞 기록(준비 동작의 슬롯 만들기나 앞 실행)과 같은 초에
# 돌면 한 판만 "무변경" 이 된다. 대여 기록을 쓸 수 있는 실행(미리보기가 아닌 실행) 앞에서 앞 기록이 끝난 시각의 초가 바뀔 때까지만
# 기다린다(경계 뒤 여유 초).
SECOND_MARGIN = 0.05
DRY_RUN_ARG = "--dry-run"
# 실행 환경의 현지 날짜를 재는 짧은 Python(TZ 는 그 실행의 환경 값).
LOCAL_DATE_PROBE = "import datetime; print(datetime.date.today().isoformat())"


def run(argv: list[str], cwd: Path, environment: dict[str, str]) -> subprocess.CompletedProcess:
    return subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)


def checked(argv: list[str], cwd: Path, environment: dict[str, str]) -> str:
    completed = run(argv, cwd, environment)
    if completed.returncode != 0:
        sys.stderr.write(f"[twoway] 준비 명령 실패 rc={completed.returncode}: {argv} (cwd={cwd})\n")
        sys.stderr.write(completed.stdout.decode("utf-8", "replace") + completed.stderr.decode("utf-8", "replace"))
        raise subprocess.CalledProcessError(completed.returncode, argv)
    return completed.stdout.decode("utf-8", "replace")


def write_text(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def engine(home: Path, tool: str) -> list[str]:
    return [sys.executable, "-B", str(home / ".project_manager" / "tools" / tool)]


def edit_row(home: Path, table: str, key: str, name: str, field: str, value) -> None:
    path = home / LEASES
    data = json.loads(path.read_text(encoding="utf-8"))
    for row in data[table]:
        if row.get(key) == name:
            row[field] = value
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def raw_record(index: int, finished: bool) -> dict:
    row = {"id": f"rec{index:02d}", "surface": "delegate", "harness": "codex", "model": "gpt-x", "role": "developer",
           "attempt": "primary", "started_at": f"2026-08-0{index % 8 + 1}T01:02:03.000000+00:00",
           "raw_path": f"/tmp/raw/pm_delegate_codex_{index}.txt"}
    if finished:
        row.update({"finished_at": "2026-08-08T01:03:03.000000+00:00", "rc": 0, "elapsed_sec": 60.0, "silence_sec": None})
    return row


def log_entries(count: int) -> str:
    return "".join(f"\n## [2026-11-{index % 28 + 1:02d}] note | 채운 항목 {index}\n\n본문 {index}.\n" for index in range(count))


def prepare(step: list, home: Path, environment: dict[str, str]) -> None:
    """준비 동작 — 두 판에 같게 한다. 커밋은 고정 이름·시각."""
    kind, *rest = step
    fixed = dict(environment, **board_cmd_cases.FIXED_IDENTITY)
    rest = [item.replace(VERIFY_MARK, VERIFY_PASS) if isinstance(item, str) else item for item in rest]
    if kind == "@commit":
        checked(["git", "add", "-A"], home, fixed)
        checked(["git", "commit", "-q", "--allow-empty", "-m", "준비"], home, fixed)
    elif kind == "@open":
        edit_row(home, "tasks", "name", TASK, "session", rest[0])
    elif kind == "@lease":
        edit_row(home, "leases", "slot", rest[0], rest[1], rest[2])
    elif kind == "@write":
        write_text(home / rest[0], rest[1])
    elif kind == "@mkdir":
        (home / rest[0]).mkdir(parents=True, exist_ok=True)
    elif kind == "@rmtree":
        board_cmd_cases.remove_tree(home / rest[0])
    elif kind == "@git":
        checked(["git", *rest[1:]], home / rest[0], fixed)
    elif kind == "@config":
        checked([*engine(home, "pm_config.py"), *rest], home, fixed)
    elif kind == "@regression":
        checked([*engine(home, "board.py"), "regression", "run", *rest], home, fixed)
    elif kind == "@raw":
        records = [raw_record(i, False) for i in range(rest[0])] + [raw_record(100 + i, True) for i in range(rest[1])]
        write_text(home / RAW, json.dumps({"version": 1, "records": records}, ensure_ascii=False))
    elif kind == "@files":
        for index in range(rest[1]):
            write_text(home / rest[0] / f"f{index:02d}.txt", "x\n")
    elif kind == "@log-entries":
        path = home / LOG
        write_text(path, path.read_text(encoding="utf-8") + log_entries(rest[0]))
    elif kind == "@state-pad":
        path = home / STATE.format(task=TASK)
        text = path.read_text(encoding="utf-8")
        missing = rest[0] - len(text.splitlines())
        write_text(path, text + "".join(f"채움 줄 {index}\n" for index in range(missing)))
    elif kind == "@crlf-log":
        path = home / LOG
        path.write_bytes(path.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    elif kind == "@home-remote":
        remote = home.parent / "handoff-home-remote.git"
        checked(["git", "init", "-q", "--bare", str(remote)], home.parent, fixed)
        checked(["git", "remote", "add", "origin", str(remote)], home, fixed)
        checked(["git", "push", "-q", "-u", "origin", "main"], home, fixed)
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def end_state(home: Path) -> dict:
    local = home / ".project_manager" / ".local"
    read = lambda path: path.read_bytes().decode("utf-8") if path.is_file() else None  # noqa: E731
    tasks = local / "tasks"
    return {
        "log": read(home / LOG),
        "dashboard": read(home / DASHBOARD),
        "leases": read(home / LEASES),
        "pm_state": {path.parent.name: read(path) for path in sorted(tasks.glob("*/pm_state.md"))},
        "locks": sorted(path.name for path in local.glob("*.lock")),
    }


def side_argv(side: str, home: Path, args: list[str]) -> list[str]:
    if side == "py":
        return [*engine(home, "pm_handoff.py"), *args]
    return [str(RUST_PM), "--home", str(home), "handoff", *args]


def wait_next_second(last: float) -> None:
    """`last`(앞 기록이 끝난 시각)의 초가 바뀔 때까지 기다린다."""
    remaining = int(last) + 1 + SECOND_MARGIN - time.time()
    if remaining > 0:
        time.sleep(remaining)


def local_date(environment: dict[str, str]) -> str:
    return checked([sys.executable, "-B", "-c", LOCAL_DATE_PROBE], Path.cwd(), environment).strip()


def run_side(side: str, home: Path, steps: list, environment: dict[str, str], tz: str, last: float) -> list:
    """실행마다 (이름, 결과, 끝 상태, 실행 환경의 현지 날짜). 날짜는 Python 판은 실행 직전, Rust 판은 실행 직후에 잰다.
    `last` 는 앞 기록(준비 동작)이 끝난 시각이다."""
    rows = []
    for step in steps:
        if isinstance(step, list):
            prepare(step, home, environment)
            last = time.time()
            continue
        step_environment = dict(environment, TZ=step.get("tz", tz), **step.get("env", {}))
        cwd = home / step.get("cwd", ".")
        if DRY_RUN_ARG not in step["args"]:
            wait_next_second(last)
        before = local_date(step_environment) if side == "py" else None
        completed = run(side_argv(side, home, step["args"]), cwd, step_environment)
        last = time.time()
        after = local_date(step_environment) if side == "rs" else None
        rows.append((" ".join(step["args"]), completed, end_state(home), before or after))
    return rows


def judge(row: dict, python: subprocess.CompletedProcess, python_state: dict, rust: subprocess.CompletedProcess,
          rust_state: dict, run_dates: tuple[str, str]) -> None:
    """`run_dates` 는 (Python 실행 직전, Rust 실행 직후) 실행 환경의 현지 날짜다."""
    import twoway
    stdout, stderr, applied = rules.handoff_python_outputs(python.stdout, python.stderr, rust.stdout, run_dates)
    python_state, state_rules = rules.handoff_python_state(python_state, rust_state, python.stdout, rust.stdout, run_dates)
    rust_state, closed_rules = rules.closed_session_state(python_state, rust_state)
    state_rules = [*state_rules, *closed_rules]
    twoway.judge(row, subprocess.CompletedProcess(python.args, python.returncode, stdout, stderr), rust)
    extra = [*applied, *(rule for rule in state_rules if rule not in applied)]
    if extra and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="알려진 차이", rules=[*row.get("rules", []), *(rule for rule in extra if rule not in row.get("rules", []))])
    if python_state != rust_state and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="설명 안 된 차이", detail="끝 상태 다름")


def compare_case(case: dict, base: Path, pristine: Path, home: Path, environment: dict[str, str], comparison) -> tuple[int, int, int]:
    board_cmd_cases.remove_tree(base)
    shutil.copytree(pristine, base, symlinks=True)
    for step in case.get("prep", []):
        prepare(step, home, environment)
    case_copy = base.with_name(base.name + ".case")
    board_cmd_cases.remove_tree(case_copy)
    shutil.copytree(base, case_copy, symlinks=True)
    tz = case.get("tz", DEFAULT_TZ)
    prepared = time.time()
    python_rows = run_side("py", home, case["steps"], environment, tz, prepared)
    board_cmd_cases.remove_tree(base)
    case_copy.rename(base)
    rust_rows = run_side("rs", home, case["steps"], environment, tz, prepared)
    same = known = 0
    name = case["name"]
    for (summary, python, python_state, python_date), (_, rust, rust_state, rust_date) in zip(python_rows, rust_rows):
        row = {"home": CASE, "case": f"{CASE}: {name}: {summary}", "summary": summary, "rc": [python.returncode, rust.returncode]}
        judge(row, python, python_state, rust, rust_state, (python_date, rust_date))
        note = json.dumps([python_state, rust_state], ensure_ascii=False).encode("utf-8") if row.get("detail") == "끝 상태 다름" else b""
        comparison.add(row, (python.stdout, python.stderr + note, rust.stdout, rust.stderr))
        if os.environ.get("HANDOFF_TWOWAY_DUMP"):
            dump = Path(os.environ["HANDOFF_TWOWAY_DUMP"]) / f"{len(comparison.rows):03d}"
            dump.mkdir(parents=True)
            for suffix, data in (("py.out", python.stdout), ("py.err", python.stderr), ("rs.out", rust.stdout), ("rs.err", rust.stderr)):
                (dump / suffix).write_bytes(data)
        same += row["verdict"] == "같음"
        known += row["verdict"] == "알려진 차이"
    if len(python_rows) != len(rust_rows) or not python_rows:
        comparison.add({"home": CASE, "case": f"{CASE}: {name}", "summary": "실행 수", "verdict": "설명 안 된 차이",
                        "detail": f"실행 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    return len(python_rows), same, known


def compare_handoff(work: Path, environment: dict[str, str], comparison) -> None:
    """사례 파일의 핸드오프 사례를 두 판으로 돈다."""
    import twoway
    cases = json.loads(CASES_FILE.read_text(encoding="utf-8"))["cases"]
    if not cases:
        comparison.require_cases(CASE, "사례 파일 묶음 cases", 0)
        return
    base = work / "handoff"
    base.mkdir()
    home, _ = twoway.make_home_b(base, environment)
    fixed = dict(environment, **board_cmd_cases.FIXED_IDENTITY)
    # 홈 B 는 board 등록부(areas.md)를 커밋하지 않은 채 끝난다. board 와 홈을 커밋해 커밋 안 한 변경 확인을 지나게 한다.
    board = home / ".project_manager" / "board"
    checked(["git", "add", "-A"], board, fixed)
    checked(["git", "commit", "-q", "--allow-empty", "-m", "대조 홈"], board, fixed)
    checked(["git", "add", "-A"], home, fixed)
    checked(["git", "commit", "-q", "--allow-empty", "-m", "대조 홈"], home, fixed)
    pristine = work / "handoff.pristine"
    shutil.copytree(base, pristine, symlinks=True)
    total = same = known = 0
    for case in cases:
        runs, case_same, case_known = compare_case(case, base, pristine, home, environment, comparison)
        total += runs
        same += case_same
        known += case_known
    comparison.require_cases(CASE, "cases", total)
    print(f"  핸드오프 대조: 사례 {len(cases)}개(같음 {same}, 규칙으로 설명 {known})")


def main(argv: list[str]) -> int:
    """이 묶음만 돈다(`--work <없는 폴더>`). 빌드는 하지 않는다(`target/release/pm` 이 있어야 한다)."""
    import twoway
    work = Path(argv[argv.index("--work") + 1]).resolve()
    work.mkdir(parents=True)
    report = work / "report"
    report.mkdir()
    environment = twoway.isolated_environment(work)
    comparison = twoway.Comparison(report)
    print(f"  규칙 자체 시험: {rules.self_check()}쌍")
    compare_handoff(work, environment, comparison)
    (report / "results.json").write_text(json.dumps(comparison.rows, ensure_ascii=False, indent=1), encoding="utf-8")
    print(f"사례 {len(comparison.rows)}, 같음 {comparison.count('같음')}, 알려진 차이 {comparison.count('알려진 차이')}, "
          f"설명 안 된 차이 {comparison.count('설명 안 된 차이')}")
    return 1 if comparison.count("설명 안 된 차이") or comparison.empty_groups else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
