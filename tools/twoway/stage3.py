"""3단계(슬롯·task 조작) 두 판 대조 사례 (T-1116 설계 13장). `twoway.py` 의 `main` 이 `compare_slot_ops` 를 부른다.

- 생성 홈: 작업 폴더 안 `slot-home/` 에 submodule 원격·코드 원격·원본 저장소와 홈(`pm_import.py --new`, `repo add`)을 만든다.
  한 번 만든 `slot-home/` 을 옆에 복사해 두고 Python 예제(`slot_ops.py`)로 `cases/stage3.json` 의 `slot_ops` 단계를 모두 돈 뒤,
  그 폴더를 옆으로 옮기고 사본을 같은 절대 경로에 되돌려 Rust 예제(`slot_ops`)로 같은 단계를 돈다. 단계마다 종료 코드·표준
  출력(JSON 값)·표준 오류(바이트)·끝 상태(대여 기록, `tasks/`, `work/` 파일, 공용 저장소의 참조·작업 폴더 목록·설정, 슬롯마다
  HEAD·변경·폴더 제한·submodule 상태)를 맞댄다. 준비 동작(`@write`·`@git`·`@move`)은 두 판에 같게 한다.
- 실제 홈 사본(`--real-home`): 사본에서 `slot_ops_real`(읽기)을 돌고, 쓰기(`slot_ops_real_writes`)는 사본을 다시 떠 두 판이
  같은 시작 상태에서 돈다. 쓰기 전에 사본에 `.repos/`·`work/` 가 없음과 R2-09 안전 조건을 확인한다.
- 시각은 두 예제에 같은 `--clock` 을, 커밋 시각은 환경 변수로 고정한다. 묶음이 비었거나 맞댄 단계가 0개면 0건 묶음(rc 1)이다.
"""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage3.json"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_SLOT_OPS = REPO_ROOT / "target" / "release" / "examples" / f"slot_ops{EXECUTABLE_SUFFIX}"
PYTHON_SLOT_OPS = TWOWAY_DIR / "slot_ops.py"
CASE = "슬롯 작업"
REAL_CASE = "슬롯 작업(실제 홈)"
FIXED_SECONDS = "1796860800"  # 2026-12-10T00:00:00Z
FIXED_DATES = {"GIT_AUTHOR_DATE": "2026-12-10T00:00:00+0000", "GIT_COMMITTER_DATE": "2026-12-10T00:00:00+0000"}
CODE_FILES = ("a/x.txt", "b/y.txt", "한글 폴더/z.txt", "top.txt")
CODE_BRANCHES = ("develop", "feat-x")
SUBMODULE_PATH = "vendor/sub"
REPO_NAME = "code"
PREP_PREFIX = "@"
INHERITED_PREFIX = "PM_"
KEPT_VARIABLES = ("PM_NONINTERACTIVE",)
ROOT_MARK = "{root}"


def git(cwd: Path, environment: dict[str, str], *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)


def checked(argv: list[str], cwd: Path, environment: dict[str, str]) -> str:
    completed = subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        sys.stderr.write(f"[twoway] 준비 명령 실패 rc={completed.returncode}: {argv} (cwd={cwd})\n")
        sys.stderr.write(completed.stdout.decode("utf-8", "replace") + completed.stderr.decode("utf-8", "replace"))
        raise subprocess.CalledProcessError(completed.returncode, argv)
    return completed.stdout.decode("utf-8", "replace")


def write_text(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="\n")


def make_slot_home(root: Path, environment: dict[str, str]) -> Path:
    """원격 둘(`sub.git`, `code.git`)과 원본(`src-sub`, `src-code`), 홈(`home`)을 만든다."""
    root.mkdir()
    for name in ("sub", "code"):
        checked(["git", "init", "-q", "--bare", "-b", "main", str(root / f"{name}.git")], root, environment)
        checked(["git", "init", "-q", "-b", "main", str(root / f"src-{name}")], root, environment)
    sub_source, code_source = root / "src-sub", root / "src-code"
    write_text(sub_source / "s.txt", "s\n")
    checked(["git", "add", "-A"], sub_source, environment)
    checked(["git", "commit", "-q", "-m", "sub"], sub_source, environment)
    checked(["git", "push", "-q", str(root / "sub.git"), "main"], sub_source, environment)
    for relative in CODE_FILES:
        write_text(code_source / relative, relative + "\n")
    checked(["git", "add", "-A"], code_source, environment)
    checked(["git", "commit", "-q", "-m", "init"], code_source, environment)
    checked(["git", "submodule", "add", "-q", str(root / "sub.git"), SUBMODULE_PATH], code_source, environment)
    checked(["git", "commit", "-q", "-m", "sub"], code_source, environment)
    checked(["git", "remote", "add", "origin", str(root / "code.git")], code_source, environment)
    for branch in CODE_BRANCHES:
        checked(["git", "branch", branch], code_source, environment)
    checked(["git", "push", "-q", "origin", "main", *CODE_BRANCHES], code_source, environment)
    home = root / "home"
    checked([sys.executable, str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
             "--harness", "all", "--from", str(REPO_ROOT)], root, environment)
    checked(["git", "add", "-A"], home, environment)
    checked(["git", "commit", "-q", "-m", "생성 홈"], home, environment)
    checked([sys.executable, str(home / ".project_manager" / "tools" / "pm_config.py"), "repo", "add", REPO_NAME,
             "--git", str(root / "code.git")], home, environment)
    return home


