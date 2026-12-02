"""티켓 설계 단계 — `design:` 필드 · `## 설계` 절 · claim 검사 (T-0594).

설계 결함이 코드 리뷰 라운드로 전가되는 클래스를 라이프사이클 앞단에서 차단한다(근거 T-0587 —
티켓 인터페이스가 명세한 입력 가정이 실환경과 어긋난 채 구현으로 전진해 리뷰 12라운드로도 마무리되지 않음).
검증 대상:

  1. **필드 파싱·기본값** — `required`/`done`/`n/a` 3형식 정규화, 필드 부재는
     `n/a`(옛 버전 티켓 하위호환), 형식 위반은 `invalid`(오타로 검사가 조용히 꺼지지 않음).
     발행 기본값은 estimate=large → `required`, 그 외 `n/a`. **면제 값은 폐지됐다** — 설계
     단계를 건너뛰는 값이 남으면 그 티켓만 라운드 순번이 어긋나고 면제가 곧 우회가 된다.
  2. **설계 절 판정** — `_template.md` 뼈대 문장 잔존/절 부재를 `design-pending` 1줄로 요약
     (`_body_lint_issues` 단일 깔때기 편입 · `n/a` 는 뼈대가 남아도 무영향).
  3. **claim 검사 4경로** — required 차단 / done 통과 / n/a 무영향 + 구티켓
     (필드 부재) 하위호환 + invalid 차단(폐지된 면제 값 포함). 차단 시 티켓은 `open/` 에
     그대로 남는다.
  4. **promote 검사** — board-git 활성 홈에서 `design: required` draft 는 승격 거부, 설계 절
     완성 + `design: done` 은 승격.
  5. **lint advisory** — kind `design-pending` 은 `_ADVISORY_LINT_KINDS` 등재라 `--blocking`(pre-push)
     종료코드에 기여하지 않고, 무인자 lint 는 그대로 보고한다.
  6. **출하 파리티** — 루트 `_template.md`·pm-ticket 스킬 카드의 설계 단계 내용이 templates/ 3벌에
     전부 도달했는지(채택자 도달 가드).
  7. **`board.py design` 1급 setter(T-0817)** — 발행 후 `design:` 값 전환 CLI. draft 의
     `design: required` → `done` 전환 후 promote 가 거부(rc=1)에서 통과(rc=0)로 뒤집히는
     e2e(상태 승격이 손편집 없이도 가능함의 핵심 근거)와, 폐지된 면제 값의 거부.

**hermetic 필수**: board.py 의 경로 전역(`REPO`·`TICKETS_DIR`·`TEMPLATE_FILE` 등)은 import 시점에
실 repo 절대경로로 굳는다 — tmp 프로젝트로 monkeypatch 재지정해 실 board 를 읽거나 쓰지 않는다
(test_board_identity.py 의 hermetic 패턴과 같은 방식). board-git e2e 는 실 git + bare remote 를 tmp 에
세우는 test_board_promote_fill_check.py 패턴을 따르고, git 부재 환경에선 skip 한다.
"""
from __future__ import annotations

from pm_engine.app import completion_check
from pm_engine.cli import board_cmd
from pm_engine.cli import board_ticket


from pm_engine.cli import board_round


from pm_engine.cli import board_round
from pm_engine.domain import design_rules
from pm_engine.infra import cluster_store


import argparse
import datetime
import importlib.util
import shutil
import subprocess
from pathlib import Path

import pytest

from conftest import target_repo_board_module, bind_product_cluster, ensure_product_slot
from pm_engine.domain import design_rules, round_rules, ticket_rules
from pm_engine.infra import pm_paths, round_store, ticket_store
from pm_engine.app import body_lint, lint_hooks

from pm_engine.infra import lease_store
from pm_engine.infra import ticket_store
from pm_engine.app import ticket_lint
from pm_engine.cli import board_lint

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
TEMPLATE = REPO / ".project_manager" / "wiki" / "tickets" / "_template.md"
SKILL = REPO / ".claude" / "skills" / "pm-ticket" / "SKILL.md"

# 출하 템플릿 3벌 — 어댑터별 스킬 경로만 다르고 ticket 템플릿 경로는 공통.
_SHIPPED_TICKET_TEMPLATES = tuple(
    REPO / "templates" / target / ".project_manager" / "wiki" / "tickets" / "_template.md"
    for target in ("claude_code", "codex", "opencode"))
_SHIPPED_SKILLS = (
    REPO / "templates" / "claude_code" / ".claude" / "skills" / "pm-ticket" / "SKILL.md",
    REPO / "templates" / "codex" / ".agents" / "skills" / "pm-ticket" / "SKILL.md",
    REPO / "templates" / "opencode" / ".claude" / "skills" / "pm-ticket" / "SKILL.md",
)

requires_git = pytest.mark.skipif(
    shutil.which("git") is None, reason="git 바이너리 부재 — 실 git 통합 케이스 skip.")

_GIT_IDENTITY = {
    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
}


