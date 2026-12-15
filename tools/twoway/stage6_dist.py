"""6단계 `pm config upstream` 의 두 판 대조(R6-07 설계 20장, 묶음 `stage6_dist`). 사례는 `cases/stage6_dist.json` 의 `upstream`.

홈은 Python `pm_import.py --new --harness codex` 로 만들고 판 고정을 둔 뒤 커밋한다(local.conf `upstream.path` 는 설치 원본 checkout).
그 옆에 git checkout 하나(`{CHECKOUT}`), git 아닌 폴더 하나(`{PLAIN}`), 없는 자리(`{MISSING}`)를 둔다. 사례마다 홈 묶음 사본을 두 판에
하나씩 둔다. Python 은 홈의 엔진을 R3-05 구동기(`stage3_cmd_drive.py`)로, Rust 는 `pm_drive -- --home <홈>` 으로 돈다.

비교는 단계마다 종료 코드, 표준 출력, 표준 오류(사본 뿌리는 `{뿌리}`), local.conf 바이트, 판 고정 바이트, git 호출 수(Unix 만:
PATH 맨 앞의 git 감싸개가 센다)다. Rust 출력에는 규칙 '판 기록'(`show` 의 `release:` 줄, D7)과 '미룬 훅 세트 검사'(Python
`set <경로>` 의 보호 훅 sidecar 경고 두 줄, 7단계, D6)를 건다(`rules.dist_outputs`). URL 성공·상대 경로·하위 동작 없음은 Rust 시험만
본다(D4·D5, 도움말 글).

준비 동작: `@drop-key <키>`(local.conf 에서 그 키 줄을 지운다), `@rm <홈 상대 경로>`.
"""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import engine_pin
import rules
import stage3

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage6_dist.json"
CASE = "실행 파일 배포"
HOME = "home"
PREP_PREFIX = "@"
ROOT_MARK = "{뿌리}"
PLACES = {"{CHECKOUT}": "checkout", "{PLAIN}": "plain", "{MISSING}": "missing"}
LOCAL_CONF = Path(".project_manager") / "local.conf"
PIN = Path(".project_manager") / "engine.pin"
GIT_BIN = "git-bin"
GIT_LOG = "git.log"
CHECKOUT_PROBE = "rev-parse --is-inside-work-tree"


def make_base(root: Path, environment: dict[str, str]) -> None:
    root.mkdir(parents=True)
    home = root / HOME
    stage3.checked([sys.executable, "-B", str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
                    "--harness", "codex", "--from", str(REPO_ROOT)], root, environment)
    engine_pin.write_engine_pin(home)
    stage3.checked(["git", "add", "-A"], home, environment)
    stage3.checked(["git", "commit", "-q", "-m", "생성 홈"], home, environment)
    checkout = root / PLACES["{CHECKOUT}"]
    checkout.mkdir()
    stage3.checked(["git", "init", "-q", "-b", "main"], checkout, environment)
    (root / PLACES["{PLAIN}"]).mkdir()


def git_wrapper(root: Path) -> Path | None:
    """git 호출을 세는 감싸개 폴더(Unix). Windows 는 세지 않는다(None)."""
    if os.name == "nt":
        return None
    real = shutil.which("git")
    folder = root / GIT_BIN
    folder.mkdir()
    script = folder / "git"
    script.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{root / GIT_LOG}'\nexec '{real}' \"$@\"\n", encoding="utf-8")
    script.chmod(0o755)
    return folder


def expand(item: str, root: Path) -> str:
    for mark, name in PLACES.items():
        item = item.replace(mark, str(root / name))
    return item


def prepare(step: list[str], home: Path) -> None:
    kind, value = step
    if kind == "@drop-key":
        conf = home / LOCAL_CONF
        lines = conf.read_text(encoding="utf-8").splitlines(keepends=True)
        conf.write_text("".join(line for line in lines if not line.startswith(f"{value}=")), encoding="utf-8", newline="")
    elif kind == "@rm":
        (home / value).unlink()
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def masked(data: bytes, root: Path) -> bytes:
    for form in (repr(str(root))[1:-1], str(root)):
        data = data.replace(form.encode("utf-8"), ROOT_MARK.encode("utf-8"))
    return data


