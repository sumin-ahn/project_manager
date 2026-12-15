"""두 판 대조의 git 훅 묶음(R7-06 설계 12.2절) — 보호 pre-push·pre-commit 과 PM 홈 pre-push 를 실제 `git push`·`git commit` 으로 돌린다.

두 판의 홈은 같은 절차(Python `pm_import.py --new`, `repo add code`, 슬롯 `work/code_1`, task 브랜치 `t1`)로 따로 만든다. Python 쪽은 그
홈이 쓴 훅을 그대로 쓰고, Rust 쪽은 `.local/repo-hooks/code/` 와 `.git/hooks/pre-push` 를 지운 뒤 빌드한 `pm` 을
`<홈>/.project_manager/bin/pm` 으로 복사하고 `pm --home <홈> config repo add code`·`pm --home <홈> board init` 으로 짧은 훅을 쓴다. 커밋
시각과 작성자를 고정해 두 판의 SHA 가 같다. 원격은 작업 폴더 안 bare 저장소뿐이다.

사례는 설계 측정 1 의 P01~P18b, P20, R01~R03·R05~R08, C01~C06b, H01, H05~H07 이다(R04 `live-test record` 는 준비로만 돈다)(sidecar·`engine-root`·해석기 갈래와 낡은 훅 거절은 Python
판만의 갈래라 넣지 않는다). 사례마다 종료 코드, 표준 출력, 표준 오류(홈·작업 폴더 경로와 시각은 자리 표시), `.local` 아래 바뀐
파일(보호 훅 폴더는 우회 기록만), 코드 원격의 ref 와 홈 원격의 ref 이름을 맞댄다. 훅 파일 바이트는 맞대지 않는다(보호 훅 모형 ③).
출력이 다르면 기존 규칙(`rules.explain`, 홈 lint·init 의 '옮기지 않는 키')을 그 조건에서만 건다. 사례가 0개면 rc 1.
"""
import json
import engine_pin
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import rules

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{EXECUTABLE_SUFFIX}"
GROUP = "git 훅"
REPO = "code"
TASK = "t1"
SLOT = "work/code_1"
ALLOW = {"PM_ALLOW_PROTECTED_PUSH": "1"}
SKIP = {**ALLOW, "PM_SKIP_SELF_TEST": "1"}
LIVE_SKIP = {**ALLOW, "PM_SKIP_LIVE_TEST": "1"}
ALLOW_COMMIT = {"PM_ALLOW_PROTECTED_COMMIT": "1"}
BYPASS_LOG = "repo-hooks/code/self-test-bypass.log"
HOME_SIGNATURE = b"pm pre-push gate"
# 바뀐 파일·출력에서 시각을 가린다(ISO 꼴과 우회 기록 첫 칸).
TIME_RE = re.compile(r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d(?::\d\d(?:\.\d+)?)?(?:Z|[+-]\d\d:?\d\d)?")
TIME_MASK = "<시각>"
RELEASE_MARKERS = (("clear 줄바꿈 없음", b"clear"), ("blocked", b"blocked\n"), ("clear 두 줄", b"clear\nx\n"),
                   ("모르는 값", b"maybe\n"), ("CRLF", b"clear\r\n"), ("clear 뒤 빈 줄", b"clear\n\n"), ("clear", b"clear\n"))


# 늘 통과하는 라이브 시험 명령. Windows 의 cmd 에는 `true` 가 없다.
LIVE_PASS_COMMAND = f'"{sys.executable}" -c pass' if os.name == "nt" else "true"


class Side:
    """한 판의 홈과 사례 결과."""

    def __init__(self, kind: str, root: Path, environment: dict[str, str]):
        self.kind = kind
        self.root = root
        self.environment = environment
        self.home = root / "H"
        self.slot = self.home / SLOT
        self.local = self.home / ".project_manager" / ".local"
        self.conf = self.home / ".project_manager" / "local.conf"
        self.code_remote = root / "H-code.git"
        self.home_remote = root / "H-home.git"
        self.rows: list[dict] = []
        self.counter = 0

    # ── 실행 ──
    def run(self, argv: list[str], cwd: Path, extra: dict[str, str] | None = None, check: bool = True) -> subprocess.CompletedProcess:
        completed = subprocess.run([str(item) for item in argv], cwd=cwd, env={**self.environment, **(extra or {})},
                                   capture_output=True, stdin=subprocess.DEVNULL)
        if check and completed.returncode != 0:
            raise RuntimeError(f"[twoway] git 훅 준비 실패 ({self.kind}) rc={completed.returncode}: {argv}\n"
                               + completed.stdout.decode("utf-8", "replace") + completed.stderr.decode("utf-8", "replace"))
        return completed

    def git(self, cwd: Path, *args: str, extra: dict[str, str] | None = None) -> str:
        return self.run(["git", "-C", str(cwd), *args], cwd, extra).stdout.decode("utf-8", "replace")

    def pm(self) -> list[str]:
        return [str(self.home / ".project_manager" / "bin" / f"pm{EXECUTABLE_SUFFIX}"), "--home", str(self.home)]

    def tool(self, name: str) -> list[str]:
        return [sys.executable, "-B", str(self.home / ".project_manager" / "tools" / name)]

    def config(self, *args: str) -> list[str]:
        return [*self.tool("pm_config.py"), *args] if self.kind == "py" else [*self.pm(), "config", *args]

    def board(self, *args: str) -> list[str]:
        return [*self.tool("board.py"), *args] if self.kind == "py" else [*self.pm(), "board", *args]

    # ── 관찰 ──
    def mask(self, text: str) -> str:
        for root, mark in ((self.home, "<HOME>"), (self.root, "<W>")):
            for form in {str(root), str(root.resolve()), root.as_posix(), root.resolve().as_posix()}:
                # 파일 내용이 JSON 이면 경로의 `\\` 가 한 번 escape 되어 있다(Windows).
                text = text.replace(json.dumps(form, ensure_ascii=False)[1:-1], mark).replace(form, mark)
        return TIME_RE.sub(TIME_MASK, text)

    def watched(self) -> dict[str, str]:
        """`.local` 아래 파일 (상대 경로 → 가린 내용). 보호 훅 폴더는 우회 기록만 본다(나머지는 판마다 다른 훅 파일이다)."""
        found = {}
        for path in sorted(self.local.rglob("*")):
            relative = path.relative_to(self.local).as_posix()
            if not path.is_file() or (relative.startswith("repo-hooks/") and relative != BYPASS_LOG):
                continue
            found[relative] = self.mask(path.read_bytes().decode("utf-8", "replace"))
        return found

    def refs(self, bare: Path, form: str) -> str:
        if not bare.is_dir():
            return ""
        return self.git(bare, "for-each-ref", f"--format={form}")

    def case(self, name: str, cwd: Path, argv: list[str], extra: dict[str, str] | None = None) -> None:
        before = self.watched()
        completed = self.run(argv, cwd, extra, check=False)
        after = self.watched()
        changed = {key: value for key, value in after.items() if before.get(key) != value}
        removed = sorted(set(before) - set(after))
        self.rows.append({
            "name": name, "rc": completed.returncode,
            "stdout": self.mask(completed.stdout.decode("utf-8", "replace")),
            "stderr": self.mask(completed.stderr.decode("utf-8", "replace")),
            "changed": changed, "removed": removed,
            # 홈 원격은 ref 이름만 본다(홈 커밋은 홈 경로가 든 `areas.md`·생성 시각이 든 파일을 담아 두 판의 SHA 가 다르다).
            "refs": self.refs(self.code_remote, "%(refname) %(objectname)") + self.refs(self.home_remote, "%(refname)"),
        })

    # ── 준비 ──
    def commit(self, cwd: Path, name: str) -> None:
        (cwd / name).write_text(name + "\n", encoding="utf-8", newline="\n")
        self.git(cwd, "add", name)
        self.git(cwd, "commit", "-q", "-m", name)

    def fresh(self) -> None:
        """새 커밋 하나(push 할 것이 없으면 git 이 pre-push 를 부르지 않는다)."""
        self.counter += 1
        self.commit(self.slot, f"n{self.counter:02d}.txt")

    def push(self, name: str, refs: list[str], extra: dict[str, str] | None = None, new: bool = True) -> None:
        if new:
            self.fresh()
        self.case(name, self.slot, ["git", "push", "origin", *refs], extra)

    def commit_case(self, name: str, message: str, extra: dict[str, str] | None = None, *flags: str) -> None:
        self.case(name, self.slot, ["git", "commit", "-q", *flags, "--allow-empty", "-m", message], extra)

    def set_conf(self, line: str) -> None:
        text = self.conf.read_text(encoding="utf-8")
        self.conf.write_text(text + ("" if text.endswith("\n") or not text else "\n") + line + "\n", encoding="utf-8", newline="\n")


def make_home(side: Side) -> None:
    """측정 1 의 홈 준비. Rust 쪽은 Python 이 쓴 훅을 지우고 짧은 훅을 쓴다."""
    import twoway
    side.root.mkdir(parents=True)
    side.run([sys.executable, "-B", str(REPO_ROOT / ".project_manager" / "tools" / "pm_import.py"), "--new", str(side.home),
              "--harness", "codex", "--from", str(REPO_ROOT)], side.root)
    engine_pin.write_engine_pin(side.home)
    engine_pin.drop_drift_baseline(side.home)
    bare = twoway.make_code_repository(side.root, "H", side.environment)
    twoway.register_code_slot(side.home, bare, side.environment)
    if side.kind == "rs":
        shutil.rmtree(side.local / "repo-hooks" / REPO)
        (side.home / ".git" / "hooks" / "pre-push").unlink()
        bin_dir = side.home / ".project_manager" / "bin"
        bin_dir.mkdir()
        shutil.copy2(RUST_PM, bin_dir / RUST_PM.name)
        # 홈 커밋 트리를 두 판에서 같게 둔다(실행 파일은 홈 git 이 보지 않는다).
        with (side.home / ".git" / "info" / "exclude").open("a", encoding="utf-8", newline="\n") as exclude:
            exclude.write("/.project_manager/bin/\n")
        side.run([*side.pm(), "config", "repo", "add", REPO], side.home)
        side.run([*side.pm(), "board", "init"], side.home)


def run_scenario(side: Side) -> None:
    """측정 1 의 사례 차례(빼는 사례는 건너뛴다). Python 판만의 준비는 `side.kind` 로 가른다."""
    hooks = side.local / "repo-hooks" / REPO
    side.push("P01 비보호 브랜치 push", [TASK])
    side.git(side.slot, "tag", "v1")
    side.push("P02 태그만 push", ["v1"], new=False)
    side.push("P03 보호 브랜치 push(변수 없음)", [f"{TASK}:main"])
    side.push("P04 보호 develop(새 브랜치) push", [f"{TASK}:develop"])
    side.push("P05 비보호와 보호 함께", [TASK, f"{TASK}:main"])
    side.push("P06 보호 브랜치 지우기", [":main"], new=False)
    side.push("P07 허용, self-test, 검증 값 없음", [f"{TASK}:main"], ALLOW)
    (side.slot / "dirty.txt").write_text("x\n", encoding="utf-8")
    side.push("P08 허용, self-test, 더러운 트리(untracked)", [f"{TASK}:main"], ALLOW, new=False)
    (side.slot / "dirty.txt").unlink()
    side.git(side.slot, "branch", "-f", "side", "HEAD")
    side.push("P09 허용, self-test, push SHA != HEAD", ["side:main"], ALLOW)
    side.run(side.config("verify", REPO, "command: true"), side.home)
    side.push("P10 허용, self-test, 검증 green(run)", [f"{TASK}:main"], ALLOW)
    side.push("P11 허용, self-test, 같은 SHA 새 보호 ref(check green)", [f"{TASK}:develop"], ALLOW, new=False)
    side.push("P12 허용, 같은 SHA 보호 두 ref", [f"{TASK}:main", f"{TASK}:master"], ALLOW)
    side.push("P12b 허용, 보호 ref 와 비보호 ref", [f"{TASK}:main", TASK], ALLOW)
    side.run(side.config("verify", REPO, "command: false"), side.home)
    side.push("P13 허용, self-test, 검증 red", [f"{TASK}:main"], ALLOW)
    side.push("P14 self-test 우회, 사유 없음", [f"{TASK}:main"], SKIP, new=False)
    side.push("P15 self-test 우회, 공백 사유", [f"{TASK}:main"], {**SKIP, "PM_SELF_TEST_BYPASS_REASON": " \t"}, new=False)
    (side.slot / "dirty.txt").write_text("x\n", encoding="utf-8")
    side.push("P16 self-test 우회, 사유 있음(줄바꿈·탭), 더러운 트리", [f"{TASK}:main"],
              {**SKIP, "PM_SELF_TEST_BYPASS_REASON": "긴급\n수정\t건"}, new=False)
    (side.slot / "dirty.txt").unlink()
    side.push("P17 PM_SKIP_LIVE_TEST 는 self-test 에 듣지 않음", [f"{TASK}:main"], {**ALLOW, "PM_SKIP_LIVE_TEST": "1"})
    side.push("P18 허용 값이 1 이 아님", [f"{TASK}:main"], {"PM_ALLOW_PROTECTED_PUSH": "true"}, new=False)
    side.push("P18b 우회 값이 1 이 아님", [f"{TASK}:main"],
              {**ALLOW, "PM_SKIP_SELF_TEST": "yes", "PM_SELF_TEST_BYPASS_REASON": "r"}, new=False)
    # P20 — Python 판은 보호 목록 sidecar 를 지운 채(측정 1 차례), Rust 판은 sidecar 가 없다. 태그만 push 하면 보호 목록을 읽지 않는다.
    protected = hooks / "protected"
    saved = protected.read_bytes() if side.kind == "py" else None
    if saved is not None:
        protected.unlink()
    side.git(side.slot, "tag", "v2")
    side.push("P20 태그만 push(보호 목록 읽지 않음)", ["v2"], new=False)
    if saved is not None:
        protected.write_bytes(saved)
    side.run(side.config("verify", REPO, "command: true"), side.home)

    # release 모드 — upstream.path 가 이 슬롯이다. Python 판은 검사 방식 sidecar 를 다시 쓰고, Rust 판은 push 때 local.conf 를 읽는다.
    side.set_conf(f"upstream.path={SLOT}")
    side.run(side.config("repo", "add", REPO), side.home, check=False)
    side.push("R01 release, 허용, 라이브 기록 없음", [f"{TASK}:main"], ALLOW)
    marker = side.local / "release-must-fix"
    if marker.exists():
        marker.unlink()
    side.push("R02 release, 라이브 우회, must-fix 기록 없음", [f"{TASK}:main"], LIVE_SKIP, new=False)
    for label, data in RELEASE_MARKERS:
        marker.write_bytes(data)
        side.push(f"R03 release, 라이브 우회, must-fix 기록 {label}", [f"{TASK}:main"], LIVE_SKIP)
    marker.unlink()
    side.set_conf(f"qa.live.cmd={LIVE_PASS_COMMAND}")
    side.fresh()
    # R04 는 훅이 아닌 `live-test record` 준비다(그 대조는 R4-04 묶음 몫). Python 판은 엔진 사본 drift 경고를 더 내므로 맞대지 않는다.
    side.run(side.board("live-test", "record", "--cwd", str(side.slot)), side.home)
    side.push("R05 release, 허용, 라이브 green", [f"{TASK}:main"], ALLOW, new=False)
    side.push("R06 release, 허용, 기록과 다른 SHA", [f"{TASK}:main"], ALLOW)
    side.push("R07 release, 변수 없음", [f"{TASK}:main"], new=False)
    side.push("R08 release, 비보호", [TASK], new=False)

    # 보호 pre-commit
    side.commit_case("C01 비보호 브랜치 commit", "c01")
    side.git(side.slot, "switch", "-q", "main")
    side.commit_case("C02 보호 브랜치 commit", "c02")
    side.commit_case("C03 보호 브랜치 commit 허용", "c03", ALLOW_COMMIT)
    side.commit_case("C03b 허용 값이 1 이 아님", "c03b", {"PM_ALLOW_PROTECTED_COMMIT": "true"})
    side.commit_case("C04 보호 브랜치 --no-verify", "c04", None, "--no-verify")
    side.git(side.slot, "switch", "-q", TASK)
    side.fresh()
    side.git(side.slot, "switch", "-q", "main")
    side.case("C05 보호 브랜치 merge 커밋", side.slot, ["git", "merge", "-q", "--no-ff", "-m", "m", TASK])
    side.git(side.slot, "switch", "-q", "--detach", TASK)
    side.commit_case("C06 브랜치 없는 HEAD commit", "c06")
    side.commit_case("C06b 브랜치 없는 HEAD commit 허용", "c06b", ALLOW_COMMIT)
    side.git(side.slot, "switch", "-q", TASK)

    # PM 홈 pre-push
    side.git(side.root, "init", "-q", "--bare", str(side.home_remote))
    side.git(side.home, "remote", "add", "origin", str(side.home_remote))
    side.git(side.home, "add", "-A")
    side.run(["git", "-C", str(side.home), "commit", "-q", "-m", "홈 상태"], side.home, check=False)
    side.case("H01 PM 홈 push", side.home, ["git", "push", "origin", "main"])
    hook = side.home / ".git" / "hooks" / "pre-push"
    original = hook.read_bytes()
    hook.write_bytes(original.replace(HOME_SIGNATURE, b"someone else"))
    side.case("H05 lint --blocking, 서명 없는 남의 훅", side.home, side.board("lint", "--blocking"))
    hook.write_bytes(original)
    side.case("H06 board init 다시(훅 같음)", side.home, side.board("init"))
    hook.write_bytes(original + "# 손댐\n".encode())
    side.case("H07 board init 다시(훅 바뀜)", side.home, side.board("init"))
    touched = original + "# 손댐\n".encode()
    rewritten = hook.read_bytes()
    side.rows[-1]["home_hook"] = "다시 씀(서명 있음)" if rewritten != touched and HOME_SIGNATURE in rewritten else "그대로"


def differences(python: dict, rust: dict) -> list[str]:
    return [key for key in ("rc", "stdout", "stderr", "changed", "removed", "refs", "home_hook") if python.get(key) != rust.get(key)]


def compare_githooks(work: Path, environment: dict[str, str], comparison) -> None:
    """두 판의 홈을 만들고 같은 사례 차례를 돈 뒤 사례마다 맞댄다."""
    if not RUST_PM.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_PM}")
    folder = work / "githooks"
    base = {name: value for name, value in environment.items() if not name.startswith("PM_") or name == "PM_NONINTERACTIVE"}
    base.update(board_cmd_cases.FIXED_IDENTITY)
    user_home = folder / "userhome"
    user_home.mkdir(parents=True)
    base.update(HOME=str(user_home), USERPROFILE=str(user_home))
    sides = [Side(kind, folder / kind, base) for kind in ("py", "rs")]
    for side in sides:
        make_home(side)
        run_scenario(side)
    python_rows, rust_rows = sides[0].rows, sides[1].rows
    count = 0
    for python, rust in zip(python_rows, rust_rows):
        folded = rules.fold_windows_bypass_log_separator(python["stderr"], rust["stderr"], os.name == "nt")
        separator = [] if folded is None else [rules.RULE_WINDOWS_BYPASS_LOG_SEPARATOR]
        shown_stderr = python["stderr"]
        if folded is not None:
            python = {**python, "stderr": folded}
        differing = differences(python, rust)
        row = {"home": GROUP, "case": f"{GROUP}: {python['name']}", "summary": f"rc {python['rc']}"}
        if python["name"] != rust["name"]:
            differing = ["사례 차례"]
        explained = None
        if differing and set(differing) <= {"stdout", "stderr"}:
            explained = rules.explain(python["stdout"].encode("utf-8"), python["stderr"].encode("utf-8"),
                                      rust["stdout"].encode("utf-8"), rust["stderr"].encode("utf-8"), python["rc"])
        if explained:
            row.update(verdict="알려진 차이", rules=[*separator, *explained])
        elif differing:
            row.update(verdict="설명 안 된 차이", detail=f"다른 것 {differing}")
        elif separator:
            row.update(verdict="알려진 차이", rules=separator)
        else:
            row["verdict"] = "같음"
        note = json.dumps({key: [python.get(key), rust.get(key)] for key in differing if key not in ("stdout", "stderr")},
                          ensure_ascii=False).encode("utf-8") if differing else b""
        comparison.add(row, (python["stdout"].encode("utf-8"), shown_stderr.encode("utf-8") + note,
                             rust["stdout"].encode("utf-8"), rust["stderr"].encode("utf-8")))
        count += 1
    if len(python_rows) != len(rust_rows):
        comparison.add({"home": GROUP, "case": f"{GROUP}: 사례 수", "summary": "사례 수", "verdict": "설명 안 된 차이",
                        "detail": f"{len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(GROUP, GROUP, count)
    print(f"  {GROUP}: 사례 {count}개")