def _load_board():
    spec = importlib.util.spec_from_file_location("board_design_stage", TOOLS / "board.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


board_mod = _load_board()


def _template_section(body: str, heading: str) -> str:
    """실 `_template.md` 본문에서 한 절을 잘라낸다 — 뼈대 문장을 테스트가 복제하지 않게.

    복제하면 템플릿이 바뀔 때 테스트만 옛 문장을 들고 green 으로 남는다(setup-rot)."""
    start = body.index(heading)
    rest = body.find("\n## ", start + len(heading))
    return body[start:] if rest == -1 else body[start:rest + 1]


_TEMPLATE_FM, _TEMPLATE_BODY = ticket_store.load_ticket(TEMPLATE)
# 미충전 설계 절 = 출하 템플릿의 그 절 자체(뼈대 문장 4개 포함).
_DESIGN_SKELETON = _template_section(_TEMPLATE_BODY, design_rules._DESIGN_SECTION)

# 설계 절을 실값으로 채운 판 — 뼈대 문장 0(하위 항목 이름은 유지).
_DESIGN_FILLED = (
    "## 설계\n"
    "- **경계 실측**: `board.py new --design bogus` 실행 → rc=1 · `[중단]` 메시지 확인.\n"
    "- **불변식**: 필드 부재 티켓의 claim 은 어떤 본문에서도 rc=0 이다.\n"
    "- **표면 상한**: 입력은 frontmatter 문자열 하나 — 상태 5종으로 유한.\n"
    "- **테스트 전략**: 4상태 × (절 충전·미충전) 을 claim rc 로 고정.\n\n")


def _body(design_section: str = _DESIGN_FILLED) -> str:
    """5절을 실값으로 채운 자족 본문 + 지정한 설계 절 (placeholder 0)."""
    return (
        "# T-0001 — 실 제목\n\n"
        "## 목표\n티켓 라이프사이클에 설계 단계를 신설한다.\n\n"
        "## 인터페이스\n`design:` frontmatter 필드 + claim 검사.\n\n"
        "## 결정\nestimate=large 만 자동 required · 그 외 n/a.\n\n"
        + design_section +
        "## 완료 조건 (Definition of Done)\n- [ ] 검사 + 단위 테스트\n\n"
        "## 참고\n- 근거 사례 T-0587 부검\n\n"
        "## 메모\n")


# ════════════════════════════════════════════════════════════════════════
# 1. `design:` 값 파싱 + 발행 기본값
# ════════════════════════════════════════════════════════════════════════

@pytest.mark.parametrize("value, expected", [
    ("required", design_rules.DESIGN_REQUIRED),
    ("done", design_rules.DESIGN_DONE),
    ("n/a", design_rules.DESIGN_NA),
    ("  Required  ", design_rules.DESIGN_REQUIRED),   # 공백·대소문자 관대
    ("N/A", design_rules.DESIGN_NA),
])
def test_design_state_normalizes_three_forms(value, expected):
    """3형식(required/done/n/a)이 정규화 상태로 바뀐다."""
    assert design_rules._design_state(value) == expected


@pytest.mark.parametrize("value", [None, "", "   "])
def test_design_state_missing_field_is_na(value):
    """필드 부재·빈값 = `n/a` — 옛 버전 티켓(설계 절도 필드도 없음) 하위호환(마이그레이션 불요)."""
    assert design_rules._design_state(value) == design_rules.DESIGN_NA


@pytest.mark.parametrize(
    "value",
    ["requried", "todo", "true", "waived", "waived:   ", "waived: 리뷰 상한 초과"],
)
def test_design_state_rejects_unrecognized_value(value):
    """형식 위반은 `n/a` 로 삼키지 않고 invalid — 오타 하나로 검사가 조용히 꺼지지 않는다.

    폐지된 면제 값(사유가 있든 없든)도 같은 경우다 — 남은 값이 조용히 통과하지 않는다."""
    assert design_rules._design_state(value) == design_rules.DESIGN_INVALID


@pytest.mark.parametrize("estimate, expected", [
    ("large", design_rules.DESIGN_REQUIRED),
    ("medium", design_rules.DESIGN_NA),
    ("small", design_rules.DESIGN_NA),
    (None, design_rules.DESIGN_NA),
])
def test_resolve_design_defaults_by_estimate(estimate, expected):
    """발행 기본값: estimate=large → required · 그 외 n/a (전 티켓 강제 아님)."""
    assert design_rules._resolve_design(None, estimate) == expected


@pytest.mark.parametrize("explicit", ["required", "n/a", "done"])
def test_resolve_design_honors_explicit_override(explicit):
    """PM 이 발행 시 명시 지정하면 estimate 유도를 덮는다(small 에도 required 지정 가능)."""
    assert design_rules._resolve_design(explicit, "small") == explicit


def test_validate_design_rejects_bad_value_and_accepts_forms():
    """`--design` 입력 sanity — 위반은 사유 문자열, 3형식은 None(`_validate_prefix` 와 같은 방식)."""
    assert design_rules._validate_design("bogus")
    assert "bogus" in design_rules._validate_design("bogus")
    for ok in ("required", "done", "n/a"):
        assert design_rules._validate_design(ok) is None


def test_validate_design_rejects_the_abolished_exemption_value():
    """폐지된 면제 값은 입력 자리에서 거부된다 — 파일에 박히기 전에 막는다."""
    reason = design_rules._validate_design("waived: 리뷰 상한 초과")
    assert reason and "waived" in reason


# ════════════════════════════════════════════════════════════════════════
# 2. 설계 절 판정 (`_design_issues` — claim/promote/lint 단일 깔때기)
# ════════════════════════════════════════════════════════════════════════

def test_design_placeholder_tokens_live_in_shipped_template():
    """탐지 토큰이 실제 `_template.md` 설계 절에 리터럴로 존재한다 (setup-rot·drift 가드).

    템플릿 문장만 고치고 토큰을 안 고치면 뼈대가 영영 안 잡혀 검사가 dead 가 된다."""
    for token in design_rules._DESIGN_PLACEHOLDERS:
        assert token in _DESIGN_SKELETON, (
            f"설계 뼈대 토큰 {token!r} 이 출하 템플릿에 없음 — 탐지 dead-token.")
    assert len(design_rules._DESIGN_PLACEHOLDERS) == len(design_rules._DESIGN_PLACEHOLDER_LABELS), \
        "토큰과 항목 이름의 개수가 어긋남 — 경고 메시지가 항목을 잘못 지목한다."


@pytest.mark.parametrize("token", design_rules._DESIGN_PLACEHOLDERS)
def test_each_design_placeholder_is_detected(token):
    """뼈대 토큰 하나만 **설계 절에** 남아도 개별 탐지된다 (sensitivity — 검사 누락 방지)."""
    body = _body(_DESIGN_FILLED + f"- 잔존 뼈대: {token}\n\n")
    issues = design_rules._design_issues("T-0001", body, design_rules.DESIGN_DONE)
    assert issues, f"설계 뼈대 토큰 {token!r} 이 탐지되지 않음 — sensitivity 갭."


@pytest.mark.parametrize("token", design_rules._DESIGN_PLACEHOLDERS)
def test_placeholder_quoted_outside_the_design_section_is_not_a_gap(token):
    """설계 절 **밖**(메모·인터페이스)의 뼈대 문장 인용은 미충전이 아니다 — 오탐 0 (T-0600).

    설계 단계 자체를 다루는 후속 티켓은 본문에서 뼈대 문장을 인용한다. 본문 전체를 스캔하면
    그 인용만으로 "설계 절 미충전" 경고가 뜨고, 채운 티켓이 영영 green 이 되지 않는다.
    """
    body = _body() + f"\n메모: 뼈대 문장 '{token}' 을 인용해 설명한다.\n"
    assert design_rules._design_issues("T-0001", body, design_rules.DESIGN_DONE) == []


def test_required_with_unfilled_section_is_flagged():
    """`design: required` + 뼈대 잔존 → 미충전 항목을 지목한 1건."""
    issues = design_rules._design_issues("T-0001", _body(_DESIGN_SKELETON),
                                      design_rules.DESIGN_REQUIRED)
    assert len(issues) == 1
    _tid, kind, detail = issues[0]
    assert kind == "design-pending"
    for label in design_rules._DESIGN_PLACEHOLDER_LABELS:
        assert label in detail, f"미충전 항목 {label!r} 이 경고에 안 실림."


def test_required_with_filled_section_still_needs_promotion():
    """설계 절을 다 채워도 `required` 인 한 1건 — `done` 승격(사람 판정)이 남았다."""
    issues = design_rules._design_issues("T-0001", _body(), design_rules.DESIGN_REQUIRED)
    assert len(issues) == 1
    assert design_rules.DESIGN_DONE in issues[0][2], "승격 안내가 경고에 없음."


def test_done_with_filled_section_is_clean():
    """설계 절 완성 + `done` → 0건(검사 통과)."""
    assert design_rules._design_issues("T-0001", _body(), design_rules.DESIGN_DONE) == []


def test_done_with_missing_section_is_flagged():
    """`done` 인데 `## 설계` 절 자체가 없으면 필드값과 절 내용이 어긋난 상태 → 1건.

    엔진이 보는 건 필드값과 절 존재뿐이므로, 절 없는 `done` 은 자기모순으로 잡는다."""
    body = _body("")
    assert design_rules._DESIGN_SECTION not in body
    issues = design_rules._design_issues("T-0001", body, design_rules.DESIGN_DONE)
    assert len(issues) == 1
    assert design_rules._DESIGN_SECTION in issues[0][2]


@pytest.mark.parametrize("design", [None, "n/a"])
def test_na_ignores_design_section(design):
    """`n/a`·필드 부재는 설계 절이 뼈대여도 0건 — 설계 오버헤드 역류 차단."""
    assert design_rules._design_issues("T-0001", _body(_DESIGN_SKELETON), design) == []


def test_invalid_value_is_flagged_once():
    """형식 위반 값은 설계 절과 무관하게 1건(값 자체를 고치라는 안내)."""
    issues = design_rules._design_issues("T-0001", _body(), "requried")
    assert len(issues) == 1 and "requried" in issues[0][2]


def test_design_issue_is_single_line_at_most():
    """어떤 조합에서도 최대 1건 — 전역 lint 의 '경고 1줄' 보장."""
    for design in (None, "n/a", "waived: x", "required", "done", "bogus"):  # noqa: E501 — 폐지 값 포함
        for section in (_DESIGN_SKELETON, _DESIGN_FILLED, ""):
            assert len(design_rules._design_issues("T-0001", _body(section), design)) <= 1


# ── `_body_lint_issues` 편입 (기존 공용 함수 재사용·레거시 호출 무변경) ────────────────

def test_body_lint_issues_without_design_arg_is_legacy_clean():
    """`design` 인자를 안 넘기는 기존 호출은 설계 판정 없이 기존 검사만 받는다(무변경)."""
    assert body_lint._body_lint_issues(pm_paths.home_at(board_mod.REPO), "T-0001", _body(_DESIGN_SKELETON)) == []


def test_body_lint_issues_folds_design_verdict():
    """설계 판정이 같은 깔때기(`_body_lint_issues`)로 흘러 authoring 검사가 재사용한다."""
    issues = body_lint._body_lint_issues(pm_paths.home_at(board_mod.REPO), "T-0001", _body(_DESIGN_SKELETON),
                                         strict_sections=True,
                                         design=design_rules.DESIGN_REQUIRED)
    assert [k for _t, k, _d in issues] == ["design-pending"]


# ════════════════════════════════════════════════════════════════════════
# hermetic board fixture — cmd_new / cmd_claim / lint 경로
# ════════════════════════════════════════════════════════════════════════

def _make_project(root: Path) -> None:
    """tickets 레이아웃 + **실 출하 템플릿** (기본값·설계 절이 실제 배포본과 같은 걸 보증)."""
    tickets = root / ".project_manager" / "wiki" / "tickets"
    for status in ("open", "claimed", "blocked", "done"):
        (tickets / status).mkdir(parents=True, exist_ok=True)
    (tickets / "_template.md").write_text(
        TEMPLATE.read_text(encoding="utf-8"), encoding="utf-8")


@pytest.fixture
def board(tmp_path, monkeypatch):
    """fresh board 모듈 + IO 전역을 tmp 프로젝트로 재지정한 hermetic 인스턴스."""
    proj = tmp_path / "proj"
    _make_project(proj)
    mod = _load_board()
    pm = proj / ".project_manager"
    wiki = pm / "wiki"
    overrides = {
        "REPO": proj,


    }
    for name, val in overrides.items():
        monkeypatch.setattr(mod, name, val)
    (pm / ".local").mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(lease_store, "_git_config_email", lambda _home: None)
    # 귀속 쓰기(new·claim)는 `--task` 와 그 task 가 보유한 제품 폴더가 필요하다(T-0962) — 실행
    # 환경 세션 값이 새지 않게 env 를 비우고 이 파일의 task 폴더를 준비한다.
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    (pm / "local.conf").write_text("identity.user=tester\n", encoding="utf-8")
    ensure_product_slot(mod, task=_TASK)
    return mod


_TASK = "pm-1"


def _new_args(estimate="small", design=None):
    return argparse.Namespace(title="t", touches=None, depends=None, tag=None,
                              estimate=estimate, design=design, prefix=None,
                              user=None, task=_TASK)


def _claim_args(tid="T-0001"):
    return argparse.Namespace(id=tid, user=None, task=_TASK)


def _seed_open(board, *, design, body=None, tid="T-0001", estimate=None):
    """open/ 에 티켓 하나를 심는다 — `design` 이 None 이면 **필드 자체를 안 쓴다**(구티켓)."""
    fm = {"id": tid, "title": "seed", "status": "open",
          "claimed_by": None, "depends_on": []}
    if design is not None:
        fm["design"] = design
    if estimate is not None:
        fm["estimate"] = estimate
    path = pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / f"{tid}-seed.md"
    ticket_store.dump_ticket(path, fm, body if body is not None else _body())
    return path


# ── cmd_new 발행 기본값 ──────────────────────────────────────────────────

def test_cmd_new_large_ticket_defaults_to_design_required(board):
    """estimate=large 발행은 `design: required` 로 박힌다(자동 추론은 이 경우 하나뿐)."""
    assert board_ticket.cmd_new(pm_paths.home_at(board.REPO), _new_args(estimate="large")) == 0
    fm, _ = ticket_store.load_ticket(list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-0001-*.md"))[0])
    assert fm["design"] == design_rules.DESIGN_REQUIRED


@pytest.mark.parametrize("estimate", ["small", "medium"])
def test_cmd_new_small_medium_default_to_na(board, estimate):
    """small/medium 은 `n/a` — 설계 오버헤드가 전 티켓 비용이 되지 않는다."""
    assert board_ticket.cmd_new(pm_paths.home_at(board.REPO), _new_args(estimate=estimate)) == 0
    fm, _ = ticket_store.load_ticket(list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-0001-*.md"))[0])
    assert fm["design"] == design_rules.DESIGN_NA


def test_cmd_new_honors_explicit_design(board):
    """`--design required` 명시가 estimate 유도를 덮는다."""
    assert board_ticket.cmd_new(pm_paths.home_at(board.REPO), _new_args(estimate="small", design="required")) == 0
    fm, _ = ticket_store.load_ticket(list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-0001-*.md"))[0])
    assert fm["design"] == design_rules.DESIGN_REQUIRED


def test_cmd_new_rejects_invalid_design_before_writing(board, capsys):
    """형식 위반 `--design` 은 발행 시점에 fail-loud — 티켓 파일이 생기지 않는다."""
    assert board_ticket.cmd_new(pm_paths.home_at(board.REPO), _new_args(design="requried")) == 1
    assert "[중단]" in capsys.readouterr().err
    assert not list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-*.md"))


def test_cmd_new_body_includes_design_section(board):
    """발행 본문에 `## 설계` 절이 실린다(템플릿 절이 티켓으로 흐른다)."""
    assert board_ticket.cmd_new(pm_paths.home_at(board.REPO), _new_args()) == 0
    _fm, body = ticket_store.load_ticket(
        list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-0001-*.md"))[0])
    assert design_rules._DESIGN_SECTION in body


# ── claim 검사 4경로 + 하위호환 ────────────────────────────────────────

def test_claim_blocked_when_design_required_and_section_unfilled(board, capsys):
    """① required + 설계 절 미충전 → rc=1 · 티켓은 open/ 에 남는다."""
    _seed_open(board, design="required", body=_body(_DESIGN_SKELETON))
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1
    err = capsys.readouterr().err
    assert "설계 단계 미완" in err and "경계 실측" in err
    assert list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-0001-*.md")), \
        "차단됐는데 티켓이 open/ 을 떠남."
    assert not list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed").glob("T-0001-*.md"))


def test_claim_blocked_when_required_even_with_filled_section(board):
    """required 는 설계 절을 다 채워도 차단 — `done` 승격(설계 검토 종료 선언)이 남았다."""
    _seed_open(board, design="required")
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1


def test_claim_passes_when_design_done(board):
    """② `design: done` + 설계 절 완성 → 통과."""
    _seed_open(board, design="done")
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 0
    assert list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed").glob("T-0001-*.md"))


def test_claim_blocked_when_done_but_section_unfilled(board):
    """`done` 인데 설계 절이 뼈대면 차단 — 필드값과 절 내용의 어긋남(엔진이 보는 두 기준)."""
    _seed_open(board, design="done", body=_body(_DESIGN_SKELETON))
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1


def test_claim_blocked_when_design_uses_the_abolished_exemption(board):
    """③ 폐지된 면제 값은 통과가 아니라 **차단**이다 — 남은 값이 검사를 조용히 열지 않는다."""
    _seed_open(board, design="waived: 표면 없음", body=_body(_DESIGN_SKELETON))
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1
    assert list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-0001-*.md"))


def test_claim_unaffected_when_design_na(board):
    """④ `n/a` → 무영향 (설계 절 뼈대여도 통과)."""
    _seed_open(board, design="n/a", body=_body(_DESIGN_SKELETON))
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 0


def test_claim_legacy_ticket_without_design_field_passes(board):
    """옛 버전 티켓(필드 부재 · 설계 절 부재)은 무영향 — 마이그레이션 불요."""
    _seed_open(board, design=None, body="# T-0001 — 구티켓\n\n## 목표\n옛 본문.\n")
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 0
    assert list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed").glob("T-0001-*.md"))


def test_claim_blocked_on_invalid_design_value(board, capsys):
    """형식 위반 값은 claim 에서 fail-loud — 오타로 검사가 조용히 꺼지지 않는다."""
    _seed_open(board, design="requried")
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1
    assert "인식 불가" in capsys.readouterr().err


def test_claim_check_runs_after_dependency_check(board):
    """설계 검사가 의존성 거부를 덮지 않는다 — 미완 의존은 여전히 의존성 사유로 거부."""
    _seed_open(board, design="done", tid="T-0002")
    fm = {"id": "T-0001", "title": "seed", "status": "open", "claimed_by": None,
          "depends_on": ["T-0002"], "design": "required"}
    ticket_store.dump_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md", fm,
                      _body(_DESIGN_SKELETON))
    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1


# ── lint advisory ───────────────────────────────────────────────────────

def test_design_pending_is_advisory_kind():
    """`design-pending` 은 advisory 등재 — pre-push 검사(`lint --blocking`)를 막지 않는다."""
    assert "design-pending" in board_lint._ADVISORY_LINT_KINDS


def test_lint_bodies_emits_single_design_advisory(board):
    """open 티켓이 `design: required` + 뼈대면 경고 1줄(kind=design-pending)."""
    _seed_open(board, design="required", body=_body(_DESIGN_SKELETON))
    issues = body_lint.lint_bodies(pm_paths.home_at(board.REPO))
    assert [(tid, kind) for tid, kind, _d in issues] == [("T-0001", "design-pending")]


def test_lint_bodies_silent_for_na_ticket(board):
    """`n/a` 티켓은 설계 절 뼈대가 남아도 lint 가 조용하다(오탐 0)."""
    _seed_open(board, design="n/a", body=_body(_DESIGN_SKELETON))
    assert body_lint.lint_bodies(pm_paths.home_at(board.REPO)) == []


def test_cmd_lint_blocking_does_not_block_on_design_pending(board, monkeypatch):
    """`--blocking` 은 design-pending 만 있으면 rc=0(never-block), 무인자 lint 는 보고(rc=1).

    남의 설계-중 티켓이 내 push 를 막지 않아야 한다 — 차단은 claim 검사가 한다."""
    monkeypatch.setattr(ticket_lint, "lint_tickets",
                        lambda _home: [("T-0001", "design-pending", "설계 절 미충전")])
    monkeypatch.setattr(lint_hooks, "_run_lint_hooks", lambda home: [])
    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=True)) == 0
    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=False)) == 1


