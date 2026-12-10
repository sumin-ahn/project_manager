"""파이썬 설정·등록부 쓰기와 검증 값 표기(conf_schema 키 표·_set_conf_keys, conf_store, areas_store·areas_registry 쓰기,
areas_rules, verify_rules)를 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_conf_write_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/conf_write_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다(`gen_conf_cases.py` 와 같은 꼴). 결과의 튜플은 목록, None 은 null,
예외는 `{"raise": 이름, "text": 글}` 이다. 파일 묶음은 작업 폴더에 `.project_manager/board/tickets/` 를 둔 홈을 만들어 Python 함수를
부르고, 파일 첫 인자는 파일 바이트의 hex(null 은 파일 없음)다. 경로는 `{conf}`(local.conf), `{home}`(홈 뿌리)로 바꿔 적는다.
`origin_secret` 묶음은 git 답(최상위 = 홈, origin = 입력 주소, HEAD = main 브랜치)만 바꿔 `areas_registry.self_repo_coordinates` 를
부른 결과다. 모든 행은 엔진 함수가 낸 값이고, 생성기가 고치는 것은 P4 의 `runtime.py=` 줄 빼기와 경로 바꿔 적기뿐이다.

Rust 판과 맞추는 조정(3단계 설계 P4): 시작할 때 키 표와 `KNOWN_KEYS` 에서 `runtime.py` 를 빼고, init 의 인터프리터 탐지를 고정 글로
바꾼 뒤 결과에서 그 `runtime.py=` 줄을 뺀다. Python 판과 다르게 가는 입력(설계 D11·D12·D13·D15·D16)과 Rust 에 꼴이 없는 입력(모르는
검증 층, 빈 `delegate.` 뒤 마디)은 돌려서 지나지 않은 줄을 없애되 자료에 적지 않고 수를 찍는다. 끝에 대상 함수마다 지나지 않은
줄을 찍는다. 묶음 하나라도 0건이면 rc 1 로 끝난다.
"""
import argparse
import json
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "conf_write_cases.hex"
CONF_MARK = "{conf}"
HOME_MARK = "{home}"
# init 의 인터프리터 탐지를 바꿔 넣는 고정 글. 결과에서 이 값의 `runtime.py=` 줄을 뺀다(P4).
FIXED_RUNTIME = "twoway-gen-runtime"
RUNTIME_KEY = "runtime.py"
# origin 묶음에서 가짜 git 이 주는 HEAD(브랜치 main).
SYMREF_MAIN = "refs/heads/main"
BUNDLES = ("set_conf_keys", "key_spec", "registry", "unknown_keys", "missing_required", "load", "write_init_local_conf",
           "areas_append", "areas_set_cell", "repo_readers", "validate_protected_tokens", "origin_secret", "verify_parse",
           "verify_render", "verify_effective", "verify_with_target")

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.app import areas_registry  # noqa: E402
from pm_engine.domain import areas_rules, conf_schema, verify_rules  # noqa: E402
from pm_engine.infra import areas_store, conf_store, pm_paths, python_env  # noqa: E402

# P4: Rust 키 표에는 `runtime.py` 가 없다. 바꾸는 자리는 여기 한 곳이다.
del conf_schema.KEY_REGISTRY[RUNTIME_KEY]
conf_schema.KNOWN_KEYS = tuple(conf_schema.KEY_REGISTRY)
python_env._detect_py = lambda: FIXED_RUNTIME


def plain(value):
    """튜플은 목록으로. dict 는 결과 꼴(JSON 객체)이고, 값 표(dict 자료)는 `pairs_of` 로 [키, 값] 목록이 된다."""
    if isinstance(value, (tuple, list)):
        return [plain(item) for item in value]
    if isinstance(value, dict):
        return {k: plain(v) for k, v in value.items()}
    return value


def pairs_of(table: dict) -> list:
    return [[k, v] for k, v in table.items()]


# ── 입력 ─────────────────────────────────────────────────────────────────

# 줄 끝 구분 문자(Python `str.splitlines`)와 그 짝 — 20가지.
LINE_ENDINGS = ["\n", "\r\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x85", "\u2028", "\u2029"]
ENDING_PAIRS = [a + b for a, b in (("\r", "\n"), ("\n", "\r"), ("\r", "\r"), ("\n", "\n"), ("\x0b", "\n"), ("\n", "\x85"),
                                   ("\u2028", "\u2029"), ("\x0c", "\r\n"), ("\x1c", "\x1d"))]
assert len(LINE_ENDINGS) + len(ENDING_PAIRS) == 20

