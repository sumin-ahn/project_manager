"""Python 판 board 명령의 순수 규칙을 입력마다 돌려 hex 로 적는다 (Rust `crates/pm-infra/tests/board_cmd_parity.rs` 대조 입력).

사용: python3 tools/twoway/gen_board_cmd_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/board_cmd_cases.hex` 다.

줄마다 `묶음<TAB>입력 JSON hex<TAB>결과 JSON hex`. 묶음은 다섯이다.

- `dashboard`: 상태별 티켓 파일(상태, 이름, 글) → `_refresh_board_locked` 가 쓴 `board.md` 와 경고 줄, 또는 `{"raise", "text"}`.
- `dashboard_noid`: id 없는 티켓이 든 목록 → Python 이 `fm['id']` 로 읽는 자리만 파일 이름 ID 를 돌려주게 한 결과(Rust 다른 동작 1 의
  기대값). 정렬 열쇠(`fm.get("id")`)는 그대로 빈 값이다.
- `dod`: 본문 → `_dod_open_items` 결과. `imports`: Python 원본 → 기준 함수(`py_imports_reference.scan`) 결과(`ast.parse` 성공 단언).
- `cluster_record`: 묶음 이름·멤버·기준 브랜치 → `dump_cluster(_new_cluster_fm(…))` 가 쓴 기록 파일 바이트.

대상 함수마다 지나지 않은 줄 수를 찍고, 하나라도 0 이 아니면 종료 코드 1 이다. 기준 import 함수는 엔진의 `_shared_tool_code` 와
엔진 tools 폴더 전체에서 한 번 맞대 보고 다르면 종료 코드 1 이다.
"""
import argparse
import contextlib
import dis
import io
import json
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
TWOWAY_DIR = Path(__file__).resolve().parent
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "board_cmd_cases.hex"
FIXED_NOW = "2026-12-10T00:00:00+00:00"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
sys.path.insert(0, str(TWOWAY_DIR))
from pm_engine.app import board_dashboard, completion_check, tier_signals  # noqa: E402
from pm_engine.domain import cluster_rules, ticket_rules  # noqa: E402
from pm_engine.infra import cluster_store, clock, pm_paths, repo_files, ticket_store  # noqa: E402
import py_imports_reference  # noqa: E402

clock.now_utc = lambda: FIXED_NOW


# ── 지나지 않은 줄 세기 ──────────────────────────────────────────────────