# ════════════════════════════════════════════════════════════════════════
# estimate 사후 교정 재유도 advisory (T-0601 ③)
# ════════════════════════════════════════════════════════════════════════
# 자동 `required` 판정은 **발행 시점 1회**뿐이라, medium 으로 발행한 뒤 large 로 교정한 티켓에는
# 설계 검사가 영영 안 붙는다(이 묶음 실경로 2회). 올릴지 면제할지는 사람 판정이므로 엔진은
# 재유도 1줄만 낸다(never-block).


def test_design_estimate_is_advisory_kind():
    """`design-estimate` 는 advisory 등재 — pre-push 검사를 막지 않는다."""
    assert "design-estimate" in board_lint._ADVISORY_LINT_KINDS


def test_large_estimate_with_na_design_is_readvised():
    """`estimate=large ∧ design: n/a` → 1줄 (두 값과 두 출구를 모두 안내한다)."""
    issues = design_rules._design_estimate_advisory("T-0601", "large", "n/a")
    assert len(issues) == 1
    tid, kind, detail = issues[0]
    assert (tid, kind) == ("T-0601", "design-estimate")
    assert "large" in detail and "required" in detail


def test_missing_design_field_counts_as_na(board_estimate="large"):
    """필드 부재도 `n/a` 다 — 옛 버전 티켓을 large 로 교정한 경우가 실경로다."""
    assert len(design_rules._design_estimate_advisory("T-0601", board_estimate, None)) == 1