# (글, 갱신 목록) — test_conf_key_normalization·test_pm_import 의 입력과 설계 실측 5 의 입력.
SET_CONF_CASES = [
    ("a=1\nk=old\nb=2\n", [["k", "new"]]), ("a=1\r\nk=old\r\nb=2\r\n", [["k", "new"]]),
    ("a=1\nk=old\r\nb=2\n", [["k", "new"]]), ("a=1\r\nk=old\nb=2\r\n", [["k", "new"]]),
    ("이름=옛값\r\n# 주석\r\n", [["이름", "새값"]]), ("# k=comment\n  k = a\nother=1\nk=b\nx=1\nx=2\n", [["k", "new"]]),
    ("k=a=b\nk=c\n", [["k", "x=y"]]), ("k=a\nx=1\n# k=memo\nk=b\n", [["k", None]]), ("x=1", [["gone", None]]),
    ("x=1\nk=a", [["k", None]]), ("k=a\nk=b\n", [["k", ""]]), ("k=a\nk=b\n", [["k", "None"]]),
    ("", [["a", "1"], ["b", "2"]]), ("x=1", [["z", "3"], ["a", "2"]]), ("x=1\r\ny=2\nw=3\n", [["k", "v=w"]]),
    ("x=1\r\ny=2", [["k", "v"]]), ("x=1\r\n", [["k", "v"], ["x", "2"]]), ("a=1\nk=old", [["k", "new"]]),
    ("k=old\r\n", [["k", "new"]]), ("k=old\nb=2", [["k", "new"]]), ("a=1\r\nk=old\n", [["k", None]]),
    ("a=1\nb=2", [["a", None]]), ("k=a\r\n", []), ("k=a", []), ("", []), ("# c\nk=a\nk=b\n", []),
    ("# header comment\nsession=pm\nruntime.py=python3\nidentity.user=old@example.com\nproject.name=\n",
     [["project.name", "X"], ["identity.user", "new@example.com"], ["runtime.py", "python3"]]),
    ("session=pm\n", [["project.name", "Y"]]), ("\n", [["a", "1"]]), ("\ufeffa=1\n", [["a", "2"]]),
    ("ctx.compact_at_pct=80\nx=1\nctx.compact_at_pct=70\n", [["ctx.compact_at_pct", "90"], ["new.key", "v"]]),
    ("  ctx.compact_at_pct = 80  \n", [["ctx.compact_at_pct", "90"]]), ("# ctx.compact_at_pct=1\n", [["ctx.compact_at_pct", "9"]]),
    ("\t#k=1\n k=2\n", [["k", "3"]]), ("\u3000k=1\n", [["k", "2"]]), ("a=1\nb=2\na=3\n", [["a", None]]),
    ("a=1\n", [["b", None]]), ("a=1\r\n", [["a", "x"], ["b", None], ["c", "y"]]), ("x=1\na=2", [["a", None]]),
    ("a=1\nb=2\n", [["b", "v=w"], ["a", "  s  "]]), ("=v\nk=1\n", [["", "w"]]), ("k\nk=1\n", [["k", "2"]]),
]
# 줄 끝마다: 바꾸지 않는 줄과 마지막 줄 뒤 덧붙이기(Python 과 같다).
for ending in LINE_ENDINGS + ENDING_PAIRS:
    SET_CONF_CASES.append((f"a=1{ending}b=2{ending}", [["c", "3"]]))
    SET_CONF_CASES.append((f"a=1{ending}b=2", [["b", None], ["c", "3"]]))
# D11 — 바꾼 줄의 끝이 `\r\n`·`\n` 밖이면 Python 판은 끝을 버린다(자료에 적지 않는다).
SET_CONF_D11 = [(f"a=1{ending}b=2\n", [["a", "X"]]) for ending in LINE_ENDINGS + ENDING_PAIRS
                if not (ending.endswith("\n") and ending[:-1] in ("", "\r"))]

KEY_SPEC_EXTRA = [
    "", "x", ".", "runtime.py", "py", "test.cmd", "delegate", "delegate.", "delegate.x", "delegate.developer",
    "delegate.developer.hard", "delegate.developer.hard.fallback", "delegate.developer.fallback.hard.model",
    "delegate.researcher.hard.model", "delegate.developer.model.x", "delegate.code-reviewer.rounds_max",
    "delegate.model_alias", "delegate.model_alias.", "delegate.model_alias.a.b", "delegate.model_alias.sonnet",
    "harness", "harness.claude", "harness.claude.pro_model", "harness.codex.pro_model", "harness.x.idle_timeout",
    "harness.claude.idle_timeout.x", "test.core.cmd", "test.Linux.cmd", "test.a.b.cmd", "test..cmd", "test.-a.cmd",
    "test._a.cmd", "test.a_b-c.cmd", "test.0.cmd", "test." + "a" * 32 + ".cmd", "test." + "a" * 33 + ".cmd",
    "test.é.cmd", "test.linux.cmd.x", "test.linux", "diff_cap.small", "ctx_window_tokens_claude", "Project.Name",
    " project.name", "additional_reviewer.harness ", "identity.user",
]

