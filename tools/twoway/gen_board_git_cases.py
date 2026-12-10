"""파이썬 board git 동기의 순수 규칙(.gitattributes·.gitignore 판정, 상태 출력 해석, 안내 글)을 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_board_git_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/board_git_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON(바이트는 hex 글)이고 결과는 반환값의 JSON 이다.
git 을 부르는 함수(`_board_git_dirty_entries`, `_board_git_remote_ticket_status`, `_classify_pull_failure`,
`_board_git_refresh_after_rollback`)는 git 조회 자리를 고정 답으로 바꿔 돌리고, 그 해석·글 몫만 자료에 적는다(갈래 판정은
Rust 단위 시험이 실제 git 으로 본다). 안내 글은 표준 오류로 찍힌 글을 그대로 적는다.
끝에 대상 함수마다 지나지 않은 줄 수와 "지나지 않은 줄 합계 N" 을 찍는다. 자료에 0건인 묶음이 있으면 실패로 끝난다.
"""
import argparse
import contextlib
import io
import json
import os
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "board_git_cases.hex"
GROUPS = ("gitattributes_pattern_matches", "gitattributes_merge_attr", "areas_union_declared",
          "gitattributes_text_eol_attrs", "board_gitattributes_declared", "board_text_attr_targets",
          "gitignore_pattern_targets_drafts", "drafts_ignore_declared", "expected_backfill_state", "parse_porcelain_z",
          "parse_dirty_entries", "dirty_has_tracked", "dirty_hint", "claim_block_message", "pull_failure_detail",
          "stale_view_lines", "local_commit_failed_lines", "mutation_state_suffix", "ticket_status_in_tree", "blocks")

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
from pm_engine.app import board_claim, board_sync  # noqa: E402
from pm_engine.domain import board_git_rules, gitattributes_rules  # noqa: E402
from pm_engine.infra import board_git, git  # noqa: E402


# ── 입력 ─────────────────────────────────────────────────────────────────

# Python `str.splitlines`·`str.split` 의 구분자와 git 패턴 꼴을 섞는다.
PATTERNS = [
    "areas.md", "/areas.md", "*.md", "/*.md", "**/areas.md", "**/*.md", "tickets/**/*.md", "tickets/*.md", "tickets/**",
    "**", "**/", "a**", "**b", "a/**b", "a/**/b", "?reas.md", "areas.m?", "*", "/", "", "!areas.md", "areas.md/",
    "a[r]eas.md", "are\\as.md", "a]", "tickets/open/*.md", "tickets/*/T-0000-ticket.md", "*.json", "board-root-file.*",
    "/board-root-file.md", "tickets/rounds/**", "**/rounds/**/*.md", "tickets/open/T-0000-ticket.md", "*.MD", "가*.md",
]
PATTERN_TARGETS = [
    ["areas.md", "/areas.md"], [".project_manager/areas.md", "/.project_manager/areas.md"],
    ["tickets/open/T-0000-ticket.md"], ["board-root-file.md"], ["tickets/rounds/T-0/01-developer.md"],
    ["가나.md"], ["a/x/b", "ab"],
]
ATTRIBUTE_TEXTS = [
    "", "areas.md merge=union\n", "/areas.md merge=union\n", "areas.md merge=union\nareas.md -merge\n",
    "areas.md merge=union\n*.md -merge\n", "areas.md merge=union # 설명\n", "# areas.md merge=union\n",
    "areas.md merge\n", "areas.md !merge\n", "areas.md merge=ours\n", "areas.md merge=union\n!areas.md x\n",
    "areas.md\tmerge=union\r\n", "  areas.md   merge=union  \n", "areas.md merge=union\x1c*.md -merge\n",
    "areas.md merge=union\x85areas.md merge=ours\n", "areas.md merge=union areas.md -merge",
    "areas.md\x1cmerge=union\n", "areas.md　merge=union\n", "**/areas.md merge=union\n", "*.md merge=union\n",
    "a[r]eas.md merge=union\n", "*.md text eol=lf\n", "* text=auto eol=lf\n", "*.md text\n*.md eol=lf\n",
    "*.md -text eol=lf\n", "*.md !text eol=lf\n", "*.md text=auto\n*.md -eol\n", "*.md text eol=crlf\n",
    "*.md text eol=lf\n!x\n", "*.md text eol=lf\n*.md !eol\n", "* text eol=lf\n", "*.md text eol=lf # c\n",
    board_git_rules._BOARD_GITATTRIBUTES_BLOCK,
    board_git_rules._BOARD_GITATTRIBUTES_BLOCK.replace("*.jsonl text eol=lf\n", ""),
    board_git_rules._BOARD_GITATTRIBUTES_BLOCK.replace("areas.md merge=union\n", ""),
    "areas.md merge=union\n* text=auto eol=lf\n", "areas.md merge=union\n**/*.md text eol=lf\n*.json text eol=lf\n",
    "areas.md merge=union\ntickets/** text eol=lf\n* text eol=lf\n", "areas.md merge=union\n* text eol=lf\n*.txt -text\n",
]
TEXT_EOL_TARGETS = [["tickets/open/T-0000-ticket.md"], ["board-root-file.json"], ["tickets/rounds/T-0/01-developer.md"],
                    ["areas.md", "/areas.md"]]