@pytest.mark.parametrize("estimate, design", [
    ("small", "n/a"),                    # 자동 required 대상이 아니다
    ("medium", None),                    # 같은 기준
    (None, "n/a"),                       # estimate 미선언
    ("", "n/a"),
    ("large", "required"),               # 이미 설계 대상 — design-pending 이 소유
    ("large", "done"),
    ("large", "requried"),               # invalid — 값 자체 안내는 다른 깔때기가 낸다
    ("LARGE", "required"),
])
def test_readvisory_stays_silent_outside_its_scope(estimate, design):
    """이 advisory 가 보는 건 '비대상으로 남아 있는가' 하나 — 그 밖은 전부 0건(오탐 0)."""
    assert design_rules._design_estimate_advisory("T-0601", estimate, design) == []


def test_lint_bodies_emits_the_estimate_readvisory(board):
    """사후 교정된 티켓(large + n/a)을 전역 lint 가 1줄로 보고한다."""
    _seed_open(board, design="n/a", estimate="large")
    assert [(tid, kind) for tid, kind, _d in body_lint.lint_bodies(pm_paths.home_at(board.REPO))] == [
        ("T-0001", "design-estimate")]


def test_lint_bodies_silent_for_a_large_ticket_already_on_the_design_track(board):
    """large 인데 이미 `done` 이면 재유도가 없다 — 정상 경로 무영향."""
    _seed_open(board, design="done", estimate="large")
    assert body_lint.lint_bodies(pm_paths.home_at(board.REPO)) == []