UNKNOWN_VALUES = [
    [], [["runtime.py", "python3"]], [["project.name", "x"], ["zz", "1"], ["user", "me"], ["session", "s"]],
    [["qa.platforms", "linux, windows"], ["test.linux.cmd", "a"], ["test.windows.cmd", "b"], ["test.mac.cmd", "c"]],
    [["test.linux.cmd", "a"]], [["qa.platforms", ""], ["test.linux.cmd", "a"]], [["qa.platforms", " , linux ,"],
                                                                                [["test.linux.cmd", "a"]][0]],
    [["qa.platforms", "core"], ["test.core.cmd", "a"]], [["test.Linux.cmd", "a"], ["test.cmd", "x"]],
    [["delegate.developer.hard.model", "opus"], ["delegate.researcher.hard.model", "x"],
     ["delegate.code-reviewer.rounds_max", "3"], ["diff_cap.small", "1"], ["harness.claude.pro_model", "x"],
     ["harness.opencode.pro_model", "y"], ["delegate.model_alias.s", "sonnet"], ["ctx_window_tokens_claude", "1"],
     ["ctx_window_tokens_", "1"], ["", "v"]],
]
MISSING_VALUES = [[], [["project.name", "demo"]], [["runtime.py", ""]], [["runtime.py", "python3"]]]

CTX_LINES = "ctx.checkpoint_at_pct=70\nctx.precompact_at_pct=80\nctx.compact_at_pct=90\n"
CONF_TEXTS = [
    "", "\n", "runtime.py=python3\n", "  project.name = pytest -q  \n", "# 주석\n\nproject.name=x\n", "a=1\nb=2\na=3\n",
    "k=v\r\nx=y\r\n", "k=v\rx=y\r", "\ufeffruntime.py=python3\n", "\ufeff# c\nk=v\n", "k=a\x0bb\n", "k=a\u2028b=c\n",
    "user=me\n", "session=pm\nprefix=T\nproject.name=x\n", "qa.platforms=linux\ntest.linux.cmd=a\ntest.mac.cmd=b\nzz=1\n",
    "identity.user=한글\n", "k=v", CTX_LINES, "runtime.py=py\n" + CTX_LINES,
]
CONF_D16 = [b"\xff\xfe\x00", b"k=\xea\xb0"]
INIT_INPUTS = [
    None, b"", b"\n", CTX_LINES.encode(), ("runtime.py=py\n" + CTX_LINES).encode(), CTX_LINES.replace("\n", "\r\n").encode(),
    CTX_LINES.replace("\n", "\r\n").encode()[:-2], CTX_LINES.encode()[:-1], ("runtime.py=py\n" + CTX_LINES).encode()[:-1], CTX_LINES.replace("\n", "\r").encode(),
    b"# c\r\nidentity.user=u\r\nctx.compact_at_pct=95", b"\xef\xbb\xbfruntime.py=py\n",
    b"\xef\xbb\xbfctx.checkpoint_at_pct=60\n", b"runtime.py=py\rctx.compact_at_pct=1\r",
    b"identity.user=a\nidentity.user=b\n# k=v\n\n", b"runtime.py=py\nctx.compact_at_pct=95", "이름=값\n".encode(),
    b"session=pm\nprefix=T\n", b"k=a\x0bctx.checkpoint_at_pct=5\n", b"user=x\n", b"py=python3\nproject.root=/x\n",
    b"session=x\nprefix=y\n", b"k=\xff\n", b"\xed\xa0\x80\n",
]

AREAS_HEAD = "| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n"
NEW_SCHEMA = ("# Area Registry\n\n| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n"
              "| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice |\n"
              "| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |\n")
BASE_SCHEMA = ("# Area Registry\n\n| repo | prefix | git | verify | owner | base |\n|---|---|---|---|---|---|\n"
               "| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice | develop |\n"
               "| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |  |\n")
PROTECTED_SCHEMA = ("# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected |\n"
                    "|---|---|---|---|---|---|---|\n"
                    "| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice | develop | main,develop |\n"
                    "| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |  |  |\n")
