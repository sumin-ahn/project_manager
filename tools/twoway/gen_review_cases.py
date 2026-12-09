"""리뷰 기록 읽기(review_form 의 읽기 쪽, review_verdict 전부)를 Python 판으로 돌린 기록을 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_review_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--tickets <tickets 폴더>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/review_cases.hex` 다.

한 줄은 `묶음<TAB>입력 JSON hex<TAB>기록 JSON hex` 다. JSON 은 `json.dumps(ensure_ascii=False, separators=(",", ":"))`.
`--tickets` 를 주지 않으면 저장소에 넣는 합성 입력(묶음 json·form·marker·verdict·verify_row·expected_match)을 쓰고,
끝에 대상 함수마다 지나지 않은 줄을 찍는다. `--tickets` 를 주면 그 폴더 아래 `.md` 전부를 `real` 묶음으로 적는다
(대조 장치 전용, 입력은 `[상대 경로, 글, 역할, 순번]`). 기록 꼴은 Rust `crates/pm-core/examples/review_records/record.rs`
와 같다.
"""
import argparse
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "review_cases.hex"
FIXTURES = REPO_ROOT / "tests" / "fixtures"
U64_LIMIT = 2 ** 64

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--tickets", type=Path)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import review_contract, round_rules  # noqa: E402
from pm_engine.domain import review_form as rf  # noqa: E402
from pm_engine.domain import review_verdict as rv  # noqa: E402


