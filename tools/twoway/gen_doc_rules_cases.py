"""파이썬 문서 검사의 순수 규칙(covers 글롭, 날짜, 본문 이력 lead-in, coverage 산문, manifest 줄, 고정 커밋 사유, 소유 저장소 값,
`~` 확장)을 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_doc_rules_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/doc_rules_cases.hex` 다.
`--check` 는 파일을 쓰지 않고 다시 만든 자료가 저장소 자료와 바이트로 같은지 본다(다르면 종료 코드 1).

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON, 결과는 반환값의 JSON 이다. 날짜는 `YYYY-MM-DD`
글, 집합은 정렬 목록이다. 묶음 가운데 `is_hex_sha`, `unverifiable_sha_reason`, `owner_reason`, `upstream_kind`, `expanduser` 는
pm-infra 함수의 몫이라 pm-infra 단위 시험이 같은 파일을 읽어 대조한다(나머지는 `crates/pm-core/tests/doc_rules_parity.rs`).

입력 글자는 정해 둔 집합(ASCII, 한글 음절, `EXTRA_CHARACTERS`)에서만 고르고, 입력마다 그 밖 글자가 없음을 확인한다(있으면 실패).
그래서 정규식 문자 종류·대소문자 무시·소문자 표가 Python 과 Rust 에서 갈리는 글자(T-1111 다른 동작 20)는 자료에 들어가지 않는다.
`\\x1c`~`\\x1f` 는 `strip`·`splitlines` 이 먼저 처리하는 자리(줄 끝, 값 앞뒤, 줄 구분)에만 둔다.
Rust 판이 Python 판과 다르게 가는 입력(local.conf 읽기 실패: 다른 동작 9)은 파이썬으로 돌려 지나지 않은 줄을 없애되 자료에
적지 않는다. 끝에 대상 함수마다 지나지 않은 줄 수와 "지나지 않은 줄 합계 N" 을 찍는다. 0건인 묶음이 있으면 실패로 끝난다.
"""
import argparse
import contextlib
import datetime
import json
import ntpath
import os
import pathlib
import subprocess
import sys
import tempfile
import types
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "doc_rules_cases.hex"
CORE_GROUPS = ("covers_glob_pathspec", "is_supported_covers_glob", "escape_glob_literals", "path_matches_covers",
               "parse_updated_date", "parse_commit_date", "date_fromisoformat", "page_slug", "markdown_without_fenced_code",
               "wikilink_targets", "history_leadins", "history_detail", "claim_values", "claim_intent_count",
               "numeric_coverage_prose", "has_engine_coverage_context", "parse_manifest_line", "remap_to_dest",
               "source_root_rel", "empty_shipping_inventory_text")
INFRA_GROUPS = ("is_hex_sha", "unverifiable_sha_reason", "owner_reason", "upstream_kind", "expanduser")
GROUPS = CORE_GROUPS + INFRA_GROUPS
# 한글 음절과 ASCII 밖에서 입력에 쓰는 글자: splitlines 구분자·strip 공백(NEL, U+2028, U+2029), 두 정규식 엔진이 같게
# 대소문자를 접는 U+017F·U+212A, BOM, 전각 숫자.
EXTRA_CHARACTERS = frozenset("\x85\u2028\u2029\u017f\u212a\ufeff" + "".join(chr(0xFF10 + n) for n in range(10)))
HANGUL_FIRST, HANGUL_LAST = 0xAC00, 0xD7A3

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
for name in list(os.environ):
    if name.startswith("GIT_"):
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
import yaml  # noqa: E402
from pm_engine.app import doc_coverage, freshness_lint  # noqa: E402
from pm_engine.domain import doc_pages, manifest_rules  # noqa: E402
from pm_engine.infra import conf_store, pm_paths  # noqa: E402


# ── 입력 ─────────────────────────────────────────────────────────────────