def test_cmd_lint_blocking_does_not_block_on_design_estimate(board, monkeypatch):
    """`--blocking` 은 design-estimate 만 있으면 rc=0(never-block), 무인자 lint 는 보고(rc=1)."""
    monkeypatch.setattr(ticket_lint, "lint_tickets",
                        lambda _home: [("T-0001", "design-estimate", "estimate=large 인데 n/a")])
    monkeypatch.setattr(lint_hooks, "_run_lint_hooks", lambda home: [])
    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=True)) == 0
    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=False)) == 1


# ════════════════════════════════════════════════════════════════════════
# 설계 절 **존재** 판정 앵커화 (T-0601 ⑫)
# ════════════════════════════════════════════════════════════════════════
# 충전 판정(T-0594)은 이미 펜스 선-strip + 절 슬라이스로 판정한다. 존재 판정도 같은 규율이어야
# `## 설계` 라는 짧은 이름이 다른 절(`## 설계 검토 이력`)이나 인용으로 성립하지 않는다.


def test_prose_heading_prefix_is_not_the_design_section():
    """`## 설계 검토 이력` 같은 **다른 절**이 설계 절로 잡히지 않는다 (접두 일치 우회 폐쇄).

    잡히면 그 절 안에 뼈대 문장이 없다는 이유로 `design: done` 이 그냥 통과한다."""
    body = _body("## 설계 검토 이력\n- 2026-08-09 PM 이 구두로 확인했다.\n\n")
    assert design_rules._design_section_gaps(body) == [
        f"{design_rules._DESIGN_SECTION} 절 부재"]
    assert len(design_rules._design_issues("T-0601", body, design_rules.DESIGN_DONE)) == 1


def test_fenced_design_heading_is_not_the_design_section():
    """펜스 안에 인용된 `## 설계` 도 절이 아니다 (선-strip 규율이 존재 판정에도 적용)."""
    body = _body("## 참고 인용\n```md\n## 설계\n- **불변식**: 예시다.\n```\n\n")
    assert design_rules._design_section_gaps(body) == [
        f"{design_rules._DESIGN_SECTION} 절 부재"]


def test_exact_heading_line_is_the_design_section():
    """줄 전체가 `## 설계`(후행 공백 허용)면 그 절이다 — 정상 티켓 무영향."""
    assert design_rules._design_section_gaps(_body()) == []
    assert design_rules._design_section_gaps(
        _body(_DESIGN_FILLED.replace("## 설계\n", "## 설계   \n", 1))) == []


@pytest.mark.parametrize("heading", [
    "## 설계 (DRAFT — 리뷰 전)",      # 실재 표기 — 같은 절에 상태를 병기한다
    "## 설계 (T-0594)",
    "## 설계(초안)",
])
def test_parenthesized_subtitle_is_still_the_design_section(heading):
    """괄호 부제가 붙은 헤딩은 그 절이다 — 존재 판정 강화가 실 사용례를 오차단하면 안 된다.

    괄호 없이 이어지는 말(`## 설계 검토 이력`)은 다른 절 제목이라 여전히 차단된다."""
    assert design_rules._design_section_gaps(
        _body(_DESIGN_FILLED.replace("## 설계\n", f"{heading}\n", 1))) == []


def test_subtitled_headings_are_sliced_by_the_same_rule():
    """부제가 붙는 절(`## 완료 조건 (Definition of Done)`)도 같은 규칙으로 잡힌다(괄호 부제 허용).

    존재 판정 강화가 DoD 슬라이서를 함께 조여 실 템플릿의 DoD 가 통째로 안 보이면 안 된다."""
    body = _body()
    assert completion_check._dod_section_texts(body)
    assert completion_check._dod_open_items(body), "DoD 미체크 항목을 못 봤다 — 슬라이서 회귀"


# ════════════════════════════════════════════════════════════════════════
# 설계 절 **실질** 검사 — 4항목의 존재 + 값 (T-0602 ⑤)
# ════════════════════════════════════════════════════════════════════════
# codex R2 지적: placeholder 문자열이 없다는 이유로 **빈 `## 설계` 절**이나 임의 산문 한 줄짜리
# 절도 `design: done` 을 통과했다 — 뼈대를 지우는 것만으로 claim 검사가 열린다. 항목 이름은
# `_DESIGN_PLACEHOLDER_LABELS` 단일 진실을 재사용하고, 값이 실제로 있는지까지 본다.

_DESIGN_LABELS = design_rules._DESIGN_PLACEHOLDER_LABELS


@pytest.mark.parametrize("section, reason", [
    ("## 설계\n\n", "빈 절"),
    ("## 설계\n설계는 리뷰에서 구두로 합의했다.\n\n", "라벨 없는 산문"),
    ("## 설계\n- 뼈대를 지웠다.\n- 항목 이름도 없다.\n\n", "라벨 없는 불릿"),
])
def test_emptied_design_section_no_longer_passes(section, reason):
    """재현: 뼈대를 **삭제한** 설계 절 — placeholder 0 이지만 4항목 전부 미충전으로 잡힌다."""
    gaps = design_rules._design_section_gaps(_body(section))

    assert gaps == [f"{label} 항목 부재" for label in _DESIGN_LABELS], (
        f"{reason} 절이 통과함(뼈대 삭제 우회): {gaps}")
    issues = design_rules._design_issues("T-0602", _body(section), design_rules.DESIGN_DONE)
    assert len(issues) == 1 and "미충전" in issues[0][2]


