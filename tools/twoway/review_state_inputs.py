"""pytest 기록 장치: Python 시험이 리뷰 상태 함수를 부를 때 들어간 (명세 글, 라운드 목록)을 모은다.

`gen_review_state_cases.py` 가 `-p review_state_inputs` 로 싣는다(이 폴더가 `PYTHONPATH` 맨 앞). 기록 파일 경로는
환경 변수 `REVIEW_STATE_INPUTS_OUT` 이다. `pytest_configure` 에서 저장소 엔진 `review_state` 의 공개·준공개 함수 10개를
감싸 입력을 처음 본 차례로 하나씩 모으고, 끝에 `[[처음 본 시험 이름, 명세 글, [[순번, 역할, 글, 대기], …]], …]` 를
JSON 으로 쓴다. 감싼 함수는 원래 함수를 그대로 부른다(시험 결과를 바꾸지 않는다).
"""
import inspect
import json
import os
import sys
from pathlib import Path

OUT_VARIABLE = "REVIEW_STATE_INPUTS_OUT"
TOOLS_DIR = str(Path(__file__).resolve().parents[2] / ".project_manager" / "tools")
if TOOLS_DIR not in sys.path:
    sys.path.insert(0, TOOLS_DIR)
from pm_engine.domain import review_state  # noqa: E402

TARGETS = ("parse_pm_review_accepted", "pm_verified_evidence_problem", "review_completion_problem",
           "review_residual", "render_pm_review_summary", "collect_review_finding_declarations",
           "_pm_review_surface_rounds", "pm_verified_resolution_input_problem", "pm_review_verify_template",
           "review_resolution_input_problem")
SEEN: dict = {}


def rounds_key(rounds) -> tuple:
    return tuple((int(item.ordinal), str(item.role), str(item.text), bool(getattr(item, "pending", False)))
                 for item in rounds)


def wrap(original):
    signature = inspect.signature(original)

    def wrapper(*args, **kwargs):
        test = os.environ.get("PYTEST_CURRENT_TEST", "?").split(" ")[0]
        bound = signature.bind(*args, **kwargs).arguments
        # 명세 글을 받지 않는 함수(라운드만)는 빈 명세 글로 센다.
        SEEN.setdefault((bound.get("ticket_text", ""), rounds_key(bound["rounds"])), test)
        return original(*args, **kwargs)
    return wrapper


def pytest_configure(config):
    for name in TARGETS:
        setattr(review_state, name, wrap(getattr(review_state, name)))


def pytest_unconfigure(config):
    rows = [[test, ticket_text, [list(item) for item in rounds]] for (ticket_text, rounds), test in SEEN.items()]
    Path(os.environ[OUT_VARIABLE]).write_text(json.dumps(rows, ensure_ascii=False), encoding="utf-8", newline="\n")
