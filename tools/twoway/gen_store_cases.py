"""파이썬 티켓 저장·대여 기록 읽기(lease_store·repo_coordinates·ticket_store·cluster_store·repo_files)를 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_store_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/store_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON 이고 파일 바이트는 hex 글(null 이면 파일이 없다)이다.
결과는 반환값의 JSON 이고, 파이썬이 예외로 끝나면 `{"raise": 예외 이름, "text": str(예외)}` 다. 경로는 `{leases}`(대여 기록),
`{slot}`(슬롯 폴더), `{workspace}`(확인한 슬롯 폴더의 실경로) 자리 글로 바꿔 OS 구분자 차이를 없앤다.
Rust 판이 Python 판과 다르게 가는 입력("Python 판과 다른 동작" 표의 OS 오류, 형식 실패, Rust 한계, 글 아닌 session,
중간이 파일, ASCII 밖 0 숫자)은 파이썬으로 돌려 지나지 않은 줄을 없애되 자료에 적지 않고, 묶음마다 "다른 동작으로 뺀 입력 N" 을
찍는다. 끝에 대상 함수마다 지나지 않은 줄 수와 "지나지 않은 줄 합계 N" 을 찍는다. 자료에 0건인 묶음이 있으면 실패로 끝난다.
"""
import argparse
import json
import os
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "store_cases.hex"
LEASES_MARK = "{leases}"
SLOT_MARK = "{slot}"
WORKSPACE_MARK = "{workspace}"
SESSION_VARIABLES = ("PM_SESSION_NAME", "CLAUDE_SESSION_NAME")
GROUPS = ("canonicalize_path_notation", "normalize_repo_path", "leased_sessions", "session_name", "dominant_newline",
          "ticket_newline", "ticket_document", "canonical_ticket_id", "cluster_tickets", "parse_staged_entries")

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
# 공통 규칙의 격리: 물려받은 git·세션 변수를 지우고 git 설정은 작업 폴더 안 파일만 읽는다(아래 run_all).
for name in list(os.environ):
    if name.startswith("GIT_") or name in SESSION_VARIABLES:
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
import yaml  # noqa: E402
from pm_engine.infra import lease_store, pm_paths, repo_coordinates, repo_files, ticket_store  # noqa: E402
from pm_engine.infra import cluster_store  # noqa: E402


# ── 입력 ─────────────────────────────────────────────────────────────────

def deep(depth: int) -> str:
    return "[" * depth + "]" * depth


