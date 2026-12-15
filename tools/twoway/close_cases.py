"""두 판 대조 "묶음 종결"(R4-13 설계 11.4절) — 종결할 수 있는 묶음을 가진 홈을 두 판이 같은 꼴로 따로 만들고 사례마다 Python
`ticket_finish.py` 와 Rust `pm finish` 를 돌려 출력·종료 코드·끝 상태를 맞댄다.

홈 꼴(`crates/pm-cli/tests/finish_close.rs` 의 `Fx` 와 같음): board git(원격 bare)·PM 홈 저장소(board 는 gitlink)·공용 bare 코드
저장소 `.repos/code.git` 과 그 작업 트리 둘(`work/code_1` 묶음 브랜치 `task/rc`, `work/code_2` 통합 브랜치 `t1`), 티켓 T-0007·T-0008
(묶음 `C-rc`), 라운드, 검증 값 `command: exit 0`. Python 쪽 홈에는 엔진 tools 사본을 `.project_manager/tools` 에 둔다(git 이 무시).
커밋 시각과 작성자는 고정한다(`GIT_AUTHOR_DATE` 등) — 코드 저장소 커밋은 두 판에서 해시까지 같고, board·PM 홈 커밋은 완료 시각
(`completed_at`) 때문에 해시가 다르므로 새 커밋마다 메시지 바이트·부모 수·부모(실행 전 커밋이면 해시, 새 커밋이면 목록 번호)·바뀐 경로를
맞대고 파일 내용은 완료 시각만 가려 맞댄다(두 값의 차가 `rules.CLOSE_TIME_WINDOW_SECONDS` 안일 때만, 규칙 "완료 시각").

알려진 차이는 `rules.explain_close` 의 D 번호 규칙으로만 설명한다(설계 13장). 사례 0건이면 묶음이 실패한다.
"""
import sys
import engine_pin

sys.dont_write_bytecode = True
import json
import os
import re
import shutil
import stat
import subprocess
from pathlib import Path

CASE_NAME = "묶음 종결"
TASK = "t1"
CLUSTER = "C-rc"
CLUSTER_BRANCH = "task/rc"
INTEGRATION = "t1"
WORK_SLOT = "work/code_1"
INTEGRATION_SLOT = "work/code_2"
STATUS_DIRS = ("open", "claimed", "blocked", "done", "discarded")
HOME_IGNORE = ".project_manager/.local/\n.project_manager/wiki/board.md\n.project_manager/local.conf\nwork/\n.repos/\n.project_manager/tools/\n"
TITLES = {"T-0007": "종결 대상 하나", "T-0008": "종결 대상 둘"}
REVIEW_DAY = "2026-12-11"
# 커밋 작성자·시각 고정(두 판의 코드 커밋이 해시까지 같다).
FIXED_GIT = {"GIT_AUTHOR_NAME": "synth", "GIT_AUTHOR_EMAIL": "synth@example.com", "GIT_COMMITTER_NAME": "synth",
             "GIT_COMMITTER_EMAIL": "synth@example.com", "GIT_AUTHOR_DATE": "2026-12-11T00:00:00+00:00",
             "GIT_COMMITTER_DATE": "2026-12-11T00:00:00+00:00"}
# 확인 명령은 셸 없이 띄운다(Windows 에는 `echo` 실행 파일이 없다). 기대값 `git version` 은 어느 언어 설정에서도 같은 글이다.
FIX_COMMAND = "git --version"
STALE_COMMAND = "git rev-parse --is-inside-work-tree"
LEASES = ('{"leases": [{"slot": "work/code_1", "repo": "code", "session": "t1", "state": "leased", "role": "work"}, '
          '{"slot": "work/code_2", "repo": "code", "session": "t1", "state": "leased", "role": "work"}], "tasks": [{"name": "t1"}]}')
MARKERS = ("rebase-merge", "rebase-apply", "MERGE_HEAD", "index.lock")
FINDING = ('{"id":"F-001","class":"implementation-defect","severity":"must-fix","authority":"티켓 §목표","evidence":"F-001 관측",'
           '"recommendation":"F-001 권고","fix_contract":{"location":"src/a.py:1","failure":"F-001 관측","design":"F-001 수정",'
           '"test":"F-001 회귀","command":"git --version","expected":"git version"},"design_change":false}')
