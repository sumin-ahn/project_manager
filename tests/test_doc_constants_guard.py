"""T-0256 doc↔상수 drift 가드 — 출하 문서가 서술하는 CLI/상수 사실이 실체와 일치함을 못박는다.

감사 B(spike multipm-command-ergonomics §1.2) 가 잡은 문서 drift 는 전부 "가드 없는 사실 서술" 이었다
(lint 섹션 수·존재하지 않는 서브커맨드·--harness default·ctx 예산 키 미문서화). 수리(T-0256) 후
재드리프트를 기계로 차단한다 — redefine/수리 후 lint·test 로 못박는 확립 패턴(T-0094/0098/0099/0100).
"""

import ast
from pm_engine.app import completion_check
from pm_engine.cli import board_cmd


import importlib.util
import pathlib
import re
from pm_engine.domain import ticket_rules
from pm_engine.app import body_lint

ROOT = pathlib.Path(__file__).resolve().parents[1]


def _load_board():
    spec = importlib.util.spec_from_file_location(
        "board_doc_guard", ROOT / ".project_manager" / "tools" / "board.py"
    )
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _read(rel: str) -> str:
    path = ROOT / rel
    text = path.read_text(encoding="utf-8")
    match = re.search(
        r"\[references/operational-details\.md\]\(([^)]+)\)", text
    )
    if match:
        details = path.parent / match.group(1)
        assert details.is_file(), f"{rel}: shipped operational detail 링크가 끊김: {match.group(1)}"
        text += "\n" + details.read_text(encoding="utf-8")
    return text


# ── ② pm-cluster-claim: lint 차단 섹션 수 = _REQUIRED_SECTIONS 길이 ────────────────

CLUSTER_CLAIM_DOCS = (
    ".claude/skills/pm-cluster-claim/SKILL.md",
    "templates/opencode/.claude/skills/pm-cluster-claim/SKILL.md",
    "templates/opencode/.opencode/command/pm-cluster-claim.md",  # T-0674 사람 slash 명령
)


def test_cluster_claim_docs_match_required_sections():
    board = _load_board()
    sections = body_lint._REQUIRED_SECTIONS
    n = len(sections)
    names = [s.lstrip("# ").strip() for s in sections]
    for rel in CLUSTER_CLAIM_DOCS:
        text = _read(rel)
        assert "_REQUIRED_SECTIONS" in text, f"{rel}: 상수 참조 서술 누락"
        assert f"{n}개" in text, f"{rel}: lint 차단 섹션 수 '{n}개' 서술이 상수와 어긋남"
        for name in names:
            assert name in text, f"{rel}: 차단 섹션명 '{name}' 누락"


# ── ① pm-regression: 존재하지 않는 board 서브커맨드 참조 금지 ──────────────────


def test_regression_skill_references_only_real_board_subcommands():
    parser = board_cmd.build_parser()
    sub = next(
        a for a in parser._actions if a.__class__.__name__ == "_SubParsersAction"
    )
    real = set(sub.choices)
    # (옛 tripwire 제거·T-0781) — "board.py 에 reopen 이 없다" 를 전제한 문서 정직표기가
    # 있어 엔진의 `reopen` **부재**를 단언했다. 그 문구는 이후 문서에서 사라졌고(현 md 전수
    # 검색 0건) 종결 되돌리기 문 `reopen` 이 실제로 생겼다. 남는 확인은 아래 loop — 문서가
    # **없는** 서브커맨드를 부르지 않는지(정직표기의 실제 관측 지점)다.
    text = _read(".claude/skills/pm-regression/SKILL.md")
    for m in re.finditer(r"board\.py (\w[\w-]*)", text):
        cmd = m.group(1)
        assert cmd in real, (
            f"pm-regression SKILL 이 존재하지 않는 서브커맨드 `board.py {cmd}` 를 언급"
        )


# ── ③ ADOPT: --harness default 서술 = pm_import argparse default ────────────────


