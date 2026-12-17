"""파이썬 `tomllib.loads` 결과를 hex 로 적는다 (Rust `pytomllib`·`adapter_documents` 대조 입력, R6-03).

사용: python3 -B tools/twoway/gen_toml_cases.py [--out <파일>]
기본 출력은 `crates/pm-core/tests/fixtures/toml_cases.txt` 다.

한 줄은 `묶음<TAB>TOML 글 hex<TAB>결과` 이고 결과는 `ok:<키 정렬 JSON hex>` 또는 `error:<str(TOMLDecodeError) hex>` 다. 날짜·시각은
`str()` 글로 싣는다(Rust 판도 같은 글을 낸다). 묶음은 값 종류, 글 표기, 표·점 키, 배열, 날짜·시각, 출하 `.codex/config.toml`, 거절이다.
Rust 판만 다르게 끝나는 입력(겹침 깊이 81 이상. Python 3.12 는 배열 400 겹까지 읽고 500 겹에서 `RecursionError`)은 자료에 넣지 않고
"다른 동작으로 뺀 입력 N" 을 찍는다. 마지막 줄에 `toml 비교 자료 줄 {N}` 을 찍고, tomllib 이 없거나(3.11 미만) 0건인 묶음이 있으면 rc 1 로 끝난다.
"""
import argparse
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "toml_cases.txt"
SHIPPED_CONFIG = REPO_ROOT / "templates" / "codex" / ".codex" / "config.toml"
GROUPS = ("values", "strings", "tables", "arrays", "datetimes", "shipped", "reject")
RUST_MAX_DEPTH = 80