OLD_SCHEMA = "# Area Registry\n\n| prefix | area | owner |\n|---|---|---|\n| PAY | 결제 | alice |\n| ACC | 정산 | bob |\n"
AREA_OWNER_SCHEMA = ("# Area Registry\n\n" + AREAS_HEAD
                     + "| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice | develop | main | alice |\n"
                     "| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |  |  |  |\n")
SIX_UNDER_FIVE = ("# Area Registry\n\n| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n"
                  "| service-a | PAY | git@x:a.git | command: pytest -q | alice |\n"
                  "| service-c | ORD | git@x:c.git | command: pytest -q | carol | develop |\n")
TOKENS_SCHEMA = ("# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected |\n|---|---|---|---|---|---|---|\n"
                 "| service-a | PAY | g | command: pytest -q | alice | develop | main, , develop, |\n")
CRLF_SCHEMA = ("# Area Registry\r\n\r\n> 주석\r\n" + AREAS_HEAD.replace("\n", "\r\n")
               + "| service-a | PAY | g | command: pytest -q | alice | develop | main | alice |\r\n"
               "| service-b | ACC | g2 | command: go test | bob | main | main,develop | bob |\r\n")
DUPLICATE_SCHEMA = (AREAS_HEAD + "| service-a | PAY | g | command: pytest -q | alice | develop | main | alice |\n"
                    "| service-a | PAY | g | command: pytest -q | alice | develop | develop | alice |\n")
OLD_SHAPES = [
    "| repo | prefix | git | test_cmd | owner |\n|---|---|---|---|---|\n| h3 |  |  | pytest -q | pm |\n"
    "| app |  | g:app | make app | me | main | main | bob@x |\n| lib |  | g:lib |  | me |\n",
    "| prefix | area | owner |\n|---|---|---|\n| PAY | payments | alice |\n| h3 |  | g:h3 | make own | me | main |  |  |\n",
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner | verify |\n|---|---|---|---|---|---|---|---|---|\n"
    "| app |  | g:a | make old | me | main |  | a@x | command: make new |\n| lib |  | g:l | make lib | me | main |  | b@x |  |\n",
]
SCHEMAS = [NEW_SCHEMA, BASE_SCHEMA, PROTECTED_SCHEMA, OLD_SCHEMA, AREA_OWNER_SCHEMA, SIX_UNDER_FIVE, TOKENS_SCHEMA,
           CRLF_SCHEMA, DUPLICATE_SCHEMA]


def area_row(repo, prefix, git="", owner="alice", base="", protected="", area_owner=""):
    return [repo, prefix, git, owner, base, protected, area_owner]


APPEND_CASES = [
    (None, [area_row("service-a", "PAY", "git@x:a.git")]),
    (None, [area_row("a", "PAY"), area_row("b", "ACC", owner="bob")]),
    (None, [area_row("service-a", "PAY", "git@x:a.git", base="develop", protected="main,develop", area_owner="alice")]),
    (None, [area_row("svc", "", "git@h:me/svc.git", owner="me", base="main")]),
    (NEW_SCHEMA, [area_row("service-c", "ORD", "git@x:c.git", owner="carol", base="develop")]),
    (OLD_SCHEMA, [area_row("service-c", "ORD", "git@x:c.git", owner="carol", base="develop")]),
    (BASE_SCHEMA, [area_row("service-c", "ORD", "git@x:c.git", owner="carol", base="develop", protected="main")]),
    (PROTECTED_SCHEMA, [area_row("service-c", "ORD", "git@x:c.git", owner="carol", base="develop", protected="main",
                                 area_owner="carol")]),
    (CRLF_SCHEMA, [area_row("c", "C")]), ("", [area_row("first", "F")]), ("\n", [area_row("x", "X")]),
    (AREA_OWNER_SCHEMA, [area_row("한글", "가", "경로", "나", "본", "보호", "주인")]),
    ("\ufeff# t\n", [area_row("a", "A")]),
]
# D13 — 끝 줄바꿈 없는 파일. Python 판은 마지막 행에 붙인다(자료에 적지 않는다).
APPEND_D13 = [("| repo | prefix |\n|---|---|\n| a | A |", [area_row("b", "B")]), ("x", [area_row("a", "A")]),
              ("x\r", [area_row("a", "A")])]

