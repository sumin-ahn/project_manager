"""파이썬 `difflib.SequenceMatcher`·`unified_diff` 결과를 hex 로 적는다 (Rust `pydifflib` 대조 입력, R6-03).

사용: python3 -B tools/twoway/gen_difflib_cases.py [--out <파일>]
기본 출력은 `crates/pm-pycompat/tests/fixtures/difflib_cases.txt` 다.

한 줄은 `묶음<TAB>글 a hex<TAB>글 b hex<TAB>opcodes(autojunk 켬) JSON hex<TAB>opcodes(autojunk 끔) JSON hex<TAB>
묶은 opcodes(n=3, autojunk 켬) JSON hex<TAB>unified_diff hex` 다. 두 글은 `splitlines(keepends=True)` 로 줄을 나눈 뒤 쓴다(Rust 는
`py_splitlines`). unified_diff 는 `"".join(difflib.unified_diff(a, b, "a", "b@latest"))` 이다. 묶음은 같음, 빈 쪽, 끝 줄바꿈 없음,
200줄 이상 흔한 원소, 유니코드, `\\x0c` 줄 경계, 고정 씨앗 무작위다. 마지막 줄에 `difflib 비교 자료 줄 {N}` 을 찍고, 0건인 묶음이
있으면 rc 1 로 끝난다. 자료에는 OS 마다 달라지는 값이 없다(입력은 이 파일의 글과 고정 씨앗뿐이다).
"""
import argparse
import difflib
import json
import random
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-pycompat" / "tests" / "fixtures" / "difflib_cases.txt"
RANDOM_STATE = 20261211
RANDOM_CASES = 300
GROUPS = ("same", "empty", "no_eol", "popular", "unicode", "formfeed", "random")
CONTEXT = 3


def lines(count: int, prefix: str = "line") -> str:
    return "".join(f"{prefix} {index}\n" for index in range(count))


def popular_pair() -> tuple[str, str]:
    """`b` 가 200줄 이상이고 한 줄(`}`)이 1% 넘게 나온다(autojunk 가 b2j 에서 뺀다)."""
    a = "".join(("}\n" if index % 7 == 0 else f"v{index}\n") for index in range(240))
    b = "".join(("}\n" if index % 5 == 0 else f"v{index}\n") for index in range(260))
    return a, b


def random_text(rng: random.Random) -> str:
    alphabet = ["a\n", "b\n", "c\n", "}\n", "{\n", "x", "  key: 1\n", "\n", "é\n"]
    return "".join(rng.choice(alphabet) for _ in range(rng.randint(0, 40)))


def cases() -> list[tuple[str, str, str]]:
    found = [
        ("same", "", ""),
        ("same", "a\nb\n", "a\nb\n"),
        ("same", lines(30), lines(30)),
        ("empty", "", "a\n"),
        ("empty", "a\nb\n", ""),
        ("empty", "", "x"),
        ("no_eol", "a\nb", "a\nb\n"),
        ("no_eol", "a\nb\n", "a\nc"),
        ("no_eol", "x", "y"),
        ("popular", *popular_pair()),
        ("popular", lines(250, "p"), lines(250, "p").replace("p 100\n", "q 100\n")),
        ("popular", "}\n" * 210, "}\n" * 205 + "z\n"),
        ("unicode", "가\n나\n다\n", "가\n라\n다\n"),
        ("unicode", "😀 smile\n sep\n", "😀 smile\n"),
        ("formfeed", "a\x0cb\nc\n", "a\nb\nc\n"),
        ("formfeed", "a\rb\r\nc", "a\nb\nc"),
        ("same", lines(10), lines(10).replace("line 5\n", "LINE 5\n")),
        ("same", lines(20), lines(20).replace("line 2\n", "").replace("line 17\n", "LINE 17\n")),
    ]
    rng = random.Random(RANDOM_STATE)
    for _ in range(RANDOM_CASES):
        found.append(("random", random_text(rng), random_text(rng)))
    return found


def opcodes(a: list[str], b: list[str], autojunk: bool) -> list:
    return [list(code) for code in difflib.SequenceMatcher(None, a, b, autojunk=autojunk).get_opcodes()]


def hexed(text: str) -> str:
    return text.encode("utf-8").hex()


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    arguments = parser.parse_args()
    rows = []
    for group, text_a, text_b in cases():
        a, b = text_a.splitlines(keepends=True), text_b.splitlines(keepends=True)
        grouped = [[list(code) for code in group_codes]
                   for group_codes in difflib.SequenceMatcher(None, a, b).get_grouped_opcodes(CONTEXT)]
        diff = "".join(difflib.unified_diff(a, b, "a", "b@latest"))
        rows.append("\t".join([group, hexed(text_a), hexed(text_b), hexed(json.dumps(opcodes(a, b, True))),
                               hexed(json.dumps(opcodes(a, b, False))), hexed(json.dumps(grouped)), hexed(diff)]))
    counts = {group: sum(1 for row in rows if row.split("\t")[0] == group) for group in GROUPS}
    empty = [group for group, count in counts.items() if count == 0]
    if empty:
        sys.stderr.write(f"0건인 묶음: {', '.join(empty)}\n")
        return 1
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(("\n".join(rows) + "\n").encode("utf-8"))
    print(f"difflib 비교 자료 줄 {len(rows)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