GITIGNORE_LINES = [
    "tickets/.drafts/", "tickets/.drafts", "/tickets/.drafts/", "/tickets/.drafts", ".drafts/", ".drafts", "**/.drafts/",
    "*.log", "board.md", "tickets/", "drafts/", "/.drafts", ".drafts.md", "tickets/.drafts.bak", "!tickets/.drafts/",
    "! tickets/.drafts", "  tickets/.drafts//  ", "**/tickets/.drafts", "/**/.drafts", "tickets/.drafts/*", "　.drafts\x1c",
    "#tickets/.drafts/", "", "!", "/",
]
GITIGNORE_TEXTS = [
    "", "# tickets/.drafts/ 는 미커밋\n", "!tickets/.drafts/\n", board_git_rules._BOARD_GITIGNORE_BLOCK,
    "*.log\n.drafts\n", "*.log\r\n/.drafts\r\n", "*.log\x1ctickets/.drafts\n", "*.log .drafts", "  # .drafts\n",
    "tickets/.drafts.bak\n",
]
BACKFILL_STATES = [[False, None], [True, None], [True, ""], [True, b"x".hex()], [True, b"x\n".hex()],
                   [True, "가\r\n".encode().hex()], [True, b"\xff".hex()]]
PORCELAIN_Z = [
    "", " M a.md\0", "?? 새 파일.md\0 D tickets/open/T-1.md\0", "R  new.md\0old.md\0 M x\0", "C  copy.md\0src.md\0",
    "RM a\0b\0?? c\0", "?? \0", "ab\0", " M a b\0", "A  tickets/open/T-0001-a.md\0D  tickets/claimed/T-0001-a.md\0",
    " M a\0R  b\0", "M  가/나.md\0",
]
DIRTY_STATUS = [
    "", " M notes.md\n", "?? tickets/open/T-0008-t.md\n", "R  old.md -> new.md\n", " M \"a b.md\"\n", "?? \"\\353\\202\\230.md\"\n",
    "M  a\r\nA  b\n", " M x\x1c?? y\n", "ab\n", " M \n", "?? \"\"\n", " M  -> \n", "UU notes.md\n?? x\n", " M a -> b -> c\n",
]
DIRTY_ENTRIES = [
    [], [[" M", "notes.md"]], [["??", "a.md"]], [["??", "a.md"], [" M", "b.md"]],
    [[" M", f"f{n}.md"] for n in range(7)], [["??", f"u{n}.md"] for n in range(6)] + [[" M", "z"]],
    [["A ", "가 나.md"], ["??", "it's.md"]],
]
STATUS_DETAILS = [
    "", "fatal: The pre-rebase hook refused to rebase.\n", "a\n  b  \n\n", " \n \n", "가" * 300, "error: x\r\nfatal: y\r\n",
    "hint: a\n\x1cfatal: z\x85", "줄1\n" + "한" * 199 + "글자\n",
]
LOCAL_COMMIT_MESSAGES = ["block T-0001", "it's", "", "new T-0002 '한글'", "a~b"]
RECOVERY_PATHS = [[], ["tickets/open/T-0001-t.md", "tickets/claimed/T-0001-t.md"], ["a b.md", ".gitattributes", "~x"],
                  ["it's.md", "가.md", "a=b,c:d@%+./-_"]]
TREE_ENTRIES = [
    "tickets/claimed/T-0001-x.md", " tickets/open/T-0001.md\n", "tickets/open/T-00012.md", "tickets/.drafts/T-0001.md",
    "tickets/done/T-0001-a\nb.md", "tickets/done/T-0001-.md", "tickets/discarded/T-0001-x.md", "tickets/blocked/T-0001.md",
    "tickets/open/T-0001-x.txt", "tickets/open/T-0001.md.bak", "tickets/rounds/T-0001/x.md", "x/tickets/open/T-0001.md",
    "tickets/open/sub/T-0001.md", "tickets/Open/T-0001.md", "　tickets/claimed/T-0001-가.md\x1c", "tickets/open/T-0001-a.md\n\n",
    "tickets/open/T-0001x.md", "tickets/open/T-PAY-1.md", "tickets/claimed/T-0001-a.md\nb",
]
TREE_IDS = ["T-0001", "T-PAY-1", "T-0001.md", "T-0001-x"]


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


