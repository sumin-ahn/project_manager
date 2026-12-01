"""T-0684 — versioned reviewer finding/disposition과 accepted-only 수락한 지적."""
from __future__ import annotations

from pm_engine.infra import pm_paths

from pm_engine.domain import review_contract




import importlib.util
import json
import contextlib
from pathlib import Path

import pytest
from pm_engine.domain import delegate_errors, review_form, review_state, round_rules
from pm_engine.infra import round_store
from pm_engine.app import round_form


REPO = Path(__file__).resolve().parents[1]
PM_DELEGATE = REPO / ".project_manager" / "tools" / "pm_delegate.py"


def _load_pd():
    spec = importlib.util.spec_from_file_location("pm_delegate_review_accepted", PM_DELEGATE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# 리뷰 블록 버전은 엔진 상수에서 읽는다 — 승격이 있으면 픽스처가 자동으로 따라간다.
BLOCK_VERSION = review_form.PM_REVIEW_VERSION
LEGACY_BLOCK_VERSION = review_form.PM_REVIEW_LEGACY_VERSION
DISPOSITION_VERSION = review_form.PM_REVIEW_DISPOSITION_VERSION


@pytest.fixture(scope="module")
def pd():
    return _load_pd()


class _Ticket:
    """명세(PM 판정 블록의 자리) + 라운드 목록 — 판정 입력 한 쌍을 조립한다.

    라운드 순번은 **조립 순서**로 1..N 이 붙는다([[ADR-0090]] 티켓 전역 순번). `+` 는 옛
    단일 파일 픽스처의 표기를 그대로 유지하려고 남긴 것이고, 두 입력(명세/라운드)은 섞이지
    않는다 — 문자열을 더하면 명세에, `_Ticket` 을 더하면 각 입력에 붙는다.
    """

    def __init__(self, spec: str = "", round_texts: tuple[str, ...] = ()):
        self.spec = spec
        self.round_texts = tuple(round_texts)

    def __add__(self, other):
        if isinstance(other, _Ticket):
            return _Ticket(
                self.spec + other.spec, self.round_texts + other.round_texts,
            )
        return _Ticket(self.spec + other, self.round_texts)

    def __radd__(self, other):
        return _Ticket(other + self.spec, self.round_texts)

    def replace(self, old: str, new: str, count: int = -1) -> "_Ticket":
        return _Ticket(
            self.spec.replace(old, new, count),
            tuple(text.replace(old, new, count) for text in self.round_texts),
        )

    def rounds(self, pd):
        return [
            _round(pd, ordinal, text)
            for ordinal, text in enumerate(self.round_texts, 1)
        ]


def _round(pd, ordinal: int, text: str, role: str = "code-reviewer", *, pending: bool = False):
    return round_rules.Round(
        ordinal=ordinal, role=role,
        path=Path(round_rules.round_filename(ordinal, role)),
        text=text, pending=pending,
    )


def _accepted(pd, ticket: _Ticket):
    return review_state.parse_pm_review_accepted(ticket.spec, ticket.rounds(pd))


def _review_section(payload: dict, *, pass_zero: bool = False) -> _Ticket:
    verdict = (
        "판정: 통과\n\n## must-fix\n- 없음\n"
        if pass_zero else "판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n"
    )
    return _Ticket(round_texts=(
        "## 리뷰 (code-reviewer · 2026-08-14)\n\n"
        f"{verdict}\n```pm-review-v1\n"
        + json.dumps(payload, ensure_ascii=False, indent=2)
        + "\n```\n",
    ))


def _disposition(ordinal: int, rows: list[dict] | None = None, *, zero=False) -> _Ticket:
    value = (
        {"version": DISPOSITION_VERSION, "reviewer_ordinal": ordinal,
         "finding_zero": "accepted"}
        if zero else
        {"version": DISPOSITION_VERSION, "reviewer_ordinal": ordinal,
         "dispositions": rows or []}
    )
    return _Ticket("\n```pm-review-disposition-v1\n" + json.dumps(
        value, ensure_ascii=False, indent=2,
    ) + "\n```\n")


def _finding(
    classification: str, *, finding_id="F-001", design_change=False,
    severity="must-fix",
) -> dict:
    return {
        "id": finding_id,
        "class": classification,
        "severity": severity,
        "authority": "[[ADR-0001]] §경계",
        "evidence": f"{finding_id} probe rc=1",
        "recommendation": f"{finding_id}만 수정",
        "fix_contract": {
            "location": "src/example.py:1", "failure": "probe rc=1",
            "design": f"{finding_id} 결함만 수정", "test": f"{finding_id} 회귀",
            "command": "python3 --version", "expected": "Python",
        },
        "design_change": design_change,
    }


def _decision(decision: str, *, finding_id="F-001", prerequisite="") -> dict:
    return {
        "id": finding_id,
        "decision": decision,
        "reason": f"PM {decision} 근거",
        "scope": f"{finding_id} 허용 범위" if decision == "accepted" else "",
        "prerequisite": prerequisite or (
            "[[ADR-0001]] 선행 개정" if decision == "decision-required" else ""
        ),
    }


@pytest.mark.parametrize("classification", sorted((
    "implementation-defect", "spec-violation", "design-proposal",
)))
@pytest.mark.parametrize("decision", sorted((
    "accepted", "rejected", "decision-required",
)))
def test_classification_disposition_table_3x3(pd, classification, decision):
    design = classification == "design-proposal"
    ticket = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding(classification, design_change=design)],
        "confirmations": [],
    }) + _disposition(1, [_decision(
        decision,
        prerequisite="[[ADR-0001]] 선행 개정" if design and decision == "accepted" else "",
    )])

    if decision == "decision-required":
        with pytest.raises(review_form.PMReviewError, match="선행 권위 결정") as caught:
            _accepted(pd, ticket)
        assert caught.value.code == "decision-required"
        return
    review_accepted = _accepted(pd, ticket)
    rendered = review_contract.render_pm_review_accepted("T-0684", review_accepted)
    if decision == "accepted":
        assert "F-001" in rendered and classification in rendered
        assert "PM accepted 근거" in rendered and "허용 범위" in rendered
    else:
        assert rendered == ""