GLOBS = [
    "src/x.py", "src/*.py", "src/**", "**/x.py", "**", "*", "a/**/b", "a/**/*.py", "src", "src/", "src/*", "*.py",
    "**/*.py", "src/**/x.py", "..foo/bar", "**.py", "src/**.py", "a**b", "x**", "**foo/bar", "a/***/b", "***",
    "/etc/passwd", "/abs/**", "../outside/**", "a/../b/**", "C:/Users/x", "C:\\win", "c:x", "1:x", "*/**", "a*b/**",
    "src/*/**", "*/literal/**", "a*/**", "**/x/**", "src/foo?.py", "src/[ab].py", "a\\b", "a\\\\b", "a.b/**",
    "a+b", "(x)|y", "x{1,2}", "^a$", "", "   ", " \x1fsrc/x.py\x85", "\u2028a/b\u2029", "\ufeffa", "a\x0b", "\x0c**",
    "한글/**", "한글/*.md", "**/파일.md", "a/**/", "**/", "a//b", "./a", "a/./b", ".", "a/..b/c", "a\\..\\b",
    "src/**/", "**/**", "a/**/**/b", "** /x", "a/ **", "src/K*", "src/\u017f*",
]
PATHS = [
    "src/x.py", "src/a/x.py", "src", "x.py", "a/b", "a/x/b", "a/x/y/b", "ab", "a/b.py", "src/sub.py.bak", "a.b/c",
    "axb/c", "a+b", "(x)|y", "x{1,2}", "^a$", "a.py\n", "src/x.py\n", "src/x.py\n\n", "a\\b", "src/foo?.py",
    "src/fooX.py", "src/[ab].py", "src/a.py", "한글/파일.md", "한글/하위/파일.md", "", ".", "a/", "src/K.py",
    "src/\u017f.py", "src/k.py", "SRC/x.py", "a//b", "./a",
]
UPDATED = [
    "updated: 2026-06-19", "updated: '2026-06-19'", "updated: 2026-06-19 10:00:00", "updated: 2026-06-19T10:00:00+09:00",
    "updated: '2026W011'", "updated: '2026W537'", "updated: '20260101xy'", "updated: '2026-1-1'", "updated:",
    "updated: ''", "updated: 7", "updated: true", "updated: null", "updated: [2026-01-01]", "updated: ' 2026-06-19 '",
    "updated: '2026-02-29'", "updated: '2024-02-29'", "updated: '0000-01-01'", "updated: '9999-12-31'",
    "updated: '２０２６-01-01'", "updated: 1.5", "updated: {a: 1}", "title: x", "updated: '2026-06-19garbage'",
    "updated: \"\\x1f2026-06-19\\x85\"", "updated: '2026-06'",
]
COMMIT_OUTPUTS = ["2026-06-19T07:59:00+09:00\n", "", "  \n", "garbage", "2026-13-01T00:00:00Z", "2026-06-19",
                  "\u20282026-06-19T00:00:00Z", "2026061", "2026-06-19\x1c", "２０２６-06-19"]
