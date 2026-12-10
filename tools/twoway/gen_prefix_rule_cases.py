"""파이썬 접두 명령의 순수 규칙(고쳐 쓰기, rename·merge 맵, 충돌, 등록부 접두 칸 비우기, 작은 글 규칙)을 입력마다 돌린 결과를
hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_prefix_rule_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/prefix_rule_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 묶음은 넷이다.
- `rewrite`: [글, [[옛 ID, 새 ID], …]] → [`_rewrite_text_counted` 의 글, [[옛 ID, 수], …]].
- `maps`: [종류, 티켓 목록, 인자] → 맵(`rename`·`append`·`reorder`) 또는 충돌 목록(`collisions`).
- `areas_clear`: [등록부 파일 바이트 글, 접두] → [쓴 뒤 파일 글, 비운 행 수]. 파일은 임시 폴더에 두고 `_areas_clear_prefix_cell` 을 부른다.
- `small`: [종류, …] → 접두 인자 해석, ID 꼴, 대상 형식, `prefix list` 줄, `idea list` 줄, family scope.
`prefix list`·`idea list` 줄은 임시 홈에 티켓·idea 파일을 써 두고 명령을 불러 표준 출력을 적는다. 끝에 대상 함수마다 지나지
않은 줄 수를 찍고, 0 이 아니거나 자료에 0건인 묶음이 있으면 종료 코드 1 로 끝난다.
"""
import argparse
import contextlib
import io
import json
import os
import random
import sys
import tempfile
import types
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "prefix_rule_cases.hex"
GROUPS = ("rewrite", "maps", "areas_clear", "small")
RANDOM_SEED = 1115
RANDOM_REWRITES = 400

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
import yaml  # noqa: E402
from pm_engine.app import areas_registry, wiki_lint  # noqa: E402
from pm_engine.cli import board_prefix, board_ticket  # noqa: E402
from pm_engine.domain import ticket_rules  # noqa: E402
from pm_engine.infra import fs, pm_paths, ticket_store  # noqa: E402

# ── 입력 ─────────────────────────────────────────────────────────────────

REWRITE_TEXTS = [
    "", "T-abc-001", "[[T-abc-001]] depends_on: [T-abc-001, T-abc-0012]", "xT-abc-001 T-abc-001x T-abc-001_ T-abc-001-",
    "C-T-abc-001 T-abc-0012 T-abc-01", "﻿T-abc-001\r\nT-abc-001\r\n", "ＡT-abc-001 ١T-abc-001 가T-abc-001 T-abc-001가",
    " T-abc-001 ", "T-a-1 T-a-12 T-a-123 T-a-1-2", "T-ABC-001 t-abc-001 T-abc-001", "T-0007 T-00071 T-0007.md",
    "(T-0007) `T-0007` T-0007/x", "T-b-1T-a-1", "-T-a-1 _T-a-1 .T-a-1", "T-a-1\nT-a-1\rT-a-1 T-a-1",
]
REWRITE_MAPS = [
    [], [["T-abc-001", "T-xyz-001"]], [["T-abc-001", "T-xyz-001"], ["T-abc-0012", "T-xyz-012"]],
    [["T-a-1", "T-a-12"], ["T-a-12", "T-a-1"]], [["T-a-12", "T-b-2"], ["T-a-1", "T-b-1"], ["T-a-123", "T-b-3"]],
    [["T-0007", "T-qq-201"]], [["T-b-1", "T-c-1"], ["T-a-1", "T-b-1"]], [["T-abc-001", "T-ABC-001"]],
]
RANDOM_ALPHABET = ["T", "-", "a", "b", "1", "2", "_", " ", "가", "\n", "x", "T-a-1", "T-a-12", "T-b-1", "\r\n", "Ａ"]
RANDOM_IDS = ["T-a-1", "T-a-12", "T-b-1", "T-b-12", "T-a-2", "T-1", "T-12"]


def tickets(*rows):
    return [{"id": tid, "num": num, "prefix": prefix, "created": created} for tid, num, prefix, created in rows]


