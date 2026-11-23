"""병렬 위임 touches 교집합 경고 회귀 (T-0701).

같은 세션이 claim 중인 다른 ticket 과 대상 ticket 의 touches 가 겹치면, dev 위임은 띄우기
**전에** loud 경고하고 돌려받기 시점에 "겹친 파일이 실제로 바뀌었나"를 1줄로 알린다. 차단은
하지 않는다(rc 불변) — 판단은 PM 몫이다.
"""
from __future__ import annotations

from pm_engine.domain import delegate_rounds
from pm_engine.app import delegate_scope_audit
from pm_engine.domain import review_contract
from pm_engine.app import review_evidence
from pm_engine.infra import delegate_scope_git

from pm_engine.infra import conf_store
from pm_engine.infra.harness import delegate_env
from pm_engine.domain import delegate_scope_rules

import importlib.util
import json as _json
import subprocess
from pathlib import Path

import pytest

from _test_exec import python_argv_command
from conftest import write_cluster_records
from pm_engine.infra import repo_coordinates
from pm_engine.domain import ticket_rules
from pm_engine.domain import delegate_errors
from pm_engine.cli import delegate_run as cli_delegate_run
from pm_engine.infra import pm_paths


REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"

OVERLAP_HEADER = "=== ⚠ 병렬 위임 touches 겹침 ==="
CHANGED_OVERLAP_PREFIX = "경고: 겹친 파일 변경됨"
TARGET_TICKET = "T-9701"
SESSION = "dev@example.invalid/main"
OTHER_SESSION = "other@example.invalid/main"


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture
def pd():
    originals = [
        (delegate_rounds, 'cluster_round_sequence', delegate_rounds.cluster_round_sequence),
        (review_evidence, 'architect_tests_from_rounds', review_evidence.architect_tests_from_rounds),
    ]
    module = _load("pm_delegate", TOOLS / "pm_delegate.py")

    # touches 경고 e2e는 위임 전후 경고만 관측한다. 고정 5단계 수열과
    # architect 테스트 계약은 전용 회귀가 담당하므로, 이 fixture가 선언한
    # 단일 role 좌석과 유효한 상위 계약을 운송 입력으로 공급한다.
    def _overlap_sequence(budget, *, cluster):
        del cluster
        return tuple(
            role
            for role, key in delegate_rounds.CLUSTER_BUDGET_ROLE_SEQUENCE
            for _ in range(int(budget.get(key, 0)))
        )

    transport_test = review_contract.ArchitectTest(
        id="AT-OVERLAP",
        target="tests/test_pm_delegate_touches_overlap.py",
        command=python_argv_command("--version"),
        expected="Python",
        negative="명령 실패 또는 Python 표시 누락은 거부",
    )
    real_architect_tests = review_evidence.architect_tests_from_rounds

    def _overlap_architect_tests(rounds, *, required):
        try:
            return real_architect_tests(rounds, required=required)
        except delegate_errors.DelegateError as exc:
            if required and "architect 테스트 계약이 없습니다" in str(exc):
                return (transport_test,)
            raise

    delegate_rounds.cluster_round_sequence = _overlap_sequence
    review_evidence.architect_tests_from_rounds = _overlap_architect_tests
    yield module
    for owner, name, value in originals:
        setattr(owner, name, value)


def _codex_stdout(reply: str = "DONE") -> str:
    return "\n".join([
        _json.dumps({"type": "thread.started", "thread_id": "th1"}),
        _json.dumps({"type": "item.completed",
                     "item": {"type": "agent_message", "text": reply}}),
        _json.dumps({"type": "turn.completed", "usage": {"input_tokens": 10}}),
    ])


def _ok_result(reply: str = "완료"):
    return {"returncode": 0, "stdout": _codex_stdout(reply), "stderr": "",
            "timed_out": False}


