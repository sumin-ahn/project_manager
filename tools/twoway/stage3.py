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
import base64
import json
import engine_pin
import os
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import rules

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
    engine_pin.write_engine_pin(home)
    engine_pin.drop_drift_baseline(home)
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


# ── `pm config`·`pm worktree` 명령(T-1118 설계 12장) ──────────────────────

CONFIG_CASE = "설정 명령"
CONFIG_GROUPS = ("config_repo", "config_slots", "config_fail", "config_mixed", "config_args", "config_powershell",
                 "config_real", "config_real_writes")
PYTHON_CMD_DRIVE = TWOWAY_DIR / "stage3_cmd_drive.py"
CLOSED_PREFIX = "@closed"
CONFIG_TOOLS = ("config", "worktree")
# 보호 훅 모형(R7-06 설계 12.1절 ③): 보호 훅 폴더와 홈 `pre-push` 는 바이트를 따로 모으고 규칙이 모형으로 줄여 견준다.
HOOKS_PART = ".project_manager/.local/repo-hooks/"
# 섞인 시나리오에서 앞 판이 도는 명령 단계 수(`repo add` 와 설계 12.7절의 앞 넷).
MIXED_SPLIT = 5
REMOTE_NAMES = ("code-remote", "other-remote", "devhead-remote")
WITH_PREFIX = "@with"
TICKETS_MARK = "{tickets}"
AREAS_MARK = "{areas}"
KEYS_TOOL = "local-conf"
HOME_DIR_MARK = "{home_dir}"
HOME_NAME_MARK = "{home_name}"


def make_config_root(root: Path, layout: str, environment: dict[str, str], home_name: str = "home") -> Path:
    """원본(`sub-src`, `code-src`), 원격(`code-remote.git`, 커밋 없는 `empty-remote.git`, 같은 내용 `other-remote.git`, HEAD 가
    develop 인 `devhead-remote.git`), 홈(`home`, 저장소 등록 없음)을 만든다. 홈 B 는 board submodule 과 board 원격, N 은 B 에서 board
    원격을 지운 것, A 는 board 가 wiki 안이고 board git 이 없다(설계 1장 용어)."""
    root.mkdir()
    sub_source, code_source = root / "sub-src", root / "code-src"
    for source in (sub_source, code_source):
        checked(["git", "init", "-q", "-b", "main", str(source)], root, environment)
    write_text(sub_source / "s.txt", "s\n")
    checked(["git", "add", "-A"], sub_source, environment)
    checked(["git", "commit", "-q", "-m", "sub"], sub_source, environment)
    for relative in CODE_FILES:
        write_text(code_source / relative, relative + "\n")
    checked(["git", "add", "-A"], code_source, environment)
    checked(["git", "commit", "-q", "-m", "init"], code_source, environment)
    checked(["git", "submodule", "add", "-q", str(sub_source), SUBMODULE_PATH], code_source, environment)
    checked(["git", "commit", "-q", "-m", "sub"], code_source, environment)
    for branch in CODE_BRANCHES:
        checked(["git", "branch", branch], code_source, environment)
    remote = root / "code-remote.git"
    checked(["git", "init", "-q", "--bare", str(remote)], root, environment)
    checked(["git", "push", "-q", str(remote), "main", *CODE_BRANCHES], code_source, environment)
    checked(["git", "init", "-q", "--bare", str(root / "empty-remote.git")], root, environment)
    for name in ("other-remote", "devhead-remote"):
        checked(["git", "clone", "-q", "--bare", str(remote), str(root / f"{name}.git")], root, environment)
    checked(["git", "symbolic-ref", "HEAD", "refs/heads/develop"], root / "devhead-remote.git", environment)
    home = root / home_name
    importer = [sys.executable, str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
                "--harness", "codex", "--from", str(REPO_ROOT)]
    if layout in ("B", "N"):
        board_remote = root / "board-remote.git"
        checked(["git", "init", "-q", "--bare", str(board_remote)], root, environment)
        importer += ["--board-submodule", "--board-remote", str(board_remote)]
    checked(importer, root, environment)
    engine_pin.write_engine_pin(home)
    engine_pin.drop_drift_baseline(home)
    checked(["git", "add", "-A"], home, environment)
    checked(["git", "commit", "-q", "-m", "생성 홈"], home, environment)
    if layout == "N":
        checked(["git", "remote", "remove", "origin"], home / ".project_manager" / "board", environment)
    return home


