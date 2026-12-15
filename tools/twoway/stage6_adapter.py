"""6단계 어댑터 설정 판정·받아들이기의 두 판 대조(R6-03, 설계 15장). 사례는 `cases/stage6.json` 의 `adapter_config`.

홈 A(`--harness all`)와 홈 B(codex, board 하위 모듈)를 Python `pm_import.py --new` 로 만들어 커밋한다. 사례마다 홈 사본을 두 판에
하나씩 둔다. Rust 쪽 사본은 설치 기록을 schema 3 꼴로 바꾼다(`install_receipt_v3.convert`). Python 은 홈의 엔진을 R3-05·R3-06
구동기(`stage3_cmd_drive.py`, 시계 고정)로, Rust 는 `pm_drive -- --home <홈>`(`PM_DRIVE_NOW`)으로 돈다. Python 쪽은 원본이 필요한
단계에 `--from <슬롯>` 을 붙이고, 단계 첫 칸이 `!` 이면(인자 오용) 붙이지 않는다. 홈 폴더 환경 변수는 작업 폴더 안 빈 폴더로 돌린다.

준비 동작: `@write <경로> <글>`, `@crlf <경로>`, `@rm <경로>`, `@mkdir <경로>`, `@record <경로>`(지금 파일의 내용 해시를 Python
`adapter_baseline.json` 과 Rust `install.json` 의 같은 항목 `sha256` 에 같은 값으로 넣는다).

비교는 단계마다 종료 코드, 표준 출력, 표준 오류(홈 경로는 `{홈}`), 끝 상태(어댑터 설정 파일 바이트, `.pm_import_backups/` 트리,
`install.json`, Python 쪽 `adapter_baseline.json`, `local.conf` 바이트)다. 홈의 실행 파일 자리에는 자리 표시 파일을 둔다(R7-09 훅 세트
검사가 자리만 본다, git 무시). 규칙 '출하 파일 기록' 이 Python 기록을 새 꼴로 바꿔 Rust
`shipped` 와 그대로 맞댄다. 설치 기록 둘은 홈 git 이 추적하지 않는다(Rust 쪽만
기록을 바꿔 써도 현황 `git.dirty` 가 같다). Python 출력에는 규칙 '어댑터 원본 표기'·'검사 끝 줄'·'뒤 단계 현황 절'·'옮기지 않는 키'·
'인자 해석 오류 문구' 를 건다(`rules.adapter_outputs`). 7단계로 미룬 훅 세트 검사·하네스 설정 반영의 Python 줄은 지우지 않는다(시나리오
홈에서 나오지 않아야 하고, 나오면 차이로 남는다).
"""
import hashlib
import engine_pin
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import install_receipt_v3
import rules
import stage3

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage6.json"
ENGINE_REV_FILE = REPO_ROOT / "crates" / "pm-core" / "src" / "lib.rs"
ENGINE_REV_RE = re.compile(r'^pub const ENGINE_REV: &str = "([^"]+)";$', re.M)
CASE = "어댑터 설정"
HOME = "home"
BINARY_DIR = Path(".project_manager") / "bin"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
NO_FROM = "!"
PREP_PREFIX = "@"
CONFIG_FILES = (".claude/settings.json", ".opencode/opencode.jsonc", ".codex/config.toml", ".codex/hooks.json")
BACKUP_DIR = ".pm_import_backups"
RECEIPT = Path(".project_manager") / "install.json"
BASELINE = Path(".project_manager") / "adapter_baseline.json"
LOCAL_CONF = Path(".project_manager") / "local.conf"
HOME_HARNESSES = {"all": ["--harness", "all"], "codex": ["--harness", "codex", "--board-submodule"]}


def engine_rev() -> str:
    match = ENGINE_REV_RE.search(ENGINE_REV_FILE.read_text(encoding="utf-8"))
    if match is None:
        raise RuntimeError(f"ENGINE_REV 를 찾지 못했습니다: {ENGINE_REV_FILE}")
    return match.group(1)


