"""두 판 대조의 "board git 동기" 사례 — 사례마다 같은 절차로 홈 두 벌(Python 쪽, Rust 쪽)을 만들고 드라이버로 돌려 비교한다.

홈은 사례 폴더 안의 최소 홈이다: `.project_manager/board` 를 같은 폴더의 bare 원격에서 clone 하고, 처음 커밋에 열린 티켓 둘·
areas.md·notes.md·루트 파일(사례에 따라 없음)을 둔다. 사례 준비·드라이버·훅이 모두 같은 고정 커밋 시각과 이름으로 돌아 두 벌의
커밋 이름이 같다. 드라이버(`board_sync_drive.py`, Rust 예제 `board_sync_drive`)의 출력은 홈 경로를 `{홈}` 으로 바꾼 뒤
`twoway.judge`(규칙 1~4)로 비교하고, 끝 상태(board HEAD, `status --porcelain -z -uall`, rebase 진행, bare 의
`refs/heads/main`, 상태 폴더별 티켓 이름, 루트 파일 바이트)를 비교한다. 둘 다 같아야 같음이다. 원격은 언제나 사례 폴더 안의
bare 저장소이고 네트워크에 닿지 않는다.
"""
import os
import subprocess
import sys
from pathlib import Path

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
ENGINE_TOOLS = REPO_ROOT / ".project_manager" / "tools"
PYTHON_DRIVER = TWOWAY_DIR / "board_sync_drive.py"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_DRIVER = REPO_ROOT / "target" / "release" / "examples" / f"board_sync_drive{EXECUTABLE_SUFFIX}"
HOME_MARK = "{홈}"
SIDES = ("py", "rs")
STATUS_DIRS = ("open", "claimed", "blocked", "done", "discarded")
ROOT_FILES = (".gitattributes", ".gitignore")
CLAIMED_BY = "me/t1"
CLAIMED_AT = "2026-12-10T00:00:00+00:00"
FIXED_IDENTITY = {
    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
    "GIT_AUTHOR_DATE": "2026-12-10T00:00:00+0000", "GIT_COMMITTER_DATE": "2026-12-10T00:00:00+0000",
}
TICKET_TEXT = ("---\nid: {tid}\ntitle: {title}\nstatus: open\nclaimed_by: null\nclaimed_at: null\n---\n\n"
               "# {tid} — {title}\n\n## 목표\nx\n")
GROUP_REMOTE = "원격이 있는 홈"
GROUP_NO_REMOTE = "원격 없는 홈"
GROUP_INLINE = "인라인 홈"
GROUP_FRESHNESS = "받기 줄"
GROUP_TIMEOUT = "시간 초과·실패 안내"
# 사례 홈 만들기 인자 가운데 홈이 아니라 드라이버 환경으로 가는 것(`board_sync_drive` 의 시간 초과 꾸미기).
TIMEOUT_AT_OPTION = "timeout_at"
TIMEOUT_AT_VARIABLE = "PM_DRIVE_TIMEOUT_AT"


