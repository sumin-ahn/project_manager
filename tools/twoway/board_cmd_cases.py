"""두 판 대조의 쓰는 명령 사례 — 명령 드라이버(`board_cmd_drive.py`, Rust 예제 `pm_drive`)로 상태를 바꾸는 명령을 돌린다.

두 갈래다.

- 시나리오: 생성 홈(과 그 원격)을 tar 로 떠 두고 판마다 같은 절대 경로에 되놓은 뒤 단계들을 차례로 돈다. 단계마다 종료 코드,
  표준 출력, 표준 오류(`judge` 의 규칙 적용), 홈 파일 트리 바이트(`.git`·`__pycache__`·`.local/*.lock` 제외), board git 의
  `log --format=%H %T %s` 와 `for-each-ref`, bare 원격의 참조를 맞댄다. 끝나면 떠 둔 홈을 다시 되놓는다.
- board git 동기 사례(38개): 사례마다 같은 절차로 PM 홈 꼴의 최소 홈 두 벌(Python 쪽, Rust 쪽)을 만들고 같은 명령
  (`claim T-0001 --task t1`, `block T-0002 --reason r --task t1`, `list --all`)을 돌린다. 출력은 홈 경로를 `{홈}` 으로 바꾼 뒤
  비교하고 끝 상태(board HEAD, `status --porcelain`, rebase 진행, bare 의 `refs/heads/main`, 상태 폴더별 티켓 이름, 루트 파일,
  홈 파일 트리 바이트)를 비교한다.

시각은 드라이버의 고정 시각(`PM_DRIVE_NOW`), 커밋은 고정 이름·시각(`FIXED_IDENTITY`)이라 두 판의 바이트와 커밋 해시가 같다.
원격은 언제나 작업 폴더 안 bare 저장소다.
"""
import hashlib
import engine_pin
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
from pathlib import Path

import rules

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
ENGINE_TOOLS = REPO_ROOT / ".project_manager" / "tools"
PYTHON_DRIVER = TWOWAY_DIR / "board_cmd_drive.py"
EXECUTABLE_SUFFIX = ".exe" if os.name == "nt" else ""
RUST_DRIVER = REPO_ROOT / "target" / "release" / "examples" / f"pm_drive{EXECUTABLE_SUFFIX}"
HOME_MARK = "{홈}"
SIDES = ("py", "rs")
STATUS_DIRS = ("open", "claimed", "blocked", "done", "discarded")
ROOT_FILES = (".gitattributes", ".gitignore")
FIXED_NOW = "2026-12-10T00:00:00+00:00"
NOW_VARIABLE = "PM_DRIVE_NOW"
TIMEOUT_AT_VARIABLE = "PM_DRIVE_TIMEOUT_AT"
FIXED_IDENTITY = {
    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
    "GIT_AUTHOR_DATE": "2026-12-10T00:00:00+0000", "GIT_COMMITTER_DATE": "2026-12-10T00:00:00+0000",
}
TASK = "t1"
LEASES = {"leases": [{"slot": "work/code_1", "repo": "code", "session": TASK, "state": "leased", "role": "work"}]}
TICKET_TEXT = ("---\nid: {tid}\ntitle: {title}\nstatus: open\nclaimed_by: null\nclaimed_at: null\n---\n\n"
               "# {tid} — {title}\n\n## 목표\nx\n")
GROUP_REMOTE = "원격이 있는 홈"
GROUP_NO_REMOTE = "원격 없는 홈"
GROUP_INLINE = "인라인 홈"
GROUP_FRESHNESS = "받기 줄"
GROUP_TIMEOUT = "시간 초과·실패 안내"
TIMEOUT_AT_OPTION = "timeout_at"
SKIPPED_PARTS = {".git", "__pycache__"}
# 되놓은 묶음의 git `FETCH_HEAD` 수정 시각. board 받기 줄은 그 시각이 60초 창 안이면 받기를 건너뛰므로, 떠 둔 시각 그대로 두면
# 두 판이 차례로 도는 사이 창을 넘겨 한 판만 받기를 시도한다. 창 밖의 같은 옛 시각(2000-01-01T00:00:00Z)으로 맞춰 두 판이
# 같은 조건(받기 시도)에서 돈다.
RESTORED_FETCH_HEAD_TIME = 946684800
FETCH_HEAD_NAME = "FETCH_HEAD"


# ── 공용 ────────────────────────────────────────────────────────────────

def driven_environment(environment: dict) -> dict:
    return dict(environment, **FIXED_IDENTITY, **{NOW_VARIABLE: FIXED_NOW})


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


def driver_argv(side: str, tools: Path, home: Path, args: list) -> list:
    if side == "py":
        return [sys.executable, str(PYTHON_DRIVER), str(tools), str(home), "--", *args]
    return [str(RUST_DRIVER), "--", "board", *args]


def drive(side: str, tools: Path, home: Path, args: list, environment: dict, cwd: Path | None = None,
          extra: dict | None = None) -> subprocess.CompletedProcess:
    env = driven_environment(environment)
    env.update(extra or {})
    return subprocess.run(driver_argv(side, tools, home, args), cwd=cwd or home, env=env, capture_output=True,
                          stdin=subprocess.DEVNULL)


def tree_digest(root: Path) -> dict:
    """파일마다 sha256 — `.git`·`__pycache__` 와 `.project_manager/.local/*.lock` 은 뺀다."""
    found = {}
    for folder, directories, files in os.walk(root):
        directories[:] = sorted(d for d in directories if d not in SKIPPED_PARTS)
        for name in files:
            if name in SKIPPED_PARTS:
                continue
            path = Path(folder) / name
            relative = path.relative_to(root).as_posix()
            if relative.startswith(".project_manager/.local/") and relative.endswith(".lock"):
                continue
            found[relative] = hashlib.sha256(path.read_bytes()).hexdigest()
    return found


def board_folder(home: Path) -> Path:
    board = home / ".project_manager" / "board"
    return board if (board / "tickets").is_dir() else home / ".project_manager" / "wiki"


def git_state(env: dict, folder: Path) -> list:
    if not (folder / ".git").exists():
        return []
    log = git(env, folder, "log", "--all", "--format=%H %T %s", check=False).stdout.decode("utf-8", "replace")
    refs = git(env, folder, "for-each-ref", "--format=%(refname) %(objectname)").stdout.decode("utf-8", "replace")
    return [log, refs]


def bare_refs(env: dict, bare: Path) -> str:
    return git(env, bare, "for-each-ref", "--format=%(refname) %(objectname)").stdout.decode("utf-8", "replace")


def remove_tree(path: Path) -> None:
    def make_writable_and_retry(function, target, _error):
        os.chmod(target, stat.S_IWRITE)
        function(target)

    if not path.exists():
        return
    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=make_writable_and_retry)
    else:
        shutil.rmtree(path, onerror=make_writable_and_retry)