def prepare(step: list[str], root: Path, environment: dict[str, str]) -> None:
    """준비 동작 — 두 판에 같게 한다. 경로는 `slot-home/` 기준이다."""
    kind, *rest = step
    rest = [item.replace(ROOT_MARK, str(root)) for item in rest]
    if kind == "@write":
        write_text(root / rest[0], rest[1])
    elif kind == "@git":
        checked(["git", *rest[1:]], root / rest[0], environment)
    elif kind == "@move":
        (root / rest[0]).rename(root / rest[1])
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def tree_files(folder: Path) -> dict[str, str]:
    """폴더 아래 파일(작업 폴더의 `.git` 파일은 넣고 `.git` 폴더는 뺀다)의 바이트(16진)."""
    files = {}
    if not folder.is_dir():
        return files
    for current, directories, names in os.walk(folder):
        directories[:] = sorted(name for name in directories if name != ".git")
        for name in sorted(names):
            path = Path(current) / name
            files[path.relative_to(folder).as_posix()] = path.read_bytes().hex()
    return files


def shown(completed: subprocess.CompletedProcess) -> list:
    return [completed.returncode, completed.stdout.decode("utf-8", "replace"), completed.stderr.decode("utf-8", "replace")]


def end_state(home: Path, environment: dict[str, str]) -> dict:
    local = home / ".project_manager" / ".local"
    leases = local / "worktree-leases.json"
    state = {
        "leases": leases.read_bytes().hex() if leases.is_file() else None,
        "tasks": tree_files(local / "tasks"),
        "work": tree_files(home / "work"),
    }
    bare = home / ".repos" / f"{REPO_NAME}.git"
    if bare.is_dir():
        state["bare"] = [shown(git(bare, environment, *args)) for args in (
            ("for-each-ref", "--format=%(refname) %(objectname)"), ("worktree", "list", "--porcelain"),
            ("config", "--list", "--local"))]
    slots = {}
    work = home / "work"
    for slot in sorted(work.iterdir()) if work.is_dir() else ():
        if (slot / ".git").exists():
            slots[slot.name] = [shown(git(slot, environment, *args)) for args in (
                ("rev-parse", "HEAD"), ("status", "--porcelain"), ("sparse-checkout", "list"), ("submodule", "status"))]
    state["slots"] = slots
    return state


def run_example(side: str, home: Path, step: list[str], environment: dict[str, str]) -> subprocess.CompletedProcess:
    if side == "py":
        argv = [sys.executable, str(PYTHON_SLOT_OPS)]
    else:
        argv = [str(RUST_SLOT_OPS)]
    argv += ["--home", str(home), "--clock", FIXED_SECONDS, *step]
    return subprocess.run(argv, cwd=home, env=environment, capture_output=True, stdin=subprocess.DEVNULL)


def outcome(completed: subprocess.CompletedProcess) -> tuple:
    """종료 코드, 표준 출력, 표준 오류. 성공이면 표준 출력의 마지막 줄을 JSON 값으로 읽고 그 앞(대화형 git 이 단말에 쓴 글)은 글로
    둔다."""
    stdout = completed.stdout.decode("utf-8", "replace")
    if completed.returncode != 0:
        return completed.returncode, stdout, completed.stderr
    before, _, last = stdout.rstrip("\n").rpartition("\n")
    try:
        value = (before, json.loads(last))
    except json.JSONDecodeError:
        value = ("JSON 아님", stdout)
    return completed.returncode, value, completed.stderr


def run_side(side: str, root: Path, home: Path, steps: list[list[str]], environment: dict[str, str]) -> list:
    """단계마다 (단계 이름, 결과, 끝 상태, 출력 바이트). 준비 동작은 결과 없이 돈다."""
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(step, root, environment)
            continue
        completed = run_example(side, home, step, environment)
        rows.append((" ".join(step), outcome(completed), end_state(home, environment),
                     (completed.stdout, completed.stderr)))
    return rows


