"""두 판 대조 "완료 기록 대조"(R4-12 설계 10.7절) — 17사례를 두 판이 같은 꼴로 따로 만든 홈에서 돌려 결과를 맞댄다.

사례마다 Python 쪽 홈과 Rust 쪽 홈을 같은 명령으로 만든다(`make_home`). Python 쪽 홈에는 엔진 tools 사본을 `.project_manager/tools`
에 둔다(board 완료 하위 프로세스 `board.py` 가 자기 위치를 홈으로 읽는다). 두 홈 모두 그 자리를 git 이 무시한다. 구동기
(`finrec_drive.py`, `crates/pm-cli/examples/finrec_drive.rs`)를 사례의 동작 차례대로 부르고, 부를 때마다 결과(종료 값 또는 실패 종류와
글, 표준 출력·오류)와 끝 상태(티켓 상태 폴더와 바이트, log 바이트, PM 홈·코드 트리의 `git status --porcelain -z`·index, board 저장소
HEAD 제목)를 모아 정규화(홈 경로 `{홈}`, 커밋 해시 `<SHA>`, `completed_at` 값 `<TIME>`)한 뒤 바이트로 맞댄다.

다른 동작(설계 12장 D1~D12)은 사례로 두지 않는다(cargo 시험이 Rust 동작을 단언한다). 그래서 모든 사례는 "같음" 이어야 한다.
"""
import sys

sys.dont_write_bytecode = True
import json
import os
import re
import shutil
import stat
import subprocess
from pathlib import Path

CASE_NAME = "완료 기록 대조"
TASK = "t1"
CLUSTER = "C-gen"
SLOT = "work/code_1"
INTEGRATION = "t1"
CLUSTER_BRANCH = "task/gen"
LOG_REL = ".project_manager/wiki/log/current.md"
STATUS_DIRS = ("open", "claimed", "blocked", "done", "discarded")
HOME_IGNORE = (".project_manager/.local/\n.project_manager/wiki/board.md\n.project_manager/local.conf\n"
               ".project_manager/board/\nwork/\n.project_manager/tools/\n")
LEASES = ('{"leases": [{"slot": "work/code_1", "repo": "code", "session": "t1", "state": "leased", "role": "work"}], '
          '"tasks": [{"name": "t1"}]}')
NO_LEASES = '{"leases": [], "tasks": [{"name": "t1"}]}'
SHA_RE = re.compile(r"\b[0-9a-f]{40}\b")
# 끝 상태는 JSON 글이라 줄바꿈이 `\n` 표기다. 줄 단위가 아니라 따옴표 값으로 찾는다(`null` 은 그대로 둔다).
COMPLETED_AT_RE = re.compile(r"completed_at: '[^']*'")


def remove_tree(path: Path) -> None:
    """읽기 전용 파일이 든 폴더도 지운다(Windows 는 읽기 전용 파일을 지우지 못한다)."""

    def make_writable_and_retry(function, target, _error):
        os.chmod(target, stat.S_IWRITE | stat.S_IREAD)
        function(target)

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=make_writable_and_retry)
    else:
        shutil.rmtree(path, onerror=make_writable_and_retry)


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def git(cwd: Path, args: list[str], environment: dict[str, str]) -> str:
    completed = subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, env=environment, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise SystemExit(f"준비 git {args} rc={completed.returncode}: {completed.stderr.decode('utf-8', 'replace')}")
    return completed.stdout.decode("utf-8", "replace")


def commit_all(cwd: Path, message: str, environment: dict[str, str]) -> None:
    git(cwd, ["add", "-A"], environment)
    git(cwd, ["commit", "-qm", message], environment)