def mask(completed: subprocess.CompletedProcess, home: Path) -> subprocess.CompletedProcess:
    # 홈 경로는 그대로 나오거나, 시간 초과 글의 git argv repr 안에서 역슬래시가 겹친 꼴로 나온다(Windows).
    forms = [repr(str(home))[1:-1], str(home)]

    def masked(data: bytes) -> bytes:
        for form in forms:
            data = data.replace(form.encode("utf-8"), HOME_MARK.encode("utf-8"))
        return data
    return subprocess.CompletedProcess(completed.args, completed.returncode, masked(completed.stdout),
                                       masked(completed.stderr))


# ── 시나리오 ────────────────────────────────────────────────────────────

class Bundle:
    """홈 묶음(홈과 그 원격들)을 tar 로 떠 두고 같은 절대 경로에 되놓는다."""

    def __init__(self, work: Path, name: str, places: list[Path]):
        self.work = work
        # 되놓을 때는 묶음 자리 전부를 지운다(뜰 때 없던 자리 — 시나리오가 만든 연결 작업 폴더 — 도 지운다).
        self.places = places
        self.archive = work / f"bundle-{name}.tar"
        with tarfile.open(self.archive, "w") as archive:
            for place in [place for place in places if place.exists()]:
                archive.add(place, arcname=place.relative_to(work).as_posix())

    def restore(self) -> None:
        for place in self.places:
            remove_tree(place)
        with tarfile.open(self.archive) as archive:
            if sys.version_info >= (3, 12):
                archive.extractall(self.work, filter="fully_trusted")
            else:
                archive.extractall(self.work)
        for place in [place for place in self.places if place.is_dir()]:
            for fetch_head in place.rglob(FETCH_HEAD_NAME):
                os.utime(fetch_head, (RESTORED_FETCH_HEAD_TIME, RESTORED_FETCH_HEAD_TIME))

    def discard(self) -> None:
        self.archive.unlink()


def board_hooks(env: dict, home: Path) -> Path:
    board = board_folder(home)
    relative = git(env, board, "rev-parse", "--git-path", "hooks").stdout.decode().strip()
    hooks = Path(relative) if Path(relative).is_absolute() else board / relative
    hooks.mkdir(parents=True, exist_ok=True)
    return hooks


def apply_action(action: list, home: Path, bares: list[Path], env: dict) -> None:
    kind, *rest = action
    if kind == "write":
        write(home / rest[0], rest[1])
    elif kind == "append":
        path = home / rest[0]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes((path.read_bytes() if path.exists() else b"") + rest[1].encode("utf-8"))
    elif kind in ("replace", "glob-replace"):
        paths = sorted(home.glob(rest[0])) if kind == "glob-replace" else [home / rest[0]]
        if len(paths) != 1:
            raise RuntimeError(f"준비 대상이 하나가 아니다: {rest[0]} → {paths}")
        text = paths[0].read_bytes().decode("utf-8")
        if rest[1] not in text:
            raise RuntimeError(f"준비 대상 글이 없다: {paths[0]}: {rest[1]!r}")
        paths[0].write_bytes(text.replace(rest[1], rest[2], 1).encode("utf-8"))
    elif kind == "prepend-hex":
        path = home / rest[0]
        path.write_bytes(bytes.fromhex(rest[1]) + path.read_bytes())
    elif kind == "board-git":
        git(env, board_folder(home), *rest)
    elif kind == "home-git":
        git(env, home, *rest)
    elif kind == "board-hook":
        hook(board_hooks(env, home), rest[0], rest[1])
    elif kind == "remote-hook":
        hook(bares[0] / "hooks", rest[0], rest[1])
    else:
        raise RuntimeError(f"모르는 준비: {kind}")


def snapshot(home: Path, bares: list[Path], env: dict) -> dict:
    return {"tree": tree_digest(home), "board_git": git_state(env, board_folder(home)),
            "remotes": [bare_refs(env, bare) for bare in bares]}


def snapshot_difference(python: dict, rust: dict) -> str | None:
    if python == rust:
        return None
    parts = []
    if python["tree"] != rust["tree"]:
        keys = sorted(k for k in set(python["tree"]) | set(rust["tree"]) if python["tree"].get(k) != rust["tree"].get(k))
        parts.append(f"트리 다름 {keys[:8]}")
    if python["board_git"] != rust["board_git"]:
        parts.append("board git 커밋·참조 다름")
    if python["remotes"] != rust["remotes"]:
        parts.append("원격 참조 다름")
    return "; ".join(parts)


def judge_state(row: dict, step: dict, python_state: dict, rust_state: dict) -> None:
    """끝 상태 판정 — 다르면 설명 안 된 차이. 단 단계가 끝 상태 규칙을 갖고, 다름이 board git 커밋뿐(작업 트리·원격 같음)이면
    그 규칙의 알려진 차이다(출력 판정이 이미 설명 안 된 차이면 그대로 둔다)."""
    difference = snapshot_difference(python_state, rust_state)
    if not difference:
        return
    commit_only = python_state["tree"] == rust_state["tree"] and python_state["remotes"] == rust_state["remotes"]
    if step.get("known_state") and commit_only and row["verdict"] != "설명 안 된 차이":
        row.update(verdict="알려진 차이", rules=[*row.get("rules", []), step["known_state"]])
    else:
        row.update(verdict="설명 안 된 차이", detail=difference)


def run_scenario(home_name: str, scenario: str, steps: list[dict], bundle: Bundle, home: Path, bares: list[Path],
                 environment: dict, judge, add_row) -> int:
    """시나리오 하나를 두 판으로 돌려 단계마다 행을 더한다. 단계 수를 돌려준다."""
    tools = home / ".project_manager" / "tools"
    results = {}
    env = dict(environment, **FIXED_IDENTITY)
    for side in SIDES:
        bundle.restore()
        rows = []
        for step in steps:
            for action in step.get("before", []):
                apply_action(action, home, bares, env)
            place = home / step["at"] if "at" in step else home
            extra = dict(step.get("env", {}))
            if step.get(TIMEOUT_AT_OPTION):
                extra[TIMEOUT_AT_VARIABLE] = step[TIMEOUT_AT_OPTION]
            completed = drive(side, tools, place, step["argv"], environment, cwd=place, extra=extra)
            if step["argv"][:1] == [REFRESH_SUBCOMMAND]:
                lint = drive(side, tools, place, ["lint"], environment, cwd=place)
                adjust = rules.refresh_count_adjust(lint.stdout) if side == "rs" else rules.legacy_guidance_count(lint.stdout)
                completed = refresh_unported_key(completed, adjust)
            rows.append((completed, snapshot(home, bares, env)))
        results[side] = rows
    bundle.restore()
    for step, (python, python_state), (rust, rust_state) in zip(steps, results["py"], results["rs"]):
        row = {"home": home_name, "case": f"{scenario}: {step['label']}", "rc": [python.returncode, rust.returncode]}
        judge(row, python, rust)
        adjusted = getattr(rust, "unported_key_adjusted", False) or getattr(python, "unported_key_adjusted", False)
        if adjusted and row["verdict"] == "같음":
            row.update(verdict="알려진 차이", rules=[rules.RULE_UNPORTED_KEY])
        elif adjusted and row["verdict"] == "알려진 차이":
            row["rules"] = [name for name in rules.RULE_NAMES if name in {*row["rules"], rules.RULE_UNPORTED_KEY}]
        judge_state(row, step, python_state, rust_state)
        add_row(row, (python.stdout, python.stderr, rust.stdout, rust.stderr))
    return len(steps)