ROW_CODE = '{"state":"leased","session":"s1","slot":"work/code_1","repo":"code"}'
# (설명, 대여 기록 바이트, Python 판과 다른 동작인가). 바이트 None 은 파일 없음.
LEASE_RECORDS = [
    ("없음", None, False),
    ("UTF-8 아님", b'{"leases":[{"state":"leased","session":"\xff"}]}', False),
    ("BOM", b'\xef\xbb\xbf{"leases":[{"state":"leased","session":"s1"}]}', True),
    ("빈 파일", b"", True),
    ("JSON 깨짐", b"{not json", True),
    ("최상위 배열", b"[]", True),
    ("최상위 글", b'"x"', True),
    ("leases 없음", b"{}", False),
    ("leases 객체", b'{"leases":{}}', True),
    ("leases null", b'{"leases":null}', True),
    ("행이 객체 아님", ('{"leases":[1,"x",null,[],' + ROW_CODE + "]}").encode(), False),
    ("정상 1행", ('{"leases":[' + ROW_CODE + "]}").encode(), False),
    ("정상 2행", b'{"leases":[{"state":"leased","session":"s1"},{"state":"leased","session":"s2"}]}', False),
    ("leased 1행과 idle", b'{"leases":[{"state":"idle","session":"s0"},{"state":"leased","session":"s2"}]}', False),
    ("session 빈 글", b'{"leases":[{"state":"leased","session":""}]}', False),
    ("session null", b'{"leases":[{"state":"leased","session":null}]}', False),
    ("session 없음", b'{"leases":[{"state":"leased"}]}', False),
    ("session 거짓 값", b'{"leases":[{"state":"leased","session":0},{"state":"leased","session":false},'
                     b'{"state":"leased","session":[]},{"state":"leased","session":{}},{"state":"leased","session":0.0}]}', False),
    ("session 정수", b'{"leases":[{"state":"leased","session":5}]}', True),
    ("session 배열", b'{"leases":[{"state":"leased","session":["a"]}]}', True),
    ("session 참", b'{"leases":[{"state":"leased","session":true}]}', True),
    ("idle 행의 글 아닌 session", b'{"leases":[{"state":"idle","session":5},{"state":"leased","session":"s1"}]}', False),
    ("state 대문자", b'{"leases":[{"state":"LEASED","session":"s1"}]}', False),
    ("state 없음", b'{"leases":[{"session":"s1"}]}', False),
    ("state 글 아님", b'{"leases":[{"state":1,"session":"s1"}]}', False),
    ("깊이 128", ('{"leases":[{"state":"leased","session":"s1"}],"x":' + deep(127) + "}").encode(), False),
    ("깊이 129", ('{"leases":[' + ROW_CODE + '],"x":' + deep(128) + "}").encode(), True),
    ("대리 코드 다른 키", ('{"leases":[' + ROW_CODE + '],"x":"\\ud800"}').encode(), True),
    ("대리 코드 session", b'{"leases":[{"state":"leased","session":"\\ud800"}]}', True),
    ("대리 코드 짝", b'{"leases":[{"state":"leased","session":"\\ud83d\\ude00"}]}', False),
    ("중복 키", b'{"leases":[{"state":"leased","session":"s1"}],"leases":[]}', False),
    ("행 안 중복 키", b'{"leases":[{"state":"idle","session":"s1","state":"leased"}]}', False),
    ("NaN", b'{"leases":[{"state":"leased","session":"s1"}],"x":NaN}', False),
    ("CRLF 공백", b'{\r\n "leases": [\r\n  {"state": "leased", "session": "s1"}\r\n ]\r\n}\r\n', False),
    ("CR 만", b'{\r "leases": [{"state": "leased", "session": "s1"}]\r}\r', False),
    ("tasks 객체", b'{"leases":[{"state":"leased","session":"s1"}],"tasks":{}}', False),
    ("한글 session", '{"leases":[{"state":"leased","session":"작업 1"}]}'.encode(), False),
    ("slot 중복", b'{"leases":[{"slot":"work/code_1","repo":"code"},{"slot":"work/code_1","repo":"code"}]}', False),
    ("slot repo 다름", b'{"leases":[{"slot":"work/code_1","repo":"other"}]}', False),
    ("slot repo 없음", b'{"leases":[{"slot":"work/code_1"}]}', False),
    ("slot 글 아님", b'{"leases":[{"slot":1,"repo":"code"},{"slot":"work/code_1","repo":"code"}]}', False),
]
ONE_ROW_RECORD = next(data for label, data, _ in LEASE_RECORDS if label == "정상 1행")
# normalize_repo_path 의 표준 대여 기록(설계 실측 6 의 행).
COORD_RECORD = json.dumps({"leases": [
    {"slot": "work/code_1", "repo": "code", "state": "idle"},
    {"slot": "work/a_b_1", "repo": "a_b"},
    {"slot": "work/other_1", "repo": "x"},
    {"slot": "work/nodir_3", "repo": "nodir"},
    {"slot": "work/code_\u0663", "repo": "code"},
    {"slot": "work/code_\uff11", "repo": "code"},
]}, ensure_ascii=False).encode("utf-8")
COORD_SLOTS = ["work/code_1", "work/a_b_1", "work/code_\uff11"]
COORD_INPUTS = list(dict.fromkeys([
    "work/code_1/a.py", "work\\code_1\\a.py", "./work/code_1/a.py", "././work/code_1/x", ".\\work\\code_1\\x",
    "work/code_1", "work/code_1/", "work/code_1/.", "work/code_1/./", "work/code_1//a", "work/code_1/../x",
    "work/code_1/a/../b", "work/code_1//server/x", "work/code_1/C:/x", "work/code_1/c:x", "work/code_1/1:x",
    "work/code_1/\u00e9:x", "work/code_01/a", "work/code_0/a", "work/code_00/a", "work/code_\u0663/a",
    "work/code_1\n", "work/code_1/a\n", "work/code_1/a\nb", "work/code_1/a\n\n", "work/a_b_1/x", "work/_1/x",
    "work/code_1a/x", "Work/code_1/x", "work//code_1/x", "/work/code_1/x", "work/code_1x", "", ".", "./",
    "src/a.py", "work/code_2/a", "work/other_1/a", " work/code_1/a", "work/code_1/a ", "work/nodir_3/a",
    "work/code_1/\uac00/\ub098.md", "work/code_1/a\\b", "work/code_1/a/./b//c/", "work/code_1/\u3000",
    "work/code_\uff11/a", "work/x_1_2/a", "work/code_1/..", "work/code_1/..a", "work/code_1/a..",
    "work\\code_1/..\\x", "work/code_1/\\\\srv\\x", "work/code_1/\t", "work/co/de_1/x", "work/code_1/a//",
]))
# ASCII 밖 0 숫자의 슬롯 번호(다른 동작 9) — 파이썬으로만 돈다.
COORD_DIVERGENT_INPUTS = ["work/code_\u0660/a", "work/code_0\u0660/a"]
# 대여 기록 바이트를 바꿔 가며 볼 좌표.
COORD_RECORD_PATHS = ["work/code_1/a.py", "src/a.py"]

