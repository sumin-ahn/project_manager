"""파이썬 `json.dumps(json.loads(글), ensure_ascii=False[, indent=2])` 결과를 hex 로 적는다 (Rust `pyjson::dumps` 대조 입력).

사용: python3 tools/twoway/gen_json_cases.py [--out <파일>]
기본 출력은 `crates/pm-pycompat/tests/fixtures/json_dump_cases.txt` 다.

한 줄은 `묶음 이름<TAB>입력 JSON 글 hex<TAB>들여쓰기 2 결과 hex<TAB>한 줄 결과 hex` 다. 묶음은 값 종류, 글 escape, 겹침, 키 순서와
같은 키, 실수 표기(고정 씨앗의 무작위 실수, 17자리 반올림 경계 300개, 2^-1074 부터 2^1023 까지 2의 거듭제곱과 그 양옆 실수), 큰
정수다. Rust 판만 읽지 못하는 입력(겹침 깊이 129,
짝 없는 대리 코드, 공통 규칙)은 파이썬으로 돌리되 자료에 적지 않고 "다른 동작으로 뺀 입력 N" 을 찍는다. 자료에 0건인 묶음이
있으면 실패로 끝난다. 자료에는 OS 마다 달라지는 값이 들어가지 않는다(입력은 이 파일의 글과 고정 씨앗뿐이다).
"""
import argparse
import decimal
import json
import random
import struct
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-pycompat" / "tests" / "fixtures" / "json_dump_cases.txt"
RANDOM_STATE = 20261210
RANDOM_FLOAT_COUNT = 3000
ROUNDING_TIE_COUNT = 300
GROUPS = ("kinds", "strings", "nesting", "keys", "floats", "integers")
MAX_DEPTH = 128

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()


def deep(depth: int, inner: str = "") -> str:
    return "[" * depth + inner + "]" * depth


KINDS = ["null", "true", "false", "0", "-0", "1", "-1", "1.5", "\"\"", "\"x\"", "[]", "{}", "[null, true, false]",
         "{\"a\": null, \"b\": true, \"c\": false, \"d\": 0, \"e\": 0.0, \"f\": \"\", \"g\": [], \"h\": {}}",
         " [ 1 , 2 ] ", "\n{\r\n\"x\"\t:\ttrue}\n", "NaN", "Infinity", "-Infinity", "[NaN, Infinity, -Infinity]",
         json.dumps({"leases": [{"slot": "work/a_1", "repo": "a", "session": "t", "started": "2026-12-10T00:00:00+00:00",
                                 "state": "leased", "git": {"base": {"branch": "main", "commit": "x"}, "submodules": [],
                                                            "recorded_at": "z"}, "role": "readonly", "bound": True,
                                 "verify": "pytest", "future": [1, 2.5, None]}], "tasks": [], "other": {}})]
CONTROL = "".join(chr(code) for code in range(0x20))
STRINGS = [json.dumps(CONTROL), json.dumps(CONTROL, ensure_ascii=False), "\"\\\"\"", "\"\\\\\"", "\"\\/\"", "\"/\"",
           "\"\\u007f\"", "\"\x7f\"", "\"\\u0080\\u0085\\u00a0\"", "\"\\u2028\\u2029\"", "\"\\ufeff\"", "\"\\uffff\"",
           "\"가힣 한글\"", "\"\\uac00\"", "\"\U0001F600\"", "\"\\ud83d\\ude00\"", "\"\U0010FFFF\"", "\"\\udbff\\udfff\"",
           "\"\\b\\f\\n\\r\\t\"", "\"a\\u2028b\"", "\"\\u0000\"", "\"\\u001f\"", "\"\\u0020\"", "\"tab\\there\"",
           json.dumps("섞임 \"따옴표\" \\ 역빗금 \t 탭 \n 줄 \x01 제어 \U0001F600 그림", ensure_ascii=False),
           json.dumps("섞임 \"따옴표\" \\ 역빗금 \t 탭 \n 줄 \x01 제어 \U0001F600 그림"),
           json.dumps({"\u0000": "\x1f", "키 \"\\": ["\u2028", "\U0001F600"]}, ensure_ascii=False)]
NESTING = ["[[]]", "[{}]", "{\"a\": []}", "{\"a\": {}}", "{\"a\": [1, {\"b\": []}, [], {}]}", "[[[[[]]]]]",
           "{\"k\": {\"k\": {\"k\": null}}}", deep(MAX_DEPTH), deep(MAX_DEPTH - 1, "1"), "{\"a\":" * 100 + "1" + "}" * 100,
           "[[1, [2, [3, {\"x\": [4, {}]}]]], {\"y\": [[], [[]]]}]"]
NESTING_DIVERGENT = [deep(MAX_DEPTH + 1), "{\"a\":" * (MAX_DEPTH + 1) + "1" + "}" * (MAX_DEPTH + 1)]
KEYS = ["{\"b\": 1, \"a\": 2}", "{\"a\": 1, \"a\": 2, \"b\": 3}", "{\"z\": 1, \"y\": 2, \"z\": 3}", "{\"\": \"\"}",
        "{\"가\": \"나\", \"\\u0000\": 1}", "{\"2\": 1, \"10\": 2, \"1\": 3}", "{\"a\": {\"b\": 1, \"a\": 2, \"b\": 3}}",
        "[{\"x\": 1, \"x\": [1, 2]}, {\"x\": {}}]", "{\"B\": 1, \"a\": 2, \"A\": 3, \"\\u00e9\": 4, \"e\": 5}"]