REFRESH_SUBCOMMAND = "refresh"
_REFRESH_COUNT_RE = re.compile(rb"^\xe2\x9a\xa0\xef\xb8\x8f  (\d+) lint issue\(s\) \xe2\x80\x94 run `board\.py lint` for detail\n", re.M)


def refresh_unported_key(completed: subprocess.CompletedProcess, adjust: int) -> subprocess.CompletedProcess:
    """옮기지 않는 키의 `refresh` 갈래 — 건수 줄에서 `adjust` 를 뺀다(0 이면 줄을 뺀다). Rust 쪽은 같은 상태에서 돈 Rust `lint` 의 모르는
    키 줄이 옮기지 않는 키뿐일 때 1(그 finding 이 Python 에는 없다, `rules.refresh_count_adjust`), Python 쪽은 같은 상태에서 돈 Python
    `lint` 의 구표기 안내 줄 수(그 finding 이 Rust 에는 없다, `rules.legacy_guidance_count`).

    맞춘 실행 결과에는 `unported_key_adjusted` 표시를 붙여 판정 행에 규칙 이름을 남긴다."""
    found = _REFRESH_COUNT_RE.search(completed.stderr)
    if not adjust or found is None:
        return completed
    count = int(found.group(1)) - adjust
    line = f"⚠️  {count} lint issue(s) — run `board.py lint` for detail\n".encode("utf-8") if count > 0 else b""
    adjusted = subprocess.CompletedProcess(completed.args, completed.returncode, completed.stdout,
                                           completed.stderr[:found.start()] + line + completed.stderr[found.end():])
    adjusted.unported_key_adjusted = True
    return adjusted


def run_mixed_scenario(home_name: str, scenario: str, steps: list[dict], bundle: Bundle, home: Path, bares: list[Path],
                       environment: dict, judge, add_row, switch_at: int, first: str) -> int:
    """섞인 시나리오 — Python 만으로 돈 결과를 기준으로, `switch_at` 단계 앞은 `first` 판, 그 뒤는 다른 판으로 돈 결과를 단계마다
    맞댄다(같은 홈에서 두 판이 서로의 결과를 이어 받는가). 단계 수를 돌려준다."""
    tools = home / ".project_manager" / "tools"
    other = "rs" if first == "py" else "py"
    plans = {"base": ["py"] * len(steps), "mixed": [first if index < switch_at else other for index in range(len(steps))]}
    results = {}
    env = dict(environment, **FIXED_IDENTITY)
    for key, sides in plans.items():
        bundle.restore()
        rows = []
        for one, side in zip(steps, sides):
            for action in one.get("before", []):
                apply_action(action, home, bares, env)
            completed = drive(side, tools, home, one["argv"], environment, cwd=home, extra=one.get("env"))
            rows.append((completed, snapshot(home, bares, env)))
        results[key] = rows
    bundle.restore()
    for index, (one, (base, base_state), (mixed, mixed_state)) in enumerate(zip(steps, results["base"], results["mixed"])):
        side = plans["mixed"][index]
        row = {"home": home_name, "case": f"{scenario}({first}→{other} @{switch_at}): {one['label']} [{side}]",
               "rc": [base.returncode, mixed.returncode]}
        judge(row, base, mixed)
        judge_state(row, one, base_state, mixed_state)
        add_row(row, (base.stdout, base.stderr, mixed.stdout, mixed.stderr))
    return len(steps)


def step(label: str, *argv: str, before: list | None = None, env: dict | None = None, at: str | None = None,
         timeout_at: str | None = None, known_state: str | None = None) -> dict:
    found = {"label": label, "argv": list(argv)}
    if known_state:
        found["known_state"] = known_state
    if before:
        found["before"] = before
    if env:
        found["env"] = env
    if at:
        found["at"] = at
    if timeout_at:
        found[TIMEOUT_AT_OPTION] = timeout_at
    return found


def tickets_rel(home: Path) -> str:
    return board_folder(home).relative_to(home).as_posix() + "/tickets"


LOG_RELATIVE = ".project_manager/wiki/log/current.md"
A_DOD_OPEN = ("- [ ] 핵심 산출물 (파일, 동작)\n- [ ] 단위 테스트 추가 (회귀 깨지지 않음)\n"
              "- [ ] `.project_manager/wiki/status.md` 갱신 (해당 모듈 행)\n"
              "- [ ] (해당 시) `.project_manager/wiki/log/current.md` append\n")
B_DOD_OPEN = "- [ ] 상태가 보인다\n"


def scenario_one(home: Path, cluster: str, dod_open: str) -> list[dict]:
    t = tickets_rel(home)
    dod_done = dod_open.replace("- [ ]", "- [x]")
    return [
        step("claim", "claim", "T-0006", "--task", TASK),
        step("tier", "tier", "T-0006", "normal"),
        step("design", "design", "T-0006", "n/a"),
        step("block", "block", "T-0006", "--reason", "  막힘 사유 ", "--task", TASK),
        step("unblock", "unblock", "T-0006", "--task", TASK),
        step("unclaim", "unclaim", "T-0006", "--task", TASK),
        step("claim 다시", "claim", "T-0006", "--task", TASK),
        step("complete 묶음 연결 없음", "complete", "T-0006", "--task", TASK, "--allow-untested"),
        step("complete 묶음 기록 open", "complete", "T-0006", "--task", TASK, "--tests-pass", "--cluster-close", cluster),
        step("complete 완료 조건 미체크", "complete", "T-0006", "--task", TASK, "--tests-pass", "--cluster-close", cluster,
             before=[["replace", f"{t}/clusters/{cluster}.md", "status: open", "status: closing"]]),
        step("complete 성공", "complete", "T-0006", "--task", TASK, "--tests-pass", "--cluster-close", cluster,
             before=[["glob-replace", f"{t}/claimed/T-0006-*.md", dod_open, dod_done],
                     ["append", LOG_RELATIVE, "\n## [2026-12-10] ticket | T-0006 끝\n"]]),
        step("list --all --status all", "list", "--all", "--status", "all"),
    ]