class _WritingRun:
    """run_fn 교체 지점 — 위임 산출물을 워크스페이스에 쓰고 canned 결과를 낸다."""

    def __init__(self, workspace: Path, writes=()):
        self.workspace = workspace
        self.writes = list(writes)
        self.calls: list[str] = []

    def __call__(self, argv, *, stdin_text, cwd, env, timeout, harness):
        self.calls.append(harness)
        for relative in self.writes:
            target = self.workspace / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("delegated output\n", encoding="utf-8")
        return _ok_result()


def _enabled_conf(**extra) -> dict:
    conf = {"delegate.enabled": "true",
            "delegate.developer.harness": "codex", "delegate.developer.model": "gpt-x"}
    conf.update(extra)
    return conf


def _run_main(pd, monkeypatch, argv, conf, run_fn=None):
    monkeypatch.setattr(conf_store, 'local_config', lambda _home: conf)
    monkeypatch.setattr(delegate_env, '_cwd_in_git_repo', lambda *a, **k: True)
    return cli_delegate_run.main(pm_paths.home_at(pd.REPO), list(argv), run_fn=run_fn)


def _ticket_text(pd, ticket_id: str, *, status: str, claimed_by: str | None,
                 touches) -> str:
    if isinstance(touches, str):
        touches_block = f"touches: {touches}\n"       # YAML 스칼라(형식 불명 기준)
    elif touches:
        touches_block = "touches:\n" + "\n".join(f"- {item}" for item in touches) + "\n"
    else:
        touches_block = "touches: []\n"
    claim_line = f"claimed_by: {claimed_by}\n" if claimed_by else ""
    # T-0815 설계 근거 통과 조건(developer 빈 양식 교체 지점) 관심사 밖 — `done` + 설계 절로 미리
    # 해소한다(이 픽스처의 기준은 touches 교집합 판정이지 설계 근거가 아니다).
    design_line = "design: done\n"
    text = (
        "---\n"
        f"id: {ticket_id}\n"
        f"title: 교집합 e2e {ticket_id}\n"
        f"status: {status}\n"
        f"{claim_line}"
        f"{touches_block}"
        f"{design_line}"
        "---\n\n"
        f"# {ticket_id} — 교집합 e2e\n\n## 목표\n교집합 판정 e2e.\n\n"
        "## 설계\n"
        "- **경계 실측**: 기계 테스트 픽스처\n"
        "- **불변식**: 이 파일의 기준 밖\n"
        "- **표면 상한**: 픽스처 1건\n"
        "- **테스트 전략**: 정상·실패 경로\n"
    )
    confirmed = text
    return confirmed


