"""6단계 설치 파일 쓰기와 에이전트 카드의 두 판 대조(R6-02, 설계 12장). 사례는 `cases/stage6_install.json`.

묶음 "설치 파일 쓰기": 사례마다 git 홈(`home/`)과 홈 밖 폴더(`outside/`)를 가진 뿌리를 만들고 준비 동작을 한 뒤 Python 구동기
(`install_drive.py`)를 돈다. 뿌리를 옆으로 옮기고 같은 자리에 새로 만들어 같은 준비 뒤 Rust 구동기(`install_drive` 예제)를 돈다(표시
경로가 같아진다). 비교는 종료 코드, 표준 출력, 표준 오류, 홈 파일 트리(바이트 sha256, 실행 비트, 링크 대상), 홈 밖 폴더 트리,
`git status --porcelain --untracked-files=all` 이다. Python 쪽에는 규칙 '엔진 사본 자리'·'진입 스크립트 자리'(Rust 판은 엔진 사본과
진입 스크립트를 넣지 않는다)를 늘 걸고, 사례가 이름 붙은 규칙을 적었으면 그 규칙(`rules.explain_install_case`)을 먼저 건다.

묶음 "에이전트 카드": 홈은 Python `pm_import.py --new` 로 claude·opencode·셋 모두를 만든다. 사례마다 사본 뿌리에 준비 동작을 하고
Python `config init`(고정 시계 드라이버)과 Rust `config init`(`pm_drive` 예제)을 돈다. 비교는 R3-06 init 비교(`stage3.config_judge`,
'보호 훅 모형'·옮기지 않는 키 규칙 포함)에 어댑터 폴더 트리, 홈 밖 폴더 트리, 홈 `git status` 를 더한 것이다. 사례의 이름 붙은 규칙은
그 앞에 건다. 권한을 바꾼 사례는 상태를 읽은 뒤 권한을 되돌린다.
"""
import hashlib
import engine_pin
import json
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import rules
import stage3

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage6_install.json"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_INSTALL_DRIVE = REPO_ROOT / "target" / "release" / "examples" / f"install_drive{EXECUTABLE_SUFFIX}"
PYTHON_INSTALL_DRIVE = TWOWAY_DIR / "install_drive.py"
INSTALL_CASE = "설치 파일 쓰기"
CARD_CASE = "에이전트 카드"
HOME = "home"
OUTSIDE = "outside"
DRIVE_STEP = "drive"
ROOT_MARK = "{root}"
ADAPTER_DIRS = (".claude", ".codex", ".opencode", ".agents")
HOME_HARNESSES = {"claude": "claude", "opencode": "opencode", "all": "all"}
PREP_PREFIX = "@"