ISO_DATES = [
    "2026-06-19", "20260619", "2026-W01", "2026W01", "2026-W01-1", "2026W017", "2026-W53-1", "2020-W53-7", "2021-W53",
    "2020W537", "2026-W00", "2026-W01-8", "2026-W01-0", "0000-01-01", "0001-01-01", "9999-12-31", "2024-02-29",
    "2023-02-29", "2026-00-10", "2026-12-32", "2026-1-01", "202606", "2026061", "202606190", "2026-06-1x",
    "20260101xy", "2026-06-19x", "2026-0619", "202606-19", "２０２６-06-19", "2026-06-１９", "20２6061", "2026년", "가나다라마",
    "", "2026-06-19T", "2026-W1", "abcdefghij", "2026/06/19", "+026-06-19", "-026-06-19", " 026-06-19", "2026 W01",
]
SLUG_PATHS = ["a.md", "dir/x.md", ".md", "a.b.md", "a.", "noext", "한글.md", "a/b.c/d", "x.tar.gz", "..md", "a..md"]
# 이력 lead-in 정규식의 영어 낱말 하나(이 파일에 그 낱말을 그대로 두지 않으려고 실행 때 잇는다).
HISTORY_WORD = "del" + "ta"
BODIES = [
    "", "plain\n", "```\n<!-- domain-coverage-claim: complete -->\n```\nafter\n", "~~~\nx\n```\ny\n~~~\nz\n",
    "   ```py\ncode\n   ```\nvisible\n", "    ```\nnot fence (4 spaces)\n", "```\nunclosed\n", "a\r\nb\x1cc\x1dd\x1ee\x85f\u2028g\u2029h\x0bi\x0cj\n",
    "``\nnot\n", "````\n```\nstill in\n````\nout\n", "~~~~\n~~~\nclosed by shorter\nout\n",
    "[[Alpha]] and [[ beta | Alias ]] [[gamma]][[]] [[x|y]] [[한글 페이지]]", "[[a]b]] [[c\x1f]] [[\x85d]]",
    "## 2026-01-01 변경\n본문\n", "## 변경 이력\n- x\n", "## History\n", "## hi\u017ftory notes\n", "### PM 12차 정리\n",
    "## v1.2.3 릴리즈\n", "## T-0123 반영\n", "## 개념\nT-0001 근거\n", "#### 1.2.3 외부 버전\n", "####### too deep\n",
    "> 2026-01-01 바뀜\n> 이어지는 줄\n> 2026-02-02 둘째\n>\n> T-0009 새 항목\n", "> 일반 인용\n> 2026-03-03 시작\n",
    "> 그냥\n>    \n> " + HISTORY_WORD + " 2026-01-01 기록\n", "**2026-01-01 " + HISTORY_WORD + "** 기록\n", "- **T-0001 재검증** 완료\n",
    "**근거 T-0001** 서술\n", "* **checkpoint 2026-05-05**\n", "**chec\u212apoint 2026-05-05**\n",
    "   ## 2026-01-01 들여쓴 헤딩\n", "\t## 2026-01-01 탭\n", "## 2026-01-01 a\x1f\n", "본문 2026-01-01 " + HISTORY_WORD + " 인용\n",
    "```\n## 2026-01-01 코드 안\n```\n## 2026-02-02 코드 밖\n", "## " + "가" * 130 + " 2026-01-01 " + HISTORY_WORD + "\n",
    "## " + "x" * 119 + " 2026-01-01\n", "## 변경  기록\n", "## changelog\n## Change  Log\n## revision history\n## 연혁\n",
    "## -- 2026-01-01\n", "> **2026-01-01** 굵은 인용\n", "+ **T-12 짧은** x\n", "**T-123 갱신 이력**\n",
    "##2026-01-01 붙음\n", "## \n", ">\n>\n", "**\n", "line\x1c## 2026-01-01 구분자 뒤\n",
    "첫 줄\n\n   \n\x1f\n**T-0001 재검증** 뒤\n",
]
LEADIN_LISTS = [[], ["a"], ["2026-01-01 바뀜", "T-0001 둘", "PM 3차 셋", "넷"], ["가" * 61], ["가" * 60], ["x" * 61],
                ["  a \t b\x1f c\x85 "], ["a\u2028b"], ["1", "2", "3", "4", "5"], ["한" * 59 + "  " + "글"]]