def end_state(root: Path, home: Path) -> dict:
    log = root / GIT_LOG
    calls = log.read_text(encoding="utf-8").splitlines() if log.is_file() else []
    return {
        "local_conf": masked((home / LOCAL_CONF).read_bytes(), root).hex() if (home / LOCAL_CONF).is_file() else None,
        "pin": (home / PIN).read_bytes().hex(),
        "checkout_probes": None if os.name == "nt" else sum(CHECKOUT_PROBE in call for call in calls),
    }


def argv_for(side: str, home: Path, step: list[str]) -> list[str]:
    if side == "py":
        return stage3.config_argv("py", home, step)
    return [str(board_cmd_cases.RUST_DRIVER), "--", "--home", str(home), *step]


def run_side(side: str, base: Path, root: Path, steps: list[list[str]], environment: dict[str, str]) -> list:
    """사례 하나를 한 판으로 — 단계마다 (이름, 결과, 끝 상태)."""
    shutil.copytree(base, root, symlinks=True)
    home = root / HOME
    wrapper = git_wrapper(root)
    if wrapper is not None:
        environment = {**environment, "PATH": f"{wrapper}{os.pathsep}{environment['PATH']}"}
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(step, home)
            continue
        (root / GIT_LOG).unlink(missing_ok=True)
        completed = subprocess.run(argv_for(side, home, [expand(item, root) for item in step]), cwd=home, env=environment,
                                   capture_output=True, stdin=subprocess.DEVNULL)
        shown = subprocess.CompletedProcess(completed.args, completed.returncode, masked(completed.stdout, root),
                                            masked(completed.stderr, root))
        rows.append((" ".join(step), shown, end_state(root, home)))
    return rows


def judge(case: dict, python: tuple, rust: tuple) -> dict:
    name, python_run, python_state = python
    _, rust_run, rust_state = rust
    row = {"home": CASE, "case": f"{CASE}: {case['name']}: {name}", "summary": name,
           "rc": [python_run.returncode, rust_run.returncode]}
    python_stdout, python_stderr, rust_stdout, rust_stderr, applied = rules.dist_outputs(
        name.split(" "), (python_run.stdout, python_run.stderr), (rust_run.stdout, rust_run.stderr))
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
    """`upstream` 사례 목록(명령 단계가 없는 사례는 빼고 센다 — 비면 장치가 시작 전에 rc 1 로 끝난다)."""
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8")).get("upstream", [])
    return [case for case in spec if any(not step[0].startswith(PREP_PREFIX) for step in case["steps"])]


def compare_dist(work: Path, environment: dict[str, str], comparison) -> int:
    spec = load_cases()
    if not spec:
        raise RuntimeError(f"사례 0건: {CASES_FILE.name} upstream")
    if not board_cmd_cases.RUST_DRIVER.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {board_cmd_cases.RUST_DRIVER}")
    folder = work / "stage6-dist"
    folder.mkdir()
    user_home = folder / "user-home"
    user_home.mkdir()
    inherited = {name for name in os.environ if name.upper().startswith(stage3.INHERITED_PREFIX)} - set(stage3.KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **stage3.FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, board_cmd_cases.NOW_VARIABLE: board_cmd_cases.FIXED_NOW,
             "HOME": str(user_home), "USERPROFILE": str(user_home)}
    base = folder / "base"
    make_base(base, fixed)
    count = 0
    for number, case in enumerate(spec):
        python_root, rust_root = folder / f"d{number + 1:02d}.py", folder / f"d{number + 1:02d}.rs"
        python_rows = run_side("py", base, python_root, case["steps"], fixed)
        rust_rows = run_side("rs", base, rust_root, case["steps"], fixed)
        for python, rust in zip(python_rows, rust_rows):
            row = judge(case, python, rust)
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
