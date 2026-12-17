"""6단계 `pm import`·`pm config add-harness`·`pm config apply` 의 두 판 대조(R6-05, 설계 10장). 사례는 `cases/stage6_import.json`
의 `import`(S1 새 홈, S2 `--into`, S4 하네스 추가와 반영).

사례마다 빈 뿌리를 만들어 준비 동작과 명령을 차례로 돈다. Python 은 슬롯 `pm_import.py <인자> --from <슬롯>` 과 홈의 엔진
`pm_config.py <하위 명령>`, Rust 는 `pm --home <뿌리> import <인자>` 와 `pm --home <홈> config <하위 명령>` 이다. Python 으로 돈 뿌리를
옆으로 옮기고 같은 자리에서 Rust 를 돌린다(출력의 경로가 같아진다, 뿌리는 `{홈}` 으로 가린다).

준비 동작: `@repo <폴더>`(git init), `@bare <이름>`(빈 bare 저장소), `@write <경로> <글>`, `@commit <폴더>`.
명령: `["import", 인자…]`, `["config", <홈 폴더>, <하위 명령>, 인자…]`.

비교는 단계마다 종료 코드, 표준 출력, 표준 오류, 끝 상태다. 끝 상태는 뿌리 아래 파일(`.git` 안은 `config`·`HEAD` 만, bare 저장소는
HEAD 커밋의 트리 해시만, 설치 기록·어댑터 설정 기록은 읽은 JSON, local.conf 는 글, 그 밖은 내용 해시)과 홈마다의
`git status --porcelain` 이다. 규칙은 `rules.import_outputs`·`rules.import_state` 가 건다.
"""
import hashlib
import json
import os
import stat
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import install_receipt_v3
import rules
import stage3
import stage6_adapter

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage6_import.json"
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{'.exe' if os.name == 'nt' else ''}"
CASE = "설치"
PREP_PREFIX = "@"
ROOT_MARK = "{root}"
BARE_SUFFIX = ".git"
JSON_FILES = (".project_manager/install.json", ".project_manager/adapter_baseline.json")
TEXT_FILES = (".project_manager/local.conf",)
# 압축 한도 기록(R7-05)은 읽은 JSON 의 `applied_at`(실행한 초)을 두 판에 같게 자리 표시로 둔다(`rules.normalized_applied_at`).
CTX_RECORD = ".project_manager/.local/ctx-budget.json"
GIT_KEPT = ("config", "HEAD")


def argv_for(side: str, root: Path, step: list[str]) -> tuple[list[str], Path]:
    step = [item.replace(ROOT_MARK, str(root)) for item in step]
    if step[0] == "import":
        if side == "py":
            return [sys.executable, "-B", str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), *step[1:], "--from",
                    str(REPO_ROOT)], root
        return [str(RUST_PM), "--home", str(root), *step], root
    home = root / step[1]
    if side == "py":
        return [sys.executable, "-B", str(home / ".project_manager" / "tools" / "pm_config.py"), *step[2:]], home
    return [str(RUST_PM), "--home", str(home), "config", *step[2:]], home


def prepare(step: list[str], root: Path, environment: dict[str, str]) -> None:
    kind, *rest = step
    if kind == "@repo":
        (root / rest[0]).mkdir(parents=True)
        stage3.checked(["git", "init", "-q", "-b", "main"], root / rest[0], environment)
    elif kind == "@bare":
        stage3.checked(["git", "init", "-q", "--bare", "-b", "main", rest[0]], root, environment)
    elif kind == "@write":
        target = stage6_adapter.place(root, rest[0])
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(rest[1].encode("utf-8"))
    elif kind == "@commit":
        stage3.checked(["git", "add", "-A"], root / rest[0], environment)
        stage3.checked(["git", "commit", "-q", "--allow-empty", "-m", "준비"], root / rest[0], environment)
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


# 뿌리 진입 스크립트 — 값에 실행 비트를 붙인다(규칙 '진입 스크립트 본문' 이 있음과 실행 비트만 맞댄다, R6-07).
ENTRY_SCRIPTS = ("pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd")


def file_value(relative: str, path: Path):
    tail = relative.split("/", 1)[-1]
    if tail in JSON_FILES:
        return json.loads(path.read_text(encoding="utf-8"))
    if tail in TEXT_FILES:
        return path.read_bytes().decode("utf-8", "replace")
    if tail == CTX_RECORD:
        return rules.normalized_applied_at(json.loads(path.read_text(encoding="utf-8")))
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    if tail in ENTRY_SCRIPTS:
        executable = int(os.name != "nt" and bool(path.stat().st_mode & stat.S_IXUSR))
        return f"{digest} x{executable}"
    return digest