def stderr_of(function) -> str:
    buffer = io.StringIO()
    with contextlib.redirect_stderr(buffer):
        function()
    return buffer.getvalue()


def as_state(pair):
    existed, contents = pair
    return board_git_rules._BoardGitRootFileState(existed, None if contents is None else bytes.fromhex(contents))


def state_json(state):
    return None if state is None else [state.existed, None if state.contents is None else state.contents.hex()]


def prefetch(block: str, behind, dirty, detail: str):
    return board_git_rules._ClaimPrefetch(block=block, behind=behind, dirty=tuple(tuple(e) for e in dirty), detail=detail)


def completed(stdout: str = "", stderr: str = "", rc: int = 0):
    return subprocess.CompletedProcess([], rc, stdout, stderr)


UPSTREAM = board_git_rules._BoardGitUpstream("origin", "main", "refs/heads/main")
BLOCKS = [board_git_rules._CLAIM_BLOCK_REBASE, board_git_rules._CLAIM_BLOCK_DETACHED,
          board_git_rules._CLAIM_BLOCK_NO_UPSTREAM, board_git_rules._CLAIM_BLOCK_OFFLINE,
          board_git_rules._CLAIM_BLOCK_RACE_LOST, board_git_rules._CLAIM_BLOCK_DIRTY,
          board_git_rules._CLAIM_BLOCK_INTEGRATION, board_git_rules._CLAIM_BLOCK_NO_HEAD]


