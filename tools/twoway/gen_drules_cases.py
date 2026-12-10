"""위임·종결 순수 규칙(R4-01)의 Python 결과를 입력마다 적는다 (Rust 대조 입력 `drules_parity.rs`).

사용: python3 -B tools/twoway/gen_drules_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/drules_cases.hex` 다.

한 줄은 `묶음<TAB>Rust 공개 이름(모듈::이름)<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 `[인자 목록, 키워드 인자 객체]`
이고 기록 행은 `{"json": 값}`, 머리말 값은 `{"yaml": 글}`, 검증 방법은 `{"resolved": 원문}` 이다. 결과는 반환값(튜플은 목록,
None 은 null, 집합은 정렬 목록, 사전은 `[키, 값]` 쌍 목록, 시각은 `{"iso": …}`, 경로는 `{"path": …}`)이고, 예외면
`{"raise": 이름, "text": str(예외)}`, PyYAML 오류면 `{"raise": 이름, "yaml": true}` 다.
Python 판과 다르게 가는 입력(설계 표 7 의 D1~D9, D11)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고 자료에 싣지
않는다. 묶음 이름은 `git check-ref-format --branch` 와 맞대 "Python 이 받는 이름은 git 도 받는다" 를 확인한다(자료에는 싣지
않음). 끝에 대상 함수마다 지나지 않은 줄과 "지나지 않은 줄 합계 N" 을 찍는다. 0줄 묶음, 없는 묶음, Rust 이름이 없는 함수 줄,
git 확인 위반이면 실패로 끝난다. 환경 변수를 읽지 않으므로(git 을 찾는 PATH 만) 어느 환경에서 만들어도 같은 바이트다.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다
import argparse
import json
import os
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "drules_cases.hex"
BUNDLES = ("const", "cluster", "conf", "channel", "prompt", "rounds", "run", "scope", "finish", "diff", "identity", "install", "fuzz")
FUZZ = 600  # 계약 경로 두 함수의 결정적 무작위 글 수(씨앗 1120, 설계 4.2절의 조각)

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
out_path = arguments.out
sys.path.insert(0, str(arguments.engine))
import yaml
from pm_engine.domain import (cluster_rules, conf_schema, delegate_channel_rules, delegate_prompt_rules,
                              delegate_rounds, delegate_run_rules, delegate_scope_rules, finish_rules,
                              identity_args, install_rules, review_diff_rules, verify_rules)

# ── 지나지 않은 줄 ──
TARGETS = [cluster_rules.cluster_name_of, cluster_rules.cluster_branch_name, cluster_rules.is_auto_cluster_id, cluster_rules._validate_cluster_name,
           conf_schema.platform_test_commands, delegate_channel_rules._mapping_is_unset,
           delegate_channel_rules._frontmatter_model_scalar, delegate_channel_rules._is_unrendered_model_token,
           delegate_prompt_rules._prohibition, delegate_prompt_rules.developer_verification_note,
           delegate_rounds.cluster_round_sequence, delegate_rounds._cluster_cycle_roles, delegate_rounds._cluster_budget_refusal,
           delegate_rounds.parse_developer_regression_record, delegate_run_rules.select_attached_raw_record, delegate_run_rules._delegate_raw_stdout,
           delegate_run_rules._additional_reviewer_raw_answer, delegate_run_rules._resume_selector_matches, delegate_run_rules._resume_candidate_is_reusable,
           delegate_run_rules._resume_row_matches, delegate_run_rules.resume_unusable_reason, delegate_run_rules.select_resume_record,
           delegate_run_rules.build_resume_change_payload, delegate_scope_rules.parse_porcelain_z,
           delegate_scope_rules.parse_porcelain_v2_modes, delegate_scope_rules.head_moved, delegate_scope_rules.changed_status_paths,
           delegate_scope_rules._signal_differs, delegate_scope_rules._covered, delegate_scope_rules.format_warning, finish_rules._parse_utc_iso,
           finish_rules._clean_touches, finish_rules._is_changed_test_path, finish_rules.pm_direct_finish_warnings, finish_rules._frontmatter_head,
           finish_rules._fallback_frontmatter_scalar, finish_rules._has_worktree_touch_prefix, finish_rules.scope_covers, finish_rules._dirty_entry_path,
           finish_rules._is_local_runtime_path, finish_rules._parsed_diff_added_lines, finish_rules._canonical_touch_path, finish_rules._touch_contains,
           finish_rules._touch_claims_path, identity_args.no_work_folder_fix, install_rules.adapter_directories, review_diff_rules._git_c_unquote,
           review_diff_rules._quoted_git_path_atom, review_diff_rules._diff_header_paths, review_diff_rules._metadata_git_path,
           review_diff_rules._unique_metadata_path, review_diff_rules._diff_block_path]

def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines
FILES = {Path(f.__code__.co_filename).resolve() for f in TARGETS}
SEEN = set()
def tracer(frame, event, _arg):
    p = Path(frame.f_code.co_filename).resolve()
    if p in FILES:
        if event == "line":
            SEEN.add((p, frame.f_lineno))
        return tracer
    return None
sys.settrace(tracer)

rows = []
python_only = {}

def py_only(bundle, name, func, *args, **kwargs):
    """Python 판과 다르게 가는 입력 — 파이썬으로만 돌려 수를 센다(자료에 싣지 않는다)."""
    try:
        func(*args, **kwargs)
    except (NameError, AttributeError):
        raise
    except Exception:
        pass
    python_only[bundle] = python_only.get(bundle, 0) + 1

class J:
    """기록 행처럼 JSON 값 그대로 싣는 입력({"json": 값}). 사전을 [키, 값] 쌍으로 바꾸지 않는다."""
    def __init__(self, value):
        self.value = value

class Y:
    """머리말처럼 YAML 글로 싣는 입력({"yaml": 글}). 두 판이 각자 읽는다."""
    def __init__(self, text):
        self.text = text

def plain(v):
    if isinstance(v, J): return {"json": v.value}
    if isinstance(v, Y): return {"yaml": v.text}
    if isinstance(v, (tuple, list)): return [plain(x) for x in v]
    if isinstance(v, (set, frozenset)): return sorted(plain(x) for x in v)
    if isinstance(v, dict): return [[plain(k), plain(x)] for k, x in v.items()]
    if isinstance(v, Path): return {"path": v.as_posix()}
    if hasattr(v, "isoformat"): return {"iso": v.isoformat()}
    return v

def case(bundle, name, func, *args, **kwargs):
    try:
        result = plain(func(*args, **kwargs))
    except yaml.YAMLError as exc:
        result = {"raise": type(exc).__name__, "yaml": True}
    except Exception as exc:
        result = {"raise": type(exc).__name__, "text": str(exc)}
    rows.append((bundle, name, [plain(list(args)), {k: plain(v) for k, v in kwargs.items()}], result))

# ── 상수 ──
import importlib as _il
PUBLIC_CONSTS = {  # Python (모듈, 이름) -> Rust 공개 이름. 2.2절과 같다.
    "cluster_rules": [("CLUSTER_BRANCH_PREFIX", "CLUSTER_BRANCH_PREFIX"), ("CLUSTER_STATUSES", "CLUSTER_STATUSES"),
                      ("_CLUSTER_MEMBER_REJECT_STATUSES", "CLUSTER_MEMBER_REJECT_STATUSES"),
                      ("_CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT", "CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT")],
    "conf_schema": [("PROGRESS_SIGNAL_EVENT_STREAM", "PROGRESS_SIGNAL_EVENT_STREAM"), ("PROGRESS_SIGNAL_PLAINTEXT", "PROGRESS_SIGNAL_PLAINTEXT"),
                    ("PROGRESS_SIGNAL_NONE", "PROGRESS_SIGNAL_NONE"), ("PROGRESS_SIGNAL_KINDS", "PROGRESS_SIGNAL_KINDS")],
    "delegate_channel_rules": [("HARD_TIER_AGENT_NAME", "HARD_TIER_AGENT_NAME"), ("_WORKTREE_PLACEHOLDER", "WORKTREE_PLACEHOLDER"),
                               ("_TICKET_PLACEHOLDER", "TICKET_PLACEHOLDER"), ("_CLUSTER_PLACEHOLDER", "CLUSTER_PLACEHOLDER"),
                               ("_CODEX_PROMPT_DIR", "CODEX_PROMPT_DIR")],
    "delegate_prompt_rules": [("PM_REVIEW_FIX_SCOPE_NOTICE", "pm_review_fix_scope_notice()"), ("_ROLE_IDENTITIES", "ROLE_IDENTITIES")],
    "delegate_rounds": [("ABANDON_ASSUME_DEAD_FLAG", "ABANDON_ASSUME_DEAD_FLAG"), ("ABANDON_SUPERSEDED_BY_FLAG", "ABANDON_SUPERSEDED_BY_FLAG"),
                        ("ABANDON_DISCARD_REASON_FLAG", "ABANDON_DISCARD_REASON_FLAG"), ("CLUSTER_BUDGET_ROLE_SEQUENCE", "CLUSTER_BUDGET_ROLE_SEQUENCE")],
    "delegate_run_rules": [(n, n) for n in ["TIER_CHOICES", "WRITE_ROLES", "READ_ROLES", "RESUME_MUTATING_ROLES", "DELEGATE_ENABLED_KEY",
                                            "READ_REGRESSION_UNAVAILABLE_NOTE", "NO_SILENT_SUBSTITUTE_NOTE", "ATTACH_RAW_SECTION_TITLE",
                                            "RESUME_TICKET_PREFIX", "DELEGATE_RAW_SURFACE", "RESUME_REQUIRED_RC", "RESUME_FIELD_SESSION_ID",
                                            "RESUME_FIELD_MUST_FIX", "RESUME_FIELD_BASE_REV", "RESUME_FIELD_USAGE", "RESUME_FIELD_TICKET",
                                            "RESUME_FIELD_RESUME_FROM", "RESUME_FIELD_RESUME_MATCHED", "RESUME_FIELD_RUN_ID", "RESUME_FIELD_TICKET_COPY",
                                            "RESUME_FIELD_REPLY_EXTRACTED", "FRESH_REASON_FIELD", "OPENCODE_TRANSPORT_PROMPT_FIELD", "RESUME_ATTEMPT",
                                            "RESUME_FRESH_FALLBACK_ATTEMPT"]] + [("_DELEGATE_RAW_STDOUT_MARKER", "DELEGATE_RAW_STDOUT_MARKER")],
    "delegate_scope_rules": [("ALWAYS_ALLOWED_PATHS", "ALWAYS_ALLOWED_PATHS")],
    "finish_rules": [("_COMMITTED_ENTRY_CODE", "COMMITTED_ENTRY_CODE"), ("_PRIVATE_REF_UNCOMMITTED_NOTE", "PRIVATE_REF_UNCOMMITTED_NOTE")],
    "identity_args": [("NO_WORK_FOLDER_FIX", "NO_WORK_FOLDER_FIX")],
    "install_rules": [("ADD_HARNESS_ADAPTER", "ADD_HARNESS_ADAPTER")],
}
for mod_name, pairs in PUBLIC_CONSTS.items():
    mod = _il.import_module("pm_engine.domain." + mod_name)
    for py_name, rust_name in pairs:
        rows.append(("const", f"{mod_name}::{rust_name}", [[], {}], plain(getattr(mod, py_name))))

# ── cluster ──
NAMES = ["", "  ", "C-", "C-foo", "foo", "T-0001", "C-T-0001", "T-pm-12", "foo..bar", "foo.lock", "foo.", "foo.bar", "a.lockx",
         "foo.lock.bar", "a" * 40, "a" * 41, "가" * 21, "가" * 41, "-a", "_a", ".a", "a b", "한글", "a/b", "A-Za_z.0", " C-x ", "C-C-x", "T-0001x", "t-0001",
         "a@{b", "a~b", "a^b", "a:b", "a?b", "a*b", "a[b", "a\\b", "a.lock/x", "@", "a/.b"]
for n in NAMES:
    case("cluster", "cluster_name_of", cluster_rules.cluster_name_of, n)
    case("cluster", "cluster_branch_name", cluster_rules.cluster_branch_name, n)
    case("cluster", "is_auto_cluster_id", cluster_rules.is_auto_cluster_id, n)
    case("cluster", "_validate_cluster_name", cluster_rules._validate_cluster_name, n)

# ── conf ──
CONFS = [{}, {"qa.platforms": ""}, {"qa.platforms": "  "}, {"qa.platforms": "win", "test.win.cmd": "pytest -q"},
         {"qa.platforms": "win, mac", "test.win.cmd": "a", "test.mac.cmd": " b "}, {"qa.platforms": "core", "test.core.cmd": "x"},
         {"qa.platforms": "Win"}, {"qa.platforms": "a,a", "test.a.cmd": "x"}, {"qa.platforms": "a", "test.a.cmd": "x", "test.b.cmd": "y"},
         {"qa.platforms": "a", "test.a.cmd": "   "}, {"qa.platforms": "a,", "test.a.cmd": "x"}, {"qa.platforms": "x" * 33},
         {"test.z.cmd": "y", "qa.platforms": "a", "test.a.cmd": "x", "test.y.cmd": "q"}, {"qa.platforms": "a\x1fb"},
         {"qa.platforms": "\x1fa\x1f, b", "test.a.cmd": "x", "test.b.cmd": "\x1cy\x1f"}]
for conf in CONFS:
    case("conf", "platform_test_commands", conf_schema.platform_test_commands, conf)

# ── channel ──
for role, tier, conf in [("developer", "hard", {"delegate.developer.hard.harness": "  ", "delegate.developer.hard.model": ""}),
                         ("developer", "normal", {"delegate.developer.model": "x"}), ("architect", "hard", {"delegate.architect.hard.model": "x"}),
                         ("developer", "normal", {}), ("code-reviewer", "normal", {"delegate.code-reviewer.harness": "codex"}),
                         ("developer", "normal", {"delegate.developer.harness": "\u3000"})]:
    case("channel", "_mapping_is_unset", delegate_channel_rules._mapping_is_unset, role, tier, conf)
for line in ["model: x", "model:x", "model :  x ", "model", "models: x", " model: x", "model:", "model: \"a b\"", "model:\tx", "MODEL: x", "model\u3000: x"]:
    m = delegate_channel_rules._FRONTMATTER_MODEL_RE.fullmatch(line)
    rows.append(("channel", "_FRONTMATTER_MODEL_RE.fullmatch", [[line], {}], None if m is None else m.group(1)))
py_only("channel", "_FRONTMATTER_MODEL_RE", delegate_channel_rules._FRONTMATTER_MODEL_RE.fullmatch, "model\x1f: x")
for v in ['!!str 5', 'sonnet\t', '*a']:
    py_only("channel", "_frontmatter_model_scalar", delegate_channel_rules._frontmatter_model_scalar, v)
for v in ['&a x', '{{DELEGATE_MODEL_X}}', 'x\ny', '-', ':', 'claude-opus-4-1', '"claude-opus-4-1"', "'x'", '"{{DELEGATE_MODEL_DEVELOPER}}"', '1.5', 'null', '', '  ', '""', '"  "',
          'opus # comment', '[a, b]', 'yes', '~', '"a\\nb"', 'claude-3.5', '2026-12-10', '0x1F', '#x', 'a: b', '"unterminated', 'x\nmodel2: y']:
    case("channel", "_frontmatter_model_scalar", delegate_channel_rules._frontmatter_model_scalar, v)
for v in ['{{DELEGATE_MODEL_DEVELOPER}}', ' {{X}} ', '{{x}}', '{{X-Y}}', '{{1X}}', '{{X}}\n', 'x', '{{X}}}', '{{}}']:
    case("channel", "_is_unrendered_model_token", delegate_channel_rules._is_unrendered_model_token, v)

# ── prompt ──
for dirs in [(), (".claude",), (".claude", ".opencode", ".codex", ".agents"), ("",)]:
    case("prompt", "_prohibition", delegate_prompt_rules._prohibition, dirs)
case("prompt", "developer_verification_note", delegate_prompt_rules.developer_verification_note, None)
for value in [None, "none", "command: python3 -m pytest -q", "command:  a b  "]:
    parsed = verify_rules.parse(value, layer="repo") if value else None
    res = verify_rules.Resolved(parsed, "repo" if value else None)
    rows.append(("prompt", "developer_verification_note", [[{"resolved": value}], {}], delegate_prompt_rules.developer_verification_note(res)))

# ── rounds ──
def _budget(doc):
    return delegate_rounds.cluster_round_sequence((yaml.safe_load(doc.text) or {}).get("budget"), cluster="C-x")
_D = "architect: 1, developer_per_ticket: 1, code-reviewer: 1, fix: 1"
assert yaml.safe_load("budget: {" + _D + "}")["budget"] == cluster_rules.CLUSTER_BUDGET_DEFAULT
BUDGETS = ["x: 1", "budget: x", "budget: []", "budget: {" + _D + "}", "budget: {" + _D.replace("fix: 1", "fix: 2") + "}",
           "budget: {" + _D.replace("architect: 1", "architect: 0") + "}", "budget: {" + _D.replace("1", "0") + "}",
           "budget: {" + _D.replace("architect: 1", "architect: 많이") + "}", "budget: {" + _D.replace(", fix: 1", "") + "}",
           "budget: {" + _D.replace("developer_per_ticket: 1", "developer_per_ticket: true") + "}",
           "budget: {" + _D.replace("code-reviewer: 1", "code-reviewer: 1.0") + "}", "budget: {" + _D.replace("fix: 1", "fix: -1") + "}",
           "budget: {" + _D.replace("fix: 1", "fix: null") + "}", "budget: {" + _D.replace("fix: 1", "fix: '1'") + "}", "budget:",
           "budget: {" + _D + ", extra: 3}"]
py_only("rounds", "cluster_round_sequence", _budget, Y("budget: {" + _D.replace("fix: 1", "fix: 1000000000000000000000000000000") + "}"))
for b in BUDGETS:
    case("rounds", "cluster_round_sequence", _budget, Y(b))
class R:
    def __init__(self, ordinal, role): self.ordinal, self.role = ordinal, role
SEQ = ("architect", "developer", "code-reviewer", "developer")
for existing, role in [([], "architect"), ([], "developer"), ([(1, "architect")], "developer"), ([(2, "developer"), (1, "architect")], "code-reviewer"),
                       ([(1, "architect"), (2, "developer"), (3, "code-reviewer")], "developer"),
                       ([(1, "architect"), (2, "developer"), (3, "code-reviewer"), (4, "developer")], "developer"),
                       ([(1, "architect"), (2, "additional-reviewer")], "developer"), ([(1, "architect"), (1, "researcher")], "architect"),
                       ([(5, "developer"), (1, "architect")], "developer")]:
    rows.append(("rounds", "_cluster_budget_refusal", [[existing, role], {}],
                 delegate_rounds._cluster_budget_refusal(cluster="C-x", ticket="T-1", role=role, existing=[R(o, r) for o, r in existing], sequence=SEQ)))
REG = "## 회귀\n- 커맨드: `python3 -m pytest -q`\n- 결과: {result}\n"
for text in [REG.format(result="rc=0 · 10 passed"), REG.format(result="rc=1 · 1 failed"), REG.format(result="rc = 0"), REG.format(result="xrc=0"),
             REG.format(result="<rc=0 · 요약>"), REG.format(result="na"), REG.format(result=""), "", "## 회귀\n## 회귀\n",
             "## 회귀\n- 커맨드: `a`\n", "## 회귀\n- 커맨드: a\n- 결과: rc=0\n", "## 회귀\n- 커맨드: `a`\n- 결과 rc=0\n",
             "## 회귀\r\n- 커맨드: `a`\r\n- 결과: rc=0\r\n", "## 회귀\n\n- 커맨드: `  a  `\n\n- 결과:   rc=0·ok  \n## 다음\nx",
             "## 회귀\n- 커맨드: `a`\n- 결과: rc=0\n- 덧: x\n", REG.format(result="TODO rc=0"), REG.format(result="rc=00"), REG.format(result="·rc=0·")]:
    case("rounds", "parse_developer_regression_record", delegate_rounds.parse_developer_regression_record, text)
rows.append(("rounds", "_CLUSTER_RECORD_ABSENT", [["C-x"], {}], delegate_rounds._CLUSTER_RECORD_ABSENT.format(cluster="C-x")))

# ── run ──
TOKENS = ["tests/test_a.py", "tests/test_a.py::test_x", "tests/a.py에서", "tests/a.py를", "tests/a.py.", "C:\\x\\y.py", "C:x", "a", "./a",
          "a/b가나", "a.b.c/d", "..\\x", "/abs/x.py,", "tests/a.py)", "x/y…", "x/y：", "x/y，", "", "a::b", "a/b으로", "a/b에x"]
for t in TOKENS:
    m = delegate_run_rules._CONTRACT_TARGET_RE.match(t)
    rows.append(("run", "_CONTRACT_TARGET_RE.match", [[t], {}], None if m is None else m.group("path")))
TEXTS = ["tests/a.py 와 b/c.py 를 고친다", "a.bx", "/abs/x.py 와 rel/y.py", "x/y.py:: z", "README.md 를 고침", "v1.2.3 판",
         "src/a.rs에서 b.rs로", "a//b", "a/b/", "(a/b)", "'q/r'", "C:\\x\\y.py", "x.py…", "한글/경로.md", "a/b,c/d;e/f"]
for t in TEXTS:
    rows.append(("run", "_CONTRACT_REPO_PATH_RE.finditer", [[t], {}], [m.group("path") for m in delegate_run_rules._CONTRACT_REPO_PATH_RE.finditer(t)]))
py_only("run", "_additional_reviewer_raw_answer", delegate_run_rules._additional_reviewer_raw_answer,
        "# external_review raw 출력 (감사)\n# reviewer: claude\n\n판정: 통과\n\n[stderr]\nprogress\n")
for t in ["AT-001", "AT-01", "AT-0001", "at-001", "AT-001x", " AT-001", "AT-٠٠١"]:
    rows.append(("run", "_ARCHITECT_TEST_ID_RE.fullmatch", [[t], {}], delegate_run_rules._ARCHITECT_TEST_ID_RE.fullmatch(t) is not None))
RAWROWS = [{"id": "r1", "ticket": "T-1", "finished_at": "x", "started_at": "2026-01-02"}, {"id": "r2", "ticket": "T-1", "finished_at": None, "started_at": "2026-01-03"},
           {"id": "r3", "ticket": "T-1", "finished_at": "y", "started_at": "2026-01-01"}, "not-a-dict", {"id": "r4", "ticket": "T-2", "started_at": "2026"},
           {"id": "r5", "finished_at": "z"}, {"id": "r6", "ticket": "T-3", "finished_at": "z"}, {"id": "r7", "ticket": "T-3", "finished_at": "w", "started_at": "2026-01-09"},
           {"id": "r8", "ticket": "T-4", "finished_at": "v", "started_at": "2026-01-05"}, {"id": "r9x", "ticket": "T-4", "finished_at": "u", "started_at": "2026-01-05"}]
def _attach(rows_, sel):
    return delegate_run_rules.select_attached_raw_record(rows_.value, sel).get("id")
py_only("run", "select_attached_raw_record", _attach,
        J([{"id": "s1", "ticket": "T-5", "finished_at": "x", "started_at": 5}, {"id": "s2", "ticket": "T-5", "finished_at": "y", "started_at": "2026"}]), "T-5")
for sel in ["T-1", "T-2", "T-9", "r1", "r2", "r9", "T-3", "r5", "T-4"]:
    case("run", "select_attached_raw_record", _attach, J(RAWROWS), sel)
case("run", "select_attached_raw_record", _attach, J([{"id": "r10", "finished_at": None}, {"id": "r10", "finished_at": "t"}]), "r10")
for content in ["h\n## stdout\nout\n\n## stderr\nerr", "h\n## stdout\na\n\n## stderr\nb\n\n## stderr\nc", "no markers", "h\n## stdout\nonly"]:
    case("run", "_delegate_raw_stdout", lambda c: delegate_run_rules._delegate_raw_stdout(c, Path("raw.txt")), content)
for content in ["# additional_reviewer raw 출력 (감사)\n# reviewer: claude\n\n판정: 통과\n\n[stderr]\nprogress\n",
                "plain answer\n[stderr]\nx", "plain answer only", "# additional_reviewer raw 출력 (감사)\n#a\n#b\nbody",
                "# additional_reviewer raw 출력 (감사)\n# x\n  \nbody\n[stderr]\nz\n[stderr]\nw",
                "# additional_reviewer raw 출력 (감사)\n# reviewer: claude\n"]:
    case("run", "_additional_reviewer_raw_answer", delegate_run_rules._additional_reviewer_raw_answer, content)
def cand(**kw):
    base = {"surface": "delegate", "id": "c", "ticket": "T-7", "role": "code-reviewer", "harness": "claude", "rc": 0,
            "session_id": "s-1", "started_at": "2026-08-08T10:00:00+00:00", "finished_at": "2026-08-08T10:05:00+00:00",
            "reply_extracted": True}
    base.update(kw); return {k: v for k, v in base.items() if v is not ...}
RESUME = [cand(id="a"), cand(id="b", started_at="2026-08-08T11:00:00+00:00"), cand(id="c", rc=1, started_at="2026-08-09"),
          cand(id="d", session_id=None, started_at="2026-08-10"), cand(id="e", resume_matched=False, started_at="2026-08-11"),
          cand(id="f", reply_extracted=False, started_at="2026-08-12"), cand(id="g", harness="codex", started_at="2026-08-13"),
          cand(id="h", surface="additional-reviewer", started_at="2026-08-14"), cand(id="i", ticket="T-8", started_at="2026-08-15"),
          cand(id="j", session_id="   ", started_at="2026-08-16"), cand(id="k", reply_extracted=True, resume_matched=True, started_at="2026-08-07"),
          cand(id="l", rc=True, started_at="2026-08-17"), "junk", cand(id="n", started_at=...),
          cand(id="o", session_id=5, started_at="2026-08-19"), cand(id="p", started_at="2026-08-07T10:00:00+00:00"),
          cand(id="q", rc=None, started_at="2026-08-20"), cand(id="r", finished_at=None, started_at="2026-08-21")]
SELECTORS = ["T-7", "a", "d", "e", "f", "T-8", "zz", "n", "l"]
ROLE_HARNESS = [("code-reviewer", "claude"), ("developer", "claude"), ("code-reviewer", "codex")]
def _resume_matrix(rows_, selectors, pairs):
    out = []
    for sel in selectors:
        for role, harness in pairs:
            picked = delegate_run_rules.select_resume_record(rows_, selector=sel, role=role, harness=harness)
            out.append([sel, role, harness, None if picked is None else picked.get("id"),
                        delegate_run_rules.resume_unusable_reason(rows_, selector=sel, role=role, harness=harness)])
    return out
for legacy in [cand(id="L1", reply_extracted=..., started_at="2026-08-30"), cand(id="L2", rc=0.0, started_at="2026-08-30"),
               cand(id="L3", rc=False, started_at="2026-08-30"), cand(id="L4", started_at=None), cand(id="L5", started_at=5)]:
    py_only("run", "resume_selection_matrix", lambda rows_: _resume_matrix(rows_.value, ["T-7"], [("code-reviewer", "claude")]), J(RESUME + [legacy]))
case("run", "resume_selection_matrix", lambda rows_, sels, pairs: _resume_matrix(rows_.value, sels, pairs), J(RESUME), SELECTORS, ROLE_HARNESS)
case("run", "resume_selection_matrix", lambda rows_, sels, pairs: _resume_matrix(rows_.value, sels, pairs),
     J([cand(id="s", resume_matched=False, reply_extracted=False)]), ["T-7"], [("code-reviewer", "claude")])
for items, base, task in [(["항목 1", "  ", "항목 2"], "rev-1", "본문"), ((), None, "본문"), (["x"], "", "t\n"), (["a"], "r", "")]:
    case("run", "build_resume_change_payload", lambda **kw: delegate_run_rules.build_resume_change_payload(**kw), must_fix_items=items, base_rev=base, task_text=task)

# ── scope ──
for out in ["", " M a.py\0", "R  src/new.py\0ol d/old.py\0?? stray.txt\0", "RM n\0o\0 C x\0", "?? a b\0!! ign\0", "XY\0", "MM  lead\0",
            " R new\0", "C  cp\0orig\0", "R  last\0", " M\0", "AM 한글.py\0"]:
    case("scope", "parse_porcelain_z", delegate_scope_rules.parse_porcelain_z, out)
for out in ["1 .M N... 100644 100644 100755 aaa bbb outside/tool.sh\0", "2 R. N... 100644 100644 100644 ccc ddd R100 src/new.py\0outside/old.py\0",
            "? stray.txt\0", "u UU N... 100644 100644 100644 100644 h1 h2 h3 conf lict.py\0", "1 .M N...\0", "1 .M N... 1 2 3 a b path with  spaces\0",
            "# branch.oid abc\0", ""]:
    case("scope", "parse_porcelain_v2_modes", delegate_scope_rules.parse_porcelain_v2_modes, out)
SE = delegate_scope_rules.StatusEntry; WS = delegate_scope_rules.WorktreeState
STATES = [(WS((SE(" M", "a"),), (("a", "1"),), (("a", "N:1"),), "h1"), WS((SE(" M", "a"),), (("a", "2"),), (("a", "N:1"),), "h1")),
          (WS((SE(" M", "a"),), (("a", "1"),)), WS((SE(" M", "a"),), ())),
          (WS((SE(" M", "a"), SE("??", "b"))), WS((SE("M ", "a"),), (), (), "h2")),
          (WS((), (), (("x", "N:1"),)), WS((), (), (("x", "N:2"),))), (WS((SE(" M", "m"),), (), (("m", "N:1"),)), WS((SE(" M", "m"),), (), (("m", "N:2"),))), (WS((SE(" M", "z"), SE(" M", "가"), SE(" M", "B"))), WS(()))]
for before, after in STATES:
    case("scope", "changed_status_paths", delegate_scope_rules.changed_status_paths, before, after)
    case("scope", "head_moved", delegate_scope_rules.head_moved, before, after)
for path, allowed in [("a/b", ["a"]), ("ab", ["a"]), ("a", ["a"]), ("a", []), ("a/b", ["a/"]), ("x", ["", "y"])]:
    case("scope", "_covered", delegate_scope_rules._covered, path, allowed)
for paths in [[], ["b", "a", "b"], ["가", "Z"]]:
    case("scope", "format_warning", delegate_scope_rules.format_warning, paths)
for t in ["T-1", "T-*", "T-1/2", "T-[1]", "T\\1", "T?"]:
    rows.append(("scope", "_TICKET_ID_UNSAFE.search", [[t], {}], delegate_scope_rules._TICKET_ID_UNSAFE.search(t) is not None))

# ── finish ──
for v in ["2026-12-10T10:10:10+00:00", "2026-12-10T10:10:10Z", "2026-12-10T10:10:10.5Z", "2026-02-30T10:10:10Z", "2026-12-10T24:00:00Z",
          "2026-12-10T10:10:60Z", "0000-01-01T00:00:00Z", "２０２６-12-10T10:10:10Z", "2026-12-10T10:10:10+00:00\n", "2026-12-10 10:10:10+00:00",
          "2026-12-10T10:10:10+09:00", "2024-02-29T00:00:00Z", "2023-02-29T00:00:00Z", "2026-12-10T10:10:10.1234567Z",
          "2026-12-10T10:10:10.000001+00:00", "2026-12-10T10:10:10.123456Z", "9999-12-31T23:59:59.999999Z", "2026-13-01T00:00:00Z", "2026-04-31T00:00:00Z", "1900-02-29T00:00:00Z", "2000-02-29T00:00:00Z",
          "Z", "2026Z", "+00:00"]:
    case("finish", "_parse_utc_iso", finish_rules._parse_utc_iso, v)
def _touches(doc):
    return finish_rules._clean_touches((yaml.safe_load(doc.text) or {}).get("touches"))
for t in ["touches: a", "touches: ' a '", "touches: ''", "touches: '  '", "touches: [a, ' b ', '', c]", "touches:", "x: 1", "touches: []"]:
    case("finish", "_clean_touches", _touches, Y(t))
for t in ["touches: 5", "touches: [a, 3]", "touches: {a: 1}", "touches: [a, null]"]:
    py_only("finish", "_clean_touches", _touches, Y(t))
for tier, touches, changed, kw in [("pm-direct", ["a", "b", "c"], [], {}), ("pm-direct", ["a"], ["x.py"], {}), ("pm-direct", ["a"], ["x.py", "tests/test_x.py"], {}),
                                   ("pm-direct", ["d/"], ["x.md"], {"touched_file_count": 5}), ("pm-direct", ["d/"], [], {"unresolved_directories": ["d/", "e/"]}),
                                   ("normal", ["a", "b", "c"], ["x.py"], {}), ("pm-direct", [], ["src\\x.RS", "pkg/foo_test.py"], {}), ("pm-direct", [], ["a/b.js"], {}),
                                   ("pm-direct", [], ["x.\u212at"], {}), ("pm-direct", [], [" test_x.py "], {}), ("pm-direct", [], ["./tests/./x.py"], {}),
                                   ("pm-direct", [], ["x.spec.ts", "y.go"], {}), ("pm-direct", [], [".py"], {}), (None, [], [], {})]:
    case("finish", "pm_direct_finish_warnings", finish_rules.pm_direct_finish_warnings, tier, touches, changed, **kw)
for suffix in sorted(finish_rules._PM_DIRECT_CODE_SUFFIXES) + [".md", ".txt", ".json", ".toml", ".yaml", ".lock", ".h"]:
    case("finish", "pm_direct_finish_warnings", finish_rules.pm_direct_finish_warnings, "pm-direct", [], ["src/x" + suffix.upper()])
for t in ["---\nid: x\n---\nbody", "\ufeff---\nid: x\n---\n", "no fm", "---\nid: x", "---", "---\n---\n", "----\nx\n---"]:
    case("finish", "_frontmatter_head", finish_rules._frontmatter_head, t)
for t, k in [("completed_at: '2026'\n", "completed_at"), ("completed_at:  \"x\" # c\n", "completed_at"), ("completed_at: a # b\n", "completed_at"),
             ("completed_at:\n", "completed_at"), ("completed_at: ''\n", "completed_at"), ("x: 1\ncompleted_at : v  \r\n", "completed_at"),
             ("completed_at\n: v\n", "completed_at"), ("pre_completed_at: v\n", "completed_at"), ("completed_at: 'a\n", "completed_at"), ("a.b: v", "a.b"), ("axb: v", "a.b"),
             ("completed_at: '\n", "completed_at"), ("completed_at: \"\n", "completed_at")]:
    case("finish", "_fallback_frontmatter_scalar", finish_rules._fallback_frontmatter_scalar, t, k)
for p in ["work/a_1", "work/a_1/x", "./work/a_1/x", ".\\work\\a_1", "work/a_x/y", "work/_1", "work/a_1\n", "work/a_1\nx", "work/a/b_1", "work/a_١", "xwork/a_1",
          "work/a_1_2", "work/a_1x", "work/a_1/\n", "././work/a_1", "work/a_1\n\n"]:
    case("finish", "_has_worktree_touch_prefix", finish_rules._has_worktree_touch_prefix, p)
for spec, path in [(["a"], "a/b"), (["a/"], "a/b"), (["a"], "ab"), ([""], "x"), (["/"], "x"), ([], "a"), (["a/b"], "a")]:
    case("finish", "scope_covers", finish_rules.scope_covers, spec, path)
for line in [" M a.py", "?? x y", "M", ""]:
    case("finish", "_dirty_entry_path", finish_rules._dirty_entry_path, line)
for p in [".project_manager/.local", ".project_manager/.local/x", ".project_manager/.locality/x", ".project_manager", ""]:
    case("finish", "_is_local_runtime_path", finish_rules._is_local_runtime_path, p)
for s in ["a" * 40, "a" * 39, "a" * 64, "a" * 65, "A" * 40, "g" * 40]:
    rows.append(("finish", "_BLAME_SHA_RE.fullmatch", [[s], {}], finish_rules._BLAME_SHA_RE.fullmatch(s) is not None))
DIFFS = ["diff --git a/x.py b/x.py\n--- a/x.py\n+++ b/x.py\n@@ -0,0 +1,2 @@\n+a\n+b\n",
         "diff --git a/x b/x\nnew file mode 100644\n--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+a\n\\ No newline at end of file\n",
         "diff --git a/old b/new\nrename from old\nrename to new\n--- a/old\n+++ b/new\n@@ -3 +3 @@\n-x\n+y\n",
         "diff --git \"a/\\355\\225\\234.py\" \"b/\\355\\225\\234.py\"\n@@ -1 +1,3 @@\n+a\n ctx\n+b\n",
         "diff --git a/x y b/x y\n@@ -1 +1 @@\n+a\n", "noise\ndiff --git a/a b/a\n--- a/a\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n",
         "diff --git a/a b/a\n+++ b/b\n@@ +1 @@\n+x\n", "diff --git a/a b/a\r\n--- a/a\r\n+++ b/a\r\n@@ -1 +1 @@\r\n+x\r\n",
         "diff --git a/f b/f\nGIT binary patch\nliteral 0\n", "", "diff --git a/f b/f\n@@ -1,0 +5 @@\n+x\n@@ -9 +20,2 @@\n+y\n-z\n+w\n"]
def _added(text):
    added, unresolved = finish_rules._parsed_diff_added_lines(text)
    return dict(sorted(added.items())), unresolved
py_only("finish", "_parsed_diff_added_lines", _added, "diff --git a/f b/f\n@@ -1 +١٢ @@\n+x\n")
py_only("finish", "_parsed_diff_added_lines", _added, "diff --git a/f b/f\n@@ -1 +99999999999999999999 @@\n+x\n")
# D11: Python splitlines 는 U+2028 에서도 줄을 나눈다(Rust 는 git 줄 구분 `\n` 으로만).
py_only("finish", "_parsed_diff_added_lines", _added, "diff --git a/f b/f\n@@ -1 +1,3 @@\n+a\u2028b\n+c\n")
for d in DIFFS + ["diff --git a/z b/z\n@@ -0,0 +1 @@\n+z\ndiff --git a/a b/a\n@@ -0,0 +2 @@\n+a\n"]:
    case("finish", "_parsed_diff_added_lines", _added, d)
for touch, path in [("a", "a/b"), ("./a/", "a/b"), ("a\\b", "a/b/c"), (".", "x"), ("", "x"), ("a*", "zzz"), (":(glob)x", "y"), ("a[", "b"),
                    ("ab", "a/b"), (" a ", "a"), ("a", " a"), ("././a", "a")]:
    case("finish", "_touch_claims_path", finish_rules._touch_claims_path, touch, path)
for name, tpl, kw in [("_CLOSE_CODE_TREE_MISSING", finish_rules._CLOSE_CODE_TREE_MISSING, {"key": "C-x", "branch": "task/x", "folders": 3}),
                      ("_CLOSE_TREE_AMBIGUOUS", finish_rules._CLOSE_TREE_AMBIGUOUS, {"branch": "task/x", "count": 2, "trees": "/a, /b"}),
                      ("_INTEGRATION_TIP_UNDECLARED", finish_rules._INTEGRATION_TIP_UNDECLARED, {"ticket": "T-1"}),
                      ("_INTEGRATION_TIP_UNRESOLVED", finish_rules._INTEGRATION_TIP_UNRESOLVED, {"ticket": "T-1", "branch": "task/x", "tree": "/t"}),
                      ("_RESIDUAL_POPULATION_UNRESOLVED", finish_rules._RESIDUAL_POPULATION_UNRESOLVED, {"ticket": "T-1", "tip": "abc"}),
                      ("_UNBORN_BASELINE_GUARD_OFF", finish_rules._UNBORN_BASELINE_GUARD_OFF, {"ticket": "T-1", "branch": "task/x"}),
                      ("_UNBORN_SKELETON_NOTE", finish_rules._UNBORN_SKELETON_NOTE, {"ticket": "T-1", "count": 4}),
                      ("_PRIVATE_REF_UNMERGED_NOTE", finish_rules._PRIVATE_REF_UNMERGED_NOTE, {"sha": "abc1234"})]:
    rows.append(("finish", name, [[], kw], tpl.format(**kw)))

# ── diff ──
BLOCKS = [["diff --git a/x b/x\n"], ["diff --git a/x b/y\n", "rename from x\n", "rename to y\n"], ["diff --git a/x b/x\n", "copy from x\n", "copy to z\n"],
          ["diff --git \"a/\\303\" \"b/\\303\"\n"], ["diff --git \"a/\\777\" b/x\n"], ["diff --git a/x\tb/x\n"], ["diff --git a/x b/x extra\n"],
          ["diff --git a/x\n"], ["diff --git c/x d/x\n"], ["diff --git a/x b/x\n", "--- a/x\t2026\n", "+++ b/y\t2026\n"], ["diff --git a/x b/x\n", "--- \"a/q\\\"\"\n", "+++ \"b/q\\\"\"\n"],
          ["diff --git a/x b/x\n", "--- \"a/q\" junk\n"], ["diff --git a/x b/x\n", "--- /dev/null\n", "+++ /dev/null\n"], ["diff --git a/x b/x\n", "--- a/\n"],
          ["diff --git a/x b/x\n", "@@ -1 +1 @@\n", "--- a/zzz\n"], ["not a diff"], [], ["diff --git \"a/x\\q\" b/x\n"], ["diff --git \"a/x\\\" b/x\n"],
          ["diff --git a/x b/x\n", "rename from a\n", "rename from b\n"], ["diff --git \"a/\\t\\a\\b\\f\\v\\r\\n\" b/x\n"], ["diff --git\u3000a/x b/x\n"],
          ["diff --git  a/x  b/x  \n"], ["diff --git a/x b/x\x1f\n"], ["diff --git \"a/x b/x\n"], ["diff --git \"a/\\12x\" b/x\n"],
          ["diff --git a/x b/x\n", "--- \"a/\\777\"\n"], ["diff --git a/x b/x\n", "--- b/x\n"], ["diff --git a/x y b/x y\n", "--- a/x y\n"]]
for b in BLOCKS:
    case("diff", "_diff_block_path", review_diff_rules._diff_block_path, b)

# ── identity / install ──
case("identity", "no_work_folder_fix", identity_args.no_work_folder_fix)
case("install", "adapter_directories", install_rules.adapter_directories)


# ── 둘러보기 정규식 무작위 묶음(결정적) ──
import random as _random
_rng = _random.Random(1120)
_ALPHA = list("ab.Z9_-/\\:") + ["::", "에서", "에", "가", "으로", "로", " ", "\n", "\t", ",", ".", ")", "…", "·", "，", "。", "：", "한", "'", "`", "C:", "　", "\xa0"]
for _ in range(FUZZ):
    text = "".join(_rng.choice(_ALPHA) for _ in range(_rng.randint(0, 9)))
    token = text.split()[0] if text.split() else ""
    m = delegate_run_rules._CONTRACT_TARGET_RE.match(token)
    rows.append(("fuzz", "_CONTRACT_TARGET_RE.match", [[token], {}], None if m is None else m.group("path")))
    rows.append(("fuzz", "_CONTRACT_REPO_PATH_RE.finditer", [[text], {}],
                 [m.group("path") for m in delegate_run_rules._CONTRACT_REPO_PATH_RE.finditer(text)]))

# ── 묶음 이름: Python 이 받는 이름은 git 도 받는가(생성 때 확인, 자료에는 싣지 않는다) ──
import subprocess as _sp, tempfile as _tf
with _tf.TemporaryDirectory() as _home:
    _env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": _home, "GIT_CONFIG_NOSYSTEM": "1", "LC_ALL": "C"}
    _bad = [n for n in NAMES if cluster_rules._validate_cluster_name(n) is None and _sp.run(
        ["git", "check-ref-format", "--branch", cluster_rules.cluster_branch_name(n)], env=_env, capture_output=True).returncode != 0]
    if _bad:
        raise SystemExit(f"Python 이 받은 이름을 git 이 거절: {_bad}")

sys.settrace(None)
import ast
# 옮기지 않는 줄: install_rules 등록부 모양 확인(C4, Rust 상수 형이 막는다), C-quote 방어 분기 셋(C4, Rust 는 한 함수가 따옴표 마디를 끝까지 읽는다)
def _lines_of(func, needles):
    """함수 안 raise 문 가운데 글에 needle 이 든 것의 줄 범위 전부."""
    text = Path(func.__code__.co_filename).read_text(encoding="utf-8")
    tree = ast.parse(text)
    out = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef) and node.name == func.__name__:
            for sub in ast.walk(node):
                if isinstance(sub, ast.Raise) and any(n in ast.get_source_segment(text, sub) for n in needles):
                    out |= set(range(sub.lineno, sub.end_lineno + 1))
    return out
NOT_PORTED = {
    "adapter_directories": _lines_of(install_rules.adapter_directories, ["raise _AdapterRegistrySchemaError("]),
    "_git_c_unquote": _lines_of(review_diff_rules._git_c_unquote, ['raise ValueError("Git C-quote 경로가 큰따옴표로', 'raise ValueError("Git C-quote 경로의 escape가 끝나지']),
    "_quoted_git_path_atom": _lines_of(review_diff_rules._quoted_git_path_atom, ['raise ValueError("C-quoted atom이 아닙니다")']),
}
missed = {}
for func in TARGETS:
    path = Path(func.__code__.co_filename).resolve()
    tree = ast.parse(path.read_text(encoding="utf-8"))
    doc = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef) and node.lineno == func.__code__.co_firstlineno or (isinstance(node, ast.FunctionDef) and node.name == func.__name__ and node.lineno <= func.__code__.co_firstlineno + 5):
            if node.body and isinstance(node.body[0], ast.Expr) and isinstance(node.body[0].value, ast.Constant) and isinstance(node.body[0].value.value, str):
                doc = set(range(node.body[0].lineno, node.body[0].end_lineno + 1))
            break
    lines = {l for l in code_lines(func.__code__) if (path, l) not in SEEN} - doc - NOT_PORTED.get(func.__name__, set())
    missed[f"{func.__module__.split('.')[-1]}.{func.__name__}"] = sorted(lines)
RUST_NAMES = {  # 줄의 두 번째 칸은 Rust 공개 이름(모듈::이름). 2.2절과 같다.
    "cluster_name_of": "cluster_rules::cluster_name_of", "cluster_branch_name": "cluster_rules::cluster_branch_name",
    "is_auto_cluster_id": "cluster_rules::is_auto_cluster_id", "_validate_cluster_name": "cluster_rules::validate_cluster_name",
    "platform_test_commands": "conf_schema::platform_test_commands",
    "_mapping_is_unset": "delegate_channel_rules::mapping_is_unset", "_FRONTMATTER_MODEL_RE.fullmatch": "delegate_channel_rules::frontmatter_model_value",
    "_frontmatter_model_scalar": "delegate_channel_rules::frontmatter_model_scalar",
    "_is_unrendered_model_token": "delegate_channel_rules::is_unrendered_model_token",
    "_prohibition": "delegate_prompt_rules::prohibition", "developer_verification_note": "delegate_prompt_rules::developer_verification_note",
    "cluster_round_sequence": "delegate_rounds::cluster_round_sequence", "_cluster_budget_refusal": "delegate_rounds::cluster_budget_refusal",
    "parse_developer_regression_record": "delegate_rounds::parse_developer_regression_record",
    "_CLUSTER_RECORD_ABSENT": "delegate_rounds::cluster_record_absent",
    "_CONTRACT_TARGET_RE.match": "delegate_run_rules::contract_target_path", "_CONTRACT_REPO_PATH_RE.finditer": "delegate_run_rules::contract_repo_paths",
    "_ARCHITECT_TEST_ID_RE.fullmatch": "delegate_run_rules::is_architect_test_id",
    "select_attached_raw_record": "delegate_run_rules::select_attached_raw_record", "_delegate_raw_stdout": "delegate_run_rules::delegate_raw_stdout",
    "_additional_reviewer_raw_answer": "delegate_run_rules::additional_reviewer_raw_answer",
    "resume_selection_matrix": "delegate_run_rules::select_resume_record+resume_unusable_reason",
    "build_resume_change_payload": "delegate_run_rules::build_resume_change_payload",
    "parse_porcelain_z": "delegate_scope_rules::parse_porcelain_z", "parse_porcelain_v2_modes": "delegate_scope_rules::parse_porcelain_v2_modes",
    "head_moved": "delegate_scope_rules::head_moved", "changed_status_paths": "delegate_scope_rules::changed_status_paths",
    "_covered": "delegate_scope_rules::covered", "format_warning": "delegate_scope_rules::format_warning",
    "_TICKET_ID_UNSAFE.search": "delegate_scope_rules::ticket_id_is_unsafe",
    "_parse_utc_iso": "finish_rules::parse_utc_iso", "_clean_touches": "finish_rules::clean_touches",
    "pm_direct_finish_warnings": "finish_rules::pm_direct_finish_warnings", "_frontmatter_head": "finish_rules::frontmatter_head",
    "_fallback_frontmatter_scalar": "finish_rules::fallback_frontmatter_scalar", "_has_worktree_touch_prefix": "finish_rules::has_worktree_touch_prefix",
    "scope_covers": "finish_rules::scope_covers", "_dirty_entry_path": "finish_rules::dirty_entry_path",
    "_is_local_runtime_path": "finish_rules::is_local_runtime_path", "_BLAME_SHA_RE.fullmatch": "finish_rules::is_blame_sha",
    "_parsed_diff_added_lines": "finish_rules::parsed_diff_added_lines", "_touch_claims_path": "finish_rules::touch_claims_path",
    "_CLOSE_CODE_TREE_MISSING": "finish_rules::close_code_tree_missing", "_CLOSE_TREE_AMBIGUOUS": "finish_rules::close_tree_ambiguous",
    "_INTEGRATION_TIP_UNDECLARED": "finish_rules::integration_tip_undeclared", "_INTEGRATION_TIP_UNRESOLVED": "finish_rules::integration_tip_unresolved",
    "_RESIDUAL_POPULATION_UNRESOLVED": "finish_rules::residual_population_unresolved",
    "_UNBORN_BASELINE_GUARD_OFF": "finish_rules::unborn_baseline_guard_off", "_UNBORN_SKELETON_NOTE": "finish_rules::unborn_skeleton_note",
    "_PRIVATE_REF_UNMERGED_NOTE": "finish_rules::private_ref_unmerged_note",
    "_diff_block_path": "review_diff_rules::diff_block_path", "no_work_folder_fix": "identity_args::no_work_folder_fix",
    "adapter_directories": "install_rules::adapter_directories",
}
_unmapped = sorted({n for b, n, *_ in rows if b != "const" and n not in RUST_NAMES})
if _unmapped:
    raise SystemExit(f"Rust 이름이 없는 함수: {_unmapped}")
_unknown = sorted({b for b, *_ in rows if b not in BUNDLES})
if _unknown:
    raise SystemExit(f"없는 묶음: {_unknown}")
rows = [(b, n if b == "const" else RUST_NAMES[n], a, r) for b, n, a, r in rows]
dumps = lambda v: json.dumps(v, ensure_ascii=False, separators=(",", ":"))
out = [f"{b}\t{n}\t{dumps(a).encode('utf-8').hex()}\t{dumps(r).encode('utf-8').hex()}" for b, n, a, r in rows]
out_path.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
import collections
cnt = collections.Counter(b for b, *_ in rows)
print("줄", len(rows), "바이트", out_path.stat().st_size)
for _bundle in BUNDLES:
    print(f"  {_bundle}: 줄 {cnt.get(_bundle, 0)} · 다른 동작으로 뺀 입력 {python_only.get(_bundle, 0)}")
print("다른 동작으로 뺀 입력 합계", sum(python_only.values()))
_empty = [b for b in BUNDLES if cnt.get(b, 0) == 0]
if _empty:
    raise SystemExit(f"0건 묶음: {_empty}")
for k, v in missed.items():
    if v: print("  지나지 않은 줄", k, v)
print("지나지 않은 줄 합계", sum(len(v) for v in missed.values()))