DISPOSITION = ('\n```pm-review-disposition-v1\n{"version":1,"reviewer_role":"code-reviewer","reviewer_ordinal":3,"dispositions":'
               '[{"id":"F-001","decision":"accepted","reason":"PM accepted 근거","scope":"F-001 범위","prerequisite":""}]}\n```\n')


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


def read(path: Path) -> str:
    return path.read_bytes().decode("utf-8")


def architect_round() -> str:
    return (f"## 설계 (architect · {REVIEW_DAY})\n\n## 경계 실측\n- 측정\n\n## 불변식\n- 없음\n\n## 표면 상한\n- 없음\n\n"
            "## 테스트 전략\n- 없음\n\n검토 판정: 설계 통과\n")


def developer_round(path: str) -> str:
    return (f"## 구현 (developer · {REVIEW_DAY})\n\n## 변경 파일\n- `{path}`: 구현\n\n## 신규 테스트\n- 없음\n\n## 회귀\n"
            "- 커맨드: `echo`\n- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n")


def review_round(with_finding: bool) -> str:
    findings, mustfix, verdict, count = (FINDING, "- F-001", "반려", 1) if with_finding else ("", "- 없음", "통과", 0)
    return (f"## 리뷰 (code-reviewer · {REVIEW_DAY})\n\n## must-fix\n{mustfix}\n\n## 판정\n판정: {verdict} · finding {count}건\n\n"
            f"```pm-review-v1\n{{\"version\":3,\"findings\":[{findings}],\"confirmations\":[]}}\n```\n")


def fix_round(command: str) -> str:
    return (f"## 구현 보충 (developer · {REVIEW_DAY})\n\n## 변경 파일\n- `src/a.py`: fix\n\n## 신규 테스트\n- 1개\n\n## 회귀\n"
            "- 커맨드: `echo`\n- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n\n```pm-review-verify-v1\n"
            f"{{\"version\":1,\"verifications\":[{{\"id\":\"F-001\",\"machine_verifiable\":true,\"command\":\"{command}\","
            "\"expected\":\"git version\",\"before\":\"옛 값\",\"reason\":\"\"}]}\n```\n")


class Home:
    """한 쪽의 홈(`folder/proj`)."""

    def __init__(self, folder: Path, environment: dict[str, str]):
        self.folder = folder
        self.root = folder / "proj"
        self.board = self.root / ".project_manager" / "board"
        self.bare = self.root / ".repos" / "code.git"
        self.work = self.root / WORK_SLOT
        self.integration = self.root / INTEGRATION_SLOT
        self.environment = environment

    @property
    def tickets(self) -> Path:
        return self.board / "tickets"

    def git(self, cwd: Path, *args: str, check: bool = True) -> str:
        completed = subprocess.run(["git", "-C", str(cwd), "-c", f"core.hooksPath={self.folder / 'no-hooks'}", *args],
                                   capture_output=True, env=self.environment, stdin=subprocess.DEVNULL)
        if check and completed.returncode != 0:
            raise SystemExit(f"준비 git {args} rc={completed.returncode}: {completed.stderr.decode('utf-8', 'replace')}")
        return completed.stdout.decode("utf-8", "replace")

    def commit_all(self, cwd: Path, message: str) -> None:
        self.git(cwd, "add", "-A")
        self.git(cwd, "commit", "-qm", message)

    def commit_board(self, message: str) -> None:
        if self.git(self.board, "status", "--porcelain"):
            self.commit_all(self.board, message)
            self.git(self.board, "push", "-q")
        if self.git(self.root, "status", "--porcelain"):
            self.commit_all(self.root, f"board pointer: {message}")

    def spec(self, ticket: str) -> Path:
        for status in STATUS_DIRS:
            path = self.tickets / status / f"{ticket}-x.md"
            if path.exists():
                return path
        raise SystemExit(f"{ticket} 명세가 없다")

    def rounds(self, ticket: str) -> Path:
        return self.tickets / "rounds" / ticket

    def ticket(self, ticket: str, status: str, touches: list[str], dod_closed: bool = True) -> None:
        title = TITLES[ticket]
        mark = "x" if dod_closed else " "
        lines = "".join(f"\n- {touch}" for touch in touches)
        text = (f"---\nid: {ticket}\ntitle: {title}\nstatus: {status}\ncreated: '2026-12-01'\ncreated_by: t/{TASK}\n"
                f"claimed_by: t/{TASK}\nclaimed_at: '2026-12-01T00:00:00+00:00'\ncompleted_at: null\ntouches:{lines}\n"
                f"cluster: {CLUSTER}\ndesign: done\ntags: []\n---\n\n# {title}\n\n## 목표\n종결 시험용 티켓.\n\n## 설계\n해당 없음.\n\n"
                f"## 완료 조건 (Definition of Done)\n- [{mark}] 코드가 바뀌었다\n")
        for other in STATUS_DIRS:
            stale = self.tickets / other / f"{ticket}-x.md"
            if other != status and stale.exists():
                stale.unlink()
        write(self.tickets / status / f"{ticket}-x.md", text)

    def cluster_record(self, members: list[str], base: str | None, branch: str | None, status: str = "open") -> None:
        text = f"---\nid: {CLUSTER}\ntickets:\n" + "".join(f"- {member}\n" for member in members)
        text += (f"base_branch: {base}\n" if base else "") + (f"branch: {branch}\n" if branch else "") + f"status: {status}\n---\n"
        write(self.tickets / "clusters" / f"{CLUSTER}.md", text)

    def hook(self, git_dir: Path, name: str, body: str) -> None:
        path = git_dir / "hooks" / name
        write(path, f"#!/bin/sh\n{body}")
        path.chmod(0o755)


