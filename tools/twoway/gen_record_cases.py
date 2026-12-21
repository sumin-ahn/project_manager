"""파이썬 슬롯·task 기록 규칙(대여 기록 다시 쓰기, 할 일 문서, task 이름, 슬롯 번호, 시각 글)을 입력마다 돌린 결과를 hex 로 적는다
(Rust 대조 입력).

사용: python3 tools/twoway/gen_record_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/record_cases.txt` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON 이고 파일 바이트는 hex 글(null 이면 파일이 없다)이다.
결과는 반환값의 JSON 이고, 파이썬이 예외로 끝나면 `{"raise": 예외 이름, "text": str(예외)}` 다(대여 기록 다시 쓰기는 오류 여부만
대조하므로 `{"raise": 예외 이름}`). 할 일 문서 경로는 `{todo}` 자리 글로 바꾼다.
묶음:
- record_rewrite: 대여 기록 바이트를 시험 홈에 쓰고 잠금 안에서 `_write_records(_read_records_strict)` 뒤
  `_write_tasks(_read_tasks_strict)` 를 한 결과 파일 글.
- todo_doc: 할 일 문서 바이트를 쓰고 할 일 잠금 안에서 `_write_todo_doc(_read_todo_doc)` 를 한 결과 파일 글.
- task_name: `task_rules._validate_task_name(name, registered_repos)`.
- slot_numbers: `identity_args.slot_number_for_repo`·`normalize_slot_value`·`_row_slot_numbers`.
- iso_time: 순간(초, 마이크로초)과 오프셋(초)의 `isoformat(timespec="seconds")`(OS 시간대 함수를 부르지 않는 꼴).
Rust 판이 Python 판과 다르게 가는 입력(설계 "Python 판과 다른 동작" 의 옛 칸, 글 아닌 칸, Rust 한계, u64 넘침)은 파이썬으로 돌려
지나지 않은 줄을 없애되 자료에 적지 않고 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍는다. 끝에 대상 함수마다 지나지 않은 줄 수와
"지나지 않은 줄 합계 N" 을 찍는다. 자료에 0건인 묶음이 있거나 자료 글에 이 PC 의 임시 폴더·인터프리터 경로가 들어가면 실패로 끝난다.
"""
import argparse
import datetime
import json
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "record_cases.txt"
TODO_MARK = "{todo}"
TASK = "job"
GROUPS = ("record_rewrite", "todo_doc", "task_name", "slot_numbers", "iso_time")

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import identity_args, task_rules, worktree_records  # noqa: E402
from pm_engine.infra import pm_paths, pool_store, task_store  # noqa: E402


# ── 입력 ─────────────────────────────────────────────────────────────────

def deep(depth: int) -> str:
    return "[" * depth + "]" * depth


ROW = '{"slot": "work/a_1", "repo": "a", "session": "t1", "started": "2026-12-10T00:00:00+00:00", "state": "leased"}'
GIT = ('{"base": {"branch": "main", "commit": "c0"}, "branch": "t1", "head": "h1", '
       '"submodules": [{"path": "v", "pin": "p"}], "recorded_at": "2026-12-10T09:00:00+09:00", "future": [1, 2.5, null]}')
TASK_ROW = '{"name": "t1", "prefix": null, "session": "", "started": "2026-12-10T00:00:00+00:00"}'


def record(leases: str | None = None, tasks: str | None = None, extra: str = "") -> bytes:
    parts = []
    if leases is not None:
        parts.append(f'"leases": [{leases}]')
    if tasks is not None:
        parts.append(f'"tasks": [{tasks}]')
    if extra:
        parts.append(extra)
    return ("{" + ", ".join(parts) + "}").encode("utf-8")


