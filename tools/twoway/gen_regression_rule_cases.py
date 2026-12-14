"""회귀·라이브 시험 기록 순수 판정(R4-04)의 Python 결과를 입력마다 적는다 (Rust 대조 입력 `regression_rule_parity.rs`).

사용: python3 -B tools/twoway/gen_regression_rule_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/regression_rule_cases.hex` 다.

한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다(R4-01 `gen_drules_cases.py` 와 같은 꼴). 입력은 인자 목록이다.
결과는 `json.dumps(ensure_ascii=False, separators=(",", ":"))` 꼴이고, 결과 줄 읽기는 `[payload, 사유]`, 칸 판정은
`[passed, status, rc, head, collected, note]` 다. 칸 판정은 `_run_platform_cells` 를 칸 하나로 돌려(명령 실행·HEAD 읽기·시계를
대역으로) 그 칸과 출력 줄의 사유를 읽는다. `_core_record_stale` 의 `os.path.abspath` 는 그대로 두면 Windows 에서 다른 글이 되므로
입력 트리를 그대로 돌려주는 대역으로 바꾼다(Rust 는 이미 절대 경로인 글을 받는다). 키 모음이 다른 core 기록(D3)과 `session` 이 든
라이브 시험 기록(D9)은 Python 과 다르게 가므로 싣지 않는다. 0줄 묶음은 실패로 끝난다. 환경 변수를 읽지 않으므로 어느 환경에서 만들어도
같은 바이트다.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다
import argparse
import contextlib
import io
import json
import types
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "regression_rule_cases.hex"
BUNDLES = ("stale", "green", "label", "marker", "cell", "record", "rev")
TREE = "/w/app_1"
HEAD = "0123456789abcdef0123456789abcdef01234567"
OTHER = "fedcba9876543210fedcba9876543210fedcba98"
COMMAND = "make check"
FIXED_TS = "2026-12-10T00:00:00+00:00"
MIN_SHORT_REV = 7

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.app import regression

regression.os = types.SimpleNamespace(path=types.SimpleNamespace(abspath=lambda path: path))
regression.clock = types.SimpleNamespace(now_utc=lambda: FIXED_TS)

rows: list[tuple[str, str, object, object]] = []


def add(bundle: str, name: str, inputs: list, result: object) -> None:
    rows.append((bundle, name, inputs, result))


def core(**changes) -> dict:
    record = {"head": HEAD, "status": "pass", "rc": 0, "conf_anchor": TREE, "command": COMMAND, "ts": FIXED_TS}
    record.update(changes)
    return record


# ── stale ──
stale_inputs = [
    (core(), TREE, HEAD, COMMAND, None),
    (core(conf_anchor="/w/other"), TREE, HEAD, COMMAND, None),
    (core(head=OTHER), TREE, HEAD, COMMAND, None),
    (core(head=None), TREE, HEAD, COMMAND, None),
    (core(head=5), TREE, HEAD, COMMAND, None),
    (core(head="short"), TREE, "x", COMMAND, None),
    (core(command="make other"), TREE, HEAD, COMMAND, None),
    (core(ts=""), TREE, HEAD, COMMAND, None),
    (core(ts=5), TREE, HEAD, COMMAND, None),
    (core(ts=None), TREE, HEAD, COMMAND, None),
    ({**core(), "session": "t1"}, TREE, HEAD, COMMAND, "t1"),
    ({**core(), "session": "t2"}, TREE, HEAD, COMMAND, "t1"),
    ({**core(), "session": None}, TREE, HEAD, COMMAND, "t1"),
    ({**core(head=OTHER), "session": "t2"}, TREE, HEAD, COMMAND, "t1"),
    (core(conf_anchor=None, head=OTHER, command="x"), TREE, HEAD, COMMAND, None),
]
for data, tree, head, command, session in stale_inputs:
    add("stale", "core_record_stale", [data, tree, head, command, session],
        regression._core_record_stale(data, tree, head, command, session=session))

# ── green ──
for changes in [{}, {"status": "fail"}, {"rc": 1}, {"rc": False}, {"rc": True}, {"rc": "0"}, {"rc": 0.0}, {"rc": None},
                {"status": None}, {"status": "PASS"}, {"rc": -1}]:
    data = core(**changes)
    add("green", "core_record_green", [data], regression._core_record_green(data))

# ── label ──
for label, state, rc in [("t1@work/app_1", "red", 3), ("t1@work/app_1", "missing", None), ("a@b", "stale", 0),
                         ("a@b", "red", "head-drift"), ("a@b", "red", "broken-sidecar"), ("작업@work/x", "stale", None),
                         ("a@b", "red", -15)]:
    add("label", "slot_state_label", [label, state, rc], regression._slot_state_label(label, state, rc))

# ── marker ──
PREFIX = regression.PM_QA_RESULT_PREFIX
good = PREFIX + json.dumps({"platform": "arm", "head": HEAD, "status": "pass", "collected": 3})
marker_inputs = [
    "", "no marker\n", good, good + "\n", "x\r\n" + good + "\r\n", "x\r" + good + "\r", good + "\n" + good + "\n",
    PREFIX + "{broken", PREFIX, PREFIX + "[1, 2]", PREFIX + "\"text\"", PREFIX + "null", PREFIX + "{}",
    PREFIX + '{"platform": "arm", "head": "x", "status": "pass"}',
    PREFIX + '{"platform": "arm", "head": "x", "status": "pass", "collected": 1, "extra": 2}',
    PREFIX + '{"platform": "a", "platform": "b", "head": "x", "status": "pass", "collected": 1}',
    PREFIX + '{"platform": "arm", "head": "x", "status": "pass", "collected": 1} trailing',
    PREFIX + '{"platform": "arm", "head": "x", "status": "pass", "collected": 1,}',
    " " + good, good + " tail", PREFIX + '{"platform": "\\u00e9", "head": "x", "status": "pass", "collected": 1}',
]
for stdout in marker_inputs:
    add("marker", "platform_marker", [stdout], list(regression._platform_marker(stdout)))


# ── cell ──
def cell_verdict(name: str, expected: str, rc: int, stdout: str, host: str) -> list:
    regression._run_regression_cmd = lambda _command, _cwd, _env: (rc, stdout, "")
    regression.git = types.SimpleNamespace(_git_head_at=lambda _cwd: host)
    printed = io.StringIO()
    with contextlib.redirect_stdout(printed):
        cells, passed, _rc = regression._run_platform_cells(((name, "cmd"),), "/w", expected, {}, core_passed=True,
                                                            head_after_core=expected)
    cell = cells[0]
    line = printed.getvalue().splitlines()[-1]
    note = line.split(" — ", 1)[1] if " — " in line else ""
    return [passed, cell["status"], cell["rc"], cell["head"], cell["collected"], note]


def payload(**changes) -> str:
    data = {"platform": "arm", "head": HEAD, "status": "pass", "collected": 3}
    data.update(changes)
    return PREFIX + json.dumps(data) + "\n"


cell_inputs = [
    ("arm", HEAD, 0, payload(), HEAD),
    ("arm", HEAD, 2, payload(), HEAD),
    ("arm", HEAD, -9, "", HEAD),
    ("arm", HEAD, 0, payload(), OTHER),
    ("arm", HEAD, 0, payload(), ""),
    ("arm", HEAD, 0, "", HEAD),
    ("arm", HEAD, 0, payload() * 2, HEAD),
    ("arm", HEAD, 0, PREFIX + "{bad\n", HEAD),
    ("arm", HEAD, 0, payload(platform="win"), HEAD),
    ("arm", HEAD, 0, payload(platform=None), HEAD),
    ("arm", HEAD, 0, payload(head=OTHER), HEAD),
    ("arm", HEAD, 0, payload(head=5), HEAD),
    ("arm", HEAD, 0, payload(status="fail"), HEAD),
    ("arm", HEAD, 0, payload(collected=0), HEAD),
    ("arm", HEAD, 0, payload(collected=-1), HEAD),
    ("arm", HEAD, 0, payload(collected=True), HEAD),
    ("arm", HEAD, 0, payload(collected=1.5), HEAD),
    ("arm", HEAD, 0, payload(collected="3"), HEAD),
    ("arm", HEAD, 0, payload(collected=None), HEAD),
    ("arm", HEAD, 0, payload(status="pass", collected=2 ** 70), HEAD),
    ("arm", HEAD, 0, "x\r\n" + payload().replace("\n", "\r\n"), HEAD),
]
for name, expected, rc, stdout, host in cell_inputs:
    add("cell", "platform_cell_verdict", [name, expected, rc, stdout, host], cell_verdict(name, expected, rc, stdout, host))


# ── record ──
def cell(name: str, **changes) -> dict:
    data = {"name": name, "command": f"{name}-full", "head": HEAD, "status": "pass", "rc": 0, "collected": 3, "ts": FIXED_TS}
    data.update(changes)
    return data


def live(**changes) -> dict:
    data = {"head": HEAD, "status": "pass", "rc": 0, "conf_anchor": TREE, "ts": FIXED_TS,
            "platforms": [cell("arm"), cell("windows")]}
    data.update(changes)
    return data


COMMANDS = [["arm", "arm-full"], ["windows", "windows-full"]]
record_inputs = [
    (live(), TREE, HEAD, COMMANDS),
    ({**live(), "extra": 1}, TREE, HEAD, COMMANDS),
    ({key: value for key, value in live().items() if key != "ts"}, TREE, HEAD, COMMANDS),
    (live(status="fail"), TREE, HEAD, COMMANDS),
    (live(head=OTHER), TREE, HEAD, COMMANDS),
    (live(rc=1), TREE, HEAD, COMMANDS),
    (live(rc=True), TREE, HEAD, COMMANDS),
    (live(rc=False), TREE, HEAD, COMMANDS),
    (live(ts=""), TREE, HEAD, COMMANDS),
    (live(conf_anchor="/w/other"), TREE, HEAD, COMMANDS),
    (live(conf_anchor=None), TREE, HEAD, COMMANDS),
    (live(platforms="x"), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("windows"), cell("arm")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm"), cell("windows", command="changed")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", extra=1), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", status="fail"), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", status="not-run"), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", head=OTHER), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", rc=False), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", rc=1), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", collected=0), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", collected=True), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[cell("arm", ts=""), cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=["x", cell("windows")]), TREE, HEAD, COMMANDS),
    (live(platforms=[]), TREE, HEAD, []),
    (live(), TREE, HEAD, []),
]
for data, anchor, head, commands in record_inputs:
    add("record", "platform_record_problem", [data, anchor, head, commands],
        regression._platform_record_problem(data, anchor, head, tuple(tuple(item) for item in commands)))

# ── rev ── (Python `_live_test_check` 의 식을 그대로 옮긴 비교)
for rev, head in [(HEAD, HEAD), (HEAD[:7], HEAD), (HEAD[:8], HEAD), (HEAD[:6], HEAD), ("", HEAD), (OTHER[:7], HEAD),
                  (HEAD, None), (HEAD[:7], 5), (HEAD[:7], ""), (HEAD + "0", HEAD), ("0123456", "0123456")]:
    add("rev", "live_test_rev_matches", [rev, head],
        len(rev) >= MIN_SHORT_REV and isinstance(head, str) and head.startswith(rev))


def to_hex(value: object) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8").hex()


counts = {bundle: 0 for bundle in BUNDLES}
lines = []
for bundle, name, inputs, result in rows:
    counts[bundle] += 1
    lines.append(f"{bundle}\t{name}\t{to_hex(inputs)}\t{to_hex(result)}\n")
for bundle, count in counts.items():
    print(f"{bundle}: {count}")
empty = [bundle for bundle, count in counts.items() if count == 0]
if empty:
    sys.exit(f"0줄 묶음: {empty}")
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_bytes("".join(lines).encode("utf-8"))
print(f"{len(lines)}줄 → {arguments.out}")