def compare_rows(case: str, python_rows: list, rust_rows: list, comparison) -> int:
    same = 0
    for (name, python_result, python_state, python_bytes), (_, rust_result, rust_state, rust_bytes) in zip(
            python_rows, rust_rows):
        row = {"home": case, "case": f"{case}: {name}", "summary": name}
        differing = [label for label, left, right in (("종료 코드", python_result[0], rust_result[0]),
                                                      ("표준 출력", python_result[1], rust_result[1]),
                                                      ("표준 오류", python_result[2], rust_result[2]),
                                                      ("끝 상태", python_state, rust_state)) if left != right]
        if differing:
            row.update(verdict="설명 안 된 차이", detail="다른 것: " + ", ".join(differing))
            state_note = json.dumps([python_state, rust_state], ensure_ascii=False).encode("utf-8") if "끝 상태" in differing else b""
            comparison.add(row, (python_bytes[0], python_bytes[1] + state_note, rust_bytes[0], rust_bytes[1]))
        else:
            row["verdict"] = "같음"
            same += 1
            comparison.add(row, None)
    if len(python_rows) != len(rust_rows):
        comparison.add({"home": case, "case": case, "summary": "단계 수", "verdict": "설명 안 된 차이",
                        "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    return same


def run_both(case: str, root: Path, home: Path, steps: list[list[str]], environment: dict[str, str], comparison) -> int:
    """`root` 를 사본으로 떠 두고 Python 판을 돈 뒤 사본을 같은 자리에 되돌려 Rust 판을 돈다."""
    pristine = root.with_name(root.name + ".orig")
    shutil.copytree(root, pristine, symlinks=True)
    python_rows = run_side("py", root, home, steps, environment)
    root.rename(root.with_name(root.name + ".py"))
    pristine.rename(root)
    rust_rows = run_side("rs", root, home, steps, environment)
    same = compare_rows(case, python_rows, rust_rows, comparison)
    comparison.require_cases(case, case, same)
    print(f"  {case}: 단계 {len(python_rows)}개(같음 {same})")
    return same


def real_records(home: Path) -> dict:
    leases = home / ".project_manager" / ".local" / "worktree-leases.json"
    return json.loads(leases.read_text(encoding="utf-8")) if leases.is_file() else {}


def expand_real_steps(template: list[list[str]], home: Path) -> list[list[str]]:
    """실제 홈 단계의 자리 표시를 기록의 task·행으로 펼친다."""
    records = real_records(home)
    tasks = [row["name"] for row in records.get("tasks", [])]
    rows = [(row["repo"], row["slot"]) for row in records.get("leases", [])]
    steps = []
    for step in template:
        joined = " ".join(step)
        if "{each_task}" in joined:
            steps += [[item.replace("{each_task}", name) for item in step] for name in tasks]
        elif "{each_row_slot}" in joined:
            steps += [[item.replace("{each_row_repo}", repo).replace("{each_row_slot}", slot) for item in step]
                      for repo, slot in rows]
        elif "{first_task}" in joined:
            steps += [[item.replace("{first_task}", tasks[0]) for item in step]] if tasks else []
        elif "{first_slot}" in joined:
            steps += [[item.replace("{first_slot}", rows[0][1]) for item in step]] if rows else []
        else:
            steps.append(step)
    return steps


def compare_real(real: Path, work: Path, spec: dict, environment: dict[str, str], comparison) -> None:
    """실제 홈 사본 — 읽기 단계와, 사본을 다시 뜬 자리에서 git 을 부르지 않는 쓰기 단계."""
    for absent in (".repos", "work"):
        if (real / absent).exists():
            raise RuntimeError(f"실제 홈 사본에 {absent}/ 가 있다(공용 저장소·원격에 닿을 수 있음)")
    board_cmd_cases.ensure_real_copy_safe(real, work, environment)
    reads = expand_real_steps(spec["slot_ops_real"], real)
    python_rows = run_side("py", real, real, reads, environment)
    rust_rows = run_side("rs", real, real, reads, environment)
    same = compare_rows(REAL_CASE, python_rows, rust_rows, comparison)
    comparison.require_cases(REAL_CASE, "읽기", same)
    print(f"  {REAL_CASE} 읽기: 단계 {len(python_rows)}개(같음 {same})")
    writes_root = work / "real-slot-ops"
    shutil.copytree(real, writes_root, symlinks=True)
    run_both(REAL_CASE + " 쓰기", writes_root, writes_root, expand_real_steps(spec["slot_ops_real_writes"], writes_root),
             environment, comparison)


def compare_slot_ops(work: Path, environment: dict[str, str], comparison, real_home: Path | None) -> None:
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    for group in ("slot_ops", "slot_ops_real", "slot_ops_real_writes"):
        if not spec.get(group):
            comparison.require_cases(CASE, f"사례 파일 묶음 {group}", 0)
            return
    if not RUST_SLOT_OPS.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_SLOT_OPS}")
    # 장치 환경에 남은 물려받은 `PM_*`(예: `PM_GIT_TIMEOUT`)는 예제에 넘기지 않는다. 장치가 정한 값(`PM_NONINTERACTIVE`)은 둔다.
    inherited = {name for name in os.environ if name.upper().startswith(INHERITED_PREFIX)} - set(KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **FIXED_DATES}
    root = work / "slot-home"
    home = make_slot_home(root, fixed)
    run_both(CASE, root, home, spec["slot_ops"], fixed, comparison)
    if real_home is not None:
        compare_real(real_home, work, spec, fixed, comparison)