def dumps(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


# ── 기록 ─────────────────────────────────────────────────────────────────

def guard(run):
    try:
        return run()
    except rf.PMReviewError as exc:
        return ["err", exc.code, str(exc)]


def ordinal_or_zero(value):
    """0 이상 u64 범위의 정수면 그 값, 아니면 0(Rust 순번은 u64 다)."""
    if isinstance(value, int) and not isinstance(value, bool) and 0 <= value < U64_LIMIT:
        return value
    return 0


def finding_row(item, ordinal, role, version):
    f = rf._pm_review_parse_finding(item, ordinal, reviewer_role=role, version=version)
    contract = None if f.fix_contract is None else [[k, v] for k, v in f.fix_contract.items()]
    return ["finding", f.id, f.classification, f.authority, f.evidence, f.recommendation, f.design_change,
            f.reviewer_ordinal, f.severity, f.reviewer_role, contract]


def confirmation_row(item, ordinal, role):
    c = rf._pm_review_parse_confirmation(item, ordinal, reviewer_role=role)
    return ["confirmation", c.id, c.status, c.evidence, c.reviewer_ordinal, c.reviewer_role]


def disposition_row(item, ordinal, role):
    d = rf._pm_review_parse_disposition(item, ordinal, reviewer_role=role)
    return ["disposition", d.id, d.decision, d.reason, d.scope, d.prerequisite, d.reviewer_ordinal, d.reviewer_role]


def verify_row(item):
    v = rf._pm_review_parse_verify_row(item)
    return ["verify", v.id, v.machine_verifiable, v.command, v.expected, v.before, v.reason]


def machine_confirmation_row(item, round_ordinal):
    m = rf._pm_review_parse_machine_confirmation_row(item, round_ordinal=round_ordinal)
    return ["mconf", m.id, m.status, m.command, m.observed, m.round]


def rows(value, row):
    return None if not isinstance(value, list) else [guard(lambda item=item: row(item)) for item in value]


def keys_record(run):
    result = guard(run)
    return "ok" if result is None else result


def block_record(block, role, ordinal):
    """블록 하나에 옮긴 해석 함수를 모두 적용한다(조합은 기록 꼴 몫, 각 단계는 엔진 함수)."""
    value, kind = block.value, block.kind
    out = {"kind": kind}
    if kind == rf.PM_REVIEW_BLOCK:
        review_role = role if role in rf.REVIEW_ROLES else rf.INTERNAL_REVIEW_ROLE
        out["keys"] = keys_record(lambda: rf._pm_review_exact_keys(value, rf.PM_REVIEW_PAYLOAD_KEYS, rf.PM_REVIEW_BLOCK))
        out["version"] = guard(lambda: rf._pm_review_version(value, rf.PM_REVIEW_BLOCK))
        version = out["version"] if isinstance(out["version"], int) else rf.PM_REVIEW_VERSION
        out["rows"] = rows(value.get("findings"), lambda item: finding_row(item, ordinal, review_role, version))
        out["rows2"] = rows(value.get("confirmations"), lambda item: confirmation_row(item, ordinal, review_role))
    elif kind == rf.PM_REVIEW_VERIFY_BLOCK:
        out["keys"] = keys_record(
            lambda: rf._pm_review_exact_keys(value, rf.PM_REVIEW_VERIFY_PAYLOAD_KEYS, rf.PM_REVIEW_VERIFY_BLOCK))
        out["version"] = guard(
            lambda: rf._pm_review_version(value, rf.PM_REVIEW_VERIFY_BLOCK, allowed=(rf.PM_REVIEW_VERIFY_VERSION,)))
        out["rows"] = rows(value.get("verifications"),
                           lambda item: ["unfilled"] if rf._pm_review_verify_row_is_unfilled(item) else verify_row(item))
    elif kind == rf.PM_REVIEW_DISPOSITION_BLOCK:
        out["role"] = guard(lambda: rf._pm_review_disposition_role(value))
        out["version"] = guard(lambda: rf._pm_review_version(
            value, rf.PM_REVIEW_DISPOSITION_BLOCK, allowed=(rf.PM_REVIEW_DISPOSITION_VERSION,)))
        base = (rf.PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS if "finding_zero" in value
                else rf.PM_REVIEW_DISPOSITION_PAYLOAD_KEYS)
        out["keys"] = keys_record(lambda: rf._pm_review_exact_keys(
            value, rf._pm_review_disposition_payload_keys(value, base), rf.PM_REVIEW_DISPOSITION_BLOCK))
        channel = out["role"] if isinstance(out["role"], str) else rf.INTERNAL_REVIEW_ROLE
        block_ordinal = ordinal_or_zero(value.get("reviewer_ordinal"))
        out["rows"] = rows(value.get("dispositions"), lambda item: disposition_row(item, block_ordinal, channel))
    elif kind == rf.PM_REVIEW_CONFIRMATION_BLOCK:
        out["keys"] = keys_record(lambda: rf._pm_review_exact_keys(
            value, rf.PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS, rf.PM_REVIEW_CONFIRMATION_BLOCK))
        out["version"] = guard(lambda: rf._pm_review_version(
            value, rf.PM_REVIEW_CONFIRMATION_BLOCK, allowed=(rf.PM_REVIEW_MACHINE_CONFIRMATION_VERSION,)))
        block_round = ordinal_or_zero(value.get("round"))
        out["rows"] = rows(value.get("confirmations"), lambda item: machine_confirmation_row(item, block_round))
    return out


def scan(text, with_values):
    try:
        blocks = rf._pm_review_json_blocks(text)
    except rf.PMReviewError as exc:
        return ["err", exc.code, str(exc)], []
    return ["ok", [[b.kind, dumps(b.value)] if with_values else b.kind for b in blocks]], blocks


def diagnostic_record(d):
    return None if d is None else [d.code, d.reason, d.repair]


def assessment_record(outcome, diagnostic):
    return [outcome.verdict, outcome.must_fix_items, diagnostic_record(diagnostic)]


def text_record(text, role, ordinal, group):
    """글 하나의 기록. `json` 은 블록 값까지, `verdict` 는 판정까지, `real` 은 둘 다."""
    with_values = group in ("json", "real")
    with_verdict = group in ("verdict", "real")
    requoted = rf._pm_review_requote_verify_placeholder(text)
    out = {"refused": rf.pm_review_refused_marker_present(text), "requoted": requoted != text}
    out["scan"], blocks = scan(text, with_values)
    if requoted != text:
        out["scan_rq"], blocks = scan(requoted, with_values)
    out["blocks"] = [block_record(b, role, ordinal) for b in blocks]
    if not with_verdict:
        return out
    out["words"] = list(rv.verdict_words(text))
    out["kinds"] = [rv.verdict_kind(w) for w in out["words"]]
    out["items"] = rv._extract_internal_must_fix_items(text)
    # 산문 판정은 값(`_internal_reply_outcome`)과 진단(`_internal_reply_assessment`)을 따로 지나게 적는다.
    out["reply"] = assessment_record(rv._internal_reply_outcome(text), rv._internal_reply_assessment(text).diagnostic)
    block = rv._internal_block_assessment(text)
    out["block"] = assessment_record(block.outcome, block.diagnostic)
    v = rv._internal_round_verdict(text)
    out["round"] = [v.outcome.verdict, v.outcome.must_fix_items, diagnostic_record(v.diagnostic), v.source,
                    None if v.conflict is None else [[k, x] for k, x in v.conflict.items()], v.note]
    return out


def verify_row_record(row_text):
    """verify 행 하나를 빈 양식 걸러내기 없이 바로 해석한다(boolean 검사 자리)."""
    return guard(lambda: verify_row(json.loads(row_text, object_pairs_hook=rf._pm_review_json_object)))


def expected_match_record(expected, output):
    match = rf.expected_match(expected, output)
    return None if match is None else [match.start(), match.end()]


# ── 합성 입력 ────────────────────────────────────────────────────────────

def fence(kind, payload, raw=False):
    return f"```{kind}\n{payload if raw else dumps(payload)}\n```\n"


CONTRACT = {"location": "a.py:1", "failure": "실패", "design": "설계", "test": "tests/test_a.py",
            "command": "python3 -m pytest tests/test_a.py -q", "expected": "1 passed"}
OMIT = object()


def finding(**over):
    base = {"id": "F-001", "class": "implementation-defect", "severity": "must-fix", "authority": "권위",
            "evidence": "증거", "recommendation": "권고", "fix_contract": dict(CONTRACT), "design_change": False}
    base.update(over)
    return {k: v for k, v in base.items() if v is not OMIT}


def review(findings=None, confirmations=None, version=3, **over):
    payload = {"version": version, "findings": [finding()] if findings is None else findings,
               "confirmations": [] if confirmations is None else confirmations}
    payload.update(over)
    return {k: v for k, v in payload.items() if v is not OMIT}


FINDING_VARIANTS = [
    finding(), finding(severity="should-fix"), finding(severity="suggestion"), finding(id="X-001"),
    finding(id="f-001"), finding(id="F001"), finding(id="T0684-R01"), finding(id="  "), finding(id=3),
    finding(**{"class": "bogus"}), finding(**{"class": ""}), finding(severity="bad"), finding(severity=""),
    finding(design_change="false"), finding(design_change=0), finding(fix_contract="x"), finding(fix_contract=OMIT),
    finding(fix_contract={**CONTRACT, "extra": "x"}),
    finding(fix_contract={k: v for k, v in CONTRACT.items() if k != "test"}),
    finding(fix_contract={**CONTRACT, "command": "a; b"}), finding(fix_contract={**CONTRACT, "command": "a\nb"}),
    finding(fix_contract={**CONTRACT, "command": "echo $(x)"}), finding(fix_contract={**CONTRACT, "location": "<위치>"}),
    finding(fix_contract={**CONTRACT, "test": "TODO later"}), finding(fix_contract={**CONTRACT, "test": "nA"}),
    finding(fix_contract={**CONTRACT, "test": "none"}), finding(fix_contract={**CONTRACT, "test": "nonexistent.py"}),
    finding(fix_contract={**CONTRACT, "expected": "미정"}), finding(fix_contract={**CONTRACT, "design": " "}),
    finding(fix_contract={**CONTRACT, "design": 1}), finding(authority=""), finding(evidence=None),
    finding(recommendation="  권고  "), finding(extra=1), finding(id=OMIT), "not-object", [], None,
]
LEGACY_V1 = {k: v for k, v in finding().items() if k not in ("fix_contract", "severity")}
LEGACY_V2 = {k: v for k, v in finding().items() if k != "fix_contract"}
CONFIRMATIONS = [
    {"id": "F-001", "status": "resolved", "evidence": "확인"}, {"id": "F-001", "status": "unresolved", "evidence": "x"},
    {"id": "F-002", "status": "regressed", "evidence": "y"}, {"id": "X-001", "status": "resolved", "evidence": "z"},
    {"id": "F-001", "status": "bogus", "evidence": "y"}, {"id": "F-001", "status": "resolved"},
    {"id": "F-001", "status": "resolved", "evidence": ""}, {"id": "", "status": "resolved", "evidence": "e"}, "x",
]
VERIFY_ROWS = [
    {"id": "F-001", "machine_verifiable": True, "command": "pytest -q", "expected": "1 passed", "before": "1 failed",
     "reason": ""},
    {"id": "X-002", "machine_verifiable": False, "command": "", "expected": "설계 판단", "before": "",
     "reason": "design-judgment"},
    {"id": "F-003", "machine_verifiable": False, "command": "", "expected": "빈틈", "before": "",
     "reason": "prescription-gap"},
    {"id": "F-004", "machine_verifiable": True, "command": "a | b", "expected": "x", "before": "y", "reason": ""},
    {"id": "F-004", "machine_verifiable": True, "command": "\npytest", "expected": "x", "before": "y", "reason": ""},
    {"id": "F-005", "machine_verifiable": True, "command": "", "expected": "x", "before": "y", "reason": ""},
    {"id": "F-006", "machine_verifiable": True, "command": "c", "expected": "x", "before": "y", "reason": "r"},
    {"id": "F-007", "machine_verifiable": True, "command": "c", "expected": "x", "before": " x ", "reason": ""},
    {"id": "F-008", "machine_verifiable": False, "command": "c", "expected": "x", "before": "", "reason": "design-judgment"},
    {"id": "F-009", "machine_verifiable": False, "command": "", "expected": " ", "before": "", "reason": "design-judgment"},
    {"id": "F-010", "machine_verifiable": False, "command": "", "expected": "x", "before": "", "reason": "bogus"},
    {"id": "Z-001", "machine_verifiable": True, "command": "c", "expected": "x", "before": "y", "reason": ""},
    {"id": "F-011", "machine_verifiable": "true", "command": "c", "expected": "x", "before": "y", "reason": ""},
    {"id": "F-012", "machine_verifiable": True, "command": 1, "expected": "x", "before": "y", "reason": ""},
    {"id": "F-013", "machine_verifiable": True, "command": "c", "expected": "x", "before": "y"}, "row", [1],
]
DISPOSITIONS = [
    {"id": "F-001", "decision": "accepted", "reason": "r", "scope": "s", "prerequisite": ""},
    {"id": "F-002", "decision": "rejected", "reason": "r", "scope": "", "prerequisite": ""},
    {"id": "F-003", "decision": "decision-required", "reason": "r", "scope": "", "prerequisite": "p"},
    {"id": "F-004", "decision": "accepted", "reason": "r", "scope": " ", "prerequisite": ""},
    {"id": "F-005", "decision": "rejected", "reason": "r", "scope": "s", "prerequisite": ""},
    {"id": "F-006", "decision": "decision-required", "reason": "r", "scope": "s", "prerequisite": "p"},
    {"id": "F-007", "decision": "decision-required", "reason": "r", "scope": "", "prerequisite": ""},
    {"id": "F-008", "decision": "bogus", "reason": "r", "scope": "", "prerequisite": ""},
    {"id": "F-009", "decision": "accepted", "reason": "", "scope": "s", "prerequisite": ""},
    {"id": "F-010", "decision": "accepted", "reason": "r", "scope": 1, "prerequisite": ""},
    {"id": "F-011", "decision": "accepted", "reason": "r", "scope": "s"}, "x",
]
MACHINE_CONFIRMATIONS = [
    {"id": "F-001", "status": "resolved", "command": "pytest", "observed": "1 passed"},
    {"id": "X-001", "status": "unresolved", "command": "c", "observed": "o"},
    {"id": "Q-001", "status": "resolved", "command": "c", "observed": "o"},
    {"id": "F-001", "status": "nope", "command": "c", "observed": "o"},
    {"id": "F-001", "status": "resolved", "command": "", "observed": "o"},
    {"id": "F-001", "status": "resolved", "command": "c", "observed": " "},
    {"id": "F-001", "status": "resolved", "command": "c"}, 5,
]
# 산문 판정 글(시험 대응표 표 2 의 입력과 경계 변형).
REPLIES = [
    "판정: 통과\n\n## must-fix\n- 없음\n", "판정: 반려\n\n## must-fix\n1. 첫째\n2. 둘째\n",
    "판정: **통과**\n\n## must-fix\n- 해당 없음\n", "판정: PASS/REJECT\n", "판정: [통과 | 반려]\n", "판정: 비통과\n",
    "> 판정: 반려\n판정: 통과\n\n## must-fix\n- n/a\n", "```\n판정: 반려\n```\n판정: 통과\n\n## must-fix\n- none.\n",
    "~~~\n판정: 반려\n~~~\n", "  - 판정 : 반려\n\n**must-fix**:\n- 실제\n",
    "## 판정: 반려\n\nmust-fix 2건 남았습니다.\n- a\n- b\n",
    "판정: 반려\n\nMUST FIX (high): 인라인 항목\n- 둘째\n", "판정: 반려\n\n### must-fix:\n\n- 하나\n\n확인 결과\n- 둘\n",
    "판정: 반려\n\n## must-fix\n- 없음\n- 실제\n", "판정: 반려\n\n## must-fix\n- 없음\n", "판정: 통과\n\n## must-fix\n- 하나\n",
    "판정: 반려\n\n## must-fix\n````\n- 펜스 안\n```\n````\n1. 실제\n", "판정: 반려\n\n## must-fix\n~~~text\n- x\n~~~ \n2) 둘째\n",
    "판정: 반려\n\nmust-fix\n\n- 하나\n\n나머지 판정:\n- 둘\n", "판정: 반려\n\n## must-fix\n| a |\n- 하나\n   이어짐\n",
    "판정: 통과\n\nmust-fix: 없음\n", "판정: 반려\nmust-fix 는 아래와 같다\n", "판정:\n",
    "판정: 통과\r\n\r\n## must-fix\r\n- 없음\r\n", "판정: 통과 \n## must-fix\n- 없음\n", "", "   \n",
    "검토는 완료됐습니다.", "판정: 반려\n\n## must-fix\n\n```text\n- 가짜\n## 가짜 제목\n```\n1. 실제 항목\n",
    "판정: 반려\n\n**must-fix**\n1. 실제 결함\n\n**확인 결과**\n- 후속\n",
    "판정: 반려\n\n## must-fix\n검토 결과만 있고 목록은 비어 있습니다.\n",
]
# 추가 리뷰어 출력 품질 시험(test_additional_reviewer_output_quality.py)의 판정 낱말 입력.
ADDITIONAL_REVIEWER_TEXTS = [
    "판정: 반려\n\n**must-fix**:\n- 옛 지적\n\n판정: 통과\n",
    "참고: 이전 라운드에서는 판정: 반려 였다.\n\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n",
    "회귀 통과 확인. 문제 없음.\n\n**must-fix** (반드시 수정):\n- 없음\n",
    "이번 리뷰의 판정: 통과 이다.\n\n**must-fix** (반드시 수정):\n- 없음\n", "이번 리뷰의 판정: 반려 이다.\n",
    "판정: [통과 | 반려]\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- 없음\n",
    "```\n판정: 반려\n```\n\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n",
    "> 판정: 반려\n\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n",
]
VERDICT_WORDS = ["[통과", "비통과", "PASS/REJECT", "통과|반려", "미정", "통과", "**통과**", "통과.", "PASS", "반려",
                 "*반려*", "REJECT", "pass", "reject", "LGTM", "lgtm", "승인", "APPROVE", "approve", "_통과_", "`반려`"]
JSON_BODIES = ['{"version":3,"findings":[],"confirmations":[],"version":3}', "[]", '"x"', "{", "", "{} {}",
               '{"a":"\\ud800"}', '{"a":NaN,"b":-Infinity,"c":1e5,"d":12345678901234567890123}', "﻿{}"]
BAD_FENCES = ["```pm-review-v9\n{}\n```\n", "  ```pm-review-v1\n{}\n```\n", "````pm-review-v1\n{}\n````\n",
              "```pm-review-v1 extra\n{}\n```\n", "```pm-review-v1\n{}\n", "```pm-review-v1\n```nested\n```\n",
              "```pm-review-v1\r\n{}\r\n```\r\n", "x```pm-review-v1\n", "```pm-reviewer\n```\n",
              '```pm-review-v1\n{"version":3,\n"findings":[], "confirmations":[]}\n```\n']
# verify 행을 빈 양식 걸러내기 없이 바로 해석하는 입력(machine_verifiable 이 bool 이 아닌 셋).
VERIFY_ROW_INPUTS = [{**VERIFY_ROWS[0], "machine_verifiable": value} for value in ("true", None, 1)]
# 기대값 대조: 합성 기대값 36 × 출력 27.
EXPECTED_VALUES = ["3 passed", "0 passed", "(4 deselected)", "3건", "38경로를", "34b234d7", "test result: ok. 1 passed",
                   "v1.9.0", "138", "100755", "0 failed, 2 passed", "rc 0", "1 passed 0 failed", "x1 passed",
                   "a.3 passed", "-3 passed", "_3 passed", "3passed", "3 \tpassed", "٣ passed", "3 ٣", "3 é", "3é",
                   "3_x", "0", "00 건", "1 2 passed", "설명 안 된 차이 0", "차이 0건", "", "(0 deselected)",
                   "line 3 of 4", "3 Passed", "3 passed\n", "0x10 items", "1.5 passed"]
EXPECTED_OUTPUTS = ["3 passed", "0 passed", "10 passed", "13 passed", "00 passed",
                    "test result: ok. 15 passed; 0 failed", "x0 passed", "1 passed 0 failed", "(4 deselected)",
                    "(0 deselected)", "3건", "0건", "10건", "v1.9.0", "rc 0", "설명 안 된 차이 0", "설명 안 된 차이 10",
                    "차이 0건", "a\n3 passed\n", "", "100755 blob", "3 Passed", "007 passed", "1 2 passed", "٣ passed",
                    "3é", "0x10 items"]


def fixture_text(name):
    return (FIXTURES / name).read_text(encoding="utf-8")


def drop_prose(text):
    return "\n".join(line for line in text.splitlines() if not line.startswith("판정:")) + "\n"


def corrupt(text):
    return text.replace('{"version":2', '{"version":2,,', 1)


def drop_block(text):
    return text.partition("```" + rf.PM_REVIEW_BLOCK)[0]


def rewrite(text, replacements):
    out = []
    for line in text.splitlines():
        for prefix, replacement in replacements.items():
            if line.startswith(prefix):
                line = replacement
                break
        out.append(line)
    return "\n".join(out) + "\n"


def collapse_findings(text):
    """한 불릿에 finding 넷을 합친 글(test_pm_delegate.py T-0804)."""
    collapsed, merged = [], False
    for line in text.splitlines():
        if line.startswith("- F-00"):
            if merged:
                continue
            merged = True
            line = "- F-001 · F-002 · F-003 · F-004 (증거와 권고는 아래 블록)"
        collapsed.append(line)
    return "\n".join(collapsed) + "\n"


def verdict_texts():
    texts = [(fixture_text(path.name), "code-reviewer", 1) for path in sorted(FIXTURES.glob("internal_r*"))]
    for reply in REPLIES:
        texts.append((reply, "code-reviewer", 1))
        texts.append((reply + "\n" + fence(rf.PM_REVIEW_BLOCK, review([])), "code-reviewer", 2))
        texts.append((reply + "\n" + fence(rf.PM_REVIEW_BLOCK, review()), "code-reviewer", 2))
    # T-0804(test_pm_delegate.py) 의 라운드 파일 변형.
    pass_both = fixture_text("internal_round_t0813_pass_both_sources.md")
    reject_both = fixture_text("internal_round_t0783_reject_both_sources.md")
    for variant in (drop_prose(pass_both), corrupt(pass_both), drop_block(pass_both),
                    drop_block(drop_prose(reject_both)), corrupt(drop_prose(reject_both)),
                    rewrite(reject_both, {"판정:": "판정: 통과 · finding 0건(must-fix 0건)", "- F-001": "- 없음"}),
                    rewrite(pass_both, {"판정:": "판정: 반려 · finding 1건(must-fix 1건)", "- 없음": "- F-001 — 남은 미해소"}),
                    collapse_findings(fixture_text("internal_round_t0796_reject_four.md"))):
        texts.append((variant, "code-reviewer", 3))
    texts += [(text, "code-reviewer", 1) for text in ADDITIONAL_REVIEWER_TEXTS]
    texts += [(f"판정: {word}\n", "code-reviewer", 1) for word in VERDICT_WORDS]
    for confirmation in CONFIRMATIONS:
        texts.append(("판정: 반려\n\n## must-fix\n- a\n\n" + fence(rf.PM_REVIEW_BLOCK, review([], [confirmation])),
                      "code-reviewer", 4))
    for payload in [review(version=4), review(version=True), review(version=2.0), review(version="3"),
                    review(version=OMIT), review(extra=1), review(findings={}), review(confirmations="x"),
                    review(findings=[finding(severity=OMIT)], version=1),
                    review(findings=[finding(), finding(id="F-002", severity="should-fix")]),
                    review(findings=[], confirmations=[CONFIRMATIONS[0], CONFIRMATIONS[2]])]:
        texts.append(("판정: 통과\n\n## must-fix\n- 없음\n\n" + fence(rf.PM_REVIEW_BLOCK, payload), "code-reviewer", 5))
    return texts


def form_texts():
    texts = []
    head = "판정: 반려\n\n## must-fix\n- a\n\n"
    for item in FINDING_VARIANTS:
        texts.append((head + fence(rf.PM_REVIEW_BLOCK, review([item])), "code-reviewer", 3))
    for item in [finding(), LEGACY_V1, LEGACY_V2, finding(id="X-001")]:
        for version in (1, 2, 3):
            for role in ("code-reviewer", "additional-reviewer", "developer"):
                texts.append((head + fence(rf.PM_REVIEW_BLOCK, review([item], version=version)), role, 3))
    texts.append((fence(rf.PM_REVIEW_BLOCK, review()) + fence(rf.PM_REVIEW_BLOCK, review()), "code-reviewer", 6))
    texts.append((fence(rf.PM_REVIEW_VERIFY_BLOCK, {"version": 1, "verifications": VERIFY_ROWS}), "developer", 2))
    for payload in [{"version": 2, "verifications": []}, {"version": 1, "verifications": {}}, {"version": 1},
                    {"version": 1, "verifications": [], "x": 1}]:
        texts.append((fence(rf.PM_REVIEW_VERIFY_BLOCK, payload), "developer", 2))
    raw_verify = ('```pm-review-verify-v1\n{"version":1,"verifications":[{"id":"F-001","machine_verifiable": <true|false>,'
                  '"command":"\\"machine_verifiable\\":<true|false>","expected":"e","before":"b","reason":""}]}\n```\n')
    texts.append((raw_verify, "developer", 2))
    texts.append(('x "machine_verifiable": <true|false>\n' + raw_verify, "developer", 2))
    texts.append((rf.render_pm_review_verify_skeleton(
        [("F-001", None), ("X-002", {"command": "c", "expected": "e", "before": "b", "reason": ""})]), "developer", 2))
    for payload in [{"version": 1, "reviewer_ordinal": 1, "dispositions": DISPOSITIONS},
                    {"version": 1, "reviewer_role": "additional-reviewer", "reviewer_ordinal": 2,
                     "dispositions": DISPOSITIONS[:2]},
                    {"version": 1, "reviewer_role": "external-reviewer", "reviewer_ordinal": 2, "dispositions": []},
                    {"version": 1, "reviewer_role": None, "reviewer_ordinal": 2, "dispositions": []},
                    {"version": 1, "reviewer_role": ["code-reviewer"], "reviewer_ordinal": 2, "dispositions": []},
                    {"version": 1, "reviewer_ordinal": 1, "finding_zero": "accepted"},
                    {"version": 1, "reviewer_role": "code-reviewer", "reviewer_ordinal": 1, "finding_zero": "accepted",
                     "x": 1},
                    {"version": 2, "reviewer_ordinal": True, "dispositions": "x"}]:
        texts.append((fence(rf.PM_REVIEW_DISPOSITION_BLOCK, payload), "ticket", 0))
    for payload in [{"version": 1, "round": 2, "confirmations": MACHINE_CONFIRMATIONS},
                    {"version": 1, "round": "2", "confirmations": []}, {"version": 3, "round": 2},
                    {"version": 1, "round": 2, "confirmations": {}}]:
        texts.append((fence(rf.PM_REVIEW_CONFIRMATION_BLOCK, payload), "ticket", 0))
    return texts


def json_texts():
    texts = []
    for body in JSON_BODIES:
        for kind in (rf.PM_REVIEW_BLOCK, rf.PM_REVIEW_VERIFY_BLOCK):
            texts.append((fence(kind, body, raw=True), "code-reviewer", 7))
    texts += [(bad, "code-reviewer", 8) for bad in BAD_FENCES]
    return texts


def marker_texts():
    """역할마다 엔진이 발행하는 거부 표시 줄(줄 만들기는 4단계, 판독은 이 티켓)."""
    texts = []
    for role in sorted(rf.REVIEW_ROLES) + ["developer", "architect", "researcher"]:
        texts.append((f"머리\n{review_contract.pm_review_refused_line(role)}\n꼬리\n", role, 1))
    texts.append(("<!-- pm-review-refused -->\n<!-- pm-review-refused role= -->\n", "code-reviewer", 1))
    return texts


def synthetic_rows():
    """(묶음, 입력 목록, 기록) — 묶음 순서는 json·form·marker·verdict·verify_row·expected_match."""
    out = []
    for group, texts in (("json", json_texts()), ("form", form_texts()), ("marker", marker_texts()),
                         ("verdict", verdict_texts())):
        for text, role, ordinal in texts:
            out.append((group, [text, role, ordinal], text_record(text, role, ordinal, group)))
    for row in VERIFY_ROW_INPUTS:
        row_text = dumps(row)
        out.append(("verify_row", [row_text], verify_row_record(row_text)))
    for expected in EXPECTED_VALUES:
        for output in EXPECTED_OUTPUTS:
            out.append(("expected_match", [expected, output], expected_match_record(expected, output)))
    return out


def real_rows(tickets):
    """tickets 아래 `.md` 전부. 라운드 파일은 이름에서 역할·순번을, 티켓 파일은 `ticket`·0, 이름 위반은 `?`·0."""
    out = []
    for path in sorted(tickets.rglob("*.md"), key=lambda p: p.relative_to(tickets).as_posix()):
        relative = path.relative_to(tickets).as_posix()
        text = path.read_bytes().decode("utf-8")
        if relative.startswith("rounds/"):
            parsed = round_rules.parse_round_filename(path.name)
            role, ordinal = (parsed[1], parsed[0]) if parsed else ("?", 0)
        else:
            role, ordinal = "ticket", 0
        out.append(("real", [relative, text, role, ordinal], text_record(text, role, ordinal, "real")))
    return out


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [rf._pm_review_parse_finding, rf._pm_review_parse_confirmation, rf._pm_review_parse_disposition,
           rf._pm_review_parse_verify_row, rf._pm_review_verify_row_is_unfilled,
           rf._pm_review_parse_machine_confirmation_row, rf._pm_review_assert_any_channel_id,
           rf._pm_review_assert_verify_command_shape, rf._pm_review_command_forbidden_token, rf.expected_match,
           rf.PMReviewError.__init__, rv._internal_none_item_pattern, rv._internal_canonical_verdict_forms,
           rv.InternalReplyDiagnostic.message.fget, rv._extract_internal_must_fix_items, rv._internal_reply_diagnostic,
           rv._internal_reply_assessment, rv._internal_reply_outcome, rv._internal_block_assessment,
           rv._internal_round_verdict, rv.verdict_kind, rv.verdict_words]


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
        path = Path(frame.f_code.co_filename).resolve()
        if path in files:
            if event == "line":
                seen.add((path, frame.f_lineno))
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
        source = path.read_text(encoding="utf-8").splitlines()
        lines = sorted(line for line in code_lines(func.__code__) if (path, line) not in seen
                       and source[line - 1].strip() and not source[line - 1].strip().startswith(('"""', "#")))
        missed[f"{path.stem}.{func.__qualname__}"] = lines
    return result, missed


def write_rows(rows, out, keep_surrogates):
    """`keep_surrogates` 가 거짓이면 Python 기록에 짝 없는 대리 코드가 든 행(Rust 는 손상, 다른 동작 1)을 자료에서
    뺀다(합성 자료). 참이면 그 행도 적어 대조 장치가 다른 기록으로 세게 한다(실제 홈)."""
    lines = []
    skipped = 0
    for group, args, record in rows:
        try:
            record_bytes = dumps(record).encode("utf-8")
        except UnicodeEncodeError:
            if keep_surrogates:
                record_bytes = dumps(record).encode("utf-8", "surrogatepass")
            else:
                skipped += 1
                continue
        lines.append(f"{group}\t{dumps(args).encode('utf-8').hex()}\t{record_bytes.hex()}")
    out.write_text("".join(line + "\n" for line in lines), encoding="utf-8", newline="\n")
    return len(lines), skipped


def main():
    if arguments.tickets is not None:
        count, skipped = write_rows(real_rows(arguments.tickets), arguments.out, keep_surrogates=True)
        print("cases", count, "skipped", skipped)
        return
    rows, missed = traced(synthetic_rows)
    count, skipped = write_rows(rows, arguments.out, keep_surrogates=False)
    groups = {}
    for group, _, _ in rows:
        groups[group] = groups.get(group, 0) + 1
    print("cases", count, "skipped", skipped, "groups", groups)
    for name, lines in missed.items():
        if lines:
            print(f"  지나지 않은 줄 {name}: {lines}")
    print("지나지 않은 줄 합계", sum(len(lines) for lines in missed.values()))


main()