def expand_marks(item: str, root: Path, home: Path) -> str:
    """단계 글의 자리 표시 — `{root}` 는 작업 뿌리 절대 경로, `{tickets}`·`{areas}`·`{home_dir}` 는 홈 꼴에 맞는 뿌리 상대 경로,
    `{home_name}` 은 홈 폴더 이름."""
    board = home / ".project_manager" / "board"
    tickets = board / "tickets" if (board / "tickets").is_dir() else home / ".project_manager" / "wiki" / "tickets"
    areas = board / "areas.md" if (board / "tickets").is_dir() else home / ".project_manager" / "areas.md"
    return (item.replace(ROOT_MARK, str(root)).replace(TICKETS_MARK, tickets.relative_to(root).as_posix())
            .replace(AREAS_MARK, areas.relative_to(root).as_posix()).replace(HOME_DIR_MARK, home.relative_to(root).as_posix())
            .replace(HOME_NAME_MARK, home.name))


def edit_records(home: Path, table: str, key: str, name: str, field: str, value: str) -> None:
    """대여 기록의 `table` 행 가운데 `key` 가 `name` 인 행의 `field` 를 바꾼다(준비 동작, 두 판에 같다)."""
    path = home / ".project_manager" / ".local" / "worktree-leases.json"
    data = json.loads(path.read_text(encoding="utf-8"))
    for row in data[table]:
        if row[key] == name:
            row[field] = value
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def strip_area_row(path: Path, repo: str) -> None:
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    path.write_text("".join(line for line in lines if f"| {repo} |" not in line), encoding="utf-8", newline="")


def config_prepare(step: list[str], root: Path, home: Path, environment: dict[str, str]) -> None:
    """준비 동작 — 두 판에 같게 한다. `@task-new` 는 Python 드라이버(고정 시계)로 task 를 만든다(`task new` 는 R3-06 몫).
    `@pm` 은 Python 드라이버로 명령 하나, `@task-session`·`@lease-state` 는 대여 기록 칸, `@remove` 는 파일, `@areas-strip` 은
    등록부 행 하나를 지운다."""
    kind, *rest = step
    rest = [expand_marks(item, root, home) for item in rest]
    if kind == "@pm":
        checked(config_argv("py", home, rest), home, environment)
    elif kind == "@task-session":
        edit_records(home, "tasks", "name", rest[0], "session", rest[1])
    elif kind == "@lease-state":
        edit_records(home, "leases", "slot", rest[0], "state", rest[1])
    elif kind == "@remove":
        (root / rest[0]).unlink()
    elif kind == "@areas-strip":
        strip_area_row(root / rest[0], rest[1])
    elif kind == "@rmtree":
        # git 객체 파일은 Windows 에서 읽기 전용이라 쓰기 권한을 주고 지운다.
        board_cmd_cases.remove_tree(root / rest[0])
    elif kind == "@mkdir":
        (root / rest[0]).mkdir(parents=True)
    elif kind == "@task-new":
        checked(config_argv("py", home, ["config", "task", "new", rest[0]]), home, environment)
    else:
        prepare([kind, *rest], root, environment)


def config_argv(side: str, home: Path, step: list[str]) -> list[str]:
    if side == "py":
        return [sys.executable, str(PYTHON_CMD_DRIVE), str(home / ".project_manager" / "tools"), str(home), "--", *step]
    return [str(board_cmd_cases.RUST_DRIVER), "--", *step]