def git(env: dict, cwd: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    completed = subprocess.run(["git", "-C", str(cwd), *args], env=env, capture_output=True, stdin=subprocess.DEVNULL)
    if check and completed.returncode != 0:
        raise RuntimeError(f"git {args} (cwd={cwd}): {completed.stderr.decode('utf-8', 'replace')}")
    return completed


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def hook(hooks: Path, name: str, body: str) -> None:
    path = hooks / name
    write(path, "#!/bin/sh\n" + body + "\n")
    path.chmod(0o755)


class Side:
    """사례 한 쪽의 홈."""

    def __init__(self, folder: Path, env: dict, *, root_files: bool = True, inline: bool = False):
        self.folder = folder
        folder.mkdir(parents=True)
        self.env = env
        self.home = folder / "home"
        self.inline = inline
        self.bare = folder / "remote.git"
        if inline:
            self.board = self.home / ".project_manager" / "wiki"
            for name, title in (("T-0001-a.md", "잡을 티켓"), ("T-0002-b.md", "둘째")):
                write(self.board / "tickets" / "open" / name, TICKET_TEXT.format(tid=name[:6], title=title))
            return
        self.board = self.home / ".project_manager" / "board"
        git(env, folder, "init", "-q", "--bare", "-b", "main", str(self.bare))
        seed = folder / "seed"
        git(env, folder, "clone", "-q", str(self.bare), str(seed))
        for name, title in (("T-0001-a.md", "잡을 티켓"), ("T-0002-b.md", "둘째")):
            write(seed / "tickets" / "open" / name, TICKET_TEXT.format(tid=name[:6], title=title))
        write(seed / "areas.md", "| prefix | 영역 |\n")
        write(seed / "notes.md", "original\n")
        if root_files:
            sys.path.insert(0, str(ENGINE_TOOLS))
            from pm_engine.domain import board_git_rules
            write(seed / ".gitattributes", board_git_rules._BOARD_GITATTRIBUTES_BLOCK)
            write(seed / ".gitignore", board_git_rules._BOARD_GITIGNORE_BLOCK)
        git(env, seed, "add", "-A")
        git(env, seed, "commit", "-q", "-m", "init")
        git(env, seed, "push", "-q", "origin", "main")
        (self.home / ".project_manager").mkdir(parents=True)
        git(env, folder, "clone", "-q", str(self.bare), str(self.board))

    def run(self, *args: str) -> subprocess.CompletedProcess:
        return git(self.env, self.board, *args)

    def other(self, name: str = "other") -> Path:
        other = self.folder / name
        if other.exists():
            git(self.env, other, "pull", "-q", "--rebase")
        else:
            git(self.env, self.folder, "clone", "-q", str(self.bare), str(other))
        return other

    def other_commit(self, edit, message: str, name: str = "other") -> None:
        other = self.other(name)
        edit(other)
        git(self.env, other, "add", "-A")
        git(self.env, other, "commit", "-q", "-m", message)
        git(self.env, other, "push", "-q", "origin", "HEAD")

    def board_hooks(self) -> Path:
        return self.board / ".git" / "hooks"

    def state(self) -> list:
        tickets = [[status, sorted(p.name for p in (self.board / "tickets" / status).glob("T-*.md"))] for status in STATUS_DIRS]
        roots = [[name, (self.board / name).read_bytes().hex() if (self.board / name).is_file() else None] for name in ROOT_FILES]
        if self.inline:
            return ["inline", tickets]
        paths = [git(self.env, self.board, "rev-parse", "--git-path", name).stdout.decode().strip()
                 for name in ("rebase-merge", "rebase-apply")]
        rebasing = any((self.board / path).exists() for path in paths)
        head = git(self.env, self.board, "rev-parse", "HEAD").stdout.decode().strip()
        status = git(self.env, self.board, "status", "--porcelain", "-z", "-uall").stdout.decode("utf-8", "replace")
        remote = git(self.env, self.bare, "rev-parse", "--verify", "-q", "refs/heads/main", check=False).stdout.decode().strip()
        return [head, status, rebasing, remote, tickets, roots]


# ── 사례 준비 ────────────────────────────────────────────────────────────

def move_in_other(source: str, target: str):
    def edit(other: Path) -> None:
        (other / target).parent.mkdir(parents=True, exist_ok=True)
        (other / source).rename(other / target)
    return edit


def add_in_other(relative: str, text: str):
    def edit(other: Path) -> None:
        write(other / relative, text)
    return edit


def append_in_other(relative: str, text: str):
    def edit(other: Path) -> None:
        path = other / relative
        path.write_bytes(path.read_bytes() + text.encode("utf-8"))
    return edit


def racing_pre_push(side: Side) -> None:
    """올리기 직전에 다른 clone 이 원격을 앞서게 하는 board pre-push 훅."""
    other = side.other("winner")
    hook(side.board_hooks(), "pre-push",
         "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX\n"
         f"git -C '{other.as_posix()}' pull -q --rebase >/dev/null 2>&1\n"
         f"printf 'w\\n' >> '{(other / 'winner.txt').as_posix()}'\n"
         f"git -C '{other.as_posix()}' add -A >/dev/null 2>&1\n"
         f"git -C '{other.as_posix()}' commit -q -m winner >/dev/null 2>&1\n"
         f"git -C '{other.as_posix()}' push -q origin HEAD >/dev/null 2>&1\nexit 0")


def reject_push(side: Side) -> None:
    hook(side.bare / "hooks", "pre-receive", "echo '원격 규칙: 거절' >&2\nexit 1")


def stuck_rebase(side: Side) -> None:
    side.run("checkout", "-q", "-b", "side")
    write(side.board / "notes.md", "side\n")
    side.run("commit", "-q", "-am", "side edit")
    side.run("checkout", "-q", "main")
    write(side.board / "notes.md", "main\n")
    side.run("commit", "-q", "-am", "main edit")
    if git(side.env, side.board, "rebase", "side", check=False).returncode == 0:
        raise RuntimeError("사례 준비: rebase 가 멈추지 않았다")


def rebase_conflict(side: Side) -> None:
    side.other_commit(append_in_other("tickets/open/T-0001-a.md", "원격 쪽\n"), "remote edit")
    path = side.board / "tickets" / "open" / "T-0001-a.md"
    path.write_bytes(path.read_bytes() + "로컬 쪽\n".encode("utf-8"))
    side.run("commit", "-q", "-am", "local edit (unpushed)")


def integration_failure(side: Side) -> None:
    path = side.board / "notes.md"
    path.write_bytes(b"original\nlocal\n")
    side.run("commit", "-q", "-am", "local edit (unpushed)")
    side.other_commit(append_in_other("tickets/open/T-0002-b.md", "원격 덧붙임\n"), "remote edit")
    hook(side.board_hooks(), "pre-rebase", "echo 'pre-rebase 훅이 막음' >&2\nexit 1")


def user_editing_root_file(side: Side) -> None:
    write(side.board / ".gitattributes", "*.md text\n")
    side.run("add", "--", ".gitattributes")
    side.run("commit", "-q", "-m", "custom attributes")
    side.run("push", "-q")
    write(side.board / ".gitattributes", "*.md text\n# 편집 중\n")


def nothing(_side: Side) -> None:
    pass


CLAIM = ("claim", "T-0001", CLAIMED_BY, CLAIMED_AT)


def sync_args(side: Side) -> tuple:
    old = side.board / "tickets" / "open" / "T-0002-b.md"
    return ("sync", "block T-0002", str(old), str(side.board / "tickets" / "blocked" / "T-0002-b.md"))


# (묶음, 이름, 홈 만들기 인자, 준비, 드라이버 인자(고정 또는 Side 를 받는 함수))
CASES = [
    (GROUP_REMOTE, "claim 성공", {}, nothing, CLAIM),
    (GROUP_REMOTE, "claim 원격이 먼저 차지", {},
     lambda s: s.other_commit(move_in_other("tickets/open/T-0001-a.md", "tickets/claimed/T-0001-a.md"), "other claims"), CLAIM),
    (GROUP_REMOTE, "claim push 거절", {}, reject_push, CLAIM),
    (GROUP_REMOTE, "claim push 직전 원격 앞섬(깨끗함)", {}, racing_pre_push, CLAIM),
    (GROUP_REMOTE, "claim push 직전 원격 앞섬(추적 dirty)", {},
     lambda s: (racing_pre_push(s), write(s.board / "notes.md", "original\nmy edit\n")), CLAIM),
    (GROUP_REMOTE, "claim rebase 충돌", {}, rebase_conflict, CLAIM),
    (GROUP_REMOTE, "claim 이미 rebase 진행 중", {}, stuck_rebase, CLAIM),
    (GROUP_REMOTE, "claim 미추적 경로 충돌", {},
     lambda s: (s.other_commit(add_in_other("tickets/open/T-0008-t.md", "원격\n"), "other adds"),
                write(s.board / "tickets" / "open" / "T-0008-t.md", "로컬\n")), CLAIM),
    (GROUP_REMOTE, "claim 추적 dirty + behind", {},
     lambda s: (s.other_commit(append_in_other("tickets/open/T-0002-b.md", "원격\n"), "remote edit"),
                write(s.board / "notes.md", "original\nmy edit\n")), CLAIM),
    (GROUP_REMOTE, "claim 통합 실패(pre-rebase 훅)", {}, integration_failure, CLAIM),
    (GROUP_REMOTE, "claim detached", {}, lambda s: s.run("checkout", "-q", "--detach"), CLAIM),
    (GROUP_REMOTE, "claim upstream 없음", {}, lambda s: s.run("branch", "--unset-upstream"), CLAIM),
    (GROUP_REMOTE, "claim 닿지 않는 원격", {},
     lambda s: s.run("remote", "set-url", "origin", str(s.folder / "nowhere.git")), CLAIM),
    (GROUP_REMOTE, "claim 루트 파일 없음", {"root_files": False}, nothing, CLAIM),
    (GROUP_REMOTE, "claim 루트 파일 사용자 편집 중", {"root_files": False}, user_editing_root_file, CLAIM),
    (GROUP_REMOTE, "sync 성공", {}, nothing, sync_args),
    (GROUP_REMOTE, "sync push 거절", {}, reject_push, sync_args),
    (GROUP_REMOTE, "sync 원격 앞섬(따라잡기)", {},
     lambda s: s.other_commit(append_in_other("tickets/open/T-0001-a.md", "원격\n"), "remote edit"), sync_args),
    (GROUP_REMOTE, "sync 추적 dirty", {}, lambda s: write(s.board / "notes.md", "original\nmy edit\n"), sync_args),
    (GROUP_REMOTE, "sync detached", {}, lambda s: s.run("checkout", "-q", "--detach"), sync_args),
    (GROUP_REMOTE, "sync local commit 실패(pre-commit 훅)", {}, lambda s: hook(s.board_hooks(), "pre-commit", "exit 1"),
     sync_args),
    (GROUP_NO_REMOTE, "sync 추적 변경 없음", {}, lambda s: s.run("remote", "remove", "origin"), sync_args),
    (GROUP_NO_REMOTE, "sync 추적 변경 있음", {},
     lambda s: (s.run("remote", "remove", "origin"), write(s.board / "notes.md", "original\nmy edit\n")), sync_args),
    (GROUP_NO_REMOTE, "freshness", {}, lambda s: s.run("remote", "remove", "origin"), ("freshness",)),
    (GROUP_INLINE, "claim", {"inline": True}, nothing, CLAIM),
    (GROUP_INLINE, "sync", {"inline": True}, nothing,
     lambda s: ("sync", "block T-0002", str(s.board / "tickets" / "open" / "T-0002-b.md"),
                str(s.board / "tickets" / "blocked" / "T-0002-b.md"))),
    (GROUP_TIMEOUT, "sync 보강 뒤 commit 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "commit@1"}, nothing, sync_args),
    (GROUP_TIMEOUT, "sync 보강 뒤 add 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "add@1"}, nothing, sync_args),
    (GROUP_TIMEOUT, "sync 보강 뒤 stage 대상 확인 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "ls-files -z@1"}, nothing,
     sync_args),
    (GROUP_TIMEOUT, "sync 커밋 뒤 HEAD 확인 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "rev-parse HEAD@2"}, nothing,
     sync_args),
    (GROUP_TIMEOUT, "sync 보강 중 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "ls-files --error-unmatch@1"}, nothing,
     sync_args),
    (GROUP_TIMEOUT, "sync 루트 파일 있음 commit 시간 초과", {TIMEOUT_AT_OPTION: "commit@1"}, nothing, sync_args),
    (GROUP_TIMEOUT, "sync pull 시간 초과", {TIMEOUT_AT_OPTION: "pull@1"},
     lambda s: s.other_commit(append_in_other("tickets/open/T-0001-a.md", "원격\n"), "remote edit"), sync_args),
    (GROUP_TIMEOUT, "sync 보강 뒤 local commit 실패(pre-commit 훅)", {"root_files": False},
     lambda s: hook(s.board_hooks(), "pre-commit", "exit 1"), sync_args),
    (GROUP_TIMEOUT, "claim push 시간 초과", {TIMEOUT_AT_OPTION: "push@1"}, nothing, CLAIM),
    (GROUP_FRESHNESS, "freshness 원격 있음", {}, nothing, ("freshness",)),
    (GROUP_FRESHNESS, "freshness upstream 없음", {}, lambda s: s.run("branch", "--unset-upstream"), ("freshness",)),
    (GROUP_FRESHNESS, "freshness 닿지 않는 원격", {},
     lambda s: s.run("remote", "set-url", "origin", str(s.folder / "nowhere.git")), ("freshness",)),
]


def driver_argv(side_name: str, home: Path, args: tuple) -> list[str]:
    if side_name == "py":
        return [sys.executable, str(PYTHON_DRIVER), str(ENGINE_TOOLS), str(home), *args]
    return [str(RUST_DRIVER), str(home), *args]


def masked(completed: subprocess.CompletedProcess, home: Path) -> subprocess.CompletedProcess:
    # 홈 경로는 그대로 나오거나, 시간 초과 글의 git argv repr 안에서 역슬래시가 겹친 꼴로 나온다(Windows).
    forms = [repr(str(home))[1:-1], str(home)]

    def mask(data: bytes) -> bytes:
        for form in forms:
            data = data.replace(form.encode("utf-8"), HOME_MARK.encode("utf-8"))
        return data
    return subprocess.CompletedProcess(completed.args, completed.returncode, mask(completed.stdout), mask(completed.stderr))


def run_case(folder: Path, environment: dict, options: dict, prepare, args) -> tuple:
    results = {}
    options = dict(options)
    timeout_at = options.pop(TIMEOUT_AT_OPTION, None)
    driver_environment = environment if timeout_at is None else dict(environment, **{TIMEOUT_AT_VARIABLE: timeout_at})
    for side_name in SIDES:
        side = Side(folder / side_name, environment, **options)
        prepare(side)
        argv = driver_argv(side_name, side.home, args(side) if callable(args) else args)
        completed = subprocess.run(argv, cwd=side.home, env=driver_environment, capture_output=True,
                                   stdin=subprocess.DEVNULL)
        results[side_name] = (masked(completed, side.home), side.state())
    return results["py"], results["rs"]


def compare_cases(work: Path, environment: dict, judge, add_row, home_name: str) -> int:
    """사례를 모두 돌려 행을 더하고 사례 수를 돌려준다. `judge(row, python, rust)` 는 출력 판정, `add_row(row, outputs)` 는 기록."""
    environment = dict(environment, **FIXED_IDENTITY)
    root = work / "board-sync"
    root.mkdir()
    for index, (group, name, options, prepare, args) in enumerate(CASES):
        (python, python_state), (rust, rust_state) = run_case(root / f"{index:02d}", environment, options, prepare, args)
        row = {"home": home_name, "case": f"board git 동기: {group}: {name}", "rc": [python.returncode, rust.returncode]}
        judge(row, python, rust)
        if python_state != rust_state:
            row.update(verdict="설명 안 된 차이", detail=f"끝 상태 다름: {python_state} != {rust_state}")
        add_row(row, (python.stdout, python.stderr, rust.stdout, rust.stderr))
    return len(CASES)