def make_home(folder: Path, environment: dict[str, str], tools: Path | None, finding: bool) -> Home:
    """홈 하나를 짓는다. `finding` 이면 T-0007 에 must-fix F-001 과 수정 라운드·처분이 있다."""
    home = Home(folder, environment)
    pm = home.root / ".project_manager"
    (pm / ".local").mkdir(parents=True)
    write(pm / "local.conf", "identity.user=t\n")
    engine_pin.write_engine_pin(home.root)
    if tools is not None:
        shutil.copytree(tools, pm / "tools", ignore=shutil.ignore_patterns("__pycache__"))
    for status in STATUS_DIRS:
        write(home.tickets / status / ".gitkeep", "")
    write(home.board / "areas.md", "# Area Registry\n\n| repo | git | base | verify |\n|---|---|---|---|\n| code | code.git | t1 | command: exit 0 |\n")
    home.git(home.board.parent, "init", "-q", "-b", "main", "board")
    home.commit_all(home.board, "board init")
    remote = folder / "board.git"
    home.git(folder, "init", "-q", "--bare", "-b", "main", str(remote))
    home.git(home.board, "remote", "add", "origin", str(remote))
    home.git(home.board, "push", "-q", "-u", "origin", "main")
    write(pm / "wiki" / "log" / "current.md", "# 로그\n")
    write(home.root / ".gitignore", HOME_IGNORE)
    home.git(folder, "init", "-q", "-b", "main", str(home.root))
    home.commit_all(home.root, "home seed")
    seed = folder / "seed"
    seed.mkdir()
    home.git(seed, "init", "-q", "-b", INTEGRATION)
    write(seed / "README.md", "fixture\n")
    home.commit_all(seed, "seed")
    home.git(folder, "init", "-q", "--bare", "-b", INTEGRATION, str(home.bare))
    home.git(seed, "push", "-q", str(home.bare), INTEGRATION)
    write(home.bare / "info" / "exclude", ".project_manager/\n")
    home.git(home.bare, "worktree", "add", "-q", str(home.integration), INTEGRATION)
    home.git(home.bare, "worktree", "add", "-q", "-b", CLUSTER_BRANCH, str(home.work), INTEGRATION)
    write(pm / ".local" / "worktree-leases.json", LEASES)
    home.ticket("T-0007", "claimed", ["src/a.py"])
    home.ticket("T-0008", "claimed", ["src/b.py"])
    home.cluster_record(["T-0007", "T-0008"], INTEGRATION, CLUSTER_BRANCH)
    for ticket, path in (("T-0007", "src/a.py"), ("T-0008", "src/b.py")):
        write(home.rounds(ticket) / "01-architect.md", architect_round())
        write(home.rounds(ticket) / "02-developer.md", developer_round(path))
        write(home.rounds(ticket) / "03-code-reviewer.md", review_round(finding and ticket == "T-0007"))
    if finding:
        write(home.rounds("T-0007") / "04-developer.md", fix_round(FIX_COMMAND))
        spec = home.spec("T-0007")
        write(spec, read(spec) + DISPOSITION)
    home.commit_board("tickets")
    write(home.work / "src" / "a.py", "A = 1\n")
    home.git(home.work, "add", "--", "src/a.py")
    home.git(home.work, "commit", "-qm", "T-0007 developer 산출")
    write(home.work / "src" / "b.py", "B = 2\n")
    write(home.integration / "other.txt", "x\n")
    home.commit_all(home.integration, "통합 브랜치 진행")
    return home


