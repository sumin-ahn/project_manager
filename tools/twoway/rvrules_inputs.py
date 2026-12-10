"""pytest 기록 장치: Python 시험이 리뷰 계약·추가 리뷰어 규칙 함수(R4-02)를 부를 때 들어간 인자를 모은다.

`gen_rvrules_cases.py` 가 `-p rvrules_inputs` 로 싣는다(이 폴더가 `PYTHONPATH` 맨 앞). 기록 파일 경로는 환경 변수
`RVRULES_INPUTS_OUT` 이다. `pytest_configure` 에서 저장소 엔진의 대상 함수를 감싸 인자를 처음 본 차례로 하나씩 모으고, 끝에
`{"rows": [[모듈 이름, 함수 이름, {인자 이름: 값}], …], "skipped": {함수: 수}}` 를 JSON 으로 쓴다. 인자 꼴: Round 는
`["round", 순번, 역할, 글, 대기]`, `_RoundView` 는 `["view", 역할, 순번, 글]`, 기계 확인 행은 `["mc", id, status, command,
observed, round]`, 그 밖은 JSON 값. JSON 으로 옮길 수 없는 인자(경로, 받은 판정 묶음 등)가 든 호출은 세기만 한다.
감싼 함수는 원래 함수를 그대로 부른다(시험 결과를 바꾸지 않는다).
"""
import inspect
import json
import os
import sys
from pathlib import Path

OUT_VARIABLE = "RVRULES_INPUTS_OUT"
TOOLS_DIR = str(Path(__file__).resolve().parents[2] / ".project_manager" / "tools")
if TOOLS_DIR not in sys.path:
    sys.path.insert(0, TOOLS_DIR)
from pm_engine.app import round_form  # noqa: E402
from pm_engine.domain import (  # noqa: E402
    review_contract, review_form, review_state, reviewer_budget, reviewer_prompt, reviewer_result, round_rules,
)

TARGETS = {
    review_state: ("next_review_finding_id", "collect_review_finding_ids", "pm_review_verify_template",
                   "pm_verified_resolution_input_problem", "review_resolution_input_problem", "parse_pm_review_accepted"),
    review_contract: ("review_collect_problem", "validate_review_block", "render_pm_review_disposition_template",
                      "_merge_pm_review_confirmation_section", "parse_architect_tests", "_contract_target",
                      "_contract_test_requirement", "_contract_changed_paths", "_pm_review_observed_excerpt",
                      "render_pm_review_confirmation_section"),
    round_form: ("render_round_form", "render_ticket_growth_section_form"),
    reviewer_result: ("parse_verdict", "detect_output_contamination", "_extract_must_fix_items"),
    reviewer_budget: ("_versioned_block_requirement", "_must_fix_count", "_round_has_verdict", "_empty_diff_guidance"),
    reviewer_prompt: ("_select_ticket_body_for_review",),
    round_rules: ("render_round_header", "latest_round_of_role", "previous_round_of_role"),
}
SEEN: dict = {}
SKIPPED: dict = {}


class Skip(Exception):
    """JSON 으로 옮길 수 없는 인자."""


def encode(value):
    if isinstance(value, round_rules.Round):
        return ["round", int(value.ordinal), value.role, value.text, bool(value.pending)]
    if isinstance(value, review_state._RoundView):
        return ["view", value.role, int(value.ordinal), value.text]
    if isinstance(value, review_form.PMReviewMachineConfirmation):
        return ["mc", value.id, value.status, value.command, value.observed, value.round]
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, (list, tuple)):
        return [encode(item) for item in value]
    if isinstance(value, frozenset):
        return sorted(encode(item) for item in value)
    if isinstance(value, dict):
        return {str(key): encode(item) for key, item in value.items()}
    raise Skip


def wrap(module, name, original):
    signature = inspect.signature(original)
    module_name = module.__name__.rsplit(".", 1)[1]

    def wrapper(*args, **kwargs):
        try:
            bound = signature.bind(*args, **kwargs).arguments
            key = json.dumps([module_name, name, {k: encode(v) for k, v in bound.items()}], ensure_ascii=False)
            SEEN.setdefault(key, None)
        except Skip:
            SKIPPED[f"{module_name}.{name}"] = SKIPPED.get(f"{module_name}.{name}", 0) + 1
        return original(*args, **kwargs)
    return wrapper


def pytest_configure(config):
    for module, names in TARGETS.items():
        for name in names:
            setattr(module, name, wrap(module, name, getattr(module, name)))


def pytest_unconfigure(config):
    rows = [json.loads(key) for key in SEEN]
    Path(os.environ[OUT_VARIABLE]).write_text(json.dumps({"rows": rows, "skipped": SKIPPED}, ensure_ascii=False),
                                              encoding="utf-8", newline="\n")