@pytest.mark.parametrize(
    "mutator,pattern",
    [
        (lambda value: value["findings"][0].pop("authority"), "missing"),
        (lambda value: value["findings"][0].pop("fix_contract"), "fix_contract"),
        (lambda value: value["findings"].append(dict(value["findings"][0])), "finding ID 중복"),
        (lambda value: value.update(extra=True), "extra"),
        (lambda value: value["findings"][0].update(**{"class": "style"}), "class 미지원"),
        (lambda value: value.update(version=True), "version은 정수 1"),
    ],
)
def test_strict_review_schema_rejects_missing_duplicate_extra_and_unknown(pd, mutator, pattern):
    value = {
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }
    mutator(value)
    ticket = _review_section(value) + _disposition(1, [_decision("accepted")])
    with pytest.raises(review_form.PMReviewError, match=pattern) as caught:
        _accepted(pd, ticket)
    assert caught.value.code == "malformed"


@pytest.mark.parametrize("field", (
    "location", "failure", "design", "test", "command", "expected",
))
def test_v3_fix_contract_rejects_placeholder_in_every_string_field(pd, field):
    finding = _finding("implementation-defect")
    finding["fix_contract"][field] = "prefix <placeholder>"
    ticket = _review_section({
        "version": BLOCK_VERSION,
        "findings": [finding],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])

    with pytest.raises(review_form.PMReviewError, match="placeholder") as caught:
        _accepted(pd, ticket)
    assert caught.value.code == "malformed"


def test_declared_contract_placeholder_words_are_all_parser_inputs(pd):
    """prompt가 렌더할 공개 금지어 집합과 parser의 실제 거부 집합은 하나다."""
    for word in review_form.PM_REVIEW_CONTRACT_PLACEHOLDER_WORDS:
        assert review_form._CONTRACT_PLACEHOLDER_RE.search(word)


# 계약 값의 연결 대상은 **첫 공백 구분 토큰** 하나다 — 산문 전역을 훑던 옛 규칙은 "옛 경로
# 대신 새 경로" 같은 서술의 옛 경로까지 diff 연결 대상으로 삼아, 이번 라운드가 손대지 않을
# 파일을 돌려받기가 요구하게 했다. 두 기준(architect target · reviewer fix test)이 같은 파서다.

def _target(value: str, *, required: bool = False):
    return review_contract._contract_target(value, "reviewer 추가 회귀 F-001.test", required=required)


def test_contract_target_binds_only_the_first_token(pd):
    """첫 토큰만 연결한다 — 뒤따르는 산문의 경로는 대상이 아니다(조사·구두점은 계속 벗긴다)."""
    in_tree = review_contract.ContractTarget
    assert _target(
        "tests/test_pm_review_accepted.py에 첫 토큰 회귀를 추가한다. "
        "tests/test_round_budget.py 는 이번 라운드가 손대지 않는다.",
    ) == in_tree("tests/test_pm_review_accepted.py", True)
    assert _target(
        "tests/test_a.py와 tests/test_b.py과 tests/test_c.py, tests/test_d.py.",
    ) == in_tree("tests/test_a.py", True)
    assert _target("tests/test_a.py::test_case 로 좁힌 대상") == in_tree("tests/test_a.py", True)

    # 첫 토큰이 경로가 아니면 연결 0 — 붙일 시험이 없는 지적을 허용하는 리뷰 기준은 None(location 검사),
    # 대상이 계약인 설계 기준은 거부다.
    prose_first = "회귀는 tests/test_a.py 에 추가한다"
    assert _target(prose_first) is None
    with pytest.raises(delegate_errors.DelegateError, match="첫 토큰이 경로가 아닙니다"):
        _target(prose_first, required=True)


# 계약 대상 판정 표 — 경로는 구분자(`/` 또는 `\`)가 든 토큰이고 형식 제한(`tests/`·`.py`)은 없다.
@pytest.mark.parametrize("value,path,in_tree", (
    ("tests/test_x.py", "tests/test_x.py", True),
    ("tests/test_x.py::test_a 케이스", "tests/test_x.py", True),
    ("tests/test_x.py에 추가", "tests/test_x.py", True),
    ("src/a.c", "src/a.c", True),
    ("scripts/hil.sh 장비 시험", "scripts/hil.sh", True),
    ("manager/ui/src/__tests__/App.test.tsx", "manager/ui/src/__tests__/App.test.tsx", True),
    ("./Makefile", "Makefile", True),
    ("tests/../test_escape.py에 회귀를 추가한다", "test_escape.py", True),
    ("/opt/hil/run.sh", "/opt/hil/run.sh", False),
    ("C:\\hil\\run.ps1", "C:\\hil\\run.ps1", False),
    ("../hil/run.sh", "../hil/run.sh", False),
))
def test_contract_target_table(pd, value, path, in_tree):
    expected = review_contract.ContractTarget(path, in_tree)
    assert _target(value) == expected
    assert _target(value, required=True) == expected


@pytest.mark.parametrize("value", (
    "추가 회귀", "Makefile", "tests/test_joined.py임의문자를 허용하지 않는다",
))
def test_contract_target_without_a_separator_is_not_a_path(pd, value):
    """구분자 없는 첫 토큰(최상위 파일도 `./이름` 이 아니면)과 경로 글자 밖이 섞인 토큰은 경로가 아니다."""
    assert _target(value) is None
    with pytest.raises(delegate_errors.DelegateError, match="첫 토큰이 경로가 아닙니다"):
        _target(value, required=True)


@pytest.mark.parametrize("value,kind,target", (
    ("existing: tests/test_a.py 기존 1건", "existing", ("tests/test_a.py", True)),
    ("existing: /opt/hil/run.sh 장비", "existing", ("/opt/hil/run.sh", False)),
    ("src/a.c 경계 회귀", "changed", ("src/a.c", True)),
    ("추가 회귀 1건", "location", None),
))
def test_contract_test_requirement_kinds(pd, value, kind, target):
    found_kind, found_target = review_contract._contract_test_requirement(
        value, "reviewer F-001.test", required=False,
    )
    assert found_kind == kind
    assert found_target == (None if target is None else review_contract.ContractTarget(*target))