SET_CELL_CASES = [
    (AREA_OWNER_SCHEMA, "service-a", "protected", "main,release"), (AREA_OWNER_SCHEMA, "service-b", "protected", "main,develop"),
    (AREA_OWNER_SCHEMA, "service-a", "protected", ""), (AREA_OWNER_SCHEMA, "service-a", "protected", "main"),
    (AREA_OWNER_SCHEMA, "service-a", "protected", "  main,release  "), (AREA_OWNER_SCHEMA, "service-a", "protectedd", "main"),
    (AREA_OWNER_SCHEMA, "service-a", "protected", "main|develop"), (AREA_OWNER_SCHEMA, "service-a", "protected", "main\ndevelop"),
    (AREA_OWNER_SCHEMA, "service-a", "protected", "a\rb"), (AREA_OWNER_SCHEMA, "nope", "protected", "main"),
    (AREA_OWNER_SCHEMA, "service-a", "prefix", "NEW"), (AREA_OWNER_SCHEMA, "service-a", "prefix", "PAY"),
    (AREA_OWNER_SCHEMA, "service-b", "verify", "command: python3 -V"), (AREA_OWNER_SCHEMA, "service-a", "area_owner", " \u3000x\u3000 "),
    (None, "service-a", "protected", "main"), (DUPLICATE_SCHEMA, "service-a", "protected", "release"),
    (CRLF_SCHEMA, "service-a", "protected", "main,release"), (NEW_SCHEMA, "service-a", "base", "x"),
    ("", "a", "base", "x"), (AREAS_HEAD, "code", "verify", "w"),
    (AREAS_HEAD + "| code | | g | | me | main | | |\n", "code", "protected", "  a , b  "),
    (AREAS_HEAD + "|code|x|g||me|main|||\n", "code", "verify", "none"),
    (AREAS_HEAD + "| code | | g |", "code", "area_owner", "u"), (AREAS_HEAD + "| code | | g | | me | main | | |", "code", "protected", "x"),
    (AREAS_HEAD + "| code | p | g | v | o | b | pr | ao | extra |\n", "code", "verify", "w"),
    (AREAS_HEAD[:-1] + "|---|\n" + "| code |\n", "code", "verify", "w"),
    ("\ufeff" + AREAS_HEAD + "| code | | | | | | | |\n", "code", "verify", "w"),
    ("# t\n\n> 설명\n\n" + AREAS_HEAD + "| code | | | | | | | |\n\n끝 글\n", "code", "verify", "w"),
    (AREAS_HEAD.replace("\n", "\r\n") + "| code | | g | | me | main | | |\r\n", "code", "base", "dev"),
    (AREAS_HEAD.replace("| area_owner |", "| area_owner | area |"), "code", "verify", "w"),
    (AREAS_HEAD.replace("| area_owner |", "| area_owner | area |") + "| code |  |  |  |  |  |  |  | z |\n", "code", "base", "b"),
    ("| REPO | Prefix | GIT | verify | owner | base | protected | area_owner |\n|---|\n| code | |\n", "code", "owner", "o"),
] + [(shape, repo, column, value) for shape in OLD_SHAPES for repo in (("app" if "app" in shape else "h3"),)
     for column, value in (("verify", "command: make"), ("protected", "main"), ("area_owner", "me@x"))]
# D12 — 바꾸는 행의 끝이 `\r\n`·`\n` 밖이면 Python 판은 다음 행을 붙인다(자료에 적지 않는다).
SET_CELL_D12 = [
    (AREAS_HEAD.replace("\n", "\r") + "| code | | g | | me | main | | |\r| other | | | | | | | |\r", "code", "protected", "x"),
    (AREAS_HEAD + "| code | | g | | me | main | | |\x0b| other | | | | | | | |\n", "code", "protected", "x"),
]

READER_SCHEMAS = SCHEMAS + [None, "", "| repo | protected |\n|---|---|\n| a | , ,\u3000, |\n| b | main\u3000dev |\n"]
READER_REPOS = ["service-a", "service-b", "service-c", "nope", "", "a", "b", "PAY"]

PROTECTED_VALUES = ["", "  ", "main", "main,develop", " main , release ", "main,", ",main", "main,,dev", "main, ,develop",
                    "ma in", "ma\tin", "a|b", "ma\x1cin", "ma\u3000in", "ma\u00a0in", "ma\u200bin", "default", "한글,브랜치", ",", "a,|"]

ORIGINS = ["https://u:p@h/x", "HTTPS://u@h/x", "git@h:me/x.git", "ht\tps://u@h/x", " \x01https://u@h/x", "https://h/x@y",
           "ssh://git@h/x", "http://u@h", "https://h", "https:u@h", "https://@h", "1https://u@h/x", "h+t-p.s://u@h",
           "https://u@h?x", "https://h#@x", "https://h?@x", "file:///p@q", "/abs/path", "", "https:\n//u@h", "  https://u@h",
           "https://한글@h/x", "https://u@[::1]/x", "c:\\x@y", "http:/u@h", "https:///u@h", "\u3000https://u@h"]
