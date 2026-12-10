"""파이썬 슬롯 git 조작의 git 출력 해석·검사 규칙을 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력, T-1114 설계 6.3절).

사용: python3 tools/twoway/gen_git_parse_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/git_parse_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON 이고 결과는 반환값의 JSON 또는
`{"raise": 예외 이름, "text": 글}` 이다. git 을 부르는 함수에는 정한 답을 돌려주는 가짜 실행기를 준다. 가짜 실행기의 출력은
Python 실제 실행기처럼 표준 출력 뒤 표준 오류를 붙인 글이다(`stderr_noise` 묶음만 표준 출력만 준다, 설계 6.1절 R2).
실측 git 출력은 설계 라운드의 실측(`formats_*.json`, git 2.43 Linux·2.55 Windows)에서 옮긴 상수이고 작업 폴더 경로는
`/h 한글`·`D:/h 한글` 로 바꿨다. 생성기는 git 을 부르지 않아 OS 와 관계없이 같은 바이트를 낸다.
끝에 대상 함수마다 지나지 않은 줄 수와 "지나지 않은 줄 합계 N" 을 찍는다. 자료에 0건인 묶음이 있으면 실패로 끝난다.
"""
import argparse
import contextlib
import json
import os
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "git_parse_cases.hex"
GROUPS = ("worktree_porcelain", "submodule_entries", "submodule_paths", "status_lines", "normalize_folders",
          "sparse_version", "tree_folders", "sparse_list", "gitlink_tags", "parent_records", "preserved_records",
          "stash_count", "left_right", "symref_branch", "remote_identity", "submodule_timeout", "apply_snapshot",
          "stderr_noise")
TARGET = "work/R_1"
TREE_REF = "origin/main"
PRESERVED_REPO = "R"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
for name in list(os.environ):
    if name.startswith("GIT_"):
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import worktree_records  # noqa: E402
from pm_engine.infra import (  # noqa: E402
    branch_store, git, pm_paths, pool_store, slot_snapshot, sparse_checkout, submodule_git, worktree_git, worktree_paths,
)


# ── 실측 git 출력 (git 2.43 Linux / 2.55 Windows) ────────────────────────