def test_architect_target_uses_the_same_first_token_rule(pd):
    """architect `target` 기준도 같은 파서다 — 기준마다 다른 연결 규칙을 두지 않는다."""
    multi = (
        "tests/test_pm_review_accepted.py::test_first (cwd=work/slot_1) · "
        "tests/test_round_budget.py 는 대상이 아니다"
    )
    assert review_contract._contract_target(
        multi, "architect 필수 테스트 AT-001.target", required=True,
    ) == _target(multi) == review_contract.ContractTarget("tests/test_pm_review_accepted.py", True)

    def contract(target: str) -> str:
        payload = json.dumps({
            "version": review_form.ARCHITECT_TEST_VERSION,
            "tests": [{
                "id": "AT-001", "target": target,
                "command": "python3 -m pytest tests/test_pm_review_accepted.py -q",
                "expected": "1 passed", "negative": "첫 토큰 연결이 풀리면 실패",
            }],
        }, ensure_ascii=False)
        return f"```{review_form.ARCHITECT_TEST_BLOCK}\n{payload}\n```\n"

    assert review_contract.parse_architect_tests(contract(multi))[0].target == multi
    # 설계 계약은 경로 모양이면 형식 제한 없이 받고, 경로가 아니면 거부한다.
    for target in ("src/a.c", "scripts/hil.sh", "./Makefile", "/opt/hil/run.sh"):
        assert review_contract.parse_architect_tests(contract(target))[0].target == target
    with pytest.raises(delegate_errors.DelegateError, match="첫 토큰이 경로가 아닙니다"):
        review_contract.parse_architect_tests(contract("회귀는 tests/test_a.py 에 추가한다"))


def test_t1086_architect_contract_accepts_existing_targets(pd):
    """설계 계약 대상도 리뷰 계약과 같은 `existing: <경로>` 표기를 받고, 잘못 쓴 표기는 거부한다."""
    def contract(target: str) -> str:
        payload = json.dumps({
            "version": review_form.ARCHITECT_TEST_VERSION,
            "tests": [{
                "id": "AT-001", "target": target,
                "command": "python3 -m pytest tests/test_a.py -q",
                "expected": "1 passed", "negative": "고치지 않는 기존 시험이 실패하면 거부",
            }],
        }, ensure_ascii=False)
        return f"```{review_form.ARCHITECT_TEST_BLOCK}\n{payload}\n```\n"

    existing = "existing: tests/test_a.py"
    assert review_contract.parse_architect_tests(contract(existing))[0].target == existing
    for target in ("existing:", "existing:tests/test_a.py", "existing: 산문"):
        with pytest.raises(delegate_errors.DelegateError):
            review_contract.parse_architect_tests(contract(target))


def test_contract_value_hints_state_the_first_token_rule(pd):
    """두 값 힌트(architect `target` · reviewer `fix_contract.test`)가 첫 토큰 연결 규칙을 적는다.

    고지가 없으면 산문으로 시작한 값이 리뷰 기준에서 조용히 location 검사로 가, 그 finding 의 시험
    파일 연결이 사라진다. 고지와 판정은 한 규칙이라 같은 케이스에서 함께 본다.
    """
    rule = "첫 공백 구분 토큰 하나만 결속한다(여러 파일은 계약 행을 여러 개 쓴다)"
    architect = review_form.render_architect_test_skeleton()
    reviewer = review_form.render_pm_review_block_skeleton("code-reviewer")
    assert rule in architect, architect
    assert rule in reviewer, reviewer
    # 리뷰 빈 양식 규칙 주석은 경로 표기 규칙을 적고 `tests/파일.py` 제한을 말하지 않는다.
    assert "구분자 / 가 든 경로, 최상위 파일은 ./이름" in review_form.PM_REVIEW_FIX_TEST_RULE
    assert "tests/파일.py" not in review_form.PM_REVIEW_FIX_TEST_RULE

    # 자리표시자 괄호 형태는 유지된다 — 미편집 리뷰 빈 양식은 계속 placeholder 로 거부된다.
    seeded = (
        json.loads(architect.splitlines()[1])["tests"][0]["target"],
        json.loads(reviewer.splitlines()[1])["findings"][0]["fix_contract"]["test"],
    )
    for value in seeded:
        assert value.startswith("<") and value.endswith(">")
        assert review_form._CONTRACT_PLACEHOLDER_RE.search(value)

    # 고지한 그대로의 파서 거동 — 첫 토큰만 연결하고, 산문으로 시작하면 연결 0 이다.
    assert _target(
        "tests/test_pm_review_accepted.py::test_case 는 연결하고 "
        "뒤따르는 tests/test_round_budget.py 는 대상이 아니다",
    ) == review_contract.ContractTarget("tests/test_pm_review_accepted.py", True)
    assert _target("기존 tests/test_a.py 에 케이스 추가") is None


@pytest.fixture
def fix_collect(tmp_path, monkeypatch):
    """fix 돌려받기 판정(`_developer_round_collect_problem`)을 저장소 IO 만 격리해 부른다."""
    from types import SimpleNamespace
    from pm_engine.app import delegate_collect, review_evidence
    from pm_engine.infra import delegate_copy_git, review_command, ticket_store

    tree = tmp_path / "code"
    tree.mkdir()
    spec_path = tmp_path / "spec.md"
    spec_path.write_text("synthetic spec\n", encoding="utf-8")
    state = SimpleNamespace(changed={"src/impl.c"}, calls=[])
    monkeypatch.setattr(ticket_store, "find_ticket_exact", lambda *a: ("claimed", spec_path))
    monkeypatch.setattr(round_form, "load_rounds", lambda *a, **kw: ())
    monkeypatch.setattr(pm_paths, "_repo_root_for_cwd", lambda *a: tree)
    monkeypatch.setattr(review_evidence, "architect_tests_from_rounds", lambda *a, **kw: ())
    monkeypatch.setattr(delegate_collect, "_fix_round", lambda *a: True)
    monkeypatch.setattr(delegate_copy_git, "_developer_round_changed_paths", lambda *a, **kw: state.changed)
    monkeypatch.setattr(round_form, "_dev_round_form_verify_rows", lambda *a: ())
    monkeypatch.setattr(
        review_command, "_run_required_test",
        lambda command, expected, *, cwd: state.calls.append(command),
    )

    def check(test: str) -> str | None:
        contract = {
            "location": "src/impl.c:1", "failure": "경계 오류", "design": "경계 수정",
            "test": test, "command": "make hil-check", "expected": "ok",
        }
        finding = SimpleNamespace(id="F-001", fix_contract=contract)
        accepted = SimpleNamespace(accepted=[(finding, SimpleNamespace(scope="F-001 범위"))])
        monkeypatch.setattr(review_state, "parse_pm_review_accepted", lambda *a: accepted)
        return delegate_collect._developer_round_collect_problem(
            "## 산출\n", "reserved", ticket="T-1073", ordinal=4, home=pm_paths.home_at(tmp_path),
            cwd=tree, regression_command=None,
        )

    state.check = check
    return state