NEWLINE_TABLE_CASES = ["", "개행 없는 한 줄", "a\nb\n", "a\r\nb\r\n", "a\r\nb\nc\r\n", "a\nb\r\nc\n", "a\r\nb\n", "a\nb\r\n",
                       "a\rb\r"]  # tests/test_engine_text_write_newline.py `_NEWLINE_CASES` 의 입력
NEWLINE_EXTRA_CASES = ["\n", "\r\n", "\r", "\n\r\n", "\r\n\n", "a\r\r\nb\n", "\r\n\r\n\n\n", "가\r\n나\n다\r\n",
                       "x" * 300 + "\r\n", "\u2028a\nb\u2029", "a\x0bb\x0c\n"]
TICKET_BYTES = [
    b"---\nid: T-1\n---\nbody\n", b"---\r\nid: T-1\r\n---\r\nbody\r\n", b"---\r\nid: T-1\n---\nbody\r\n",
    b"---\nid: T-1\r\n---\r\nbody\n", b"no newline", b"", b"\xef\xbb\xbf---\r\nid: T-1\r\n---\r\n",
    "---\r\ntitle: 가\r\n---\r\n본문\r\n".encode(), b"a\rb\rc\r\n",
]
TICKET_DIVERGENT_BYTES = [b"---\nid: T-1\n---\n\xff\n", b"\x80\r\n"]