def test_adopt_harness_default_matches_pm_import():
    """`--harness` 생략의 뜻을 ADOPT.md 1번과 설치 CLI 가 같은 말로 적고, ADOPT 가 all 을 권하지 않는다."""
    src = _read(".project_manager/tools/pm_engine/cli/import_cmd.py")
    arguments = [
        node for node in ast.walk(ast.parse(src))
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
        and node.func.attr == "add_argument"
        and any(isinstance(arg, ast.Constant) and arg.value == "--harness" for arg in node.args)
    ]
    assert len(arguments) == 1, "--harness 인자 선언은 정확히 1개여야 한다"
    default = next(keyword.value.value for keyword in arguments[0].keywords
                   if keyword.arg == "default" and isinstance(keyword.value, ast.Constant))
    assert default is None, "생략 선택은 argparse 기본값이 아니라 설치 CLI 가 PATH 로 정한다"
    adopt = " ".join(_read("ADOPT.md").split())
    phrase = "이 PC 의 PATH 에 실행 파일이 있는 하네스"
    assert phrase in src and phrase in adopt, "ADOPT.md 와 설치 CLI 의 --harness 생략 서술이 어긋남"
    assert "권장 `all`" not in adopt and "CLI default 은 `all`" not in adopt, "ADOPT.md 가 all 을 권한다"


# ── ④ ctx 예산 키: 출하 full 진입문서에 하네스별 키 문서화 존재 ─────────────────

CTX_DOCS = (
    "templates/claude_code/CLAUDE.md",
    "templates/opencode/AGENTS.md",
    "templates/codex/AGENTS.md",
)
# 사용 한도 규칙 문장(T-0923) — 레지스트리 패턴 설명과 같은 문장이다.
_WINDOW_RULE = "설정한 희망 기준을 보존하며, 실제 적용 기준은 독립 근거로 확인한 모델의 가용 한도 이하로 제한합니다."


def test_ctx_budget_keys_documented_in_full_entry_docs():
    """하네스별 사용 한도 키와 세 비율이 출하 진입문서에 있다 — 표기는 `harness.<name>.<속성>` 하나다."""
    for rel in CTX_DOCS:
        text = _read(rel)
        assert "harness.<name>.ctx_window_tokens" in text, (
            f"{rel}: 하네스별 사용 한도 키(ADR-0041) 문서화 절 누락"
        )
        # suffix 표기(`ctx_window_tokens_<harness>`)는 폐지됐다 — 두 문법이 공존하면 채택자가
        # 읽히지 않는 키를 설정하고 조용히 기본값으로 돈다.
        assert "ctx_window_tokens_" not in text, f"{rel}: 폐지된 suffix 표기 잔존"
        # 공통 한도·남은 % 키는 사라졌다 — 문서가 옛 이름을 가르치면 그 conf 는 소비 지점에서 멈춘다.
        for retired in ("ctx.window_tokens", "ctx.checkpoint_pct", "ctx.precompact_pct"):
            assert retired not in text, f"{rel}: 폐지된 키 {retired} 잔존"
        for key in ("ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct"):
            assert key in text, f"{rel}: 비율 키 {key} 문서화 누락"
        assert _WINDOW_RULE in text, f"{rel}: 사용 한도 규칙 문장 누락"
    assert _WINDOW_RULE in _read("README.md"), "README.md: 사용 한도 규칙 문장 누락"


# ── ⑤ opencode README --opencode-model 예시 = pm_import canonical(옛 예시 잔존 금지) ──
# T-0265: 같은 플래그를 설명하는 두 자리(pm_import.py `--opencode-model` argparse help /
# opencode README §모델 선택 예시)이 서로 다른 모델을 들면 채택자가 폐기된 모델을 복붙한다.
# canonical = pm_import.py help 의 예시(단일 진실 — 별도 상수 없음). 가드는 "canonical 이
# 등장한다" 가 아니라 **README 의 --opencode-model 구체 예시가 전부 canonical 과 일치한다**
# (옛 예시 잔존 0)를 단언해야 실효가 있다.

OPENCODE_README = "templates/opencode/README.md"