# (설명, 대여 기록 바이트, Python 판과 다른 동작인가). 바이트 None 은 파일 없음.
RECORDS = [
    ("없음", None, False),
    ("빈 객체", b"{}", False),
    ("빈 leases", record(""), False),
    ("빈 tasks", record(None, ""), False),
    ("한 줄 쓰기 꼴", record(ROW, TASK_ROW).replace(b"\n", b""), False),
    ("들여쓰기 2 원본", json.dumps(json.loads(record(ROW, TASK_ROW)), indent=2).encode() + b"\n", False),
    ("기본값 채움", record('{"slot": "work/a_1", "repo": "a"}'), False),
    ("state 없음과 idle", record('{"slot": "s1", "repo": "a", "session": "x"}, {"slot": "s2", "repo": "a", "state": "idle"}'), False),
    ("git 있음", record(ROW[:-1] + f', "git": {GIT}}}'), False),
    ("git null", record(ROW[:-1] + ', "git": null}'), False),
    ("git 글 아닌 값", record(ROW[:-1] + ', "git": false}, ' + ROW[:-1] + ', "git": [1]}'), False),
    ("role readonly", record(ROW[:-1] + ', "role": "readonly"}'), False),
    ("role work", record(ROW[:-1] + ', "role": "work"}'), False),
    ("bound 참", record(ROW[:-1] + ', "bound": true}'), False),
    ("bound 거짓", record(ROW[:-1] + ', "bound": false}'), False),
    ("bound 참 값들", record(ROW[:-1] + ', "bound": 1}, ' + ROW[:-1] + ', "bound": "x"}, ' + ROW[:-1] + ', "bound": [0]}'), False),
    ("bound 거짓 값들", record(ROW[:-1] + ', "bound": 0}, ' + ROW[:-1] + ', "bound": ""}, ' + ROW[:-1] + ', "bound": null}, '
                            + ROW[:-1] + ', "bound": 0.0}'), False),
    ("verify", record(ROW[:-1] + ', "verify": "command: make"}, ' + ROW[:-1] + ', "verify": null}'), False),
    ("키 순서 뒤섞임", record('{"state": "idle", "future": 1, "repo": "a", "verify": "v", "slot": "s", "role": "readonly", '
                             '"bound": true, "git": {"z": 1, "a": 2}, "started": "t", "session": ""}'), False),
    ("모르는 키", record(ROW[:-1] + ', "test_cmd": "make", "task": "x", "future_key": {"nested": [1, 2]}}'), False),
    ("모든 값 종류", record(ROW[:-1] + ', "x": [null, true, false, 0, -1, 1.5, 1e16, 1e-05, -0.0, NaN, Infinity, -Infinity, '
                                      '123456789012345678901234567890123456789012, "", {}, []]}'), False),
    ("한글과 escape", record('{"slot": "work/가_1", "repo": "가", "session": "작업 \\"따옴표\\" \\\\ \\t \\n \\u0001 \\u2028 '
                              '\U0001F600", "started": "t", "state": "leased"}', '{"name": "한글 작업", "prefix": "가", '
                              '"session": "s", "started": "t"}'), False),
    ("ASCII escape 입력", record('{"slot": "work/\\uac00_1", "repo": "\\uac00", "session": "\\ud83d\\ude00", "started": "\\u0074", '
                                '"state": "\\u006ceased"}'), False),
    ("최상위 모르는 키 순서", b'{"z": 1, "tasks": [], "a": {"b": [1]}, "leases": [], "m": null}', False),
    ("leases 없고 tasks 있음", record(None, TASK_ROW, '"other": {"x": 1}'), False),
    ("tasks 없고 leases 있음", record(ROW, None, '"other": []'), False),
    ("task 행 값들", record(None, '{"name": "a"}, {"name": "b", "prefix": "P", "session": 5, "started": "s", "future": {}}, '
                                 '{"name": "c", "session": null}, {"name": "d", "prefix": ""}, {"name": "e", "session": "x"}'), False),
    ("task 모르는 키", record(None, '{"name": "a", "zeta": 1, "prefix": null, "alpha": [2], "session": "", "started": "t"}'), False),
    ("같은 키", b'{"leases": [{"slot": "s", "repo": "a", "slot": "s2", "session": "x"}], "leases": [], "tasks": []}', False),
    ("행 안 같은 키", record('{"slot": "s", "repo": "a", "state": "idle", "state": "leased", "git": {"a": 1, "a": 2}}'), False),
    ("CRLF 원본", b'{\r\n  "leases": [\r\n    {"slot": "s", "repo": "a"}\r\n  ]\r\n}\r\n', False),
    ("깊이 128", record(ROW, None, '"x": ' + deep(127)), False),
    ("빈 파일", b"", False),
    ("JSON 깨짐", b"{not json", False),
    ("BOM", b"\xef\xbb\xbf" + record(ROW), False),
    ("UTF-8 아님", b'{"leases": [{"slot": "\xff", "repo": "a"}]}', False),
    ("최상위 배열", b"[]", False),
    ("최상위 글", b'"x"', False),
    ("leases 객체", b'{"leases": {}}', False),
    ("leases null", b'{"leases": null}', False),
    ("tasks 객체", b'{"tasks": {}}', False),
    ("행이 객체 아님", record("1"), False),
    ("slot 없음", record('{"repo": "a"}'), False),
    ("repo 없음", record('{"slot": "s"}'), False),
    ("task 행이 객체 아님", record(None, '"t1"'), False),
    ("task 이름 빈 글", record(None, '{"name": ""}'), False),
    ("task 이름 없음", record(None, '{"prefix": "P"}'), False),
    ("task 이름 거짓 값", record(None, '{"name": 0}'), False),
    # 다른 동작(자료에 적지 않음)
    ("옛 branch", record(ROW[:-1] + ', "branch": "old"}'), True),
    ("옛 pid", record(ROW[:-1] + ', "pid": 7}'), True),
    ("옛 task 칸", record(None, '{"name": "a", "open": true, "pid": 1, "todos": [], "started": "t"}'), True),
    ("session null", record('{"slot": "s", "repo": "a", "session": null}'), True),
    ("slot 정수", record('{"slot": 1, "repo": "a"}'), True),
    ("repo 정수", record('{"slot": "s", "repo": 2}'), True),
    ("state 거짓", record('{"slot": "s", "repo": "a", "state": false}'), True),
    ("started 정수", record('{"slot": "s", "repo": "a", "started": 1}'), True),
    ("role null", record('{"slot": "s", "repo": "a", "role": null}'), True),
    ("verify 정수", record('{"slot": "s", "repo": "a", "verify": 1}'), True),
    ("task 이름 정수", record(None, '{"name": 5}'), True),
    ("task prefix 정수", record(None, '{"name": "a", "prefix": 1}'), True),
    ("task started null", record(None, '{"name": "a", "started": null}'), True),
    ("깊이 129", record(ROW, None, '"x": ' + deep(128)), True),
    ("대리 코드", record(ROW[:-1] + ', "x": "\\ud800"}'), True),
]

