"""파이썬 설정·등록부 읽기(conf_schema·conf_store·areas_rules·areas_store)를 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_conf_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/conf_cases.hex` 다.

한 줄은 `함수 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON 이다. 파일을 읽는 함수(`local_config`, `load_strict`,
`parse_areas`, `registered_repos`, `row_for_prefix`)의 첫 인자는 파일 바이트의 hex 글이고 null 이면 파일이 없다. 결과는 반환값의
JSON(튜플은 목록, dict 는 [키, 값] 목록, set 은 정렬한 목록, None 은 null)이고, 파이썬이 예외로 끝나면
`{"raise": 예외 이름, "text": str(예외)}` 다(파일 경로는 `{path}` 로 바꿔 적는다). 끝에 대상 함수마다 지나지 않은 줄 수를 찍는다.
OS 오류 번호의 예외 이름 줄(`os_error_scan`, `os_error_name`)은 linux·windows 몫이 따로이고, 도는 OS 몫만 새로 만들며
다른 OS 몫은 저장소 자료(기본 출력 파일)에 있던 줄을 그대로 옮긴다(찍는 줄 수는 도는 OS 몫만 센다).
"""
import argparse
import json
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "conf_cases.hex"
PATH_MARK = "{path}"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import areas_rules, conf_schema  # noqa: E402
from pm_engine.infra import areas_store, conf_store, pm_paths  # noqa: E402


def plain(value):
    if isinstance(value, (tuple, list)):
        return [plain(item) for item in value]
    if isinstance(value, dict):
        return [[plain(k), plain(v)] for k, v in value.items()]
    if isinstance(value, (set, frozenset)):
        return sorted(plain(item) for item in value)
    return value


# ── 입력 ─────────────────────────────────────────────────────────────────

LEGACY_CONF = ("additional_reviewer_enabled=true\ndelegate_enabled=false\nregression_min_collected=40\n"
               "ctx_window_tokens_claude=200000\n")
ADAPTER_LEGACY_CONF = ("ctx_nudge_pct=91\nctx_stop_pct=90\nctx_window_tokens=12345\nctx_window_tokens_claude=54321\n"
                       "ctx.checkpoint_pct=91\nctx.precompact_pct=90\nctx.window_tokens=12345\n")
CONF_TEXTS = [
    "", "runtime.py=python3\n", "  project.name = pytest -q  \n", "# 주석\n\nproject.name=pytest -q\n",
    "그냥 문장\nproject.name=pytest -q\n", "project.name=pytest -q # 빠른\n", "identity.user=a\nidentity.user=b\n",
    "identity.user=a\nidentity.user=\n", "project.name=a=b\n", "a=1\nb=2\na=3\n", "=v\n", "=\n", " = \n", "k=\n",
    "a b=c d\n", "\tk\t=\tv\t\n", "   # 들여쓴 주석=1\n", "#k=v\n", "; k=v\n", "[section]\nk=v\n", "k = v = w\n",
    "k=v\r\nx=y\r\n", "k=v\rx=y\r", "k=v\r\nx=y\ny=z\r", "\ufeffruntime.py=python3\n", "\ufeff# c\nk=v\n",
    "k=\u00a0v\u00a0\n", "\u3000k\u3000=\u3000v\u3000\n", "k=v\x1f\n", "\x1fk=v\n", "k=a\x0bb\n", "k=a\x0cb=c\n",
    "k=a\x1cb=c\n", "k=a\x85b=c\n", "k=a\u2028b=c\n", "k=a\u2029b=c\n", "k=a\u200bb\n", "Runtime.Py=python3\n",
    "identity.user=first@example.com\nidentity.user=last@example.com\n", "k=" + "x" * 300 + "\n", "k=v", "\n\n\n",
    "user=me\n", "session=pm\nprefix=T\nproject.name=pytest -q\n", "runtime.py=python3\nproject.root=/home/u/proj\n",
    "runtime.py=python3\ndiff_cap.large=20000\n", "runtime.py=python3\ndelegate.code-reviewer.rounds_max=3\n",
    "runtime.py=python3\nadditional_reviewer.wave_budget=6\n",
    LEGACY_CONF, ADAPTER_LEGACY_CONF, "ctx_window_tokens_=1\n", "ctx_window_tokens_\u200b=1\n",
    "ctx_window_tokens_ claude =1\n", "user=a\nuser=b\n", "user=\n", "py=python3\ndate=2026\nsession=s\n",
    "project.name=pytest -q\nregression.min_collected=7000\n", "delegate_enabled=true\nproject_root=x\n",
]
INVALID_CONF_BYTES = [b"\xff\xfe\x00", b"k=\xea\xb0", b"k=\xea\xb0\n", b"k=\xc0\xaf\n", b"k=\xed\xa0\x80\n",
                      b"k=v\n\x80\n", b"\xef\xbb\xbfk=v\n\xff"]