def scenario_two(home: Path) -> list[dict]:
    t = tickets_rel(home)
    old = ("---\nid: T-0007\ntitle: 옛 티켓\nstatus: done\ncreated: '2026-01-01'\nclaimed_by: a/b\n"
           "claimed_at: '2026-01-01T00:00:00+00:00'\ncompleted_at: '2026-01-02T00:00:00+00:00'\n"
           "depends_on: []\ntouches: []\ntags: []\n---\n\n# T-0007 — 옛 티켓\n")
    return [
        step("discard merged", "discard", "T-0001", "merged", "--reason", "T-0006 에 합침", "--task", TASK),
        step("reopen", "reopen", "T-0001", "--reason", "잘못 닫음"),
        step("discard dropped", "discard", "T-0001", "dropped", "--reason", " 취소 ", "--task", TASK),
        step("reopen 다시", "reopen", "T-0001", "--reason", "다시 연다"),
        step("discard 남의 claim", "discard", "T-0002", "dropped", "--reason", "x", "--task", "other"),
        step("discard 내 claim", "discard", "T-0004", "dropped", "--reason", "내 것 버림", "--task", TASK),
        step("reopen 옛 티켓(묶음 기록 없음)", "reopen", "T-0007", "--reason", "옛 티켓 복구",
             before=[["write", f"{t}/done/T-0007-old.md", old]]),
        step("list --all --status all", "list", "--all", "--status", "all"),
        step("refresh", "refresh"),
    ]


def scenario_three() -> list[dict]:
    return [
        step("tier", "tier", "T-0006", "normal", before=[["board-git", "remote", "remove", "origin"]]),
        step("design", "design", "T-0006", "n/a"),
        step("block", "block", "T-0006", "--reason", "r", "--task", TASK),
        step("unblock", "unblock", "T-0006", "--task", TASK),
        step("unclaim", "unclaim", "T-0004", "--task", TASK),
        step("discard", "discard", "T-0001", "dropped", "--reason", "r", "--task", TASK),
        step("reopen", "reopen", "T-0001", "--reason", "r"),
        step("list --all", "list", "--all"),
        step("show", "show", "T-0001"),
    ]


def scenario_four() -> list[dict]:
    return [
        step("unclaim --takeover task 없음", "unclaim", "T-0002", "--takeover", "--reason", "x"),
        step("unclaim --takeover 사유 없음", "unclaim", "T-0002", "--takeover", "--task", TASK),
        step("unclaim --takeover", "unclaim", "T-0002", "--takeover", "--reason", "주인 없음", "--task", TASK),
        step("tier-signals", "tier-signals", "T-0004"),
        step("show", "show", "T-0002"),
        step("list", "list"),
        step("list --mine", "list", "--mine"),
        step("list --task t1", "list", "--task", TASK),
    ]


def scenario_five(home: Path, linked: str) -> list[dict]:
    t = tickets_rel(home)
    steps = [
        step("claim 이미 claimed", "claim", "T-0002", "--task", TASK),
        step("claim 없는 티켓", "claim", "T-0999", "--task", TASK),
        step("claim --task 없음", "claim", "T-0001"),
        step("claim --repo 만", "claim", "T-0001", "--repo", "code"),
        step("claim --slot 만", "claim", "T-0001", "--slot", "1"),
        step("claim --slot 0", "claim", "T-0001", "--task", TASK, "--repo", "code", "--slot", "0"),
        step("claim 예약 task 이름", "claim", "T-0001", "--task", "code_1"),
        step("claim 공백 task", "claim", "T-0001", "--task", "a b"),
        step("claim 대여 없는 task", "claim", "T-0001", "--task", "nobody"),
        step("claim 접두만 맞는 ID", "claim", "T-000", "--task", TASK),
        step("claim 설계 단계 미완", "claim", "T-0001", "--task", TASK,
             before=[["glob-replace", f"{t}/open/T-0001-*.md", "\ndesign: n/a\n", "\ndesign: required\n"]]),
        step("claim 의존 티켓 미완", "claim", "T-0006", "--task", TASK,
             before=[["glob-replace", f"{t}/open/T-0001-*.md", "\ndesign: required\n", "\ndesign: n/a\n"],
                     ["glob-replace", f"{t}/open/T-0006-*.md", "depends_on: []", "depends_on:\n- T-0003"]]),
        step("claim 없는 의존 티켓", "claim", "T-0006", "--task", TASK,
             before=[["glob-replace", f"{t}/open/T-0006-*.md", "- T-0003", "- T-0998"]]),
        step("tier 허용값 밖", "tier", "T-0001", "huge",
             before=[["glob-replace", f"{t}/open/T-0006-*.md", "depends_on:\n- T-0998", "depends_on: []"]]),
        step("design 값 오류", "design", "T-0001", "exempt"),
        step("discard 빈 사유", "discard", "T-0001", "merged", "--reason", " "),
        step("reopen 빈 사유", "reopen", "T-0005", "--reason", "  "),
        step("complete 소유자 아님", "complete", "T-0002", "--task", "other", "--allow-untested"),
        step("block 소유자 아님", "block", "T-0002", "--reason", "x", "--task", "other"),
        step("unblock 소유자 아님", "unblock", "T-0003", "--task", "other"),
        step("unclaim 소유자 아님", "unclaim", "T-0002", "--task", "other"),
        step("complete open 티켓", "complete", "T-0001", "--task", TASK),
        step("block blocked 티켓", "block", "T-0003", "--reason", "x", "--task", TASK),
        step("unblock open 티켓", "unblock", "T-0001", "--task", TASK),
        step("unclaim open 티켓", "unclaim", "T-0001", "--task", TASK),
        step("discard discarded 티켓", "discard", "T-0005", "dropped", "--reason", "x"),
        step("reopen open 티켓", "reopen", "T-0001", "--reason", "x"),
        step("tier blocked 티켓", "tier", "T-0003", "hard"),
        step("design blocked 티켓", "design", "T-0003", "done"),
    ]
    for command in (["complete"], ["block", "--reason", "x"], ["unclaim"], ["unblock"], ["discard", "dropped", "--reason", "x"],
                    ["reopen", "--reason", "x"], ["tier", "normal"], ["design", "done"], ["tier-signals"]):
        argv = [command[0], "T-0999", *command[1:]]
        steps.append(step(f"{command[0]} 없는 티켓", *argv))
    guarded = (["claim", "T-0001", "--task", TASK], ["complete", "T-0002", "--task", TASK], ["discard", "T-0001", "dropped",
               "--reason", "x"], ["reopen", "T-0005", "--reason", "x"], ["block", "T-0001", "--reason", "x"],
               ["unclaim", "T-0002", "--task", TASK], ["unblock", "T-0003"], ["tier", "T-0001", "normal"],
               ["design", "T-0001", "done"])
    first = [["home-git", "worktree", "add", "-q", "--detach", linked]]
    for index, argv in enumerate(guarded):
        steps.append(step(f"연결 작업 폴더 {argv[0]}", *argv, at=linked, before=first if index == 0 else None))
    return steps


