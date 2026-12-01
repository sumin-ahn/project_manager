"""검증 방법 출하 글 시험(ADR-0110 첫 묶음 1-11). 지운 옵션과 옛 이름이 없고 새 안내가 정한 자리에 있다.

대상은 스킬 8종(원본, 하네스별 사본, opencode 명령 사본), 역할 카드 4종(하네스 3벌), 방법론 위키 4종과
사본, `status_done.md`·`status.md` 세 벌, 설치 진입 문서(`CLAUDE.md`·`AGENTS.md` 계열,
`.opencode/pm-instructions.md`), 제품 `README.md`, `docs/portability.md`·`docs/manual-import.md`·
`docs/placeholders.md` 다.
"""
from __future__ import annotations

from pathlib import Path

import pytest

from _repo_owned_inventory import OWNED, repo_owned_paths

REPO = Path(__file__).resolve().parents[1]

_SKILLS = ("pm-bootstrap", "pm-cluster-finish", "pm-handoff", "pm-qa", "pm-regression",
           "pm-release", "pm-dev-delegate", "pm-env")
_SKILL_ROOTS = (".claude/skills", "templates/claude_code/.claude/skills",
                "templates/codex/.agents/skills", "templates/opencode/.claude/skills")
_CARDS = ("architect", "code-reviewer", "developer", "developer-hard")
_WIKI = ("pm_role.md", "pm_playbook.md", "pm_principles.md", "README.md")
_WIKI_ROOTS = (".project_manager/wiki", "templates/claude_code/.project_manager/wiki",
               "templates/codex/.project_manager/wiki", "templates/opencode/.project_manager/wiki")


def _skill_surfaces(name: str) -> list[Path]:
    """스킬 하나의 카드 다섯 벌(원본, 하네스별 사본 셋, opencode 명령 사본)."""
    return [*(REPO / root / name / "SKILL.md" for root in _SKILL_ROOTS),
            REPO / "templates/opencode/.opencode/command" / f"{name}.md"]


def _architect_cards() -> list[Path]:
    return [REPO / ".claude/agents/architect.md",
            REPO / "templates/claude_code/.claude/agents/architect.md",
            REPO / "templates/codex/.codex/agents/architect.toml",
            REPO / "templates/opencode/.opencode/agents/architect.md"]


def _documents() -> list[Path]:
    paths: list[Path] = []
    for name in _SKILLS:
        paths.extend(_skill_surfaces(name))
        paths.extend(REPO / root / name / "references/operational-details.md" for root in _SKILL_ROOTS)
    for card in _CARDS:
        paths.append(REPO / ".claude/agents" / f"{card}.md")
        paths.append(REPO / "templates/claude_code/.claude/agents" / f"{card}.md")
        paths.append(REPO / "templates/codex/.codex/agents" / f"{card}.toml")
        paths.append(REPO / "templates/opencode/.opencode/agents" / f"{card}.md")
    for root in _WIKI_ROOTS:
        paths.extend(REPO / root / name for name in _WIKI)
    paths.extend(REPO / f"templates/{harness}/.project_manager/wiki/{name}"
                 for harness in ("claude_code", "codex", "opencode")
                 for name in ("status_done.md", "status.md"))
    paths.extend(REPO / "templates" / entry for entry in (
        "claude_code/CLAUDE.md", "claude_code/CLAUDE.lite.md", "codex/AGENTS.md", "opencode/AGENTS.md",
        "opencode/AGENTS.lite.md", "opencode/.opencode/pm-instructions.md"))
    paths.extend(REPO / doc for doc in (
        "README.md", "docs/portability.md", "docs/manual-import.md", "docs/placeholders.md"))
    return paths


# 지운 옵션과 옛 이름, pytest 를 기본 검증으로 전제하던 문구.
_REMOVED = ("--no-pytest", "--with-pytest", "--test-cmd", "test_cmd", "test.cmd", "{{TEST_CMD}}",
            "regression run --final", "quarantine", "pytest 실측", "(pytest)", "pytest tests/", "수집 개수",
            "N passed / 상태")


def _all_shipped_documents() -> list[Path]:
    """출하 글 전체(스킬·카드·방법론·템플릿의 `.md`·`.toml`, 제품 README, `docs/`). 엔진 사본은 뺀다."""
    paths = [REPO / "README.md"]
    for root in (".claude", ".project_manager/wiki", "templates", "docs"):
        paths.extend(path for path in repo_owned_paths(REPO, root, mode=OWNED)
                     if path.suffix in (".md", ".toml")
                     and "/.project_manager/tools/" not in path.as_posix())
    return paths


def test_no_shipped_document_names_a_removed_option():
    """지운 옵션과 격리 목록은 이 티켓 밖 출하 글(설치 진입 문서 포함)에도 없다."""
    removed = ("--no-pytest", "--with-pytest", "regression run --final", "quarantine")
    documents = _all_shipped_documents()
    assert len(documents) > 200, len(documents)
    offenders = [f"{path.relative_to(REPO)}: {token}" for path in documents
                 for token in removed if token in path.read_text(encoding="utf-8")]
    assert offenders == []