# 엔진 꼴 등록 시각 — 다시 쓰기와 next_id 검사 행은 행 검사를 지나야 그 갈래에 닿는다(Rust 판은 엔진 꼴이 아닌 created 를 거절한다).
CREATED = "2026-12-10T00:00:00+00:00"
CREATED_JSON = json.dumps(CREATED).encode()

# (설명, 할 일 문서 바이트, Python 판과 다른 동작인가). 바이트 None 은 파일 없음(task 폴더만 있다).
TODO_DOCS = [
    ("없음", None, False),
    ("빈 문서", b'{"next_id": 1, "todos": []}', False),
    ("행 둘", json.dumps({"next_id": 3, "todos": [
        {"id": 1, "text": "첫 할 일", "created": CREATED},
        {"id": 2, "text": "\"따옴표\" \\ \t 탭 \U0001F600", "created": CREATED, "done": None, "x": [1.5, True]}]},
        ensure_ascii=False, indent=2).encode() + b"\n", False),
    ("키 순서와 모르는 키", b'{"todos": [{"created": ' + CREATED_JSON + b', "text": "t", "id": 4, "z": {}}], "z": 1, "next_id": 9}', False),
    ("ASCII escape", b'{"next_id": 2, "todos": [{"id": 1, "text": "\\uac00\\u0001", "created": "\\u0032' + CREATED[1:].encode() + b'"}]}', False),
    ("CRLF", b'{\r\n "next_id": 2,\r\n "todos": [{"id": 1, "text": "t", "created": ' + CREATED_JSON + b'}]\r\n}\r\n', False),
    ("음수 id", b'{"next_id": -1, "todos": [{"id": -5, "text": "t", "created": ' + CREATED_JSON + b'}, {"id": -2, "text": "t", "created": '
     + CREATED_JSON + b'}]}', False),
    ("큰 정수", ('{"next_id": 1' + "0" * 45 + ', "todos": [{"id": ' + "9" * 45 + ', "text": "t", "created": "' + CREATED + '"}]}').encode(), False),
    ("같은 키", b'{"next_id": 0, "todos": [], "next_id": 5}', False),
    ("빈 파일", b"", False),
    ("JSON 깨짐", b"{", False),
    ("BOM", b'\xef\xbb\xbf{"next_id": 1, "todos": []}', False),
    ("UTF-8 아님", b'{"next_id": 1, "todos": [], "x": "\xff"}', False),
    ("배열", b"[]", False),
    ("todos 없음", b'{"next_id": 1}', False),
    ("todos 객체", b'{"next_id": 1, "todos": {}}', False),
    ("행이 객체 아님", b'{"next_id": 2, "todos": [1]}', False),
    ("id 참거짓", b'{"next_id": 2, "todos": [{"id": true, "text": "t", "created": "c"}]}', False),
    ("id 실수", b'{"next_id": 2, "todos": [{"id": 1.0, "text": "t", "created": "c"}]}', False),
    ("id 없음", b'{"next_id": 2, "todos": [{"text": "t", "created": "c"}]}', False),
    ("text 글 아님", b'{"next_id": 2, "todos": [{"id": 1, "text": null, "created": "c"}]}', False),
    ("created 없음", b'{"next_id": 2, "todos": [{"id": 1, "text": "t"}]}', False),
    ("둘째 행 어긋남", b'{"next_id": 3, "todos": [{"id": 1, "text": "t", "created": ' + CREATED_JSON + b'}, {"id": 2, "text": 3, "created": '
     + CREATED_JSON + b'}]}', False),
    ("next_id 없음", b'{"todos": []}', False),
    ("next_id 참거짓", b'{"next_id": true, "todos": []}', False),
    ("next_id 글", b'{"next_id": "1", "todos": []}', False),
    ("next_id 실수", b'{"next_id": 1.0, "todos": []}', False),
    ("next_id 0", b'{"next_id": 0, "todos": []}', False),
    ("next_id 같음", b'{"next_id": 2, "todos": [{"id": 2, "text": "t", "created": ' + CREATED_JSON + b'}]}', False),
    ("next_id 작음", b'{"next_id": 1, "todos": [{"id": 1, "text": "t", "created": ' + CREATED_JSON + b'}, {"id": 3, "text": "t", "created": '
     + CREATED_JSON + b'}]}', False),
    ("깊이 129", ('{"next_id": 1, "todos": [], "x": ' + deep(128) + "}").encode(), True),
    ("대리 코드", b'{"next_id": 1, "todos": [], "x": "\\ud800"}', True),
]