SHA_LINUX = "e7c285ecf566cac57f7cdb2b2d98ce9dc63a7b03"
SHA_WINDOWS = "7a6ea710734585f448f34f27196b8316776b23a8"
WORKTREE_LINUX = (
    "worktree /h 한글/.repos/R.git\nbare\n\nworktree /h 한글/work/R_1\nHEAD e7c285ecf566cac57f7cdb2b2d98ce9dc63a7b03\n"
    "branch refs/heads/Feat.한글\n\nworktree /h 한글/work/R_2\nHEAD e7c285ecf566cac57f7cdb2b2d98ce9dc63a7b03\n"
    "branch refs/heads/t2\nlocked \"\\354\\236\\240\\352\\270\\210 \\354\\202\\254\\354\\234\\240 two words\"\n\n"
    "worktree /h 한글/work/R_3\nHEAD e7c285ecf566cac57f7cdb2b2d98ce9dc63a7b03\ndetached\n"
    "prunable gitdir file points to non-existent location\n\nworktree /h 한글/work/R_4 sp\n"
    "HEAD e7c285ecf566cac57f7cdb2b2d98ce9dc63a7b03\ndetached\n\nworktree /h 한글/work/R_5\nnl\n"
    "HEAD e7c285ecf566cac57f7cdb2b2d98ce9dc63a7b03\ndetached\n\n"
)
WORKTREE_WINDOWS = (
    "worktree D:/h 한글/.repos/R.git\nbare\n\nworktree D:/h 한글/work/R_1\nHEAD 7a6ea710734585f448f34f27196b8316776b23a8\n"
    "branch refs/heads/Feat.한글\n\nworktree D:/h 한글/work/R_2\nHEAD 7a6ea710734585f448f34f27196b8316776b23a8\n"
    "branch refs/heads/t2\nlocked \"\\354\\236\\240\\352\\270\\210 \\354\\202\\254\\354\\234\\240 two words\"\n\n"
    "worktree D:/h 한글/work/R_3\nHEAD 7a6ea710734585f448f34f27196b8316776b23a8\ndetached\n"
    "prunable gitdir file points to non-existent location\n\n"
)
SUBMODULE_STATUS = (
    " 18f7698760f0a824afdccf7ef65a13907b7fc590 libs/한 글 (v1.0-1-g18f7698)\n"
    "+41b8518d1d1de670fa0ba80c523c191915ae7ef5 vendor/plain (v1.0)\n"
    "-18f7698760f0a824afdccf7ef65a13907b7fc590 vendor/uninit\n"
)
SUBMODULE_CONFLICT = (
    "-18f7698760f0a824afdccf7ef65a13907b7fc590 libs/한 글\nU0000000000000000000000000000000000000000 vendor/plain\n"
    "-18f7698760f0a824afdccf7ef65a13907b7fc590 vendor/uninit\n"
)
SUBMODULE_SPARSE = (
    "-18f7698760f0a824afdccf7ef65a13907b7fc590 libs/한 글\n-18f7698760f0a824afdccf7ef65a13907b7fc590 vendor/plain\n"
    "-18f7698760f0a824afdccf7ef65a13907b7fc590 vendor/uninit\n"
)
PARENT_CONFIG = (
    "branch.Feat.한글.pm-parent main\nbranch.Feat.한글.pm-fork 18f7698\nbranch.t2.pm-parent Feat.한글\n"
    "branch.t2.pm-fork 18f7698\nbranch.UP.pm-parent main\nbranch.UP.pm-fork 18f7698\n"
)
PRESERVED_CONFIG = ("branch.t2.pm-slot work/R_2\nbranch.t2.pm-preserved-at 2026-12-10T00:00:00+00:00\n"
                    "branch.t2.pm-preserved-reason unmerged\n")
STATUS_PORCELAIN = " M top.txt\n M vendor/plain\n?? \"\\354\\203\\210 \\355\\214\\214\\354\\235\\274 .txt\"\n"
STASH_LINUX = "WIP on (no branch): e7c285e subs\nWIP on Feat.한글: e7c285e subs\nOn Feat.한글: 메모 하나\n"
SPARSE_LIST_WINDOWS = "#hash\n-dash\na.b\nsp ace\n한글 폴더\n"
SPARSE_LIST_WINDOWS_QUOTED = "#hash\n-dash\na.b\nsp ace\n\"\\355\\225\\234\\352\\270\\200 \\355\\217\\264\\353\\215\\224\"\n"
SPARSE_LIST_LINUX = ("/*\n!/*/\n/#hash/\n/-dash/\n/a.b/\n/back\\\\slash/\n/new\nline/\n/quo\"te/\n/sp ace/\n/tab\there/\n"
                     "/trail/\n/한글 폴더/\n")
SPARSE_LIST_LINUX_WARNING = "warning: unrecognized pattern: '/new'\nwarning: disabling cone pattern matching\n"
LS_FILES_LINUX = (
    "H 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 0\t#hash/f.txt\0"
    "H 100644 b5efcb025af9a80895b671ac9a40f5f0793b941b 0\t.gitmodules\0"
    "H 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 0\tback\\slash/f.txt\0"
    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tlibs/한 글\0"
    "S 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 0\tnew\nline/f.txt\0"
    "H 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 0\tquo\"te/f.txt\0"
    "S 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 0\ttrail /f.txt\0"
    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tvendor/plain\0"
    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tvendor/uninit\0"
    "H 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 0\t한글 폴더/f.txt\0"
)
LS_FILES_WINDOWS = (
    "H 100644 db127bf6be70c2285b1d852d39387a37b01c3032 0\t#hash/f.txt\0"
    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tlibs/한 글\0"
    "H 100644 a82aa6c630c73ea1a7444ef509c1deb2b00fd4b1 0\ttop.txt\0"
    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tvendor/plain\0"
    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tvendor/uninit\0"
)
LS_FILES_LITERAL = ("S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tlibs/한 글\0"
                    "S 160000 18f7698760f0a824afdccf7ef65a13907b7fc590 0\tvendor/plain\0")