# ── 사례 꾸미기 ─────────────────────────────────────────────────────────

def nothing(_home: Home) -> None:
    pass


def all_discarded(home: Home) -> None:
    home.ticket("T-0007", "discarded", ["src/a.py"])
    home.ticket("T-0008", "discarded", ["src/b.py"])
    home.commit_board("discard")


def nothing_to_commit(home: Home) -> None:
    home.commit_all(home.work, "b 미리 커밋")


def stale_resolve(home: Home) -> None:
    path = home.rounds("T-0007") / "04-developer.md"
    write(path, read(path).replace(f'"command":"{FIX_COMMAND}"', f'"command":"{STALE_COMMAND}"'))
    home.commit_board("bye")


def fresh_resolve(home: Home) -> None:
    write(home.rounds("T-0007") / "04-developer.md", fix_round(FIX_COMMAND))
    home.commit_board("hi")


def set_verify(home: Home, value: str) -> None:
    areas = home.board / "areas.md"
    write(areas, re.sub(r"\| command: [^|]*\|", f"| {value} |", read(areas)))
    home.commit_board("verify")


def red_verify(home: Home) -> None:
    set_verify(home, "command: exit 3")


def green_verify(home: Home) -> None:
    set_verify(home, "command: exit 0")


def done_as_file(home: Home) -> None:
    done = home.tickets / "done"
    remove_tree(done)
    write(done, "not a folder\n")


def done_as_folder(home: Home) -> None:
    done = home.tickets / "done"
    done.unlink()
    write(done / ".gitkeep", "")


def index_lock_path(home: Home) -> Path:
    return Path(home.git(home.work, "rev-parse", "--absolute-git-dir").strip()) / "index.lock"


def stage_blocked(home: Home) -> None:
    home.ticket("T-0007", "claimed", ["src/a.py", "src/new_a.py"])
    home.commit_board("new file")
    write(home.work / "src" / "new_a.py", "N = 1\n")
    write(index_lock_path(home), "")


def stage_unblocked(home: Home) -> None:
    index_lock_path(home).unlink()


def commit_hook(home: Home) -> None:
    home.hook(home.bare, "pre-commit", "echo '주입: pre-commit 실패' >&2\nexit 1\n")


def drop_commit_hook(home: Home) -> None:
    (home.bare / "hooks" / "pre-commit").unlink()


def integration_conflict(home: Home) -> None:
    write(home.integration / "src" / "b.py", "B = 9\n")
    home.commit_all(home.integration, "같은 경로 다른 내용")


def merge_hook(home: Home) -> None:
    home.hook(home.bare, "pre-merge-commit", "echo '주입: pre-merge-commit 실패' >&2\nexit 1\n")


def board_hook(home: Home) -> None:
    home.hook(home.board / ".git", "commit-msg",
              "if grep -q 'C-rc board' \"$1\"; then echo '주입: board commit-msg 실패' >&2; exit 1; fi\nexit 0\n")


def drop_board_hook(home: Home) -> None:
    (home.board / ".git" / "hooks" / "commit-msg").unlink()


def home_hook(home: Home) -> None:
    home.hook(home.root / ".git", "commit-msg", "echo '주입: home commit-msg 실패' >&2\nexit 1\n")


def drop_home_hook(home: Home) -> None:
    (home.root / ".git" / "hooks" / "commit-msg").unlink()


def p_multi(home: Home) -> None:
    spec = home.spec("T-0007")
    write(spec, read(spec).replace("claimed_by: t/t1", "claimed_by: t/t2"))
    home.ticket("T-0008", "claimed", ["src/b.py"], dod_closed=False)
    home.commit_board("p_multi")
    home.git(home.integration, "checkout", "-q", "--detach")


def p_dirty_integration(home: Home) -> None:
    write(home.integration / "stray.txt", "s\n")