TICKET_SETS = [
    tickets(),
    tickets(("T-abc-001", 1, "abc", "2026-01-02"), ("T-abc-002", 2, "abc", "2026-01-01"), ("T-def-001", 1, "def", "2026-01-01"),
            ("T-0001", 1, None, "2025-12-31"), ("T-0002", 2, None, "")),
    tickets(("T-ABC-001", 1, "ABC", "2026-01-02"), ("T-abc-002", 2, "abc", "2026-01-02"), ("T-xyz-005", 5, "xyz", "2026-01-03"),
            ("T-xyz-1", 1, "xyz", "가"), ("T-0010", 10, None, "2026-01-02")),
    tickets(("T-p-001", 1, "p", "2026-02-01"), ("T-p-002", 2, "p", "2026-01-01"), ("T-q-001", 1, "q", "2026-01-15"),
            ("T-q-002", 2, "q", "2026-01-15"), ("T-r-1000", 1000, "r", "2026-01-15")),
    tickets(("T-0001", 1, None, "2026-01-01"), ("T-0003", 3, None, "2026-01-01"), ("T-x-001", 1, "x", "2026-01-01"),
            ("T-x-003", 3, "x", "2026-01-01"), ("T-X-002", 2, "X", "")),
]
MAP_ARGS = {
    "rename": [["abc", "xyz"], ["ABC", "xyz"], ["abc", None], [None, "abc"], ["x", None], ["x", "y"], ["p", "q"], ["zzz", "abc"],
               ["xyz", "XYZ"]],
    "append": [[["abc"], "xyz"], [["def", "abc"], "xyz"], [["abc", "ABC"], None], [[None], "x"], [["p", "q"], "r"],
               [["q"], "p"], [["x", "X"], None], [["xyz"], None], [["abc", "abc"], "def"]],
    "reorder": [[["abc"], "xyz"], [["def"], "abc"], [["p", "q"], "r"], [["q"], "p"], [[None], "x"], [["x"], None],
                [["X"], None], [["abc", "def"], None]],
}
COLLISION_CASES = [
    ([], []), ([["T-abc-001", "T-xyz-001"]], ["T-abc-001", "T-xyz-001"]), ([["T-abc-001", "T-xyz-01"]], ["T-abc-001", "T-xyz-001"]),
    ([["T-abc-001", "T-XYZ-001"]], ["T-abc-001", "T-xyz-1"]), ([["T-0001", "T-0002"]], ["T-0001", "T-0002", "T-0003"]),
    ([["T-a-1", "T-a-2"], ["T-a-2", "T-a-1"]], ["T-a-1", "T-a-2"]), ([], ["T-AAA-001", "T-aaa-001", "T-aaa-1", "weird", "weird2"]),
    ([["T-0001", "T-q-0001"]], ["T-0001", "T-q-1", "T-q-002"]), ([["T-x-1", "T-x-2"]], ["T-x-1", "T-x-02", "T-y-2"]),
]
AREAS_TEXTS = [
    "| repo | prefix | git |\n|---|---|---|\n| a | zzz | x |\n| b | ZZZ | y |\n| c | zzz |\n",
    "| repo | prefix | git |\r\n|---|---|---|\r\n| a | zzz | x |\r\n",
    "# 제목\n\n| Repo | PREFIX |\n| --- | --- |\n| a |  zzz  |\n산문 | zzz |\n| b | zzzz |",
    "| repo | git |\n|---|---|\n| zzz | zzz |\n",
    "| repo | prefix |\n|---|---|\n| a |\n| b | zzz | extra |\n",
    "| repo | prefix |\n| a | zzz |\n | b | zzz |\r| c | other |\n",
    "", "산문만\n",
]
AREAS_PREFIXES = ["zzz", "ZZZ", "other"]
PREFIX_ARGS = ["none", "NONE", "None", "abc", "", "nonE ", "ＮＯＮＥ", "-x"]
FORMAT_CASES = [["abc", 1], ["abc", 1000], [None, 7], ["", 7], [None, 12345], ["X_1", 0]]
DST_ARGS = ["none", "abc", "ABC_1", "a-b", "", " abc", "가", "_x", "1x"]
PREFIX_LIST_CASES = [
    [],
    [["open", "T-0001"], ["done", "T-0003"], ["open", "T-abc-001"], ["claimed", "T-abc-010"], ["discarded", "T-ABC-002"],
     ["blocked", "T-a_b-1"], ["done", "T-0002"]],
    [["open", "T-gaga-001"]],
    [["done", "T-0100"], ["done", "T-99"], ["open", "T-zz-01"], ["open", "T-zz-1"]],
]
IDEA_CASES = [
    [],
    [["open", "0001", "짧은 제목", ["x", "y"]], ["open", "0002", "가" * 61, []], ["promoted", "0003", "A" * 60, [1, "z"]],
     ["killed", "0004", "", ["태그"]]],
    [["killed", "12345", "제목", []]],
]
SCOPE_FMS = ["", "family_scope: fam\n", "family_scope: '  fam  '\n", "family_scope: ''\n", "family_scope:\n",
             "family_scope: [a]\n", "family_scope: 3\n", "family_scope: 'a b'\n"]