REPOS = [[], ["code"], ["other", "code"], ["a.b"], ["가"]]
NAMES = ["job", "t1", "payments-refactor", "결제_리팩터", "a_2_3", "T-0355work", "", " ", "\t", "a b", "a\tb", " job", "job ",
         "a　b", "a b", "a b", "a\x1cb", "a\x85b", "a\nb", "foo)bar", "(x)", "x(", "a/b", "a\\b", "/abs", ".hidden",
         ".", "..", "...", "a.", "code_1", "code_12", "code_", "code_x", "code_１", "Code_1", "a.b_1", "axb_1", "가_3",
         "other_1code", "code_1_2", "CON", "nul", "ab:c", "x" * 200, "\U0001F600"]

SLOT_VALUES = [None, "", "work/code_1", "work/code_1/", "work\\code_1", " work/code_1 ", "work/code_01", "work/code_٣",
               "work/code_１", "work/code_", "work/code_1x", "work/Code_1", "work/other_1", "work/code_1/sub", ".", "/",
               "//", "work//code_1", "code_7", "\twork/code_2\n", 0, 5, True, False, [], ["x"], {"k": "v"}, 1.5, 0.0,
               "work/code_" + "9" * 19]
SESSION_VALUES = [None, "", "code_3", "code_0", "code_２", "t1", "code_3 ", 3, True, ["code_3"]]
SLOT_REPOS = ["code", "a.b", "가"]
SLOT_DIVERGENT = [("code", "work/code_" + "9" * 20, None), ("code", None, "code_" + "9" * 25)]