README_BODIES = [
    "", "<!-- domain-coverage-claim: complete -->", "<!-- Domain-Coverage-Claim : incomplete -->",
    "<!--domain-coverage-claim:complete--><!-- domain-coverage-claim: incomplete -->",
    "<!-- domain-coverage-claim: completed -->", "<!-- domain-coverage-claim:\n complete \n-->",
    "<!-- domain-coverage-claim: COMPLETE -->", "<!-- domain-coverage-claim: partial -->",
    "엔진 12개 도구", "엔진 도구 12개", "엔진 도구는 커맨드로", "면제 0", "면제 0개", "면제는 0건", "면제(사유) : 0",
    "면제 abc = 0", "면제 0원", "면제 0%", "면제 01", "면제 0.5", "면제 0.x", "면제 = 0 원", "<!-- 면제 0 -->", "면제\n0",
    "12 = 10 concept + 2 guide", "12 = 10 concept / guide + 2 research.", "12 = 10 concept + 2 guides",
    "x12 = 10 concept + 2 guide", "112 = 10 concept + 2 guide", "도구 3 = 1 + 2", "도구 수: 3=1+2 다", "도구 13=1+2",
    "3 = 1 + 2 도구", "3 = 1 + 23", "3=1+2" + "x" * 80 + "도구", "3=1+2" + "x" * 79 + "도구", "도구" + "x" * 80 + "3=1+2",
    "도구" + "x" * 79 + "3=1+2", "도구" + "x" * 78 + "13=1+2", "도구. 3=1+2", "gap 3=1+2", "갭 3=1+2", "COVERAGE 3=1+2",
    "커버리지 3=1+2", "엔진 coverage", "엔진의 도구", "엔진 도구", "엔진", "도구", "<!-- 엔진 --> 도구", "엔진기 도구",
    "\u212a엔진 도구", "엔진 gap", "엔진\n면제", "`py -3.12 .project_manager/tools/domain.py coverage`",
    "3 =1+ 2 GAP", "123=45+6 커버리지", "면제(" + "x" * 25 + ") 0", "면제 " + "가" * 24 + " 0", "면제 a_-b 0",
]
MANIFEST_LINES = [
    "", "   ", "# comment", "  # indented comment", ".project_manager/tools/pm_engine", "a b c",
    ".opencode/agents  @render @source=templates/opencode/.opencode/agents", "x @target-owned", "x @render @target-owned",
    "x @source=", "@render", "@render @target-owned", "x @source=a @source=b", "x @renderx", "x\t@render",
    "\ufeffx", "x @Render", "  path/with space  @render  ", "x @source=y @render @target-owned", "x\x85", "\x1fx\x1f",
]
REMAPS = [
    ["a/x.py", "a", "a"], ["a", "a", "b"], ["a/x.py", "a", "b"], ["a\\x.py", "a", "b"], ["ab/x", "a", "b"],
    ["c/x", "a", "b"], ["a/b/c", "a/b", "z"], ["a/x", "a\\", "b"], ["", "", "b"], ["a\\b\\c", "a\\b", "m"],
]
EMPTY_INVENTORY = [["repo", "sub", False], ["repo", "sub", True], ["작업", "a b", False], ["x", "it's", True], ["x", "", False]]
HEX_SHAS = ["fa1c398", "3cf0f731b11b3a0adc739116cd767cd6fee14558", "DEADBEEF", "HEAD", "main", "master", "v1.4.2",
            "origin/main", "abc", "", "abcdef", "a" * 64, "a" * 65, " cafe0001 ", "cafe0001\n", "\x1fcafe0001\x85", "g234567",
            "１２３４５６７", "abcdef0\u2028", "deadbeef^{commit}"]
PIN_STATUSES = ["non-sha", "non-ancestor", "ambiguous", "unresolved"]
PIN_SHAS = ["HEAD", "cafe0001", "3cf0f731b11b3a0adc739116cd767cd6fee14558", "가나다라마바사아자차카타파하", ""]
OWNERS = [
    "title: x", "repo: null", "repo: 7", "repo: true", "repo: false", "repo: 0", "repo: 1.5", "repo: []", "repo: [a, 1]",
    "repo: {a: 1}", "repo: 2026-01-01", "repo: 2026-01-01 10:00:00", "repo: 2026-01-01 10:00:00+09:00",
    "repo: 2026-01-01T10:00:00Z", "repo: 2026-01-01 10:00:05.25-05:30", "repo: ''", "repo: other", "repo: ' self '",
    "repo: self", "repo: upstream", "repo: \" upstream\\x85\"", "repo: Self", "repo: '한글'", "repo: \"\\x1f\"",
]
UPSTREAMS = [
    "", "   ", "https://example.invalid/owner.git", "git@host:repo", "host:repo", "ssh://h/x", "C:/x", "C:\\x",
    "c:/x", "./a://b", "dir/name://rest", "a:b", "1:x", "_x:y", "x@y:z", "x@y/z:w", "file:///x", "missing/dir",
    "/abs/missing", "plain", "broken", "repo", "~t1111_no_such_user_x/r", "x:", ":x", "a\\b:c", "\x1fhttps://x\x85",
]


