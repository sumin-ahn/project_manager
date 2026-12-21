"""6단계 `pm update` 의 두 판 대조(R6-06, 설계 17장). 사례는 `cases/update.json` 의 `update`(U01~U17).

하네스마다(claude·codex·opencode·all) 홈을 Python `pm_import.py --new <홈> --harness <h> --from <슬롯>` 으로 만들어 커밋한다(설치 기록
둘은 추적하지 않는다). 사례마다 그 홈을 두 판에 하나씩 복사한다. Rust 쪽 사본은 설치 기록을 schema 3 꼴로 바꾼다
(`install_receipt_v3.convert`)과 v1 엔진 사본을 지운 다리 뒤 꼴로 둔다(`engine_pin.drop_engine_copy`, R9-02). Python 은 홈의 엔진 `pm_update.py`(`config update` 는 `pm_config.py update`)를, Rust 는
`pm --home <홈> update`(`pm --home <홈> config update`)를 돈다. 홈은 언제나 작업 폴더 안 사본이고 `--home` 을 준다.

준비 동작: `@first`(그 판으로 한 번 갱신하고 커밋한다, 출력은 맞대지 않는다), `@write <경로> <글>`, `@rm <경로>`, `@commit`.

비교는 단계마다 종료 코드, 표준 출력, 표준 오류(홈 경로는 `{홈}`), 끝 트리(`.git` 제외, 경로 → 내용 해시)다. 규칙은
`rules.update_outputs`·`rules.update_tree` 가 건다(판 기록, 출하 파일 기록, 엔진 사본 자리, 미룬 훅 세트 검사, 두 판 훅 판정 다름,
갱신 잠금·임시 자리, 사용자 수정 백업, 인자 해석 오류 문구). 홈의 실행 파일 자리에는 자리 표시 파일을 둔다(`stage6_adapter.place_home_binary`).
"""
import hashlib
import engine_pin
import json
import os
import shutil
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
CASES_FILE = TWOWAY_DIR / "cases" / "update.json"
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{'.exe' if os.name == 'nt' else ''}"
CASE = "갱신"
HOME = "home"
PREP_PREFIX = "@"
RECEIPT = Path(".project_manager") / "install.json"
BASELINE = Path(".project_manager") / "adapter_baseline.json"
TOOLS = Path(".project_manager") / "tools"
LOCAL_CONF = Path(".project_manager") / "local.conf"
CTX_RECORD = ".project_manager/.local/ctx-budget.json"


def make_base(root: Path, harness: str, environment: dict[str, str]) -> None:
    root.mkdir(parents=True)
    home = root / HOME
    stage3.checked([sys.executable, "-B", str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
                    "--harness", harness, "--from", str(REPO_ROOT)], root, environment)
    engine_pin.write_engine_pin(home)
    with (home / ".git" / "info" / "exclude").open("a", encoding="utf-8", newline="\n") as exclude:
        exclude.write(f"/{RECEIPT.as_posix()}\n/{BASELINE.as_posix()}\n")
    stage6_adapter.place_home_binary(home)
    commit(home, environment)


def commit(home: Path, environment: dict[str, str]) -> None:
    stage3.checked(["git", "add", "-A"], home, environment)
    stage3.checked(["git", "rm", "-q", "--cached", "--ignore-unmatch", RECEIPT.as_posix(), BASELINE.as_posix()], home, environment)
    stage3.checked(["git", "commit", "-q", "--allow-empty", "-m", "준비"], home, environment)


def argv_for(side: str, home: Path, step: list[str]) -> list[str]:
    config = step[0] == "config"
    rest = step[2:] if config else step[1:]
    if side == "py":
        tool = home / TOOLS / ("pm_config.py" if config else "pm_update.py")
        return [sys.executable, "-B", str(tool), *(["update"] if config else []), *rest]
    # R6-07 뒤 인자 없는 Rust `pm update` 는 실행 파일 받기·교체를 먼저 한다(Python 에 없는 단계). `--finish` 가 R6-06 의 "지금 실행
    # 파일의 출하본으로 홈 맞추기" 그대로다. 해석 오류 사례(`--bogus`)는 인자를 그대로 둔다.
    finish = [] if "--bogus" in rest else ["--finish"]
    return [str(RUST_PM), "--home", str(home), *(["config", "update"] if config else ["update"]), *finish, *rest]


def tree(home: Path) -> dict:
    """끝 트리 — 홈 상대 경로 → 내용 해시(링크는 표지, 설치 기록은 읽은 JSON, local.conf 는 글). `.git` 은 뺀다."""
    found = {}
    for path in sorted(home.rglob("*")):
        relative = path.relative_to(home).as_posix()
        if relative == ".git" or relative.startswith(".git/"):
            continue
        if path.is_symlink():
            found[relative] = "<link>"
        elif relative == RECEIPT.as_posix():
            found[relative] = json.loads(path.read_text(encoding="utf-8"))
        elif relative == LOCAL_CONF.as_posix():
            found[relative] = path.read_bytes().decode("utf-8")
        elif relative == CTX_RECORD:
            # 압축 한도 기록(R7-05)의 `applied_at` 은 실행한 초 — 두 판에 같게 자리 표시로 둔다.
            found[relative] = rules.normalized_applied_at(json.loads(path.read_text(encoding="utf-8")))
        elif path.is_file():
            found[relative] = hashlib.sha256(path.read_bytes()).hexdigest()
    return found