def test_fix_collect_requires_the_change_of_an_in_tree_target(fix_collect):
    """트리 안 대상(형식 제한 없음)은 이번 fix diff 에 바뀌어야 한다."""
    problem = fix_collect.check("scripts/hil.sh 장비 회귀 추가")
    assert problem is not None and "대상이 이 fix diff에 추가·수정되지 않았습니다: scripts/hil.sh" in problem
    assert fix_collect.calls == []
    fix_collect.changed.add("scripts/hil.sh")
    assert fix_collect.check("scripts/hil.sh 장비 회귀 추가") is None
    assert fix_collect.calls == ["make hil-check"]


def test_fix_collect_requires_the_change_of_an_absolute_path_inside_the_tree(fix_collect, tmp_path):
    """돌려받기 트리 안 파일의 절대 경로는 트리 안 상대 경로로 보고 바뀜 검사를 받는다."""
    absolute = (tmp_path / "code" / "scripts" / "hil.sh").resolve()
    problem = fix_collect.check(f"{absolute.as_posix()} 장비 회귀 추가")
    assert problem is not None and "추가·수정되지 않았습니다: scripts/hil.sh" in problem
    assert fix_collect.calls == []
    fix_collect.changed.add("scripts/hil.sh")
    assert fix_collect.check(f"{absolute.as_posix()} 장비 회귀 추가") is None
    assert fix_collect.calls == ["make hil-check"]


@pytest.mark.parametrize("test", ("/opt/hil/run.sh 장비 회귀", "existing: /opt/hil/run.sh 장비 회귀"))
def test_fix_collect_skips_change_and_existence_checks_outside_the_tree(fix_collect, test):
    """절대 경로 대상은 바뀜·실재 검사 없이 command 결과만 본다."""
    assert fix_collect.check(test) is None
    assert fix_collect.calls == ["make hil-check"]


def _duplicate_member_tickets() -> list[pytest.param]:
    review = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    })
    disposition = _disposition(1, [_decision("accepted")])
    confirmation = _review_section({
        "version": BLOCK_VERSION,
        "findings": [],
        "confirmations": [{"id": "F-001", "status": "resolved", "evidence": "probe rc=0"}],
    })
    return [
        pytest.param(
            review.replace(
                f'  "version": {BLOCK_VERSION},',
                f'  "version": 0,\n  "version": {BLOCK_VERSION},', 1,
            ) + disposition,
            id="top-level",
        ),
        pytest.param(
            review.replace(
                '      "class": "implementation-defect",',
                '      "class": "unsupported",\n      "class": "implementation-defect",',
                1,
            ) + disposition,
            id="finding",
        ),
        pytest.param(
            review + disposition + confirmation.replace(
                '      "status": "resolved",',
                '      "status": "unsupported",\n      "status": "resolved",',
                1,
            ),
            id="confirmation",
        ),
        pytest.param(
            review + disposition.replace(
                '  "reviewer_ordinal": 1,',
                '  "reviewer_ordinal": 99,\n  "reviewer_ordinal": 1,',
                1,
            ),
            id="disposition",
        ),
    ]


@pytest.mark.parametrize(
    "mutator,pattern",
    [
        (lambda value: value["findings"][0].pop("severity"), "missing=\\['severity'\\]"),
        (lambda value: value["findings"][0].update(severity="blocker"),
         "severity 미지원"),
        (lambda value: value["findings"][0].update(severity=""),
         "severity는 비어 있지 않은 문자열"),
    ],
    ids=("absent", "unsupported-value", "empty"),
)
def test_severity_is_required_with_a_closed_value_set(pd, mutator, pattern):
    """심각도는 블록의 단일 진실이라 부재·허용 밖 값·빈 값을 모두 malformed 로 닫는다."""
    value = {
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }
    mutator(value)
    ticket = _review_section(value) + _disposition(1, [_decision("accepted")])
    with pytest.raises(review_form.PMReviewError, match=pattern) as caught:
        _accepted(pd, ticket)
    assert caught.value.code == "malformed"


def _without_severity(finding: dict) -> dict:
    return {key: value for key, value in finding.items() if key != "severity"}


def _legacy_finding(finding: dict, *, keep_severity: bool) -> dict:
    """v1 행은 v3의 fix_contract를 알지 못한다."""
    omitted = {"fix_contract"} if keep_severity else {"fix_contract", "severity"}
    return {key: value for key, value in finding.items() if key not in omitted}


def test_severity_boundary_is_the_block_generation_not_the_ticket_state(pd):
    """severity 요구의 경계는 **블록 payload 버전**이다 — 티켓 상태·ordinal 이 아니다.

    이미 확정된 v1 블록(진행 중 티켓의 옛 라운드)은 부재를 그대로 읽어 '미기재'로 표기하고,
    현행 버전 블록은 부재를 거부한다. 두 버전이 한 티켓에 섞여 있어도 각자 규칙을 받는다.
    """
    legacy = _review_section({
        "version": LEGACY_BLOCK_VERSION,
        "findings": [_legacy_finding(
            _finding("implementation-defect", finding_id="F-001"), keep_severity=False,
        )],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted", finding_id="F-001")])
    review_accepted = _accepted(pd, legacy)
    rendered = review_contract.render_pm_review_accepted("T-0696", review_accepted)
    assert f"- 심각도: {review_form.PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL}" in rendered

    current_without_severity = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_without_severity(
            _finding("implementation-defect", finding_id="F-002")
        )],
        "confirmations": [],
    })
    with pytest.raises(review_form.PMReviewError, match="missing=\\['severity'\\]") as caught:
        _accepted(pd, current_without_severity)
    assert caught.value.code == "malformed"