class Home:
    """한 쪽의 홈. `separated` 면 board git(원격 bare)·PM 홈 저장소·대여 슬롯, 아니면 홈이 코드 트리인 임베디드 구성."""

    def __init__(self, folder: Path, separated: bool, environment: dict[str, str]):
        self.folder = folder
        self.root = folder / "proj"
        self.separated = separated
        self.environment = environment
        pm = self.root / ".project_manager"
        self.board_root = pm / ("board" if separated else "wiki")
        self.code = self.root / SLOT if separated else self.root

    @property
    def tickets(self) -> Path:
        return self.board_root / "tickets"

    def git(self, cwd: Path, *args: str) -> str:
        return git(cwd, list(args), self.environment)

    def ticket(self, ticket: str, status: str, touches: str, extra: str = "", dod_closed: bool = True) -> None:
        mark = "x" if dod_closed else " "
        text = (f"---\nid: {ticket}\ntitle: 완료 기록 {ticket}\nstatus: {status}\ncreated: '2026-12-01'\ncreated_by: t/{TASK}\n"
                f"claimed_by: t/{TASK}\nclaimed_at: '2026-12-01T00:00:00+00:00'\ncompleted_at: null\ntouches: {touches}\n"
                f"cluster: {CLUSTER}\ndesign: done\ntags: []\n{extra}---\n\n# {ticket} — 완료 기록 픽스처\n\n## 설계\n"
                "- **경계 실측**: 픽스처\n- **불변식**: 픽스처\n- **표면 상한**: 픽스처\n- **테스트 전략**: 픽스처\n\n"
                f"## 완료 조건 (Definition of Done)\n- [{mark}] 구현\n")
        for other in ("open", "claimed", "done"):
            stale = self.tickets / other / f"{ticket}-x.md"
            if other != status and stale.exists():
                stale.unlink()
        write(self.tickets / status / f"{ticket}-x.md", text)

    def cluster(self, members: list[str], status: str, base: str | None, branch: str) -> None:
        text = f"---\nid: {CLUSTER}\ntickets:\n" + "".join(f"- {member}\n" for member in members)
        text += f"status: {status}\nbranch: '{branch}'\n" + (f"base_branch: {base}\n" if base is not None else "") + "---\n"
        write(self.tickets / "clusters" / f"{CLUSTER}.md", text)

    def commit_board(self, message: str) -> None:
        if self.separated and self.git(self.board_root, "status", "--porcelain"):
            commit_all(self.board_root, message, self.environment)


def make_home(folder: Path, separated: bool, environment: dict[str, str], tools: Path | None) -> Home:
    """`crates/pm-cli/tests/finish_support` 의 `Fx::separated`·`Fx::embedded` 와 같은 꼴."""
    home = Home(folder, separated, environment)
    root = home.root
    pm = root / ".project_manager"
    for status in STATUS_DIRS:
        (pm / "wiki" / "tickets" / status).mkdir(parents=True, exist_ok=True)
    write(pm / "local.conf", "identity.user=t\n")
    write(root / ".gitignore", HOME_IGNORE)
    if tools is not None:
        shutil.copytree(tools, pm / "tools", ignore=shutil.ignore_patterns("__pycache__"))
    if separated:
        board = home.board_root
        for status in STATUS_DIRS:
            write(board / "tickets" / status / ".gitkeep", "")
        write(board / "areas.md", "# Area Registry\n")
        home.git(board.parent, "init", "-q", "-b", "main", "board")
        commit_all(board, "board init", environment)
        bare = folder / "remote.git"
        home.git(folder, "init", "-q", "--bare", "-b", "main", str(bare))
        home.git(board, "remote", "add", "origin", str(bare))
        home.git(board, "push", "-q", "-u", "origin", "main")
        write(pm / "wiki" / "log" / "current.md", "# 로그\n")
        home.git(folder, "init", "-q", "-b", "main", str(root))
        commit_all(root, "home seed", environment)
        slot = home.code
        slot.mkdir(parents=True)
        home.git(slot, "init", "-q", "-b", INTEGRATION)
        write(slot / "README.md", "fixture\n")
        write(slot / "x.py", "x = 1\n")
        commit_all(slot, "slot seed", environment)
        home.git(slot, "checkout", "-q", "-b", CLUSTER_BRANCH)
        write(slot / "x.py", "x = 2\n")
        commit_all(slot, "x change", environment)
        write(pm / ".local" / "worktree-leases.json", LEASES)
        home.cluster(["T-0002", "T-0004"], "closing", INTEGRATION, CLUSTER_BRANCH)
        home.ticket("T-0002", "claimed", "[x.py]")
        home.ticket("T-0004", "claimed", "[y.py]")
        home.commit_board("tickets")
    else:
        wiki = pm / "wiki"
        for relative, text in (("log/current.md", "# 로그\n"), ("decisions/0001-x.md", "# ADR\n"),
                               ("raw/spikes/README.md", "# spikes\n"), ("architecture.md", "# arch\n"),
                               ("status.md", "# status\n"), ("roadmap.md", "# roadmap\n")):
            write(wiki / relative, text)
        write(root / "src" / "a.py", "x = 1\n")
        write(pm / ".local" / "worktree-leases.json", NO_LEASES)
        home.cluster(["T-0001"], "closing", "main", CLUSTER_BRANCH)
        home.ticket("T-0001", "claimed", "[src/a.py]")
        home.git(folder, "init", "-q", "-b", "main", str(root))
        commit_all(root, "seed", environment)
    return home