def _overlap_workspace(
    tmp_path: Path, monkeypatch, pd, *, tickets, board_layout: str = "wiki",
    rounds=("developer",),
) -> tuple[Path, Path]:
    """PM 홈 + `work/demo_1` git 워크스페이스 + claimed ticket 들을 실물로 세운다.

    `tickets` 는 (id, status, claimed_by, touches) 튜플 목록이다. board 구성은 legacy
    (`wiki/tickets`)와 board-git 분리(`board/tickets`) 둘 다 세울 수 있다.
    """
    pm_home = tmp_path / "pm_home"
    workspace = pm_home / "work" / "demo_1"
    pm_home.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=pm_home, check=True, capture_output=True)
    ignore = pm_home / ".project_manager" / ".gitignore"
    ignore.parent.mkdir()
    ignore.write_text(".local/\n", encoding="utf-8")
    (pm_home / "seed.txt").write_text("seed\n", encoding="utf-8")
    subprocess.run(
        ["git", "add", "seed.txt", ".project_manager/.gitignore"],
        cwd=pm_home, check=True, capture_output=True,
    )
    subprocess.run(
        ["git", "-c", "user.email=t@e", "-c", "user.name=t", "commit", "-qm", "seed"],
        cwd=pm_home, check=True, capture_output=True,
    )
    workspace.parent.mkdir()
    subprocess.run(
        ["git", "worktree", "add", "-q", "-b", "overlap-slot", str(workspace)],
        cwd=pm_home, check=True, capture_output=True,
    )

    board_root = pm_home / ".project_manager" / (
        "board" if board_layout == "board" else "wiki"
    )
    for ticket_id, status, claimed_by, touches in tickets:
        directory = board_root / "tickets" / status
        directory.mkdir(parents=True, exist_ok=True)
        ticket_path = directory / f"{ticket_id}-overlap.md"
        text = _ticket_text(pd, ticket_id, status=status, claimed_by=claimed_by,
                            touches=touches)
        # 라운드는 명세 밖 파일이고 준비가 예약한다([[ADR-0090]]) — 명세만 세우면 된다.
        ticket_path.write_text(text, encoding="utf-8", newline="\n")
        # 발행이 티켓마다 크기 1 묶음 기록을 만든다 — 준비는 라운드 예산을 그 기록에서만
        # 읽으므로 픽스처 board 도 같은 파일을 갖는다.
        write_cluster_records(
            board_root, ticket_id, base_branch="task/main", rounds=rounds,
        )

    lease_file = pm_home / ".project_manager" / ".local" / "worktree-leases.json"
    lease_file.parent.mkdir(parents=True, exist_ok=True)
    lease_file.write_text(
        # 검증 값은 이 픽스처의 관심사(touches 겹침 경고) 밖이라 없음으로 둔다.
        _json.dumps({"leases": [{
            "slot": "work/demo_1", "repo": "demo", "state": "leased", "verify": "none",
        }]}),
        encoding="utf-8",
    )
    monkeypatch.setattr(pd, "REPO", pm_home)
    prompt = workspace / "prompt.md"
    prompt.write_text("티켓 본문: 구현하라.", encoding="utf-8")
    return workspace, prompt


def _dev_argv(prompt: Path, workspace: Path, tmp_path: Path, *extra: str) -> list[str]:
    return [
        "--role", "developer", "--prompt-file", str(prompt),
        "--cwd", str(workspace), "--ticket", TARGET_TICKET,
        "--output-dir", str(tmp_path / "raw"), *extra,
    ]


# ── (a) 같은 세션 claimed 겹침 → 경고·rc 0 ─────────────────────────────────

def test_same_session_claimed_overlap_warns_and_does_not_block(
    pd, monkeypatch, tmp_path, capsys,
):
    """같은 세션 claimed 2건과 겹치면 한 블록에 둘 다 나오고 rc 는 그대로 0이다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION,
             ["work/demo_1/src/shared.py", "work/demo_1/src/only_mine.py"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9703", "claimed", SESSION,
             ["work/demo_1/src/only_mine.py", "work/demo_1/docs/other.md"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0 and fake.calls == ["codex"]        # never-block · 위임은 그대로 수행
    assert err.count(OVERLAP_HEADER) == 1             # 위임 1건 = 사전 경고 1블록
    assert "T-9702" in err and "T-9703" in err
    assert "src/shared.py" in err                     # 공유 경로는 정규화한 트리 좌표
    assert "src/only_mine.py" in err
    assert "docs/other.md" not in err                 # 겹치지 않는 선언은 안 싣는다
    assert "pm-config worktree add" in err            # 해결 방법


# ── (b) 겹침 0 → 무경고 ────────────────────────────────────────────────────

def test_disjoint_claimed_tickets_have_no_warning(pd, monkeypatch, tmp_path, capsys):
    """같은 세션이라도 touches 가 disjoint 면 경고하지 않는다(오탐 0)."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src/mine.py"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src/theirs.py"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER not in err
    assert CHANGED_OVERLAP_PREFIX not in err


# ── (c) 다른 세션 claimed 는 계산 제외 ─────────────────────────────────────