FRONTMATTERS = [
    "id: T-0001\ntitle: 제목\nstatus: open\n",
    "id: T-0001\ntitle: 'a: b'\ntags: [2026, cleanup]\ndepends_on: []\nclaimed_by: null\n",
    "id: T-0002\ntitle: \"따옴표 \\\" 와 \\\\ 역슬래시\"\ntouches:\n- crates\n- tools/twoway\nestimate: large\n",
    "id: T-0003\ncreated: '2026-12-10'\nclaimed_at: '2026-12-09T21:49:18+00:00'\ncompleted_at: null\n",
    "id: T-0004\ntitle: |\n  여러 줄\n  두 번째\nnote: '  앞뒤 공백  '\n",
    "id: T-0005\nnumbers: [1, 2.5, -3, 1e3]\nflags: {a: true, b: false}\nempty: ''\n",
    "id: T-0006\ntitle: \"탭\\t과 제어 \\x01 글자\"\nlong: " + "가" * 120 + "\n",
    "id: T-0007\ntitle: yes\nother: 'no'\nversion: 1.0\nzip: 012\n",
    "id: T-0008\nnested:\n  list:\n  - {k: v}\n  - [x, y]\n  map:\n    deep: 값\n",
    "{}\n",
]
BODIES = ["", "# 제목\n\n본문\n", "끝 줄바꿈 없음", "CR\r 섞임\n", "\n\n\n"]
NEWLINES = ["\n", "\r\n"]
CANONICAL_CASES = [
    ("T-0001-a.md", b"---\nid: T-0001\n---\n"),
    ("T-0001-a.md", b"---\nid: T-0001-002\n---\n"),
    ("T-0036-fix-123.md", b"---\nid: T-0036\n---\n"),
    ("T-0036-fix-123.md", b"---\ntitle: x\n---\n"),
    ("T-0036-fix-123.md", None),
    ("T-0002-b.md", b"\xff\xfe"),
    ("T-0002-b.md", b"no frontmatter\n"),
    ("T-0002-b.md", b"---\nid: T-0002\n"),
    ("T-0002-b.md", b"---\ntitle: \"broken: \n---\n"),
    ("T-0002-b.md", b"---\n- a\n- b\n---\n"),
    ("T-0002-b.md", b"---\njust text\n---\n"),
    ("T-0002-b.md", b"---\nid: 7\n---\n"),
    ("T-0002-b.md", b"---\nid: ''\n---\n"),
    ("T-0002-b.md", b"---\nid: [T-1]\n---\n"),
    ("T-0002-b.md", b"---\nid: ' T-9 '\n---\n"),
    ("T-0002-b.md", b"---\n---\n"),
    ("T-PAY-001-b.md", b"---\ntitle: x\n---\n"),
    ("T-PAY-001.md", None),
    ("X-0001-a.md", None),
    ("T-.md", None),
    ("T-0003-\uac00.md", b"\xef\xbb\xbf---\r\nid: T-0003\r\n---\r\n"),
]
CLUSTER_FRONTMATTERS = [
    "id: C-a\ntickets: [T-1, T-2]\n", "id: C-a\ntickets: T-1\n", "id: C-a\ntickets: '  T-1  '\n", "id: C-a\ntickets: ''\n",
    "id: C-a\ntickets: [T-1, '', '  ', 7, null, true, 2.5, [x], {k: v}]\n", "id: C-a\ntickets: 3\n", "id: C-a\ntickets: null\n",
    "id: C-a\n", "id: C-a\ntickets: {T-1: x}\n", "id: C-a\ntickets: [2026-12-10]\n", "id: C-a\ntickets: [\"\\u3000T-1\\u3000\"]\n",
]
BLOB = "1111111111111111111111111111111111111111"
STAGED_OUTPUTS = [
    "", "\x00", f"100644 {BLOB} 0\tship/a.txt\x00", f"100644 {BLOB} 0\tship/b\x00100755 {BLOB} 0\tship/a\x00",
    f"120000 {BLOB} 0\tship/link\x00160000 {BLOB} 0\tship/sub\x00", f"100644 {BLOB} 0\tship/\uac00 \ub098.txt\x00",
    f"100644 {BLOB} 0\tship/a\x00100644 {BLOB} 0\tship/a\x00", f"100644 {BLOB} 0\tship/a\x00100755 {BLOB} 0\tship/a\x00",
    f"100644 {BLOB} 1\tship/z\x00100644 {BLOB} 2\tship/z\x00100644 {BLOB} 3\tship/a/b\x00100644 {BLOB} 0\tship/q\x00",
    f"100644 {BLOB} 2\tship/b-c\x00100644 {BLOB} 2\tship/b/c\x00100644 {BLOB} 2\tship/b.c\x00",
    f"100644 {BLOB}\tship/broken.txt\x00", f"100644 {BLOB} 0\x00", f"100644 {BLOB} 0\t\x00", f"1 2 3 4\tship/x\x00",
    f"100644\u3000{BLOB}\u00a00\tship/x\x00", f"100644 {BLOB} 0\tship/tab\there\x00", f"  100644 {BLOB} 0 \tship/x\x00",
    f"100644 {BLOB} 0\tship/x\x00\x00\x00100644 {BLOB} 0\tship/y", f"100644 {BLOB} 0\tship/'quote\"\x00",
]