# 순간(초, 마이크로초)과 오프셋(초).
INSTANTS = [(0, 0), (1, 999999), (-1, 0), (86399, 500000), (951782400, 0), (1781000000, 123456), (1798761599, 999999),
            (1798761600, 0), (4107542399, 0), (4107542400, 0), (-2000000000, 0), (2147483647, 0), (32503679999, 0),
            (1772953199, 0), (1772953200, 0), (1793512799, 0), (1793512800, 0)]
OFFSETS = [0, 1, -1, 3600, -3600, 32400, 19815, -19815, 30472, -18000, 50400, -43200, 86399, -86399, 1800, 59]


# ── 실행 ─────────────────────────────────────────────────────────────────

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


def raised(exc: BaseException, marks: dict[str, str]) -> dict:
    text = str(exc)
    for path, mark in marks.items():
        text = text.replace(path, mark)
    return {"raise": type(exc).__name__, "text": text}


def rewrite_record(root: Path, data: bytes | None) -> dict:
    home = pm_paths.home_at(root)
    path = pm_paths.leases_file(home)
    if data is not None:
        path.write_bytes(data)
    with pool_store._lease_lock(home):
        pool_store._write_records(home, pool_store._read_records_strict(home))
        pool_store._write_tasks(home, pool_store._read_tasks_strict(home))
    return {"file": path.read_bytes().decode("utf-8")}


def rewrite_todo(root: Path, data: bytes | None) -> dict:
    home = pm_paths.home_at(root)
    path = pm_paths.task_todo_file(home, TASK)
    path.parent.mkdir(parents=True)
    if data is not None:
        path.write_bytes(data)
    with task_store._task_todo_lock(home, TASK):
        task_store._write_todo_doc(home, TASK, task_store._read_todo_doc(home, TASK))
    return {"file": path.read_bytes().decode("utf-8")}


def slot_numbers(repo: str, slot, session) -> dict:
    return {"slot_number": identity_args.slot_number_for_repo(repo, slot),
            "normalized": identity_args.normalize_slot_value(slot),
            "row": sorted(identity_args._row_slot_numbers(repo, slot, session))}


def iso_time(secs: int, micros: int, offset: int) -> str:
    instant = datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc) + datetime.timedelta(seconds=secs, microseconds=micros)
    return instant.astimezone(datetime.timezone(datetime.timedelta(seconds=offset))).isoformat(timespec="seconds")