# D15 — Python `urlsplit` 이 ValueError 로 멈추는 꼴(자료에 적지 않는다).
ORIGINS_D15 = ["https://[::1/x", "https://h\u2100x/y"]

VERIFY_TEXTS = [None, "", "   ", "none", "  none  ", "command: make test", "command:make test", "command :  make test  ",
                "command: a:b c", "none: x", "none:", "command", "command:", "command:   ", "user", "command+user: make",
                "NONE", "Command: x", "make test", "pytest -q", "python3 -m pytest tests/ -q", "inherit", ":", "command: a\nb",
                "command: a\n", "command: a\rb", "command: a\u2028b", "none\n", "none\r\n", "command: make test | tee log",
                "command: a | b", "|", " none | x", "command: 한글 명령", "\u3000command:\u3000x\u3000", "command: 'q' \"d\""]
VERIFY_TEXTS += [f"command: a{ending}b" for ending in ["\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x85", "\u2028", "\u2029"]]
VERIFY_RENDER = [["none", None], ["command", "make test"], ["command", "a:b c"], ["command", "한글"]]
VERIFY_EFFECTIVE = [["command: s", "command: r"], ["command: s", None], [None, "command: r"], ["", "  "], [None, None],
                    ["none", "command: make check"], ["make test", "command: make check"], [None, "pytest -q"],
                    ["command: a | b", None], [None, "command: a | b"], ["  ", "none"], ["none\n", "none"]]
VERIFY_TARGETS = [["slot", "x", "사유.", "work/app_1"], ["repo", "a|b", "r", "code"], ["slot", "한'글\"", "사유", "work/x y_2"],
                  ["repo", "", "", ""]]


# ── 실행 ─────────────────────────────────────────────────────────────────

