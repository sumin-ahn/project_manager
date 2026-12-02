"""T-0786 — dev 재현 커맨드(verify) + PM 기계 확인(confirmation) 기계화.

리뷰 확인 라운드의 reviewer 재투입을 기계 판정으로 대체하는 수단 — 신규 블록 2종
(`pm-review-verify-v1`·`pm-review-confirmation-v1`) + `review verify-template` CLI +
(D1) `pm-verified` 완료 처분의 파서·병합·CLI 계약을 지킨다.
"""
from __future__ import annotations

from pm_engine.infra import pm_paths

from pm_engine.domain import review_contract

from pm_engine.domain import delegate_prompt_rules




import contextlib
import importlib.util
import json
import re
import subprocess
import sys
from pathlib import Path

import pytest

from _test_exec import python_shell_command
from pm_engine.infra import review_rounds
from pm_engine.domain import review_form, review_state, round_rules
from pm_engine.infra import round_store
from pm_engine.app import round_form

REPO = Path(__file__).resolve().parents[1]
PM_DELEGATE = REPO / ".project_manager" / "tools" / "pm_delegate.py"
BOARD = REPO / ".project_manager" / "tools" / "board.py"


def _load(path: Path, name: str):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def pd():
    return _load(PM_DELEGATE, "pm_delegate_verify")


@pytest.fixture(scope="module")
def board(pd):
    return _load(BOARD, "board_verify")


# ── 픽스처 빌더 ──────────────────────────────────────────────────────────

# T-0815 설계 근거 통과 조건(developer 빈 양식 렌더 함수) 관심사 밖 — 이 파일의 대상은 verify/confirmation
# 기계화지 설계 근거가 아니다. `render_round_form`/`render_ticket_growth_section_form` 를
# role="developer" 로 직접 부르는 자리에만 앞에 붙여 그 통과 조건을 `done` + 설계 절로 미리
# 해소한다(다른 호출부의 ticket_text/spec bytes 는 건드리지 않는다 — 그쪽은 프론트매터를 보지
# 않는다).
_DESIGN_DONE_FRONTMATTER = (
    "---\nid: T-XXXX\ndesign: done\n---\n"
    "## 설계\n"
    "- **경계 실측**: 기계 테스트 픽스처\n"
    "- **불변식**: 이 파일의 기준 밖\n"
    "- **표면 상한**: 픽스처 1건\n"
    "- **테스트 전략**: 정상·실패 경로\n\n"
)


def _with_design_waiver(ticket_text: str) -> str:
    return _DESIGN_DONE_FRONTMATTER + ticket_text


def _round(pd, ordinal: int, role: str, text: str):
    return round_rules.Round(
        ordinal=ordinal, role=role,
        path=Path(round_rules.round_filename(ordinal, role)),
        text=text, pending=False,
    )


def _finding(
    fid: str = "F-001", *, classification: str = "implementation-defect",
    design_change: bool = False,
) -> dict:
    return {
        "id": fid, "class": classification, "severity": "must-fix",
        "authority": "[[T-0786]] §완료 조건", "evidence": f"{fid} probe",
        "recommendation": f"{fid} fix",
        "fix_contract": {
            "location": "src/example.py:1", "failure": f"{fid} probe",
            "design": f"{fid} fix", "test": f"{fid} regression",
            "command": "python3 --version", "expected": "Python",
        },
        "design_change": design_change,
    }


def _reviewer_round_text(pd, findings: list, confirmations: list | None = None) -> str:
    payload = {
        "version": review_form.PM_REVIEW_VERSION, "findings": findings,
        "confirmations": confirmations or [],
    }
    mustfix = "\n".join(f"- {item['id']}" for item in findings) or "- 없음"
    verdict = "반려" if findings else "통과"
    return (
        "## 리뷰 (code-reviewer · 2026-08-21)\n\n"
        f"## must-fix\n{mustfix}\n\n"
        f"## 판정\n판정: {verdict}\n\n"
        f"```{review_form.PM_REVIEW_BLOCK}\n"
        + json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        + "\n```\n"
    )


def _decision(fid: str, decision: str, *, prerequisite: str = "") -> dict:
    return {
        "id": fid, "decision": decision, "reason": f"PM {decision} 근거",
        "scope": f"{fid} 허용 범위" if decision == "accepted" else "",
        "prerequisite": prerequisite or (
            "[[ADR-0001]] 선행 개정" if decision == "decision-required" else ""
        ),
    }


def _disposition_block(pd, ordinal: int, rows: list) -> str:
    payload = {
        "version": review_form.PM_REVIEW_DISPOSITION_VERSION, "reviewer_ordinal": ordinal,
        "dispositions": rows,
    }
    return (
        f"```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n"
        + json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        + "\n```\n"
    )


def _verify_row(
    fid: str = "F-001", *, machine_verifiable: bool = True,
    command: str = "echo hi", expected: str = "hi", before: str = "bye",
    reason: str = "",
) -> dict:
    return {
        "id": fid, "machine_verifiable": machine_verifiable, "command": command,
        "expected": expected, "before": before, "reason": reason,
    }


def _verify_block(pd, rows: list) -> str:
    """행 dict 들을 verify fence 로 직렬화한다.

    미충전 자리표시자 행(`_skeleton_row`)은 엔진 빈 양식과 **같은 bytes** 여야 한다 — 빈 양식의
    `machine_verifiable` 자리는 따옴표 없는 raw placeholder 이므로 json.dumps 가 씌운 따옴표를
    그 자리에 한해 다시 벗긴다. 실제 boolean 값(`true`/`false`)은 이 치환 대상이 아니다.
    """
    payload = {"version": review_form.PM_REVIEW_VERIFY_VERSION, "verifications": rows}
    text = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
    quoted_placeholder = (
        f'"{review_form._PM_REVIEW_MACHINE_VERIFIABLE_KEY}":'
        + json.dumps(review_form._PM_REVIEW_MACHINE_VERIFIABLE_PLACEHOLDER, ensure_ascii=False)
    )
    raw_placeholder = (
        f'"{review_form._PM_REVIEW_MACHINE_VERIFIABLE_KEY}":'
        + review_form._PM_REVIEW_MACHINE_VERIFIABLE_PLACEHOLDER
    )
    return (
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + text.replace(quoted_placeholder, raw_placeholder)
        + "\n```\n"
    )