STRINGS_DIVERGENT = ["\"\\ud800\"", "\"\\udc00\"", "[\"a\\ud83d\"]", "{\"\\udfff\": 1}"]
FLOAT_SPELLINGS = ["0.0", "-0.0", "1.0", "1.50", "1e5", "1E5", "1e+5", "1e-5", "1E-05", "0.1", "0.30000000000000004", "1e16",
                   "1e15", "123456789012345678.0", "1e400", "-1e400", "1e-400", "5e-324", "2.2250738585072014e-308",
                   "1.7976931348623157e308", "0.0001", "0.00001", "100.0", "1e22", "1e21", "9007199254740993.0", "4.35",
                   "2.675", "1e-7", "12345.678e-3", "1993382510735221.2", "-118860293375883.62", "-76964799111760.125",
                   "901923353816701.25", "9999999999999998.0", "1e17", "0.000123456789", "123456789.123456789"]
INTEGERS = ["9223372036854775807", "-9223372036854775808", "18446744073709551616",
            "170141183460469231731687303715884105727", "-170141183460469231731687303715884105728",
            "170141183460469231731687303715884105728", "-170141183460469231731687303715884105729", "1" + "0" * 60,
            "-" + "9" * 4300, "9" * 4300, "123456789012345678", "[1, -2, 300000000000000000000000000000000000000000]"]


def random_floats(rng: random.Random) -> list[str]:
    """무작위 비트의 유한 실수를 repr 과 `%.17g` 두 철자로."""
    texts = []
    while len(texts) < RANDOM_FLOAT_COUNT * 2:
        value = struct.unpack("<d", struct.pack("<Q", rng.getrandbits(64)))[0]
        if value != value or value in (float("inf"), float("-inf")):
            continue
        texts.append(repr(value))
        long = "%.17g" % value
        texts.append(long if ("e" in long or "." in long) else long + ".0")
    return texts


def rounding_ties(rng: random.Random) -> list[str]:
    """가장 짧은 표기가 17자리이고 18번째 자리에서 정확히 반으로 갈리는 실수(Python repr 은 짝수 쪽).

    정수 부분 N 과 2 진 분수 f 의 합 N + f 를 만들어 정확한 10진 값이 18자리이고 끝이 5 인 것만 남긴다.
    """
    fractions = [0.25, 0.75, 0.125, 0.375, 0.625, 0.875]
    found: dict[float, None] = {}
    while len(found) < ROUNDING_TIE_COUNT:
        whole = rng.randint(10**13, 9 * 10**15)
        value = float(whole) + rng.choice(fractions)
        if rng.random() < 0.5:
            value = -value
        digits = decimal.Decimal(value).as_tuple().digits
        shortest = repr(value).replace("-", "").replace(".", "").lstrip("0")
        if len(digits) == 18 and digits[-1] == 5 and len(shortest) == 17:
            found[value] = None
    # 값마다 두 철자: repr(17자리)과 정확한 10진 값(18자리).
    return [text for value in found for text in (repr(value), str(decimal.Decimal(value)))]


def powers_of_two() -> list[str]:
    """2^-1074 부터 2^1023 까지 거듭제곱마다 `[바로 아래 실수, 2^e, 바로 위 실수]` 배열 글 하나.

    2의 거듭제곱은 아래쪽 반올림 간격이 위쪽의 절반이라 가장 짧은 표기의 마지막 자리 고르기가 어긋나기 쉽다(예: 2^-24).
    """
    texts = []
    for exponent in range(-1074, 1024):
        bits = struct.unpack("<Q", struct.pack("<d", 2.0**exponent))[0]
        neighbours = [struct.unpack("<d", struct.pack("<Q", bits + step))[0] for step in (-1, 0, 1)]
        texts.append("[" + ", ".join(repr(value) for value in neighbours if value != 0.0) + "]")
    return texts


def cases() -> tuple[list[tuple[str, str]], int]:
    rng = random.Random(RANDOM_STATE)
    rows = [("kinds", text) for text in KINDS]
    rows += [("strings", text) for text in STRINGS]
    rows += [("nesting", text) for text in NESTING]
    rows += [("keys", text) for text in KEYS]
    rows += [("floats", text) for text in FLOAT_SPELLINGS + random_floats(rng) + rounding_ties(rng) + powers_of_two()]
    rows += [("integers", text) for text in INTEGERS]
    divergent = len(NESTING_DIVERGENT) + len(STRINGS_DIVERGENT)
    for text in NESTING_DIVERGENT + STRINGS_DIVERGENT:
        json.loads(text)  # 파이썬은 읽는다(Rust 판만 읽지 못한다) — 자료에 적지 않는다
    return rows, divergent


def hexed(text: str) -> str:
    return text.encode("utf-8").hex()


rows, divergent = cases()
lines = []
for group, text in rows:
    value = json.loads(text)
    lines.append("\t".join([group, hexed(text), hexed(json.dumps(value, ensure_ascii=False, indent=2)),
                            hexed(json.dumps(value, ensure_ascii=False))]))
empty = [group for group in GROUPS if not any(group == row[0] for row in rows)]
print("cases", len(lines))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in rows if row[0] == group)}")
print(f"  다른 동작으로 뺀 입력 {divergent}")
print("빈 묶음", len(empty))
if empty:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty)}")
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