TREE = "040000 tree 4997ca7a42e3ad9b729fbad3acd44fbabd07b6bd\t"
TRACE_LINUX = "15:30:08.449231 git.c:463               trace: built-in: git symbolic-ref HEAD\n"
TRACE_WINDOWS = ("15:31:52.838652 exec-cmd.c:266          trace: resolved executable dir: C:/Program Files/Git/mingw64/bin\n"
                 "15:31:52.843366 git.c:502               trace: built-in: git symbolic-ref HEAD\n")
AMBIGUOUS = "warning: refname 'main' is ambiguous.\n"


# ── 입력 ─────────────────────────────────────────────────────────────────

WORKTREE_OUTPUTS = [
    WORKTREE_LINUX, WORKTREE_WINDOWS, "", "worktree /h/a\nbare",
    "worktree /h/a\r\nHEAD 1\r\nbranch refs/heads/x\r\n\r\n", "noise\nbranch refs/heads/z\nworktree /h/a\ndetached\n",
    "worktree /h/a\nfuture-attribute yes\nlocked\n", "worktree /h/a\nbranch refs/tags/v1\n", "worktree /h/a  \nbare  \n",
    "worktree /h/new\nline\nHEAD 1\nbranch refs/heads/q\n", "worktree /h/only\n\n\n\nworktree /h/next\nbare\n",
    "worktree \nbranch refs/heads/\nworktree x\u2028branch refs/heads/y\n",
]
SUBMODULE_OUTPUTS = [
    SUBMODULE_STATUS, SUBMODULE_CONFLICT, SUBMODULE_SPARSE, SUBMODULE_STATUS.replace("\n", "\r\n"), "",
    f" {'a' * 40} vendor/my lib (heads/main)\n", f"+{'b' * 40} nested/space child (v1-2-gabc1234)\n",
    f"-{'c' * 40} vendor/uninitialized (archive)\n", f" {'d' * 40} odd (path) (v1)\n", f" {'e' * 40} ends)\n",
    f" {'f' * 40} with ( space)\n", "short\n", "   \n", f"U{'0' * 40} conflict (x)\n\x85 {'1' * 40} \u3000wide\n",
]
STATUS_OUTPUTS = [
    STATUS_PORCELAIN, "", "warning: CRLF will be replaced\n M a\n", "ab\n?\n", "R  a -> b\n", " M a\r\n?? b\r\n",
    " M x\x0b?? y\x1cwarn\n", "\n\n   \n", "XY z\n M \n", "MM 한글\n",
]
FOLDER_LISTS = [
    [], ["a", "b/"], ["/abs"], ["C:x"], ["a\0b"], ["a\\b"], ["/"], ["a/./b"], ["a/../b"], ["a//b"], ["."], [""],
    ["한글 폴더", "sp ace/"], ["a", "a/b", "a"], ["ok", "../bad"], ["z:"],
]
VERSION_OUTPUTS = [
    [0, "git version 2.43.0\n", ""], [0, "git version 2.55.0.windows.3\n", ""], [0, "git version 2.35.9\n", ""],
    [0, "git version 2.36.0\n", ""], [0, "git version 3.0.0\n", ""], [0, "git version 2.36.0.rc1\n", ""],
    [1, "git version 2.43.0\n", "fatal: x\n"], [0, "unknown\n", "warning: odd\n"],
]
TREE_OUTPUTS = [
    ["sp ace", 0, TREE + "sp ace\0", ""], ["한글 폴더", 0, TREE + "한글 폴더\0", ""],
    ["top.txt", 0, "100644 blob 718f4d2ff533cf8ead8d3556cf43912bd245fbc4\ttop.txt\0", ""],
    ["vendor/plain", 0, "160000 commit 18f7698760f0a824afdccf7ef65a13907b7fc590\tvendor/plain\0", ""],
    ["nope", 0, "", ""], ["tab\there", 0, TREE + "tab\there\0", ""], ["new\nline", 0, TREE + "new\nline\0", ""],
    ["a", 128, "", "fatal: not a tree object\n"], ["a", 0, TREE + "a/x\0" + TREE + "a\0", ""],
    ["a", 0, "040000 weird 1\ta\0", ""],
]
TRUE_CONFIG = [0, "true\n"]
SPARSE_CASES = [
    [TRUE_CONFIG, TRUE_CONFIG, [0, SPARSE_LIST_WINDOWS, ""]],
    [TRUE_CONFIG, TRUE_CONFIG, [0, SPARSE_LIST_WINDOWS_QUOTED, ""]],
    [TRUE_CONFIG, [0, "false\n"], [0, SPARSE_LIST_LINUX, SPARSE_LIST_LINUX_WARNING]],
    [TRUE_CONFIG, TRUE_CONFIG, [0, "\"back\\\\slash\"\n\"quo\\\"te\"\n\"tab\\there\"\n한 글\n", ""]],
    [[1, ""], TRUE_CONFIG, [0, "x\n", ""]], [[0, "false\n"], TRUE_CONFIG, [0, "x\n", ""]],
    [TRUE_CONFIG, [1, ""], [0, "x\n", ""]], [TRUE_CONFIG, TRUE_CONFIG, [0, "\"bad\\q\"\n", ""]],
    [TRUE_CONFIG, TRUE_CONFIG, [0, "\"short\\12\"\n", ""]], [TRUE_CONFIG, TRUE_CONFIG, [0, "\"open\n", ""]],
    [TRUE_CONFIG, TRUE_CONFIG, [0, "", ""]], [[128, "fatal: bad config line 3\n"], TRUE_CONFIG, [0, "", ""]],
    [TRUE_CONFIG, TRUE_CONFIG, [0, "\"\\377\\376\"\n", ""]], [TRUE_CONFIG, TRUE_CONFIG, [128, "", "fatal: not sparse\n"]],
    [TRUE_CONFIG, TRUE_CONFIG, [0, "\"\\777\"\n\"trail\\\"\n", ""]],
]
GITLINK_CASES = [
    [None, 0, LS_FILES_LINUX, ""], [None, 0, LS_FILES_WINDOWS, ""], [["libs/한 글", "vendor/plain"], 0, LS_FILES_LITERAL, ""],
    [None, 0, "", ""], [None, 0, "S 160000 a 0\tdup\0H 160000 b 0\tdup\0X 160000 c\tthree\0", ""],
    [["x"], 128, "", "fatal: bad pathspec\n"],
]
PARENT_CASES = [
    [0, PARENT_CONFIG, "", "Feat.한글"], [1, "", "", "feat"], [128, "", "fatal: bad config file\n", "feat"],
    [0, "branch.f.pm-fork abc\n", "", "f"], [0, "branch.f.pm-parent a b\nbranch.f.pm-fork c d\n", "", "f"],
    [0, "branch.f.pm-parent a\nbranch.f.pm-parent b\nbranch.f.pm-fork c\n", "", "a"],
    [0, "branch.F.PM-PARENT x\nBRANCH.f.pm-parent y\nbranch.pm-parent z\n", "", "F"],
    [0, "branch.점.한글.v1.pm-parent main\nbranch.점.한글.v1.pm-fork 1\nnoise\n", "", "main"],
]
PRESERVED_CASES = [
    [0, PRESERVED_CONFIG, ""], [1, "", ""], [128, "", "fatal: bad config file\n"], [0, "branch.a.b.pm-slot x\nnodot y\n", ""],
    [0, "branch.t.pm-slot a\nbranch.t.pm-slot b\n", ""], [0, "branch.t.pm-preserved-at\n\n", ""],
]
STASH_CASES = [
    [0, STASH_LINUX, "", "Feat.한글"], [0, "WIP on main: 1 a\nWIP on main-x: 2 b\nOn main: m\n", "", "main"],
    [0, "On feat: memo\nOn feat2: x\n", "", "feat"], [0, "", "", "main"], [128, "", "fatal: bad\n", "main"],
    [0, "WIP on (no branch): 1 x\n", "", "(no branch)"],
]
LEFT_RIGHT_CASES = [
    [0, "0\t0\n", ""], [0, "3\t12\n", ""], [0, "1\n", ""], [0, "a\t1\n", ""], [128, "", "fatal: bad revision\n"],
    [0, "١\t٢\n", ""],
]
SYMREF_CASES = [
    [0, "refs/heads/Feat.한글\n"], [0, "refs/heads/main\n"], [0, "refs/heads/\n"], [0, "refs/tags/x\n"],
    [0, "refs/heads/refs/heads/y\n"], [0, ""], [0, "  refs/heads/sp  \n"], [1, ""],
]
REMOTE_INPUTS = [
    "ssh://git@github.com:22/acme/framework.git", "https://github.com/acme/framework", "https://GitHub.com/acme/framework.git",
    "git@github.com:acme/framework.git", "git@github.com:acme/framework.git", "ssh://github.com/acme/framework.git",
    "file://github.com/acme/framework.git", "ssh://github.com:2222/acme/framework.git",
    "https://github.com/acme/other.git", "ssh://git@[::1]/acme/framework.git", "git@[::1]:acme/framework.git",
    "ssh://[::1:2222]/acme/framework.git",
    "host:path/to/repo/", "user@Host.example:repo", "ssh://user:pw@HOST:0022/a//", "https://h:443/x.git/",
    "https://h:99999/x", "https://h:abc/x", "ssh://[::1]:2222/x", "https://[v1.fe]/x", "https://[1.2.3.4]/x",
    "https://[::1/x", "/srv/git/repo.git", "C:\\repos\\x.git", "file:///srv/git/x.git", "../rel/repo",
    "  https://h/x?q=1#frag  ", "https://h\uff0fx/y", "https://[fe80::1%eth0]/x", "ssh://h:/x",
]
TIMEOUT_INPUTS = [None, "", "0", "none", "UNLIMITED", " 5 ", "-1", "abc", "1.5", "1_0", "٣٠", "99999999999999999999999"]
# 대여 역할(작업 슬롯 기본값, 읽기 전용 `pool_store._LEASE_ROLE_READONLY`).
LEASE_ROLES = ("work", "readonly")
NEW_SHA = "1" * 40
OLD_SHA = "0" * 40