def scenario_six(home: Path, cluster: str) -> list[dict]:
    t = tickets_rel(home)
    return [
        step("block 뒤 대시보드 TypeError", "block", "T-0001", "--reason", "r", "--task", TASK,
             before=[["glob-replace", f"{t}/open/T-0006-*.md", "depends_on: []", "depends_on: 5"]]),
        step("block 커밋 시간 초과", "block", "T-0006", "--reason", "r", "--task", TASK, timeout_at="commit@1",
             before=[["glob-replace", f"{t}/open/T-0006-*.md", "depends_on: 5", "depends_on: []"]]),
        step("claim 커밋 시간 초과", "claim", "T-0001", "--task", TASK, timeout_at="commit@1",
             before=[["board-git", "add", "-A"], ["board-git", "commit", "-q", "-m", "정리"]]),
        step("claim push 시간 초과", "claim", "T-0001", "--task", TASK, timeout_at="push@1"),
        step("complete 뒤 pre-commit 훅 거절", "complete", "T-0002", "--task", TASK, "--tests-pass", "--allow-missing-log",
             "--cluster-close", cluster,
             before=[["replace", f"{t}/clusters/{cluster}.md", "status: open", "status: closing"],
                     ["glob-replace", f"{t}/claimed/T-0002-*.md", B_DOD_OPEN, B_DOD_OPEN.replace("- [ ]", "- [x]")],
                     ["board-git", "add", "-A"], ["board-git", "commit", "-q", "-m", "준비"],
                     ["board-hook", "pre-commit", "exit 1"]]),
        step("discard 뒤 push 거절", "discard", "T-0004", "dropped", "--reason", "r", "--task", TASK,
             before=[["board-git", "add", "-A"], ["board-git", "-c", "core.hooksPath=/dev/null", "commit", "-q", "-m", "정리"],
                     ["remote-hook", "pre-receive", "echo '원격 규칙: 거절' >&2\nexit 1"]]),
        step("list --all --status all", "list", "--all", "--status", "all"),
    ]


def session_steps() -> list[tuple[str, list[dict]]]:
    found = []
    for label, env in (("변수 없음", {}), ("PM_SESSION_NAME=t1", {"PM_SESSION_NAME": TASK}),
                       ("PM_SESSION_NAME=other", {"PM_SESSION_NAME": "other"})):
        found.append((f"세션 환경 변수 {label}", [step("block T-0004", "block", "T-0004", "--reason", "r", env=env)]))
    return found


def s_reject_steps() -> list[dict]:
    return [step("block T-9002", "block", "T-9002", "--reason", "r", "--task", TASK),
            step("tier T-9002", "tier", "T-9002", "normal")]


# ── R2-10 시나리오(만들기·idea·접두·promote-scope) ─────────────────────

R210_FILLED_BODY = """
# {tid} — {title}

## 목표
두 판 대조 티켓.

## 인터페이스
`pm board promote`.

## 결정
설계대로 옮긴다. `board.py:3` 는 파일 이름만 적은 인용이다.

## 완료 조건 (Definition of Done)
- [ ] 상태가 보인다

## 참고
- ADR-0114

## 메모
"""


def r210_ticket_text(tid: str, title: str, status: str, cluster: str | None) -> str:
    cluster_line = f"cluster: {cluster}\n" if cluster else "cluster: null\n"
    return (f"---\nid: {tid}\ntitle: {title}\nstatus: {status}\ncreated: '2026-12-10'\ncreated_by: u/{TASK}\n"
            "claimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches:\n- a.py\n"
            f"estimate: large\ndesign: n/a\n{cluster_line}tags: []\n---\n" + R210_FILLED_BODY.format(tid=tid, title=title))


R210_CLUSTER_TEXT = ("---\nid: C-g7\ntickets:\n- T-0007\nbase_branch: main\nbranch: {branch}\nspike: null\n"
                     "budget:\n  architect: 1\n  developer_per_ticket: 1\n  code-reviewer: 1\n  fix: 1\nstatus: open\n---\n")


def areas_rel(home: Path) -> str:
    """등록부 자리 — board git 이면 board 뿌리, 인라인이면 `.project_manager/areas.md`(엔진이 읽는 자리)."""
    in_board = board_folder(home) / "areas.md"
    return (in_board if in_board.is_file() else home / ".project_manager" / "areas.md").relative_to(home).as_posix()


def r210_scenario_one(home: Path, drafts: bool) -> list[dict]:
    """시나리오 1 앞부분 — 발행 둘, (B 는 초안을 채우고 묶음 기록을 써서) 승격, 그 티켓 claim.

    B(board git)는 양식 그대로인 발행이 draft 라 먼저 승격 거절을 보고, 본문을 채우고 `C-g7` 묶음 기록(제품 브랜치 t1, 기준 main)을
    써 둔 뒤 승격한다. A 는 발행이 open 이라 승격이 "open/ 그대로" 다."""
    t = tickets_rel(home)
    steps = [
        step("new 제목 touches tag", "new", "제목", "--task", TASK, "--touches", "a.py,b.py", "--tag", "x,y"),
        step("new 큰 estimate large", "new", "큰", "--task", TASK, "--estimate", "large"),
        step("promote T-0008", "promote", "T-0008"),
    ]
    if drafts:
        steps.append(step("promote T-0008 채움(묶음 기록 C-g7)", "promote", "T-0008", before=[
            ["write", f"{t}/.drafts/T-0008-큰.md", r210_ticket_text("T-0008", "큰", "draft", "C-g7")],
            ["write", f"{t}/clusters/C-g7.md", R210_CLUSTER_TEXT.format(branch=TASK).replace("T-0007", "T-0008")],
        ]))
    claimed = "T-0008" if drafts else "T-0007"
    steps += [
        step(f"claim {claimed}", "claim", claimed, "--task", TASK),
        step("list --all --status all", "list", "--all", "--status", "all"),
    ]
    return steps


def r210_rejects(home: Path, drafts: bool) -> list[dict]:
    """시나리오 1 거절 — new 의 task 없음·설계 값·접두(승인 없음, 예약어, 형식)·등록 접두 둘, promote 의 없음·claimed·미충전·연결 없음."""
    t = tickets_rel(home)
    steps = [
        step("new --task 없음", "new", "제목"),
        step("new 설계 값 오류", "new", "제목", "--task", TASK, "--design", "exempt"),
        step("new 새 접두 승인 없음", "new", "제목", "--task", TASK, "--prefix", "abc"),
        step("new 새 접두 다른 승인", "new", "제목", "--task", TASK, "--prefix", "abc", "--user-ack", "ABC"),
        step("new 접두 예약어", "new", "제목", "--task", TASK, "--prefix", "none"),
        step("new 접두 형식", "new", "제목", "--task", TASK, "--prefix", "a-b"),
        step("new --repo 만", "new", "제목", "--repo", "code"),
        step("promote 없는 티켓", "promote", "T-0099"),
        step("promote claimed", "promote", "T-0002"),
        step("promote 접두만 맞는 ID", "promote", "T-000"),
    ]
    if drafts:
        steps += [
            step("new 초안", "new", "초안", "--task", TASK),
            step("promote 미충전", "promote", "T-0007"),
            step("promote 연결 없음", "promote", "T-0007", before=[
                ["write", f"{t}/.drafts/T-0007-초안.md", r210_ticket_text("T-0007", "초안", "draft", None)]]),
        ]
    steps.append(step("new 등록 접두 둘", "new", "제목", "--task", TASK, before=[
        ["append", areas_rel(home), "| p1 | p1 |  |  |  |  |  |  |\n| p2 | p2 |  |  |  |  |  |  |\n"]]))
    return steps