# ── 실행 ─────────────────────────────────────────────────────────────────

def raised(exc: BaseException, marks: dict[str, str]) -> dict:
    text = str(exc)
    for path, mark in marks.items():
        text = text.replace(path, mark)
    return {"raise": type(exc).__name__, "text": text}


class Run:
    def __init__(self, work: Path):
        self.work = work
        self.rows: list[tuple[str, list, object]] = []
        self.divergent = {group: 0 for group in GROUPS}
        self.counter = 0

    def fresh(self) -> Path:
        self.counter += 1
        root = (self.work / f"h{self.counter}").resolve()
        (root / ".project_manager" / ".local").mkdir(parents=True)
        return root

    def add(self, group: str, args: list, result) -> None:
        self.rows.append((group, args, result))

    def skip(self, group: str, call) -> None:
        """다른 동작 갈래 입력 — 파이썬으로 돌려 지나는 줄만 남기고 자료에는 적지 않는다."""
        try:
            call()
        except Exception:  # noqa: BLE001 — 그 갈래의 결과는 Rust 단위 시험이 단언한다
            pass
        self.divergent[group] += 1


def write_record(root: Path, data: bytes | None) -> Path:
    path = root / ".project_manager" / ".local" / "worktree-leases.json"
    if data is not None:
        path.write_bytes(data)
    return path


def normalize_case(run: Run, path_text: str, data: bytes | None, slots: list[str], divergent: bool) -> None:
    root = run.fresh()
    for slot in slots:
        (root / slot).mkdir(parents=True)
    records = write_record(root, data)

    slot = declared_slot(path_text)

    def call():
        value = repo_coordinates.normalize_repo_path(path_text, pm_root=root)
        if isinstance(value, repo_coordinates.NormalizedRepoPath):
            workspace = str(value.workspace)
            return [str(value), value.repo, WORKSPACE_MARK if workspace == str((root / slot).resolve()) else workspace]
        return [value, None, None]

    if divergent:
        run.skip("normalize_repo_path", call)
        return
    marks = {str(records): LEASES_MARK}
    try:
        result = call()
    except Exception as exc:  # noqa: BLE001
        if slot is not None:
            marks[str(root / slot)] = SLOT_MARK
        result = raised(exc, marks)
    run.add("normalize_repo_path", [path_text, None if data is None else data.hex(), slots], result)


def declared_slot(path_text: str) -> str | None:
    """좌표가 선언한 슬롯(`work/<repo>_<N>`). 접두가 없으면 None."""
    match = repo_coordinates._WORKTREE_PREFIX.match(repo_coordinates.canonicalize_path_notation(path_text))
    return match.group("slot") if match else None