def test_other_session_claim_is_excluded(pd, monkeypatch, tmp_path, capsys):
    """`claimed_by` 가 다르면 같은 파일을 선언해도 이 트리를 공유하지 않는다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9702", "claimed", OTHER_SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9703", "claimed", None, ["work/demo_1/src/shared.py"]),
            ("T-9704", "open", SESSION, ["work/demo_1/src/shared.py"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER not in err
    for excluded in ("T-9702", "T-9703", "T-9704"):
        assert excluded not in err


# ── (d) 디렉토리 접두 겹침 (양방향) ────────────────────────────────────────

@pytest.mark.parametrize(
    ("target_touch", "other_touch", "expected_path"),
    [
        # 상대가 디렉토리를 선언한 경우 (T-0701 발단 구성: `tests/` ⊃ `tests/x.py`)
        ("work/demo_1/tests/test_x.py", "work/demo_1/tests", "tests/test_x.py"),
        # 대상이 디렉토리를 선언한 반대 경우
        ("work/demo_1/tests", "work/demo_1/tests/test_x.py", "tests/test_x.py"),
    ],
)
def test_directory_prefix_overlap_is_detected_both_ways(
    pd, monkeypatch, tmp_path, capsys, target_touch, other_touch, expected_path,
):
    """디렉토리 선언은 그 아래 파일을 덮는다 — 어느 쪽이 디렉토리든 겹침이다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, [target_touch]),
            ("T-9702", "claimed", SESSION, [other_touch]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err
    assert f"T-9702({other_touch})" in err            # 상대 **원 선언**을 그대로 보여준다
    assert f": {expected_path}" in err                # 공유 경로는 정규화한 좌표의 좁은 쪽


def test_windows_separator_touch_notation_is_normalized(pd, monkeypatch, tmp_path,
                                                        capsys):
    """`\\` 표기/`./` 접두 선언도 같은 경로로 정규화돼 겹침을 놓치지 않는다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["./work/demo_1/src/shared.py"]),
            ("T-9702", "claimed", SESSION, ["work\\demo_1\\src"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err
    assert "T-9702(work\\demo_1\\src)" in err        # 원 선언은 board 표기 그대로
    assert ": src/shared.py" in err                   # 비교/표시 좌표는 정규화한 트리 경로


# ── (e) 돌려받기 시점 — 겹친 파일이 실제로 변경됨 ──────────────────────────────

def test_changed_overlap_path_is_reported_after_delegation(
    pd, monkeypatch, tmp_path, capsys,
):
    """겹친 경로가 이 위임 시간창에 실제로 바뀌면 돌려받기 시점에 1줄이 더 나온다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src/shared.py"]),
        ],
    )
    fake = _WritingRun(workspace, writes=["src/shared.py"])
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err                      # 사전 경고
    assert CHANGED_OVERLAP_PREFIX in err              # 사후 1줄
    assert "src/shared.py" in err
    assert "다른 dev 산출 공존 여부" in err


def test_untouched_overlap_path_has_no_after_line(pd, monkeypatch, tmp_path, capsys):
    """겹침 선언만 있고 그 경로를 안 바꿨으면 사후 줄은 안 나온다(사전 경고만)."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION,
             ["work/demo_1/src", "work/demo_1/docs"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src/shared.py"]),
        ],
    )
    fake = _WritingRun(workspace, writes=["docs/note.md"])
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err
    assert CHANGED_OVERLAP_PREFIX not in err


# ── (f) dry-run 에도 사전 경고 ─────────────────────────────────────────────

def test_dry_run_still_shows_pre_warning(pd, monkeypatch, tmp_path, capsys):
    """미리보기에서 보는 것이 이 경고의 값이다 — 띄우기 전에 순차/슬롯 분리를 고른다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(
        pd, monkeypatch,
        _dev_argv(prompt, workspace, tmp_path, "--dry-run"),
        _enabled_conf(), fake,
    )
    captured = capsys.readouterr()

    assert rc == 0 and fake.calls == []               # 미실행
    assert OVERLAP_HEADER in captured.err
    assert "T-9702" in captured.err
    assert CHANGED_OVERLAP_PREFIX not in captured.err  # 돌려받기 시점 검사는 실행이 있어야 돈다


