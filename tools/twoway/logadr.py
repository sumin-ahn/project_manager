"""`pm log`·`pm adr`·`pm domain`·`pm board verified-at-repin` 두 판 대조 (R5-02 설계 13.1절). `twoway.py` 의 `main` 이
`compare_logadr` 를 부른다.

- 홈: 작업 폴더 안 `logadr/` 에 `make_home_a`(pm_import 새 홈, 코드 저장소 등록, 티켓 발행)로 홈을 만들고 커밋한 뒤 그 폴더 전체를
  옆에 떠 둔다. 사례마다 떠 둔 폴더를 같은 절대 경로에 되놓는다.
- 사례(`cases/logadr.json`): `prep` 은 한 번(두 판 앞) 도는 준비 동작(`@` 로 시작하는 배열)이고, `cmd`·`args` 는 두 판의 실행이다.
  R7-04 가 더한 사례: `pm log ctx-guidance`·`snapshot`, 압축 경계 `checkpoint`, `pm principles judge-recall`(C·K·S·J 번호). 경계 ID
  없는 압축 사례는 새 ID 가 무작위라 넣지 않고(비교 자료가 본다), 줄 200자·8,000자 상한에 닿는 사례도 표기 길이 차이로 자르는 자리가
  달라 넣지 않는다(cargo 시험이 본다).
  사례 폴더를 떠 두고 Python 판(`python3 -B <홈>/.project_manager/tools/<도구>.py …`)을 돈 뒤 떠 둔 폴더를 같은 절대 경로에 되놓고
  Rust 판(`pm --home <홈> …`)을 돈다. 준비 동작의 커밋은 고정 이름·시각이라 두 판의 커밋 번호가 같다. `{home}`·`{base}` 는
  홈과 사례 폴더의 절대 경로로, `{home_json}` 은 JSON 글 안에 넣는 홈 경로로 바꾼다. 시간대는 사례마다 서울(기본), UTC+14 또는 UTC-11 이다
  (UTC+14 와 UTC-11 을 짝으로 두어 어느 시각에 돌려도 하나는 서울과 날짜가 갈린다).
- 비교: 종료 코드, 표준 출력·오류(규칙 '명령 표기'·'현지 날짜'·인자 해석 오류 문구·엔진 오류 줄), 사례 폴더 아래 모든 파일의
  바이트(`.git` 안 제외, `.local/log.lock` 포함, 규칙 '명령 표기'·'현지 날짜').
- 비교 감도: 처음 같은 판정이 난 사례의 Rust 값을 사본에서 하나씩 망가뜨려(종료 코드, 표준 출력, 표준 오류, 파일 하나의 바이트,
  파일 하나 더함) 그 판정이 "설명 안 된 차이" 가 되는지 본다. 하나라도 같음·알려진 차이로 나오면 설명 안 된 차이 한 줄을 더한다.
- 출력 줄: `  log·adr·domain 대조: 사례 {n}개(같음 {s}, 규칙으로 설명 {k}), 비교 감도 {m}항목`. 사례가 0건이면 0건 묶음(rc 1)이다.
"""
import base64
import copy
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import rules

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "logadr.json"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{EXECUTABLE_SUFFIX}"
CASE = "log·adr·domain"
DEFAULT_TZ = "KST-9"
SKIP_DIR = ".git"
# 명령 이름 → (Python 도구와 앞 인자, Rust 앞 인자).
COMMANDS = {
    "log": (["pm_log.py"], ["log"]),
    "adr": (["pm_adr.py", "new"], ["adr", "new"]),
    "adr0": (["pm_adr.py"], ["adr"]),
    "cl": (["contradiction_lint.py"], ["adr", "contradiction-lint"]),
    "domain": (["domain.py"], ["domain"]),
    "repin": (["board.py", "verified-at-repin"], ["board", "verified-at-repin"]),
    # R7-04: Python 은 하위 명령 인자 `--root <홈>`, Rust 는 뿌리 `--home <홈>`(늘 붙는다, PM 확인 3).
    "principles": (["pm_principles.py", "judge-recall", "--root", "{home}"], ["principles", "judge-recall"]),
}
# 실행 환경의 현지 날짜를 재는 짧은 Python(TZ 는 그 실행의 환경 값).
LOCAL_DATE_PROBE = "import datetime; print(datetime.date.today().isoformat())"
# 비교 감도에서 Rust 값에 덧붙이는 표지.
CORRUPT_MARK = b"\n<corrupted>\n"
CORRUPT_FILE = "logadr-sensitivity-extra.txt"
# 대조 홈 A 의 티켓 T-0001 touches 꼴.
TICKET_TOUCHES = "touches:\n- x.py\n"