def expanduser_cases() -> list[list]:
    """`~` 확장 입력 — [OS 꼴, 환경 쌍들, passwd 표, 현재 사용자 홈, 값]."""
    cases = []
    posix_envs = [[["HOME", "/home/me"]], [["HOME", "/home/me/"]], [["HOME", "/"]], [["HOME", ""]], []]
    passwd = {"bob": "/srv/bob", "root": "/", "eve": "/home/eve/"}
    for env in posix_envs:
        for current in ("/u/cur", None):
            for value in ("~", "~/x", "~bob/x", "~root", "~eve/a/b", "~nobody/x", "a/~/b", "/~x", "~/", "x", "~bob//y/./z", ""):
                cases.append(["posix", env, passwd, current, value])
    windows_envs = [
        [["USERPROFILE", "C:\\Users\\me"], ["USERNAME", "me"]], [["USERPROFILE", "C:\\Users\\me"]],
        [["HOMEDRIVE", "D:"], ["HOMEPATH", "\\Users\\me"], ["USERNAME", "me"]], [["HOMEPATH", "\\Users\\me"]],
        [["HOMEDRIVE", "C:"], ["HOMEPATH", "x"]], [["USERPROFILE", "\\\\server\\share\\me"], ["USERNAME", "other"]],
        [["USERPROFILE", "C:/Users/me"], ["USERNAME", "me"]], [],
    ]
    for env in windows_envs:
        for value in ("~", "~\\x", "~/x", "~bob\\x", "~me\\x", "~bob/x/y", "a\\~", "C:~", "~\\", "x\\y", "~bob", "\\\\?\\UNC\\a\\b\\c"):
            cases.append(["windows", env, {}, None, value])
    return cases


# ── 돌리기 ───────────────────────────────────────────────────────────────

class Run:
    def __init__(self):
        self.rows: list[tuple[str, list, object]] = []

    def add(self, group: str, args: list, result) -> None:
        self.rows.append((group, args, result))


def iso(value) -> str | None:
    return None if value is None else value.isoformat()


@contextlib.contextmanager
def patched(target, name: str, value):
    saved = getattr(target, name)
    setattr(target, name, value)
    try:
        yield
    finally:
        setattr(target, name, saved)


@contextlib.contextmanager
def environment(pairs: list):
    saved = dict(os.environ)
    os.environ.clear()
    os.environ.update(dict(pairs))
    try:
        yield
    finally:
        os.environ.clear()
        os.environ.update(saved)


class PosixExpand(pathlib.PurePosixPath):
    """`pathlib.Path.expanduser` 를 POSIX 꼴로(이 OS 와 무관하게) 돈다."""
    expanduser = pathlib.Path.expanduser


class WindowsExpand(pathlib.PureWindowsPath):
    """`pathlib.Path.expanduser` 를 Windows 꼴로(이 OS 와 무관하게) 돈다."""
    expanduser = pathlib.Path.expanduser


def fake_pwd(table: dict, current: str | None):
    """posixpath 가 `import pwd` 로 읽는 passwd(모든 OS 에서 같은 표)."""
    def getpwnam(name):
        if name not in table:
            raise KeyError(name)
        return types.SimpleNamespace(pw_dir=table[name])

    def getpwuid(_uid):
        if current is None:
            raise KeyError(_uid)
        return types.SimpleNamespace(pw_dir=current)

    return types.SimpleNamespace(getpwnam=getpwnam, getpwuid=getpwuid)


def expand(case: list) -> str:
    os_kind, env, table, current, value = case
    cls = PosixExpand if os_kind == "posix" else WindowsExpand
    saved_pwd = sys.modules.get("pwd")
    sys.modules["pwd"] = fake_pwd(table, current)
    saved_getuid = getattr(os, "getuid", None)
    os.getuid = lambda: 1000
    try:
        with environment(env):
            try:
                return str(cls(value).expanduser())
            except RuntimeError:
                return "NoHome"
    finally:
        if saved_pwd is None:
            del sys.modules["pwd"]
        else:
            sys.modules["pwd"] = saved_pwd
        if saved_getuid is None:
            del os.getuid
        else:
            os.getuid = saved_getuid