def test_legacy_block_may_also_include_severity_from_the_transition_window(pd):
    """전환기 v1 산출이 severity 를 실었어도 읽는다(두 key 집합 중 하나와 정확 일치)."""
    ticket = _review_section({
        "version": LEGACY_BLOCK_VERSION,
        "findings": [_legacy_finding(
            _finding("implementation-defect", severity="should-fix"), keep_severity=True,
        )],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])
    review_accepted = _accepted(pd, ticket)
    assert "- 심각도: should-fix" in review_contract.render_pm_review_accepted("T-0696", review_accepted)


def test_accepted_render_exposes_severity_and_channel(pd):
    """dev 는 산문을 다시 읽지 않고 수락한 지적 렌더에서 우선순위와 채널을 안다."""
    ticket = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect", severity="should-fix")],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])
    rendered = review_contract.render_pm_review_accepted("T-0696", _accepted(pd, ticket))
    assert "- 심각도: should-fix" in rendered
    assert f"- 채널: {review_form.INTERNAL_REVIEW_ROLE}" in rendered


@pytest.mark.parametrize("ticket", _duplicate_member_tickets())
def test_json_duplicate_member_is_malformed_at_every_schema_depth(pd, ticket):
    with pytest.raises(review_form.PMReviewError, match="duplicate JSON member") as caught:
        _accepted(pd, ticket)
    assert caught.value.code == "malformed"


def test_pending_and_decision_required_block_all_accepted_findings(pd):
    findings = [
        _finding("implementation-defect", finding_id="F-001"),
        _finding("spec-violation", finding_id="F-002"),
    ]
    pending = _review_section(
        {"version": BLOCK_VERSION, "findings": findings, "confirmations": []}
    )
    pending += _disposition(1, [_decision("accepted", finding_id="F-001")])
    with pytest.raises(review_form.PMReviewError) as caught:
        _accepted(pd, pending)
    assert caught.value.code == "pending"

    required = _review_section(
        {"version": BLOCK_VERSION, "findings": findings, "confirmations": []}
    )
    required += _disposition(1, [
        _decision("accepted", finding_id="F-001"),
        _decision("decision-required", finding_id="F-002"),
    ])
    with pytest.raises(review_form.PMReviewError) as caught:
        _accepted(pd, required)
    assert caught.value.code == "decision-required"


def test_duplicate_blocks_extra_disposition_and_finding_zero_mixture_fail_closed(pd):
    review = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    })
    duplicate_review = _Ticket(round_texts=(
        review.round_texts[0]
        + "```pm-review-v1\n{\"version\":1,\"findings\":[],\"confirmations\":[]}\n```\n",
    ))
    with pytest.raises(review_form.PMReviewError, match="review block 중복"):
        _accepted(pd, duplicate_review + _disposition(1, [_decision("accepted")]))

    with pytest.raises(review_form.PMReviewError, match="disposition block 중복"):
        _accepted(pd, review + _disposition(1, [_decision("accepted")])
            + _disposition(1, [_decision("accepted")])
        )
    with pytest.raises(review_form.PMReviewError, match="extra disposition ID"):
        _accepted(pd, review + _disposition(1, [
            _decision("accepted"), _decision("accepted", finding_id="F-999"),
        ]))
    with pytest.raises(review_form.PMReviewError, match="finding_zero disposition 불일치"):
        _accepted(pd, review + _disposition(1, zero=True))


def test_accepted_only_filter_and_confirmation_state_transitions(pd):
    first = _review_section({
        "version": BLOCK_VERSION,
        "findings": [
            _finding("implementation-defect", finding_id="F-001"),
            _finding("implementation-defect", finding_id="F-002"),
        ],
        "confirmations": [],
    })
    disposition = _disposition(1, [
        _decision("accepted", finding_id="F-001"),
        _decision("rejected", finding_id="F-002"),
    ])
    one_unresolved = _review_section({
        "version": BLOCK_VERSION,
        "findings": [],
        "confirmations": [{"id": "F-001", "status": "unresolved", "evidence": "probe rc=1"}],
    })
    review_accepted = _accepted(pd, first + disposition + one_unresolved)
    rendered = review_contract.render_pm_review_accepted("T-0684", review_accepted)
    assert "F-001" in rendered
    assert "F-002" not in rendered and "PM rejected" not in rendered

    two_unresolved = _review_section({
        "version": BLOCK_VERSION,
        "findings": [],
        "confirmations": [{"id": "F-001", "status": "regressed", "evidence": "probe rc=2"}],
    })
    with pytest.raises(review_form.PMReviewError) as caught:
        _accepted(pd, first + disposition + one_unresolved + two_unresolved)
    assert caught.value.code == "repeated-unresolved"

    resolved = _review_section({
        "version": BLOCK_VERSION,
        "findings": [],
        "confirmations": [{"id": "F-001", "status": "resolved", "evidence": "probe rc=0"}],
    })
    review_accepted = _accepted(pd, first + disposition + one_unresolved + resolved)
    assert review_contract.render_pm_review_accepted("T-0684", review_accepted) == ""

    rejected_confirmation = _review_section({
        "version": BLOCK_VERSION,
        "findings": [],
        "confirmations": [{"id": "F-002", "status": "resolved", "evidence": "재등장"}],
    })
    with pytest.raises(review_form.PMReviewError, match="rejected finding ID"):
        _accepted(pd, first + disposition + rejected_confirmation)


def test_indented_or_overlong_review_fence_cannot_hide_a_duplicate(pd):
    ticket = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])
    hidden = "\n  ```pm-review-v1\n{}\n```\n"
    with pytest.raises(review_form.PMReviewError, match="손상된 review fence"):
        _accepted(pd, ticket + hidden)
    hidden = "\n````pm-review-v1\n{}\n````\n"
    with pytest.raises(review_form.PMReviewError, match="손상된 review fence"):
        _accepted(pd, ticket + hidden)