# ── 사례(설계 10.7절 F01~F16, 수정 라운드 F17) ───────────────────────────────────────────
# (이름, 분리 구성인가, 꾸미기, 티켓, 동작 차례)


def f02(home: Home) -> None:
    write(home.code / "new_dir" / "n.py", "n = 1\n")
    home.ticket("T-0002", "claimed", "[x.py, new_dir/]")
    home.commit_board("touches")


def f04(home: Home) -> None:
    home.ticket("T-0002", "claimed", "[x.py]", dod_closed=False)
    home.commit_board("open dod")


def f05(home: Home) -> None:
    home.git(home.code, "reset", "-q", "--hard", INTEGRATION)


def f06(home: Home) -> None:
    write(home.code / "z.py", "z = 1\n")


def f07(home: Home) -> None:
    f06(home)
    home.git(home.code, "add", "z.py")


def f08(home: Home) -> None:
    f07(home)
    home.git(home.code, "commit", "-qm", "z")


def f09(home: Home) -> None:
    for number in range(23):
        write(home.code / f"extra_{number:02d}.py", "e\n")


def f10(home: Home) -> None:
    write(home.code / "y.py", "y = 1\n")
    commit_all(home.code, "y by T-0004", home.environment)


def f11(home: Home) -> None:
    home.cluster(["T-0002", "T-0004"], "closing", None, CLUSTER_BRANCH)
    home.commit_board("no base")


def f12(home: Home) -> None:
    home.cluster(["T-0002", "T-0004"], "closing", "nosuch", CLUSTER_BRANCH)
    home.commit_board("nosuch")


def f13(home: Home) -> None:
    home.ticket("T-0002", "claimed", "[x.py, work/code_9/y.py]")
    home.commit_board("mismatch")


def f14(home: Home) -> None:
    write(home.code / "x.py", "x = 4\n")
    home.ticket("T-0002", "claimed", "[x.py]", extra="tier: pm-direct\n")
    home.commit_board("tier")


def f15(home: Home) -> None:
    remove_tree(home.root / ".git")
    home.git(home.folder, "init", "-q", "-b", "main", str(home.root))


def f16(home: Home) -> None:
    write(home.root / "src" / "a.py", "x = 2\n")
    domain = home.root / ".project_manager" / "wiki" / "domain"
    write(domain / "core.md", "---\ntitle: 코어\ntype: concept\ncovers: [src/**]\nupdated: '2000-01-01'\n---\n\n본문\n")
    write(domain / "fresh.md", "---\ntitle: 새것\ntype: concept\ncovers: [src/a.py]\nupdated: '2099-01-01'\n---\n\n본문\n")
    write(domain / "other.md", "---\ntitle: 다른\ntype: concept\ncovers: [docs/**]\n---\n\n본문\n")


