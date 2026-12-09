"""파이썬 순수 규칙(ticket_rules·design_rules·cluster_rules)을 입력마다 돌린 결과를 hex 로 적는다 (Rust `pm-core` 대조 입력).

사용: python3 tools/twoway/gen_rule_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/rule_cases.hex` 다.

한 줄은 `함수 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON 이고 머리말 값 인자는 `{"yaml": 글}` 로 적어
두 판이 각자 읽는다. 결과는 반환값의 JSON(튜플은 목록, None 은 null)이고, 파이썬이 예외로 끝나면 `{"raise": 예외 이름}`,
PyYAML 오류 글이 끼면 `{"around": [앞, 뒤]}`(그 글 앞뒤만 비교한다)다. 끝에 대상 함수마다 지나지 않은 줄 수를 찍는다.
"""
import argparse
import dis
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "rule_cases.hex"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
import yaml  # noqa: E402
from pm_engine.domain import cluster_rules, design_rules, ticket_rules  # noqa: E402


class Round:
    """`round_rules.Round` 에서 판정이 보는 두 필드."""

    def __init__(self, role, pending):
        self.role = role
        self.pending = pending


def yaml_value(text):
    return yaml.safe_load(text)


def plain(value):
    if isinstance(value, tuple):
        return [plain(item) for item in value]
    if isinstance(value, list):
        return [plain(item) for item in value]
    if isinstance(value, dict):
        return [[plain(k), plain(v)] for k, v in value.items()]
    return value


# ── 입력 ─────────────────────────────────────────────────────────────────

FILLED = (
    "## 설계\n"
    "- **경계 실측**: `board.py new --design bogus` 실행 → rc=1 · `[중단]` 메시지 확인.\n"
    "- **불변식**: 필드 부재 티켓의 claim 은 어떤 본문에서도 rc=0 이다.\n"
    "- **표면 상한**: 입력은 frontmatter 문자열 하나 — 상태 5종으로 유한.\n"
    "- **테스트 전략**: 4상태 × (절 충전·미충전) 을 claim rc 로 고정.\n\n")
SKELETON = (
    "## 설계\n"
    "- **경계 실측**: <무엇으로 실측했는지>\n"
    "- **불변식**: <지켜야 하는 성질을 문장으로>\n"
    "- **표면 상한**: <무한 표면이면 설계를 기각하고 범위를 좁힌다>\n"
    "- **테스트 전략**: <불변식을 고정할 케이스 (경계값·실패 경로)>\n\n")


def body(section=FILLED):
    return ("# T-0001 — 실 제목\n\n## 목표\n설계 단계.\n\n" + section
            + "## 완료 조건 (Definition of Done)\n- [ ] 검사\n\n## 메모\n")


SECTIONS = [
    FILLED, SKELETON, "## 설계\n\n", "## 설계\n설계는 구두로 합의했다.\n\n",
    "## 설계\n- 뼈대를 지웠다.\n- 항목 이름도 없다.\n\n",
    "## 설계\n- **경계 실측**: `board.py lint` 실행.\n- **불변식**:\n- **표면 상한**: 유한.\n- **테스트 전략**:   \n\n",
    "## 설계\n- **경계 실측**:\n  - 하위 불릿 값\n- **불변식**: 값\n* 표면 상한 ： 전각 콜론\n+ **테스트 전략**: 무엇으로 실측했는지\n\n",
    "## 설계 (초안)\n- 경계 실측: a\n- 불변식: b\n- 표면 상한: c\n- 테스트 전략: d\n- 경계 실측: 둘째\n\n",
    "## 설계 검토 이력\n- 경계 실측: a\n\n",
    "## 설계\n```\n- 경계 실측: 펜스 안\n```\n- 불변식: `지켜야 하는 성질을 문장으로`\n- 표면 상한: x\n- 테스트 전략: y\n\n",
    "## 설계\n\x1f- 경계 실측: 단위 구분\x1f\n -　**불변식**　:　값\n- 표면 상한: x\r\n- 테스트 전략: y\x85뒤\n\n",
    "", "## 설계\n- **경계 실측**: a\n", "## 설계\n- 경계 실측 : a\n- 경계 실측: b\n- 불변식 :\n  이어짐\n",
]
DESIGN_VALUES = ["required", "done", "n/a", "  Required  ", "N/A", "", "   ", "requried", "skip", "True",
                 "{}", "[]", "1", "0", "null", "~", "2026-01-01", "[done]", "{a: 1}", "DONE\n"]