def make_base(root: Path, kind: str, environment: dict[str, str]) -> None:
    root.mkdir(parents=True)
    home = root / HOME
    extra = HOME_HARNESSES[kind]
    if "--board-submodule" in extra:
        remote = root / "board.git"
        stage3.checked(["git", "init", "-q", "--bare", str(remote)], root, environment)
        extra = [*extra, "--board-remote", str(remote)]
    stage3.checked([sys.executable, "-B", str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
                    *extra, "--from", str(REPO_ROOT)], root, environment)
    engine_pin.write_engine_pin(home)
    # 설치 기록 둘은 추적하지 않는다 — Rust 쪽 사본만 기록을 바꿔 써도 두 판의 홈 `git.dirty` 가 같다.
    with (home / ".git" / "info" / "exclude").open("a", encoding="utf-8", newline="\n") as exclude:
        exclude.write(f"/{RECEIPT.as_posix()}\n/{BASELINE.as_posix()}\n")
    place_home_binary(home)
    stage3.checked(["git", "add", "-A"], home, environment)
    stage3.checked(["git", "rm", "-q", "--cached", "--ignore-unmatch", RECEIPT.as_posix(), BASELINE.as_posix()], home, environment)
    stage3.checked(["git", "commit", "-q", "-m", "생성 홈"], home, environment)


def place_home_binary(home: Path) -> None:
    """홈의 실행 파일 자리(`.project_manager/bin/pm`, Windows `pm.exe`)에 자리 표시 파일을 두고 홈 git 에서 뺀다. v2 홈은 그 자리에
    실행 파일을 갖고, Rust 판 훅 세트 검사(R7-09)는 출하 설정이 부르는 그 자리가 파일인지만 본다(실행하지 않는다)."""
    binary = home / BINARY_DIR / f"pm{EXECUTABLE_SUFFIX}"
    binary.parent.mkdir(parents=True, exist_ok=True)
    binary.write_bytes(b"placeholder\n")
    with (home / ".git" / "info" / "exclude").open("a", encoding="utf-8", newline="\n") as exclude:
        exclude.write(f"/{BINARY_DIR.as_posix()}/\n")


def place(home: Path, relpath: str) -> Path:
    return home.joinpath(*relpath.split("/"))


def record(side: str, home: Path, relpath: str) -> None:
    sha = install_receipt_v3.content_sha256(place(home, relpath).read_bytes())
    path = home / (BASELINE if side == "py" else RECEIPT)
    document = json.loads(path.read_text(encoding="utf-8"))
    entry = document["files" if side == "py" else "shipped"][relpath]
    entry["sha256"] = sha
    text = json.dumps(document, ensure_ascii=False, indent=2, sort_keys=side == "rs") + "\n"
    path.write_text(text, encoding="utf-8", newline="\n")