def f17(home: Home) -> None:
    write(home.root / ".project_manager" / "wiki" / "domain" / "broken.md", "머리말 없는 글\n")
    home.cluster(["T-0002", "T-0004"], "open", INTEGRATION, CLUSTER_BRANCH)
    home.commit_board("open")


def nothing(_home: Home) -> None:
    pass


# 사례마다 그 이름의 조건이 실제로 났다는 표시(두 판 출력에 있어야 한다, 정규화 뒤 JSON 글 기준).
CASES = (
    ("F01 dry-run 통과", True, nothing, "T-0002", ("plans", "run-dry"), "[dry-run] 완료 — 실제 편집·board·git 는 실행하지 않았다."),
    ("F02 실제 실행", True, f02, "T-0002", ("plans", "run"), "✓ board: T-0002 → done"),
    ("F03 다시 실행", True, nothing, "T-0002", ("run", "run"), "T-0002 스켈레톤 이미 있음 — append 건너뜀"),
    ("F04 DoD 미마감", True, f04, "T-0002", ("preflight", "run"), "완료 조건(DoD) 미마감 — T-0002 (1건)"),
    ("F05 선언 경로 변경 없음", True, f05, "T-0002", ("preflight", "run"), "의 변경이 이번 종결이 머지할 변경"),
    ("F06 추적 안 된 선언 밖 파일", True, f06, "T-0002", ("run",), "    ?? z.py"),
    ("F07 선언 밖 staged", True, f07, "T-0002", ("run",), "    A  z.py"),
    ("F08 선언 밖 커밋", True, f08, "T-0002", ("run",), "    CM z.py"),
    ("F09 23건 접기", True, f09, "T-0002", ("run",), "    … 외 3건"),
    ("F10 다른 멤버 선언 제외", True, f10, "T-0002", ("preflight", "run"), "[완료] T-0002 기록 완료."),
    ("F11 통합 브랜치 선언 없음", True, f11, "T-0002", ("run",), "통합 브랜치(base_branch)를 선언하지 않았다"),
    ("F12 없는 통합 브랜치", True, f12, "T-0002", ("run",), "통합 브랜치 nosuch 가 이 코드 트리에 없다"),
    ("F13 해소 못 하는 슬롯 좌표 touch", True, f13, "T-0002", ("plans", "run"), "touches slot 불일치"),
    ("F14 pm-direct 경고", True, f14, "T-0002", ("run",), "PM-direct 조건 (b) 재확인"),
    ("F15 기준선 없음", False, f15, "T-0001", ("preflight", "run"), "기준선 없음(커밋 0)"),
    ("F16 domain 영향 페이지와 임베디드 구성", False, f16, "T-0001", ("plans", "run-dry", "run"), "[⚠ 코어, 새것]"),
    # 머리말 없는 domain 파일이 있는 홈의 board 완료 거절(domain 안내 줄은 `[domain]` 단계에 닿은 실행만 낸다. 표준 오류까지 맞댄다).
    ("F17 domain 안내가 있는 홈의 board 완료 거절", True, f17, "T-0002", ("run",), "cannot complete T-0002"),
)


def end_state(home: Home) -> dict:
    """티켓 상태 폴더와 바이트, log 바이트, 저장소마다 상태·index, board HEAD 제목."""
    tickets = []
    for status in (*STATUS_DIRS, "clusters"):
        folder = home.tickets / status
        for path in sorted(folder.glob("*.md")) if folder.is_dir() else ():
            tickets.append([f"{status}/{path.name}", path.read_bytes().decode("utf-8", "replace")])
    repos = {"home": home.root}
    if home.separated:
        repos["code"] = home.code
        repos["board"] = home.board_root
    state = {"tickets": tickets, "log": (home.root / LOG_REL).read_bytes().decode("utf-8", "replace")}
    for name, repo in repos.items():
        state[f"{name} status"] = home.git(repo, "status", "--porcelain", "-z", "--untracked-files=all")
        state[f"{name} index"] = home.git(repo, "diff", "--cached", "--name-status", "--no-renames", "-z")
    if home.separated:
        state["board head"] = home.git(home.board_root, "log", "-1", "--format=%s")
    return state