# 구체 model 인자만 캡처(placeholder metavar 'PROVIDER/MODEL'·prose 배제):
# `--opencode-model` 바로 뒤에 공백 후 오는 provider/model — 소문자 시작(대문자 metavar 배제)·
# 슬래시 포함. → 코드 예시의 실제 모델 문자열만 걸린다.
_README_MODEL_EXAMPLE = re.compile(r"--opencode-model\s+([a-z][\w./:+-]+)")


def _pm_import_opencode_model_example() -> str:
    src = _read(".project_manager/tools/pm_engine/cli/import_cmd.py")
    m = re.search(
        r"""add_argument\(["']--opencode-model["'].*?예 ['"]([^'"]+)['"]""",
        src,
        flags=re.S,
    )
    assert m, "pm_import.py --opencode-model help 에서 예시 모델 추출 실패 — 가드 갱신 필요"
    return m.group(1)


def test_opencode_readme_model_example_matches_pm_import():
    canonical = _pm_import_opencode_model_example()
    readme = _read(OPENCODE_README)
    examples = _README_MODEL_EXAMPLE.findall(readme)
    assert examples, (
        f"{OPENCODE_README}: --opencode-model 구체 예시가 없다 — 가드가 무력해짐"
    )
    stale = sorted({e for e in examples if e != canonical})
    assert not stale, (
        f"{OPENCODE_README}: --opencode-model 예시가 canonical '{canonical}' 와 어긋남 "
        f"(옛 예시 잔존: {stale}). pm_import.py help 와 동기화하라."
    )


# ── ⑤ tickets README: 상태 집합·종결 명령·소유·DoD 계약이 엔진과 같은 말을 한다 ──
#
# 이 README 는 `pm_update` 전파 대상이 아니라 **인스턴스 소유** 스캐폴드라 4벌이 손으로 갈린다
# (루트 + 출하 3타깃). 엔진이 상태·명령·통과 조건을 바꿔도 이 문서는 조용히 옛 사실을 계속
# 출하하므로, 서술을 상수·파서·통과 조건 실행값과 직접 대조한다.

TICKETS_README_COPIES = (
    ".project_manager/wiki/tickets/README.md",
    "templates/claude_code/.project_manager/wiki/tickets/README.md",
    "templates/codex/.project_manager/wiki/tickets/README.md",
    "templates/opencode/.project_manager/wiki/tickets/README.md",
)


def _board_subcommands() -> set[str]:
    parser = board_cmd.build_parser()
    sub = next(
        a for a in parser._actions if a.__class__.__name__ == "_SubParsersAction"
    )
    return set(sub.choices)


def test_tickets_readme_lists_every_status_dir():
    """상태 집합 서술(핵심 약속 bullet + 디렉토리 트리)이 ticket_rules.STATUS_DIRS 전량을 덮는다."""
    board = _load_board()
    for rel in TICKETS_README_COPIES:
        text = _read(rel)
        for status in ticket_rules.STATUS_DIRS:
            assert f"`{status}/`" in text, (
                f"{rel}: 상태 `{status}/` 가 핵심 약속 서술에서 빠짐")
            assert re.search(rf"── {re.escape(status)}/\s", text), (
                f"{rel}: 상태 {status}/ 가 디렉토리 트리에서 빠짐")


def test_tickets_readme_documents_disposition_and_reopen_commands():
    """처분·복구 명령과 처분 종류가 실제 파서·상수와 일치한다(없는 명령을 부르지 않는다)."""
    real = _board_subcommands()
    assert {"discard", "reopen"} <= real, "board.py 에 discard/reopen 이 없다 — 가드 갱신 필요"
    for rel in TICKETS_README_COPIES:
        text = _read(rel)
        assert "board.py discard" in text, f"{rel}: 처분 종결 명령 안내 누락"
        assert "board.py reopen" in text, f"{rel}: 종결 복구 명령 안내 누락"
        for kind in ticket_rules.DISPOSITION_KINDS:
            assert kind in text, f"{rel}: 처분 종류 `{kind}` 서술 누락"
        # 서브커맨드는 ASCII 소문자 토큰이다 — `\w` 로 잡으면 한국어 조사(`board.py 가`)가
        # 서브커맨드로 오인된다.
        for m in re.finditer(r"board\.py ([a-z][a-z-]*)", text):
            assert m.group(1) in real, (
                f"{rel}: 존재하지 않는 서브커맨드 `board.py {m.group(1)}` 를 언급")


