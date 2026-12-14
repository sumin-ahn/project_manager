"""동아시아 문자 폭 갈래 표(Rust `width_table.rs`)와 console 폭 비교 자료(`width_cases.txt`)를 만든다.

사용: python3 tools/twoway/gen_width_table.py [--out <폴더>]

`--out` 을 주면 두 파일을 그 폴더 아래 같은 상대 자리(`crates/pm-pycompat/…`)에 쓴다(다시 만든 바이트를 저장소 파일과 맞댈 때).

폭 갈래 표는 코드 포인트마다 (결합 여부, 넓음 여부)를 `unicodedata.combining`·`unicodedata.east_asian_width` 로 정해 같은 갈래가
이어지는 구간으로 묶고, 둘 다 아닌 구간을 뺀 것이다. 비교 자료의 `console` 묶음은 엔진 함수 `console._display_width(chr(cp))` 를
모든 코드 포인트(대리 코드 제외)에 불러 얻은 폭의 연속 구간이고, `local_conf` 묶음은 키 표의 폭 함수
`local_conf._display_width(chr(cp))`(넓음 2, 그 밖 1, 결합 글자를 빼지 않는다)의 연속 구간이다(표와 다른 원천이라 규칙 옮김 실수를 잡는다). Python 3.12 와
unicodedata 15.0.0 이 아니면 종료 코드 1 로 거절한다. 어느 묶음이 0줄이어도 종료 코드 1 이다. 다시 돌리면 같은 바이트다.
"""
import sys
import unicodedata
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
TABLE_PATH = Path("crates") / "pm-pycompat" / "src" / "width_table.rs"
CASES_PATH = Path("crates") / "pm-pycompat" / "tests" / "fixtures" / "width_cases.txt"
REQUIRED_PYTHON = (3, 12)
REQUIRED_UNICODE = "15.0.0"
COMBINING = 1
WIDE = 2
WIDE_CLASSES = ("W", "F")
SURROGATES = range(0xD800, 0xE000)
LAST_CODE_POINT = 0x10FFFF
CONSOLE_GROUP = "console"
LOCAL_CONF_GROUP = "local_conf"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
if sys.version_info[:2] != REQUIRED_PYTHON or unicodedata.unidata_version != REQUIRED_UNICODE:
    print(f"[중단] Python {REQUIRED_PYTHON[0]}.{REQUIRED_PYTHON[1]} 과 unicodedata {REQUIRED_UNICODE} 가 필요하다 "
          f"(지금 {sys.version_info[0]}.{sys.version_info[1]}, {unicodedata.unidata_version})", file=sys.stderr)
    sys.exit(1)
sys.path.insert(0, str(REPO_ROOT / ".project_manager" / "tools"))
from pm_engine.infra import console  # noqa: E402
from pm_engine.cli import local_conf  # noqa: E402

args = sys.argv[1:]
if not (args == [] or (len(args) == 2 and args[0] == "--out")):
    print("사용: python3 tools/twoway/gen_width_table.py [--out <폴더>]", file=sys.stderr)
    sys.exit(2)
OUT_ROOT = Path(args[1]).resolve() if args else REPO_ROOT
TABLE_OUT = OUT_ROOT / TABLE_PATH
CASES_OUT = OUT_ROOT / CASES_PATH


def code_points():
    for cp in range(LAST_CODE_POINT + 1):
        if cp not in SURROGATES:
            yield cp


def width_class(ch: str) -> int:
    value = COMBINING if unicodedata.combining(ch) else 0
    if unicodedata.east_asian_width(ch) in WIDE_CLASSES:
        value |= WIDE
    return value


def runs(value_of) -> list[tuple[int, int, int]]:
    """같은 값이 이어지는 구간(대리 코드 자리에서 끊긴다. 대리 코드는 Rust `char` 가 아니다)."""
    result: list[tuple[int, int, int]] = []
    for cp in code_points():
        value = value_of(chr(cp))
        if result and result[-1][2] == value and result[-1][1] + 1 == cp:
            result[-1] = (result[-1][0], cp, value)
        else:
            result.append((cp, cp, value))
    return result


classes = [run for run in runs(width_class) if run[2] != 0]
console_runs = runs(console._display_width)
local_conf_runs = runs(local_conf._display_width)
if not classes or not console_runs or not local_conf_runs:
    print("[중단] 만든 묶음이 비었다", file=sys.stderr)
    sys.exit(1)

table_lines = [
    "//! `tools/twoway/gen_width_table.py` 가 만든다(손으로 고치지 않는다). Python 3.12, unicodedata 15.0.0.",
    "//! (시작, 끝, 갈래) — 갈래는 `COMBINING`(결합 등급 0 아님)·`WIDE`(east_asian_width W·F) 비트. 둘 다 아닌 구간은 없다.",
    "",
    f"pub(crate) static WIDTH_CLASSES: [(u32, u32, u8); {len(classes)}] = [",
]
table_lines += [f"    (0x{start:04X}, 0x{end:04X}, {value})," for start, end, value in classes]
table_lines += ["];", ""]
TABLE_OUT.parent.mkdir(parents=True, exist_ok=True)
CASES_OUT.parent.mkdir(parents=True, exist_ok=True)
TABLE_OUT.write_bytes("\n".join(table_lines).encode("utf-8"))
case_lines = [f"{group}\t{start:04X}\t{end:04X}\t{value}"
              for group, group_runs in ((CONSOLE_GROUP, console_runs), (LOCAL_CONF_GROUP, local_conf_runs))
              for start, end, value in group_runs]
CASES_OUT.write_bytes(("\n".join(case_lines) + "\n").encode("utf-8"))
print(f"폭 표 구간 {len(classes)}, 비교 자료 줄 {len(case_lines)}")