def p_two_holders(home: Home) -> None:
    home.git(home.bare, "worktree", "add", "-q", "-f", str(home.root / "work" / "dup_rc"), CLUSTER_BRANCH)


def p_wrong_branch(home: Home) -> None:
    home.git(home.work, "checkout", "-q", "-b", "dev/side")


def guard_slot(home: Home) -> None:
    for status in ("open", "claimed", "done"):
        write(home.work / ".project_manager" / "wiki" / "tickets" / status / ".gitkeep", "")
    # Rust 판 고정 확인은 `--home <슬롯>` 뿌리에서 저장소 가드보다 먼저 돈다(R6-07 7.3절). 가드 글을 맞대려고 그 자리에도 둔다.
    engine_pin.write_engine_pin(home.work)


def nogit_work(home: Home) -> None:
    (home.work / ".git").unlink()


def nogit_integration(home: Home) -> None:
    (home.integration / ".git").unlink()


FINISH = ["--cluster", CLUSTER, "--task", TASK]
DRY = [*FINISH, "--dry-run"]

# (이름, 처분 지적 홈인가, 꾸미기, 단계들, 판정 기대). 단계는 (꾸미기, 인자, 맞대는가, 진입 홈 "work" 면 슬롯).
# 판정 기대는 "같음" 또는 설명할 D 번호 규칙 이름(사례 선정의 기록일 뿐 판정은 규칙이 한다).
CASES = (
    ("실제 종결", False, nothing, [(nothing, FINISH, True)]),
    ("성공 뒤 다시 실행", False, nothing, [(nothing, FINISH, True), (nothing, FINISH, True)]),
    ("티켓 꼴 실제 종결", False, nothing, [(nothing, ["T-0008", "--task", TASK], True)]),
    ("처분만 남은 묶음", False, all_discarded, [(nothing, FINISH, True)]),
    ("커밋할 것 없는 dry-run", False, nothing_to_commit, [(nothing, DRY, True)]),
    ("커밋할 것 있는 dry-run", False, nothing, [(nothing, DRY, True)]),
    ("티켓 꼴 dry-run", False, nothing, [(nothing, ["T-0007", "--task", TASK, "--dry-run"], True)]),
    ("줄임 --dry", False, nothing, [(nothing, [*FINISH, "--dry"], True)]),
    ("1단계 실패 첫 실행", True, stale_resolve, [(nothing, FINISH, True)]),
    ("1단계 실패 같은 상태 다시", True, stale_resolve, [(nothing, FINISH, False), (nothing, FINISH, True)]),
    ("1단계 실패 고친 뒤 다시", True, stale_resolve, [(nothing, FINISH, False), (fresh_resolve, FINISH, True)]),
    ("2단계 실패 첫 실행", False, red_verify, [(nothing, FINISH, True)]),
    ("2단계 실패 고친 뒤 다시", False, red_verify, [(nothing, FINISH, False), (green_verify, FINISH, True)]),
    ("3단계 stage 실패 첫 실행", False, stage_blocked, [(nothing, FINISH, True)]),
    ("3단계 board 완료 실패 고친 뒤 다시", False, done_as_file, [(nothing, FINISH, False), (done_as_folder, FINISH, True)]),
    ("4단계 실패 첫 실행", False, commit_hook, [(nothing, FINISH, True)]),
    ("4단계 실패 고친 뒤 다시", False, commit_hook, [(nothing, FINISH, False), (drop_commit_hook, FINISH, True)]),
    ("7단계 board 실패 첫 실행", False, board_hook, [(nothing, FINISH, True)]),
    ("7단계 board 실패 고친 뒤 다시", False, board_hook, [(nothing, FINISH, False), (drop_board_hook, FINISH, True)]),
    ("7단계 PM 홈 실패 첫 실행", False, home_hook, [(nothing, FINISH, True)]),
    ("7단계 PM 홈 실패 고친 뒤 다시", False, home_hook, [(nothing, FINISH, False), (drop_home_hook, FINISH, True)]),
    ("3단계 board 완료 엔진 오류 첫 실행", False, done_as_file, [(nothing, FINISH, True)]),
    ("3단계 stage 실패 다시 실행", False, stage_blocked, [(nothing, FINISH, False), (stage_unblocked, FINISH, True)]),
    ("5단계 재배치 충돌", False, integration_conflict, [(nothing, FINISH, True)]),
    ("6단계 머지 훅 실패", False, merge_hook, [(nothing, FINISH, True)]),
    ("선검사 여러 사유", False, p_multi, [(nothing, FINISH, True)]),
    ("선검사 통합 트리 남은 변경", False, p_dirty_integration, [(nothing, FINISH, True)]),
    ("선검사 작업 트리 둘", False, p_two_holders, [(nothing, FINISH, True)]),
    ("선검사 작업 트리 없음", False, p_wrong_branch, [(nothing, FINISH, True)]),
    ("부적합 task 경로 구분자", False, nothing, [(nothing, ["--cluster", CLUSTER, "--task", "../x"], True)]),
    ("부적합 task 슬롯 꼴", False, nothing, [(nothing, ["--cluster", CLUSTER, "--task", "code_1"], True)]),
    ("없는 묶음", False, nothing, [(nothing, ["--cluster", "C-nope", "--task", TASK], True)]),
    ("없는 티켓", False, nothing, [(nothing, ["T-0999", "--task", TASK], True)]),
    ("--task 없음", False, nothing, [(nothing, ["--cluster", CLUSTER], True)]),
    ("대상 둘", False, nothing, [(nothing, ["T-0007", *FINISH], True)]),
    ("대상 없음", False, nothing, [(nothing, ["--task", TASK], True)]),
    ("--no-pytest", False, nothing, [(nothing, [*FINISH, "--no-pytest"], True)]),
    ("모르는 인자", False, nothing, [(nothing, [*FINISH, "--bogus"], True)]),
    ("--section", False, nothing, [(nothing, [*FINISH, "--section", "x"], True)]),
    ("--reconcile-integrated", False, nothing, [(nothing, [*FINISH, "--reconcile-integrated"], True)]),
    ("--repo --slot", False, nothing, [(nothing, [*FINISH, "--repo", "code", "--slot", "1"], True)]),
    ("묶음 이름만", False, nothing, [(nothing, ["--cluster", "rc", "--task", TASK, "--dry-run"], True)]),
    ("--help", False, nothing, [(nothing, ["--help"], True)]),
    ("틀린 저장소", False, guard_slot, [(nothing, FINISH, True, "work")]),
    (".git 없는 작업 트리", False, nogit_work, [(nothing, FINISH, True)]),
    (".git 없는 통합 트리", False, nogit_integration, [(nothing, FINISH, True)]),
)