def test_finding_zero_requires_cross_checked_pass_and_compact_pm_acceptance(pd):
    zero = _review_section(
        {"version": BLOCK_VERSION, "findings": [], "confirmations": []}, pass_zero=True,
    )
    with pytest.raises(review_form.PMReviewError) as caught:
        _accepted(pd, zero)
    assert caught.value.code == "pending"
    review_accepted = _accepted(pd, zero + _disposition(1, zero=True))
    assert review_accepted.finding_zero is True
    assert review_contract.render_pm_review_accepted("T-0684", review_accepted) == ""


def test_a_list_form_judgment_on_a_finding_zero_round_points_to_the_finding_zero_form(pd):
    """지적 0건 리뷰 라운드에 목록 꼴 판정 블록(`dispositions: []`)이 있으면 판정 범위는 그 라운드를 미판정으로 보고,
    빈 양식은 "이미 finding-zero 판정됨" 대신 그 블록을 finding_zero 꼴로 바꾸라고 알린다.

    전에는 미판정 거부가 가리킨 빈 양식 명령이 "이미 finding-zero 판정됨" 으로 막고 같은 명령을 다시 가리켜, 묶음
    수정 준비(`review accepted --cluster`·`ticket prepare --cluster --role developer`)를 엔진 안내로는 풀 수 없었다."""
    zero = _review_section(
        {"version": BLOCK_VERSION, "findings": [], "confirmations": []}, pass_zero=True,
    )
    listed = zero + _disposition(1, [])
    with pytest.raises(review_form.PMReviewError) as caught:
        _accepted(pd, listed)
    assert caught.value.code == "pending"
    with pytest.raises(review_form.PMReviewError) as caught:
        review_contract.render_pm_review_disposition_template(listed.spec, listed.rounds(pd))
    assert caught.value.code == "malformed"
    assert "목록 꼴" in str(caught.value) and "finding_zero" in str(caught.value)
    accepted = zero + _disposition(1, zero=True)
    with pytest.raises(review_form.PMReviewError, match="이미 finding-zero 판정됨"):
        review_contract.render_pm_review_disposition_template(accepted.spec, accepted.rounds(pd))


def test_design_acceptance_without_authority_reference_is_decision_required(pd):
    ticket = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("design-proposal", design_change=True)],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted", prerequisite="plain prose")])
    with pytest.raises(review_form.PMReviewError) as caught:
        _accepted(pd, ticket)
    assert caught.value.code == "decision-required"


def _materialize(pd, ticket: _Ticket, tickets_dir: Path, ticket_id: str) -> Path:
    """명세 파일 하나 + `rounds/<id>/NN-<role>.md` 로 라운드를 실제로 깐다."""
    spec_path = tickets_dir / "claimed" / f"{ticket_id}-review.md"
    spec_path.parent.mkdir(parents=True, exist_ok=True)
    spec_path.write_text(ticket.spec, encoding="utf-8", newline="")
    rounds_dir = round_store.rounds_dir_for_ticket(ticket_id, tickets_dir)
    if rounds_dir.exists():
        for stale in rounds_dir.iterdir():
            stale.unlink()
    rounds_dir.mkdir(parents=True, exist_ok=True)
    for ordinal, text in enumerate(ticket.round_texts, 1):
        (rounds_dir / round_rules.round_filename(ordinal, "code-reviewer")).write_text(
            text, encoding="utf-8", newline="",
        )
    return spec_path


def test_review_accepted_cli_dispatch_renders_success_and_prescribes_pending(
        pd, monkeypatch, tmp_path, capsys):
    tickets_dir = tmp_path / ".project_manager" / "wiki" / "tickets"
    accepted = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])
    ticket_path = _materialize(pd, accepted, tickets_dir, "T-0684")

    class FakeBoard:
        @staticmethod
        @contextlib.contextmanager
        def board_lock():
            yield

    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    assert pd.main(["review", "accepted", "--ticket", "T-0684"]) == 0
    output = capsys.readouterr().out
    assert "F-001" in output and "허용 수정 범위" in output

    pending = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    })
    _materialize(pd, pending, tickets_dir, "T-0684")
    assert pd.main(["review", "accepted", "--ticket", "T-0684"]) == 1
    error = capsys.readouterr().err
    assert "[pending]" in error and "전수 disposition" in error


def test_machine_confirmation_merges_into_the_same_confirmation_history(pd):
    """T-0786 — PM 기계 확인은 reviewer 확인과 같은 확인 이력에 합류한다(불변식 6).

    dev verify 빈 양식(`pm-review-verify-v1`)과 PM 기계 확인(`pm-review-confirmation-v1`)은
    이 파일이 다루는 `parse_pm_review_accepted` 의 병합 기준에 새로 얹힌 입력이다 — 별도
    reviewer 재투입 없이 accepted 가 비는지가 이 병합의 전부다.
    """
    review = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])
    dev_round = _round(pd, 2, (
        "## 구현 보충 (developer · 2026-08-21)\n\n## 변경 파일\n- x\n\n"
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + json.dumps({
            "version": review_form.PM_REVIEW_VERIFY_VERSION,
            "verifications": [{
                "id": "F-001", "machine_verifiable": True, "command": "echo hi",
                "expected": "hi", "before": "bye", "reason": "",
            }],
        })
        + "\n```\n"
    ), role="developer")
    confirmation = _Ticket(f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n" + json.dumps({
        "version": review_form.PM_REVIEW_MACHINE_CONFIRMATION_VERSION, "round": 2,
        "confirmations": [{
            "id": "F-001", "status": "resolved", "command": "echo hi", "observed": "hi",
        }],
    }) + "\n```\n")

    rounds = review.rounds(pd) + [dev_round]
    review_accepted = review_state.parse_pm_review_accepted((review + confirmation).spec, rounds)
    assert review_accepted.accepted == ()