def prepare(side: str, step: list[str], home: Path) -> None:
    kind, relpath, *rest = step
    target = place(home, relpath)
    if kind == "@write":
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(rest[0].encode("utf-8"))
    elif kind == "@crlf":
        target.write_bytes(target.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    elif kind == "@rm":
        target.unlink()
    elif kind == "@mkdir":
        target.mkdir(parents=True, exist_ok=True)
    elif kind == "@record":
        record(side, home, relpath)
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def tree_bytes(folder: Path) -> dict[str, str]:
    if not folder.is_dir():
        return {}
    return {path.relative_to(folder).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(folder.rglob("*")) if path.is_file()}


def end_state(home: Path) -> dict:
    receipt_path = home / RECEIPT
    receipt = json.loads(receipt_path.read_text(encoding="utf-8")) if receipt_path.is_file() else None
    return {
        "configs": {relpath: place(home, relpath).read_bytes().hex() for relpath in CONFIG_FILES if place(home, relpath).is_file()},
        "backups": tree_bytes(home / BACKUP_DIR),
        "receipt": receipt,
        "baseline": json.loads((home / BASELINE).read_text(encoding="utf-8")) if (home / BASELINE).is_file() else None,
        "local_conf": (home / LOCAL_CONF).read_bytes().hex() if (home / LOCAL_CONF).is_file() else None,
    }


def argv_for(side: str, home: Path, step: list[str]) -> list[str]:
    with_from = step[0] != NO_FROM
    command = step[1:] if not with_from else step
    if side == "py":
        return stage3.config_argv("py", home, [*command, *(["--from", str(REPO_ROOT)] if with_from else [])])
    return [str(board_cmd_cases.RUST_DRIVER), "--", "--home", str(home), *command]


def run_side(side: str, base: Path, root: Path, steps: list[list[str]], environment: dict[str, str], version: str) -> list:
    """사례 하나를 한 판으로 — 단계마다 (이름, 결과, 끝 상태)."""
    shutil.copytree(base, root, symlinks=True)
    home = root / HOME
    if side == "rs":
        install_receipt_v3.convert(home, REPO_ROOT, version)
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(side, step, home)
            continue
        completed = subprocess.run(argv_for(side, home, step), cwd=home, env=environment, capture_output=True,
                                   stdin=subprocess.DEVNULL)
        rows.append((" ".join(step), board_cmd_cases.mask(completed, home), end_state(home)))
    return rows


def judge(case: dict, python: tuple, rust: tuple, version: str) -> dict:
    name, python_run, python_state = python
    _, rust_run, rust_state = rust
    row = {"home": CASE, "case": f"{CASE}: {case['name']}: {name}", "summary": name,
           "rc": [python_run.returncode, rust_run.returncode]}
    argv = [part for part in name.split(" ") if part != NO_FROM]
    python_stdout, python_stderr, rust_stdout, rust_stderr, applied = rules.adapter_outputs(
        argv, python_run.returncode, (python_run.stdout, python_run.stderr), (rust_run.stdout, rust_run.stderr), str(REPO_ROOT),
        version)
    python_state, rust_state, state_rules = rules.adapter_receipt_state(
        python_state, rust_state, lambda template: install_receipt_v3.content_sha256((REPO_ROOT / template).read_bytes()), version)
    applied = [rule for rule in rules.RULE_NAMES if rule in {*applied, *state_rules}]
    differing = [label for label, left, right in (("종료 코드", python_run.returncode, rust_run.returncode),
                                                  ("표준 출력", python_stdout, rust_stdout),
                                                  ("표준 오류", python_stderr, rust_stderr),
                                                  ("끝 상태", python_state, rust_state)) if left != right]
    if differing:
        row.update(verdict="설명 안 된 차이", detail="다른 것: " + ", ".join(differing))
    else:
        row.update(verdict="알려진 차이" if applied else "같음", rules=applied)
    return row


def load_cases() -> list[dict]:
    """`adapter_config` 사례 목록(단계가 없는 사례는 빼고 센다 — 비면 장치가 시작 전에 rc 1 로 끝난다)."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8")).get("adapter_config", [])
    return [case for case in spec if any(not step[0].startswith(PREP_PREFIX) for step in case["steps"])]


def compare_adapter(work: Path, environment: dict[str, str], comparison) -> int:
    spec = load_cases()
    if not spec:
        raise RuntimeError(f"사례 0건: {CASES_FILE.name} adapter_config")
    if not board_cmd_cases.RUST_DRIVER.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {board_cmd_cases.RUST_DRIVER}")
    version = engine_rev()
    folder = work / "stage6-adapter"
    folder.mkdir()
    user_home = folder / "user-home"
    user_home.mkdir()
    inherited = {name for name in os.environ if name.upper().startswith(stage3.INHERITED_PREFIX)} - set(stage3.KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **stage3.FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, board_cmd_cases.NOW_VARIABLE: board_cmd_cases.FIXED_NOW,
             "HOME": str(user_home), "USERPROFILE": str(user_home)}
    bases = {}
    count = 0
    for number, case in enumerate(spec):
        kind = case["home"]
        if kind not in bases:
            bases[kind] = folder / f"base-{kind}"
            make_base(bases[kind], kind, fixed)
        root = folder / f"case-{number:02d}"
        python_rows = run_side("py", bases[kind], root, case["steps"], fixed, version)
        root.rename(root.with_name(root.name + ".py"))
        rust_rows = run_side("rs", bases[kind], root, case["steps"], fixed, version)
        for python, rust in zip(python_rows, rust_rows):
            row = judge(case, python, rust, version)
            note = b""
            if row["verdict"] == "설명 안 된 차이":
                note = json.dumps([python[2], rust[2]], ensure_ascii=False).encode("utf-8")
            comparison.add(row, (python[1].stdout, python[1].stderr + note, rust[1].stdout, rust[1].stderr))
            count += 1
        if len(python_rows) != len(rust_rows) or not python_rows:
            comparison.add({"home": CASE, "case": f"{CASE}: {case['name']}", "summary": "단계 수",
                            "verdict": "설명 안 된 차이", "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(CASE, CASE, count)
    print(f"  {CASE}: 단계 {count}개")
    return count