AREAS_NEW = ("# Area Registry\n\n> per-repo 레지스트리.\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
             "|---|---|---|---|---|---|---|---|\n")
AREAS_TEXTS = [
    "", AREAS_NEW, AREAS_NEW + "| pm | PM | git@x:y.git |  | me | main |  | me@x |\n",
    AREAS_NEW + "| pm |  |  |  | me |  |  |  |\n| code |  | /tmp/code.git |  | me | main | main,develop |  |\n",
    "| prefix | area | owner |\n|---|---|---|\n| PAY | 결제 | me |\n| AUTH | 인증 | you |\n",
    "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| a | A | g |  | o |\n",
    "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| a | A | g |  | o | main | main | me |\n",
    "| repo | prefix | git | verify | owner | base |\n|---|---|---|---|---|---|\n| a | A | g |  | o | main | p | m | x | y |\n",
    "| Repo | PREFIX | Area_Owner |\n|:--|--:|:-:|\n| a |  | z |\n", "| repo | prefix |\n| a |\n| b | B | extra |\n",
    "  | repo | prefix |  \n|---|---|\n|a|A\n| b | B |\n", "| repo | prefix |\n| --- | --- |\n| a \\| b | c |\n",
    "|| repo || prefix ||\n||---||\n|| a || b ||\n", "|\n||\n| |\n| repo |\n| x |\n",
    "\ufeff| repo | prefix |\n|---|---|\n| a | A |\n| b | B |\n", "\ufeff# t\n| repo | prefix |\n|---|---|\n| a | A |\n",
    "| repo | prefix |\r\n|---|---|\r\n| a | A |\r\n", "| repo | prefix |\r|---|---|\r| a | A |\r",
    "| repo | repo | prefix |\n|---|---|---|\n| a | b | c |\n", "| repo | prefix |\n|---|---|\n| a | A |\n| a | B |\n| c | A |\n",
    "| repo | prefix |\n|---|---|\n|  | A |\n| b |  |\n", "| \u0130D | prefix |\n|---|---|\n| a | A |\n",
    "| repo | prefix |\n|- -|\n| a | A |\n", "| repo | prefix |\n| \u00a0 | \u3000A\u3000 |\n",
    "| repo | prefix |\n|---|---|\n| a | A\x0bB |\n", "텍스트 | 가운데 파이프\n| repo | prefix |\n|---|---|\n| a | A |\n",
    "| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|\n| r | p | g | v | o | b | pr | ao | x9 | x10 |\n",
    "| ΣΑΣ | prefix |\n|---|---|\n| a | b |\n", "|---|---|\n| repo | prefix |\n| a | A |\n",
]
INVALID_AREAS_BYTES = [b"| repo |\n|---|\n| \xff |\n", b"\xed\xa0\x80"]
# U+001C~U+001F 를 구분선 칸 안에 둔 줄(`|\x1f|`)은 넣지 않는다 — `\s` 글자 종류는 regex crate 를 따른다(roadmap 공통 규칙).
AREA_LINES = ["", "|", "||", "| a |", "|a|b|", " | a | b | ", "|---|", "|:--|--:|", "| --- | :-: |", "|-|-", "|- -|",
              "| - | x |", "a | b", "|a", "\u3000| a |\u3000", "| a |\x1f", "\x1f|---|\x1f", "|\u00a0|",
              "| a \\| b |", "|||a|||", "|  |  |", "|---|a|", "|-|", "|:|", "| \t |"]
PREFIXES = ["A", "B", "", "a", "NOPE", "PM", "PAY"]