def config_end_state(home: Path, environment: dict[str, str]) -> dict:
    """R3-04 끝 상태에 `.project_manager` 트리, board git, bare `info/exclude`·`.repos/.gitignore` 를 더한다. 보호 훅 폴더 파일과 홈
    `.git/hooks/pre-push` 는 트리에서 빼 `hooks`(상대 경로 → 바이트)로 두고 규칙 '보호 훅 모형' 이 견준다. bare `core.hookspath` 는 그대로
    견준다."""
    state = end_state(home, environment)
    repos = home / ".repos"
    state["repos"] = {
        path.relative_to(repos).as_posix(): path.read_bytes().hex()
        for path in [repos / ".gitignore", *sorted(repos.glob("*.git/info/exclude"))] if path.is_file()
    }
    state["bares"] = sorted(path.name for path in repos.glob("*.git")) if repos.is_dir() else []
    state["tree"] = {name: digest for name, digest in board_cmd_cases.tree_digest(home / ".project_manager").items()
                     if not (".project_manager/" + name).startswith(HOOKS_PART) and not name.startswith("tools/")
                     and not (name.startswith(".local/") and name.endswith(".lock"))}
    # local.conf 는 바이트 대신 글로 둔다(규칙 '옮기지 않는 키' 가 Python 쪽에만 있는 `runtime.py=` 줄을 본다).
    local_conf = home / ".project_manager" / "local.conf"
    state["tree"].pop("local.conf", None)
    state["local_conf"] = local_conf.read_text(encoding="utf-8") if local_conf.is_file() else None
    hooks_root = home / HOOKS_PART
    state["hooks"] = {"repo-hooks/" + path.relative_to(hooks_root).as_posix(): path.read_bytes()
                      for path in sorted(hooks_root.rglob("*")) if path.is_file()} if hooks_root.is_dir() else {}
    hooks = home / ".git" / "hooks"
    home_hooks = sorted(path.name for path in hooks.iterdir() if not path.name.endswith(".sample")) if hooks.is_dir() else []
    if "pre-push" in home_hooks:
        state["hooks"]["home/pre-push"] = (hooks / "pre-push").read_bytes()
    state["home_hooks"] = [name for name in home_hooks if name != "pre-push"]
    state["home_git"] = board_cmd_cases.git_state(environment, home)
    board = board_cmd_cases.board_folder(home)
    state["board"] = board_cmd_cases.git_state(environment, board)
    remote = home.parent / "board-remote.git"
    state["board_remote"] = board_cmd_cases.bare_refs(environment, remote) if remote.is_dir() else None
    return state


def config_run_step(side: str, root: Path, home: Path, step: list[str], environment: dict[str, str]) -> tuple:
    """명령 한 단계 — (이름, 결과, 끝 상태, 닫힌 표준 출력 여부, 돈 판). `@with 이름=값` 은 그 단계에만 환경 변수를 더한다."""
    closed = step[0] == CLOSED_PREFIX
    command = step[1:] if closed else step
    step_environment = environment
    while command and command[0] == WITH_PREFIX:
        name, value = command[1].split("=", 1)
        step_environment = {**step_environment, name: value}
        command = command[2:]
    argv = config_argv(side, home, [expand_marks(item, root, home) for item in command])
    run = twoway_runner("closed") if closed else twoway_runner("open")
    completed = board_cmd_cases.mask(run(argv, home, step_environment), home)
    return " ".join(step), completed, config_end_state(home, environment), closed, side


def twoway_runner(kind: str):
    """`twoway.py` 의 실행 도우미(닫힌 표준 출력 포함)를 쓴다. 장치 본문을 다시 불러도 `main` 은 돌지 않는다."""
    import twoway
    return twoway.run_with_closed_stdout if kind == "closed" else twoway.run_case


def config_run_side(side: str, root: Path, home: Path, steps: list[list[str]], environment: dict[str, str],
                    switch_at: int | None = None) -> list:
    """단계마다 결과. `switch_at` 이면 그 번째 명령 단계부터 다른 판으로 돈다(섞인 시나리오)."""
    rows, commands = [], 0
    other = "rs" if side == "py" else "py"
    for step in steps:
        if step[0].startswith(PREP_PREFIX) and step[0] not in (CLOSED_PREFIX, WITH_PREFIX):
            config_prepare(step, root, home, environment)
            continue
        current = other if switch_at is not None and commands >= switch_at else side
        rows.append(config_run_step(current, root, home, step, environment))
        commands += 1
    return rows


def config_judge(row: dict, python: tuple, rust: tuple) -> None:
    """종료 코드·출력은 규칙으로, 끝 상태는 그대로 맞댄다. 닫힌 표준 출력 사례는 규칙 '닫힌 표준 출력 슬롯 만들기' 를 먼저 본다."""
    import twoway
    name, python_run, python_state, closed, _ = python
    _, rust_run, rust_state, _, rust_side = rust
    if closed and rust_side == "rs" and rules.explain_closed_stdout_slot(
            python_run.returncode, python_run.stderr, rust_run.returncode, rust_state_has_new_slot(python_state, rust_state)):
        row.update(verdict="알려진 차이", rules=[rules.RULE_CLOSED_STDOUT_SLOT])
        return
    # 보호 훅 모형 ①② — 단계 인자로 표준 출력을 고쳐 쓴다. 섞인 시나리오에서 맞대는 쪽도 Python 판이면 그 출력도 Python 판 출력으로
    # 고쳐 쓴다(①은 Python 출력에만 건다).
    argv = name.split(" ")
    python_stdout, rust_stdout, hooks = rules.strip_hook_model_output(argv, python_run.stdout, rust_run.stdout)
    if rust_side == "py":
        rust_stdout = rules.strip_hook_model_output(argv, rust_run.stdout, rust_run.stdout)[0]
    trimmed = subprocess.CompletedProcess(python_run.args, python_run.returncode, python_stdout, python_run.stderr)
    other = subprocess.CompletedProcess(rust_run.args, rust_run.returncode, rust_stdout, rust_run.stderr)
    trimmed, other, extra = r306_outputs(name, trimmed, other, rust_side)
    twoway.judge(row, trimmed, other)
    if hooks and rust_side == "rs" and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="알려진 차이", rules=[*row.get("rules", []), rules.RULE_HOOK_MODEL])
    python_state, rust_state, hook_rules = rules.hook_model_state(python_state, rust_state)
    extra = [*extra, *(hook_rules if rust_side == "rs" else [])]
    if rust_side == "rs":
        python_state, state_rules = rules.unported_state(python_state, rust_state)
        extra = [*extra, *state_rules]
    if extra and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="알려진 차이", rules=[*row.get("rules", []), *(rule for rule in extra if rule not in row.get("rules", []))])
    if python_state != rust_state and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="설명 안 된 차이", detail="끝 상태 다름")