def code_lines(code) -> set[int]:
    lines = {line for _, line in dis.findlinestarts(code) if line is not None and line > code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_code"):
            lines |= code_lines(const)
    return lines


def all_codes(code) -> set:
    found = {code}
    for const in code.co_consts:
        if hasattr(const, "co_code"):
            found |= all_codes(const)
    return found


TARGETS = {
    "_refresh_board_locked": board_dashboard._refresh_board_locked,
    "_dod_section_texts": completion_check._dod_section_texts,
    "_dod_heading_mismatch": completion_check._dod_heading_mismatch,
    "_dod_open_items": completion_check._dod_open_items,
    "_new_cluster_fm": cluster_rules._new_cluster_fm,
    "dump_cluster": cluster_store.dump_cluster,
    "py_imports_reference.scan": py_imports_reference.scan,
}
TARGET_CODES = {name: all_codes(function.__code__) for name, function in TARGETS.items()}
SEEN: dict[str, set[int]] = {name: set() for name in TARGETS}


def tracer(frame, event, _arg):
    for name, codes in TARGET_CODES.items():
        if frame.f_code in codes:
            def local(frame, event, _arg, name=name):
                if event == "line":
                    SEEN[name].add(frame.f_lineno)
                return local
            return local
    return None


# ── 묶음 ────────────────────────────────────────────────────────────────

rows: list[tuple[str, object, object]] = []


def make_home(root: Path, files: list[list[str]]):
    tickets = root / ".project_manager" / "wiki" / "tickets"
    for status in ticket_rules.STATUS_DIRS:
        (tickets / status).mkdir(parents=True, exist_ok=True)
    for status, name, text in files:
        (tickets / status / name).write_bytes(text.encode("utf-8"))
    return pm_paths.home_at(root)


def file_ticket_id(name: str) -> str:
    found = ticket_rules._ticket_id_from_filename(name)
    return found if found is not None else name[:-3] if name.endswith(".md") else name


class FileIdDict(dict):
    """`fm['id']` 만 파일 이름 ID 를 돌려준다(`fm.get('id')` 는 그대로)."""

    def __init__(self, fm: dict, file_id: str):
        super().__init__(fm)
        self.file_id = file_id

    def __missing__(self, key):
        if key == "id":
            return self.file_id
        raise KeyError(key)


HOME_MARK = "{home}"


def render(files: list[list[str]], fill_id: bool) -> dict:
    with tempfile.TemporaryDirectory() as folder:
        result = render_in(Path(folder).resolve(), files, fill_id)
        # 경고의 경로 구분자는 `/` 로 맞춘다(Rust 시험도 같게 바꾼다) — 자료가 OS 몫이 갈리지 않게.
        return {key: ([line.replace(str(Path(folder).resolve()), HOME_MARK).replace("\\", "/") for line in value]
                      if key == "warnings" else value)
                for key, value in result.items()}


def render_in(folder: Path, files: list[list[str]], fill_id: bool) -> dict:
    home = make_home(folder, files)
    stderr = io.StringIO()
    real_soft = ticket_store.load_ticket_soft
    if fill_id:
        def soft(home, path):
            loaded = real_soft(home, path)
            return None if loaded is None else (FileIdDict(loaded[0], file_ticket_id(path.name)), loaded[1])
        ticket_store.load_ticket_soft = soft
    try:
        with contextlib.redirect_stderr(stderr):
            board_dashboard._refresh_board_locked(home)
    except (TypeError, KeyError) as error:
        text = error.args[0] if isinstance(error, KeyError) else str(error)
        return {"raise": type(error).__name__, "text": repr(text) if isinstance(error, KeyError) else text,
                "warnings": stderr.getvalue().splitlines()}
    finally:
        ticket_store.load_ticket_soft = real_soft
    board = (pm_paths.wiki_dir(home) / "board.md").read_bytes().decode("utf-8")
    return {"board": board, "warnings": stderr.getvalue().splitlines()}


def fm_text(pairs: str, body: str = "본문\n") -> str:
    return f"---\n{pairs}\n---\n{body}"


def ticket(status: str, tid: str, extra: str = "", slug: str = "x") -> list[str]:
    return [status, f"{tid}-{slug}.md", fm_text(f"id: {tid}\ntitle: 제목 {tid}\nstatus: {status}{extra}")]


DASHBOARD = [
    [],
    [ticket("open", "T-0001")],
    [ticket("open", "T-0001", "\ndepends_on:\n- T-0002\n- T-0003\ntouches:\n- a.py\n- b.py\n- c.py\n- d.py\ntags:\n- x\n- 2026"),
     ticket("open", "T-0002", "\ndepends_on: []\ntouches: []\ntags: []"),
     ticket("open", "T-0003", "\ndepends_on: abc\ntouches: a.py\ntags: xy"),
     ticket("open", "T-0004", "\ndepends_on:\n  a: 1\n  b: 2\ntouches:\n- a\n- 3\ntags:\n  k: v"),
     ticket("open", "T-0005", "\ntouches: null\ndepends_on: null\ntags: null"),
     ticket("open", "T-0006", "\ndepends_on:\n- ''\ntouches:\n- ''")],
    [ticket("open", "T-0001", "\ndepends_on: 5")],
    [ticket("open", "T-0001", "\ndepends_on:\n- T-1\n- 7")],
    [ticket("open", "T-0001", "\ndepends_on:\n- 2026-01-02")],
    [ticket("open", "T-0001", "\ndepends_on: true")],
    [ticket("open", "T-0001", "\ntags: 5")],
    [ticket("claimed", "T-0001", "\nclaimed_by: me/t1\nclaimed_at: '2026-12-10T01:02:03+00:00'"),
     ticket("claimed", "T-0002", "\nclaimed_by: null\nclaimed_at: null"),
     ticket("claimed", "T-0003", ""),
     ticket("claimed", "T-0004", "\nclaimed_by: 5\nclaimed_at: [a, b, c]"),
     ticket("claimed", "T-0005", "\nclaimed_at: 짧은")],
    [ticket("claimed", "T-0001", "\nclaimed_at:\n  k: v")],
    [ticket("claimed", "T-0001", "\nclaimed_at: 7")],
    [ticket("claimed", "T-0001", "\nclaimed_at: 2026-12-10T00:00:00Z")],
    [ticket("blocked", "T-0001"), ticket("blocked", "T-0002", "\ntitle2: x")],
    [ticket("done", f"T-00{n:02d}", f"\ncompleted_at: '2026-12-{n:02d}T00:00:00+00:00'") for n in range(1, 13)],
    [ticket("done", "T-0001", "\ncompleted_at: '2026-12-01T00:00:00'"),
     ticket("done", "T-0002", "\ncompleted_at: '2026-12-01T00:00:00'"),
     ticket("done", "T-0003", "\ncompleted_at: null"),
     ticket("done", "T-0004", "\ncompleted_at: '2026-12-02T00:00:00'")],
    [ticket("done", "T-0001", "\ncompleted_at: '2026'"), ticket("done", "T-0002", "\ncompleted_at: 5")],
    [ticket("done", "T-0001", "\ncompleted_at: 5"), ticket("done", "T-0002", "\ncompleted_at: 7.5"),
     ticket("done", "T-0003", "\ncompleted_at: true")],
    [ticket("done", "T-0001", "\ncompleted_at: [b]"), ticket("done", "T-0002", "\ncompleted_at: [a, z]")],
    [ticket("done", "T-0001", "\ncompleted_at: 2026-01-02"), ticket("done", "T-0002", "\ncompleted_at: 2026-01-03")],
    [ticket("discarded", "T-0003", "\ndisposition: merged\ndisposition_reason: '여러   칸 | 막대'"),
     ticket("discarded", "T-0001", "\ndisposition: null\ndisposition_reason: null"),
     ticket("discarded", "T-0002", "\ndisposition: dropped\ndisposition_reason: \"줄\\n바꿈\"")],
    [ticket("open", "T-0001"), ["open", "T-0002-broken.md", "---\n- 목록\n---\n본문\n"],
     ["open", "T-0003-noend.md", "id: T-0003\n"], ["blocked", "T-0004-crlf.md", "---\r\nid: T-0004\r\ntitle: CRLF\r\n---\r\n본문\r\n"],
     ["open", "note.md", fm_text("id: T-0005")]],
    [ticket("open", "T-0001", "\ntitle: 덮인 제목"), ticket("open", "T-0002", "\ntitle: null"), ticket("open", "T-0003", "\ntitle: 12")],
    [ticket("open", "T-0001"), ticket("claimed", "T-0002", "\nclaimed_by: a/b"), ticket("blocked", "T-0003"),
     ticket("done", "T-0004", "\ncompleted_at: '2026-01-01T00:00:00+00:00'"),
     ticket("discarded", "T-0005", "\ndisposition: dropped\ndisposition_reason: r")],
    [ticket("open", "T-PAY-0001"), ticket("open", "T-0010"), ticket("open", "T-0002")],
]

DASHBOARD_NOID = [
    [["open", "T-0009-legacy.md", fm_text("title: 옛 티켓\nstatus: open")], ticket("open", "T-0001")],
    [["claimed", "T-0009-legacy.md", fm_text("title: 옛\nclaimed_by: pm")], ["blocked", "T-0010-x.md", fm_text("title: b")],
     ["done", "T-0011-y.md", fm_text("completed_at: '2026-01-01'")]],
    [["discarded", "T-0012-z.md", fm_text("title: d\ndisposition: merged")], ticket("discarded", "T-0001", "\ndisposition: dropped"),
     ["discarded", "T-0002-w.md", fm_text("title: e")]],
    # 한 폴더 안 이름은 Linux(글자 순)와 Windows(소문자 순) 정렬이 같은 것으로 고른다 — 자료는 OS 몫이 갈리지 않아야 한다.
    [["open", "T-PAY-003-a.md", fm_text("title: 접두")], ["open", "T-xyz.md", fm_text("title: 문법 밖")],
     ["blocked", "T-9005-legacy-noid.md", "---\ntitle: id 없는 옛 티켓\nstatus: open\nclaimed_by: pm\n---\n본문\r\n둘째 줄\r\n"]],
    [["open", "T-0001-empty.md", "---\n---\n본문\n"]],
]

DOD = [
    "", "## 목표\nx\n", "## 완료 조건\n- [x] a\n- [X] b\n", "## 완료 조건\n- [ ] a\n- [x] b\n",
    "## 완료 조건 (Definition of Done)\n- [ ] a\n", "## 완료 조건 (DoD) — 부제\n- [ ] a\n", "## 완료 조건 검토 이력\n- [ ] a\n",
    "## 완료 조건\n산문만\n", "## 완료 조건\n- [>] a (이월: R2-10)\n", "## 완료 조건\n- [>] a (이월: x)\n- [x] b\n",
    "## 완료 조건\n- [>] a\n- [>] b (이월:  )\n", "## 완료 조건\n- [ x ] a\n- [xx] b\n- [?] c\n- [] d\n",
    "## 완료 조건\n- [링크](x.md)\n- [x][ref]\n* [ ] 별\n+ [x] 더하기\n  - [ ] 들여쓴\n",
    "## 완료 조건\n```\n- [ ] 펜스 안\n## 완료 조건\n```\n- [x] 밖\n",
    "```\n## 완료 조건\n- [ ] a\n```\n", "## 완료 조건\n- [x] a\n## 메모\n- [ ] b\n## 완료 조건\n- [ ] c\n",
    "## 완료 조건\r\n- [ ] a\r\n- [x] b\r\n", "## 완료 조건\n-  [ ]  넓은 공백  \n-\t[x]\t탭\n",
    "## 완료 조건\n- [ ] 'quote' \"dq\"\n", "## 완료 조건\n- [x]붙은\n- [ ]\n", "## 완료 조건  \n- [ ] 뒤 공백 헤딩\n",
    "## 완료 조건()\n- [ ] a\n", "##완료 조건\n- [ ] a\n", "## 완료 조건\n- [>] (이월: 원문 없음)\n- [ ] x\n",
]

IMPORTS = [
    "import os\nimport a.b.c as d, e\n", "from .. import x\nfrom . import (y,\n z,)\nfrom .m import n\n",
    "def f():\n    import g\n    if x: import h\n    try:\n        from i.j import k\n    except ImportError:\n        pass\n",
    "from __future__ import annotations\nfrom pm_engine.app import a, b as c\nfrom pm_engine import d\nfrom pm_engine.x.y import *\n",
    "s = 'import q'\nt = \"from r import s\"\n# import u\n'''\nimport v\n'''\nx = f'{y}import z'\n",
    "x = 1; import a; from b import c\n", "y = 1 + \\\n    2\nimport w\n", "def g():\n    yield from h\n    raise E from k\n",
    "from ...p.q import r\nfrom .... import s\n", "import 한글모듈\nfrom 패키지.하위 import 이름\n",
    "x = (1,\n'import no',\n2)\nimport yes\n", "class A:\n    def m(self):\n        import inner\n",
    "x = rb'\\'import no'\nimport yes2\n", "\"\"\"모듈 독스트링 import a\"\"\"\nimport b\n", "",
    "lambda: 0\nwith open(x) as f: import w\n",
]

# (묶음 이름, 멤버, 기준 브랜치, 덧붙일 키) — 덧붙일 키는 기록 키 선언 뒤에 그대로 붙는다(`dump_cluster` 의 나머지 키 갈래).
CLUSTERS = [
    ["gen", ["T-0001", "T-0002"], None, {}], ["C-T-0007", ["T-0007"], None, {}], ["x", ["T-0003"], "main", {}],
    ["C-y", [], "task/v2", {}], ["한글", ["T-PAY-001"], None, {}], ["z", ["T-0009"], None, {"close_step": "merge", "note": "x"}],
]


def main() -> int:
    sys.settrace(tracer)
    try:
        for files in DASHBOARD:
            rows.append(("dashboard", {"files": files}, render(files, fill_id=False)))
        for files in DASHBOARD_NOID:
            rows.append(("dashboard_noid", {"files": files}, render(files, fill_id=True)))
        for body in DOD:
            rows.append(("dod", {"body": body}, {"open": completion_check._dod_open_items(body),
                                                 "heading": completion_check._dod_heading_mismatch(body)}))
        for source in IMPORTS:
            compile(source, "<case>", "exec")
            names, targets = py_imports_reference.scan(source)
            rows.append(("imports", {"source": source}, {"names": names, "targets": targets}))
        for name, members, base, extra in CLUSTERS:
            with tempfile.TemporaryDirectory() as folder:
                home = make_home(Path(folder), [])
                fm = {**cluster_rules._new_cluster_fm(name, members, base_branch=base), **extra}
                path = cluster_store.dump_cluster(home, fm)
                rows.append(("cluster_record", {"cluster": name, "tickets": members, "base_branch": base, "extra": extra},
                             {"name": path.name, "bytes": path.read_bytes().decode("utf-8")}))
    finally:
        sys.settrace(None)
    status = 0
    for name, codes in TARGET_CODES.items():
        lines = set()
        for code in codes:
            lines |= {line for _, line in dis.findlinestarts(code) if line is not None and line > code.co_firstlineno}
        missed = sorted(lines - SEEN[name])
        print(f"{name}: 지나지 않은 줄 {len(missed)} {missed}")
        status |= bool(missed)
    tools = arguments.engine
    owned = repo_files.list_repo_owned_files(tools.parent.parent, Path("."), mode=repo_files.OWNED)
    reference = py_imports_reference.shared_tool_code(tools, owned, ticket_rules._is_tool_test_file)
    engine = list(tier_signals._shared_tool_code(tools))
    if reference != engine:
        print(f"기준 import 함수가 엔진과 다르다: {sorted(set(reference) ^ set(engine))}")
        status = 1
    else:
        print(f"기준 import 함수 = 엔진 _shared_tool_code ({len(engine)}개)")
    lines = [f"{group}\t{json.dumps(given, ensure_ascii=False).encode('utf-8').hex()}\t"
             f"{json.dumps(result, ensure_ascii=False).encode('utf-8').hex()}" for group, given, result in rows]
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    counts = {group: sum(row[0] == group for row in rows) for group in dict.fromkeys(row[0] for row in rows)}
    print("cases", len(rows), counts)
    return status


sys.exit(main())