def r210_idea() -> list[dict]:
    steps = [
        step("idea new 하나", "idea", "new", "하나", "--tag", "x,y"),
        step("idea new 둘", "idea", "new", "둘"),
        step("idea list", "idea", "list"),
        step("idea list open x", "idea", "list", "--status", "open", "--tag", "x"),
        step("idea promote 0001", "idea", "promote", "0001"),
        step("idea kill 0002", "idea", "kill", "0002"),
        step("idea promote 0001 거절", "idea", "promote", "0001"),
        step("idea kill 9999", "idea", "kill", "9999"),
        step("idea list promoted", "idea", "list", "--status", "promoted"),
    ]
    odd = ".project_manager/wiki/ideas/open/0009-odd.md"
    for label, value in (("수", "123"), ("목록", "[a, b]"), ("매핑", "{a: 1}"), ("날짜", "2026-01-02")):
        steps.append(step(f"idea list 글 아닌 제목 {label}", "idea", "list",
                          before=[["write", odd, f"---\nid: 0009\ntitle: {value}\nstatus: open\n---\n"]]))
    return steps


def r210_prefix(home: Path) -> list[dict]:
    return [
        step("new 접두 abc 승인", "new", "에이 하나", "--task", TASK, "--prefix", "abc", "--user-ack", "abc"),
        step("new 접두 abc", "new", "에이 둘", "--task", TASK, "--prefix", "abc"),
        step("new 접두 def 승인", "new", "디 하나", "--task", TASK, "--prefix", "def", "--user-ack", "def"),
        step("prefix list", "prefix", "list"),
        step("delete 티켓 있는 접두", "prefix", "delete", "abc"),
        step("rename dry-run", "prefix", "rename", "abc", "xyz", "--dry-run"),
        step("rename 승인 없음", "prefix", "rename", "abc", "xyz"),
        step("rename 승인", "prefix", "rename", "abc", "xyz", "--user-ack", "xyz", before=[
            ["write", ".project_manager/wiki/log/r210-note.md", "참조 T-abc-001 와 [[T-abc-002]]\r\nT-def-001x 는 그대로\r\n"]]),
        step("merge def --into xyz", "prefix", "merge", "def", "--into", "xyz"),
        step("merge xyz --into none", "prefix", "merge", "xyz", "--into", "none"),
        step("reid T-0007 T-qq-201", "reid", "T-0007", "T-qq-201", "--task", TASK, "--user-ack", "qq"),
        step("strip qq", "prefix", "strip", "qq"),
        step("delete none", "prefix", "delete", "none"),
        step("reid 남의 claim", "reid", "T-0002", "T-0300", "--task", "other"),
        step("reid 같은 값", "reid", "T-0001", "T-0001"),
        step("reid OLD 없음", "reid", "T-0099", "T-0300"),
        step("merge 자기", "prefix", "merge", "abc", "--into", "ABC"),
        step("rename 충돌", "prefix", "rename", "none", "zz", "--user-ack", "zz", before=[
            ["write", f"{tickets_rel(home)}/open/T-zz-0001-x.md",
             "---\nid: T-zz-0001\ntitle: x\nstatus: open\n---\n\n# x\n"]]),
        step("prefix list 끝", "prefix", "list"),
        # 끝에 둔다 — board git 홈에서 Rust 만 커밋해 그 뒤 단계의 board git 커밋이 모두 갈린다.
        step("delete zzz dry-run", "prefix", "delete", "zzz", "--dry-run", before=[
            ["append", areas_rel(home), "| zrepo | zzz |  |  |  |  |  |  |\n"]]),
        step("delete zzz", "prefix", "delete", "zzz", known_state=rules.RULE_PREFIX_DELETE_COMMIT),
    ]


def r210_promote_scope() -> list[dict]:
    decision = ".project_manager/wiki/decisions/0001-r210.md"
    return [
        step("promote-scope --to fam", "promote-scope", decision, "--to", " fam ",
             before=[["write", decision, "---\nid: ADR-0001\ntitle: x\n---\n\n# x\n"]]),
        step("promote-scope 같은 값", "promote-scope", decision, "--to", "fam"),
        step("promote-scope 형식 오류", "promote-scope", decision, "--to", "a b"),
        step("promote-scope 대상 밖", "promote-scope", ".project_manager/wiki/log/current.md", "--to", "fam"),
        step("promote-scope 없는 파일", "promote-scope", ".project_manager/wiki/decisions/9999-none.md", "--to", "fam"),
        step("promote-scope shared", "promote-scope", decision, "--to", "shared"),
    ]


# ── board git 동기 사례(명령) ────────────────────────────────────────────

class Side:
    """사례 한 쪽의 PM 홈 꼴 최소 홈 — board, 대여 기록, 브랜치 위의 코드 슬롯, 홈 표지(`install.json`)."""

    def __init__(self, folder: Path, env: dict, *, root_files: bool = True, inline: bool = False):
        self.folder = folder
        folder.mkdir(parents=True)
        self.env = env
        self.home = folder / "home"
        self.inline = inline
        self.bare = folder / "remote.git"
        write(self.home / ".project_manager" / "install.json", "{}\n")
        engine_pin.write_engine_pin(self.home)
        write(self.home / ".project_manager" / ".local" / "worktree-leases.json", json.dumps(LEASES) + "\n")
        slot = self.home / "work" / "code_1"
        git(env, folder, "init", "-q", "-b", TASK, str(slot))
        git(env, slot, "commit", "-q", "--allow-empty", "-m", "init")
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
        tree = tree_digest(self.home)
        if self.inline:
            return ["inline", tickets, tree]
        paths = [git(self.env, self.board, "rev-parse", "--git-path", name).stdout.decode().strip()
                 for name in ("rebase-merge", "rebase-apply")]
        rebasing = any((self.board / path).exists() for path in paths)
        head = git(self.env, self.board, "rev-parse", "HEAD").stdout.decode().strip()
        status = git(self.env, self.board, "status", "--porcelain", "-z", "-uall").stdout.decode("utf-8", "replace")
        remote = git(self.env, self.bare, "rev-parse", "--verify", "-q", "refs/heads/main", check=False).stdout.decode().strip()
        return [head, status, rebasing, remote, tickets, roots, tree]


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