def test_declared_item_without_a_value_is_a_gap():
    """라벨만 남기고 값을 비운 항목도 미충전이다 (형식만 흉내낸 통과 차단)."""
    section = (
        "## 설계\n"
        "- **경계 실측**: `board.py lint` 실행 → rc=0 확인.\n"
        "- **불변식**:\n"
        "- **표면 상한**: 입력은 frontmatter 문자열 하나 — 유한.\n"
        "- **테스트 전략**:   \n\n"
    )

    assert design_rules._design_section_gaps(_body(section)) == [
        "불변식 값 없음", "테스트 전략 값 없음"]


def test_value_written_as_sub_bullets_is_not_an_empty_value():
    """값을 하위 불릿으로 적은 실 표기는 '값 없음'이 아니다 (오탐 0 — 다음 항목 줄까지가 값)."""
    section = (
        "## 설계\n"
        "- **경계 실측**: 실행 로그로 확인.\n"
        "- **불변식**:\n"
        "  - 어떤 입력에도 rc 는 0 또는 1 이다.\n"
        "- **표면 상한**: 상태 5종으로 유한.\n"
        "- **테스트 전략**:\n"
        "  - 경계값 3종 · 실패 경로 1종.\n\n"
    )

    assert design_rules._design_section_gaps(_body(section)) == []


def test_missing_one_item_names_exactly_that_item():
    """항목 하나만 지우면 그 항목만 지목한다 (경고가 무엇이 비었는지 말한다)."""
    section = _DESIGN_FILLED.replace(
        "- **표면 상한**: 입력은 frontmatter 문자열 하나 — 상태 5종으로 유한.\n", "")

    assert design_rules._design_section_gaps(_body(section)) == ["표면 상한 항목 부재"]


def test_skeleton_still_reports_one_gap_per_item():
    """뼈대 남음 판정은 종전대로다 — 항목마다 판정 1건(부재/값 없음과 중복 보고하지 않는다)."""
    gaps = design_rules._design_section_gaps(_body(_DESIGN_SKELETON))

    assert gaps == list(_DESIGN_LABELS), f"뼈대 절 판정이 항목당 1건이 아니다: {gaps}"


def test_filled_section_stays_clean_and_claimable():
    """정상 경로 무변경 — 4항목을 실값으로 채운 절은 `design: done` 으로 0건이다."""
    assert design_rules._design_section_gaps(_body()) == []
    assert design_rules._design_issues("T-0602", _body(), design_rules.DESIGN_DONE) == []


@pytest.mark.parametrize("bullet", ["-", "*", "+"])
def test_item_detection_accepts_all_bullet_markers(bullet):
    """불릿 세 종과 굵게 표기 유무는 항목 인식에 영향을 주지 않는다 (표기 차이를 받아들임)."""
    lines = "\n".join(
        f"{bullet} {label}: 실값 {index}." for index, label in enumerate(_DESIGN_LABELS, 1))

    assert design_rules._design_section_gaps(_body(f"## 설계\n{lines}\n\n")) == []


def test_claim_blocked_when_done_but_design_section_is_emptied(board, capsys):
    """claim 검사 e2e — 뼈대를 지운 빈 설계 절 + `design: done` 은 여전히 차단된다 (DoD)."""
    _seed_open(board, design=design_rules.DESIGN_DONE, body=_body("## 설계\n\n"))

    assert board_ticket.cmd_claim(pm_paths.home_at(board.REPO), _claim_args()) == 1
    err = capsys.readouterr().err
    assert "설계 단계 미완" in err and "항목 부재" in err
    assert list((pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open").glob("T-*.md")), "차단됐는데 티켓이 open/ 을 떠남"


# ════════════════════════════════════════════════════════════════════════
# promote 검사 (board-git 활성 홈 e2e)
# ════════════════════════════════════════════════════════════════════════

def _git(argv, cwd):
    return subprocess.run(["git", *argv], cwd=str(cwd), capture_output=True,
                          text=True, encoding="utf-8", errors="replace", check=False)


@pytest.fixture
def board_git(tmp_path, monkeypatch):
    """board 가 별도 git(공유 구성)인 hermetic 홈 — draft 격리·promote 검사가 작동한다."""
    mod = _load_board()
    target_repo_board_module(mod, tmp_path, monkeypatch)
    for key, val in _GIT_IDENTITY.items():
        monkeypatch.setenv(key, val)
    board = tmp_path / ".project_manager" / "board"
    for status in ("open", "claimed", "blocked", "done"):
        (board / "tickets" / status).mkdir(parents=True, exist_ok=True)
    (board / "tickets" / "_template.md").write_text(
        TEMPLATE.read_text(encoding="utf-8"), encoding="utf-8")
    bare = tmp_path / "bare"
    steps = (
        (["init", "--bare", "-q", "-b", "main", str(bare)], tmp_path),
        (["init", "-q", "-b", "main"], board),
        (["remote", "add", "origin", str(bare)], board),
        (["add", "-A"], board),
        (["commit", "-qm", "board init"], board),
        (["push", "-q", "-u", "origin", "main"], board),
    )
    for argv, cwd in steps:
        r = _git(argv, cwd)
        assert r.returncode == 0, f"board-git setup 실패: git {argv} → {r.stderr}"
    mod._board_dir = board
    ensure_product_slot(mod, task=_TASK)
    return mod


def _draft_path(board_dir: Path) -> Path:
    return list((board_dir / "tickets" / ".drafts").glob("T-*-*.md"))[0]


@requires_git
def test_promote_rejects_design_required_with_unfilled_section(board_git, capsys):
    """`design: required` draft 의 설계 절 미충전은 promote 에서 거부(rc=1)·`.drafts/` 잔류."""
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="large")) == 0
    draft = _draft_path(board_dir)
    fm, _ = ticket_store.load_ticket(draft)
    assert fm["design"] == design_rules.DESIGN_REQUIRED
    ticket_store.dump_ticket(draft, fm, _body(_DESIGN_SKELETON))   # 5절은 채우고 설계만 뼈대

    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=fm["id"])) == 1
    assert "design-pending" in capsys.readouterr().err
    assert list((board_dir / "tickets" / ".drafts").glob("T-*-*.md")), \
        "거부된 draft 는 .drafts/ 에 남아야 한다."
    assert not list((board_dir / "tickets" / "open").glob("T-*-*.md"))