def write_bytes(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def prepare(step: list[str], root: Path, environment: dict[str, str]) -> None:
    """준비 동작 하나. 경로는 사례 뿌리 기준이고 `{root}` 는 뿌리 절대 경로다."""
    kind, *rest = step
    rest = [item.replace(ROOT_MARK, str(root)) for item in rest]
    target = root / rest[0] if rest else root
    if kind == "@write":
        write_bytes(target, rest[1].encode("utf-8"))
    elif kind == "@writehex":
        write_bytes(target, bytes.fromhex(rest[1]))
    elif kind == "@shipped":
        write_bytes(target, (REPO_ROOT / rest[1]).read_bytes())
    elif kind == "@mkdir":
        target.mkdir(parents=True, exist_ok=True)
    elif kind == "@link":
        target.parent.mkdir(parents=True, exist_ok=True)
        os.symlink(rest[1], target)
    elif kind == "@chmod":
        os.chmod(target, int(rest[1], 8))
    elif kind == "@remove":
        target.unlink()
    elif kind == "@rmtree":
        board_cmd_cases.remove_tree(target)
    elif kind == "@sub":
        text = target.read_bytes().decode("utf-8")
        if rest[1] not in text:
            raise ValueError(f"바꿀 글이 없다: {rest[0]}: {rest[1]!r}")
        target.write_bytes(text.replace(rest[1], rest[2]).encode("utf-8"))
    elif kind == "@conf":
        # 홈 local.conf 의 `키=` 줄을 `키=값` 으로 바꾼다(없으면 끝에 더한다).
        conf = root / HOME / ".project_manager" / "local.conf"
        lines = [line for line in conf.read_text(encoding="utf-8").splitlines(keepends=True) if not line.startswith(rest[0] + "=")]
        conf.write_text("".join(lines) + f"{rest[0]}={rest[1]}\n", encoding="utf-8", newline="")
    elif kind == "@crlf":
        target.write_bytes(target.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    elif kind == "@git":
        stage3.checked(["git", *rest[1:]], target, environment)
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def tree_state(folder: Path, skipped: tuple = (".git",)) -> dict[str, str]:
    """폴더 아래 항목마다 꼴 — 파일 `f <sha256> <실행 비트>`, 링크 `l <대상>`, 폴더 `d`, 그 밖 `o`. `.git` 은 뺀다."""
    found: dict[str, str] = {}
    if not folder.is_dir() or folder.is_symlink():
        return found
    for current, directories, names in os.walk(folder):
        here = Path(current)
        kept = []
        for name in sorted(directories):
            path = here / name
            relative = path.relative_to(folder).as_posix()
            if name in skipped and here == folder:
                continue
            if path.is_symlink():
                found[relative] = f"l {os.readlink(path)}"
            else:
                found[relative] = "d"
                kept.append(name)
        directories[:] = kept
        for name in sorted(names):
            path = here / name
            relative = path.relative_to(folder).as_posix()
            info = os.lstat(path)
            if stat.S_ISLNK(info.st_mode):
                found[relative] = f"l {os.readlink(path)}"
            elif stat.S_ISREG(info.st_mode):
                executable = int(os.name != "nt" and bool(info.st_mode & stat.S_IXUSR))
                found[relative] = f"f {hashlib.sha256(path.read_bytes()).hexdigest()} {executable}"
            else:
                found[relative] = "o"
    return found


def git_status(home: Path, environment: dict[str, str]) -> str | None:
    if not (home / ".git").is_dir():
        return None
    completed = stage3.git(home, environment, "status", "--porcelain", "--untracked-files=all")
    return completed.stdout.decode("utf-8", "replace")


def restore_permissions(root: Path) -> None:
    """권한을 바꾼 사례 뒤 지우기·옮기기가 되도록 폴더에 쓰기 권한, 파일에 읽기·쓰기 권한을 준다(링크는 건너뛴다)."""
    if os.name == "nt":
        return
    for current, directories, names in os.walk(root):
        for name in directories + names:
            path = Path(current) / name
            if path.is_symlink():
                continue
            mode = os.lstat(path).st_mode
            wanted = mode | (stat.S_IRWXU if stat.S_ISDIR(mode) else stat.S_IRUSR | stat.S_IWUSR)
            if wanted != mode:
                os.chmod(path, wanted)
    os.chmod(root, os.lstat(root).st_mode | stat.S_IRWXU)


def outputs(completed: subprocess.CompletedProcess) -> tuple[int, bytes, bytes]:
    return completed.returncode, completed.stdout, completed.stderr


# ── 설치 파일 쓰기 ──────────────────────────────────────────────────────

def make_install_base(root: Path, environment: dict[str, str]) -> None:
    home = root / HOME
    home.mkdir(parents=True)
    (root / OUTSIDE).mkdir()
    stage3.checked(["git", "init", "-q", "-b", "main", str(home)], root, environment)
    (home / "README.md").write_bytes(b"readme\n")
    stage3.checked(["git", "add", "-A"], home, environment)
    stage3.checked(["git", "commit", "-q", "-m", "base"], home, environment)


def install_state(root: Path, environment: dict[str, str]) -> dict:
    home = root / HOME
    return {"home": tree_state(home), "outside": tree_state(root / OUTSIDE), "status": git_status(home, environment)}


def run_install_side(side: str, base: Path, root: Path, steps: list[list[str]], environment: dict[str, str]) -> list:
    """사례 하나를 한 판으로 — 단계마다 (전 상태, 결과, 끝 상태)."""
    shutil.copytree(base, root, symlinks=True)
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(step, root, environment)
            continue
        before = install_state(root, environment)
        home = root / HOME
        if side == "py":
            argv = [sys.executable, "-B", str(PYTHON_INSTALL_DRIVE), str(REPO_ROOT), str(home)]
        else:
            argv = [str(RUST_INSTALL_DRIVE), str(home)]
        completed = subprocess.run(argv, cwd=root, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
        rows.append((before, outputs(completed), install_state(root, environment)))
    restore_permissions(root)
    return rows


def state_text(states: list) -> bytes:
    """차이 보고에 붙이는 두 끝 상태. 상태 안의 바이트 값은 글로 바꿔 적는다."""
    return json.dumps(states, ensure_ascii=False, default=lambda value: value.decode("utf-8", "replace")
                      if isinstance(value, bytes) else repr(value)).encode("utf-8")


def judge_install(case: dict, home: Path, python: tuple, rust: tuple) -> dict:
    before, python_run, python_state = python
    _, rust_run, rust_state = rust
    row = {"home": INSTALL_CASE, "case": f"{INSTALL_CASE}: {case['name']}", "summary": case["name"],
           "rc": [python_run[0], rust_run[0]]}
    python_stdout, python_tree, python_status, applied = rules.strip_install_engine_copy(
        python_run[1], python_state["home"], python_state["status"], str(home))
    python_run = (python_run[0], python_stdout, python_run[2])
    python_state = {**python_state, "home": python_tree, "status": python_status}
    rule = case.get("rule")
    if rule:
        explained = rules.explain_install_case(rule, before, python_run, python_state, rust_run, rust_state)
        if explained is None:
            row.update(verdict="설명 안 된 차이", detail=f"규칙 '{rule}' 의 조건이 맞지 않음")
            return row
        python_run, python_state = explained
        applied = [*applied, rule]
    reordered = rules.fold_windows_path_order(python_run[1], rust_run[1], os.name == "nt")
    if reordered is not None:
        python_run = (python_run[0], reordered, python_run[2])
        applied = [*applied, rules.RULE_WINDOWS_PATH_ORDER]
    differing = [label for label, left, right in (("종료 코드", python_run[0], rust_run[0]),
                                                  ("표준 출력", python_run[1], rust_run[1]),
                                                  ("표준 오류", python_run[2], rust_run[2]),
                                                  ("끝 상태", python_state, rust_state)) if left != right]
    if differing:
        row.update(verdict="설명 안 된 차이", detail="다른 것: " + ", ".join(differing))
    else:
        row.update(verdict="알려진 차이" if applied else "같음", rules=applied)
    return row


def compare_install_bundle(work: Path, spec: list[dict], environment: dict[str, str], comparison) -> int:
    folder = work / "stage6-install"
    folder.mkdir()
    base = folder / "base"
    make_install_base(base, environment)
    count = 0
    for number, case in enumerate(spec):
        if case.get("posix") and os.name == "nt":
            continue
        root = folder / f"case-{number:02d}"
        python_rows = run_install_side("py", base, root, case["steps"], environment)
        root.rename(root.with_name(root.name + ".py"))
        rust_rows = run_install_side("rs", base, root, case["steps"], environment)
        for index, (python, rust) in enumerate(zip(python_rows, rust_rows)):
            row = judge_install(case if index == 0 else {**case, "name": f"{case['name']} ({index + 1})"}, root / HOME, python, rust)
            state_note = b""
            if row["verdict"] == "설명 안 된 차이":
                state_note = state_text([python[2], rust[2]])
            comparison.add(row, (python[1][1], python[1][2] + state_note, rust[1][1], rust[1][2]))
            count += 1
        if len(python_rows) != len(rust_rows) or not python_rows:
            comparison.add({"home": INSTALL_CASE, "case": f"{INSTALL_CASE}: {case['name']}", "summary": "단계 수",
                            "verdict": "설명 안 된 차이", "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(INSTALL_CASE, INSTALL_CASE, count)
    print(f"  {INSTALL_CASE}: 단계 {count}개")
    return count


# ── 에이전트 카드 ───────────────────────────────────────────────────────

def make_card_base(root: Path, harness: str, environment: dict[str, str]) -> None:
    home = root / HOME
    root.mkdir(parents=True)
    (root / OUTSIDE).mkdir()
    stage3.checked([sys.executable, "-B", str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
                    "--harness", harness, "--from", str(REPO_ROOT)], root, environment)
    engine_pin.write_engine_pin(home)
    stage3.checked(["git", "add", "-A"], home, environment)
    stage3.checked(["git", "commit", "-q", "-m", "생성 홈"], home, environment)


def card_state(root: Path, environment: dict[str, str]) -> dict:
    home = root / HOME
    state = stage3.config_end_state(home, environment)
    state["adapters"] = {name: tree_state(home / name) for name in ADAPTER_DIRS}
    state["outside"] = tree_state(root / OUTSIDE)
    state["status"] = git_status(home, environment)
    return state


def run_card_side(side: str, base: Path, root: Path, steps: list[list[str]], environment: dict[str, str]) -> list:
    """사례 하나를 한 판으로 — 단계마다 (이름, 결과, 끝 상태, 닫힌 표준 출력 아님, 판, 전 상태)."""
    shutil.copytree(base, root, symlinks=True)
    home = root / HOME
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(step, root, environment)
            continue
        before = card_state(root, environment)
        # Rust 는 설계대로 `--home <홈>` 을 준다(현재 폴더에서 위로 찾기는 설치 기록을 홈 표지로 보아 '기록 없음' 사례에 닿지 않는다).
        argv = stage3.config_argv(side, home, step) if side == "py" else [str(board_cmd_cases.RUST_DRIVER), "--", "--home", str(home), *step]
        completed = board_cmd_cases.mask(stage3.twoway_runner("open")(argv, home, environment), home)
        rows.append((" ".join(step), completed, card_state(root, environment), False, side, before))
    restore_permissions(root)
    return rows


def judge_card(case: dict, python: tuple, rust: tuple) -> dict:
    name, python_run, python_state, closed, side, before = python
    rust_run, rust_state = rust[1], rust[2]
    row = {"home": CARD_CASE, "case": f"{CARD_CASE}: {case['name']}: {name}", "summary": name,
           "rc": [python_run.returncode, rust_run.returncode]}
    rule = case.get("rule")
    if rule:
        explained = rules.explain_install_case(rule, before, outputs(python_run), python_state, outputs(rust_run), rust_state)
        if explained is None:
            row.update(verdict="설명 안 된 차이", detail=f"규칙 '{rule}' 의 조건이 맞지 않음")
            return row
        (returncode, stdout, stderr), python_state = explained
        python_run = subprocess.CompletedProcess(python_run.args, returncode, stdout, stderr)
    stage3.config_judge(row, (name, python_run, python_state, closed, side), rust[:5])
    if rule and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="알려진 차이", rules=[rule, *(item for item in row.get("rules", []) if item != rule)])
    return row


def compare_card_bundle(work: Path, spec: list[dict], environment: dict[str, str], comparison) -> int:
    folder = work / "stage6-cards"
    folder.mkdir()
    bases = {}
    count = 0
    for number, case in enumerate(spec):
        if case.get("posix") and os.name == "nt":
            continue
        kind = case.get("home", "claude")
        if kind not in bases:
            bases[kind] = folder / f"base-{kind}"
            make_card_base(bases[kind], HOME_HARNESSES[kind], environment)
        root = folder / f"case-{number:02d}"
        python_rows = run_card_side("py", bases[kind], root, case["steps"], environment)
        root.rename(root.with_name(root.name + ".py"))
        rust_rows = run_card_side("rs", bases[kind], root, case["steps"], environment)
        for python, rust in zip(python_rows, rust_rows):
            row = judge_card(case, python, rust)
            state_note = b""
            if row["verdict"] == "설명 안 된 차이":
                state_note = state_text([python[2], rust[2]])
            comparison.add(row, (python[1].stdout, python[1].stderr + state_note, rust[1].stdout, rust[1].stderr))
            count += 1
        if len(python_rows) != len(rust_rows) or not python_rows:
            comparison.add({"home": CARD_CASE, "case": f"{CARD_CASE}: {case['name']}", "summary": "단계 수",
                            "verdict": "설명 안 된 차이", "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(CARD_CASE, CARD_CASE, count)
    print(f"  {CARD_CASE}: 단계 {count}개")
    return count


def compare_install(work: Path, environment: dict[str, str], comparison) -> None:
    """두 묶음을 돈다. 고정 시각과 작성자는 R3-06 init 비교와 같다."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    if not RUST_INSTALL_DRIVE.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_INSTALL_DRIVE}")
    inherited = {name for name in os.environ if name.upper().startswith(stage3.INHERITED_PREFIX)} - set(stage3.KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **stage3.FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, board_cmd_cases.NOW_VARIABLE: board_cmd_cases.FIXED_NOW}
    compare_install_bundle(work, spec["install"], fixed, comparison)
    compare_card_bundle(work, spec["cards"], fixed, comparison)
