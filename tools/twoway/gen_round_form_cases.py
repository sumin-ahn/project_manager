"""파이썬 빈 양식 렌더 + `_text_is_pending` 판정을 hex 로 적는다 (Rust `pm-core` 무편집 판정 대조 입력).

사용: python3 tools/twoway/gen_round_form_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/round_form_cases.hex` 다.
"""
import argparse
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "round_form_cases.hex"

# 표준 출력·표준 오류를 UTF-8 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.app import round_form
from pm_engine.domain import round_rules

def header(role):
    return round_rules.render_round_header(role, today="2026-12-08") + "\n\n"

cases = []
rows = [("F-001", {"command": "python3 -m pytest tests/test_x.py -q", "expected": "1 passed", "before": "1 failed", "reason": ""}),
        ("X-002", {"command": "", "expected": "설계 판단 \"따옴표\"", "before": "", "reason": "design-judgment"})]
forms = [
    ("developer", round_form._render_developer_round_form_body((), None)),
    ("developer", round_form._render_developer_round_form_body((), "python3 -m pytest tests/ -q")),
    ("developer", round_form._render_developer_round_form_body(rows, "pytest -q")),
    ("architect", round_form.render_ticket_growth_section_form("architect", "")),
    ("researcher", round_form.render_ticket_growth_section_form("researcher", "")),
    ("code-reviewer", round_form._render_review_round_form_body("code-reviewer", ["F-NNN"], None)),
    ("code-reviewer", round_form._render_review_round_form_body("code-reviewer", ["F-001", "F-003"], "F-004")),
    ("additional-reviewer", round_form._render_review_round_form_body("additional-reviewer", ["X-NNN"], "X-001")),
]
for role, body in forms:
    variants = [body, body.replace("\n", "\r\n"), body.replace("<", "<<", 1),
                body + "\n추가 산출\n", body.replace("## ", "##  ", 1),
                "<!-- pm-review-refused role=code-reviewer -->\n" + body]
    for v in variants:
        text = header(role) + v
        for r in sorted({role, "developer", "architect", "code-reviewer"}):
            cases.append((r, text, round_form._text_is_pending(r, text)))
out = [f"{r}\t{t.encode('utf-8').hex()}\t{int(p)}" for r, t, p in cases]
arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print("cases", len(cases), "pending", sum(p for _, _, p in cases))