def run_all() -> Run:
    run = Run()
    for pattern in PATTERNS:
        for targets in PATTERN_TARGETS:
            run.add("gitattributes_pattern_matches", [pattern, targets],
                    gitattributes_rules._gitattributes_pattern_matches(pattern, tuple(targets)))
    for text in ATTRIBUTE_TEXTS:
        for targets in PATTERN_TARGETS[:2]:
            run.add("gitattributes_merge_attr", [text, targets], gitattributes_rules._gitattributes_merge_attr(text, tuple(targets)))
            run.add("areas_union_declared", [text, targets], gitattributes_rules._areas_union_declared(text, tuple(targets)))
        for targets in TEXT_EOL_TARGETS:
            run.add("gitattributes_text_eol_attrs", [text, targets],
                    list(board_git._gitattributes_text_eol_attrs(text, tuple(targets))))
        run.add("board_gitattributes_declared", [text], board_git._board_gitattributes_declared(text))
    run.add("board_text_attr_targets", [], list(board_git._board_text_attr_targets()))
    for line in GITIGNORE_LINES:
        run.add("gitignore_pattern_targets_drafts", [line], board_git._gitignore_pattern_targets_drafts(line))
    for text in GITIGNORE_TEXTS + [line + "\n" for line in GITIGNORE_LINES]:
        run.add("drafts_ignore_declared", [text], board_git._drafts_ignore_declared(text))
    for name in (".gitattributes", ".gitignore", "other"):
        for pair in BACKFILL_STATES:
            run.add("expected_backfill_state", [name, pair],
                    state_json(board_git._board_git_expected_backfill_state(name, as_state(pair))))
    for out in PORCELAIN_Z:
        run.add("parse_porcelain_z", [out], [list(entry) for entry in git.git_parse_porcelain_z(out)])
    for status in DIRTY_STATUS:
        with patched(board_git, _board_git_status_porcelain=lambda _home, status=status: status):
            entries = board_git._board_git_dirty_entries(None)
        run.add("parse_dirty_entries", [status], [list(entry) for entry in entries])
    for entries in DIRTY_ENTRIES:
        as_tuples = tuple(tuple(entry) for entry in entries)
        run.add("dirty_has_tracked", [entries], board_git._dirty_has_tracked(as_tuples))
        run.add("dirty_hint", [entries], board_git._board_git_dirty_hint(as_tuples))
    for block in BLOCKS:
        for behind in (None, 0, 3):
            for dirty in ([], [["??", "a.md"], [" M", "b.md"]]):
                for detail in ("", "claimed"):
                    run.add("claim_block_message", ["T-0001", block, behind, dirty, detail],
                            board_claim._claim_block_message("T-0001", prefetch(block, behind, dirty, detail)))
    # 끌어오기 실패 분류 — 네 갈래 모두 돌리고(덮기), 인용 줄은 자료에 적는다.
    for detail in STATUS_DETAILS:
        for rebase, fetched, dirty in ((True, True, ()), (False, False, ()), (False, True, ((" M", "x"),)), (False, True, ())):
            with patched(board_git, _board_git_dirty_entries=lambda _home, dirty=dirty: dirty,
                         _board_git_rebase_in_progress=lambda _home, rebase=rebase: rebase,
                         _board_git_fetch=lambda _home, _remote, fetched=fetched: fetched):
                result = board_git._classify_pull_failure(None, UPSTREAM, completed(stderr=detail, rc=1), 2)
            if (rebase, fetched, dirty) == (False, True, ()):
                run.add("pull_failure_detail", [detail], result.detail)
    run.add("pull_failure_detail", [None], "")
    # 되돌린 뒤 받아 오기의 경고 — 모든 갈래를 돌리고 경고가 나는 두 갈래를 자료에 적는다.
    for behind in (1, 12):
        for case in ("no-upstream", "behind-none", "behind-zero", "dirty", "pull-ok", "failed"):
            for block in BLOCKS if case == "failed" else [None]:
                for dirty in ([], [["??", "T-0011-t.md"]]) if case == "failed" else [[]]:
                    for detail in ("", "fatal: x") if case == "failed" else [""]:
                        failure = prefetch(block, behind, dirty, detail) if block else None
                        count = {"behind-none": None, "behind-zero": 0}.get(case, behind)
                        with patched(board_git,
                                     _board_git_upstream=lambda _home, case=case: None if case == "no-upstream" else UPSTREAM,
                                     _board_git_fetch=lambda _home, _remote: True,
                                     _board_git_behind=lambda _home, _tracking, count=count: count,
                                     _board_git_has_tracked_changes=lambda _home, case=case: case == "dirty",
                                     _board_git_pull_rebase=lambda _home, case=case: completed(rc=0 if case == "pull-ok" else 1),
                                     _classify_pull_failure=lambda *_a, failure=failure: failure):
                            text = stderr_of(lambda: board_git._board_git_refresh_after_rollback(None))
                        if case == "dirty":
                            run.add("stale_view_lines", [behind, None, [], ""], text)
                        elif case == "failed":
                            run.add("stale_view_lines", [behind, block, dirty, detail], text)
    for message in LOCAL_COMMIT_MESSAGES:
        for entries in DIRTY_ENTRIES:
            for paths in RECOVERY_PATHS:
                for exc in (None, "Command '['git']' timed out after 30 seconds"):
                    scope = board_git_rules._BoardGitUncommittedScope(tuple(tuple(e) for e in entries), tuple(paths))
                    text = stderr_of(lambda: board_sync._warn_board_git_local_commit_failed(
                        message, scope, None if exc is None else Exception(exc)))
                    run.add("local_commit_failed_lines", [message, entries, paths, exc], text)
    for ready in (True, False):
        run.add("mutation_state_suffix", [ready], board_git._board_git_mutation_state_suffix(ready))
    for entry in TREE_ENTRIES:
        for ticket_id in TREE_IDS:
            with patched(git, _board_git=lambda _home, _args, entry=entry, **_k: completed(stdout=entry + "\0")):
                status = board_git._board_git_remote_ticket_status(None, "refs/remotes/origin/main", ticket_id)
            run.add("ticket_status_in_tree", [entry, ticket_id], status)
    with patched(git, _board_git=lambda _home, _args, **_k: completed(rc=128)):
        board_git._board_git_remote_ticket_status(None, "refs/remotes/origin/main", "T-0001")  # 덮기(추적 ref 없음)

    def raising(_home, _args, **_k):
        raise OSError("git 없음")

    with patched(git, _board_git=raising):
        # 덮기만 — Python 은 실행 실패를 None 으로 접고 Rust 는 엔진 오류다(다른 동작 2, 자료에 적지 않는다).
        board_git._board_git_remote_ticket_status(None, "refs/remotes/origin/main", "T-0001")
    run.add("blocks", ["gitattributes"], board_git_rules._BOARD_GITATTRIBUTES_BLOCK)
    run.add("blocks", ["gitignore"], board_git_rules._BOARD_GITIGNORE_BLOCK)
    return run


TARGETS = [gitattributes_rules._gitattributes_positive_pattern_matches, gitattributes_rules._gitattributes_pattern_matches,
           gitattributes_rules._gitattributes_merge_attr, gitattributes_rules._areas_union_declared,
           board_git._gitattributes_text_eol_attrs, board_git._target_lf_declared, board_git._board_text_attr_targets,
           board_git._board_text_lf_declared, board_git._board_gitattributes_declared,
           board_git._gitignore_pattern_targets_drafts, board_git._drafts_ignore_declared,
           board_git._board_git_expected_backfill_state, git.git_parse_porcelain_z, board_git._board_git_dirty_entries,
           board_git._dirty_has_tracked, board_git._board_git_dirty_hint, board_claim._claim_block_message,
           board_git._classify_pull_failure, board_git._board_git_refresh_after_rollback,
           board_sync._warn_board_git_local_commit_failed, board_git._board_git_mutation_state_suffix,
           board_git._board_git_remote_ticket_status]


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


run, missed = traced(run_all)
lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for group, args, result in run.rows]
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