def run(argv: list[str], cwd: Path, environment: dict[str, str], stdin: bytes | None) -> subprocess.CompletedProcess:
    return subprocess.run(argv, cwd=cwd, env=environment, capture_output=True,
                          input=stdin if stdin is not None else b"")


def checked(argv: list[str], cwd: Path, environment: dict[str, str]) -> str:
    completed = run(argv, cwd, environment, None)
    if completed.returncode != 0:
        sys.stderr.write(f"[twoway] 준비 명령 실패 rc={completed.returncode}: {argv} (cwd={cwd})\n")
        sys.stderr.write(completed.stdout.decode("utf-8", "replace") + completed.stderr.decode("utf-8", "replace"))
        raise subprocess.CalledProcessError(completed.returncode, argv)
    return completed.stdout.decode("utf-8", "replace")


def fill(value: str, home: Path, base: Path) -> str:
    """`{home}`·`{base}` 는 경로 글, `{home_json}` 은 JSON 글 안에 넣을 홈 경로(Windows 의 `\\` 를 이스케이프한 꼴)."""
    filled = value.replace("{home_json}", json.dumps(str(home))[1:-1]).replace("{home}", str(home)).replace("{base}", str(base))
    if os.name == "nt" and value.startswith(("{home}", "{base}")):
        # 경로 인자는 그 OS 의 구분자로 준다(Python 은 `\\` 로 바꿔 찍고 Rust 는 받은 표기 그대로 찍는다).
        filled = filled.replace("/", "\\")
    return filled


def prepare(step: list, home: Path, base: Path, environment: dict[str, str]) -> None:
    """준비 동작 — 두 판 앞에 한 번. 커밋은 고정 이름·시각."""
    kind, *rest = step
    fixed = dict(environment, **board_cmd_cases.FIXED_IDENTITY)
    rest = [fill(item, home, base) if isinstance(item, str) else item for item in rest]
    if kind == "@write":
        path = home / rest[0]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(rest[1].encode("utf-8"))
    elif kind == "@bytes":
        path = home / rest[0]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(base64.b64decode(rest[1]))
    elif kind == "@rm":
        (home / rest[0]).unlink()
    elif kind == "@rmtree":
        board_cmd_cases.remove_tree(home / rest[0])
    elif kind == "@mkdir":
        (home / rest[0]).mkdir(parents=True, exist_ok=True)
    elif kind == "@commit":
        checked(["git", "add", "-A"], home, fixed)
        checked(["git", "commit", "-q", "--allow-empty", "-m", "준비"], home, fixed)
    elif kind == "@repo":
        # 홈 밖 사례 폴더 안의 git 저장소(파일 하나, 커밋 하나).
        repo = base / rest[0]
        repo.mkdir(parents=True)
        checked(["git", "init", "-q", "-b", "main"], repo, fixed)
        (repo / "u.txt").write_text("u\n", encoding="utf-8")
        checked(["git", "add", "-A"], repo, fixed)
        checked(["git", "commit", "-q", "-m", "u"], repo, fixed)
    elif kind == "@touches":
        # 티켓 T-0001 의 touches(`- x.py` 하나)를 바꾼다.
        (path,) = sorted((home / ".project_manager" / "wiki" / "tickets").glob("*/T-0001-*.md"))
        text = path.read_text(encoding="utf-8")
        if TICKET_TOUCHES not in text:
            raise ValueError(f"티켓 touches 꼴이 다르다: {path}")
        path.write_text(text.replace(TICKET_TOUCHES, "touches:\n" + "".join(f"- {touch}\n" for touch in rest)), encoding="utf-8", newline="\n")
    elif kind == "@conf":
        # local.conf 의 키 하나를 바꾼다(없으면 끝에 더한다).
        path = home / ".project_manager" / "local.conf"
        lines = [line for line in path.read_text(encoding="utf-8").splitlines() if not line.startswith(rest[0] + "=")]
        path.write_text("\n".join([*lines, f"{rest[0]}={rest[1]}"]) + "\n", encoding="utf-8", newline="\n")
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def tree(base: Path) -> dict[str, bytes]:
    """사례 폴더 아래 파일(`.git` 안 제외)의 `/` 상대 경로와 바이트. 링크는 대상 글."""
    found = {}
    for folder, folders, files in os.walk(base):
        folders[:] = sorted(name for name in folders if name != SKIP_DIR)
        for name in sorted(files):
            path = Path(folder) / name
            relative = path.relative_to(base).as_posix()
            found[relative] = ("link:" + os.readlink(path)).encode() if path.is_symlink() else path.read_bytes()
        for name in folders:
            if (Path(folder) / name).is_symlink():
                found[(Path(folder) / name).relative_to(base).as_posix()] = b"link-dir"
    return found