# ── 끝 상태 ─────────────────────────────────────────────────────────────

def commits_since(home: Home, repo: Path, before: dict[str, str]) -> list[dict]:
    """실행 뒤 모든 ref 에서 닿고 실행 전 어느 ref 에서도 닿지 않는 새 커밋(위상 차례). 부모가 실행 전 커밋이면 해시, 새 커밋이면 번호."""
    old = [sha for sha in before.values()]
    args = ["rev-list", "--topo-order", "--reverse", "--all"] + [f"^{sha}" for sha in old]
    new = [line for line in home.git(repo, *args).splitlines() if line]
    commits = []
    for sha in new:
        raw = home.git(repo, "cat-file", "commit", sha)
        header, _, message = raw.partition("\n\n")
        parents = [line.split()[1] for line in header.splitlines() if line.startswith("parent ")]
        shown = [f"#{new.index(parent)}" if parent in new else parent for parent in parents]
        changes = home.git(repo, "diff-tree", "-r", "--root", "--name-status", "--no-renames", "--no-commit-id", sha)
        tree = header.splitlines()[0].split()[1]
        commits.append({"message": message, "parents": shown, "changes": changes, "tree": tree})
    return commits


def refs(home: Home, repo: Path) -> dict[str, str]:
    lines = home.git(repo, "for-each-ref", "--format=%(refname) %(objectname)").splitlines()
    return dict(line.split(" ", 1) for line in lines if line)


def git_dir(home: Home, tree: Path) -> Path | None:
    dot = tree / ".git"
    if not dot.exists():
        return None
    return Path(home.git(tree, "rev-parse", "--absolute-git-dir").strip())