def run_all(work: Path) -> Run:
    run = Run(work)
    config = work / "gitconfig"
    config.write_text("", encoding="utf-8")
    os.environ.update(GIT_CONFIG_GLOBAL=str(config), GIT_CONFIG_NOSYSTEM="1", GIT_CEILING_DIRECTORIES=str(work))

    # 표기 정규화
    for text in COORD_INPUTS + COORD_DIVERGENT_INPUTS:
        run.add("canonicalize_path_notation", [text], repo_coordinates.canonicalize_path_notation(text))
    # 좌표 — 표준 기록과 슬롯 폴더
    for text in COORD_INPUTS:
        normalize_case(run, text, COORD_RECORD, COORD_SLOTS, False)
    for text in COORD_DIVERGENT_INPUTS:
        normalize_case(run, text, COORD_RECORD, COORD_SLOTS, True)
    # 좌표 — 대여 기록 바이트와 슬롯 폴더 유무
    for _label, data, divergent in LEASE_RECORDS:
        for text in COORD_RECORD_PATHS:
            for slots in ([], ["work/code_1"]):
                normalize_case(run, text, data, slots, divergent and text != "src/a.py")
    # 좌표 — 기록 자리가 폴더, 기록 경로 중간이 파일(다른 동작 1·7)
    for shape in ("folder", "parent-file"):
        root = run.fresh()
        (root / "work" / "code_1").mkdir(parents=True)
        if shape == "folder":
            write_record(root, None).mkdir()
        else:
            (root / ".project_manager" / ".local").rmdir()
            (root / ".project_manager" / ".local").write_text("x", encoding="utf-8")
        run.skip("normalize_repo_path", lambda root=root: repo_coordinates.normalize_repo_path("work/code_1/a", pm_root=root))

    # 대여 기록 읽기
    for _label, data, divergent in LEASE_RECORDS:
        root = run.fresh()
        records = write_record(root, data)
        if divergent:
            run.skip("leased_sessions", lambda records=records: lease_store.leased_sessions(records))
            continue
        try:
            result = lease_store.leased_sessions(records)
        except Exception as exc:  # noqa: BLE001
            result = raised(exc, {str(records): LEASES_MARK})
        run.add("leased_sessions", [None if data is None else data.hex()], result)
    folder = run.fresh()
    write_record(folder, None).mkdir()
    run.skip("leased_sessions", lambda: lease_store.leased_sessions(write_record(folder, None)))

    # 세션 이름
    session_inputs = [(override, pm, claude) for override in (None, "", "task") for pm in (None, "", "pm")
                      for claude in (None, "", "claude")]
    for override, pm, claude in session_inputs:
        for _label, data, divergent in LEASE_RECORDS:
            reads_record = not (override or pm or claude)
            if not reads_record and data is not None and data != ONE_ROW_RECORD:
                continue  # 기록을 읽지 않는 조합은 기록 하나(정상 1행)와 없음만 본다
            root = run.fresh()
            write_record(root, data)
            home = pm_paths.home_at(root)
            for name, value in zip(SESSION_VARIABLES, (pm, claude)):
                if value is None:
                    os.environ.pop(name, None)
                else:
                    os.environ[name] = value
            try:
                if divergent and reads_record:
                    run.skip("session_name", lambda home=home, override=override: lease_store.session_name(home, override))
                    continue
                try:
                    result = lease_store.session_name(home, override)
                except Exception as exc:  # noqa: BLE001
                    result = raised(exc, {str(pm_paths.leases_file(home)): LEASES_MARK})
                run.add("session_name", [override, pm, claude, None if data is None else data.hex()], result)
            finally:
                for name in SESSION_VARIABLES:
                    os.environ.pop(name, None)

    # 개행
    for text in NEWLINE_TABLE_CASES + NEWLINE_EXTRA_CASES:
        run.add("dominant_newline", [text], ticket_store._dominant_newline(text))
    for data in [*TICKET_BYTES, None]:
        root = run.fresh()
        path = root / "T-1-x.md"
        if data is not None:
            path.write_bytes(data)
        run.add("ticket_newline", [None if data is None else data.hex()], ticket_store.ticket_newline(path))
    for data in TICKET_DIVERGENT_BYTES:
        root = run.fresh()
        (root / "T-1-x.md").write_bytes(data)
        run.skip("ticket_newline", lambda path=root / "T-1-x.md": ticket_store.ticket_newline(path))
    folder = run.fresh()
    (folder / "T-1-x.md").mkdir()
    run.skip("ticket_newline", lambda: ticket_store.ticket_newline(folder / "T-1-x.md"))

    # 머리말 글
    for fm_text in FRONTMATTERS:
        fm = yaml.safe_load(fm_text)
        for body in BODIES:
            for newline in NEWLINES:
                run.add("ticket_document", [fm_text, body, newline], ticket_store._ticket_document(fm, body, newline))

    # canonical ID
    for name, data in CANONICAL_CASES:
        root = run.fresh()
        path = root / name
        if data is not None:
            path.write_bytes(data)
        run.add("canonical_ticket_id", [name, None if data is None else data.hex()], ticket_store._canonical_ticket_id(path))
    folder = run.fresh()
    (folder / "T-0007-dir.md").mkdir()
    run.skip("canonical_ticket_id", lambda: ticket_store._canonical_ticket_id(folder / "T-0007-dir.md"))

    # 묶음 멤버
    for fm_text in CLUSTER_FRONTMATTERS:
        run.add("cluster_tickets", [fm_text], cluster_store.cluster_tickets(yaml.safe_load(fm_text)))

    # ls-files --stage 해석
    for output in STAGED_OUTPUTS:
        try:
            result = [[entry.path.as_posix(), entry.index_mode] for entry in repo_files._parse_staged_entries(output)]
        except repo_files.RepoFilesGitError as exc:
            result = raised(exc, {})
        run.add("parse_staged_entries", [output], result)
    return run


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [repo_coordinates.canonicalize_path_notation, repo_coordinates._normalize_relative,
           repo_coordinates._registered_lease_slot, repo_coordinates.normalize_repo_path, lease_store._load_lease_rows,
           lease_store.leased_sessions, lease_store.session_name, ticket_store._dominant_newline, ticket_store.ticket_newline,
           ticket_store._ticket_document, ticket_store._canonical_ticket_id, cluster_store.cluster_tickets,
           repo_files._parse_staged_entries]