@requires_git
def test_promote_rejects_design_required_even_when_section_is_filled(board_git, capsys):
    """설계 절을 다 채워도 `design: required` 면 promote 가 거부한다 (엄격 promote).

    claim 검사와 같은 판정이 승격 자리에도 걸린다 — **설계 검토 완료(`done`)가
    open 진입 조건**이라, 절만 채우고 검토 없이 공유 보드에 올리는 경로를 막는다. 미충전
    케이스만 있으면 "채우면 통과"로 오독되므로 충전 케이스를 따로 못박는다(T-0594 R1 공백).
    """
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="large")) == 0
    draft = _draft_path(board_dir)
    fm, _ = ticket_store.load_ticket(draft)
    assert fm["design"] == design_rules.DESIGN_REQUIRED
    ticket_store.dump_ticket(draft, fm, _body())      # 설계 절까지 전부 충전·필드만 required

    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=fm["id"])) == 1
    err = capsys.readouterr().err
    assert "design-pending" in err
    assert design_rules.DESIGN_DONE in err, "승격 해결 방법(design: done)이 안내에 없다."
    assert list((board_dir / "tickets" / ".drafts").glob("T-*-*.md")), \
        "거부된 draft 는 .drafts/ 에 남아야 한다."
    assert not list((board_dir / "tickets" / "open").glob("T-*-*.md"))


def _collect_architect_round(board_git, board_dir: Path, tid: str) -> None:
    """architect 점검 라운드를 예약하고 산출로 채운다(빈 양식 그대로가 아님).

    `design: required|done` 티켓은 이 라운드를 돌려받기 전 promote 가 거부한다 — 설계 절
    충전 판정만 보려는 케이스는 이 전제를 갖춘 뒤 판정한다."""
    assert board_round.cmd_section_add(
        pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid, role="architect", label=None)) == 0
    path = board_dir / "tickets" / "rounds" / tid / "01-architect.md"
    header = path.read_text(encoding="utf-8").splitlines()[0]
    path.write_text(f"{header}\n\n인용·touches 를 실측 대조했다.\n", encoding="utf-8")


@requires_git
def test_promote_accepts_filled_design_section_with_done(board_git):
    """설계 절 완성 + `design: done` + architect 점검 라운드 돌려받음 → 승격(rc=0)·open/ 이동."""
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="large")) == 0
    draft = _draft_path(board_dir)
    fm, _ = ticket_store.load_ticket(draft)
    fm["design"] = design_rules.DESIGN_DONE
    ticket_store.dump_ticket(draft, fm, _body())
    _collect_architect_round(board_git, board_dir, fm["id"])

    bind_product_cluster(board_git, fm["id"], task=_TASK)
    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=fm["id"])) == 0
    assert list((board_dir / "tickets" / "open").glob("T-*-*.md")), \
        "승격된 티켓이 open/ 으로 이동 안 됨."


@requires_git
def test_promote_unaffected_for_na_ticket_with_skeleton_design(board_git):
    """`n/a` 티켓은 설계 절이 뼈대인 채로도 승격된다(설계 단계 비대상)."""
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="small")) == 0
    draft = _draft_path(board_dir)
    fm, _ = ticket_store.load_ticket(draft)
    assert fm["design"] == design_rules.DESIGN_NA
    ticket_store.dump_ticket(draft, fm, _body(_DESIGN_SKELETON))

    bind_product_cluster(board_git, fm["id"], task=_TASK)
    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=fm["id"])) == 0
    assert list((board_dir / "tickets" / "open").glob("T-*-*.md"))


# ════════════════════════════════════════════════════════════════════════
# 출하 파리티 — 채택자 3벌 도달 가드
# ════════════════════════════════════════════════════════════════════════

def test_root_template_declares_design_field_and_section():
    """루트 `_template.md` 가 `design:` 필드(기본 n/a)와 `## 설계` 절을 갖는다."""
    assert _TEMPLATE_FM.get("design") == design_rules.DESIGN_NA
    assert design_rules._DESIGN_SECTION in _TEMPLATE_BODY


@pytest.mark.parametrize("shipped", _SHIPPED_TICKET_TEMPLATES,
                         ids=lambda p: p.parents[3].name)
def test_shipped_ticket_templates_include_design_stage(shipped):
    """출하 템플릿 3벌의 ticket 템플릿이 루트와 byte-identical (설계 절·필드 도달)."""
    assert shipped.read_text(encoding="utf-8") == TEMPLATE.read_text(encoding="utf-8"), \
        f"{shipped} 가 루트 템플릿과 다름 — pm_update --all-targets 미실행(채택자 미도달)."


def test_root_skill_card_documents_design_stage():
    """pm-ticket 스킬 카드가 설계 단계 운영 규칙(작성 주체·검토 단위·출구·승격)을 명시한다.

    검토 단위는 묶음 architect 라운드이고 불완전하면 라운드를 늘이지 않고 사용자에게 보고한다.
    옛 replan/"상한 2라운드" 규칙이 되살아나면 이 가드가 잡는다.
    """
    text = SKILL.read_text(encoding="utf-8") + "\n" + (
        SKILL.parent / "references" / "operational-details.md"
    ).read_text(encoding="utf-8")
    for needle in ("## 설계", "design: required", "design: done",
                   "PM 인라인", "architect", "묶음 architect 라운드",
                   "사용자에게 보고", "--design"):
        assert needle in text, f"스킬 카드에 설계 단계 규율 {needle!r} 누락."
    assert "cluster replan" not in text
    assert "상한 2라운드" not in text, (
        "폐지된 설계 검토 상한 어휘가 되살아남 — 라운드 수는 묶음 예산이 정한다"
    )


@pytest.mark.parametrize("shipped", _SHIPPED_SKILLS, ids=lambda p: p.parents[3].name)
def test_shipped_skill_cards_include_design_stage(shipped):
    """출하 스킬 3벌에도 설계 단계 절이 도달했다 (codex 는 `$` 커맨드 토큰만 다름)."""
    text = shipped.read_text(encoding="utf-8") + "\n" + (
        shipped.parent / "references" / "operational-details.md"
    ).read_text(encoding="utf-8")
    for needle in ("## 설계", "design: required", "PM 인라인", "묶음 architect 라운드"):
        assert needle in text, f"{shipped} 에 설계 단계 규율 {needle!r} 누락."


# ════════════════════════════════════════════════════════════════════════
# 7. `board.py design <T-NNNN> <값>` — 발행 후 1급 setter (T-0817)
# ════════════════════════════════════════════════════════════════════════

def test_design_subcommand_is_registered_and_shown_in_help():
    """`design` 이 parser choices에 등록되고 `--help` 에 노출된다(CLI 등록 확인)."""
    parser = board_cmd.build_parser()
    help_text = parser.format_help()
    assert "design" in help_text
    sub = next(a for a in parser._actions
              if isinstance(a, argparse._SubParsersAction))
    assert "design" in sub.choices
    assert sub.choices["design"].get_default("fn") is board_round.cmd_design