def upstream_kind(home, value: str, run: Run) -> None:
    with patched(conf_store, "local_config", lambda _home, repo=None: {"upstream.path": value}):
        _, reason = freshness_lint._freshness_owner_repo(home, "upstream")
    if reason is not None and "미설정" in reason:
        kind = "unset"
    elif reason is not None and "URL" in reason:
        kind = "url"
    else:
        kind = "local"
    run.add("upstream_kind", [value], kind)


def run_all(work: Path) -> Run:
    run = Run()
    for glob in GLOBS:
        run.add("covers_glob_pathspec", [glob], doc_pages.covers_glob_pathspec(glob))
        run.add("is_supported_covers_glob", [glob], doc_pages._is_supported_covers_glob(glob))
        run.add("escape_glob_literals", [glob], doc_pages._escape_glob_literals(glob))
        for path in PATHS:
            run.add("path_matches_covers", [path, [glob]], doc_pages._path_matches_covers(path, [glob]))
    for path in PATHS:
        run.add("path_matches_covers", [path, ["src/**", "*.py", "a/**/b"]],
                doc_pages._path_matches_covers(path, ["src/**", "*.py", "a/**/b"]))
        run.add("path_matches_covers", [path, []], doc_pages._path_matches_covers(path, []))
    for text in UPDATED:
        document = yaml.safe_load(text) or {}
        run.add("parse_updated_date", [text], iso(doc_pages._parse_updated_date(document.get("updated"))))
    for out in COMMIT_OUTPUTS:
        run.add("parse_commit_date", [out], iso(doc_pages._parse_commit_date(out)))
    for text in ISO_DATES + [value[:10] for value in ISO_DATES if len(value) > 10]:
        try:
            result = datetime.date.fromisoformat(text).isoformat()
        except ValueError:
            result = None
        run.add("date_fromisoformat", [text], result)
    for path in SLUG_PATHS:
        run.add("page_slug", [path], doc_pages.page_slug({"path": path}))
    for body in BODIES + README_BODIES:
        run.add("markdown_without_fenced_code", [body], doc_pages._markdown_without_fenced_code(body))
        run.add("wikilink_targets", [body], sorted(doc_pages._wikilink_targets(body)))
        leadins = doc_pages.history_leadins(body)
        run.add("history_leadins", [body], leadins)
        if leadins:
            run.add("history_detail", [leadins], doc_pages._history_detail(leadins))
    for leadins in LEADIN_LISTS:
        run.add("history_detail", [leadins], doc_pages._history_detail(leadins))
    for body in README_BODIES + BODIES:
        run.add("claim_values", [body], doc_coverage.COVERAGE_CLAIM_RE.findall(body))
        run.add("claim_intent_count", [body], len(doc_coverage.COVERAGE_CLAIM_INTENT_RE.findall(body)))
        run.add("numeric_coverage_prose", [body], doc_coverage._numeric_coverage_prose_finding(body) is not None)
        run.add("has_engine_coverage_context", [body], doc_coverage._has_engine_coverage_context(body))
    for line in MANIFEST_LINES:
        entry = manifest_rules._parse_manifest_line(line)
        run.add("parse_manifest_line", [line],
                None if entry is None else [str(entry), entry.render, entry.target_owned, entry.source_rel])
        if entry is not None:
            run.add("source_root_rel", [line], manifest_rules._source_root_rel(entry))
    for rel, source, dest in REMAPS:
        run.add("remap_to_dest", [rel, source, dest], manifest_rules._remap_to_dest(rel, source, dest))
    for checkout, subtree, fallback in EMPTY_INVENTORY:
        error = manifest_rules.EmptyShippingInventoryError(Path(checkout), subtree, filesystem_fallback=fallback)
        run.add("empty_shipping_inventory_text", [checkout, subtree, fallback], str(error))
    for sha in HEX_SHAS:
        run.add("is_hex_sha", [sha], freshness_lint._is_hex_sha(sha))
    for status in PIN_STATUSES:
        for sha in PIN_SHAS:
            run.add("unverifiable_sha_reason", [status, sha], freshness_lint._unverifiable_sha_reason(status, sha))
    root = work / "home"
    (root / ".project_manager").mkdir(parents=True)
    home = pm_paths.home_at(root)
    for text in OWNERS:
        document = yaml.safe_load(text)
        owner = document.get("repo", "self") if "repo" in document else "self"
        if isinstance(owner, str) and owner.strip() == "upstream":
            run.add("owner_reason", [text], "upstream")
            continue
        repo, reason = freshness_lint._freshness_owner_repo(home, owner)
        run.add("owner_reason", [text], "self" if repo is not None else reason)
    (root / "plain").mkdir()
    (root / "broken" / ".git").mkdir(parents=True)
    git_env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(work / "no-gitconfig"), GIT_CEILING_DIRECTORIES=str(work))
    subprocess.run(["git", "init", "-q", str(root / "repo")], check=True, env=git_env, capture_output=True)
    with environment(list(git_env.items())):
        for value in UPSTREAMS:
            upstream_kind(home, value, run)

        def unreadable(_home, repo=None):
            raise OSError("읽기 실패")

        # 다른 동작 9(local.conf 읽기 실패는 Rust 엔진 오류) — 덮기만 하고 자료에 적지 않는다.
        with patched(conf_store, "local_config", unreadable):
            freshness_lint._freshness_owner_repo(home, "upstream")
    for case in expanduser_cases():
        run.add("expanduser", case, expand(case))
    return run