SCOPE_TEXTS = ["shared", "fam_1-x", "", "a b", "a\n", "a\n\n", "가", "a.b", "-", "_"]


class Run:
    def __init__(self):
        self.rows = []

    def add(self, group, args, result):
        self.rows.append((group, args, result))


def fake_home(root):
    root = Path(root)
    return types.SimpleNamespace(root=root, board_root=root / "board", local_dir=root / ".project_manager" / ".local")


def stdout_of(call):
    buffer = io.StringIO()
    with contextlib.redirect_stdout(buffer):
        rc = call()
    return rc, buffer.getvalue().splitlines()


@contextlib.contextmanager
def patched(module, **values):
    saved = {name: getattr(module, name) for name in values}
    for name, value in values.items():
        setattr(module, name, value)
    try:
        yield
    finally:
        for name, value in saved.items():
            setattr(module, name, value)


def rewrite_rows(run):
    for text in REWRITE_TEXTS:
        for pairs in REWRITE_MAPS:
            new_text, counts = board_prefix._rewrite_text_counted(text, dict(pairs))
            run.add("rewrite", [text, pairs], [new_text, [[old, n] for old, n in counts.items()]])
    rng = random.Random(RANDOM_SEED)
    for _ in range(RANDOM_REWRITES):
        text = "".join(rng.choice(RANDOM_ALPHABET) for _ in range(rng.randint(0, 24)))
        olds = rng.sample(RANDOM_IDS, rng.randint(1, 4))
        pairs = [[old, rng.choice(RANDOM_IDS)] for old in olds]
        new_text, counts = board_prefix._rewrite_text_counted(text, dict(pairs))
        run.add("rewrite", [text, pairs], [new_text, [[old, n] for old, n in counts.items()]])


def map_rows(run):
    for ticket_set in TICKET_SETS:
        for src, dst in MAP_ARGS["rename"]:
            result = board_prefix._rename_map(src, dst, ticket_set)
            run.add("maps", ["rename", ticket_set, [src, dst]], list(map(list, result.items())))
        for sources, into in MAP_ARGS["append"]:
            result = board_prefix._merge_append_map(sources, into, ticket_set)
            run.add("maps", ["append", ticket_set, [sources, into]], list(map(list, result.items())))
        for sources, into in MAP_ARGS["reorder"]:
            result = board_prefix._merge_reorder_map(sources, into, ticket_set)
            run.add("maps", ["reorder", ticket_set, [sources, into]], list(map(list, result.items())))
    for pairs, all_ids in COLLISION_CASES:
        result = board_prefix._detect_collisions(dict(pairs), set(all_ids))
        run.add("maps", ["collisions", [], [pairs, all_ids]], result)


def areas_rows(run, tmp):
    path = Path(tmp) / "areas.md"
    home = fake_home(tmp)
    with patched(pm_paths, areas_file=lambda _home: path), patched(fs, board_lock=lambda _home: contextlib.nullcontext()):
        for text in AREAS_TEXTS:
            for prefix in AREAS_PREFIXES:
                path.write_bytes(text.encode("utf-8"))
                cleared = board_prefix._areas_clear_prefix_cell(home, prefix)
                after = path.read_bytes().decode("utf-8")
                run.add("areas_clear", [text, prefix], [after, cleared])
        path.unlink()
        board_prefix._areas_clear_prefix_cell(home, "zzz")       # 등록부 없음(자료에 적지 않음).


def write_ticket(path, fm, body="\n본문\n"):
    path.parent.mkdir(parents=True, exist_ok=True)
    ticket_store.dump_ticket(path, fm, body)