def test_document_set_is_complete():
    missing = [str(path.relative_to(REPO)) for path in _documents() if not path.is_file()]
    assert missing == []


@pytest.mark.parametrize("path", _documents(), ids=lambda p: str(p.relative_to(REPO)))
def test_shipped_document_has_no_removed_option_or_old_name(path):
    text = path.read_text(encoding="utf-8")
    found = [token for token in _REMOVED if token in text]
    assert found == [], found


@pytest.mark.parametrize("path", _skill_surfaces("pm-env"), ids=lambda p: str(p.relative_to(REPO)))
def test_pm_env_card_teaches_the_verify_command_and_three_states(path):
    text = path.read_text(encoding="utf-8")
    assert "## verify" in text
    for line in ("verify <repo> none", 'verify <repo> "command: <명령>"',
                 "verify work/<repo>_<N> inherit", "정하지 않음"):
        assert line in text, line
    assert "cmd.exe" in text


@pytest.mark.parametrize("path", _skill_surfaces("pm-bootstrap"), ids=lambda p: str(p.relative_to(REPO)))
def test_bootstrap_card_has_the_first_session_procedure(path):
    text = path.read_text(encoding="utf-8")
    assert "## 검증 방법을 정하지 않은 저장소" in text
    assert "verify <repo> none" in text and "사용자" in text


@pytest.mark.parametrize("path", _skill_surfaces("pm-regression") + _skill_surfaces("pm-qa"),
                         ids=lambda p: str(p.relative_to(REPO)))
def test_regression_cards_name_the_pm_home_engine_and_task(path):
    text = path.read_text(encoding="utf-8")
    assert "regression run --task <task>" in text
    assert "PM 홈 엔진" in text and "검증 대상 아님" in text


@pytest.mark.parametrize("path", _architect_cards(), ids=lambda p: str(p.relative_to(REPO)))
def test_architect_card_knows_no_tests_reason_and_the_path_rule(path):
    text = path.read_text(encoding="utf-8")
    assert "no_tests_reason" in text and "./이름" in text and "command:" in text


@pytest.mark.parametrize("path", _skill_surfaces("pm-regression") + _skill_surfaces("pm-qa"),
                         ids=lambda p: str(p.relative_to(REPO)))
def test_slot_engine_copy_note_matches_the_observed_behavior(path):
    """슬롯 안 엔진 사본: `--task` 없이는 검증 대상 아님 rc 0, `--task` 를 붙이면 대여 기록 없음 중단 rc 1."""
    text = path.read_text(encoding="utf-8")
    assert '`--task` 없이 부르면' in text and "검증 대상 아님" in text
    assert "슬롯 대여 기록을 읽을 수 없다" in text and "rc 1" in text


@pytest.mark.parametrize("path", _skill_surfaces("pm-regression"), ids=lambda p: str(p.relative_to(REPO)))
def test_regression_card_says_run_always_executes_and_reuse_goes_through_check(path):
    text = path.read_text(encoding="utf-8")
    assert "부를 때마다 검증 명령을 실행한다" in text
    assert "regression check --task" in text
    assert "완료된 같은 HEAD·명령·작업공간의 전체 결과가 있으면 재사용한다" not in text


@pytest.mark.parametrize("root", _WIKI_ROOTS)
def test_playbook_update_step_pins_the_target_to_the_pm_home_tree(root):
    text = (REPO / root / "pm_playbook.md").read_text(encoding="utf-8")
    assert "board.py regression run --cwd ." in text


@pytest.mark.parametrize("path", [REPO / "templates/opencode/.opencode/agents/code-reviewer.md"],
                         ids=lambda p: str(p.relative_to(REPO)))
def test_opencode_reviewer_encoding_note_names_only_the_engine_cli(path):
    text = path.read_text(encoding="utf-8")
    assert "엔진 python CLI(board.py)는 env prefix 없이" in text
    assert "엔진 python CLI(board.py)·검증 명령은" not in text


@pytest.mark.parametrize("path", _architect_cards() + _skill_surfaces("pm-dev-delegate"),
                         ids=lambda p: str(p.relative_to(REPO)))
def test_t1086_architect_contract_rule_names_existing_targets_and_the_count_rule(path):
    """설계 계약 작성 규칙이 `existing:` 대상과 개수 비교 규칙을 적는다."""
    text = path.read_text(encoding="utf-8")
    assert "existing: <경로>" in text and "0 인지 아닌지만" in text


@pytest.mark.parametrize("root", _WIKI_ROOTS)
def test_t1086_playbook_states_how_collect_judges_contracts(root):
    """라운드 프로토콜이 돌려받기의 기대값 판정과 대상 표기를 적는다."""
    text = (REPO / root / "pm_playbook.md").read_text(encoding="utf-8")
    for phrase in ("existing: <경로>", "0 인지 아닌지만", "글자 그대로"):
        assert phrase in text, phrase