def test_tickets_readme_states_owner_only_mutations():
    """소유 정체성 계약 서술이 실제 소유-대조 커맨드 집합·유일한 이전 경로와 일치한다."""
    board = _load_board()
    source = _read(".project_manager/tools/pm_engine/cli/board_ticket.py")
    owner_checked = sorted(set(re.findall(
        r'_ownership_rejection\("(\w+)"', source)))
    assert owner_checked, "board.py 에서 소유 대조 커맨드를 못 찾았다 — 가드 검사 범위가 어긋났다"
    for rel in TICKETS_README_COPIES:
        text = _read(rel)
        for cmd in owner_checked:
            assert f"`{cmd}`" in text, f"{rel}: 소유 대조 커맨드 `{cmd}` 서술 누락"
        assert "--takeover" in text, f"{rel}: 소유자 부재 이전 경로(--takeover) 안내 누락"
        assert "claimed_by" in text, f"{rel}: 소유 판정 기준(claimed_by) 서술 누락"


# complete 통과 조건의 DoD 기준 4구성 — 문서 문장과 통과 조건 실행값을 같은 테스트에서 대조한다.
_DOD_BLOCKED_SHAPES = {
    "절 부재": "# 티켓\n\n## 목표\n옛 형식.\n",
    "체크박스 0개": "## 완료 조건\n\n산문으로만 적은 완료 조건.\n",
    "전량 이월": "## 완료 조건\n\n- [>] 항목 (이월: 다른 티켓으로 병합)\n",
}
_DOD_PASSING_SHAPE = "## 완료 조건\n\n- [x] 코드\n- [>] 문서 (이월: 후속 귀속)\n"


def test_tickets_readme_dod_contract_matches_complete_check():
    """DoD 기준 서술이 통과 조건 실측과 일치한다 — 산문 DoD 면제 문구가 남아 있으면 실패."""
    board = _load_board()
    for label, body in _DOD_BLOCKED_SHAPES.items():
        assert completion_check._dod_open_items(body), f"통과 조건이 {label} 구성을 막지 않는다"
    assert completion_check._dod_open_items(_DOD_PASSING_SHAPE) == [], "부분 이월이 막힌다"

    for rel in TICKETS_README_COPIES:
        text = _read(rel)
        assert "검사 대상이 아니다" not in text, (
            f"{rel}: 산문 DoD 면제(옛 계약) 문구 잔존 — 통과 조건은 그 구성을 차단한다")
        for label in _DOD_BLOCKED_SHAPES:
            assert label in text, f"{rel}: 차단 구성 '{label}' 서술 누락"
        assert "부분 이월" in text, f"{rel}: 통과 구성(부분 이월) 서술 누락"


# ── ⑥ pm-cluster-finish: DoD preflight의 확정/불확정 경로와 log 멱등 계약 ────────

CLUSTER_FINISH_DOCS = (
    ".claude/skills/pm-cluster-finish/SKILL.md",
    "templates/claude_code/.claude/skills/pm-cluster-finish/SKILL.md",
    "templates/codex/.agents/skills/pm-cluster-finish/SKILL.md",
    "templates/opencode/.claude/skills/pm-cluster-finish/SKILL.md",
    "templates/opencode/.opencode/command/pm-cluster-finish.md",
)


def test_cluster_finish_docs_distinguish_dod_preflight_outcomes_and_single_log_entry():
    """판정 가능 차단과 fail-soft 불확정을 섞지 않고 ticket당 log 하나를 약속한다."""
    for rel in CLUSTER_FINISH_DOCS:
        text = _read(rel)
        for phrase in (
            "판정 가능",
            "판정 불가",
            "fail-soft",
            "중복 append",
            "ticket당 완료 entry 하나",
        ):
            assert phrase in text, f"{rel}: pm-cluster-finish 계약 문구 '{phrase}' 누락"
        assert "선작성하지 않은 경우에만" not in text, (
            f"{rel}: 완료 entry 내용 계약이 후작성 경로에만 걸림"
        )