def run_all(work: Path) -> Run:
    run = Run(work)
    for _label, data, divergent in RECORDS:
        root = run.fresh()
        if divergent:
            run.skip("record_rewrite", lambda root=root, data=data: rewrite_record(root, data))
            continue
        try:
            result = rewrite_record(root, data)
        except Exception as exc:  # noqa: BLE001
            result = {"raise": type(exc).__name__}
        run.add("record_rewrite", [None if data is None else data.hex()], result)

    for _label, data, divergent in TODO_DOCS:
        root = run.fresh()
        if divergent:
            run.skip("todo_doc", lambda root=root, data=data: rewrite_todo(root, data))
            continue
        try:
            result = rewrite_todo(root, data)
        except Exception as exc:  # noqa: BLE001
            result = raised(exc, {str(pm_paths.task_todo_file(pm_paths.home_at(root), TASK)): TODO_MARK})
        run.add("todo_doc", [None if data is None else data.hex()], result)

    for name in NAMES:
        if name[1:2] == ":":
            sys.exit(f"Windows 와 다른 OS 에서 결과가 갈리는 이름(둘째 글자 `:`)은 자료에 넣지 않는다: {name!r}")
        for repos in REPOS:
            try:
                task_rules._validate_task_name(name, repos)
                result = None
            except worktree_records.InvalidTaskName as exc:
                result = raised(exc, {})
            run.add("task_name", [name, repos], result)
    run.add("task_name", ["code_1", None], None)  # registered_repos 기본값(None) 갈래

    for repo in SLOT_REPOS:
        for slot in SLOT_VALUES:
            for session in SESSION_VALUES:
                run.add("slot_numbers", [repo, slot, session], slot_numbers(repo, slot, session))
    for repo, slot, session in SLOT_DIVERGENT:
        run.skip("slot_numbers", lambda repo=repo, slot=slot, session=session: slot_numbers(repo, slot, session))

    for secs, micros in INSTANTS:
        for offset in OFFSETS:
            run.add("iso_time", [secs, micros, offset], iso_time(secs, micros, offset))
    return run


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [worktree_records.Lease.from_dict, worktree_records.Lease.to_dict, worktree_records.Task.from_dict,
           worktree_records.Task.to_dict, pool_store._read_records_raw_strict, pool_store._read_records_strict,
           pool_store._read_tasks_strict, pool_store._write_records, pool_store._write_tasks, pool_store._write_records_raw,
           task_store._read_todo_doc, task_store._write_todo_doc, task_rules._validate_todo_doc, task_rules._validate_task_name,
           identity_args.slot_number_for_repo, identity_args.normalize_slot_value, identity_args._row_slot_numbers]


def code_of(func):
    return getattr(func, "__func__", func).__code__


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def windows_drive_lines() -> set[int]:
    """`_validate_task_name` 의 `Path(name).name != name` 갈래 본문 줄 — Windows 드라이브 꼴 이름(`C:x`)에서만 닿고 그 이름은
    OS 마다 자료가 갈려 입력에 넣지 않으므로 세지 않는다(그 갈래는 Rust `task_rules::tests` 가 `Os::Windows` 로 단언한다)."""
    code = code_of(task_rules._validate_task_name)
    source = Path(code.co_filename).read_text(encoding="utf-8").splitlines()
    start = next(number for number in range(code.co_firstlineno, len(source) + 1)
                 if source[number - 1].strip() == "if Path(name).name != name:")
    return {start + 1}


def traced(run):
    files = {Path(code_of(func).co_filename).resolve() for func in TARGETS}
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
    skipped = windows_drive_lines()
    missed = {}
    for func in TARGETS:
        code = code_of(func)
        path = Path(code.co_filename).resolve()
        lines = {line for line in code_lines(code) if (path, line) not in seen}
        if func is task_rules._validate_task_name:
            lines -= skipped
        missed[func.__qualname__] = sorted(lines)
    return result, missed


dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731

with tempfile.TemporaryDirectory(prefix="gen-record-") as temporary:
    work = Path(temporary).resolve()
    run, missed = traced(lambda: run_all(work))
    lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
             for group, args, result in run.rows]
    # 자료에 OS 마다 달라지는 값(이 PC 의 임시 폴더, 인터프리터 경로)이 들어가지 않았는가.
    # 자료 글은 JSON 이라 표지도 JSON 글 꼴로 찾는다(Windows 경로의 역사선은 JSON 에서 두 번 적힌다).
    markers = [dumps(marker)[1:-1] for marker in (str(work), temporary, sys.executable, str(arguments.engine))]
    leaked = [(group, args) for group, args, result in run.rows if any(marker in dumps([args, result]) for marker in markers)]
    if leaked:
        sys.exit(f"자료에 이 PC 의 경로가 들어갔다: {leaked[:3]}")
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