# ── board 구성 둘 · 역할 기준 · 실패 비차단 ──────────────────────────────────

def test_board_git_split_layout_is_read(pd, monkeypatch, tmp_path, capsys):
    """board-git 분리 구성(`.project_manager/board/tickets/`)에서도 claimed 를 읽는다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src"]),
        ],
        board_layout="board",
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err and "T-9702" in err


def test_read_only_role_is_not_subject_to_overlap_warning(
    pd, monkeypatch, tmp_path, capsys,
):
    """읽기 역할(researcher·code-reviewer)은 트리를 바꾸지 않는다 — 겹침 경고 대상이 아니다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src"]),
        ],
        rounds=("developer",),
    )
    conf = _enabled_conf(**{"delegate.researcher.harness": "codex",
                            "delegate.researcher.model": "gpt-r"})
    fake = _WritingRun(workspace)
    rc = _run_main(
        pd, monkeypatch,
        ["--role", "researcher", "--prompt-file", str(prompt),
         "--cwd", str(workspace), "--ticket", TARGET_TICKET,
         "--output-dir", str(tmp_path / "raw")],
        conf, fake,
    )
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER not in err


def test_overlap_calculation_failure_is_loud_but_nonblocking(
    pd, monkeypatch, tmp_path, capsys,
):
    """계산 실패를 조용히 삼키면 "겹침 0" 과 구분되지 않는다 — 1줄 남기고 계속한다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["work/demo_1/src/shared.py"]),
            ("T-9702", "claimed", SESSION, ["work/demo_1/src"]),
        ],
    )

    def _boom(*a, **k):
        raise delegate_errors.DelegateError("board 조회 불능")

    monkeypatch.setattr(delegate_scope_audit, "claimed_touch_overlaps", _boom)
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0 and fake.calls == ["codex"]
    assert "교집합 계산 실패" in err
    assert OVERLAP_HEADER not in err


# ── R1 수락한 지적: 좌표 규칙 하나 · 기준 격리 · 표시 상한 · 형식 경계 ─────────────

def test_mixed_slot_prefix_and_bare_notation_overlaps(pd, monkeypatch, tmp_path,
                                                      capsys):
    """F-001: 한쪽은 slot 접두, 다른 쪽은 무접두로 같은 파일을 선언해도 겹침이다.

    실 보드에는 두 표기가 공존한다(같은 상대경로가 양쪽 표기로 선언된 사례 실측). 표기 정규화만
    하고 비교하면 이 조합에서 교집합이 조용히 0이 된다 — 사전 검사도 사후 검사와 같은 normalizer 로
    이 workspace 좌표로 정규화한 뒤 비교해야 한다.
    """
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["src/shared.py"]),        # 무접두
            ("T-9702", "claimed", SESSION, ["work/demo_1/src"]),           # slot 접두
            ("T-9703", "claimed", SESSION, ["work/demo_1/src/shared.py"]), # 접두 + 같은 파일
        ],
    )
    fake = _WritingRun(workspace, writes=["src/shared.py"])
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err
    assert "T-9702" in err and "T-9703" in err
    assert ": src/shared.py" in err                   # 정규화한 좌표 하나로 만난다
    assert CHANGED_OVERLAP_PREFIX in err              # 사후 검사도 같은 좌표를 쓴다


def test_other_slot_declaration_is_not_a_false_overlap(pd, monkeypatch, tmp_path,
                                                       capsys):
    """다른 슬롯 선언(`work/other_2/...`)은 이 workspace 좌표로 정규화되지 않아 겹침이 아니다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["src/shared.py"]),
            ("T-9702", "claimed", SESSION, ["work/other_2/src/shared.py"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER not in err
    assert "T-9702" not in err


class _OverlapFailingScope:
    """범위-밖 검사는 성공하고 교집합 검사만 터지는 판정 모듈 대역(F-002 재현)."""

    def capture_worktree_state(self, *a, **k):
        return delegate_scope_rules.WorktreeState(())

    def head_moved(self, *a, **k):
        return False

    def out_of_scope_changes(self, *a, **k):
        return ("stray/out.txt",)

    def format_warning(self, paths):
        return delegate_scope_rules.format_warning(paths)

    def changed_status_paths(self, *a, **k):
        raise RuntimeError("좌표 해소 실패(교집합 검사)")

    def committed_paths(self, *a, **k):
        raise RuntimeError("좌표 해소 실패(교집합 검사)")


def test_out_of_scope_warning_survives_overlap_check_failure(pd, tmp_path, capsys, monkeypatch):
    """F-002: 새 검사(교집합)의 예외는 전파하되 **이미 출력된** 범위-밖 경고를 지우지 않는다."""
    override = _OverlapFailingScope()
    monkeypatch.setattr(delegate_scope_git, "capture_worktree_state", override.capture_worktree_state)
    monkeypatch.setattr(delegate_scope_rules, "head_moved", override.head_moved)
    monkeypatch.setattr(delegate_scope_git, "out_of_scope_changes", override.out_of_scope_changes)
    monkeypatch.setattr(delegate_scope_rules, "changed_status_paths", override.changed_status_paths)
    monkeypatch.setattr(delegate_scope_git, "committed_paths", override.committed_paths)
    audit = delegate_scope_audit.ScopeAudit(
        ("src",),                       # touches 검사 살아 있음
        delegate_scope_rules.WorktreeState(()),
        tmp_path,
        tmp_path,
        (),                             # 어댑터 검사는 등록 0(낮춤 경고만)
        ("src/shared.py",),             # 교집합 검사 입력 — 계산은 터진다
    )

    with pytest.raises(RuntimeError, match="교집합 검사"):       # 새 검사 실패는 전파
        delegate_scope_audit.report_scope_audit(audit, "developer")
    err = capsys.readouterr().err

    assert "=== ⚠ 위임 범위 밖 변경 ===" in err       # 기존 신호 보존
    assert "stray/out.txt" in err
    assert CHANGED_OVERLAP_PREFIX not in err


def test_overlap_warning_caps_ticket_and_path_lists(pd):
    """F-004: 목록은 8건까지만 싣고 나머지는 건수로 줄여 적는다."""
    overlaps = tuple(
        delegate_scope_audit.TicketTouchOverlap(
            f"T-97{index:02d}", SESSION,
            tuple(f"src/decl_{index}_{n}.py" for n in range(10)),
            tuple(f"src/path_{index}_{n}.py" for n in range(10)),
        )
        for index in range(10)
    )
    warning = delegate_scope_audit.format_touch_overlap_warning(TARGET_TICKET, overlaps)

    assert warning.count("∩") == 8                    # ticket 행 8개
    assert "… 외 2건의 ticket 이 더 겹칩니다" in warning
    assert "src/decl_0_7.py … 외 2건" in warning       # 선언 목록 상한
    assert "src/path_0_7.py … 외 2건" in warning       # 경로 목록 상한
    assert "src/path_0_8.py" not in warning


def test_changed_overlap_line_caps_paths(pd):
    """사후 1줄도 같은 상한을 쓴다 — 한 줄이 무한히 자라지 않는다."""
    line = delegate_scope_audit.format_changed_overlap_warning(
        tuple(f"src/f{n}.py" for n in range(12))
    )
    assert line.endswith("… 외 4건")
    assert "src/f8.py" not in line


def test_scalar_touches_ticket_is_skipped_without_blocking(pd, monkeypatch, tmp_path,
                                                           capsys):
    """F-006: 형식 불명 touches(스칼라)는 판정 보류 — 경고 0·비차단."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, ["src/shared.py"]),
            ("T-9702", "claimed", SESSION, "src/shared.py"),   # YAML 스칼라 선언
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0 and fake.calls == ["codex"]
    assert OVERLAP_HEADER not in err
    assert "교집합 계산 실패" not in err               # 예외가 아니라 판정 보류다


def test_scalar_touches_on_target_holds_judgment(pd, monkeypatch, tmp_path, capsys):
    """대상 ticket 쪽이 스칼라여도 같은 기준으로 정규화한다(경고 0·비차단)."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", SESSION, "src/shared.py"),
            ("T-9702", "claimed", SESSION, ["src/shared.py"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0 and fake.calls == ["codex"]
    assert OVERLAP_HEADER not in err


def test_slot_only_claimed_by_is_the_same_session(pd, monkeypatch, tmp_path, capsys):
    """F-006: legacy 슬롯-only `claimed_by`(user 토큰 없음)도 값이 같으면 같은 세션이다."""
    workspace, prompt = _overlap_workspace(
        tmp_path, monkeypatch, pd,
        tickets=[
            (TARGET_TICKET, "claimed", "main", ["src/shared.py"]),
            ("T-9702", "claimed", "main", ["work/demo_1/src"]),
            ("T-9703", "claimed", "other-slot", ["src/shared.py"]),
        ],
    )
    fake = _WritingRun(workspace)
    rc = _run_main(pd, monkeypatch, _dev_argv(prompt, workspace, tmp_path),
                   _enabled_conf(), fake)
    err = capsys.readouterr().err

    assert rc == 0
    assert OVERLAP_HEADER in err
    assert "같은 세션(main)" in err
    assert "T-9702" in err
    assert "T-9703" not in err                        # 다른 슬롯은 여전히 제외


# ── 순수 계산 단위 ─────────────────────────────────────────────────────────

def test_overlap_paths_union_is_sorted_and_deduplicated(pd):
    """돌려받기 시점 검사 입력은 정렬·중복 제거된 합집합이다(같은 경로 두 티켓에서 1회)."""
    overlaps = (
        delegate_scope_audit.TicketTouchOverlap("T-9702", SESSION, ("tests",), ("tests/b.py",)),
        delegate_scope_audit.TicketTouchOverlap("T-9703", SESSION, ("tests/b.py", "src"),
                              ("tests/b.py", "src/a.py")),
    )
    assert delegate_scope_audit.overlap_touch_paths(overlaps) == ("src/a.py", "tests/b.py")


def test_scalar_touches_frontmatter_is_format_unknown(pd, tmp_path):
    """스칼라 `touches:` 는 board 형식 판정에서 None(판정 보류)이다 — 픽스처 의미 고정."""
    coordinates = repo_coordinates
    assert ticket_rules._normalized_touches("src/pay.py") is None
    assert delegate_scope_audit._touch_notations(
        "src/pay.py", pm_root=tmp_path, workspace=tmp_path,
    ) is None
    assert delegate_scope_audit._touch_notations(
        ["src/pay.py"], pm_root=tmp_path, workspace=tmp_path,
    ) == (("src/pay.py", "src/pay.py"),)


def test_touch_path_overlap_is_prefix_aware_on_segment_boundaries(pd):
    """접두 판정은 세그먼트 경계다 — `tests` 는 `tests_extra` 를 덮지 않는다."""
    assert ticket_rules._touch_paths_overlap("tests", "tests/x.py")
    assert ticket_rules._touch_paths_overlap("tests/x.py", "tests")
    assert ticket_rules._touch_paths_overlap("tests/x.py", "tests/x.py")
    assert not ticket_rules._touch_paths_overlap("tests", "tests_extra/x.py")
    assert not ticket_rules._touch_paths_overlap("tests/x.py", "tests/y.py")