def test_review_accepted_cli_blocks_on_round_gap(pd, monkeypatch, tmp_path, capsys):
    """순번 빈틈(삭제 의심)은 판정 전에 막는다 — [[ADR-0090]] 3.8 의 유일한 red 사유."""
    tickets_dir = tmp_path / ".project_manager" / "wiki" / "tickets"
    ticket = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }) + _disposition(1, [_decision("accepted")])
    ticket_path = _materialize(pd, ticket, tickets_dir, "T-0685")
    rounds_dir = round_store.rounds_dir_for_ticket("T-0685", tickets_dir)
    (rounds_dir / "01-code-reviewer.md").rename(rounds_dir / "02-code-reviewer.md")

    class FakeBoard:
        @staticmethod
        @contextlib.contextmanager
        def board_lock():
            yield

    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    assert pd.main(["review", "accepted", "--ticket", "T-0685"]) == 1
    error = capsys.readouterr().err
    assert "round-gap" in error and "빠진 순번" in error


# ── 빈 양식 그대로인(pending) 리뷰 라운드는 판정 범위 밖 ────────────────────

def _pending_form_text(pd, role: str, spec_text: str, previous_round: tuple[int, str]) -> str:
    """엔진이 렌더한 빈 양식 본문 그대로 — 헤더는 직전 라운드 첫 줄을 재사용해 손으로 다시 짓지 않는다."""
    previous_header = previous_round[1].splitlines()[0]
    body = round_form.render_ticket_growth_section_form(role, spec_text, previous_round=previous_round)
    return f"{previous_header}\n\n{body}"


def test_pending_seed_review_round_is_excluded_from_the_judgment_surface(pd):
    """kill·돌려받지 않음으로 빈 양식 그대로 남은 다음 라운드는 판정 범위에 오르지 않는다.

    빈 양식의 자리표시 finding(`class` 값이 `<...>` 그대로)이 실 선언으로 읽히면
    `parse_pm_review_accepted` 가 malformed 로 막힌다 — 판정 범위 함수뿐 아니라, 그 함수를 거치지
    않고 라운드를 직접 순회해 reviewer block 을 모으는 내부 구간도 같은 배제가 있어야
    막히지 않는다.
    """
    round1 = _round(pd, 1, _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }).round_texts[0])
    spec = _disposition(1, [_decision("accepted")]).spec
    round2 = _round(
        pd, 2, _pending_form_text(pd, "code-reviewer", spec, (1, round1.text)), pending=True,
    )

    assert review_state._pm_review_surface_rounds([round1, round2]) == [round1]
    review_accepted = review_state.parse_pm_review_accepted(spec, [round1, round2])
    assert [finding.id for finding, _disposition in review_accepted.accepted] == ["F-001"]


def test_pending_seed_round_does_not_shadow_a_legitimate_trailing_round(pd):
    """정당한 산출이 있는 뒤 라운드는 그 뒤에 낀 빈 양식 라운드가 있어도 그대로 판정된다.

    round2 가 F-001 을 실제로 해소 확인하는 라운드다. round3(빈 양식 그대로)을 더 붙여도
    round2 의 산출은 과잉 배제 없이 그대로 반영되어야 한다."""
    first = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    })
    disposition = _disposition(1, [_decision("accepted")])
    resolved = _review_section({
        "version": BLOCK_VERSION,
        "findings": [],
        "confirmations": [{"id": "F-001", "status": "resolved", "evidence": "probe rc=0"}],
    })
    ticket = first + disposition + resolved
    rounds = ticket.rounds(pd)
    round3 = _round(
        pd, 3,
        _pending_form_text(pd, "code-reviewer", ticket.spec, (2, rounds[1].text)),
        pending=True,
    )

    assert review_state._pm_review_surface_rounds(rounds + [round3]) == rounds
    review_accepted = review_state.parse_pm_review_accepted(ticket.spec, rounds + [round3])
    # 값 핀은 3필드 전부다 — `confirmation_cursor` 는 [[T-0805]] 가 뒤에 실은 필드이고, 여기서
    # F-001 이 2 인 것은 라운드 2 의 reviewer 확인이 그 ID 의 인과 floor 이기 때문이다(빈 양식
    # 라운드와 무관). 기본값에 기대 두 필드만 적으면 필드가 늘어난 순간 핀이 조용히 헐거워진다.
    assert review_accepted == review_state.parse_pm_review_accepted(ticket.spec, rounds) == review_form.PMReviewAccepted(
        (), False, (("F-001", 2),),
    )


def test_pending_seed_round_leaves_accepted_output_bytes_unchanged(pd):
    """pending 라운드가 없는 구성과 비교해 수락한 지적 산출이 bytes 로 같다.

    빈 양식 라운드를 뒤에 덧붙여도 이미 accepted 판정된 F-001 의 수락한 지적 렌더는 한 글자도
    안 바뀐다."""
    round1 = _round(pd, 1, _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }).round_texts[0])
    spec = _disposition(1, [_decision("accepted")]).spec
    round2 = _round(
        pd, 2, _pending_form_text(pd, "code-reviewer", spec, (1, round1.text)), pending=True,
    )
    baseline = [round1]
    with_pending = [round1, round2]

    baseline_accepted = review_state.parse_pm_review_accepted(spec, baseline)
    with_pending_accepted = review_state.parse_pm_review_accepted(spec, with_pending)
    assert baseline_accepted == with_pending_accepted
    assert (
        review_contract.render_pm_review_accepted("T-TEST", baseline_accepted)
        == review_contract.render_pm_review_accepted("T-TEST", with_pending_accepted)
    )


def test_pending_seed_round_leaves_prep_surface_output_bytes_unchanged(pd):
    """pending 라운드가 없는 구성과 비교해 disposition-template·confirmable 산출이 bytes 로
    같다 — 아직 PM 미판정인 F-001 의 준비 빈 양식·확인 대상 ID 는 빈 양식 라운드를 덧붙여도
    그대로다."""
    round1 = _round(pd, 1, _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }).round_texts[0])
    spec = ""
    round2 = _round(
        pd, 2, _pending_form_text(pd, "code-reviewer", spec, (1, round1.text)), pending=True,
    )
    baseline = [round1]
    with_pending = [round1, round2]

    assert (
        review_contract.render_pm_review_disposition_template(spec, baseline)
        == review_contract.render_pm_review_disposition_template(spec, with_pending)
    )
    assert (
        review_contract.collect_confirmable_finding_ids(spec, "code-reviewer", baseline)
        == review_contract.collect_confirmable_finding_ids(spec, "code-reviewer", with_pending)
    )