def _skeleton_row(pd, fid: str = "F-001") -> dict:
    """빈 양식의 verify 행 1개(자리표시자 값 포함) — 문안의 단일 진실은 렌더다.

    빈 양식의 `machine_verifiable` 자리는 따옴표 없는 raw placeholder 라 그대로는 유효 JSON 이
    아니다(그게 빈 양식의 계약이다). 여기서는 값을 읽기 위해 엔진의 구조-스캔 전처리와 같은
    재-인용을 거친 뒤 파싱한다 — 자리표시자 문안 자체는 여전히 렌더가 소유한다.
    """
    block = review_form._pm_review_requote_verify_placeholder(
        review_form.render_pm_review_verify_skeleton([(fid, None)]))
    payload = json.loads(
        block.split(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n", 1)[1].split("\n```", 1)[0]
    )
    return payload["verifications"][0]


def _gap_row(pd, fid: str = "F-001", summary: str = "수정 방법이 정하지 않은 지점") -> dict:
    """빈틈 보고 선언 행 — 구현하지 않았음을 기계로 선언한다(태만과 구별되는 유일한 신호)."""
    return _verify_row(
        fid, machine_verifiable=False, command="", before="", expected=summary,
        reason=review_form.PM_REVIEW_VERIFY_GAP_REASON,
    )
def _fill_verify_field(text: str, key: str, raw_json: str, *, count: int = 1) -> str:
    """verify 행 `key` 필드의 렌더된 값(따옴표 문자열이든 T-0808 raw placeholder 든)을
    `raw_json`(JSON 리터럴 텍스트)으로 치환한다. 자리표시자 정확한 문구를 몰라도 key 뒤 값을
    구조로 찾아 규칙대로 갈아 끼우는 dev 편집을 흉내낸다(엔진이 실제로 낸 빈 양식에 태우는
    왕복 단언 · T-0808). `count=0` 이면 행 전부(무제한)를 갈아 끼운다."""
    pattern = re.compile(rf'"{key}":(?:"(?:[^"\\]|\\.)*"|[^,}}]+)')
    new_text, replaced = pattern.subn(
        lambda _match: f'"{key}":{raw_json}', text, count=count,
    )
    assert replaced > 0, f"{key!r} 자리를 찾을 수 없습니다: {text!r}"
    return new_text


def test_fill_verify_field_preserves_windows_command_json_backslashes(pd):
    """JSON 텍스트 삽입이 Windows command의 escape를 한 겹 벗기지 않는다."""
    command = r'C:\Users\qa user\Python\python.exe -m pytest "tests\test verify.py" -q'
    raw_json = json.dumps(command)
    before = json.loads(raw_json)

    filled = _naive_placeholder_edit(_verify_fence_text(pd), "<true|false>", "true")
    filled = _fill_verify_field(filled, "command", raw_json)
    filled = _fill_verify_field(filled, "expected", json.dumps("passed"))
    filled = _fill_verify_field(filled, "before", json.dumps("failed"))
    filled = _fill_verify_field(filled, "reason", json.dumps(""))
    after = json.loads(filled)["verifications"][0]["command"]

    assert before == after == command
    assert before.count("\\") == after.count("\\") == command.count("\\")


def _developer_round_text(pd, verify_rows: list | None = None) -> str:
    body = (
        "## 구현 보충 (developer · 2026-08-21)\n\n"
        "## 변경 파일\n- `x.py`: fix\n\n## 신규 테스트\n- 1개\n\n"
        "## 회귀\n- 커맨드: `pytest`\n- 결과: 1 passed\n\n"
        "## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n"
    )
    if verify_rows:
        body += "\n" + _verify_block(pd, verify_rows)
    return body


def _confirmation_row(
    fid: str = "F-001", status: str = "resolved", *,
    command: str = "echo hi", observed: str = "hi",
) -> dict:
    return {"id": fid, "status": status, "command": command, "observed": observed}


def _confirmation_block(pd, round_ordinal: int, rows: list) -> str:
    payload = {
        "version": review_form.PM_REVIEW_MACHINE_CONFIRMATION_VERSION,
        "round": round_ordinal, "confirmations": rows,
    }
    return (
        f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n"
        + json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        + "\n```\n"
    )


def _basic_ticket(pd, **verify_kwargs):
    """reviewer round 1(F-001 accepted) + developer round 2(verify F-001) 한 쌍."""
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(
        pd, 2, "developer",
        _developer_round_text(pd, [_verify_row("F-001", **verify_kwargs)]),
    )
    return spec, [r1, dev2]


# ── 빈 양식 ─────────────────────────────────────────────────────────────────

def test_seed_prefills_a_verify_row_per_accepted_finding(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(
        pd, [_finding("F-001"), _finding("F-002")],
    ))
    spec = _disposition_block(pd, 1, [
        _decision("F-001", "accepted"), _decision("F-002", "accepted"),
    ])
    body = round_form.render_ticket_growth_section_form(
        "developer", _with_design_waiver(spec), rounds=[r1],
    )
    assert review_form.PM_REVIEW_VERIFY_BLOCK in body
    fence = body.split(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n", 1)[1].split("\n```", 1)[0]
    # 빈 양식의 `machine_verifiable` 자리는 T-0808 이후 따옴표 없는 raw placeholder라 손대지
    # 않은 빈 양식 그대로는 유효 JSON이 아니다(자리표시자를 실값으로 갈아 끼운 뒤에만 파싱된다 —
    # 왕복 계약은 별도 테스트가 단언한다). 여기서는 id 목록/key 집합만 보면 되므로 그 한
    # 자리만 규칙대로(`<true|false>` → `true`) 채워 파싱한다.
    fence = _fill_verify_field(fence, "machine_verifiable", "true", count=0)
    payload = json.loads(fence)
    assert [row["id"] for row in payload["verifications"]] == ["F-001", "F-002"]
    assert set(payload["verifications"][0]) == set(review_form.PM_REVIEW_VERIFY_ROW_KEYS)


def test_seed_has_no_fence_when_accepted_is_empty(pd):
    """accepted 0 건이면 fence 자체가 없다 — 최초 구현 라운드 빈 양식은 bytes 그대로다."""
    body_no_rounds = round_form.render_ticket_growth_section_form(
        "developer", _with_design_waiver(""),
    )
    body_with_empty_rounds = round_form.render_ticket_growth_section_form(
        "developer", _with_design_waiver(""), rounds=(),
    )
    assert body_no_rounds == body_with_empty_rounds
    assert review_form.PM_REVIEW_VERIFY_BLOCK not in body_no_rounds
    # 검증 명령을 넘기지 않으면 `## 회귀` 절도 없다.
    assert body_no_rounds == (
        "## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n"
        "## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n"
        "## DoD evidence\n- <완료 조건>: <충족 근거>\n\n"
        "## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n"
    )


def test_seed_degrades_without_fence_when_review_output_is_malformed(pd, capsys):
    """리뷰 산출이 깨진 구성(`malformed`)은 낮춤 유지 — fence 없이 빈 양식으로 채우고 경고를 낸다.

    거부 범위를 전 코드로 넓히면 리뷰 산출 결함이 빈 양식까지 잠근다(T-0805 실측: 기존 테스트
    6건 red). 거부는 판정 미기입 두 코드에 한정하고 나머지는 종전대로 낮춘다.
    """
    r1 = _round(
        pd, 1, "code-reviewer",
        f"## 리뷰 (code-reviewer · 2026-08-22)\n\n```{review_form.PM_REVIEW_BLOCK}\nnot json\n```\n",
    )
    body = round_form.render_ticket_growth_section_form(
        "developer", _with_design_waiver(""), rounds=[r1],
    )
    assert review_form.PM_REVIEW_VERIFY_BLOCK not in body
    assert "수락한 리뷰 지적을 해소할 수 없어" in capsys.readouterr().err


# ── pending 판정(시점 독립) ──────────────────────────────────────────────

def test_pending_judgment_reads_only_the_round_body(pd):
    spec, rounds = _basic_ticket(pd)
    seed = round_form.render_round_form(
        "developer", _with_design_waiver(spec), today="2026-08-21", rounds=[rounds[0]],
    )
    body = seed.partition("\n\n")[2]
    assert round_form.ticket_round_body_is_pending("developer", body) is True

    filled = body
    for key, raw_json in (
        ("machine_verifiable", "true"),
        ("command", json.dumps("echo hi")),
        ("expected", json.dumps("hi")),
        ("before", json.dumps("bye")),
        ("reason", json.dumps("")),
    ):
        filled = _fill_verify_field(filled, key, raw_json)
    assert filled != body
    assert "<" not in filled.partition(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}")[2]
    assert round_form.ticket_round_body_is_pending("developer", filled) is False

    # 같은 빈 양식을 다른 명세로 다시 지어도(다른 accepted 계산 입력) 판정은 그 본문 하나로 같다.
    assert round_form.ticket_round_body_is_pending(
        "developer", round_form._render_developer_round_form_body([("F-001", None)], None),
    ) is True


def test_pending_placeholder_verify_block_is_not_a_valid_edit(pd):
    """verify fence 가 있는데 파싱 불가(자리표시자 그대로 편집 중)면 pending 이 아니다(None 규칙)."""
    broken = (
        "## 변경 파일\n- `x`: y\n\n## 신규 테스트\n- 1\n\n## 회귀\n- 커맨드: `x`\n- 결과: ok\n\n"
        "## DoD evidence\n- x\n\n## 민감도\n- x\n\n"
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\nnot json\n```\n"
    )
    assert round_form.ticket_round_body_is_pending("developer", broken) is False


# ── 파서 실패 클래스 (전수) ──────────────────────────────────────────────

def _verify_accepted(pd, spec, rounds):
    return review_state.parse_pm_review_accepted(spec, rounds)


@pytest.mark.parametrize(
    "mutate,pattern",
    [
        (lambda row: row.pop("reason"), "missing"),
        (lambda row: row.update(extra="x"), "extra"),
        (lambda row: row.update(command=""), "command/expected/before"),
        (lambda row: row.update(before=row["expected"]), "before는 expected와 달라야"),
        (lambda row: row.update(command="echo hi; rm -rf /"), "금지 토큰"),
        (lambda row: row.update(command="echo hi\nrm -rf /"), "금지 토큰"),
        # F-003(R4 리뷰 fix) — strip 이 검사보다 먼저면 선두/후미 개행이 검사를 피해간다.
        (lambda row: row.update(command=row["command"] + "\n"), "금지 토큰"),
        (lambda row: row.update(command="\n" + row["command"]), "금지 토큰"),
        (lambda row: row.update(command=row["command"] + "\r"), "금지 토큰"),
        (lambda row: row.update(machine_verifiable=False, command="", before="",
                                 reason="not-a-real-reason"), "reason 미지원"),
    ],
    ids=(
        "missing-key", "extra-key", "empty-command", "before-equals-expected",
        "metachar-semicolon", "metachar-newline",
        "metachar-trailing-newline", "metachar-leading-newline", "metachar-trailing-cr",
        "reason-not-in-enum",
    ),
)
def test_verify_row_schema_failures(pd, mutate, pattern):
    """verify 행 내용 파싱은 지연 파싱이다 — 기계 확인이 그 라운드를 참조해야 촉발된다."""
    row = _verify_row("F-001")
    mutate(row)
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [row]))
    spec_confirmed = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001")])
    with pytest.raises(review_form.PMReviewError, match=pattern) as caught:
        _verify_accepted(pd, spec_confirmed, [r1, dev2])
    assert caught.value.code == "malformed"


def test_unreferenced_malformed_verify_row_does_not_block_review_accepted(pd):
    """아직 아무 기계 확인도 참조하지 않은 라운드의 깨진 verify 행은 수락한 지적을 막지 않는다.

    조회 쪽(돌려받기·review accepted·verify-template)이 판정 쪽 엄격 규칙에 전염되지 않는다는
    지연 파싱 설계의 핵심 단언이다."""
    broken_row = _verify_row("F-001")
    broken_row.pop("reason")
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [broken_row]))
    review_accepted = _verify_accepted(pd, spec, [r1, dev2])
    assert [finding.id for finding, _disposition in review_accepted.accepted] == ["F-001"]


def test_verify_payload_duplicate_member_at_top_level(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    block = _verify_block(pd, [_verify_row("F-001")]).replace(
        '"version":1,', '"version":0,"version":1,', 1,
    )
    dev2 = _round(pd, 2, "developer", "## 구현 보충 (developer · 2026-08-21)\n\n" + block)
    with pytest.raises(review_form.PMReviewError, match="duplicate JSON member") as caught:
        _verify_accepted(pd, spec, [r1, dev2])
    assert caught.value.code == "malformed"


def test_verify_row_duplicate_member_at_row_level(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    block = _verify_block(pd, [_verify_row("F-001")]).replace(
        '"id":"F-001",', '"id":"F-000","id":"F-001",', 1,
    )
    dev2 = _round(pd, 2, "developer", "## 구현 보충 (developer · 2026-08-21)\n\n" + block)
    with pytest.raises(review_form.PMReviewError, match="duplicate JSON member") as caught:
        _verify_accepted(pd, spec, [r1, dev2])
    assert caught.value.code == "malformed"


def test_unregistered_fence_name_is_malformed(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", (
        "## 구현 보충 (developer · 2026-08-21)\n\n```pm-review-verify-v2\n{}\n```\n"
    ))
    with pytest.raises(review_form.PMReviewError, match="지원하지 않거나 손상된") as caught:
        _verify_accepted(pd, spec, [r1, dev2])
    assert caught.value.code == "malformed"


def test_placement_violation_verify_in_spec(pd):
    spec, rounds = _basic_ticket(pd)
    spec_bad = spec + _verify_block(pd, [_verify_row("F-001")])
    with pytest.raises(review_form.PMReviewError, match="developer 라운드 파일 안에만") as caught:
        _verify_accepted(pd, spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_placement_violation_confirmation_in_round_file(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(
        pd, 2, "developer",
        _developer_round_text(pd, [_verify_row("F-001")])
        + _confirmation_block(pd, 2, [_confirmation_row("F-001")]),
    )
    with pytest.raises(review_form.PMReviewError, match="명세의 PM 영역에 있어야") as caught:
        _verify_accepted(pd, spec, [r1, dev2])
    assert caught.value.code == "malformed"


def test_placement_violation_verify_in_non_developer_round(pd):
    r1 = _round(pd, 1, "code-reviewer", (
        _reviewer_round_text(pd, [_finding("F-001")])
        + _verify_block(pd, [_verify_row("F-001")])
    ))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    with pytest.raises(review_form.PMReviewError, match="developer 라운드 파일 안에만") as caught:
        _verify_accepted(pd, spec, [r1])
    assert caught.value.code == "malformed"


# ── 판정 연결 ────────────────────────────────────────────────────────────

def test_confirmation_round_must_reference_a_developer_round(pd):
    spec, rounds = _basic_ticket(pd)
    spec_bad = spec + _confirmation_block(pd, 99, [_confirmation_row("F-001")])
    with pytest.raises(review_form.PMReviewError, match="developer 라운드가 아닙니다") as caught:
        _verify_accepted(pd, spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_confirmation_command_must_match_the_verify_row(pd):
    spec, rounds = _basic_ticket(pd)
    spec_bad = spec + _confirmation_block(
        pd, 2, [_confirmation_row("F-001", command="echo different")],
    )
    with pytest.raises(review_form.PMReviewError, match="verify 행과 연결되지 않습니다") as caught:
        _verify_accepted(pd, spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_machine_confirmation_rejected_for_non_machine_verifiable_finding(pd):
    spec, rounds = _basic_ticket(
        pd, machine_verifiable=False, command="", before="",
        reason="not-reproducible",
    )
    spec_bad = spec + _confirmation_block(pd, 2, [
        _confirmation_row("F-001", command="echo hi", observed="hi"),
    ])
    with pytest.raises(review_form.PMReviewError, match="reviewer 확인 전용") as caught:
        _verify_accepted(pd, spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_resolved_confirmation_requires_expected_substring_in_observed(pd):
    spec, rounds = _basic_ticket(pd)
    spec_bad = spec + _confirmation_block(pd, 2, [
        _confirmation_row("F-001", "resolved", observed="여전히 bye"),
    ])
    with pytest.raises(review_form.PMReviewError, match="expected가") as caught:
        _verify_accepted(pd, spec_bad, rounds)
    assert caught.value.code == "malformed"


@pytest.mark.parametrize(
    "expected,output,group",
    [
        ("3 passed, 3 skipped", "....sss.  [100%]\n4 passed, 3 skipped in 0.02s", "4 passed, 3 skipped"),
        ("3/6 tests collected (3 deselected)", "3/7 tests collected (4 deselected) in 0.01s",
         "3/7 tests collected (4 deselected)"),
        ("1 passed", "2 passed, 6 deselected", "2 passed"),
        ("남은 지적 3건", "남은 지적 4건", "남은 지적 4건"),
        ("passed", "4 passed", "passed"),
        ("Python", "Python 3.12.3", "Python"),
        ("a.b (c) [d]", "x a.b (c) [d] y", "a.b (c) [d]"),
        ("1 passed", "0 passed", None),
        ("test result: ok. 3 passed", "test result: ok. 0 passed; 0 failed", None),
        ("3 passed, 3 skipped", "7 skipped", None),
        ("0 failed", "10 failed", None),
        ("138", "139", None),
        ("100755", "100644 3b18e5 0\tpm-config.sh", None),
        ("v1.9.0", "v1.10.0", None),
        ("3/6 tests collected", "4/7 tests collected", None),
        ("a.b", "axb", None),
        ("", "anything", None),
    ],
    ids=(
        "count-drift", "collected-count-drift", "reviewer-count-drift", "korean-count",
        "word-only", "word-before-number", "regex-characters",
        "nonzero-vs-zero", "zero-tests-ran", "word-differs", "zero-vs-ten",
        "grep-count", "file-mode", "version", "selected-number", "escaped-dot", "empty-expected",
    ),
)
def test_t1086_expected_match_judges_counts_by_zero_or_not(expected, output, group):
    """기대값의 개수는 0 인지 아닌지만, 그 밖의 글자와 수는 글자 그대로 맞춘다."""
    match = review_form.expected_match(expected, output)
    if group is None:
        assert match is None
    else:
        assert match is not None
        assert match.group() == group


def test_commit_hash_expected_value_is_matched_literally():
    """ASCII 글자가 붙은 수(커밋 해시)는 개수가 아니라 글자 그대로 맞추고, 띄어 쓴 낱말·한글 단위의 개수는 그대로 개수다."""
    assert review_form.expected_match("34b234d7", "HEAD 99b234d7") is None
    assert review_form.expected_match("7d7ff8e6 대비", "1d7ff8e6 대비") is None
    assert review_form.expected_match("34b234d7", "HEAD 34b234d7").group() == "34b234d7"
    assert review_form.expected_match("3 passed", "12 passed").group() == "12 passed"
    assert review_form.expected_match("3건", "남은 지적 5건").group() == "5건"
    assert review_form.expected_match("38경로를", "40경로를").group() == "40경로를"


def test_t1086_resolved_confirmation_with_a_count_drift_round_trips_through_the_parser(pd):
    """엔진이 개수만 달라 resolved 로 적은 확인 기록을 판독이 받고, 낱말이 다르면 거부한다."""
    spec, rounds = _basic_ticket(
        pd, command="echo hi", expected="3 passed, 3 skipped", before="1 failed, 2 passed",
    )
    spec_ok = spec + _confirmation_block(pd, 2, [
        _confirmation_row("F-001", "resolved", observed="rc=0\n4 passed, 3 skipped"),
    ])
    assert _verify_accepted(pd, spec_ok, rounds).accepted == ()

    spec_bad = spec + _confirmation_block(pd, 2, [
        _confirmation_row("F-001", "resolved", observed="rc=0\n7 skipped"),
    ])
    with pytest.raises(review_form.PMReviewError, match="expected가") as caught:
        _verify_accepted(pd, spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_machine_confirmation_closes_design_change_when_reviewer_supplied_test_contract(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(
        pd, [_finding("F-001", classification="design-proposal", design_change=True)],
    ))
    spec = _disposition_block(pd, 1, [
        _decision("F-001", "accepted", prerequisite="[[T-0786]] 설계"),
    ])
    dev2 = _round(pd, 2, "developer", _developer_round_text(
        pd, [_verify_row("F-001")],
    ))
    spec_ok = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001", "resolved")])
    assert _verify_accepted(pd, spec_ok, [r1, dev2]).accepted == ()


def test_rejected_finding_id_reappearing_in_machine_confirmation_is_malformed(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "rejected")])
    dev2 = _round(pd, 2, "developer", "## 구현 보충 (developer · 2026-08-21)\n\n" + _verify_block(
        pd, [_verify_row("F-001")],
    ))
    spec_bad = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001", "resolved")])
    with pytest.raises(review_form.PMReviewError, match="rejected finding ID") as caught:
        _verify_accepted(pd, spec_bad, [r1, dev2])
    assert caught.value.code == "malformed"


# ── 수락한 지적 병합 ───────────────────────────────────────────────────────────

def test_resolved_machine_confirmation_drops_finding_from_accepted(pd):
    spec, rounds = _basic_ticket(pd)
    spec_ok = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001", "resolved")])
    review_accepted = review_state.parse_pm_review_accepted(spec_ok, rounds)
    assert review_accepted.accepted == ()


def test_mixed_reviewer_and_machine_unresolved_history_hits_repeated_unresolved(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    r3 = _round(pd, 3, "code-reviewer", _reviewer_round_text(
        pd, [], confirmations=[{"id": "F-001", "status": "unresolved", "evidence": "여전"}],
    ))
    dev4 = _round(pd, 4, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    rounds = [r1, dev2, r3, dev4]
    spec_bad = spec + _confirmation_block(
        pd, 4, [_confirmation_row("F-001", "unresolved", observed="bye")],
    )
    with pytest.raises(review_form.PMReviewError) as caught:
        review_state.parse_pm_review_accepted(spec_bad, rounds)
    assert caught.value.code == "repeated-unresolved"


def test_unresolved_machine_confirmation_keeps_finding_accepted(pd):
    spec, rounds = _basic_ticket(pd)
    spec_still = spec + _confirmation_block(
        pd, 2, [_confirmation_row("F-001", "unresolved", observed="bye")],
    )
    review_accepted = review_state.parse_pm_review_accepted(spec_still, rounds)
    assert [finding.id for finding, _disposition in review_accepted.accepted] == ["F-001"]


# ── verify-template CLI 판정면 ──────────────────────────────────────────

def test_verify_template_uses_reviewer_test_contract_even_for_design_change(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [
        _finding("F-001", classification="design-proposal", design_change=True),
        _finding("F-002"),
    ]))
    spec = _disposition_block(pd, 1, [
        _decision("F-001", "accepted", prerequisite="[[T-0786]] 설계"),
        _decision("F-002", "accepted"),
    ])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [
        _verify_row("F-001"),
        _verify_row(
            "F-002", machine_verifiable=False, command="", before="",
            expected="사람 판단 필요", reason="design-judgment",
        ),
    ]))
    template = review_state.pm_review_verify_template(spec, [r1, dev2])
    assert [(source, row.id) for source, row in template.machine_rows] == [(2, "F-001")]
    assert template.missing == ()
    reasons = {
        finding_id: (source_round, reason)
        for finding_id, source_round, reason in template.reviewer_required
    }
    assert reasons["F-002"][0] == 2 and "design-judgment" in reasons["F-002"][1]


def test_verify_template_reports_missing_verify_rows(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, []))
    template = review_state.pm_review_verify_template(spec, [r1, dev2])
    assert template.missing == ("F-001",)
    assert review_contract.render_pm_review_verify_template(template) == ""


def test_verify_template_output_reparses_through_the_confirmation_parser(pd):
    spec, rounds = _basic_ticket(pd)
    template = review_state.pm_review_verify_template(spec, rounds)
    rendered = review_contract.render_pm_review_verify_template(template)
    fence_body = rendered.split(f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n", 1)[1].split(
        "\n```", 1,
    )[0]
    payload = json.loads(fence_body)
    assert payload["round"] == 2
    assert payload["confirmations"][0]["command"] == "echo hi"
    filled = fence_body.replace(
        '"status":"<resolved|unresolved|regressed>"', '"status":"resolved"',
    ).replace('"observed":"<관측값>"', '"observed":"hi"')
    spec_ok = spec + f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n" + filled + "\n```\n"
    review_accepted = review_state.parse_pm_review_accepted(spec_ok, rounds)
    assert review_accepted.accepted == ()


def _fake_board(pd, spec_path: Path, tickets_dir: Path):
    """board 대역 — 락만 준다. 티켓 조회는 소유 트리 Home 의 실 티켓 디렉터리를 읽는다."""
    class FakeBoard:
        @staticmethod
        @contextlib.contextmanager
        def board_lock():
            yield

    return FakeBoard


def _home_tickets_dir(tmp_path: Path) -> Path:
    """소유 트리(`tmp_path`) Home 의 티켓 디렉터리 — `pm_paths.tickets_dir(home_at(tmp_path))`."""
    return tmp_path / ".project_manager" / "wiki" / "tickets"


def _materialize(pd, spec: str, rounds, tickets_dir: Path, ticket_id: str) -> Path:
    spec_path = tickets_dir / "claimed" / f"{ticket_id}-review.md"
    spec_path.parent.mkdir(parents=True, exist_ok=True)
    spec_path.write_text(spec, encoding="utf-8", newline="")
    rounds_dir = round_store.rounds_dir_for_ticket(ticket_id, tickets_dir)
    rounds_dir.mkdir(parents=True, exist_ok=True)
    for item in rounds:
        (rounds_dir / round_rules.round_filename(item.ordinal, item.role)).write_text(
            item.text, encoding="utf-8", newline="",
        )
    return spec_path


def test_verify_template_cli_rc0_on_full_coverage_and_rc1_on_missing(
    pd, tmp_path, monkeypatch, capsys,
):
    tickets_dir = _home_tickets_dir(tmp_path)
    spec, rounds = _basic_ticket(pd)
    spec_path = _materialize(pd, spec, rounds, tickets_dir, "T-0786")
    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    assert pd.main(["review", "verify-template", "--ticket", "T-0786"]) == 0
    out = capsys.readouterr().out
    assert review_form.PM_REVIEW_CONFIRMATION_BLOCK in out and '"round":2' in out

    r1 = rounds[0]
    dev2_empty = _round(pd, 2, "developer", _developer_round_text(pd, []))
    _materialize(pd, spec, [r1, dev2_empty], tickets_dir, "T-0786")
    assert pd.main(["review", "verify-template", "--ticket", "T-0786"]) == 1
    error = capsys.readouterr().err
    assert "verify 행이 없는 accepted finding" in error and "F-001" in error


def test_verify_template_cli_honors_explicit_round(pd, tmp_path, monkeypatch, capsys):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    tickets_dir = _home_tickets_dir(tmp_path)
    spec_path = _materialize(pd, spec, [r1, dev2], tickets_dir, "T-0786")
    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    assert pd.main([
        "review", "verify-template", "--ticket", "T-0786", "--round", "2",
    ]) == 0
    assert pd.main([
        "review", "verify-template", "--ticket", "T-0786", "--round", "99",
    ]) == 1
    assert "developer ordinal=99 라운드가 없습니다" in capsys.readouterr().err


# ── (D1) pm-verified 증거 + 상한 집계 불변 ──────────────────────────────

def test_pm_verified_evidence_problem_requires_empty_accepted_and_a_machine_confirmation(pd):
    """증거 규칙(accepted 남은 것 0 · 기계 확인 ≥ 1)을 **내부 채널 스코프**로 단언한다.

    T-0791 에서 무스코프 전역 분기를 삭제했으므로 같은 성질을 채널 인자를 준 형태로 본다
    (`_basic_ticket` = code-reviewer 채널 F-001 1건 → 판정 범위 하한 1)."""
    spec, rounds = _basic_ticket(pd)
    # accepted 남은 것이 있으면 거부.
    assert "accepted 남은 지적" in review_state.pm_verified_evidence_problem(
        spec, rounds, reviewer_role=review_form.INTERNAL_REVIEW_ROLE, surface_floor=1,
    )
    # resolve 됐지만 기계 확인이 없으면(가상: 리뷰 confirmation 만으로 해소) — 대조군은
    # accepted==() 이 되도록 기계 확인을 넣은 경우만 통과해야 한다.
    spec_ok = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001", "resolved")])
    assert review_state.pm_verified_evidence_problem(
        spec_ok, rounds, reviewer_role=review_form.INTERNAL_REVIEW_ROLE, surface_floor=1,
    ) is None


def test_pm_verified_evidence_problem_rejects_when_accepted_cannot_parse(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    # PM 미판정(pending) — 수락한 지적 파싱 실패. 채널을 줘도 파싱이 먼저 막는다.
    problem = review_state.pm_verified_evidence_problem(
        "", [r1], reviewer_role=review_form.INTERNAL_REVIEW_ROLE, surface_floor=1,
    )
    assert problem is not None and "수락한 지적 파싱 실패" in problem


def test_pm_verified_evidence_problem_fails_loud_when_the_channel_is_not_given(pd):
    """채널 미지정은 조용한 전역 기본값이 아니라 fail-loud 다(T-0791 · 실 호출로 단언).

    삭제된 무스코프 분기가 다시 새는 우회로가 되지 않게 **호출 자체가 실패**해야 한다:
    인자를 생략하면 `TypeError`(키워드 필수), review 채널이 아닌 값(`None` 포함)이면
    `PMReviewError`. 판정 범위 하한도 같은 규칙이다 — 생략은 조용한 0 이 아니다."""
    spec, rounds = _basic_ticket(pd)
    spec_ok = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001", "resolved")])
    # 대조군 — 채널·하한을 주면 같은 구성은 통과한다(과차단 아님).
    assert review_state.pm_verified_evidence_problem(
        spec_ok, rounds, reviewer_role=review_form.INTERNAL_REVIEW_ROLE, surface_floor=1,
    ) is None

    with pytest.raises(TypeError) as channel_omitted:
        review_state.pm_verified_evidence_problem(spec_ok, rounds, surface_floor=1)
    assert "reviewer_role" in str(channel_omitted.value)

    with pytest.raises(TypeError) as floor_omitted:
        review_state.pm_verified_evidence_problem(
            spec_ok, rounds, reviewer_role=review_form.INTERNAL_REVIEW_ROLE,
        )
    assert "surface_floor" in str(floor_omitted.value)

    for bad_channel in (None, "developer", ""):
        with pytest.raises(review_form.PMReviewError) as rejected:
            review_state.pm_verified_evidence_problem(
                spec_ok, rounds, reviewer_role=bad_channel, surface_floor=1,
            )
        assert "review 채널이 아닙니다" in str(rejected.value)

    # 같은 클래스 — 채널 무시 전역 카운트 경로도 남아 있지 않다.
    with pytest.raises(TypeError):
        review_state._pm_review_machine_confirmation_count(spec_ok)


# ── 빈 양식 bytes 불변(accepted 0) ─────────────────────────────────────

def test_accepted_zero_developer_seed_bytes_are_pinned(pd):
    """accepted 0 건 빈 양식 bytes 기준점 — 검증 명령이 있으면 `## 회귀` 커맨드 줄에 그 명령이 실린다."""
    command_constant = (
        "## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n"
        "## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n"
        "<!-- 이 절의 비어 있지 않은 줄은 커맨드·결과 두 행뿐이다. 커맨드 줄은 빈 양식에 적힌 검증 "
        "명령 그대로 두고 결과는 rc=0 을 포함한다. -->\n"
        "## 회귀\n- 커맨드: `make check`\n"
        "- 결과: <rc=0 · 실행 결과 요약>\n\n"
        "## DoD evidence\n- <완료 조건>: <충족 근거>\n\n"
        "## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n"
    )
    assert round_form.render_ticket_growth_section_form(
        "developer", _with_design_waiver(""), regression_command="make check",
    ) == command_constant


# ── 하위호환: 기존 disposition 블록 2구성(reviewer_role 있음/없음) ────────

def test_legacy_disposition_blocks_still_parse_with_verify_confirmation_support_added(pd):
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    with_role = (
        '{"version":1,"reviewer_role":"code-reviewer","reviewer_ordinal":1,'
        '"dispositions":[{"id":"F-001","decision":"accepted","reason":"ok",'
        '"scope":"범위","prerequisite":""}]}'
    )
    spec_with_role = f"```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n{with_role}\n```\n"
    review_accepted = review_state.parse_pm_review_accepted(spec_with_role, [r1])
    assert [finding.id for finding, _d in review_accepted.accepted] == ["F-001"]

    without_role = (
        '{"version":1,"reviewer_ordinal":1,'
        '"dispositions":[{"id":"F-001","decision":"accepted","reason":"ok",'
        '"scope":"범위","prerequisite":""}]}'
    )
    spec_without_role = f"```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n{without_role}\n```\n"
    review_accepted2 = review_state.parse_pm_review_accepted(spec_without_role, [r1])
    assert [finding.id for finding, _d in review_accepted2.accepted] == ["F-001"]


# ── (D1) 완료 통과 조건 — board.py 통합 ────────────────────────────────────

def test_board_review_ticket_resolution_recognizes_pm_verified_kind(board):
    entry = {
        "resolution": {
            "kind": review_rounds.RESOLUTION_PM_VERIFIED,
            "round_sequence": 2, "rounds": 2, "ts": "2026-08-21T00:00:00+00:00",
        },
        "rounds": [{"sequence": 2}, {"sequence": 1}],
    }
    declared = review_rounds.review_ticket_resolution(entry)
    assert declared is not None
    assert declared["kind"] == review_rounds.RESOLUTION_PM_VERIFIED
    assert declared["round_sequence"] == 2 and declared["rounds"] == 2


def test_review_ticket_disposition_problem_rejects_pm_verified_when_not_allowed(board):
    entry = {
        "resolution": {
            "kind": review_rounds.RESOLUTION_PM_VERIFIED,
            "round_sequence": 1, "rounds": 1,
        },
        "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}],
    }
    problem = review_rounds._review_ticket_disposition_problem("T-0786", entry)
    assert problem is not None and "허용하지 않습니다" in problem


def test_review_ticket_disposition_problem_accepts_pm_verified_when_evidence_clears(board):
    entry = {
        "resolution": {
            "kind": review_rounds.RESOLUTION_PM_VERIFIED,
            "round_sequence": 1, "rounds": 1,
        },
        "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}],
    }
    problem = review_rounds._review_ticket_disposition_problem(
        "T-0786", entry,
        allow_pm_verified=True, pm_verified_problem=lambda: None,
    )
    assert problem is None


def test_review_ticket_disposition_problem_surfaces_pm_verified_evidence_failure(board):
    entry = {
        "resolution": {
            "kind": review_rounds.RESOLUTION_PM_VERIFIED,
            "round_sequence": 1, "rounds": 1,
        },
        "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}],
    }
    problem = review_rounds._review_ticket_disposition_problem(
        "T-0786", entry,
        allow_pm_verified=True,
        pm_verified_problem=lambda: "PM 판정 accepted 남은 것이 있습니다: F-001",
    )
    assert problem is not None and "발동 조건 재검증 실패" in problem


# ── CONFIRM_ROUND_SCOPE_RULE 단일 상수 — 라운드 빈 양식과 돌려받기 사유가 같은 문장을 쓴다 ──────

def test_native_confirmation_round_seed_embeds_scope_rule_as_html_comment(pd):
    """native 경로 — 프리필된 실 ID가 있는 확인 라운드는 첫 줄(헤더) 아래에 같은 상수를 심는다."""
    previous = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    body = round_form.render_ticket_growth_section_form(
        "code-reviewer", "", previous_round=(previous.ordinal, previous.text),
    )
    assert body.startswith(f"<!-- {review_form.CONFIRM_ROUND_SCOPE_RULE} -->\n\n")


def test_native_initial_review_round_seed_has_no_scope_rule_comment(pd):
    """최초 리뷰 라운드는 확인 scope 주석 없이 공통 구체값 계약만 받는다."""
    body = round_form.render_ticket_growth_section_form("code-reviewer", "")
    assert review_form.CONFIRM_ROUND_SCOPE_RULE not in body
    assert not body.startswith(f"<!-- {review_form.CONFIRM_ROUND_SCOPE_RULE} -->")
    assert f"<!-- {review_form.PM_REVIEW_CONCRETE_FIX_CONTRACT_RULE} -->" in body


def test_scope_rule_states_where_existing_finding_ids_belong(pd):
    """확인 규약이 ID 배치를 말한다 — 돌려받기 쪽이 거부하는 구성을 빈 양식이 먼저 알린다.

    상수 하나가 빈 양식과 돌려받기 사유의 단일 진실이라 문장을 고치면 두 자리가 함께 받는다.
    """
    rule = review_form.CONFIRM_ROUND_SCOPE_RULE
    assert "`confirmations` 로만 참조" in rule and "`findings` 에는 신규 ID 만" in rule
    previous = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    body = round_form.render_ticket_growth_section_form(          # 라운드 빈 양식
        "code-reviewer", "", previous_round=(previous.ordinal, previous.text),
    )
    assert rule in body
    # 돌려받기 쪽 사유도 같은 규칙을 말한다(빈 양식 문구와 거부 사유가 갈리지 않는다).
    problem = review_contract.review_collect_problem(
        _reviewer_round_text(
            pd, [_finding("F-001")],
            [{"id": "F-001", "status": "resolved", "evidence": "회귀 rc=0"}],
        ),
        ticket_text="", rounds=[], reviewer_role="code-reviewer",
    )
    assert problem is not None and "`findings` 에는 신규 ID 만" in problem


def test_confirmation_round_seed_scope_comment_survives_pending_round_trip(pd):
    """스코프 주석이 붙어도 빈 양식 그대로(pending) 판정은 같은 렌더 함수 대조로 그대로 선다."""
    previous = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    seed = round_form.render_round_form(
        "code-reviewer", "", today="2026-08-22",
        previous_round=(previous.ordinal, previous.text),
    )
    body = seed.partition("\n\n")[2]
    assert body.startswith(f"<!-- {review_form.CONFIRM_ROUND_SCOPE_RULE} -->\n\n")
    assert round_form.ticket_round_body_is_pending("code-reviewer", body) is True


def test_review_seed_with_an_old_scope_comment_is_pending(pd):
    """빈 양식 판정은 주석 글을 맞대지 않는다 — 옛 확인 범위 주석이 든 본문도 산출 없음이다."""
    previous = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    seed = round_form.render_round_form(
        "code-reviewer", "", today="2026-08-22",
        previous_round=(previous.ordinal, previous.text),
    )
    body = seed.partition("\n\n")[2]
    old_scope_rule = (
        "이 라운드는 직전 must-fix의 해소 확인 전용이다 — 신규 탐색은 그 fix diff로 제한하고, "
        "신규 발견은 `NEW`로만 분리해 보고한다."
    )
    old_body = body.replace(review_form.CONFIRM_ROUND_SCOPE_RULE, old_scope_rule)
    assert old_body != body and review_form.CONFIRM_ROUND_SCOPE_RULE not in old_body
    assert round_form.ticket_round_body_is_pending("code-reviewer", body) is True
    assert round_form.ticket_round_body_is_pending("code-reviewer", old_body) is True


_V1_9_0_ROUND_FORMS = json.loads((REPO / "tests" / "fixtures" / "round_forms_v1_9_0.json").read_text(encoding="utf-8"))

# 역할별 자리표시 한 곳을 실값으로 바꾸는 편집 — 산출이 든 라운드의 가장 작은 꼴.
_V1_9_0_FILLED_PLACEHOLDER = {
    "developer": ("`<경로>`", "`app.py`"),
    "code-reviewer": ('"class":"<implementation-defect|spec-violation|design-proposal>"', '"class":"implementation-defect"'),
    "additional-reviewer": ('"class":"<implementation-defect|spec-violation|design-proposal>"',
                            '"class":"implementation-defect"'),
    "architect": ("- <보존할 불변식>", "- 렌더 원본에 프로젝트 이름 토큰이 없다"),
    "researcher": ("- <결론>: <근거>", "- 재현됨: 실측 출력"),
}


def _v1_9_0_cases():
    for blank in _V1_9_0_ROUND_FORMS["blanks"]:
        yield blank["name"], blank["role"], blank["body"], round_form.ticket_round_body_is_pending
    for reserved in _V1_9_0_ROUND_FORMS["reserved"]:
        yield reserved["name"], reserved["role"], reserved["text"], round_form._text_is_pending


def test_rounds_reserved_by_v1_9_0_stay_pending():
    """v1.9.0 엔진이 예약만 한 라운드는 지금 엔진에서도 산출 없음이다 — 주석과 꺾쇠 자리표시 안의 글은 맞대지 않는다.

    준비물은 v1.9.0 렌더러의 빈 양식 10개(본문)와 v1.9.0 `ticket prepare` 가 실제로 예약한 라운드 5개(헤더 포함)다.
    자리표시 한 곳을 실값으로 바꾸면 산출 있음, 주석 안에만 글을 더하면 산출 없음, 폐기 표시가 있으면 산출 없음이 아니다."""
    cases = list(_v1_9_0_cases())
    assert len(cases) == 15
    for name, role, text, is_pending in cases:
        assert is_pending(role, text) is True, name
        placeholder, value = _V1_9_0_FILLED_PLACEHOLDER[role]
        assert text.count(placeholder) == 1, (name, placeholder)
        assert is_pending(role, text.replace(placeholder, value)) is False, name
        assert is_pending(role, text + "<!-- 돌려받기 전 메모: 주석 안의 글은 산출이 아니다 -->\n") is True, name
        refused = f"<!-- {review_form.PM_REVIEW_REFUSED_MARKER} role={role} -->\n"
        assert is_pending(role, text + refused) is False, name


# ── R4 리뷰 fix — F-002 confirmation.round 연결(전역 고유+단조·causal floor) ──────────────

def test_pre_declared_verify_round_cannot_confirm_a_later_finding(pd):
    """F-002 우회 1(선-선언 verify 차용) — finding 선언보다 앞선 developer round 참조는 malformed."""
    dev1 = _round(pd, 1, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    r2 = _round(pd, 2, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 2, [_decision("F-001", "accepted")])
    spec_bad = spec + _confirmation_block(pd, 1, [_confirmation_row("F-001", "resolved")])
    with pytest.raises(review_form.PMReviewError, match="뒤가 아닙니다") as caught:
        review_state.parse_pm_review_accepted(spec_bad, [dev1, r2])
    assert caught.value.code == "malformed"


def test_late_appended_stale_round_confirmation_cannot_reorder_a_newer_reviewer_resolution(pd):
    """F-002 우회 2(late unresolved 재정렬) — 명세 끝에 추가해도 과거 round 참조는 더 최신
    reviewer 확인(resolved)보다 앞설 수 없다."""
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    r3 = _round(pd, 3, "code-reviewer", _reviewer_round_text(
        pd, [], confirmations=[{"id": "F-001", "status": "resolved", "evidence": "해소"}],
    ))
    rounds = [r1, dev2, r3]
    spec_bad = spec + _confirmation_block(
        pd, 2, [_confirmation_row("F-001", "unresolved", observed="bye")],
    )
    with pytest.raises(review_form.PMReviewError, match="뒤가 아닙니다") as caught:
        review_state.parse_pm_review_accepted(spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_duplicate_round_confirmation_blocks_for_the_same_round_are_rejected(pd):
    """F-002 우회 3(동일 round 중복 블록) — round 는 티켓 전역 고유 키라 재사용은 malformed."""
    spec, rounds = _basic_ticket(pd)
    spec_bad = (
        spec
        + _confirmation_block(pd, 2, [_confirmation_row("F-001", "unresolved", observed="bye")])
        + _confirmation_block(pd, 2, [_confirmation_row("F-001", "resolved")])
    )
    with pytest.raises(review_form.PMReviewError, match="단조") as caught:
        review_state.parse_pm_review_accepted(spec_bad, rounds)
    assert caught.value.code == "malformed"


def test_two_increasing_round_confirmations_for_the_same_finding_are_accepted(pd):
    """역방향 확인 — 서로 다른 developer round 를 오름차순으로 참조하는 정상 진행은 막히지 않는다."""
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    dev3 = _round(pd, 3, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    rounds = [r1, dev2, dev3]
    spec_ok = (
        spec
        + _confirmation_block(pd, 2, [_confirmation_row("F-001", "unresolved", observed="bye")])
        + _confirmation_block(pd, 3, [_confirmation_row("F-001", "resolved")])
    )
    review_accepted = review_state.parse_pm_review_accepted(spec_ok, rounds)
    assert review_accepted.accepted == ()


# ── T-0805: 티켓 전역 누적 5분류 · 빈틈 보고 · rc 규칙 ──────────────────

def _verify_cli(pd, tmp_path, monkeypatch, spec, rounds, *, extra=()) -> int:
    """실 board 트리(명세 파일 + 라운드 파일)에 구성을 깔고 CLI 를 그대로 돌린다."""
    tickets_dir = _home_tickets_dir(tmp_path)
    spec_path = _materialize(pd, spec, rounds, tickets_dir, "T-0805")
    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: tmp_path)

    return pd.main(["review", "verify-template", "--ticket", "T-0805", *extra])


def _confirmation_payloads(pd, rendered: str) -> list[dict]:
    """렌더된 확인 빈 양식의 블록 payload — 블록 수·`round` 값·대상 ID 를 값으로 읽는다."""
    return [
        json.loads(chunk.split("\n```", 1)[0])
        for chunk in rendered.split(f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n")[1:]
    ]


def _fill_confirmations(pd, rendered: str, template) -> str:
    """빈 양식의 자리표시자만 채운다(I7 왕복) — 문안은 전부 엔진 상수에서 파생한다.

    `observed` 는 렌더된 모든 행의 `expected` 를 이어 붙인 한 문자열이다. resolved 판정은
    "expected 가 observed 안에 있는가" 뿐이라 행마다 다른 관측값을 손으로 짜 넣을 필요가 없다.
    """
    observed = " · ".join(row.expected for _source, row in template.machine_rows)
    status_placeholder = "<" + "|".join(review_form.PM_REVIEW_CONFIRMATION_STATES) + ">"
    return (
        rendered
        .replace(f'"status":"{status_placeholder}"', '"status":"resolved"')
        .replace('"observed":"<관측값>"', f'"observed":"{observed}"')
    )


def _accepted_ids(pd, spec: str, rounds) -> list[str]:
    return [finding.id for finding, _d in review_state.parse_pm_review_accepted(spec, rounds).accepted]


def _round_trip_clears(pd, spec: str, rounds, template) -> list[str]:
    """template 이 낸 빈 양식을 채워 명세에 붙인 뒤 남는 accepted ID(I7 · 붙여서 수용되는가)."""
    rendered = review_contract.render_pm_review_verify_template(template)
    return _accepted_ids(pd, spec + _fill_confirmations(pd, rendered, template), rounds)


def _shape_two_findings(pd, dev_rows_by_round: dict[int, list], *, spec_tail: str = ""):
    """reviewer round 1(F-001·F-002 accepted) + 지정한 순번의 developer 라운드들."""
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(
        pd, [_finding("F-001"), _finding("F-002")],
    ))
    spec = _disposition_block(pd, 1, [
        _decision("F-001", "accepted"), _decision("F-002", "accepted"),
    ]) + spec_tail
    rounds = [r1] + [
        _round(pd, ordinal, "developer", _developer_round_text(pd, rows))
        for ordinal, rows in sorted(dev_rows_by_round.items())
    ]
    return spec, rounds


def test_gap_reason_is_a_member_of_the_closed_reason_vocabulary(pd):
    """기준 1 어휘 — false 사유는 닫힌 enum이고 새 key·블록·version은 없다."""
    assert review_form.PM_REVIEW_VERIFY_GAP_REASON == "prescription-gap"
    assert review_form.PM_REVIEW_VERIFY_GAP_REASON in review_form.PM_REVIEW_VERIFY_REASONS
    assert review_form.PM_REVIEW_VERIFY_PM_OWNED_REASON == "pm-owned"
    assert review_form.PM_REVIEW_VERIFY_PM_OWNED_REASON in review_form.PM_REVIEW_VERIFY_REASONS
    assert review_form.PM_REVIEW_PM_OWNED_SCOPE_PREFIX == "pm-owned:"
    assert set(review_form.PM_REVIEW_VERIFY_ROW_KEYS) == {
        "id", "machine_verifiable", "command", "expected", "before", "reason",
    }
    assert review_form.PM_REVIEW_VERIFY_VERSION == 1


def test_fix_scope_notice_derives_its_machine_declaration_line_from_the_enum(pd):
    """계약 일치 — 빈틈 보고 요구 문언이 verify 상수에서 파생된다(문언 drift 0)."""
    notice = delegate_prompt_rules.PM_REVIEW_FIX_SCOPE_NOTICE
    assert review_form.PM_REVIEW_VERIFY_GAP_REASON in notice
    assert review_form.PM_REVIEW_VERIFY_BLOCK in notice
    assert "지우지 말고" in notice


# ── 구성 1~4 (기준 1) ─────────────────────────────────────────────────────

def test_shape1_all_resolved_renders_one_block_for_every_accepted_id(
    pd, tmp_path, monkeypatch, capsys,
):
    spec, rounds = _shape_two_findings(pd, {2: [
        _verify_row("F-001"), _verify_row("F-002", command="echo hey", expected="hey"),
    ]})
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 0
    payloads = _confirmation_payloads(pd, capsys.readouterr().out)
    assert [item["round"] for item in payloads] == [2]
    assert {row["id"] for row in payloads[0]["confirmations"]} == {"F-001", "F-002"}
    template = review_state.pm_review_verify_template(spec, rounds)
    assert _round_trip_clears(pd, spec, rounds, template) == []


def test_shape2_gap_report_does_not_block_the_resolved_finding(
    pd, tmp_path, monkeypatch, capsys,
):
    """T-0783 라운드 5 구성 — F-001 은 빈틈 보고, F-002 는 해소. rc=0 이고 F-002 는 확인 가능."""
    spec, rounds = _shape_two_findings(pd, {2: [
        _gap_row(pd, "F-001", "수정 방법이 판정 순서를 정하지 않음"),
        _verify_row("F-002", command="echo hey", expected="hey"),
    ]})
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 0
    captured = capsys.readouterr()
    payloads = _confirmation_payloads(pd, captured.out)
    assert [item["round"] for item in payloads] == [2]
    assert [row["id"] for row in payloads[0]["confirmations"]] == ["F-002"]
    assert "F-001" in captured.err and "선언 round=2" in captured.err
    assert review_form.PM_REVIEW_VERIFY_GAP_REASON in captured.err
    assert "수정 방법이 판정 순서를 정하지 않음" in captured.err

    template = review_state.pm_review_verify_template(spec, rounds)
    assert [item[0] for item in template.gap] == ["F-001"]
    assert template.missing == () and template.stale == ()
    # I6 추적 유실 0 — 빈틈 보고 ID 는 accepted 에 남고 다음 fix 수락한 지적에 그대로 실린다.
    assert _round_trip_clears(pd, spec, rounds, template) == ["F-001"]
    review_accepted = review_state.parse_pm_review_accepted(spec, rounds)
    assert "### F-001" in review_contract.render_pm_review_accepted("T-0805", review_accepted)


def test_shape3_all_gap_reports_render_nothing_and_still_succeed(
    pd, tmp_path, monkeypatch, capsys,
):
    """붙일 것이 없어도 실패가 아니다 — 빈틈 보고로 끝난 라운드는 정상 산출이다."""
    spec, rounds = _shape_two_findings(pd, {2: [
        _gap_row(pd, "F-001"), _gap_row(pd, "F-002", "두 번째 빈틈"),
    ]})
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 0
    captured = capsys.readouterr()
    assert captured.out == ""
    assert "F-001" in captured.err and "F-002" in captured.err
    assert captured.err.count(review_form.PM_REVIEW_VERIFY_GAP_REASON) == 2
    template = review_state.pm_review_verify_template(spec, rounds)
    # 빈틈은 reviewer 확인 대기와 다른 상태다 — 한 버킷으로 접으면 PM 이 "사람이 확인하면
    # 끝나는 것"과 "수정 방법을 다시 내야 하는 것"을 구별할 수 없다.
    assert [item[0] for item in template.gap] == ["F-001", "F-002"]
    assert template.reviewer_required == ()


def test_shape4_missing_row_is_rc1_but_the_resolved_skeleton_is_still_rendered(
    pd, tmp_path, monkeypatch, capsys,
):
    """태만(행 삭제)은 rc=1 로 남되, 해소분 빈 양식 렌더는 인질이 되지 않는다(I2)."""
    spec, rounds = _shape_two_findings(pd, {2: [
        _verify_row("F-002", command="echo hey", expected="hey"),
    ]})
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 1
    captured = capsys.readouterr()
    payloads = _confirmation_payloads(pd, captured.out)
    assert [row["id"] for row in payloads[0]["confirmations"]] == ["F-002"]
    assert "verify 행이 없는 accepted finding" in captured.err and "F-001" in captured.err


def test_unfilled_placeholder_row_is_treated_as_negligence_not_as_a_declaration(
    pd, tmp_path, monkeypatch, capsys,
):
    """역방향 확인 (a) — 완화된 경로가 진짜 태만을 통과시키지 않는다.

    빈 양식이 프리필한 자리표시자 행을 그대로 둔 라운드는 "선언 없음"이라 rc=1 이고, 같은 라운드의
    채워진 행은 그대로 확인 대상이다(라운드 파일은 돌려받기 뒤 불변이라 통째 차단하면 영구 차단이다).
    """
    spec, rounds = _shape_two_findings(pd, {2: [
        _skeleton_row(pd, "F-001"),
        _verify_row("F-002", command="echo hey", expected="hey"),
    ]})
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 1
    captured = capsys.readouterr()
    assert "F-001" in captured.err
    payloads = _confirmation_payloads(pd, captured.out)
    assert [row["id"] for row in payloads[0]["confirmations"]] == ["F-002"]


def test_machine_confirmation_cannot_bind_to_an_unfilled_placeholder_row(pd):
    """역방향 확인 (a) — 자리표시자 행을 근거로 한 기계 확인은 연결에서 막힌다."""
    spec, rounds = _shape_two_findings(pd, {2: [_skeleton_row(pd, "F-001")]})
    spec_bad = spec + _confirmation_block(pd, 2, [_confirmation_row("F-001")])
    with pytest.raises(review_form.PMReviewError, match="연결되지 않습니다") as caught:
        review_state.parse_pm_review_accepted(spec_bad, rounds)
    assert caught.value.code == "malformed"


# ── 구성 5~9 (기준 2 · 누적 기록) ─────────────────────────────────────────

def test_shape5_split_rounds_render_one_block_per_source_round_ascending(
    pd, tmp_path, monkeypatch, capsys,
):
    """T-0783 라운드 5→6 구성 — 앞 라운드의 선언이 뒤 라운드 판정에서 사라지지 않는다(I3)."""
    spec, rounds = _shape_two_findings(pd, {
        2: [_verify_row("F-002", command="echo hey", expected="hey")],
        3: [_verify_row("F-001")],
    })
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 0
    payloads = _confirmation_payloads(pd, capsys.readouterr().out)
    assert [item["round"] for item in payloads] == [2, 3]
    assert [row["id"] for item in payloads for row in item["confirmations"]] == [
        "F-002", "F-001",
    ]
    template = review_state.pm_review_verify_template(spec, rounds)
    assert _round_trip_clears(pd, spec, rounds, template) == []


def test_shape6_confirmed_ids_leave_both_the_render_and_the_seed_alone(
    pd, tmp_path, monkeypatch, capsys,
):
    """확인으로 닫힌 ID 는 렌더 대상 0 이고 빈 양식에도 없다 — 재개방 상한이 여기서 정해진다.

    빈 양식은 **열린 accepted 전건**을 싣지만, 확인이 `resolved` 로 닫은 finding 은 accepted 자체에서
    빠지므로 다시 열리지 않는다. 열려 있는 나머지 한 건은 최신 선언 값 그대로 프리필된다.
    """
    spec, rounds = _shape_two_findings(
        pd,
        {2: [_verify_row("F-002", command="echo hey", expected="hey")],
         3: [_verify_row("F-001")]},
        spec_tail=_confirmation_block(pd, 2, [
            _confirmation_row("F-002", command="echo hey", observed="hey"),
        ]),
    )
    assert _accepted_ids(pd, spec, rounds) == ["F-001"]
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 0
    payloads = _confirmation_payloads(pd, capsys.readouterr().out)
    assert [item["round"] for item in payloads] == [3]
    assert [row["id"] for row in payloads[0]["confirmations"]] == ["F-001"]

    template = review_state.pm_review_verify_template(spec, rounds)
    # 닫힌 F-002 는 없고, 열린 F-001 은 라운드 3 선언 값 그대로 실린다.
    assert template.form_prefill_rows() == (
        ("F-001", {"command": "echo hi", "expected": "hi", "before": "bye", "reason": ""}),
    )
    seed = round_form.render_ticket_growth_section_form(
        "developer", _with_design_waiver(spec), rounds=rounds,
    )
    assert '"id":"F-002"' not in seed              # 확인으로 닫힌 항목은 다시 열지 않는다
    assert '"id":"F-001","machine_verifiable":<true|false>,"command":"echo hi"' in seed
    assert round_form.ticket_round_body_is_pending("developer", seed) is True
    assert _round_trip_clears(pd, spec, rounds, template) == []


def test_shape7_reviewer_only_row_carries_forward_into_a_later_round(pd):
    """reviewer 확인 전용 선언은 다음 라운드 판정에서 태만으로 뒤집히지 않는다."""
    spec, rounds = _shape_two_findings(pd, {
        2: [_verify_row(
            "F-001", machine_verifiable=False, command="", before="",
            expected="사람 판단 필요", reason="design-judgment",
        )],
        3: [_verify_row("F-002", command="echo hey", expected="hey")],
    })
    template = review_state.pm_review_verify_template(spec, rounds)
    assert template.missing == () and template.stale == ()
    assert [(item[0], item[1]) for item in template.reviewer_required] == [("F-001", 2)]
    assert [source for source, _row in template.machine_rows] == [3]


def test_shape8_gap_row_carries_forward_when_the_next_round_is_silent(
    pd, tmp_path, monkeypatch, capsys,
):
    """빈틈 행 이월 — 이번 라운드가 그 ID 에 무활동이어도 상태는 gap 으로 유지된다(rc=0)."""
    spec, rounds = _shape_two_findings(pd, {
        2: [_gap_row(pd, "F-001", "수정 방법 빈틈 그대로"),
            _verify_row("F-002", command="echo hey", expected="hey")],
        3: [_verify_row("F-002", command="echo hey2", expected="hey2")],
    })
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 0
    captured = capsys.readouterr()
    assert "F-001" in captured.err and "선언 round=2" in captured.err
    template = review_state.pm_review_verify_template(spec, rounds)
    assert [(item[0], item[1]) for item in template.gap] == [("F-001", 2)]
    assert [source for source, _row in template.machine_rows] == [3]   # 뒤 행이 앞 행을 이긴다


def test_unfilled_seed_row_in_a_later_round_buries_the_earlier_gap_row(
    pd, tmp_path, monkeypatch, capsys,
):
    """구성 8 의 대조 — 빈 양식이 심은 자리표시자 행이 실제로 있으면 이월이 아니라 태만이다(rc=1).

    행 자체가 없는 조용한 라운드(구성 8)와 입력이 갈리는 지점은 그 행의 유무 하나다. 두 구성이
    같은 답을 내면 빈틈 보고와 태만의 구별이 사라진다.
    """
    spec, rounds = _shape_two_findings(pd, {
        2: [_gap_row(pd, "F-001", "수정 방법 빈틈 그대로"),
            _verify_row("F-002", command="echo hey", expected="hey")],
        3: [_skeleton_row(pd, "F-001"),
            _verify_row("F-002", command="echo hey2", expected="hey2")],
    })
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 1
    captured = capsys.readouterr()
    assert "verify 행이 없는 accepted finding" in captured.err
    assert "빈틈 보고" not in captured.err          # 앞 라운드 선언은 더 이상 최신값이 아니다
    template = review_state.pm_review_verify_template(spec, rounds)
    assert template.missing == ("F-001",) and template.gap == ()
    # 같은 라운드에서 채워진 ID 의 확인은 그대로 살아 있다(부분 확인 인질 금지).
    assert [source for source, _row in template.machine_rows] == [3]
    # 빈 양식은 열린 accepted 전건을 싣는다 — 선언이 지워져도 reviewer 계약이 F-001의
    # 실행 가능한 기본값을 복구하고, F-002는 최신 developer 값을 유지한다.
    assert template.form_prefill_rows() == (
        ("F-001", {"command": "python3 --version", "expected": "Python",
                   "before": "F-001 probe", "reason": ""}),
        ("F-002", {"command": "echo hey2", "expected": "hey2", "before": "bye",
                   "reason": ""}),
    )


def test_filled_row_wins_over_a_leftover_placeholder_in_the_same_round(pd):
    """한 라운드에 자리표시자와 채워진 행이 같은 ID 로 함께 있으면 채워진 쪽이 그 라운드의 관측이다."""
    spec, rounds = _shape_two_findings(pd, {
        2: [_gap_row(pd, "F-001", "수정 방법 빈틈 그대로"),
            _verify_row("F-002", command="echo hey", expected="hey")],
        3: [_skeleton_row(pd, "F-001"), _verify_row("F-001")],
    })
    template = review_state.pm_review_verify_template(spec, rounds)
    assert template.missing == () and template.gap == ()
    assert [source for source, _row in template.machine_rows] == [2, 3]


def test_pristine_pending_round_does_not_bury_an_earlier_gap_row(pd):
    """역방향 — pristine pending 라운드는 관측이 아니다(자리표시자 행이 있어도 이월을 지우지 않는다).

    산출이 아직 없는 예약본까지 tombstone 으로 읽으면, 라운드를 잡아 두기만 해도 앞 라운드의
    빈틈 보고가 태만으로 뒤집힌다.
    """
    spec, rounds = _shape_two_findings(pd, {
        2: [_gap_row(pd, "F-001", "수정 방법 빈틈 그대로"),
            _verify_row("F-002", command="echo hey", expected="hey")],
    })
    seeded = round_rules.Round(
        ordinal=3, role="developer", path=Path("03-developer.md"),
        text="## 구현 보충 (developer · 2026-08-22)\n\n"
             + round_form._render_developer_round_form_body([("F-001", None)], "make check"),
        pending=True,
    )
    template = review_state.pm_review_verify_template(spec, [*rounds, seeded])
    assert [(item[0], item[1]) for item in template.gap] == [("F-001", 2)]
    assert template.missing == ()
    assert [source for source, _row in template.machine_rows] == [2]


def test_shape9_row_past_the_confirmation_cursor_is_stale_and_rc1(
    pd, tmp_path, monkeypatch, capsys,
):
    """확인 커서를 지난 선언은 rc=1(재선언 필요) — template 이 수락한 지적이 거부할 빈 양식을 내지 않는다."""
    spec, rounds = _shape_two_findings(
        pd,
        {2: [_verify_row("F-001"),
             _verify_row("F-002", command="echo hey", expected="hey")],
         3: [_verify_row("F-002", command="echo hey2", expected="hey2")]},
        spec_tail=_confirmation_block(pd, 2, [
            _confirmation_row("F-001", "unresolved", observed="bye"),
        ]),
    )
    assert _verify_cli(pd, tmp_path, monkeypatch, spec, rounds) == 1
    captured = capsys.readouterr()
    assert "확인 창을 지난 verify 행" in captured.err and "F-001" in captured.err
    template = review_state.pm_review_verify_template(spec, rounds)
    assert [(item[0], item[1], item[2]) for item in template.stale] == [("F-001", 2, 2)]
    assert template.missing == ()      # rc=1 의 사유는 stale 하나다(태만과 갈린다)
    # 다른 ID 빈 양식은 그대로 렌더되고, 그 빈 양식은 붙이면 수용된다(왕복 유지).
    payloads = _confirmation_payloads(pd, captured.out)
    assert [item["round"] for item in payloads] == [3]
    assert _round_trip_clears(pd, spec, rounds, template) == ["F-001"]
    # 빈 양식은 stale ID 를 그 선언 값 그대로 다시 싣는다(재선언 경로 — 값을 다시 치지 않는다).
    assert template.form_prefill_rows() == (
        ("F-001", {"command": "echo hi", "expected": "hi", "before": "bye", "reason": ""}),
        ("F-002", {"command": "echo hey2", "expected": "hey2", "before": "bye",
                   "reason": ""}),
    )


def test_explicit_round_option_replays_the_cumulative_view_at_that_ordinal(pd):
    """`--round N` 은 그 순번 **시점까지의** 누적이다 — 뒤 라운드 선언은 보지 않는다."""
    spec, rounds = _shape_two_findings(pd, {
        2: [_verify_row("F-002", command="echo hey", expected="hey")],
        3: [_verify_row("F-001")],
    })
    at_two = review_state.pm_review_verify_template(spec, rounds, round_ordinal=2)
    assert at_two.missing == ("F-001",)
    assert [source for source, _row in at_two.machine_rows] == [2]
    at_three = review_state.pm_review_verify_template(spec, rounds, round_ordinal=3)
    assert at_three.missing == ()


def test_pending_developer_round_is_not_part_of_the_cumulative_view(pd):
    """산출 없는 라운드(자리표시자 빈 양식)는 스캔 대상이 아니다 — 판정이 통째로 터지지 않는다."""
    spec, rounds = _shape_two_findings(pd, {2: [
        _verify_row("F-001"), _verify_row("F-002", command="echo hey", expected="hey"),
    ]})
    seeded = round_rules.Round(
        ordinal=3, role="developer", path=Path("03-developer.md"),
        text="## 구현 보충 (developer · 2026-08-22)\n\n"
             + round_form._render_developer_round_form_body([("F-001", None), ("F-002", None)], None),
        pending=True,
    )
    template = review_state.pm_review_verify_template(spec, [*rounds, seeded])
    assert template.missing == () and template.stale == ()
    assert [source for source, _row in template.machine_rows] == [2, 2]


# ── 소급 파싱 ───────────────────────────────────────────────────────────

def test_pre_change_verify_and_confirmation_bytes_still_parse(pd):
    """I9 소급 파싱 — 이 변경 전 형식의 블록이 바뀐 엔진에서 그대로 판정된다(구 bytes 리터럴)."""
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    legacy_verify = (
        '```pm-review-verify-v1\n'
        '{"version":1,"verifications":[{"id":"F-001","machine_verifiable":true,'
        '"command":"pytest tests/test_x.py -q","expected":"2 passed","before":"1 failed",'
        '"reason":""}]}\n```\n'
    )
    dev2 = _round(
        pd, 2, "developer", "## 구현 보충 (developer · 2026-08-21)\n\n" + legacy_verify,
    )
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")]) + (
        '```pm-review-confirmation-v1\n'
        '{"version":1,"round":2,"confirmations":[{"id":"F-001","status":"resolved",'
        '"command":"pytest tests/test_x.py -q","observed":"2 passed, 218 deselected"}]}\n```\n'
    )
    assert review_state.parse_pm_review_accepted(spec, [r1, dev2]).accepted == ()
# ── T-0808: 빈 양식 자리표시자가 계약을 어기는 값을 유도하지 않는다(왕복 단언) ──────────────

def _naive_placeholder_edit(text: str, token: str, replacement: str) -> str:
    """자리표시자 텍스트(`<...>`)만 그대로 갈아 끼우는 dev 편집을 흉내낸다 — 주변 따옴표 유무는
    건드리지 않는다. T-0808 결함류(기준 1)의 재현/회귀 경로가 정확히 이 방식이다(자리표시자만
    갈아 끼우는 "정상적인 채움 방식")."""
    assert token in text, f"{token!r} 이 없습니다: {text!r}"
    return text.replace(token, replacement, 1)


def _verify_fence_text(pd, finding_ids=("F-001",)) -> str:
    """`render_pm_review_verify_skeleton` 이 실제로 낸 빈 양식의 fence 본문만 뽑는다(조립 문자열이
    아니라 엔진 산출 그대로 — T-0808 검증 근거 요구)."""
    rendered = review_form.render_pm_review_verify_skeleton([(fid, None) for fid in finding_ids])
    return rendered.split(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n", 1)[1].split("\n```", 1)[0]


def _verify_notice_text(pd, rows=(("F-001", None),)) -> str:
    """빈 양식 fence **앞**의 규칙 주석 — 프리필이 덮는 값 자리 밖에 있는 문구다."""
    rendered = review_form.render_pm_review_verify_skeleton(list(rows))
    return rendered.split(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}", 1)[0]


# ── 기준 1 — machine_verifiable 자리는 따옴표 없는 raw placeholder ────────────────────

def test_machine_verifiable_placeholder_is_unquoted_raw_in_the_rendered_skeleton(pd):
    """기준 1 — 빈 양식 렌더가 boolean 자리를 따옴표 없이 낸다."""
    fence = _verify_fence_text(pd)
    assert '"machine_verifiable":<true|false>' in fence
    assert '"machine_verifiable":"<true|false>"' not in fence


@pytest.mark.parametrize("literal,expect", [("true", True), ("false", False)])
def test_machine_verifiable_naive_edit_round_trips_to_a_real_boolean(pd, literal, expect):
    """기준 1 본체(왕복 단언) — 렌더 → 자리표시자만 갈아 끼움(주변 따옴표 없음) → 파싱 성공 →
    boolean 타입(문자열이 아니다)."""
    fence = _verify_fence_text(pd)
    edited = _naive_placeholder_edit(fence, "<true|false>", literal)
    payload = json.loads(edited)  # 자리표시자 하나만 바꿨는데 이미 유효 JSON — 본체 단언.
    assert payload["verifications"][0]["machine_verifiable"] is expect


def test_sensitivity_requoted_placeholder_reproduces_the_original_defect(pd, monkeypatch):
    """민감도(기준 1) — 렌더 직렬화가 raw placeholder 특례를 잃으면(따옴표 되돌림) 실제 작업 묶음에서
    4명 중 3명이 겪은 결함(문자열 `"true"`)이 그대로 재현된다. 위 두 테스트는 이 상태가
    아니라서 통과한다 — 되돌리면 여기서 red. (`_pm_review_render_json` 을 순수 `json.dumps`
    로 되돌려 raw placeholder 특례만 잃게 한다 — 다른 문자열 필드까지 깨는 monkeypatch는
    퇴행을 정확히 재현하지 못한다.)"""
    monkeypatch.setattr(
        review_form, "_pm_review_render_json",
        lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":")),
    )
    fence = _verify_fence_text(pd)
    assert '"machine_verifiable":"<true|false>"' in fence   # 퇴행 재현.
    naive_edit = _naive_placeholder_edit(fence, "<true|false>", "true")
    payload = json.loads(naive_edit)   # 구조는 여전히 유효 JSON이지만 값은 문자열이다.
    assert payload["verifications"][0]["machine_verifiable"] == "true"
    with pytest.raises(review_form.PMReviewError, match="boolean이어야 합니다") as caught:
        review_form._pm_review_parse_verify_row(payload["verifications"][0])
    assert caught.value.code == "malformed"


def test_string_true_is_still_rejected_no_parser_leniency(pd):
    """파서 완화 금지 — `machine_verifiable` 이 문자열 `"true"` 면 빈 양식과 무관하게 항상 거부."""
    row = {
        "id": "F-001", "machine_verifiable": "true", "command": "echo hi",
        "expected": "hi", "before": "bye", "reason": "",
    }
    with pytest.raises(review_form.PMReviewError, match="boolean이어야 합니다") as caught:
        review_form._pm_review_parse_verify_row(row)
    assert caught.value.code == "malformed"


# ── 기준 2 — command placeholder 는 파서 상수를 그대로 소비한다 ──────────────────────

def test_command_placeholder_derives_from_the_parser_command_shape_hint(pd):
    """기준 2 파리티 — command 빈 양식 문구가 파서의 재현 커맨드 안전 경계 문구를 그대로 담는다
    (두 곳 서술 금지). `cd X &&` 대신 절대경로 안내도 실값으로 실린다."""
    fence = _verify_fence_text(pd)
    assert review_form._pm_review_command_shape_hint() in fence
    assert "절대경로" in fence
    assert "cd X &&" in fence


def test_command_placeholder_labels_match_the_single_forbidden_token_constant(pd):
    """기준 2 파리티(전수) — 빈 양식에 나열된 금지 토큰 표기가 검사 상수 하나에서만 나온다."""
    fence = _verify_fence_text(pd)
    for _token, label in review_form._PM_REVIEW_COMMAND_FORBIDDEN_TOKENS:
        assert label in fence


def _parse_row_with_command(pd, command: str):
    """command 만 바꾼 유효 verify 행을 실제 행 파서에 태운다 — 허용 경계 관측 지점."""
    return review_form._pm_review_parse_verify_row(_verify_row("F-001", command=command))


def _assert_command_rejected(pd, command: str) -> None:
    with pytest.raises(review_form.PMReviewError) as caught:
        _parse_row_with_command(pd, command)
    assert caught.value.code == "malformed"
    assert review_form._pm_review_command_shape_hint() in str(caught.value)


def test_sensitivity_forbidden_token_constant_flips_parser_and_render_together(
    pd, monkeypatch,
):
    """민감도(기준 2 본체) — 금지 토큰 상수 하나에 토큰을 넣고 빼면 **파서의 통과/거부**와
    **빈 양식 문구**가 같은 방향으로 함께 뒤집힌다. 검사용 상수와 표시용 상수가 두 벌이면
    한쪽만 뒤집히고 여기서 red 다(허용 경계는 파서로, 문구는 렌더 산출로 각각 관측한다)."""
    baseline = review_form._PM_REVIEW_COMMAND_FORBIDDEN_TOKENS
    added, dropped = "echo:hi", "echo hi;"

    # 기준선 — `:` 은 허용·문구에 없음 / `;` 은 거부·문구에 있음.
    assert _parse_row_with_command(pd, added).command == added
    assert "`:`" not in _verify_fence_text(pd)
    _assert_command_rejected(pd, dropped)
    assert "`;`" in _verify_fence_text(pd)

    # 토큰 추가 → 파서가 거부하고 빈 양식 문구에도 그 토큰이 나타난다.
    monkeypatch.setattr(
        review_form, "_PM_REVIEW_COMMAND_FORBIDDEN_TOKENS", baseline + ((":", "`:`"),),
    )
    _assert_command_rejected(pd, added)
    assert "`:`" in _verify_fence_text(pd)

    # 토큰 제거 → 파서가 통과시키고 빈 양식 문구에서도 그 토큰이 사라진다.
    monkeypatch.setattr(
        review_form, "_PM_REVIEW_COMMAND_FORBIDDEN_TOKENS",
        tuple(pair for pair in baseline if pair[0] != ";"),
    )
    assert _parse_row_with_command(pd, dropped).command == dropped
    assert "`;`" not in _verify_fence_text(pd)


def test_cd_and_shell_join_command_is_still_rejected_absolute_path_form_still_passes(pd):
    """역방향 확인 — `cd X && ...` 는 여전히 거부, 절대경로 단일 커맨드는 여전히 통과(실증
    라운드 T-0782/T-0796/T-0777 이 유도됐던 형태를 재확인)."""
    with pytest.raises(review_form.PMReviewError, match="금지 토큰"):
        review_form._pm_review_assert_verify_command_shape(
            "cd /abs/path && pytest -q", "verify F-001.command",
        )
    review_form._pm_review_assert_verify_command_shape(
        "pytest /abs/path/tests/test_x.py -q", "verify F-001.command",
    )
    with pytest.raises(review_form.PMReviewError, match="금지 토큰"):
        # T-0777 실측 — `python3 -c "...;..."` 는 `cd &&` 를 없애도 `-c` 본문의 `;` 로 거부된다.
        review_form._pm_review_assert_verify_command_shape(
            'python3 -c "a=1;b=2"', "verify F-001.command",
        )


# ── 기준 3 — expected 규칙은 짧은 기계 대조 가능 문자열만 유도한다 ────────────────────

def test_expected_rule_forbids_prose_and_points_to_round_body(pd):
    """기준 3 — 규칙 문구가 '짧은'·'산문 금지'·'라운드 본문' 을 명시해 산문 유도를 막는다.

    문구의 자리는 값 힌트가 아니라 블록 위 주석이다(프리필이 값 4칸을 통째로 덮으므로).
    """
    notice = _verify_notice_text(pd)
    assert "짧은 부분 문자열" in notice
    assert "산문" in notice
    assert "라운드 본문" in notice


def test_verify_skeleton_keeps_the_value_rules_when_rows_are_prefilled(pd):
    """기준 3 보강 — 값 규칙은 프리필 여부와 무관하게 남고, 값 힌트에 두 번 적히지 않는다.

    프리필 행은 값 4칸을 최신 선언으로 통째로 덮는다 — 규칙을 값 자리에 적어 두면 fix 라운드
    (프리필이 있는 유일한 구성)에서 규칙만 사라진다. 규칙의 자리는 블록 위 주석 하나다.
    """
    prefill = {
        "command": "python3 -m pytest tests/test_pm_review_verify.py -q",
        "expected": "1 passed", "before": "1 failed", "reason": "",
    }
    rendered = review_form.render_pm_review_verify_skeleton([("F-001", prefill), ("F-002", None)])
    notice, marker, fence = rendered.partition(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}")
    assert marker, rendered

    # 프리필 행은 선언값 그대로, 미프리필 행은 자리표시자 그대로 — 두 구성이 한 블록에 있다.
    for value in prefill.values():
        if value:
            assert json.dumps(value, ensure_ascii=False) in fence
    assert review_form._CONTRACT_PLACEHOLDER_RE.search(fence), fence

    # 세 규칙(reason 선언 조건 · expected 부분 문자열 계약 · 확인 커맨드 rc 규약)은 주석에만.
    for rule in (
        "reason 은 machine_verifiable=false 일 때만",
        "짧은 부분 문자열",
        "rc 0 이고 expected 가 출력에 포함",
        "`grep -L`/`-c 0` 이 rc 1",
    ):
        assert rule in notice, rule
        assert rule not in fence, f"규칙이 값 힌트에도 남았다(중복): {rule}"


def test_expected_short_literal_round_trips_through_a_real_command_into_the_confirmation_contract(
    pd,
):
    """기준 3 본체(왕복 단언) — 빈 양식대로 짧은 문자열을 채운 verify 행을 실제 커맨드로 실행해
    얻은 observed 가 expected 를 포함하고, 그 값으로 확인 블록을 구성해도 malformed 가 없다
    (`expected ⊆ observed` 계약이 실제로 성립함을 로컬 서브프로세스로 확인 — 외부 발신 없음)."""
    command = python_shell_command("-c", "print('3 passed')")
    fence = _verify_fence_text(pd)
    fence = _naive_placeholder_edit(fence, "<true|false>", "true")
    fence = _fill_verify_field(fence, "command", json.dumps(command))
    fence = _fill_verify_field(fence, "expected", json.dumps("3 passed"))
    fence = _fill_verify_field(fence, "before", json.dumps("2 passed"))
    fence = _fill_verify_field(fence, "reason", json.dumps(""))
    payload = json.loads(fence)
    row_dict = payload["verifications"][0]
    row = review_form._pm_review_parse_verify_row(row_dict)

    proc = subprocess.run(
        row.command, shell=True, capture_output=True, text=True, timeout=10,
    )
    observed = proc.stdout.strip()
    assert row.expected in observed   # expected ⊆ observed 계약 — 왕복의 핵심.

    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    spec = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [row_dict]))
    confirmation_row = {
        "id": "F-001", "status": "resolved", "command": row.command, "observed": observed,
    }
    spec_confirmed = spec + _confirmation_block(pd, 2, [confirmation_row])
    review_accepted = review_state.parse_pm_review_accepted(spec_confirmed, [r1, dev2])   # malformed 없이 성립.
    assert review_accepted.accepted == ()   # resolved 확인이 반영돼 accepted 남은 것이 빠진다.


# ── T-0808: 엔진이 빈 양식으로 채우는 모든 versioned block 빈 양식 — 비문자열 자리 따옴표 placeholder 0 ──

def test_non_string_field_placeholders_are_zero_across_every_seeded_skeleton(pd):
    """전수(클래스 폐쇄) — verify(`machine_verifiable`)·finding(`design_change`)가 엔진이
    빈 양식으로 채우는 빈 양식 전체에서 유일한 비문자열 필드다. 둘 다 실제 타입으로 렌더되고 문자열
    placeholder 로 위장하지 않는다(파싱된 값 단언 — 존재 검사가 아니다). disposition·machine
    confirmation 빈 양식에는 비문자열 필드 placeholder 가 아예 없다(문자열 enum 이거나 렌더
    시점 실값)."""
    # verify: 손대지 않은 빈 양식은 raw placeholder 라 통짜 파싱이 실패한다(문자열로 위장하지
    # 않았다는 증거) — 자리표시자만 갈아 끼우면 실제 bool 이 된다(위 왕복 테스트가 값도 확인).
    with pytest.raises(json.JSONDecodeError):
        json.loads(_verify_fence_text(pd))

    # finding: design_change 는 처음부터 실값(False)이라 빈 양식 자체가 이미 유효 JSON 이고
    # 파싱된 타입이 bool 이다(문자열 "false" 로 위장하지 않았다).
    review_rendered = review_form.render_pm_review_block_skeleton("code-reviewer", ["F-NNN"])
    review_fence = review_rendered.split(f"```{review_form.PM_REVIEW_BLOCK}\n", 1)[1].split(
        "\n```", 1,
    )[0]
    review_payload = json.loads(review_fence)
    assert review_payload["findings"][0]["design_change"] is False
    assert not isinstance(review_payload["findings"][0]["design_change"], str)

    # disposition — 행 필드는 전부 문자열(`PM_REVIEW_DISPOSITION_KEYS`), payload 의
    # reviewer_ordinal/version 은 렌더 시점 실값(정수)이지 placeholder 가 아니다.
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(pd, [_finding("F-001")]))
    disposition_rendered = review_contract.render_pm_review_disposition_template("", [r1])
    disposition_fence = disposition_rendered.split(
        f"```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n", 1,
    )[1].split("\n```", 1)[0]
    disposition_payload = json.loads(disposition_fence)   # 예외 없이 통과.
    assert isinstance(disposition_payload["reviewer_ordinal"], int)
    assert isinstance(disposition_payload["version"], int)

    # machine confirmation — 행 필드는 전부 문자열(`PM_REVIEW_MACHINE_CONFIRMATION_ROW_KEYS`),
    # payload 의 round/version 은 렌더 시점 실값이지 placeholder 가 아니다.
    spec_accepted = _disposition_block(pd, 1, [_decision("F-001", "accepted")])
    dev2 = _round(pd, 2, "developer", _developer_round_text(pd, [_verify_row("F-001")]))
    template = review_state.pm_review_verify_template(spec_accepted, [r1, dev2])
    confirmation_rendered = review_contract.render_pm_review_verify_template(template)
    confirmation_fence = confirmation_rendered.split(
        f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n", 1,
    )[1].split("\n```", 1)[0]
    confirmation_payload = json.loads(confirmation_fence)   # 예외 없이 통과.
    assert isinstance(confirmation_payload["round"], int)
    assert isinstance(confirmation_payload["version"], int)


# ── 구조 스캔 전용 재-인용은 boolean 값 자리 하나에만 걸린다 ─────────────────────────

# 정상 문자열 필드가 담을 수 있는, boolean 자리 placeholder 와 같은 토큰.
_TOKEN_IN_STRING_FIELD = "ok:<true|false>"


def test_placeholder_token_in_another_string_field_passes_accepted_scan_and_row_parser(pd):
    """재-인용 한정 — `expected` 처럼 정상 문자열 필드가 boolean 자리와 같은 토큰을 담아도
    수락한 지적 구조 스캔과 실제 행 파서를 **둘 다** 통과한다. 전역 치환이면 재-인용이 문자열 안에
    따옴표를 밀어 넣어 `pm-review-verify-v1 JSON 파싱 실패` malformed 로 수락한 지적이 죽는다."""
    spec, rounds = _basic_ticket(pd, expected=_TOKEN_IN_STRING_FIELD)
    review_accepted = review_state.parse_pm_review_accepted(spec, rounds)          # 구조 스캔 — malformed 없이 성립.
    assert [finding.id for finding, _disposition in review_accepted.accepted] == ["F-001"]

    row = review_form._pm_review_parse_verify_row(                   # 실제 행 파서 — 값 그대로 통과.
        _verify_row("F-001", expected=_TOKEN_IN_STRING_FIELD),
    )
    assert row.expected == _TOKEN_IN_STRING_FIELD


def test_requote_touches_only_the_machine_verifiable_slot_inside_the_verify_fence(pd):
    """재-인용 범위 — 채워진 라운드는 한 글자도 바뀌지 않고(fence 밖 산문의 같은 토큰 포함),
    손대지 않은 빈 양식에서는 boolean 값 자리만 임시 재-인용되고 다른 필드는 원문 그대로다."""
    filled = _developer_round_text(pd, [_verify_row("F-001", expected=_TOKEN_IN_STRING_FIELD)])
    filled += '\n산문에도 같은 토큰이 있다: "machine_verifiable":<true|false>\n'
    assert review_form._pm_review_requote_verify_placeholder(filled) == filled

    fence = _fill_verify_field(
        _verify_fence_text(pd), "expected", json.dumps(_TOKEN_IN_STRING_FIELD),
    )
    seed = f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n{fence}\n```\n"
    requoted = review_form._pm_review_requote_verify_placeholder(seed)
    payload = json.loads(requoted.split("\n", 1)[1].rsplit("```", 1)[0])
    row = payload["verifications"][0]
    assert row["machine_verifiable"] == "<true|false>"   # 구조 스캔용 임시 재-인용.
    assert row["expected"] == _TOKEN_IN_STRING_FIELD     # 다른 필드는 그대로.


# ── T-0822: 돌려받은 미충전 자리표시자(tombstone) × 빈 양식 라운드 배제 ────────────────────

# 라운드 3 이 다시 선언한 빈틈 요지 — 라운드 2 의 선언과 값으로 구별되게 다른 문구를 쓴다.
CROSS_ROUND3_GAP_SUMMARY = "다음 라운드 수정 방법 대기"


def _cross_invariant_shape(pd, tmp_path):
    """두 불변식이 만나는 **한 구성** — 실 라운드 파일 bytes 를 깔고 엔진이 pending 을 판정한다.

    - 라운드 2(산출): F-001·F-002 를 둘 다 빈틈으로 선언한다.
    - 라운드 3(산출): 빈 양식이 요구한 두 행 중 F-001 은 **자리표시자 그대로** 두고(돌려받은
      미충전 = [[T-0805]] tombstone) F-002 만 다시 빈틈으로 선언한다.
    - 라운드 4: 그 다음 라운드로 예약만 되고 돌려받지 않은 빈 양식(kill 된 위임이 남긴 것)이다 —
      엔진이 실제로 렌더한 빈 양식이라 F-001·F-002 자리표시자를 **둘 다** 싣는다. 이 라운드를
      관측으로 세면 F-002 의 살아 있는 선언까지 지워진다([[T-0813]] 배제가 이겨야 한다).
    """
    r1 = _round(pd, 1, "code-reviewer", _reviewer_round_text(
        pd, [_finding("F-001"), _finding("F-002")],
    ))
    spec = _disposition_block(pd, 1, [
        _decision("F-001", "accepted"), _decision("F-002", "accepted"),
    ])
    r2 = _round(pd, 2, "developer", _developer_round_text(pd, [
        _gap_row(pd, "F-001"), _gap_row(pd, "F-002"),
    ]))
    r3 = _round(pd, 3, "developer", _developer_round_text(pd, [
        _skeleton_row(pd, "F-001"), _gap_row(pd, "F-002", CROSS_ROUND3_GAP_SUMMARY),
    ]))
    r4 = _round(pd, 4, "developer", round_form.render_round_form(
        "developer", _with_design_waiver(spec), today="2026-08-22", rounds=[r1, r2, r3],
    ))
    tickets_dir = tmp_path / "tickets"
    _materialize(pd, spec, [r1, r2, r3, r4], tickets_dir, "T-0822")
    return spec, round_form.load_rounds(tickets_dir, "T-0822", ticket_text=spec)


def _latest_rows(pd, rounds) -> dict[str, tuple[int, str]]:
    """누적 기록을 값으로 읽는다 — ID 별 (선언 라운드 순번, reason)."""
    return {
        finding_id: (source_round, row.reason)
        for finding_id, (source_round, row) in
        review_state._pm_review_latest_verify_rows(rounds).items()
    }


def test_pending_seed_round_and_a_collected_placeholder_hold_both_invariants(pd, tmp_path):
    """[[T-0805]] tombstone 과 [[T-0813]] 빈 양식 배제가 **같은 픽스처에서 동시에** 성립한다.

    각자 파일에서만 green 인 상태가 이 결함을 만들었다([[T-0822]]) — 두 기준이 만나는 구성을
    한 테스트가 값으로 고정한다. 돌려받은 라운드의 미충전 자리표시자는 여전히 앞 선언을 덮고
    (F-001 태만), 돌려받기 전 빈 양식 라운드는 아무 것도 덮지 않는다(F-002 빈틈 보고 생존).
    """
    spec, rounds = _cross_invariant_shape(pd, tmp_path)
    assert [item.pending for item in rounds] == [False, False, False, True]
    # 빈 양식 라운드는 두 ID 의 행을 다 싣는다 — 관측으로 세면 F-002 선언이 지워진다.
    assert [
        finding_id
        for finding_id, _values in round_form._dev_round_form_verify_rows(rounds[3].text)
    ] == ["F-001", "F-002"]

    template = review_state.pm_review_verify_template(spec, rounds)
    # (a) 돌려받은 라운드의 미충전 자리표시자 = tombstone — 앞 라운드의 빈틈 보고를 덮는다.
    assert template.missing == ("F-001",)
    # (b) 돌려받기 전 빈 양식 라운드 = 관측 아님 — 라운드 3 의 빈틈 보고가 최신 선언으로 남는다.
    assert template.gap == (("F-002", 3, CROSS_ROUND3_GAP_SUMMARY),)
    assert template.machine_rows == () and template.stale == ()
    # (c) 빈 양식 라운드의 유무가 판정 산출을 한 글자도 바꾸지 않는다 — 누적 검사 범위·확인 커서 양쪽.
    assert template == review_state.pm_review_verify_template(spec, rounds[:3])
    assert _latest_rows(pd, rounds) == _latest_rows(pd, rounds[:3]) == {
        "F-002": (3, review_form.PM_REVIEW_VERIFY_GAP_REASON),
    }
    review_accepted = review_state.parse_pm_review_accepted(spec, rounds)
    assert review_accepted.confirmation_cursor == (("F-001", 1), ("F-002", 1))
    assert review_accepted == review_state.parse_pm_review_accepted(spec, rounds[:3])


def test_machine_confirmation_cannot_bind_to_a_pending_developer_round(pd, tmp_path):
    """돌려받기 전 라운드를 참조한 기계 확인은 막히고, 진단이 그 라운드의 상태를 그대로 말한다.

    "verify 행 없음"(=dev 태만)으로 진단되면 PM 이 존재하지 않는 산출을 dev 에게 요구한다.
    """
    spec, rounds = _cross_invariant_shape(pd, tmp_path)
    spec_bad = spec + _confirmation_block(pd, 4, [_confirmation_row("F-002")])
    with pytest.raises(review_form.PMReviewError, match="아직 돌려받지 않은 developer 라운드") as caught:
        review_state.parse_pm_review_accepted(spec_bad, rounds)
    assert caught.value.code == "malformed"