TARGETS = [doc_pages._glob_to_regex, doc_pages._path_matches_covers, doc_pages._escape_glob_literals,
           doc_pages._is_supported_covers_glob, doc_pages.covers_glob_pathspec, doc_pages._parse_updated_date,
           doc_pages._parse_commit_date, doc_pages.page_slug, doc_pages._markdown_without_fenced_code,
           doc_pages._wikilink_targets, doc_pages._is_history_leadin, doc_pages.history_leadins, doc_pages._history_detail,
           doc_coverage._numeric_coverage_prose_finding, doc_coverage._has_engine_coverage_context,
           manifest_rules._parse_manifest_line, manifest_rules._source_root_rel, manifest_rules._remap_to_dest,
           manifest_rules.EmptyShippingInventoryError.__init__, freshness_lint._is_hex_sha,
           freshness_lint._unverifiable_sha_reason, freshness_lint._freshness_owner_repo]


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
        missed[func.__qualname__] = sorted(line for line in code_lines(func.__code__) if (path, line) not in seen)
    return result, missed


def allowed(character: str) -> bool:
    return character.isascii() or HANGUL_FIRST <= ord(character) <= HANGUL_LAST or character in EXTRA_CHARACTERS


def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, (list, tuple)):
        for item in value:
            yield from strings(item)
    elif isinstance(value, dict):
        for key, item in value.items():
            yield key
            yield from strings(item)


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


with tempfile.TemporaryDirectory(prefix="gen-doc-rules-") as temporary:
    run, missed = traced(lambda: run_all(Path(temporary).resolve()))
outside = sorted({c for _group, args, _result in run.rows for text in strings(args) for c in text if not allowed(c)})
if outside:
    sys.exit(f"정해 둔 글자 집합 밖 글자: {[hex(ord(c)) for c in outside]}")
empty = [group for group in GROUPS if not any(row[0] == group for row in run.rows)]
unknown = sorted({row[0] for row in run.rows} - set(GROUPS))
if empty or unknown:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty)} / 모르는 묶음: {', '.join(unknown)}")
text = "".join(f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}\n"
               for group, args, result in run.rows)
print("cases", len(run.rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in run.rows if row[0] == group)}")
for name, numbers in missed.items():
    print(f"  지나지 않은 줄 {name}: {numbers}" if numbers else f"  {name}: 0")
print("지나지 않은 줄 합계", sum(len(numbers) for numbers in missed.values()))
data = text.encode("utf-8")
if arguments.check:
    if not arguments.out.exists() or arguments.out.read_bytes() != data:
        sys.exit("저장소 자료와 바이트 다름")
    print("저장소 자료와 바이트 같음", len(data))
else:
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print("썼다", arguments.out, len(data))