def snapshot_value(present: bool):
    if not present:
        return None
    return {"branch": None, "head": NEW_SHA, "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "t"}


def existing_git(present: bool):
    base = {"base": {"branch": "main", "commit": OLD_SHA}} if present else {}
    return {**base, "branch": "a1", "head": OLD_SHA, "submodules": [], "recorded_at": "old"}


NOISE_CASES = [
    ["resolve_base_commit", 0, SHA_LINUX + "\n", AMBIGUOUS], ["resolve_base_commit", 0, SHA_WINDOWS + "\n", AMBIGUOUS],
    ["left_right_counts", 0, "0\t0\n", AMBIGUOUS], ["current_branch", 0, "refs/heads/Feat.한글\n", TRACE_LINUX],
    ["current_branch", 0, "refs/heads/Feat.한글\n", TRACE_WINDOWS],
    ["slot_head", 0, SHA_LINUX + "\n", "15:30:08.4 git.c:463 trace: built-in: git rev-parse HEAD\n"],
    ["submodule_pins", 0, SUBMODULE_STATUS + "short\n", "15:30:08.4 git.c:463 trace: built-in: git submodule status\n"],
    ["parent_records", 0, PARENT_CONFIG, "15:30:08.4 git.c:463 trace: built-in: git config --get-regexp\n"],
]


# ── 돌리기 ───────────────────────────────────────────────────────────────

class Run:
    def __init__(self):
        self.rows: list[tuple[str, list, object]] = []

    def add(self, group: str, args: list, result) -> None:
        self.rows.append((group, args, result))


@contextlib.contextmanager
def patched(module, **replacements):
    saved = {name: getattr(module, name) for name in replacements}
    for name, value in replacements.items():
        setattr(module, name, value)
    try:
        yield
    finally:
        for name, value in saved.items():
            setattr(module, name, value)


def outcome(function):
    """결과 값 또는 예외의 `{"raise", "text"}`."""
    try:
        return function()
    except Exception as exc:  # noqa: BLE001 — 예외 이름과 글을 자료에 적는다.
        return {"raise": type(exc).__name__, "text": str(exc)}


def answers(table):
    """argv 앞부분 → (rc, 출력) 의 가짜 실행기. 모르는 argv 는 실패로 끝낸다."""
    calls: list[list[str]] = []

    def runner(argv):
        calls.append(list(argv))
        for head, answer in table:
            if argv[:len(head)] == head:
                return answer
        raise AssertionError(f"모르는 git 호출: {argv}")
    runner.calls = calls
    return runner


def fixed(rc: int, out: str):
    return answers([([], (rc, out))])


def records_json(records):
    return {branch: dict(values) for branch, values in records.items()}


def lease_for(role: str, git_value):
    return worktree_records.Lease(slot=TARGET, repo="R", session="", started="t", state="leased", git=git_value, role=role)


def run_all(home) -> Run:
    run = Run()
    with patched(worktree_paths, _slot_from_worktree_path=lambda _home, _path: None):
        for out in WORKTREE_OUTPUTS:
            entries = worktree_git._parse_worktree_porcelain(home, out)
            assert all(entry.slot is None for entry in entries)
            run.add("worktree_porcelain", [out], [[e.path, e.branch, e.detached, e.bare] for e in entries])
    for out in SUBMODULE_OUTPUTS:
        run.add("submodule_entries", [out], [list(entry) for entry in submodule_git._parse_submodule_entries(out)])
        run.add("submodule_paths", [out], submodule_git._parse_submodule_paths(out))
    for out in STATUS_OUTPUTS:
        run.add("status_lines", [out], worktree_git._porcelain_status_lines(out))
    for folders in FOLDER_LISTS:
        run.add("normalize_folders", [folders], outcome(lambda: sparse_checkout._normalize_folders(folders, target=TARGET)))
    for rc, stdout, stderr in VERSION_OUTPUTS:
        run.add("sparse_version", [rc, stdout, stderr],
                outcome(lambda: sparse_checkout._require_sparse_git(fixed(rc, stdout + stderr), target=TARGET)))
    for folder, rc, stdout, stderr in TREE_OUTPUTS:
        run.add("tree_folders", [folder, rc, stdout, stderr], outcome(
            lambda: sparse_checkout._require_tree_folders([folder], TREE_REF, fixed(rc, stdout + stderr), target=TARGET)))
    for sparse, cone, listed in SPARSE_CASES:
        runner = answers([(["config", "--type=bool", "--get", "core.sparseCheckout"], tuple(sparse)),
                          (["config", "--type=bool", "--get", "core.sparseCheckoutCone"], tuple(cone)),
                          (["-c", "core.quotePath=false", "sparse-checkout", "list"], (listed[0], listed[1] + listed[2]))])
        run.add("sparse_list", [sparse, cone, listed], outcome(lambda: sparse_checkout.slot_folders(home, TARGET, git_runner=runner)))
    for paths, rc, stdout, stderr in GITLINK_CASES:
        runner = fixed(rc, stdout + stderr)
        tags = outcome(lambda: [list(pair) for pair in
                                sparse_checkout._index_gitlink_tags(runner, target=TARGET, paths=paths).items()])
        run.add("gitlink_tags", [paths, rc, stdout, stderr], {"argv": runner.calls[0], "tags": tags})
    for rc, stdout, stderr, branch in PARENT_CASES:
        runner = fixed(rc, stdout + stderr)
        run.add("parent_records", [rc, stdout, stderr, branch], {
            "records": outcome(lambda: records_json(branch_store._branch_parent_records(runner))),
            "read": outcome(lambda: branch_store.read_branch_parent(branch, git_runner=runner)),
            "children": outcome(lambda: branch_store.branch_children(branch, git_runner=runner)),
        })
    for rc, stdout, stderr in PRESERVED_CASES:
        run.add("preserved_records", [rc, stdout, stderr], outcome(
            lambda: records_json(branch_store._read_preserved_records(PRESERVED_REPO, git_runner=fixed(rc, stdout + stderr)))))
    for rc, stdout, stderr, branch in STASH_CASES:
        def stash():
            subjects = branch_store._stash_subjects(fixed(rc, stdout + stderr))
            return {"subjects": subjects, "count": branch_store._branch_stash_count(branch, subjects)}
        run.add("stash_count", [rc, stdout, stderr, branch], outcome(stash))
    for rc, stdout, stderr in LEFT_RIGHT_CASES:
        run.add("left_right", [rc, stdout, stderr], outcome(
            lambda: list(branch_store._left_right_counts(TREE_REF, "main", git_runner=fixed(rc, stdout + stderr)))))
    for rc, stdout in SYMREF_CASES:
        run.add("symref_branch", [rc, stdout], worktree_git.current_branch(home, TARGET, git_runner=fixed(rc, stdout)))
    run_current_branch_real_path(home)
    for value in REMOTE_INPUTS:
        run.add("remote_identity", [value], outcome(lambda: list(git._git_remote_identity(value))))
    for value in TIMEOUT_INPUTS:
        environ = dict(os.environ)
        environ.pop("PM_SUBMODULE_TIMEOUT", None)
        if value is not None:
            environ["PM_SUBMODULE_TIMEOUT"] = value
        with patched(os, environ=environ):
            run.add("submodule_timeout", [value], worktree_git._resolve_submodule_timeout())
    assert LEASE_ROLES[1] == pool_store._LEASE_ROLE_READONLY
    for role in LEASE_ROLES:
        for base_branch in (None, "develop"):
            for has_snapshot in (False, True):
                for has_base in (False, True):
                    lease = lease_for(role, existing_git(has_base))
                    snapshot = snapshot_value(has_snapshot)
                    with patched(slot_snapshot, _snapshot_slot_git=lambda *_a, snapshot=snapshot, **_k: snapshot):
                        slot_snapshot._apply_git_snapshot(home, lease, base_branch=base_branch, git_runner=None)
                    run.add("apply_snapshot", [role, base_branch, snapshot, existing_git(has_base)], lease.git)
    for function, rc, stdout, stderr in NOISE_CASES:
        run.add("stderr_noise", [function, rc, stdout, stderr], noise_result(home, function, rc, stdout))
    run_resolve_base_commit_real_path(home)
    # 덮기만 — 종료 코드 실패를 None·빈 목록으로 접는 갈래. Rust 는 엔진 오류다(설계 8장 F3·F4, 자료에 적지 않는다).
    assert slot_snapshot._slot_head(fixed(128, "fatal: x\n")) is None
    assert slot_snapshot._snapshot_submodule_pins(fixed(128, "fatal: x\n")) == []
    return run


def noise_result(home, function, rc, stdout):
    """표준 출력만 준 Python 결과(R2). 예외면 자료로 쓰지 않는다(생성기 단언)."""
    runner = fixed(rc, stdout)
    result = {
        "resolve_base_commit": lambda: branch_store._resolve_base_commit(home, TARGET, "main", git_runner=runner),
        "left_right_counts": lambda: list(branch_store._left_right_counts(TREE_REF, "main", git_runner=runner)),
        "current_branch": lambda: worktree_git.current_branch(home, TARGET, git_runner=runner),
        "slot_head": lambda: slot_snapshot._slot_head(runner),
        "submodule_pins": lambda: [[pin["path"], pin["pin"]] for pin in slot_snapshot._snapshot_submodule_pins(runner)],
        "parent_records": lambda: records_json(branch_store._branch_parent_records(runner)),
    }[function]()
    return result


def run_current_branch_real_path(home) -> None:
    """덮기만 — 실행기를 주지 않은 갈래(슬롯 폴더 없음 None, 있으면 실제 실행기 자리)를 가짜 실행기로 돌린다."""
    assert worktree_git.current_branch(home, "work/R_404") is None
    with patched(worktree_git, _real_git_runner=lambda _path: fixed(1, "")):
        assert worktree_git.current_branch(home, TARGET) is None


def run_resolve_base_commit_real_path(home) -> None:
    """덮기만 — `_resolve_base_commit` 의 실행기를 주지 않은 갈래와 0 아닌 종료 코드."""
    assert branch_store._resolve_base_commit(home, "work/R_404", "main") is None
    with patched(worktree_git, _real_git_runner=lambda _path: fixed(128, "fatal: x\n")):
        assert branch_store._resolve_base_commit(home, TARGET, "main") is None


TARGETS = [worktree_git._parse_worktree_porcelain, submodule_git._parse_submodule_entries,
           submodule_git._parse_submodule_paths, worktree_git._porcelain_status_lines, sparse_checkout._normalize_folders,
           sparse_checkout._require_sparse_git, sparse_checkout._require_tree_folders, sparse_checkout._config_bool,
           sparse_checkout.slot_folders, sparse_checkout._index_gitlink_tags, branch_store._branch_parent_records,
           branch_store._parent_record, branch_store.read_branch_parent, branch_store._children_of,
           branch_store.branch_children, branch_store._read_preserved_records, branch_store._stash_subjects,
           branch_store._branch_stash_count, branch_store._left_right_counts, worktree_git.current_branch,
           git._git_remote_identity, worktree_git._resolve_submodule_timeout, slot_snapshot._apply_git_snapshot,
           branch_store._resolve_base_commit, slot_snapshot._slot_head, slot_snapshot._snapshot_submodule_pins]


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def traced(run):
    files = {Path(func.__code__.co_filename).resolve() for func in TARGETS}
    seen = set()

    def tracer(frame, event, _arg):
        if Path(frame.f_code.co_filename).resolve() in files:
            if event == "line":
                seen.add((Path(frame.f_code.co_filename).resolve(), frame.f_lineno))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        result = run()
    finally:
        sys.settrace(None)
    missed = {}
    for func in TARGETS:
        path = Path(func.__code__.co_filename).resolve()
        missed[func.__qualname__] = sorted(line for line in code_lines(func.__code__) if (path, line) not in seen)
    return result, missed


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="gen-git-parse-") as scratch:
        home = pm_paths.home_at(Path(scratch))
        pm_paths.slot_path(home, TARGET).mkdir(parents=True)
        run, missed = traced(lambda: run_all(home))
    for group, args, result in run.rows:
        if group == "stderr_noise":
            assert not (isinstance(result, dict) and "raise" in result), (args, result)
    lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
             for group, args, result in run.rows]
    empty = [group for group in GROUPS if not any(row[0] == group for row in run.rows)]
    unknown = sorted({row[0] for row in run.rows} - set(GROUPS))
    if empty or unknown:
        sys.exit(f"자료에 0건인 묶음: {', '.join(empty)} / 모르는 묶음: {', '.join(unknown)}")
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print("cases", len(run.rows))
    for group in GROUPS:
        print(f"  {group} {sum(1 for row in run.rows if row[0] == group)}")
    for name, numbers in missed.items():
        print(f"  지나지 않은 줄 {name}: {numbers}" if numbers else f"  {name}: 0")
    print("지나지 않은 줄 합계", sum(len(numbers) for numbers in missed.values()))


main()