# ── 세 CLI 명령(review accepted·review verify-template·rounds resolve --pm-verified) ──

def _materialize_rounds(pd, spec_text: str, rounds, tickets_dir: Path, ticket_id: str) -> Path:
    """명세 파일 + (역할이 섞일 수 있는) 라운드 목록을 실 파일로 깐다."""
    spec_path = tickets_dir / "claimed" / f"{ticket_id}-review.md"
    spec_path.parent.mkdir(parents=True, exist_ok=True)
    spec_path.write_text(spec_text, encoding="utf-8", newline="")
    rounds_dir = round_store.rounds_dir_for_ticket(ticket_id, tickets_dir)
    rounds_dir.mkdir(parents=True, exist_ok=True)
    for item in rounds:
        (rounds_dir / round_rules.round_filename(item.ordinal, item.role)).write_text(
            item.text, encoding="utf-8", newline="",
        )
    return spec_path


def test_review_accepted_cli_ignores_a_pending_seed_round(pd, monkeypatch, tmp_path, capsys):
    """실 라운드 파일로 깐 티켓에서 빈 양식 라운드가 섞여도 `review accepted` CLI 는 rc=0."""
    tickets_dir = tmp_path / ".project_manager" / "wiki" / "tickets"
    round1_text = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }).round_texts[0]
    spec = _disposition(1, [_decision("accepted")]).spec
    round2_text = _pending_form_text(pd, "code-reviewer", spec, (1, round1_text))
    ticket_path = _materialize(pd, _Ticket(spec, (round1_text, round2_text)), tickets_dir, "T-0684")

    loaded = round_form.load_rounds(tickets_dir, "T-0684", ticket_text=spec)
    assert [item.pending for item in loaded] == [False, True]

    class FakeBoard:
        @staticmethod
        @contextlib.contextmanager
        def board_lock():
            yield

    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    assert pd.main(["review", "accepted", "--ticket", "T-0684"]) == 0
    assert "F-001" in capsys.readouterr().out


def test_review_verify_template_cli_ignores_a_pending_seed_round(pd, monkeypatch, tmp_path, capsys):
    """developer 라운드 뒤에 빈 양식 그대로인 리뷰 라운드가 이어져도 `verify-template` CLI 는 rc=0."""
    tickets_dir = tmp_path / ".project_manager" / "wiki" / "tickets"
    round1_text = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }).round_texts[0]
    spec = _disposition(1, [_decision("accepted")]).spec
    round1 = _round(pd, 1, round1_text)
    dev_round = _round(pd, 2, (
        "## 구현 보충 (developer · 2026-08-14)\n\n## 변경 파일\n- x\n\n"
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + json.dumps({
            "version": review_form.PM_REVIEW_VERIFY_VERSION,
            "verifications": [{
                "id": "F-001", "machine_verifiable": True, "command": "echo hi",
                "expected": "hi", "before": "bye", "reason": "",
            }],
        })
        + "\n```\n"
    ), role="developer")
    round3_text = _pending_form_text(pd, "code-reviewer", spec, (1, round1_text))
    round3 = _round(pd, 3, round3_text, pending=True)
    ticket_path = _materialize_rounds(
        pd, spec, [round1, dev_round, round3], tickets_dir, "T-0786",
    )

    loaded = round_form.load_rounds(tickets_dir, "T-0786", ticket_text=spec)
    assert [item.pending for item in loaded] == [False, False, True]

    class FakeBoard:
        @staticmethod
        @contextlib.contextmanager
        def board_lock():
            yield

    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    assert pd.main(["review", "verify-template", "--ticket", "T-0786"]) == 0
    assert review_form.PM_REVIEW_CONFIRMATION_BLOCK in capsys.readouterr().out


def test_pm_verified_evidence_problem_ignores_a_pending_seed_round(pd, tmp_path):
    """`rounds resolve --pm-verified` 가 소비하는 증거 판정도 빈 양식 라운드에 막히지 않는다.

    선언 CLI 와 같은 형태로(내부 채널 스코프 · 판정 범위 하한 = 기록의 남은 건수 1) 호출한다 — T-0791 에서
    무스코프 전역 분기를 삭제했다."""
    tickets_dir = tmp_path / "tickets"
    round1_text = _review_section({
        "version": BLOCK_VERSION,
        "findings": [_finding("implementation-defect")],
        "confirmations": [],
    }).round_texts[0]
    round1 = _round(pd, 1, round1_text)
    dev_round = _round(pd, 2, (
        "## 구현 보충 (developer · 2026-08-14)\n\n## 변경 파일\n- x\n\n"
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + json.dumps({
            "version": review_form.PM_REVIEW_VERIFY_VERSION,
            "verifications": [{
                "id": "F-001", "machine_verifiable": True, "command": "echo hi",
                "expected": "hi", "before": "bye", "reason": "",
            }],
        })
        + "\n```\n"
    ), role="developer")
    round3_text = _pending_form_text(pd, "code-reviewer", "", (1, round1_text))
    round3 = _round(pd, 3, round3_text, pending=True)

    confirmation = _Ticket(f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n" + json.dumps({
        "version": review_form.PM_REVIEW_MACHINE_CONFIRMATION_VERSION, "round": 2,
        "confirmations": [{
            "id": "F-001", "status": "resolved", "command": "echo hi", "observed": "hi",
        }],
    }) + "\n```\n")
    spec = (_disposition(1, [_decision("accepted")]) + confirmation).spec
    _materialize_rounds(pd, spec, [round1, dev_round, round3], tickets_dir, "T-0786")

    loaded = round_form.load_rounds(tickets_dir, "T-0786", ticket_text=spec)
    assert [item.pending for item in loaded] == [False, False, True]
    assert review_state.pm_verified_evidence_problem(
        spec, loaded, reviewer_role=review_form.INTERNAL_REVIEW_ROLE, surface_floor=1,
    ) is None