def _seed_collected_architect_round(board, tid: str) -> None:
    """돌려받은 architect 점검 라운드 1건을 board 라운드 자리에 남긴다(빈 양식 그대로가 아님).

    헤더 렌더는 라운드 사이드카 공용 함수를 그대로 쓴다 — 형식 사본을 테스트가 다시 쓰지 않는다.
    """
    directory = round_store.rounds_dir_for_ticket(tid, pm_paths.tickets_dir(pm_paths.home_at(board.REPO)))
    directory.mkdir(parents=True, exist_ok=True)
    header = round_rules.render_round_header(
        "architect", today=datetime.date.today().isoformat())
    (directory / round_rules.round_filename(1, "architect")).write_text(
        header + "\n## 경계 실측\n- 실측 대조 근거\n",
        encoding="utf-8", newline="\n")


@requires_git
def test_design_promotes_a_blocked_draft_so_promote_now_flips_from_reject_to_pass(
        board_git, capsys):
    """draft 의 `design: required` 를 `design <ID> done` 으로 올리면 promote 가 거부(rc=1) →
    통과(rc=0) 로 뒤집힌다 — 손편집 없이 1급 수단만으로 막힌 promote 를 푼다."""
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="large")) == 0
    draft = _draft_path(board_dir)
    fm, _ = ticket_store.load_ticket(draft)
    tid = fm["id"]
    assert fm["design"] == design_rules.DESIGN_REQUIRED
    ticket_store.dump_ticket(draft, fm, _body())   # 5절 + 설계 절 전부 충전 · 필드만 required

    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid)) == 1
    assert "design-pending" in capsys.readouterr().err
    assert list((board_dir / "tickets" / ".drafts").glob(f"{tid}-*.md")), \
        "1차 거부 후 draft 가 .drafts/ 에 남아야 한다."

    assert board_git.main(["design", tid, design_rules.DESIGN_DONE]) == 0
    assert "local draft; promote가 출하 소유" in capsys.readouterr().out
    fm, _ = ticket_store.load_ticket(draft)   # 재파싱 성공 = YAML 손상 모드가 닫혔다.
    assert fm["design"] == design_rules.DESIGN_DONE
    assert design_rules._design_state(fm["design"]) == design_rules.DESIGN_DONE
    # `done` 은 architect 점검 라운드도 함께 요구한다(면제 경로가 없어진 자리) — 실산출 1건.
    _seed_collected_architect_round(board_git, tid)

    bind_product_cluster(board_git, tid, task=_TASK)
    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid)) == 0
    assert list((board_dir / "tickets" / "open").glob(f"{tid}-*.md")), \
        "승격 후 promote 가 open/ 으로 이동해야 한다."
    assert not list((board_dir / "tickets" / ".drafts").glob(f"{tid}-*.md"))


@requires_git
def test_design_setter_refuses_the_abolished_exemption_value(board_git, capsys):
    """`board.py design <ID> "waived: <사유>"` 는 rc=1 로 거부되고 파일은 그대로다.

    면제 경로 폐지의 차단 지점은 **값을 파일에 박기 전**이다 — 잔존 값이 생기지 않는다.
    """
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="large")) == 0
    draft = _draft_path(board_dir)
    tid = ticket_store.load_ticket(draft)[0]["id"]
    capsys.readouterr()

    assert board_git.main(["design", tid, "waived: 리뷰 상한 초과"]) == 1

    assert "design 값 인식 불가" in capsys.readouterr().err
    assert ticket_store.load_ticket(draft)[0]["design"] == design_rules.DESIGN_REQUIRED


@requires_git
def test_design_open_ticket_transition_syncs_to_board_git(board_git):
    """open 티켓 전환은 promote와 무관하게 board-git 원격에 값이 도달한다(동기 경로 구분)."""
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(estimate="large")) == 0
    draft = _draft_path(board_dir)
    fm, _ = ticket_store.load_ticket(draft)
    tid = fm["id"]
    fm["design"] = design_rules.DESIGN_DONE
    ticket_store.dump_ticket(draft, fm, _body())
    _collect_architect_round(board_git, board_dir, tid)
    bind_product_cluster(board_git, tid, task=_TASK)
    assert board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid)) == 0

    assert board_git.main(["design", tid, "n/a"]) == 0

    opened = list((board_dir / "tickets" / "open").glob(f"{tid}-*.md"))[0]
    fm, _ = ticket_store.load_ticket(opened)
    assert fm["design"] == "n/a"
    bare = Path(_git(["remote", "get-url", "origin"], board_dir).stdout.strip())
    remote = _git(["show", "main:tickets/open/" + opened.name], bare)
    assert remote.returncode == 0, remote.stderr
    remote_fm, _ = ticket_rules._parse_ticket_text(remote.stdout, "remote:open")
    assert remote_fm["design"] == "n/a"


def test_crlf_spec_reads_like_lf_for_design_evidence_and_cluster():
    """편집기가 CRLF 로 저장한 명세도 LF 명세와 같게 읽힌다 — frontmatter, 클러스터 좌표, 설계 근거 판정.

    위임 준비는 명세를 바이트로 읽어(줄 끝 번역 없음) 이 셋에 넣는다. board 읽기는 글로 읽어 줄 끝이 이미 LF 다.
    """
    lf = ("---\nid: T-0001\ntitle: x\ncluster: C-demo\ndesign: required\n---\n"
          "# T-0001 x\n\n## 설계\n- 경계 실측: a\n")
    crlf = lf.replace("\n", "\r\n")
    assert ticket_rules._parse_ticket_text(crlf, "<명세>")[0] == ticket_rules._parse_ticket_text(lf, "<명세>")[0]
    assert cluster_store.ticket_cluster_from_text("T-0001", crlf) == "C-demo"
    assert design_rules.design_evidence_problem("T-0001", crlf, ()) == design_rules.design_evidence_problem("T-0001", lf, ())


def test_bom_spec_reads_like_plain_spec_for_frontmatter_cluster_and_design():
    """편집기가 맨 앞에 BOM 을 붙인 명세(LF·CRLF 둘 다)도 BOM 없는 명세와 같게 읽힌다 — frontmatter, 클러스터 좌표,
    설계 근거 판정."""
    lf = ("---\nid: T-0001\ntitle: x\ncluster: C-demo\ndesign: required\n---\n"
          "# T-0001 x\n\n## 설계\n- 경계 실측: a\n")
    plain_fm = ticket_rules._parse_ticket_text(lf, "<명세>")[0]
    plain_design = design_rules.design_evidence_problem("T-0001", lf, ())
    for bom in ("﻿" + lf, "﻿" + lf.replace("\n", "\r\n")):
        assert ticket_rules._parse_ticket_text(bom, "<명세>")[0] == plain_fm
        assert cluster_store.ticket_cluster_from_text("T-0001", bom) == "C-demo"
        assert design_rules.design_evidence_problem("T-0001", bom, ()) == plain_design