CLAIM = ("claim", "T-0001", "--task", TASK)
SYNC = ("block", "T-0002", "--reason", "r", "--task", TASK)
FRESHNESS = ("list", "--all")

# (묶음, 이름, 홈 만들기 인자, 준비, 명령 인자)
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
    (GROUP_REMOTE, "sync 성공", {}, nothing, SYNC),
    (GROUP_REMOTE, "sync push 거절", {}, reject_push, SYNC),
    (GROUP_REMOTE, "sync 원격 앞섬(따라잡기)", {},
     lambda s: s.other_commit(append_in_other("tickets/open/T-0001-a.md", "원격\n"), "remote edit"), SYNC),
    (GROUP_REMOTE, "sync 추적 dirty", {}, lambda s: write(s.board / "notes.md", "original\nmy edit\n"), SYNC),
    (GROUP_REMOTE, "sync detached", {}, lambda s: s.run("checkout", "-q", "--detach"), SYNC),
    (GROUP_REMOTE, "sync local commit 실패(pre-commit 훅)", {}, lambda s: hook(s.board_hooks(), "pre-commit", "exit 1"), SYNC),
    (GROUP_NO_REMOTE, "sync 추적 변경 없음", {}, lambda s: s.run("remote", "remove", "origin"), SYNC),
    (GROUP_NO_REMOTE, "sync 추적 변경 있음", {},
     lambda s: (s.run("remote", "remove", "origin"), write(s.board / "notes.md", "original\nmy edit\n")), SYNC),
    (GROUP_NO_REMOTE, "freshness", {}, lambda s: s.run("remote", "remove", "origin"), FRESHNESS),
    (GROUP_INLINE, "claim", {"inline": True}, nothing, CLAIM),
    (GROUP_INLINE, "sync", {"inline": True}, nothing, SYNC),
    (GROUP_TIMEOUT, "sync 보강 뒤 commit 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "commit@1"}, nothing, SYNC),
    (GROUP_TIMEOUT, "sync 보강 뒤 add 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "add@1"}, nothing, SYNC),
    (GROUP_TIMEOUT, "sync 보강 뒤 stage 대상 확인 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "ls-files -z@1"}, nothing,
     SYNC),
    (GROUP_TIMEOUT, "sync 커밋 뒤 HEAD 확인 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "rev-parse HEAD@2"}, nothing,
     SYNC),
    (GROUP_TIMEOUT, "sync 보강 중 시간 초과", {"root_files": False, TIMEOUT_AT_OPTION: "ls-files --error-unmatch@1"}, nothing,
     SYNC),
    (GROUP_TIMEOUT, "sync 루트 파일 있음 commit 시간 초과", {TIMEOUT_AT_OPTION: "commit@1"}, nothing, SYNC),
    (GROUP_TIMEOUT, "sync pull 시간 초과", {TIMEOUT_AT_OPTION: "pull@1"},
     lambda s: s.other_commit(append_in_other("tickets/open/T-0001-a.md", "원격\n"), "remote edit"), SYNC),
    (GROUP_TIMEOUT, "sync 보강 뒤 local commit 실패(pre-commit 훅)", {"root_files": False},
     lambda s: hook(s.board_hooks(), "pre-commit", "exit 1"), SYNC),
    (GROUP_TIMEOUT, "claim push 시간 초과", {TIMEOUT_AT_OPTION: "push@1"}, nothing, CLAIM),
    (GROUP_FRESHNESS, "freshness 원격 있음", {}, nothing, FRESHNESS),
    (GROUP_FRESHNESS, "freshness upstream 없음", {}, lambda s: s.run("branch", "--unset-upstream"), FRESHNESS),
    (GROUP_FRESHNESS, "freshness 닿지 않는 원격", {},
     lambda s: s.run("remote", "set-url", "origin", str(s.folder / "nowhere.git")), FRESHNESS),
]


def run_sync_case(folder: Path, environment: dict, options: dict, prepare, args: tuple) -> tuple:
    results = {}
    options = dict(options)
    timeout_at = options.pop(TIMEOUT_AT_OPTION, None)
    extra = {} if timeout_at is None else {TIMEOUT_AT_VARIABLE: timeout_at}
    env = dict(environment, **FIXED_IDENTITY)
    for side_name in SIDES:
        side = Side(folder / side_name, env, **options)
        prepare(side)
        completed = drive(side_name, ENGINE_TOOLS, side.home, list(args), environment, extra=extra)
        results[side_name] = (mask(completed, side.home), side.state())
    return results["py"], results["rs"]


def compare_sync_cases(work: Path, environment: dict, judge, add_row, home_name: str) -> int:
    """사례를 모두 돌려 행을 더하고 사례 수를 돌려준다. `judge(row, python, rust)` 는 출력 판정, `add_row(row, outputs)` 는 기록."""
    root = work / "board-sync"
    root.mkdir()
    for index, (group, name, options, prepare, args) in enumerate(CASES):
        (python, python_state), (rust, rust_state) = run_sync_case(root / f"{index:02d}", environment, options, prepare, args)
        row = {"home": home_name, "case": f"board git 동기: {group}: {name}", "rc": [python.returncode, rust.returncode]}
        judge(row, python, rust)
        if python_state != rust_state:
            row.update(verdict="설명 안 된 차이", detail="끝 상태 다름")
        add_row(row, (python.stdout, python.stderr, rust.stdout, rust.stderr))
    remove_tree(root)
    return len(CASES)


# ── 실제 홈 사본의 쓰는 명령 ─────────────────────────────────────────────

class UnsafeRealCopy(RuntimeError):
    """실제 홈 사본에서 쓰는 명령을 돌릴 안전 조건이 어긋났다."""


# 올리기·받기의 목적지를 원격 주소 밖에서 정하거나 다른 설정을 들여오는 키 — 있으면 멈춘다(값은 남기지 않는다).
_FORBIDDEN_CONFIG_KEY_RE = re.compile(r"^(include\..*|includeif\..*|remote\.pushdefault|branch\..*\.pushremote)$")
_URL_REWRITE_KEY_RE = re.compile(r"^url\..*\.(insteadof|pushinsteadof)$")
_REMOTE_ADDRESS_KEY_RE = re.compile(r"^remote\.(.+)\.(url|pushurl)$")
_BRANCH_REMOTE_KEY_RE = re.compile(r"^branch\..+\.remote$")


def shown_key(key: str) -> str:
    """멈춤 글에 적는 키 — `url.<주소>.insteadof`·`includeif.<조건>.path` 는 키 안에 주소·경로가 있으므로 그 칸을 `*` 로 적는다."""
    if _URL_REWRITE_KEY_RE.match(key):
        return "url.*." + key.rsplit(".", 1)[1]
    if key.startswith("includeif."):
        return "includeif.*." + key.rsplit(".", 1)[1]
    return key


def config_list(env: dict, config_file: Path) -> list[tuple[str, str]]:
    """설정 파일의 (키, 값) 전부 — include 로 들여온 것까지(`--includes`). 키는 git 이 소문자로 맞춘 꼴."""
    completed = subprocess.run(["git", "config", "--file", str(config_file), "--includes", "--null", "--list"], env=env,
                               capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise UnsafeRealCopy(f"설정을 읽지 못했다: {config_file}")
    entries = []
    for record in completed.stdout.decode("utf-8", "replace").split("\0"):
        if record:
            key, _, value = record.partition("\n")
            entries.append((key, value))
    return entries


def touched_repositories(home: Path) -> list[tuple[str, Path]]:
    """실제 홈 쓰기 단계가 git 을 부르는 저장소 — board git(쓰기·동기)과, 홈 뿌리가 git 저장소면 그 저장소(정체성 읽기). 이름은
    멈춤 글에 쓰는 이름이다(실제 홈의 폴더 이름을 글에 남기지 않는다)."""
    board = board_folder(home)
    if not (board / ".git").exists():
        raise UnsafeRealCopy("복사한 board git 이 없다")
    touched = [("board git", board)]
    if (home / ".git").exists():
        touched.append(("홈 뿌리 저장소", home))
    return touched


def inside(work_root: Path, address: str) -> bool:
    target = Path(address)
    return target.is_absolute() and work_root in target.resolve().parents


def ensure_repository_safe(shown: str, repository: Path, work_root: Path, environment: dict) -> None:
    """저장소 하나의 원격 안전 — 설정(include 포함)에 목적지를 따로 정하는 키가 없고, branch 의 remote 는 설정된 원격 이름이며,
    원격 주소와 git 이 주소 바꿔 쓰기를 적용한 실제 받기·올리기 주소가 모두 작업 폴더 안이다."""
    dot_git = repository / ".git"
    if not dot_git.is_dir():
        raise UnsafeRealCopy(f"사본의 .git 이 폴더가 아니다(사본 밖 저장소를 가리킬 수 있다): {shown}")
    config = dot_git / "config"
    if not config.is_file():
        raise UnsafeRealCopy(f"복사한 git 설정이 없다: {shown}")
    entries = config_list(environment, config)
    for key, _value in entries:
        if _FORBIDDEN_CONFIG_KEY_RE.match(key) or _URL_REWRITE_KEY_RE.match(key):
            raise UnsafeRealCopy(f"목적지를 정하거나 설정을 들여오는 키가 있다: {shown}: {shown_key(key)}")
    remotes = set()
    for key, value in entries:
        address = _REMOTE_ADDRESS_KEY_RE.match(key)
        if address:
            remotes.add(address.group(1))
            if not inside(work_root, value):
                raise UnsafeRealCopy(f"원격 주소가 작업 폴더 밖이다: {shown}: {key}")
    for key, value in entries:
        if _BRANCH_REMOTE_KEY_RE.match(key) and value not in remotes:
            raise UnsafeRealCopy(f"branch 의 remote 가 설정된 원격 이름이 아니다: {shown}: {key}")
    for name in sorted(remotes):
        for direction in (("--all",), ("--push", "--all")):
            completed = git(environment, repository, "remote", "get-url", *direction, name, check=False)
            if completed.returncode != 0:
                raise UnsafeRealCopy(f"원격 주소를 읽지 못했다: {shown}: {name} {' '.join(direction)}")
            for address in completed.stdout.decode("utf-8", "replace").splitlines():
                if not inside(work_root, address):
                    raise UnsafeRealCopy(f"실제 {'올리기' if '--push' in direction else '받기'} 주소가 작업 폴더 밖이다: "
                                         f"{shown}: {name}")


def ensure_real_copy_safe(home: Path, work: Path, environment: dict) -> None:
    """안전 조건 넷 — (1) 쓰는 단계가 닿는 git 저장소(`touched_repositories`)마다 원격 안전(`ensure_repository_safe`) (2) 장치 전역 설정에 include·주소 바꿔 쓰기
    없음 (3) 훅 자리를 빈 폴더로 (4) 격리 환경. 하나라도 어긋나면 `UnsafeRealCopy` 이고 쓰는 단계는 돌지 않는다."""
    work_root = work.resolve()
    global_config = Path(environment["GIT_CONFIG_GLOBAL"])
    isolated = (environment.get("GIT_CONFIG_NOSYSTEM") == "1" and work_root in global_config.resolve().parents
                and Path(environment.get("GIT_CEILING_DIRECTORIES", "")).resolve() == work_root)
    if not isolated:
        raise UnsafeRealCopy("격리 환경이 아니다")
    for key, _value in config_list(environment, global_config):
        if _URL_REWRITE_KEY_RE.match(key) or key.startswith(("include.", "includeif.")):
            raise UnsafeRealCopy(f"장치 전역 설정에 주소 바꿔 쓰기나 include 가 있다: {shown_key(key)}")
    hooks = work / "real-empty-hooks"
    hooks.mkdir(exist_ok=True)
    for shown, repository in touched_repositories(home):
        ensure_repository_safe(shown, repository, work_root, environment)
        git(environment, repository, "config", "core.hooksPath", str(hooks))
        if git(environment, repository, "config", "--get", "core.hooksPath").stdout.decode().strip() != str(hooks):
            raise UnsafeRealCopy("core.hooksPath 를 빈 폴더로 두지 못했다")


def first_ticket(home: Path, status: str) -> str:
    pattern = re.compile(r"^(T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+))(?=-|\.md$)")
    found = []
    for path in sorted((board_folder(home) / "tickets" / status).glob("T-*.md")):
        match = pattern.match(path.name)
        if not match:
            continue
        text = path.read_text(encoding="utf-8")
        if not re.search(rf"^id: {re.escape(match.group(1))}$", text, re.M):
            continue
        found.append(match.group(1))
    if not found:
        raise UnsafeRealCopy(f"실제 홈 사본에 {status} 티켓이 없다")
    return sorted(found)[0]


def real_write_steps(home: Path) -> list[dict]:
    """done 티켓 하나를 reopen 으로 소유 없는 open 으로 되돌린 뒤 그 티켓으로 나머지 여섯 단계를 돌고 끝에 `refresh` 를 돈다.

    실제 홈에 소유 없는 open 티켓이 늘 있지는 않다(실측 2026-12-10: open 0개). done 은 홈이 쌓일수록 늘 있다."""
    done_id = first_ticket(home, "done")
    return [
        step("reopen done", "reopen", done_id, "--reason", "r"),
        step("tier", "tier", done_id, "normal"),
        step("design", "design", done_id, "n/a"),
        step("block", "block", done_id, "--reason", "r"),
        step("unblock", "unblock", done_id),
        step("discard", "discard", done_id, "dropped", "--reason", "r"),
        step("reopen", "reopen", done_id, "--reason", "r"),
        step("refresh", "refresh"),
    ]