def prefix_list_rows(run, tmp):
    for number, entries in enumerate(PREFIX_LIST_CASES):
        home = fake_home(Path(tmp) / f"plist-{number}")
        for index, (status, tid) in enumerate(entries):
            write_ticket(pm_paths.tickets_dir(home) / status / f"{tid}-n{index}.md", {"id": tid, "title": "t"})
        rc, lines = stdout_of(lambda: board_prefix.cmd_prefix_list(home, None))
        assert rc == 0
        run.add("small", ["prefix_list", entries], lines)
    # 자료에 적지 않는 호출 — 못 읽는 티켓, ID 를 못 정하는 파일, 번호를 못 읽는 ID(정상 입력으로는 닿지 않음).
    home = fake_home(Path(tmp) / "plist-skip")
    open_dir = pm_paths.tickets_dir(home) / "open"
    open_dir.mkdir(parents=True)
    (open_dir / "T-0001-broken.md").write_text("---\n: [\n---\n", encoding="utf-8")
    write_ticket(open_dir / "T-x.md", {"title": "id 없음"})
    write_ticket(open_dir / "T-0002-ok.md", {"id": "T-0002"})
    with contextlib.redirect_stderr(io.StringIO()):
        stdout_of(lambda: board_prefix.cmd_prefix_list(home, None))
        with patched(ticket_rules, _ticket_id_number=lambda _tid: None):
            stdout_of(lambda: board_prefix.cmd_prefix_list(home, None))


def idea_rows(run, tmp):
    for number, entries in enumerate(IDEA_CASES):
        home = fake_home(Path(tmp) / f"idea-{number}")
        for status, iid, title, tags in entries:
            write_ticket(pm_paths.ideas_dir(home) / status / f"{iid}-x.md",
                         {"id": iid, "title": title, "type": "idea", "status": status, "tags": tags})
        rc, lines = stdout_of(lambda: board_ticket.cmd_idea_list(home, types.SimpleNamespace(status=None, tag=None)))
        assert rc == 0
        shown = [[status, iid, title, ",".join(str(tag) for tag in tags)] for status, iid, title, tags in entries]
        run.add("small", ["idea_list", shown], lines)
        # 거르기와 못 읽는 idea(자료에 적지 않음 — 명령 시험이 본다).
        for status, tag in (("open", None), (None, "x"), ("killed", "없음")):
            stdout_of(lambda: board_ticket.cmd_idea_list(home, types.SimpleNamespace(status=status, tag=tag)))
    home = fake_home(Path(tmp) / "idea-broken")
    broken = pm_paths.ideas_dir(home) / "open"
    broken.mkdir(parents=True)
    (broken / "0001-broken.md").write_text("---\n: [\n---\n", encoding="utf-8")
    with contextlib.redirect_stderr(io.StringIO()):
        stdout_of(lambda: board_ticket.cmd_idea_list(home, types.SimpleNamespace(status=None, tag=None)))


def small_rows(run):
    for raw in PREFIX_ARGS:
        run.add("small", ["parse", raw], areas_registry._parse_prefix_arg(raw))
    for prefix, num in FORMAT_CASES:
        run.add("small", ["format", prefix, num], areas_registry._format_ticket_id(prefix, num))
    for raw in DST_ARGS:
        run.add("small", ["validate_dst", raw], board_prefix._validate_dst_prefix(raw, areas_registry._parse_prefix_arg(raw)))
    for fm_text in SCOPE_FMS:
        run.add("small", ["family_scope", fm_text], wiki_lint.family_scope(yaml.safe_load(fm_text) or {}))
    for text in SCOPE_TEXTS:
        run.add("small", ["scope_valid", text], wiki_lint._FAMILY_SCOPE_RE.match(text) is not None)


def run_all():
    run = Run()
    rewrite_rows(run)
    map_rows(run)
    with tempfile.TemporaryDirectory(prefix="pm-prefix-rules-") as tmp:
        areas_rows(run, tmp)
        prefix_list_rows(run, tmp)
        idea_rows(run, tmp)
    small_rows(run)
    return run


TARGETS = [board_prefix._rewrite_text_counted, board_prefix._rename_map, board_prefix._merge_append_map,
           board_prefix._merge_reorder_map, board_prefix._collision_key, board_prefix._detect_collisions,
           board_prefix._areas_clear_prefix_cell, areas_registry._parse_prefix_arg, areas_registry._format_ticket_id,
           board_prefix._validate_dst_prefix, board_prefix.cmd_prefix_list, board_ticket.cmd_idea_list, wiki_lint.family_scope]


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
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
print("cases", len(run.rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in run.rows if row[0] == group)}")
for name, numbers in missed.items():
    print(f"  지나지 않은 줄 {name}: {numbers}" if numbers else f"  {name}: 0")
total = sum(len(numbers) for numbers in missed.values())
print("지나지 않은 줄 합계", total)
if empty or total:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty) or '없음'} / 지나지 않은 줄 {total}")