def r306_outputs(name: str, python: subprocess.CompletedProcess, other: subprocess.CompletedProcess,
                 other_side: str) -> tuple:
    """R3-06 출력 규칙(뒤 단계 현황 절, 옮기지 않는 키의 현황·키 표 갈래)을 적용한 두 결과와 적용한 규칙. 맞대는 쪽도 Python 판이면
    같은 고쳐 쓰기를 두 쪽에 한다."""
    applied: list[str] = []
    python_stdout, python_stderr, rust_stdout, status_rules = rules.strip_later_stage_status(
        python.stdout, python.stderr, other.stdout)
    other_stdout, other_stderr = rust_stdout, other.stderr
    if other_side == "py":
        other_stdout, other_stderr, _, _ = rules.strip_later_stage_status(other.stdout, other.stderr, b"")
    applied += status_rules
    if name.split(" ")[-1:] != [] and KEYS_TOOL in name.split(" "):
        if other_side == "py":
            python_stdout, _, changed = rules.strip_unported_key_rows(python_stdout, b"")
            other_stdout, _, _ = rules.strip_unported_key_rows(other_stdout, b"")
        else:
            python_stdout, other_stdout, changed = rules.strip_unported_key_rows(python_stdout, other_stdout)
        if changed:
            applied.append(rules.RULE_UNPORTED_KEY)
    if other_side == "py":
        applied = []
    return (subprocess.CompletedProcess(python.args, python.returncode, python_stdout, python_stderr),
            subprocess.CompletedProcess(other.args, other.returncode, other_stdout, other_stderr), applied)


def rust_state_has_new_slot(python_state: dict, rust_state: dict) -> bool:
    """Rust 끝 상태에만 있는 슬롯 작업 폴더가 있고 그 행이 대여 기록에 있다."""
    new = set(rust_state["slots"]) - set(python_state["slots"])
    leases = bytes.fromhex(rust_state["leases"] or "").decode("utf-8")
    return bool(new) and all(f'"work/{name}"' in leases for name in new)