def prepare(side: str, step: list[str], home: Path, environment: dict[str, str]) -> None:
    kind, *rest = step
    if kind == "@first":
        completed = subprocess.run(argv_for(side, home, ["update"]), cwd=home, env=environment, capture_output=True,
                                   stdin=subprocess.DEVNULL)
        if completed.returncode != 0:
            raise RuntimeError(f"첫 갱신 실패({side}): {completed.stderr.decode('utf-8', 'replace')}")
        commit(home, environment)
    elif kind == "@write":
        target = stage6_adapter.place(home, rest[0])
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(rest[1].encode("utf-8"))
    elif kind == "@rm":
        stage6_adapter.place(home, rest[0]).unlink()
    elif kind == "@commit":
        commit(home, environment)
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def run_side(side: str, base: Path, root: Path, steps: list[list[str]], environment: dict[str, str], version: str) -> list:
    """사례 하나를 한 판으로 — 단계마다 (이름, 결과, 준비 뒤 트리, 끝 트리)."""
    shutil.copytree(base, root, symlinks=True)
    home = root / HOME
    if side == "rs":
        install_receipt_v3.convert(home, REPO_ROOT, version)
        engine_pin.drop_engine_copy(home)
    rows = []
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(side, step, home, environment)
            continue
        before = tree(home)
        completed = subprocess.run(argv_for(side, home, step), cwd=home, env=environment, capture_output=True,
                                   stdin=subprocess.DEVNULL)
        rows.append((" ".join(step), board_cmd_cases.mask(completed, home), before, tree(home)))
    return rows


def judge(case: dict, python: tuple, rust: tuple) -> dict:
    name, python_run, _, python_tree = python
    _, rust_run, rust_before, rust_tree = rust
    row = {"home": CASE, "case": f"{CASE}: {case['name']}: {name}", "summary": name,
           "rc": [python_run.returncode, rust_run.returncode]}
    python_stdout, python_stderr, rust_stdout, rust_stderr, applied = rules.update_outputs(
        python_run.returncode, (python_run.stdout, python_run.stderr), (rust_run.stdout, rust_run.stderr))
    python_tree, rust_tree, tree_rules = rules.update_tree(python_tree, rust_tree, rust_before, python_run.stdout, rust_run.stdout)
    applied = [rule for rule in rules.RULE_NAMES if rule in {*applied, *tree_rules}]
    differing = [label for label, left, right in (("종료 코드", python_run.returncode, rust_run.returncode),
                                                  ("표준 출력", python_stdout, rust_stdout),
                                                  ("표준 오류", python_stderr, rust_stderr),
                                                  ("끝 트리", python_tree, rust_tree)) if left != right]
    if differing:
        detail = "다른 것: " + ", ".join(differing)
        if python_tree != rust_tree:
            keys = sorted({*python_tree, *rust_tree})
            detail += " (" + ", ".join(key for key in keys if python_tree.get(key) != rust_tree.get(key))[:400] + ")"
        row.update(verdict="설명 안 된 차이", detail=detail)
    else:
        row.update(verdict="알려진 차이" if applied else "같음", rules=applied)
    return row


def load_cases() -> list[dict]:
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8")).get("update", [])
    return [case for case in spec if any(not step[0].startswith(PREP_PREFIX) for step in case["steps"])]


def compare_update(work: Path, environment: dict[str, str], comparison) -> int:
    spec = load_cases()
    if not spec:
        raise RuntimeError(f"사례 0건: {CASES_FILE.name} update")
    if not RUST_PM.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_PM}")
    version = stage6_adapter.engine_rev()
    folder = work / "update"
    folder.mkdir()
    user_home = folder / "user-home"
    user_home.mkdir()
    inherited = {name for name in os.environ if name.upper().startswith(stage3.INHERITED_PREFIX)} - set(stage3.KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **stage3.FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, "HOME": str(user_home), "USERPROFILE": str(user_home)}
    bases = {}
    count = 0
    for number, case in enumerate(spec):
        harness = case["home"]
        if harness not in bases:
            bases[harness] = folder / f"base-{harness}"
            make_base(bases[harness], harness, fixed)
        root = folder / f"case-{number:02d}"
        python_rows = run_side("py", bases[harness], root, case["steps"], fixed, version)
        root.rename(root.with_name(root.name + ".py"))
        rust_rows = run_side("rs", bases[harness], root, case["steps"], fixed, version)
        for python, rust in zip(python_rows, rust_rows):
            row = judge(case, python, rust)
            comparison.add(row, (python[1].stdout, python[1].stderr, rust[1].stdout, rust[1].stderr))
            count += 1
        if len(python_rows) != len(rust_rows) or not python_rows:
            comparison.add({"home": CASE, "case": f"{CASE}: {case['name']}", "summary": "단계 수",
                            "verdict": "설명 안 된 차이", "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(CASE, CASE, count)
    print(f"  갱신 대조: 사례 {len(spec)}개(단계 {count}개)")
    return count