TIDS = ["T-0001", "T-0001\n", "T-PAY-001", "T-service-a-001", "T-123-001", "T-", "foo", "", "T-0250\n",
        "T-a-1-2", "T-0164", "X-1", "T-١٢", "T-p-٣", "T-P0-001", "T-\U0001D7D9", "T-01\n\n",
        "T-a_b-07", "T--1", "T-_x-1", "t-0001", "T-0001 ", " T-0001", "T-１"]
PREFIXES = ["none", "NONE", "None", "pay-x", "pay x", "", "pay", "Foo", "AAA", "bill_ing", "p2", "_foo",
            "foo_bar", "f", "pay\n", "pay\n\n", "가", "nOnE", "İ", "a-b", " a"]
TOUCHES = ["src/pay.py", "./src/pay.py/", " tests/ ", "", "   ", "/", ".\\src\\a.py", "././a", "a//b/",
           ".project_manager/tools/board.py", ".project_manager/tools/tests/test_x.py",
           ".project_manager/tools/pm_engine/infra/git.py", ".project_manager/tools/test_board.py",
           ".project_manager/tools/x_test.py", ".project_manager/tools/a.txt", "README", "docs/README.md",
           "readme.md", "CHANGELOG.md", ".project_manager/wiki", ".project_manager/wiki/status.md",
           ".project_manager/wikis/x", "x/skills/y/SKILL.md", "skills/SKILL.MD", "AGENTS.md", "x/agents.md",
           "a/agents/b.md", "a/agents/b.TOML", "a/agents/.md", "a/agents/b.", "agents", "/abs/agents/x.md",
           "//two/agents/x.md", "///three/x", "a/./tests/b", "Straße.md", "x/ß/readme", "a/b/c", "tests"]