def config_compare_rows(case: str, python_rows: list, rust_rows: list, comparison) -> int:
    same = 0
    for python, rust in zip(python_rows, rust_rows):
        row = {"home": case, "case": f"{case}: {python[0]}", "summary": python[0],
               "rc": [python[1].returncode, rust[1].returncode]}
        config_judge(row, python, rust)
        state_note = b""
        if row.get("detail") == "끝 상태 다름":
            state_note = json.dumps([python[2], rust[2]], ensure_ascii=False).encode("utf-8")
        comparison.add(row, (python[1].stdout, python[1].stderr + state_note, rust[1].stdout, rust[1].stderr))
        same += row["verdict"] == "같음"
    if len(python_rows) != len(rust_rows):
        comparison.add({"home": case, "case": case, "summary": "단계 수", "verdict": "설명 안 된 차이",
                        "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    return len(python_rows)


def config_run_both(case: str, root: Path, home: Path, steps: list[list[str]], environment: dict[str, str], comparison,
                    sides: tuple = (("py", None), ("rs", None)), split: int = MIXED_SPLIT) -> int:
    """`root` 를 사본으로 떠 두고 첫 판을 돈 뒤 사본을 같은 자리에 되돌려 다음 판을 돈다. 첫 판과 다음 판을 맞댄다."""
    pristine = root.with_name(root.name + ".orig")
    shutil.copytree(root, pristine, symlinks=True)
    runs = []
    for number, (side, switch_at) in enumerate(sides):
        if number > 0:
            root.rename(root.with_name(f"{root.name}.run{number}"))
            shutil.copytree(pristine, root, symlinks=True)
        runs.append(config_run_side(side, root, home, steps, environment, switch_at))
    count = 0
    for number in range(1, len(runs)):
        label = case if len(runs) == 2 else f"{case} (앞 {split}단계 {sides[number][0]})"
        count += config_compare_rows(label, runs[0], runs[number], comparison)
    comparison.require_cases(case, case, count)
    print(f"  {case}: 단계 {len(runs[0])}개")
    return count


def config_powershell(home: Path, work: Path, environment: dict[str, str], argv_list: list, comparison) -> None:
    """Windows PowerShell 5.1 이 받아 가는 `repo list`(설계 12.6절). 두 판 모두 `PYTHONUTF8`·`PYTHONIOENCODING` 없이 돈다."""
    import twoway
    folder = work / "powershell" / "config"
    folder.mkdir(parents=True)
    case_environment = {key: value for key, value in environment.items() if key not in twoway.PYTHON_UTF8_VARIABLES}
    rust_pm = [str(twoway.RUST_PM), "config"]
    python_pm = [sys.executable, str(home / ".project_manager" / "tools" / "pm_config.py")]
    for number, argv in enumerate(argv_list):
        python_rc, python_out, python_err = twoway.run_in_powershell([*python_pm, *argv], home, case_environment,
                                                                     folder / f"{number:03d}-py")
        rust_rc, rust_out, rust_err = twoway.run_in_powershell([*rust_pm, *argv], home, case_environment,
                                                               folder / f"{number:03d}-rs")
        row = {"home": CONFIG_CASE, "case": f"PowerShell: {' '.join(argv)}", "rc": [python_rc, rust_rc]}
        twoway.judge(row,
                     subprocess.CompletedProcess(argv, python_rc, "\n".join(python_out).encode("utf-8"),
                                                 "".join(line + "\n" for line in python_err).encode("utf-8")),
                     subprocess.CompletedProcess(argv, rust_rc, "\n".join(rust_out).encode("utf-8"),
                                                 "".join(line + "\n" for line in rust_err).encode("utf-8")))
        comparison.add(row, None)
        comparison.powershell["cases"] += 1
        comparison.powershell["stdout_lines"] += len(python_out)
        comparison.powershell["stderr_lines"] += len(python_err)
    comparison.require_cases(CONFIG_CASE, "config_powershell", len(argv_list))


def expand_config_real(template: list[list[str]], home: Path) -> list[list[str]]:
    """실제 홈 단계의 자리 표시를 등록부의 저장소와 대여 행으로 펼친다."""
    records = real_records(home)
    slots = [row["slot"] for row in records.get("leases", [])]
    areas = home / ".project_manager" / "board" / "areas.md"
    if not areas.is_file():
        areas = home / ".project_manager" / "areas.md"
    repos = []
    if areas.is_file():
        for line in areas.read_text(encoding="utf-8").splitlines():
            cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
            if line.lstrip().startswith("|") and cells and cells[0] not in ("repo", "") and not set(cells[0]) <= set("-:"):
                repos.append(cells[0])
    steps = []
    for step in template:
        joined = " ".join(step)
        if "{each_repo}" in joined:
            steps += [[item.replace("{each_repo}", name) for item in step] for name in repos]
        elif "{each_row_slot}" in joined:
            steps += [[item.replace("{each_row_slot}", slot) for item in step] for slot in slots]
        else:
            steps.append(step)
    return steps


def compare_config_real(real: Path, work: Path, spec: dict, environment: dict[str, str], comparison) -> None:
    """실제 홈 사본: 읽기 단계와, 사본을 다시 뜬 자리의 `worktree prune-stale`(대여 기록만 쓴다)."""
    for absent in (".repos", "work"):
        if (real / absent).exists():
            raise RuntimeError(f"실제 홈 사본에 {absent}/ 가 있다(공용 저장소·원격에 닿을 수 있음)")
    board_cmd_cases.ensure_real_copy_safe(real, work, environment)
    reads = expand_config_real(spec["config_real"], real)
    python_rows = [config_run_step("py", real, real, step, environment) for step in reads]
    rust_rows = [config_run_step("rs", real, real, step, environment) for step in reads]
    count = config_compare_rows(CONFIG_CASE + "(실제 홈)", python_rows, rust_rows, comparison)
    comparison.require_cases(CONFIG_CASE, "config_real", count)
    writes_root = work / "real-config"
    shutil.copytree(real, writes_root, symlinks=True)
    config_run_both(CONFIG_CASE + "(실제 홈 쓰기)", writes_root, writes_root, spec["config_real_writes"], environment,
                    comparison)


def compare_config_commands(work: Path, environment: dict[str, str], comparison, real_home: Path | None) -> None:
    """R3-05 명령 묶음 일곱을 홈 B·N·A 에서 두 판으로 돈다(설계 12장)."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    for group in CONFIG_GROUPS:
        if not spec.get(group):
            comparison.require_cases(CONFIG_CASE, f"사례 파일 묶음 {group}", 0)
            return
    inherited = {name for name in os.environ if name.upper().startswith(INHERITED_PREFIX)} - set(KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, board_cmd_cases.NOW_VARIABLE: board_cmd_cases.FIXED_NOW}
    plans = (("B", ("config_repo", "config_slots", "config_fail", "config_args")),
             ("N", ("config_repo", "config_slots", "config_fail", "config_args", "config_mixed")),
             ("A", ("config_repo",)))
    for layout, groups in plans:
        for group in groups:
            root = work / f"config-{layout}-{group}"
            home = make_config_root(root, layout, fixed)
            sides = ((("py", None), ("rs", None)) if group != "config_mixed" else
                     (("py", None), ("py", MIXED_SPLIT), ("rs", MIXED_SPLIT)))
            config_run_both(f"{CONFIG_CASE} 홈 {layout} {group}", root, home, spec[group], fixed, comparison, sides)
    if os.name == "nt":
        root = work / "config-B-powershell"
        home = make_config_root(root, "B", fixed)
        config_powershell(home, work, fixed, spec["config_powershell"], comparison)
    if real_home is not None:
        compare_config_real(real_home, work, spec, fixed, comparison)


# ── R3-06 task·현황·키 표·board init 명령(T-1119 설계 12장) ─────────────────

R306_CASE = "task·현황·init 명령"
R306_GROUPS = ("config_tasks", "config_status", "board_init", "config_task_mixed", "config_status_powershell")
# 묶음 `config_tasks`·`config_status`·`config_task_mixed`·인자 묶음 앞에 Python 드라이버로 도는 준비(저장소 등록과 슬롯 둘).
R306_BASE = (["@pm", "config", "repo", "add", "code", "--git", "{root}/code-remote.git"],
             ["@pm", "config", "worktree", "add", "code", "--user-ack", "code"],
             ["@pm", "config", "worktree", "add", "code", "--user-ack", "code"],
             ["@git", "home", "add", "-A"], ["@git", "home", "commit", "-q", "--allow-empty", "-m", "슬롯 준비"])
# init 홈: 자기 행·local.conf·pm_state·훅을 지운 첫 init 앞 상태.
R306_INIT_PREP = (["@areas-strip", "{areas}", "{home_name}"], ["@remove", "{home_dir}/.project_manager/local.conf"],
                  ["@remove", "{home_dir}/.project_manager/wiki/pm_state.md"])
R306_MIXED_SPLIT = 6
ARG_CASES_FILE = REPO_ROOT / "crates" / "pm-cli" / "tests" / "fixtures" / "task_arg_cases.tsv"
ARG_TOOLS = {"config": "config", "board": "board", "keys": KEYS_TOOL}
# 인자 사례 가운데 Rust 판만 다른 13개(설계 5.2절, `config_cli::tests::TASK_RUST_ONLY` 와 같은 목록)는 넣지 않는다.
RUST_ONLY_ARG_CASES = {
    ("config", '["status", "--with-board", "--json"]'), ("config", '["status", "--with-adapters", "--json"]'),
    ("config", '["status", "--json", "--from", "x"]'), ("config", '["status", "--json", "--"]'),
    ("config", '["task", "todo", "done", "t1", "３"]'), ("config", '["task", "todo", "done", "t1", "99999999999999999999"]'),
    ("keys", '["--json", "--keys"]'), ("keys", '["--keys", "--json", "--json"]'), ("keys", '["--k"]'),
    ("keys", '["--keys", "--js"]'), ("keys", '["-h"]'), ("keys", '["--help"]'), ("keys", '["--keys", "--keys"]'),
}
# 종료 코드만 같고 Python 표준 오류가 argparse 꼴이 아닌 사례(D2: Python 은 뒤 단계 옵션을 받아 `--json` 없음으로 거절하고, Rust 는
# 옵션을 모른다). 설계 12.2절의 "rc 만 같음 가운데 argparse 꼴" 거르기에서 빠지는 것.
D2_TEXT_ARG_CASES = {("config", '["status", "--from", "x"]'), ("config", '["status", "--with-board"]')}
POWERSHELL_RAW_SCRIPT = (
    "$p = Start-Process -FilePath {program} -ArgumentList {arguments} -NoNewWindow -Wait -PassThru "
    "-RedirectStandardOutput {stdout_file} -RedirectStandardError {stderr_file}; exit $p.ExitCode"
)


def r306_root(work: Path, name: str, layout: str, environment: dict[str, str], prep: tuple = R306_BASE,
              home_name: str = "home") -> tuple[Path, Path]:
    """홈을 만들고 준비 단계를 돈 뒤 홈 git 에 커밋한다(두 판의 시작 상태)."""
    root = work / name
    home = make_config_root(root, layout, environment, home_name)
    for step in prep:
        config_prepare(step, root, home, environment)
    return root, home


def count_commands(steps: list[list[str]]) -> int:
    return sum(1 for step in steps if not step[0].startswith(PREP_PREFIX) or step[0] in (CLOSED_PREFIX, WITH_PREFIX))


def arg_case_steps() -> list[list[str]]:
    """인자 사례 가운데 Python 해석이 되는 사례(`ok`)와 종료 코드 2 사례(Rust 판만 다른 13개를 뺀다). 도움말 사례는 넣지 않는다
    (argparse 와 clap 의 도움말 글은 다르다, 설계 5.2절)."""
    steps = []
    for line in ARG_CASES_FILE.read_text(encoding="utf-8").splitlines():
        _group, tool, argv_json, returncode, _values = line.split("\t")
        if (tool, argv_json) in RUST_ONLY_ARG_CASES | D2_TEXT_ARG_CASES or returncode not in ("ok", "2"):
            continue
        steps.append([ARG_TOOLS[tool], *json.loads(argv_json)])
    return steps


def run_in_powershell_raw(argv: list[str], cwd: Path, environment: dict[str, str], stem: Path) -> tuple[int, bytes, bytes]:
    """PowerShell 5.1 의 `Start-Process -RedirectStandardOutput` 로 받은 원 바이트(설계 12.5절)."""
    import twoway
    stdout_file, stderr_file = stem.with_suffix(".out"), stem.with_suffix(".err")
    arguments = " ".join('"' + part + '"' for part in argv[1:])
    script = POWERSHELL_RAW_SCRIPT.format(program=twoway.powershell_quote(argv[0]),
                                          arguments=twoway.powershell_quote(arguments),
                                          stdout_file=twoway.powershell_quote(str(stdout_file)),
                                          stderr_file=twoway.powershell_quote(str(stderr_file)))
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    completed = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded], cwd=cwd,
                               env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    return completed.returncode, stdout_file.read_bytes(), stderr_file.read_bytes()


def r306_powershell(work: Path, environment: dict[str, str], spec: dict, comparison) -> None:
    """Windows: 기계 JSON 둘은 원 바이트로, 사람 글 둘은 R2-09 받기 꼴로 맞댄다(설계 12.5절)."""
    import twoway
    root, home = r306_root(work, "r306-powershell", "B", environment,
                           (*R306_BASE, ["@pm", "config", "task", "new", "작업"],
                            ["@pm", "config", "task", "todo", "add", "작업", "한글 할 일 ✓"]))
    folder = work / "powershell" / "r306"
    folder.mkdir(parents=True)
    case_environment = {key: value for key, value in environment.items() if key not in twoway.PYTHON_UTF8_VARIABLES}
    steps = spec["config_status_powershell"]
    for number, step in enumerate(steps):
        python_argv, rust_argv = config_argv("py", home, step), config_argv("rs", home, step)
        row = {"home": R306_CASE, "case": f"PowerShell: {' '.join(step)}"}
        if "--json" in step:
            python_rc, python_out, python_err = run_in_powershell_raw(python_argv, home, case_environment,
                                                                      folder / f"{number:03d}-py")
            rust_rc, rust_out, rust_err = run_in_powershell_raw(rust_argv, home, case_environment, folder / f"{number:03d}-rs")
            direct = twoway.run_case(rust_argv, home, case_environment)
            try:
                python_out.decode("utf-8")
                rust_out.decode("utf-8")
                strict = True
            except UnicodeDecodeError:
                strict = False
            python_fixed, _, rust_fixed, _ = rules.strip_later_stage_status(python_out, python_err, rust_out)
            if step[0] == KEYS_TOOL:
                python_fixed, rust_fixed, _ = rules.strip_unported_key_rows(python_fixed, rust_fixed)
            same = strict and (python_rc, python_fixed) == (rust_rc, rust_fixed) and direct.stdout == rust_out
            row.update(rc=[python_rc, rust_rc], verdict="같음" if same else "설명 안 된 차이",
                       detail=f"원 바이트 {len(python_out)}·{len(rust_out)}")
            comparison.add(row, None if same else (python_out, python_err, rust_out, rust_err))
            comparison.powershell["stdout_lines"] += 1
        else:
            python_rc, python_lines, python_err_lines = twoway.run_in_powershell(python_argv, home, case_environment,
                                                                                 folder / f"{number:03d}-py")
            rust_rc, rust_lines, rust_err_lines = twoway.run_in_powershell(rust_argv, home, case_environment,
                                                                           folder / f"{number:03d}-rs")
            python_stdout = "".join(line + "\n" for line in python_lines).encode("utf-8")
            rust_stdout = "".join(line + "\n" for line in rust_lines).encode("utf-8")
            if step[0] == KEYS_TOOL:
                python_stdout, rust_stdout, _ = rules.strip_unported_key_rows(python_stdout, rust_stdout)
            row["rc"] = [python_rc, rust_rc]
            twoway.judge(row,
                         subprocess.CompletedProcess(step, python_rc, python_stdout,
                                                     "".join(line + "\n" for line in python_err_lines).encode("utf-8")),
                         subprocess.CompletedProcess(step, rust_rc, rust_stdout,
                                                     "".join(line + "\n" for line in rust_err_lines).encode("utf-8")))
            comparison.add(row, None)
            comparison.powershell["stdout_lines"] += len(python_lines)
            comparison.powershell["stderr_lines"] += len(python_err_lines)
        comparison.powershell["cases"] += 1
    comparison.require_cases(R306_CASE, "config_status_powershell", len(steps))


def compare_r306_commands(work: Path, environment: dict[str, str], comparison) -> None:
    """R3-06 묶음을 홈 B·N·A(task·현황), BI·NI·AI·I.dot(init), 섞인 시나리오, 인자 사례로 두 판에 돈다(설계 12.2절)."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    for group in R306_GROUPS:
        if not spec.get(group):
            comparison.require_cases(R306_CASE, f"사례 파일 묶음 {group}", 0)
            return
    arg_steps = arg_case_steps()
    if not arg_steps:
        comparison.require_cases(R306_CASE, "인자 사례", 0)
        return
    inherited = {name for name in os.environ if name.upper().startswith(INHERITED_PREFIX)} - set(KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, board_cmd_cases.NOW_VARIABLE: board_cmd_cases.FIXED_NOW}
    for layout in ("B", "N", "A"):
        root, home = r306_root(work, f"r306-{layout}-tasks", layout, fixed)
        steps = spec["config_tasks"] + spec["config_status"]
        count = config_run_both(f"{R306_CASE} 홈 {layout} config_tasks·config_status", root, home, steps, fixed, comparison)
        comparison.require_cases(R306_CASE, f"홈 {layout} config_tasks", count_commands(spec["config_tasks"]) if count else 0)
        comparison.require_cases(R306_CASE, f"홈 {layout} config_status", count_commands(spec["config_status"]) if count else 0)
    for layout, home_name in (("B", "home"), ("N", "home"), ("A", "home"), ("A", "I.dot")):
        steps = spec["board_init"] if home_name == "home" else [["board", "init"]]
        root, home = r306_root(work, f"r306-{layout}-init-{home_name}", layout, fixed, R306_INIT_PREP, home_name)
        if layout in ("B", "N"):
            checked(["git", "commit", "-q", "-am", "행 지움"], home / ".project_manager" / "board", fixed)
        checked(["git", "add", "-A"], home, fixed)
        checked(["git", "commit", "-q", "--allow-empty", "-m", "init 전"], home, fixed)
        config_run_both(f"{R306_CASE} 홈 {layout}I {home_name} board_init", root, home, steps, fixed, comparison)
    root, home = r306_root(work, "r306-B-mixed", "B", fixed)
    config_run_both(f"{R306_CASE} 홈 B config_task_mixed", root, home, spec["config_task_mixed"], fixed, comparison,
                    (("py", None), ("py", R306_MIXED_SPLIT), ("rs", R306_MIXED_SPLIT)), R306_MIXED_SPLIT)
    root, home = r306_root(work, "r306-B-args", "B", fixed)
    config_run_both(f"{R306_CASE} 홈 B 인자 사례", root, home, arg_steps, fixed, comparison)
    if os.name == "nt":
        r306_powershell(work, fixed, spec, comparison)