def workspace_branch_lines() -> set[int]:
    """`normalize_repo_path` 의 `workspace` 갈래 본문 줄(4단계로 넘김) — 세지 않는다."""
    func = repo_coordinates.normalize_repo_path
    source = Path(func.__code__.co_filename).read_text(encoding="utf-8").splitlines()
    start = next(number for number in range(func.__code__.co_firstlineno, len(source) + 1)
                 if source[number - 1].strip() == "if workspace is not None:")
    end = next(number for number in range(start + 1, len(source) + 1) if source[number - 1].strip().startswith("records ="))
    return set(range(start + 1, end))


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
    skipped = workspace_branch_lines()
    missed = {}
    for func in TARGETS:
        path = Path(func.__code__.co_filename).resolve()
        lines = {line for line in code_lines(func.__code__) if (path, line) not in seen}
        if func is repo_coordinates.normalize_repo_path:
            lines -= skipped
        missed[func.__qualname__] = sorted(lines)
    return result, missed


dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731

with tempfile.TemporaryDirectory(prefix="gen-store-") as temporary:
    run, missed = traced(lambda: run_all(Path(temporary).resolve()))
lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
         for group, args, result in run.rows]
empty = [group for group in GROUPS if not any(row[0] == group for row in run.rows)]
if empty:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty)}")
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
print("cases", len(run.rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in run.rows if row[0] == group)} (다른 동작으로 뺀 입력 {run.divergent[group]})")
for name, numbers in missed.items():
    if numbers:
        print(f"  지나지 않은 줄 {name}: {numbers}")
print("지나지 않은 줄 합계", sum(len(numbers) for numbers in missed.values()))