def end_state(home: Home, before: dict) -> dict:
    """board 티켓·묶음 기록 바이트, log, 저장소마다 상태·index·진행 중 표지와 새 커밋 목록."""
    state = {"tickets": {}, "log": read(home.root / ".project_manager" / "wiki" / "log" / "current.md")}
    for path in sorted(home.tickets.rglob("*.md")):
        state["tickets"][path.relative_to(home.tickets).as_posix()] = read(path)
    repos = {"home": home.root, "board": home.board, "work": home.work, "integration": home.integration}
    for name, repo in repos.items():
        directory = git_dir(home, repo)
        if directory is None:
            state[f"{name} git"] = "없음"
            continue
        state[f"{name} status"] = home.git(repo, "status", "--porcelain", "-z", "--untracked-files=all")
        state[f"{name} index"] = home.git(repo, "diff", "--cached", "--name-status", "--no-renames", "-z")
        state[f"{name} markers"] = [marker for marker in MARKERS if (directory / marker).exists()]
        state[f"{name} head"] = home.git(repo, "symbolic-ref", "--quiet", "--short", "HEAD", check=False).strip()
    for name, repo in (("home", home.root), ("board", home.board), ("code", home.bare)):
        state[f"{name} commits"] = commits_since(home, repo, before[name])
        if name != "code":
            for commit in state[f"{name} commits"]:
                commit.pop("tree")
    return state


def start_refs(home: Home) -> dict:
    return {"home": refs(home, home.root), "board": refs(home, home.board), "code": refs(home, home.bare)}


# ── 돌리기 ──────────────────────────────────────────────────────────────

def normalize(text: str, home: Home) -> str:
    for shown in (str(home.folder), home.folder.as_posix()):
        text = text.replace(shown, "{W}")
    return text


def run_side(folder: Path, side: str, case: tuple, tools: Path, rust_pm: Path, environment: dict[str, str]) -> dict:
    """한 쪽에서 사례를 돌려 단계마다의 (종료 코드, 표준 출력, 표준 오류)와 시작·끝 상태를 모은다."""
    _name, finding, prepare, steps = case
    home = make_home(folder, environment, tools if side == "py" else None, finding)
    prepare(home)
    before = start_refs(home)
    start = end_state(home, before)
    runs = []
    for step in steps:
        fix, args, compared = step[:3]
        place = home.work if len(step) > 3 else home.root
        fix(home)
        if side == "py":
            if len(step) > 3:
                shutil.copytree(tools, place / ".project_manager" / "tools", ignore=shutil.ignore_patterns("__pycache__"))
            argv = [sys.executable, "-B", str(place / ".project_manager" / "tools" / "ticket_finish.py"), *args]
        else:
            argv = [str(rust_pm), "--home", str(place), "finish", *args]
        completed = subprocess.run(argv, cwd=place, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
        if compared:
            runs.append({"argv": args, "rc": completed.returncode,
                         "out": normalize(completed.stdout.decode("utf-8", "replace"), home),
                         "err": normalize(completed.stderr.decode("utf-8", "replace"), home)})
    end = end_state(home, before)
    return {"runs": runs, "start": json.loads(normalize(json.dumps(start, ensure_ascii=False), home)),
            "end": json.loads(normalize(json.dumps(end, ensure_ascii=False), home))}


def case_environment(environment: dict[str, str]) -> dict[str, str]:
    merged = dict(environment)
    merged.update(FIXED_GIT)
    return merged


def compare_close(work: Path, tools: Path, rust_pm: Path, environment: dict[str, str], explain, row_for) -> int:
    """사례마다 두 판을 따로 지은 홈에서 돌려 `explain(python, rust)` 로 판정하고 `row_for(이름, 판정, 규칙, 다른 것, 출력 넷)` 을
    부른다. 사례 수를 돌려준다."""
    if not rust_pm.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {rust_pm}")
    base = work / "close"
    env = case_environment(environment)
    for index, case in enumerate(CASES):
        sides = {}
        for side in ("py", "rs"):
            folder = base / f"{index:02d}-{side}"
            folder.mkdir(parents=True)
            sides[side] = run_side(folder, side, case, tools, rust_pm, env)
        verdict, applied, detail = explain(sides["py"], sides["rs"])
        python_text = json.dumps(sides["py"], ensure_ascii=False, indent=1, sort_keys=True)
        rust_text = json.dumps(sides["rs"], ensure_ascii=False, indent=1, sort_keys=True)
        row_for(case[0], verdict, applied, detail, (python_text.encode("utf-8"), b"", rust_text.encode("utf-8"), b""))
    return len(CASES)