def side_argv(side: str, home: Path, command: str, args: list[str]) -> list[str]:
    python, rust = COMMANDS[command]
    if side == "py":
        return [sys.executable, "-B", str(home / ".project_manager" / "tools" / python[0]), *(fill(item, home, home) for item in python[1:]), *args]
    return [str(RUST_PM), "--home", str(home), *rust, *args]


def local_date(environment: dict[str, str]) -> str:
    return checked([sys.executable, "-B", "-c", LOCAL_DATE_PROBE], Path.cwd(), environment).strip()


def run_side(side: str, case: dict, home: Path, base: Path, environment: dict[str, str]):
    """(결과, 끝 트리, 실행 환경의 현지 날짜). 날짜는 Python 판은 실행 직전, Rust 판은 실행 직후에 잰다."""
    step_environment = dict(environment, TZ=case.get("tz", DEFAULT_TZ))
    args = [fill(arg, home, base) for arg in case["args"]]
    stdin = case["stdin"].encode("utf-8") if "stdin" in case else None
    cwd = home / case.get("cwd", ".")
    before = local_date(step_environment) if side == "py" else None
    completed = run(side_argv(side, home, case["cmd"], args), cwd, step_environment, stdin)
    after = local_date(step_environment) if side == "rs" else None
    return completed, tree(base), before or after


def judge(row: dict, python: subprocess.CompletedProcess, python_tree: dict, rust: subprocess.CompletedProcess,
          rust_tree: dict, run_dates: tuple[str, str]) -> None:
    import twoway
    stdout, stderr, applied = rules.logadr_python_outputs(python.stdout, python.stderr, run_dates)
    python_tree, tree_rules = rules.logadr_python_tree(python_tree, rust_tree, run_dates)
    twoway.judge(row, subprocess.CompletedProcess(python.args, python.returncode, stdout, stderr), rust)
    extra = [*applied, *(rule for rule in tree_rules if rule not in applied)]
    if extra and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="알려진 차이", rules=[*row.get("rules", []), *(rule for rule in extra if rule not in row.get("rules", []))])
    if python_tree != rust_tree and row["verdict"] != "설명 안 된 차이":
        changed = sorted(key for key in set(python_tree) | set(rust_tree) if python_tree.get(key) != rust_tree.get(key))
        row.update(verdict="설명 안 된 차이", detail=f"끝 파일 다름: {changed[:5]}")


def sensitivity(row: dict, python, python_tree: dict, rust, rust_tree: dict, run_dates) -> list[str]:
    """같음·알려진 차이로 판정된 사례의 Rust 값을 사본에서 하나씩 망가뜨려 판정이 바뀌는지 본다. 못 잡은 항목 이름 목록."""
    missed = []
    changed_file = next(iter(sorted(rust_tree)), None)
    trials = {
        "종료 코드": (subprocess.CompletedProcess(rust.args, rust.returncode + 7, rust.stdout, rust.stderr), rust_tree),
        "표준 출력": (subprocess.CompletedProcess(rust.args, rust.returncode, rust.stdout + CORRUPT_MARK, rust.stderr), rust_tree),
        "표준 오류": (subprocess.CompletedProcess(rust.args, rust.returncode, rust.stdout, rust.stderr + CORRUPT_MARK), rust_tree),
        "파일 바이트": (rust, {**copy.deepcopy(rust_tree), changed_file: rust_tree[changed_file] + CORRUPT_MARK}),
        "파일 더함": (rust, {**copy.deepcopy(rust_tree), CORRUPT_FILE: CORRUPT_MARK}),
    }
    for item, (broken, broken_tree) in trials.items():
        trial = dict(row)
        trial.pop("verdict", None)
        judge(trial, python, python_tree, broken, broken_tree, run_dates)
        if trial["verdict"] != "설명 안 된 차이":
            missed.append(item)
    return missed