def run_all(work: Path):
    rows = []

    def case(name, func, args):
        try:
            result = plain(func(*args))
        except Exception as exc:  # noqa: BLE001 — 파이썬이 예외로 끝나는 자리를 그대로 적는다
            result = {"raise": type(exc).__name__, "text": str(exc)}
        rows.append((name, list(args), result))

    counter = [0]

    def fresh_home():
        counter[0] += 1
        root = work / f"h{counter[0]}"
        (root / ".project_manager").mkdir(parents=True)
        return pm_paths.home_at(root)

    def file_case(name, data, call, extra=()):
        home = fresh_home()
        target = home.local_conf if name in ("local_config", "load_strict") else pm_paths.areas_file(home)
        if data is not None:
            target.write_bytes(data)
        try:
            result = plain(call(home, target, *extra))
        except Exception as exc:  # noqa: BLE001
            result = {"raise": type(exc).__name__, "text": str(exc).replace(str(target), PATH_MARK)}
        rows.append((name, [None if data is None else data.hex(), *extra], result))

    # 상수
    rows.append(("const", [], [plain(conf_schema.LEGACY_KEY_MAP), sorted(conf_schema.NON_BLOCKING_LEGACY_KEYS),
                               conf_schema.LEGACY_SUFFIX_PREFIX, plain(conf_schema.ADOPTER_OWNED_POINTERS),
                               list(areas_rules._AREAS_COLUMNS)]))
    # 순수 규칙 — local.conf
    for text in CONF_TEXTS:
        case("parse", conf_schema.parse, [text])
        values = conf_schema.parse(text)
        legacy = conf_schema.legacy_keys(values)
        case("legacy_keys", lambda v: conf_schema.legacy_keys(dict(v)), [plain(values)])
        if legacy:
            case("blocking_legacy", lambda l: conf_schema.blocking_legacy(dict(l)), [plain(legacy)])
            case("migration_lines", lambda l: conf_schema.migration_lines(dict(l)), [plain(legacy)])
            for where in (None, "/x/.project_manager/local.conf", "C:\\x\\local.conf"):
                case("legacy_error_message", lambda l, p: conf_schema.legacy_error_message(dict(l), p),
                     [plain(legacy), where])
    keys = sorted({*conf_schema.LEGACY_KEY_MAP, *(f"ctx_window_tokens_{h}" for h in conf_schema.HARNESS_CHOICES),
                   "ctx_window_tokens_", "ctx_window_tokens_x", "ctx_window_tokens_ x ",
                   "ctx_window_tokens_\u3000", "ctx_window_tokens_\u200b", "CTX_WINDOW_TOKENS_X", "runtime.py", "", "user ",
                   "harness.claude.ctx_window_tokens", "session", "x"})
    for key in keys:
        case("is_legacy_key", conf_schema.is_legacy_key, [key])
        case("legacy_replacement", conf_schema.legacy_replacement, [key])
    for retired in ("additional_reviewer_round_limit", "regression_min_collected"):
        case("migration_lines", lambda l: conf_schema.migration_lines(dict(l)), [[[retired, None]]])
    case("migration_lines", lambda l: conf_schema.migration_lines(dict(l)), [[["a", None], ["b", "c"]]])
    case("migration_lines", lambda l: conf_schema.migration_lines(dict(l)), [[]])
    case("blocking_legacy", lambda l: conf_schema.blocking_legacy(dict(l)), [[]])
    case("adopter_pointer_lines", conf_schema.adopter_pointer_lines, [])
    # 순수 규칙 — areas.md
    for line in AREA_LINES:
        case("split_areas_row", areas_rules._split_areas_row, [line])
    for header, cells in [(["repo", "prefix"], ["a"]), (["repo", "prefix"], ["a", "b", "c"]), ([], []), ([], ["x"]),
                          (["a", "a"], ["1", "2"]), (["repo"] * 9, ["1"] * 9), (["x"], [f"c{i}" for i in range(10)]),
                          (["repo", "prefix", "git"], ["a", "b"]), (["", ""], ["", ""])]:
        case("areas_row_dict", areas_rules._areas_row_dict, [header, cells])
    # 파일 읽기 — local.conf
    for text in CONF_TEXTS:
        data = text.encode("utf-8")
        file_case("local_config", data, lambda home, target: conf_store.local_config(home))
        file_case("load_strict", data, lambda home, target: (lambda r: {"values": r.values, "legacy": r.legacy,
                                                                        "path": str(r.path) == str(target)})(
            conf_store.load_strict(target)))
    for data in INVALID_CONF_BYTES:
        file_case("local_config", data, lambda home, target: conf_store.local_config(home))
        file_case("load_strict", data, lambda home, target: conf_store.load_strict(target).values)
    file_case("local_config", None, lambda home, target: conf_store.local_config(home))
    # 파일 읽기 — areas.md
    for text in AREAS_TEXTS:
        data = text.encode("utf-8")
        file_case("parse_areas", data, lambda home, target: areas_store._parse_areas(home)[1])
        file_case("registered_repos", data, lambda home, target: areas_store.registered_repos(home))
        for prefix in PREFIXES:
            file_case("row_for_prefix", data, lambda home, target, p: areas_store._areas_row_for_prefix(home, p), [prefix])
    for data in INVALID_AREAS_BYTES:
        file_case("parse_areas", data, lambda home, target: areas_store._parse_areas(home)[1])
    file_case("parse_areas", None, lambda home, target: areas_store._parse_areas(home)[1])
    file_case("registered_repos", None, lambda home, target: areas_store.registered_repos(home))
    file_case("row_for_prefix", None, lambda home, target, p: areas_store._areas_row_for_prefix(home, p), ["A"])
    return rows


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [conf_schema.parse, conf_schema.legacy_replacement, conf_schema.is_legacy_key, conf_schema.legacy_keys,
           conf_schema.blocking_legacy, conf_schema.assert_no_legacy, conf_schema.legacy_error_message,
           conf_schema.migration_lines, conf_schema.adopter_pointer_lines, conf_schema.LegacyConfKeyError.__init__,
           conf_store.load_strict, conf_store.load_checked_readable, conf_store.local_config,
           areas_rules._split_areas_row, areas_rules._areas_row_dict, areas_store._parse_areas,
           areas_store.registered_repos, areas_store._areas_row_for_prefix]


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
        lines = {line for line in code_lines(func.__code__) if (path, line) not in seen}
        doc_lines = set()
        if func.__doc__:
            first = func.__code__.co_firstlineno
            source = path.read_text(encoding="utf-8").splitlines()
            for number in range(first, first + len(source)):
                if '"""' in source[number - 1] and number > first:
                    end = number
                    if source[number - 1].count('"""') == 1:
                        end = next(n for n in range(number + 1, len(source) + 1) if '"""' in source[n - 1])
                    doc_lines = set(range(number, end + 1))
                    break
        missed[func.__qualname__] = sorted(lines - doc_lines)
    return result, missed