def normalize(text: str, home: Home) -> str:
    for shown in (str(home.root), home.root.as_posix()):
        text = text.replace(json.dumps(shown, ensure_ascii=False)[1:-1], "{홈}").replace(shown, "{홈}")
    text = SHA_RE.sub("<SHA>", text)
    return COMPLETED_AT_RE.sub("completed_at: '<TIME>'", text)


def run_driver(argv: list[str], cwd: Path, environment: dict[str, str]) -> None:
    completed = subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise SystemExit(f"구동기 실패 rc={completed.returncode}: {argv}\n{completed.stderr.decode('utf-8', 'replace')}")


def run_side(folder: Path, side: str, case: tuple, tools: Path, rust_driver: Path, environment: dict[str, str]) -> list[str]:
    """한 쪽에서 사례를 돌려 동작마다 결과 줄과 끝 상태 줄(정규화)을 돌려준다."""
    _name, separated, prepare, ticket, actions, _marker = case
    home = make_home(folder, separated, environment, tools if side == "py" else None)
    prepare(home)
    lines = []
    for index, action in enumerate(actions):
        out = folder / f"out-{index}.json"
        common = ["--home", str(home.root), "--tree", str(home.code), "--cluster", CLUSTER, "--task", TASK,
                  "--ticket", ticket, "--action", action, "--out", str(out)]
        if side == "py":
            argv = [sys.executable, "-B", str(Path(__file__).resolve().parent / "finrec_drive.py"),
                    str(home.root / ".project_manager" / "tools"), *common]
        else:
            argv = [str(rust_driver), *common]
        run_driver(argv, home.root, environment)
        lines.append(normalize(out.read_bytes().decode("utf-8").rstrip("\n"), home))
    lines.append(normalize(json.dumps(end_state(home), ensure_ascii=False, sort_keys=True), home))
    return lines


def differing_lines(python_lines: list[str], rust_lines: list[str]) -> list[int]:
    """두 판 줄 목록에서 바이트가 다른 줄 번호(한쪽에만 있는 줄 포함)."""
    width = max(len(python_lines), len(rust_lines))
    return [position for position in range(width) if python_lines[position:position + 1] != rust_lines[position:position + 1]]


def compare_finrec(work: Path, tools: Path, rust_driver: Path, environment: dict[str, str], row_for) -> int:
    """사례마다 두 판의 결과 줄과 끝 상태를 맞대고 `row_for(이름, 다른 것 목록, 출력 넷)` 을 부른다. 사례 이름의 조건 표시이
    Python 쪽 출력에 없으면 그것도 다른 것으로 센다(조건이 나지 않은 사례는 같음이어도 증거가 아니다). 사례 수를 돌려준다."""
    if not rust_driver.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {rust_driver}")
    base = work / "finrec"
    for index, case in enumerate(CASES):
        sides = {}
        for side in ("py", "rs"):
            folder = base / f"{index:02d}-{side}"
            folder.mkdir(parents=True)
            sides[side] = run_side(folder, side, case, tools, rust_driver, environment)
        python_text, rust_text = "\n".join(sides["py"]), "\n".join(sides["rs"])
        differing = [f"줄 {position}" for position in differing_lines(sides["py"], sides["rs"])]
        if json.dumps(case[5], ensure_ascii=False)[1:-1] not in python_text:
            differing.append(f"조건 표시 없음 {case[5]!r}")
        row_for(case[0], differing, (python_text.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    return len(CASES)