def run_all():
    rows = []

    def case(name, func, args, encode=None):
        try:
            result = plain(func(*[decode_arg(a) for a in args]))
            if encode is not None:
                result = encode(result)
        except yaml.YAMLError:
            raise
        except Exception as exc:  # noqa: BLE001 — 파이썬이 예외로 끝나는 자리를 그대로 적는다
            result = {"raise": type(exc).__name__}
        rows.append((name, args, result))

    def decode_arg(arg):
        if isinstance(arg, dict) and "yaml" in arg:
            return yaml_value(arg["yaml"])
        if isinstance(arg, dict) and "rounds" in arg:
            return [Round(role, pending) for role, pending in arg["rounds"]]
        if isinstance(arg, dict) and "set" in arg:
            return set(arg["set"])
        return arg

    # 상수
    case("const", lambda: [list(ticket_rules.DISPOSITION_KINDS), list(ticket_rules.IDEA_STATUS_DIRS),
                           list(ticket_rules._ID_SCAN_STATUSES), sorted(ticket_rules.TICKET_TIERS),
                           ticket_rules._ENGINE_PACKAGE, design_rules.DESIGN_VALUE_FORMS,
                           design_rules.DESIGN_REQUIRED_ESTIMATE, cluster_rules.CLUSTER_ID_PREFIX,
                           design_rules._DESIGN_EVIDENCE_FIX], [])
    # ticket_rules
    for tid in TIDS:
        case("is_valid_ticket_id", ticket_rules._is_valid_ticket_id, [tid])
        case("ticket_id_number", ticket_rules._ticket_id_number, [tid])
    for prefix, pool in [("aaa", ["AAA"]), ("AAA", ["AAA"]), ("zzz", ["AAA"]), ("aaa", ["aAa", "AAA", "aaa"]),
                         ("x", []), ("", [""]), ("Straße", ["STRASSE", "straße"]), ("İ", ["i̇", "İ"]),
                         ("b", ["B", "a", "b"])]:
        case("fold_lookup", ticket_rules._fold_lookup, [prefix, {"set": pool}])
    for text in ["", "~", "[]", "[a, ' b ', '', '  ']", "src/pay.py", "[1, a]", "[[a]]", "{a: 1}", "[null]",
                 "['\\t x\\u3000']", "0", "true"]:
        case("normalized_touches", ticket_rules._normalized_touches, [{"yaml": text}])
    for item in TOUCHES:
        case("touch_notation", ticket_rules._touch_notation, [item])
        case("canonical_tier_touch", ticket_rules._canonical_tier_touch, [item])
        case("is_tool_test_file", ticket_rules._is_tool_test_file, [item])
        case("is_tier_document", ticket_rules._is_tier_document, [item])
    case("is_tier_document", ticket_rules._is_tier_document, ["."])
    case("is_tier_document", ticket_rules._is_tier_document, ["./."])
    for left, right in [("a", "a"), ("tests", "tests/x.py"), ("tests/x.py", "tests"), ("tests", "tests2"),
                        ("a/b", "a"), ("", "a"), ("", ""), ("a/", "a")]:
        case("touch_paths_overlap", ticket_rules._touch_paths_overlap, [left, right])
    for prefix in PREFIXES:
        case("validate_prefix", ticket_rules._validate_prefix, [prefix])
        case("fold_key", ticket_rules._fold_key, [prefix])
    case("fold_key", ticket_rules._fold_key, [None])
    for claimed in ["a@b/main", "main", "", "a/b/c", "a/", "/"]:
        case("owner_session_fix", ticket_rules._owner_session_fix, [claimed])
    for verdict in [(False, "a@b/main", "other", False), (False, "a@b/main", None, True),
                    (False, None, None, True), (False, None, "x", False), (False, "slot", "", False)]:
        case("ownership_rejection",
             lambda action, tid, v: ticket_rules._ownership_rejection(action, tid, ticket_rules._OwnershipVerdict(*v)),
             ["claim", "T-0001", list(verdict)])
    for text in ["Hello World", "", "---", "한글 제목 ABC", "x" * 50, "a" * 39 + "-b", "a" * 39 + "--", "!!!",
                 "İstanbul", "Straße", "a_b.c", "x" * 39 + "가나", "  -a-  "]:
        case("slugify", ticket_rules._slugify, [text])
    for text in ["", "~", "a\nb  c", "'a | b'", "0", "1", "true", "false", "[1, 2]", "{a: 1}", "'\\t'",
                 "2026-01-01", "1.5", "'x\\u3000y\\x1fz'", "'|'"]:
        case("table_cell", ticket_rules._table_cell, [{"yaml": text}])
    for touches in [[], [".project_manager/tools/a.py", ".project_manager/tools/a.py/", ".project_manager/tools/b.py"],
                    [" ./.project_manager/tools/tests/x.py", ".project_manager/tools/test_a.py",
                     ".project_manager/tools/pm_engine/z.py", ".project_manager\\tools\\w.py", "src/a.py"]]:
        case("tier_tool_module_touches", ticket_rules._tier_tool_module_touches, [touches])
    for signals in [([], [], False, []), (["a", "b"], [], True, []), (["a"], [], False, ["d"])]:
        case("tier_signals_h1", lambda s: ticket_rules.TierSignals(*[tuple(x) if isinstance(x, list) else x
                                                                     for x in s]).h1, [list(signals)])
    # design_rules
    for value in DESIGN_VALUES:
        case("design_state", design_rules._design_state, [{"yaml": value}])
        case("validate_design", design_rules._validate_design, [value])
        case("design_issues", design_rules._design_issues, ["T-0001", body(), {"yaml": value}])
        case("design_issues", design_rules._design_issues, ["T-0001", body(SKELETON), {"yaml": value}])
    for section in SECTIONS:
        case("design_item_values", design_rules._design_item_values, [section])
        case("design_section_gaps", design_rules._design_section_gaps, [body(section)])
        for value in ["required", "done"]:
            case("design_issues", design_rules._design_issues, ["T-0602", body(section), {"yaml": value}])
    case("design_section_gaps", design_rules._design_section_gaps, ["## 설계\n- 경계 실측: a\n"])
    for estimate in ["large", " LARGE ", "medium", "", "~", "0", "[large]"]:
        for design in ["~", "n/a", "required", "bogus", "''"]:
            case("design_estimate_advisory", design_rules._design_estimate_advisory,
                 ["T-0001", {"yaml": estimate}, {"yaml": design}])
    for explicit, estimate in [(None, "large"), (None, "medium"), (None, None), ("", "large"), ("  ", "large"),
                               (" done ", None), ("bogus", "large"), (None, " large")]:
        case("resolve_design", design_rules._resolve_design, [explicit, estimate])
    texts = [
        "---\nid: T-0001\ndesign: done\n---\n" + body(),
        "---\nid: T-0001\ndesign: done\n---\n" + body(SKELETON),
        "---\nid: T-0001\ndesign: required\n---\n" + body(),
        "---\nid: T-0001\n---\n" + body(),
        "---\nid: T-0001\ndesign: bogus\n---\n" + body(),
        "---\nid: T-0001\ndesign: n/a\n---\n",
        "no frontmatter",
        "---\nid: T-0001\n",
        "---\n\n---\nx",
        "---\n0\n---\nx",
        "---\n- a\n---\nx",
        "---\nabc\n---\nx",
    ]
    rounds_sets = [[], [["architect", False]], [["architect", True]], [["developer", False]]]
    for text in texts:
        for rounds in rounds_sets:
            case("design_evidence_problem", design_rules.design_evidence_problem,
                 ["T-0001", text, {"rounds": rounds}])
    for text in ["---\ntitle: a: b\n---\nx", "---\nid: [\n---\nx"]:
        try:
            ticket_rules._parse_ticket_text(text, "<티켓 명세>")
        except yaml.YAMLError as exc:
            whole = design_rules.design_evidence_problem("T-0001", text, [])
            before, _, after = whole.partition(str(exc))
            rows.append(("design_evidence_problem", ["T-0001", text, {"rounds": []}], {"around": [before, after]}))
    # cluster_rules
    for name in ["x", "C-x", "  y  ", "", "c-x", "C-", "　z"]:
        case("cluster_id_for_name", cluster_rules.cluster_id_for_name, [name])
    for fm in [None, {"yaml": "{}"}, {"yaml": "{cluster: C-a}"}, {"yaml": "{cluster: ' C-b '}"},
               {"yaml": "{cluster: ''}"}, {"yaml": "{cluster: ~}"}, {"yaml": "{cluster: 0}"},
               {"yaml": "{cluster: 12}"}, {"yaml": "{other: 1}"}, {"yaml": "[a]"}, {"yaml": "''"},
               {"yaml": "abc"}, {"yaml": "{cluster: [a]}"}]:
        case("ticket_cluster", cluster_rules.ticket_cluster, ["T-0001", fm])
    return rows


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [ticket_rules._is_valid_ticket_id, ticket_rules._fold_lookup, ticket_rules._normalized_touches,
           ticket_rules._touch_notation, ticket_rules._touch_paths_overlap, ticket_rules._ticket_id_number,
           ticket_rules._validate_prefix, ticket_rules._fold_key, ticket_rules._owner_session_fix,
           ticket_rules._ownership_rejection, ticket_rules._slugify, ticket_rules._table_cell,
           ticket_rules._canonical_tier_touch, ticket_rules._is_tool_test_file,
           ticket_rules._tier_tool_module_touches, ticket_rules._is_tier_document,
           design_rules._design_state, design_rules._design_item_values, design_rules._design_section_gaps,
           design_rules._design_issues, design_rules.design_evidence_problem,
           design_rules._design_estimate_advisory, design_rules._resolve_design, design_rules._validate_design,
           cluster_rules.cluster_id_for_name, cluster_rules.ticket_cluster]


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
        # 문서 문자열 줄은 실행되지 않는다.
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


rows, missed = traced(run_all)
dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731
out = [f"{name}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
       for name, args, result in rows]
arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print("cases", len(rows))
for name, lines in missed.items():
    if lines:
        print(f"  지나지 않은 줄 {name}: {lines}")
print("지나지 않은 줄 합계", sum(len(lines) for lines in missed.values()))