# ── OS 오류 번호 → 예외 이름 ──────────────────────────────────────────────
# 그 OS 의 Python 에서만 잴 수 있다. 도는 OS 몫만 새로 만들고 다른 OS 몫은 기존 자료의 줄을 그대로 둔다.
# `os_error_scan` 줄은 잰 범위 전체에서 이름이 `OSError` 가 아닌 번호 전부, `os_error_name` 줄은 그 번호들과
# 이름이 바뀌는 자리의 앞뒤 번호, 범위 양 끝이다.

OS_ERROR_ROWS = ("os_error_scan", "os_error_name")
OS_ERROR_RANGES = {"linux": 4095, "windows": 65535}


def current_os() -> str:
    if sys.platform == "win32":
        return "windows"
    if sys.platform.startswith("linux"):
        return "linux"
    sys.exit(f"OS 오류 이름 자료는 linux·windows 에서만 만든다: {sys.platform}")


def os_error_name(os_name: str, number: int) -> str:
    # Windows 는 Win32 번호를 넷째 인자로 준다(Python 이 errno 로 바꾼 뒤 이름을 고른다).
    error = OSError(None, "m", None, number) if os_name == "windows" else OSError(number, "m")
    return type(error).__name__


def os_error_rows(os_name: str):
    last = OS_ERROR_RANGES[os_name]
    names = [os_error_name(os_name, number) for number in range(last + 1)]
    named = [[number, name] for number, name in enumerate(names) if name != "OSError"]
    picked = {0, last}
    for number in range(last):
        if names[number] != names[number + 1]:
            picked |= {number, number + 1}
    rows = [("os_error_scan", [os_name, 0, last], named)]
    rows += [("os_error_name", [os_name, number], names[number]) for number in sorted(picked)]
    return rows


def kept_os_error_lines(os_name: str) -> list[str]:
    """저장소 자료(`DEFAULT_OUT`)에서 다른 OS 몫 줄. `--out` 을 다른 곳에 줘도 같은 줄을 가져온다."""
    if not DEFAULT_OUT.exists():
        return []
    kept = []
    for line in DEFAULT_OUT.read_text(encoding="utf-8").splitlines():
        name, args_hex, _ = line.split("\t")
        if name in OS_ERROR_ROWS and json.loads(bytes.fromhex(args_hex))[0] != os_name:
            kept.append(line)
    return kept


dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731


def lines_of(rows) -> list[str]:
    return [f"{name}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
            for name, args, result in rows]


with tempfile.TemporaryDirectory(prefix="gen-conf-") as temporary:
    rows, missed = traced(lambda: run_all(Path(temporary)))
this_os = current_os()
os_rows = os_error_rows(this_os)
# 줄 순서: 공통 줄, linux 몫, windows 몫. 어느 OS 에서 만들어도 같은 자리에 같은 바이트가 온다.
os_lines = sorted(lines_of(os_rows) + kept_os_error_lines(this_os),
                  key=lambda line: json.loads(bytes.fromhex(line.split("\t")[1]))[0])
out = lines_of(rows) + os_lines
rows += os_rows
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print("cases", len(rows))
for name in dict.fromkeys(row[0] for row in rows):
    print(f"  {name} {sum(1 for row in rows if row[0] == name)}")
for name, lines in missed.items():
    if lines:
        print(f"  지나지 않은 줄 {name}: {lines}")
print("지나지 않은 줄 합계", sum(len(lines) for lines in missed.values()))