def state(root: Path, environment: dict[str, str]) -> dict:
    """끝 상태 — 파일 트리와 홈마다의 git 상태."""
    files, statuses = {}, {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        parts = relative.split("/")
        if parts[0].endswith(BARE_SUFFIX):
            continue
        if ".git" in parts:
            index = parts.index(".git")
            if path.is_dir() and index == len(parts) - 1:
                home = root.joinpath(*parts[:index])
                completed = stage3.git(home, environment, "status", "--porcelain", "--untracked-files=all")
                statuses["/".join(parts[:index]) or "."] = completed.stdout.decode("utf-8", "replace")
            if len(parts) != index + 2 or parts[index + 1] not in GIT_KEPT:
                continue
        if path.is_symlink():
            files[relative] = "<link>" + os.readlink(path)
        elif path.is_file():
            files[relative] = file_value(relative, path)
    for bare in sorted(root.glob(f"*{BARE_SUFFIX}")):
        completed = stage3.git(bare, environment, "rev-parse", "HEAD^{tree}")
        files[bare.name + "@HEAD^{tree}"] = completed.stdout.decode().strip() if completed.returncode == 0 else "(없음)"
    return {"files": files, "git_status": statuses}


def run_side(side: str, root: Path, steps: list[list[str]], environment: dict[str, str]) -> list:
    root.mkdir(parents=True)
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(step, root, environment)
            continue
        before = state(root, environment)
        argv, cwd = argv_for(side, root, step)
        completed = subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
        rows.append((" ".join(step), board_cmd_cases.mask(completed, root), before, state(root, environment)))
    return rows


def judge(case: dict, python: tuple, rust: tuple, version: str) -> dict:
    name, python_run, _, python_state = python
    _, rust_run, rust_before, rust_state = rust
    row = {"home": CASE, "case": f"{CASE}: {case['name']}: {name}", "summary": name, "rc": [python_run.returncode, rust_run.returncode]}
    python_stdout, python_stderr, rust_stdout, rust_stderr, applied = rules.import_outputs(
        python_run.returncode, (python_run.stdout, python_run.stderr), (rust_run.stdout, rust_run.stderr))
    # Windows 의 Python 판은 `[keep]` 줄을 대소문자를 접어 정렬한다(앞 설치 묶음과 같은 규칙).
    reordered = rules.fold_windows_path_order(python_stdout, rust_stdout, os.name == "nt")
    if reordered is not None:
        python_stdout, applied = reordered, {*applied, rules.RULE_WINDOWS_PATH_ORDER}
    python_state, rust_state, state_rules = rules.import_state(python_state, rust_state, rust_before, template_sha256, version)
    applied = [rule for rule in rules.RULE_NAMES if rule in {*applied, *state_rules}]
    differing = [label for label, left, right in (("종료 코드", python_run.returncode, rust_run.returncode),
                                                  ("표준 출력", python_stdout, rust_stdout),
                                                  ("표준 오류", python_stderr, rust_stderr),
                                                  ("끝 상태", python_state, rust_state)) if left != right]
    if differing:
        detail = "다른 것: " + ", ".join(differing)
        if python_state != rust_state:
            python_files, rust_files = python_state["files"], rust_state["files"]
            keys = sorted({*python_files, *rust_files})
            detail += " (" + ", ".join(key for key in keys if python_files.get(key) != rust_files.get(key))[:400] + ")"
            if python_state["git_status"] != rust_state["git_status"]:
                detail += " (git 상태)"
        row.update(verdict="설명 안 된 차이", detail=detail)
    else:
        row.update(verdict="알려진 차이" if applied else "같음", rules=applied)
    return row


def template_sha256(template: str) -> str:
    return install_receipt_v3.content_sha256((REPO_ROOT / template).read_bytes())


def load_cases() -> list[dict]:
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8")).get("import", [])
    return [case for case in spec if any(not step[0].startswith(PREP_PREFIX) for step in case["steps"])]


def compare_import(work: Path, environment: dict[str, str], comparison) -> int:
    spec = load_cases()
    if not spec:
        raise RuntimeError(f"사례 0건: {CASES_FILE.name} import")
    if not RUST_PM.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_PM}")
    version = stage6_adapter.engine_rev()
    folder = work / "import"
    folder.mkdir()
    user_home = folder / "user-home"
    user_home.mkdir()
    inherited = {name for name in os.environ if name.upper().startswith(stage3.INHERITED_PREFIX)} - set(stage3.KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **stage3.FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, "HOME": str(user_home), "USERPROFILE": str(user_home)}
    count = 0
    for number, case in enumerate(spec):
        root = folder / f"case-{number:02d}"
        python_rows = run_side("py", root, case["steps"], fixed)
        root.rename(root.with_name(root.name + ".py"))
        rust_rows = run_side("rs", root, case["steps"], fixed)
        for python, rust in zip(python_rows, rust_rows):
            comparison.add(judge(case, python, rust, version), (python[1].stdout, python[1].stderr, rust[1].stdout, rust[1].stderr))
            count += 1
        if len(python_rows) != len(rust_rows) or not python_rows:
            comparison.add({"home": CASE, "case": f"{CASE}: {case['name']}", "summary": "단계 수",
                            "verdict": "설명 안 된 차이", "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(CASE, CASE, count)
    print(f"  설치 대조: 사례 {len(spec)}개(단계 {count}개)")
    return count