def compare_case(case: dict, base: Path, pristine: Path, home: Path, environment: dict[str, str], comparison,
                 sensitivity_done: list[bool]) -> str:
    board_cmd_cases.remove_tree(base)
    shutil.copytree(pristine, base, symlinks=True)
    for step in case.get("prep", []):
        prepare(step, home, base, environment)
    case_copy = base.with_name(base.name + ".case")
    board_cmd_cases.remove_tree(case_copy)
    shutil.copytree(base, case_copy, symlinks=True)
    python, python_tree, python_date = run_side("py", case, home, base, environment)
    board_cmd_cases.remove_tree(base)
    case_copy.rename(base)
    rust, rust_tree, rust_date = run_side("rs", case, home, base, environment)
    name = case["name"]
    row = {"home": CASE, "case": f"{CASE}: {name}", "summary": " ".join([case["cmd"], *case["args"]]),
           "rc": [python.returncode, rust.returncode]}
    judge(row, python, python_tree, rust, rust_tree, (python_date, rust_date))
    note = b""
    if str(row.get("detail", "")).startswith("끝 파일 다름"):
        differing = sorted(key for key in set(python_tree) | set(rust_tree) if python_tree.get(key) != rust_tree.get(key))
        note = json.dumps({key: [python_tree.get(key, b"").decode("utf-8", "replace"), rust_tree.get(key, b"").decode("utf-8", "replace")]
                           for key in differing[:3]}, ensure_ascii=False).encode("utf-8")
    comparison.add(row, (python.stdout, python.stderr + note, rust.stdout, rust.stderr))
    if not sensitivity_done[0] and row["verdict"] == "같음":
        missed = sensitivity(row, python, python_tree, rust, rust_tree, (python_date, rust_date))
        sensitivity_done[0] = True
        if missed:
            comparison.add({"home": CASE, "case": f"{CASE}: 비교 감도", "summary": name, "verdict": "설명 안 된 차이",
                            "detail": f"망가뜨려도 잡지 못한 항목: {missed}"}, None)
    return row["verdict"]


def compare_logadr(work: Path, environment: dict[str, str], comparison) -> None:
    """사례 파일의 log·adr·domain·재핀 사례를 두 판으로 돈다."""
    import twoway
    cases = json.loads(CASES_FILE.read_text(encoding="utf-8"))["cases"]
    if not cases:
        comparison.require_cases(CASE, "사례 파일 묶음 cases", 0)
        return
    base = work / "logadr"
    base.mkdir()
    home, _ = twoway.make_home_a(base, environment)
    fixed = dict(environment, **board_cmd_cases.FIXED_IDENTITY)
    checked(["git", "add", "-A"], home, fixed)
    checked(["git", "commit", "-q", "--allow-empty", "-m", "대조 홈"], home, fixed)
    pristine = work / "logadr.pristine"
    shutil.copytree(base, pristine, symlinks=True)
    verdicts = []
    sensitivity_done = [False]
    for case in cases:
        verdicts.append(compare_case(case, base, pristine, home, environment, comparison, sensitivity_done))
    if not sensitivity_done[0]:
        comparison.add({"home": CASE, "case": f"{CASE}: 비교 감도", "summary": "같음 사례 없음", "verdict": "설명 안 된 차이",
                        "detail": "비교 감도를 볼 같음 사례가 없다"}, None)
    comparison.require_cases(CASE, "cases", len(verdicts))
    print(f"  log·adr·domain 대조: 사례 {len(cases)}개(같음 {verdicts.count('같음')}, 규칙으로 설명 {verdicts.count('알려진 차이')}), "
          f"비교 감도 5항목")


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
    compare_logadr(work, environment, comparison)
    (report / "results.json").write_text(json.dumps(comparison.rows, ensure_ascii=False, indent=1), encoding="utf-8")
    print(f"사례 {len(comparison.rows)}, 같음 {comparison.count('같음')}, 알려진 차이 {comparison.count('알려진 차이')}, "
          f"설명 안 된 차이 {comparison.count('설명 안 된 차이')}")
    return 1 if comparison.count("설명 안 된 차이") or comparison.empty_groups else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