def run_all(work: Path):
    rows = []
    excluded = {"Python 판과 다른 동작": 0, "Rust 에 꼴이 없는 입력": 0}

    def case(name, func, args):
        try:
            result = plain(func(*args))
        except Exception as exc:  # noqa: BLE001 — 파이썬이 예외로 끝나는 자리를 그대로 적는다
            result = {"raise": type(exc).__name__, "text": str(exc)}
        rows.append((name, list(args), result))

    def run_only(kind, func, *args):
        """자료에 적지 않고 돌린다(지나지 않은 줄을 없애려고). 결과를 적지 않고 예외도 버린다."""
        excluded[kind] += 1
        try:
            func(*args)
        except Exception:  # noqa: BLE001 — 결과를 적지 않는 입력이다
            pass

    counter = [0]

    def fresh_home():
        counter[0] += 1
        root = work / f"h{counter[0]}"
        (root / ".project_manager" / "board" / "tickets").mkdir(parents=True)
        return pm_paths.home_at(root)

    def files(home):
        base = home.root / ".project_manager"
        return sorted(p.relative_to(base).as_posix() for p in base.rglob("*") if p.is_file())

    def masked(text, home):
        return text.replace(str(home.local_conf), CONF_MARK).replace(str(home.root), HOME_MARK)

    def file_case(name, target_of, data, call, extra=()):
        home = fresh_home()
        target = target_of(home)
        if data is not None:
            target.write_bytes(data)
        try:
            result = call(home, target)
        except Exception as exc:  # noqa: BLE001
            result = {"raise": type(exc).__name__, "text": masked(str(exc), home)}
        rows.append((name, [None if data is None else data.hex(), *extra], result))

    # 순수 규칙 — 설정 키 표와 `_set_conf_keys`
    for text, updates in SET_CONF_CASES:
        case("set_conf_keys", lambda t, u: conf_schema._set_conf_keys(t, dict((k, v) for k, v in u)), [text, updates])
    for text, updates in SET_CONF_D11:
        run_only("Python 판과 다른 동작", conf_schema._set_conf_keys, text, dict(updates))
    members = []
    for role in conf_schema.ROLE_CHOICES:
        for tier in conf_schema._DELEGATE_TIERS:
            members += [f"delegate.{role}{tier}.{suffix}" for suffix in conf_schema._ROLE_SUFFIXES]
    for harness in conf_schema.HARNESS_CHOICES:
        members += [f"harness.{harness}.{suffix}" for suffix in conf_schema._HARNESS_SUFFIXES]
    members += ["delegate.model_alias.opus", "test.linux.cmd", "test.windows.cmd"]
    for key in [*conf_schema.KEY_REGISTRY, *conf_schema.PATTERN_REGISTRY, *members, *KEY_SPEC_EXTRA]:
        def spec_row(k):
            spec = conf_schema.key_spec(k)
            fields = None if spec is None else [spec.label, spec.description, spec.default, spec.required, spec.group,
                                                spec.choices, spec.unset, spec.governed_by, spec.readonly]
            return {"spec": fields, "default": conf_schema.default_for(k), "pattern": conf_schema.pattern_for(k)}
        case("key_spec", spec_row, [key])
    run_only("Rust 에 꼴이 없는 입력", conf_schema._delegate_pattern_for, [])
    case("registry", lambda: [list(conf_schema.KEY_REGISTRY), list(conf_schema.PATTERN_REGISTRY),
                              list(conf_schema.HARNESS_CHOICES), list(conf_schema.ROLE_CHOICES),
                              list(conf_schema.TIERED_ROLES), pairs_of(conf_schema.OPERATIONAL_CONF_KEYS)], [])
    for values in UNKNOWN_VALUES:
        case("unknown_keys", lambda v: conf_schema.unknown_keys(dict((k, x) for k, x in v)), [values])
    for values in MISSING_VALUES:
        case("missing_required", lambda v: [conf_schema.missing_required(dict((k, x) for k, x in v)),
                                            conf_schema.required_keys()], [values])
    # 파일 — local.conf
    conf_of = lambda home: home.local_conf  # noqa: E731

    def load_row(home, target):
        result = conf_store.load(target)
        return {"values": pairs_of(result.values), "legacy": pairs_of(result.legacy), "unknown": list(result.unknown),
                "path": str(result.path) == str(target)}

    for text in CONF_TEXTS:
        file_case("load", conf_of, text.encode("utf-8"), load_row)
    file_case("load", conf_of, None, load_row)
    for data in CONF_D16:
        home = fresh_home()
        home.local_conf.write_bytes(data)
        run_only("Python 판과 다른 동작", conf_store.load, home.local_conf)

    def init_row(home, target):
        # UTF-8 이 아닌 입력도 엔진까지 가서 엔진이 디코드 오류를 내게 한다(판정용 디코드는 바꿔 읽기로 실패하지 않는다).
        had_runtime = target.exists() and RUNTIME_KEY in conf_schema.parse(target.read_bytes().decode("utf-8", "replace"))
        conf_store._write_init_local_conf(home)
        data = target.read_bytes()
        added = f"{RUNTIME_KEY}={FIXED_RUNTIME}\n".encode("utf-8")
        if not had_runtime:
            assert data.count(added) == 1, (data, added)
            data = data.replace(added, b"")
        return {"bytes": data.hex(), "files": files(home)}

    for data in INIT_INPUTS:
        file_case("write_init_local_conf", conf_of, data, init_row)
    # 파일 — areas.md
    areas_of = lambda home: pm_paths.areas_file(home)  # noqa: E731

    def append_row(rows_to_add):
        def run(home, target):
            for repo, prefix, git, owner, base, protected, area_owner in rows_to_add:
                areas_registry.areas_append(home, prefix, "무시하는 area", owner, repo=repo, git=git, base=base,
                                            protected=protected, area_owner=area_owner)
            return {"bytes": target.read_bytes().hex(), "files": files(home)}
        return run

    for text, rows_to_add in APPEND_CASES:
        file_case("areas_append", areas_of, None if text is None else text.encode("utf-8"), append_row(rows_to_add),
                  [rows_to_add])
    for text, rows_to_add in APPEND_D13:
        home = fresh_home()
        pm_paths.areas_file(home).write_bytes(text.encode("utf-8"))
        run_only("Python 판과 다른 동작", append_row(rows_to_add), home, pm_paths.areas_file(home))

    def set_cell_row(repo, column, value):
        def run(home, target):
            result = areas_registry.areas_set_cell(home, repo, column, value)
            return {"result": list(result), "bytes": target.read_bytes().hex() if target.exists() else None,
                    "files": files(home)}
        return run

    for text, repo, column, value in SET_CELL_CASES:
        file_case("areas_set_cell", areas_of, None if text is None else text.encode("utf-8"),
                  set_cell_row(repo, column, value), [repo, column, value])
    for text, repo, column, value in SET_CELL_D12:
        home = fresh_home()
        pm_paths.areas_file(home).write_bytes(text.encode("utf-8"))
        run_only("Python 판과 다른 동작", set_cell_row(repo, column, value), home, pm_paths.areas_file(home))

    def readers_row(repo):
        return lambda home, target: [areas_store._repo_protected(home, repo), areas_store._repo_base(home, repo),
                                     areas_store._repo_verify(home, repo)]

    for text in READER_SCHEMAS:
        for repo in READER_REPOS:
            file_case("repo_readers", areas_of, None if text is None else text.encode("utf-8"), readers_row(repo), [repo])
    # 순수 규칙 — 보호 목록·주소·검증 값
    for value in PROTECTED_VALUES:
        case("validate_protected_tokens", areas_rules._validate_protected_tokens, [value])
    def coordinates_with_origin(url):
        """`areas_registry.self_repo_coordinates` 를 git 답만 바꿔 부른다: 최상위 = 홈, origin = url, HEAD = main 브랜치."""
        home = fresh_home()
        answers = {"rev-parse": str(home.root), "remote": url, "symbolic-ref": SYMREF_MAIN}
        real_run = areas_registry.git._git_scope_run
        areas_registry.git._git_scope_run = lambda repo, args: (0, answers[args[0]])
        try:
            result = areas_registry.self_repo_coordinates(home)
        finally:
            areas_registry.git._git_scope_run = real_run
        return None if result is None else [masked(value, home) for value in result]

    for url in ORIGINS:
        # 예외를 잡지 않는다 — ValueError 꼴이 여기 섞이면 생성기가 멈춘다(그 꼴은 ORIGINS_D15 에 둔다).
        rows.append(("origin_secret", [url], coordinates_with_origin(url)))
    for url in ORIGINS_D15:
        run_only("Python 판과 다른 동작", coordinates_with_origin, url)

    def parsed(value):
        return None if value is None else {"method": value.method, "command": value.command}

    for text in VERIFY_TEXTS:
        for layer in ("slot", "repo"):
            case("verify_parse", lambda t, l: parsed(verify_rules.parse(t, layer=l)), [text, layer])
    run_only("Rust 에 꼴이 없는 입력", lambda: verify_rules.parse("none", layer="x"))
    for method, command in VERIFY_RENDER:
        case("verify_render", lambda m, c: verify_rules.render(verify_rules.VerifyValue(m, c)), [method, command])
    for slot, repo in VERIFY_EFFECTIVE:
        case("verify_effective", lambda s, r: (lambda x: {"value": parsed(x.value), "source": x.source})(
            verify_rules.effective(s, r)), [slot, repo])
    for layer, text, reason, target in VERIFY_TARGETS:
        case("verify_with_target", lambda l, t, r, g: (lambda e: [str(e), e.target, e.layer, e.text, e.reason])(
            verify_rules.VerifyNotationError(l, t, r).with_target(g)), [layer, text, reason, target])
    return rows, excluded


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [conf_schema._set_conf_keys, conf_schema.key_spec, conf_schema.default_for, conf_schema.pattern_for,
           conf_schema._delegate_pattern_for, conf_schema._platform_command_name, conf_schema._harness_suffixes,
           conf_schema._matches_pattern, conf_schema.unknown_keys, conf_schema.required_keys, conf_schema.missing_required,
           conf_store.load, conf_store._write_init_local_conf, areas_store._areas_header_line,
           areas_store._areas_separator_line, areas_store._areas_new_file_text, areas_store._areas_column_index,
           areas_store._areas_append_locked, areas_store._areas_set_cell_text, areas_store._areas_set_cell_locked,
           areas_registry.areas_append, areas_registry.areas_set_cell, areas_store._repo_protected, areas_store._repo_base,
           areas_store._repo_verify, areas_rules._validate_protected_tokens, verify_rules.parse, verify_rules.render,
           verify_rules.effective, verify_rules._has_line_break, verify_rules.VerifyNotationError.__init__,
           verify_rules.VerifyNotationError.with_target]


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


dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731

with tempfile.TemporaryDirectory(prefix="gen-conf-write-") as temporary:
    (rows, excluded), missed = traced(lambda: run_all(Path(temporary).resolve()))
out = [f"{name}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for name, args, result in rows]
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print("cases", len(rows))
counts = {name: sum(1 for row in rows if row[0] == name) for name in BUNDLES}
for name, count in counts.items():
    print(f"  {name} {count}")
for kind, count in excluded.items():
    print(f"  자료에 적지 않은 입력({kind}) {count}")
for name, lines in missed.items():
    if lines:
        print(f"  지나지 않은 줄 {name}: {lines}")
print("지나지 않은 줄 합계", sum(len(lines) for lines in missed.values()))
unknown = sorted({row[0] for row in rows} - set(BUNDLES))
empty = [name for name, count in counts.items() if count == 0]
if unknown or empty:
    sys.exit(f"묶음 이상: 0건 {empty}, 모르는 이름 {unknown}")