CASES = {
    "values": [
        "a = 1\nb = -0\nc = +17\nd = 1_000_000\ne = 0xDEAD_beef\nf = 0o755\ng = 0b1101\n",
        "f1 = 1.0\nf2 = -3.5e-2\nf3 = 6.626e-34\nf4 = 9_224_617.445_991\nf5 = 5e+22\nf6 = 1e06\n",
        "i = inf\nj = -inf\nk = +inf\nn = nan\nm = -nan\np = +nan\n",
        "t = true\nf = false\n",
        "big = 99999999999999999999999999999999999999999999\nneg = -99999999999999999999999999999999999999999999\n",
        "x = 0.0\ny = -0.0\nz = 1e-400\nw = 1e400\n",
    ],
    "strings": [
        's = "tab\\there \\"q\\" \\\\ \\u00e9 \\U0001F600"\n',
        "l = 'C:\\Users\\nodejs'\nq = '<\\i\\c*\\s*>'\n",
        's = """\nRoses are red\nViolets are blue"""\n',
        's = """\\\n       The quick brown \\\n\n\n       fox."""\n',
        "s = '''\nfirst\n  second\n'''\n",
        's = """Here are two quotation marks: "". Simple enough."""\nt = """""five"""""\n',
        "s = '''''That,' she said, 'is still pointless.'''''\n",
        '"quoted key" = 1\n\'literal key\' = 2\n"" = 3\n',
        "a = \"x\"\r\nb = 'y'\r\n",
        "# 한글 주석\n\"키\" = \"값\"\n",
    ],
    "tables": [
        "[table]\nkey = 1\n[table.sub]\nk = 2\n",
        '[dog."tater.man"]\ntype.name = "pug"\n',
        "[a.b.c]\n[ d.e.f ]\n[ g .  h  . i ]\n[ j . \"ʞ\" . 'l' ]\n",
        "[x.y.z.w]\n[x]\nq = 1\n",
        'name = "Orange"\nphysical.color = "orange"\nphysical.shape = "round"\nsite."google.com" = true\n',
        "fruit.apple.smooth = true\nfruit.orange = 2\n",
        "[fruit]\napple.color = \"red\"\napple.taste.sweet = true\n[fruit.apple.texture]\nsmooth = true\n",
        "[[products]]\nname = \"Hammer\"\n[[products]]\n[[products]]\nname = \"Nail\"\n",
        "[[fruits]]\nname = \"apple\"\n[fruits.physical]\ncolor = \"red\"\n[[fruits.varieties]]\nname = \"red delicious\"\n[[fruits]]\nname = \"banana\"\n",
        "a = { b = 1, c.d = 2, e = { f = [1, 2] } }\nempty = {}\n",
    ],
    "arrays": [
        "a = [ 1, 2, 3 ]\nb = [ \"red\", 'yellow', \"\"\"x\"\"\" ]\nc = [ [ 1, 2 ], [3, 4, 5] ]\n",
        "d = [ \"all\", 'strings', \"\"\"are the same\"\"\", '''type''' ]\ne = [ 0.1, 0.2, 0.5, 1, 2, 5 ]\n",
        "f = [ { x = 1, y = 2, z = 3 }, { x = 7, y = 8, z = 9 }, { x = 2, y = 4, z = 8 } ]\n",
        "g = [\n  1,\n  2, # c\n  3,\n]\nh = [\n\n]\n",
        "i = [ [ ], [[ ]], [ [ [ 1 ] ] ] ]\n",
        "j = " + "[" * RUST_MAX_DEPTH + "]" * RUST_MAX_DEPTH + "\n",
        # 키 조각도 Rust 판 상한까지는 같은 값이다(넘는 입력은 Rust 만 오류, 다른 동작).
        "[" + ".".join(["h"] * RUST_MAX_DEPTH) + "]\n",
        "[" + ".".join(["h"] * (RUST_MAX_DEPTH // 2)) + "]\n" + ".".join(["k"] * (RUST_MAX_DEPTH // 2)) + " = 1\n",
    ],
    "datetimes": [
        "odt1 = 1979-05-27T07:32:00Z\nodt2 = 1979-05-27T00:32:00-07:00\nodt3 = 1979-05-27T00:32:00.999999-07:00\nodt4 = 1979-05-27 07:32:00Z\n",
        "ldt1 = 1979-05-27T07:32:00\nldt2 = 1979-05-27T00:32:00.5\nld1 = 1979-05-27\nlt1 = 07:32:00\nlt2 = 00:32:00.999999123\n",
        "leap = 2024-02-29\nt = 1979-05-27t07:32:00z\n",
        "a = [1979-05-27, 07:32:00]\n",
        "z0 = 1979-05-27T07:32:00-00:00\nz1 = 1979-05-27T07:32:00+00:00\nz2 = 1979-05-27T07:32:00-00:01\n",
    ],
    "reject": [
        "a = 1\na = 2\n",
        "[a]\n[a]\n",
        "[a]\nb = 1\n[a.b]\n",
        "a = {b = 1}\na.c = 2\n",
        "[fruit]\napple.color = \"red\"\n[fruit.apple]\n",
        "a = [1]\n[[a]]\n",
        "[a\n",
        "a = { b = 1,\n c = 2 }\n",
        "a = { b = 1, }\n",
        "a = \"\\e\"\n",
        "a = \"\\x41\"\n",
        "a = 2023-02-30\n",
        "a = 1979-05-27T25:00:00\n",
        "a = 01\n",
        "a = 1__0\n",
        "a = 1.\n",
        "a = .5\n",
        "a = \"x\nb\"\n",
        "a = 'x\x00'\n",
        "a\n",
        "= 1\n",
        "a = 1 b = 2\n",
        "a = [1 2]\n",
        "a = \"\"\"\nunterminated\n",
        "a = \"\\uD800\"\n",
        "a = 1\r\n\rb = 2\n",
        "a = tru\n",
        "a.b = 1\na = 2\n",
        "[a]\nb.c = 1\n[x]\n[a.b]\n",
    ],
}

TOO_DEEP = ["j = " + "[" * (RUST_MAX_DEPTH + 1) + "]" * (RUST_MAX_DEPTH + 1) + "\n",
            "j = " + "{a = " * (RUST_MAX_DEPTH + 1) + "1" + " }" * (RUST_MAX_DEPTH + 1) + "\n"]


def jsonable(value):
    if isinstance(value, dict):
        return {key: jsonable(item) for key, item in value.items()}
    if isinstance(value, list):
        return [jsonable(item) for item in value]
    if isinstance(value, (str, bool, int, float)) or value is None:
        return value
    return str(value)


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    arguments = parser.parse_args()
    try:
        import tomllib
    except ImportError:
        sys.stderr.write("tomllib 이 없다(Python 3.11 이상이 필요하다)\n")
        return 1
    cases = dict(CASES)
    cases["shipped"] = [SHIPPED_CONFIG.read_bytes().decode("utf-8")]
    rows = []
    for group in GROUPS:
        for text in cases[group]:
            try:
                result = "ok:" + json.dumps(jsonable(tomllib.loads(text)), ensure_ascii=False, sort_keys=True).encode("utf-8").hex()
            except tomllib.TOMLDecodeError as error:
                result = "error:" + str(error).encode("utf-8").hex()
            rows.append(f"{group}\t{text.encode('utf-8').hex()}\t{result}")
    excluded = 0
    for text in TOO_DEEP:
        try:
            tomllib.loads(text)
        except (tomllib.TOMLDecodeError, RecursionError):
            pass
        excluded += 1
    counts = {group: sum(1 for row in rows if row.split("\t")[0] == group) for group in GROUPS}
    empty = [group for group, count in counts.items() if count == 0]
    if empty:
        sys.stderr.write(f"0건인 묶음: {', '.join(empty)}\n")
        return 1
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(("\n".join(rows) + "\n").encode("utf-8"))
    print(f"다른 동작으로 뺀 입력 {excluded}")
    print(f"toml 비교 자료 줄 {len(rows)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
