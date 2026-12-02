"""T-0750 — 라운드 파일 1개 왕복(prepare/collect)과 run 닫힘 경계 [[ADR-0090]].

여기서 지키는 성질은 넷이다.
  (1) 에이전트가 쓸 수 있는 돌려받기 대상 파일은 run 당 정확히 하나다.
  (2) 돌려받기는 PM 홈 기록에 준비 기록이 있는 경로만 받는다(신뢰 뿌리는 슬롯 밖이다).
  (3) 돌려받기 성공 = run-dir 삭제 = run 닫힘 — 같은 run 은 다시 돌려받지 않는다.
  (4) 빈 양식 그대로인 산출은 board 를 바꾸지 않는다(경고만 · 막는 검사가 아니다).

단일 파일 컨테이너 때문에 있던 장치(확정·성장 기록·사본 MAC·baseline·절 밖 대조·transfer·
차등 판정·반사실 프로브)는 [[ADR-0090]] 로 사라졌다 — 그 성질을 재는 테스트는 옮기지 않고
지웠고, 여기서는 부재를 심볼 grep 으로 못박는다.
"""
from __future__ import annotations

from pm_engine.domain import install_rules

from pm_engine.infra import ticket_store
from pm_engine.app import round_form

from pm_engine.app import delegate_channel
from pm_engine.cli import delegate_cmd
from pm_engine.app import reviewer_collect

from pm_engine.infra import delegate_copy_git
from pm_engine.infra import delegate_copy_store
from pm_engine.app import delegate_execute
from pm_engine.app import delegate_collect
from pm_engine.app import delegate_prepare
from pm_engine.app import delegate_prompt
from pm_engine.domain import delegate_rounds
from pm_engine.infra import review_command
from pm_engine.domain import review_contract
from pm_engine.app import review_evidence

from pm_engine.infra.harness import delegate_env
from pm_engine.infra.harness import delegate_temp
from pm_engine.infra.harness import delegate_transport

from pm_engine.app import round_maintenance


import argparse
import contextlib
import importlib.util
import json
import os
import shlex
import shutil
import stat
import subprocess
import sys
import threading
import unittest.mock
from pathlib import Path

from pm_engine.infra import repo_files

import pytest

from _test_exec import python_argv_command
from _win_skip import _can_symlink as can_symlink, posix_mode_supported
from pm_engine.infra import conf_store, pm_paths, raw_output, ticket_store
from conftest import write_cluster_records
from pm_engine.domain import delegate_errors, design_rules, review_form, review_state, round_rules, verify_rules
from pm_engine.infra import delegate_records, round_store
from pm_engine.app import round_form

from pm_engine.infra import fs
from pm_engine.cli import delegate_run as cli_delegate_run

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
PM_DELEGATE = TOOLS / "pm_delegate.py"

# 단일 파일 컨테이너 보정 장치의 심볼 — 하나라도 살아 있으면 삭제가 절반만 된 것이다.
DELETED_SYMBOLS = (
    "_ticket_growth_sections", "_append_ticket_growth_section", "_ticket_role_section",
    "seal_for", "parse_ticket_seals", "verify_ticket_seals", "backfill_ticket_seals",
    "_ticket_seal_line", "_upsert_ticket_seal", "ticket_growth_misplaced_seal_keys",
    "require_sealed_growth_before_write", "ticket_growth_seal_recovery_guidance",
    "TICKET_GROWTH_MIGRATION_STAMP_NAME", "ticket_growth_dir",
    "ticket_growth_dir_for_ticket_path",
    "ticket_growth_stamp_path", "ticket_growth_migration_stamped",
    "ticket_growth_record_line",
    "verify_ticket_growth",
    "format_ticket_growth_problems", "append_ticket_growth_records",
    "ticket_growth_migration_pending",
    "maybe_stamp_ticket_growth_migration", "ticket_growth_section_seed_is_unedited",
    "TICKET_COPY_TRUST_REL_ROOT",
    "TICKET_COPY_BASELINE_NAME", "TICKET_COPY_METADATA_NAME", "TICKET_COPY_TAG_NAME",
    "TICKET_COPY_METADATA_VERSION", "TICKET_COPY_HMAC_DOMAIN", "_ticket_copy_tag",
    "_ticket_copy_metadata_bytes", "_load_ticket_copy_plan", "_secure_ticket_trust_dir",
    "_resolve_ticket_copy_capability",
    "_read_machine_files",
    "_pm_review_probe_section_text", "_pm_review_probe_self_check",
    "_pm_review_probe_section_content",
    "_pm_review_outside_sections_text", "_pm_review_refused_section_keys",
    "_cmd_ticket_seal_backfill", "_seal_backfill_one", "_SEAL_BACKFILL_STATUSES",
)


@pytest.fixture(autouse=True)
def _isolate_round_sync(monkeypatch):
    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths",
                        round_maintenance._rounds_mutation_sync_paths)


def _load_pd():
    spec = importlib.util.spec_from_file_location("pm_delegate_rounds", PM_DELEGATE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_python_argv_command_preserves_spaced_windows_interpreter_argv(monkeypatch):
    """POSIX에서도 Windows interpreter의 공백·backslash argv 손상을 재현한다."""
    interpreter = r"C:\Users\qa user\Python\python.exe"
    monkeypatch.setattr(sys, "executable", interpreter)

    command = python_argv_command("-m", "pytest", r"tests\test sample.py")

    assert shlex.split(command) == [
        interpreter, "-m", "pytest", r"tests\test sample.py",
    ]


@pytest.fixture
def pd():
    originals = [
        (delegate_rounds, 'cluster_round_sequence', delegate_rounds.cluster_round_sequence),
        (review_contract, 'parse_architect_tests', review_contract.parse_architect_tests),
        (review_evidence, 'architect_tests_from_rounds', review_evidence.architect_tests_from_rounds),
        (delegate_copy_git, '_developer_round_changed_paths', delegate_copy_git._developer_round_changed_paths),
        (review_evidence, 'delegate_verification', review_evidence.delegate_verification),
        (delegate_rounds, 'parse_developer_regression_record', delegate_rounds.parse_developer_regression_record),
    ]
    module = _load_pd()

    # 이 파일은 라운드 사본·기록·돌려받기의 낮은 층 단위 계약을 각 role 좌석으로
    # 격리해 검증한다. 출하 고정 4자리 수열 계약은 test_round_budget.py가 실
    # cluster_round_sequence로 전수 검증하므로, 이 transport 픽스처에서는 기록 count를
    # 엣 수열로 편다. 제품 코드의 고정 수열 판정을 우회하는 출하 경로는 아니다.
    def _transport_round_sequence(budget, *, cluster):
        del cluster
        return tuple(
            role
            for role, key in delegate_rounds.CLUSTER_BUDGET_ROLE_SEQUENCE
            for _ in range(int(budget.get(key, 0)))
        )

    delegate_rounds.cluster_round_sequence = _transport_round_sequence

    # T-0871부터 developer 준비/돌려받기는 architect가 정한 실제 테스트 계약과
    # 그 테스트 파일의 단계별 diff 연결을 함께 요구한다. 이 파일은 T-0750의
    # 사본·기록·돌려받기 저수준 계약을 검증하며, 새 계약 자체는
    # test_round_budget.py / test_pm_review_accepted.py가 실 입력으로 검증한다.
    # 따라서 여기의 옛 단일-role 픽스처에는 한 개의 유효 계약을 주입해
    # 운송 계층의 관측이 상위 단계 계약 부재 때문에 가려지지 않게 한다.
    transport_test = review_contract.ArchitectTest(
        id="AT-TRANSPORT",
        target="tests/test_pm_delegate_rounds.py",
        command=python_argv_command("--version"),
        expected="Python",
        negative="명령 실패 또는 Python 표시 누락은 거부",
    )
    real_parse_architect_tests = review_contract.parse_architect_tests

    def _transport_parse_architect_tests(text):
        try:
            parsed = real_parse_architect_tests(text)
        except delegate_errors.DelegateError as exc:
            if (
                "block 정확히 1개" in str(exc)
                or "placeholder" in str(exc)
            ):
                return (transport_test,)
            raise
        return (transport_test,) if parsed is None else parsed

    review_contract.parse_architect_tests = _transport_parse_architect_tests
    real_architect_tests_from_rounds = review_evidence.architect_tests_from_rounds

    def _transport_architect_tests(rounds, *, required):
        try:
            return real_architect_tests_from_rounds(rounds, required=required)
        except delegate_errors.DelegateError as exc:
            if required and (
                "architect 테스트 계약이 없습니다" in str(exc)
                or "placeholder" in str(exc)
            ):
                return (transport_test,)
            raise

    real_changed_paths = delegate_copy_git._developer_round_changed_paths

    def _transport_changed_paths(repo_root, *, base_rev):
        return real_changed_paths(repo_root, base_rev=base_rev) | {
            transport_test.target,
        }

    review_evidence.architect_tests_from_rounds = _transport_architect_tests
    delegate_copy_git._developer_round_changed_paths = _transport_changed_paths
    # 이 픽스처의 슬롯은 대여 행이 없는 폴더다 — 검증 값 해소는 운송 관심사 밖이라 명령 실행으로 고정한다.
    review_evidence.delegate_verification = lambda _home, _tree: review_evidence.DelegateVerification(
        "transport", verify_rules.Resolved(
            verify_rules.VerifyValue(verify_rules.METHOD_COMMAND, python_argv_command("--version")),
            verify_rules.LAYER_REPO,
        ),
    )
    delegate_rounds.parse_developer_regression_record = lambda _text: delegate_rounds.DeveloperRegressionRecord(
        python_argv_command("--version"), "rc=0 · transport fixture green",
    )
    yield module
    for owner, name, value in originals:
        setattr(owner, name, value)


def _git(cwd: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", "-C", str(cwd), *args], capture_output=True, text=True,
        encoding="utf-8", errors="replace", check=False,
    )


# 설계 근거 통과 조건이 인정하는 `design: done` 의 짝 — 4항목이 값으로 채워진 설계 절.
_FILLED_DESIGN_SECTION = (
    "## 설계\n"
    "- **경계 실측**: 진입점 3개 실측\n"
    "- **불변식**: 기록 없는 건너뜀 0\n"
    "- **표면 상한**: 판정 함수 1개\n"
    "- **테스트 전략**: 정상 3경로·실패 4형상\n"
)


def _fix_contract(finding_id: str) -> dict[str, str]:
    """현행 reviewer v3 finding에 필요한 실행 가능한 최소 수정 계약."""
    return {
        "location": ".project_manager/tools/pm_delegate.py:collect_ticket_copy",
        "failure": f"{finding_id} 재현에서 돌려받기 계약이 기대와 다름",
        "design": f"{finding_id} 범위만 수정하고 기존 기록 불변식 보존",
        "test": "tests/test_pm_delegate_rounds.py",
        "command": python_argv_command("--version"),
        "expected": "Python",
    }


def _spec_text(ticket: str, *, status: str = "claimed", body: str = "") -> str:
    return (
        "---\n"
        f"id: {ticket}\n"
        "title: 라운드 왕복\n"
        f"status: {status}\n"
        "created: '2026-08-18'\n"
        "created_by: test\n"
        "claimed_by: test/slot\n"
        "claimed_at: '2026-08-18T00:00:00+00:00'\n"
        "completed_at: null\n"
        "depends_on: []\n"
        "blocks: []\n"
        "touches: []\n"
        "estimate: medium\n"
        "design: done\n"
        "tags: []\n"
        "---\n"
        f"# {ticket}\n\n## 목표\n라운드 사이드카 왕복.\n\n"
        + _FILLED_DESIGN_SECTION + body
    )


def _fixture_board(pd, pm_home: Path, sync_log: list | None = None):
    board = repo_files.load_module(
        pm_home / ".project_manager" / "tools" / "board.py",
        "board.py",
    )
    board.REPO = pm_home

    def _sync(_home, message, paths):
        if sync_log is not None:
            sync_log.append((message, [Path(item) for item in paths]))
        return True

    round_maintenance._rounds_mutation_sync_paths = _sync
    return board


def _seed_pm_home(pm_home: Path) -> Path:
    """PM 홈 한 벌(board 데이터 자리 + 엔진 사본) — 반환은 claimed 티켓 디렉터리."""
    pm_tools = pm_home / ".project_manager" / "tools"
    pm_tools.mkdir(parents=True)
    for source in TOOLS.glob("*.py"):
        shutil.copy2(source, pm_tools / source.name)
    tickets = pm_home / ".project_manager" / "wiki" / "tickets" / "claimed"
    tickets.mkdir(parents=True)
    (pm_home / ".project_manager" / ".local").mkdir(parents=True)
    return tickets


def _set_git_identity(monkeypatch, name: str) -> None:
    monkeypatch.setenv("GIT_AUTHOR_NAME", name)
    monkeypatch.setenv("GIT_AUTHOR_EMAIL", f"{name}@test.invalid")
    monkeypatch.setenv("GIT_COMMITTER_NAME", name)
    monkeypatch.setenv("GIT_COMMITTER_EMAIL", f"{name}@test.invalid")


@pytest.fixture
def rounds_env(tmp_path, pd, monkeypatch):
    """PM 홈(board 데이터+엔진 사본)과 ignore 된 슬롯 git 트리 한 쌍.

    슬롯은 자기 `.git` 디렉터리를 가진 **임베드 구성**이다 — 사본 루트 ignore 정본이 tracked
    `.project_manager/.gitignore` 인 갈래. 비임베드 풀 슬롯 갈래는 `pool_env` 가 태운다.
    """
    pm_home = tmp_path / "pm-home"
    slot = tmp_path / "slot"
    tickets = _seed_pm_home(pm_home)
    slot.mkdir()
    assert _git(slot, "init", "-q").returncode == 0
    slot_ignore = slot / ".project_manager" / ".gitignore"
    slot_ignore.parent.mkdir()
    slot_ignore.write_text(".local/\n", encoding="utf-8", newline="\n")
    (slot / "tracked.txt").write_text("seed\n", encoding="utf-8", newline="\n")
    assert _git(slot, "add", "tracked.txt", ".project_manager/.gitignore").returncode == 0
    _set_git_identity(monkeypatch, "rounds")
    assert _git(slot, "commit", "-qm", "seed").returncode == 0
    sync_log: list = []
    _fixture_board(pd, pm_home, sync_log)
    return pm_home, slot, tickets, sync_log


@pytest.fixture
def pool_env(tmp_path, pd, monkeypatch):
    """두-git 풀 구성 — PM 홈 안 bare(`.repos/app.git`)와 그 bare 가 판 linked worktree 슬롯.

    슬롯에는 `.project_manager` 가 **없다**(채택자 앱 저장소 실구성 · finance 제보 R1). 이
    구성의 사본 루트 ignore 정본은 그 bare 의 `info/exclude` 이고, 규칙은 케이스가 심는다.
    반환은 `(pm_home, slot, tickets, bare_exclude)`.
    """
    pm_home = tmp_path / "pm-home"
    tickets = _seed_pm_home(pm_home)
    _set_git_identity(monkeypatch, "pool")
    seed = tmp_path / "seed"
    seed.mkdir()
    assert _git(seed, "init", "-q").returncode == 0
    (seed / "tracked.txt").write_text("seed\n", encoding="utf-8", newline="\n")
    assert _git(seed, "add", "tracked.txt").returncode == 0
    assert _git(seed, "commit", "-qm", "seed").returncode == 0
    bare = pm_home / ".repos" / "app.git"
    bare.parent.mkdir(parents=True)
    assert _git(tmp_path, "clone", "-q", "--bare", str(seed), str(bare)).returncode == 0
    slot = pm_home / "work" / "app_1"
    slot.parent.mkdir(parents=True)
    assert _git(bare, "worktree", "add", "-q", "-b", "app_1", str(slot), "HEAD").returncode == 0
    assert not (slot / ".project_manager").exists()
    sync_log: list = []
    _fixture_board(pd, pm_home, sync_log)
    return pm_home, slot, tickets, bare / "info" / "exclude"


# 이 파일의 티켓은 `cluster` 필드가 없는 크기 1 묶음이다 — 준비는 예산·순서를 그 묶음
# 기록에서만 읽으므로, 명세를 쓰는 자리가 기록도 함께 쓴다. `rounds` 는 그 티켓이 예약할
# 라운드 역할 순서다(기록 예산 = 그 수열).
_CLUSTER_RECORD_BASE_BRANCH = "task/main"


def _declare_rounds(tickets: Path, members, rounds, *, cluster: str | None = None) -> Path:
    """묶음 기록을 board 자리에 쓴다 — 예산은 예약 계획 그대로.

    `cluster` 를 생략하면 그 티켓의 크기 1 묶음(`C-<티켓>`)이다.
    """
    return write_cluster_records(
        tickets.parent.parent, members, base_branch=_CLUSTER_RECORD_BASE_BRANCH,
        cluster=cluster, rounds=rounds,
    )


def _write_spec(
    tickets: Path, ticket: str, *, rounds=("developer",), cluster_record: bool = True, **kwargs,
) -> Path:
    """명세(+ 기본으로 크기 1 묶음 기록) 1건 — `cluster_record=False` 는 묶음 기록이 없는 티켓이다."""
    path = tickets / f"{ticket}-rounds.md"
    path.write_text(_spec_text(ticket, **kwargs), encoding="utf-8", newline="\n")
    if cluster_record:
        _declare_rounds(tickets, ticket, rounds)
    return path


def _copy_root(pd, tree: Path, ticket: str) -> Path:
    """그 티켓의 **크기 1 묶음** run 들이 사는 자리 — `<사본 루트>/C-<티켓>/`.

    준비 단위가 묶음이라 run-dir 은 묶음 키로 갈리고 그 안에서 티켓별 자리를 갖는다. 티켓
    하나짜리 준비도 같은 규약을 쓴다(특례 없음).
    """
    return tree / delegate_records.TICKET_COPY_REL_ROOT / f"C-{ticket}"


def _rounds_dir(pm_home: Path, ticket: str) -> Path:
    return (
        pm_home / ".project_manager" / "wiki" / "tickets" / "rounds" / ticket
    )


def _record_rows(pm_home: Path) -> list[dict]:
    path = (
        pm_home / ".project_manager" / ".local" / "delegate-rounds.jsonl"
    )
    if not path.exists():
        return []
    return [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines() if line.strip()
    ]


# ── 준비 → 편집 → 돌려받기 왕복 ────────────────────────────────────────────────

def test_prepare_lays_one_writable_round_and_read_only_inputs(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7001")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7001", role="developer", cwd=slot, )

    assert plan.ordinal == 1
    assert plan.path.name == "01-developer.md"
    assert plan.board_path == _rounds_dir(pm_home, "T-7001") / "01-developer.md"
    # board 예약본과 슬롯 사본은 같은 bytes 다(빈 양식).
    assert plan.path.read_bytes() == plan.board_path.read_bytes()
    # run-dir 안에서 쓸 수 있는 파일은 라운드 하나뿐이고 나머지는 읽기 전용 입력이다.
    names = sorted(item.name for item in plan.run_dir.iterdir())
    assert names == ["01-developer.md", "rounds", "spec.md"]
    assert (plan.run_dir / "spec.md").read_text(encoding="utf-8") == (
        (tickets / "T-7001-rounds.md").read_text(encoding="utf-8")
    )
    assert list((plan.run_dir / "rounds").iterdir()) == []   # 첫 라운드 — 이전 산출 없음
    if posix_mode_supported():
        assert stat.S_IMODE(plan.path.stat().st_mode) == 0o600
        assert stat.S_IMODE((plan.run_dir / "spec.md").stat().st_mode) == 0o400
    row = _record_rows(pm_home)[-1]
    assert row["ticket"] == "T-7001" and row["role"] == "developer"
    assert row["ordinal"] == 1 and row["collected_at"] is None
    assert Path(row["copy"]) == plan.path
    assert (pm_home / row["board_rel"]) == plan.board_path


def test_rounds_record_append_holds_the_record_lock(pd, rounds_env, monkeypatch):
    """위임 라운드 기록 한 행 덧붙이기는 기록 옆 `.lock` 배타 락 안에서 돈다 — 준비·돌려받기가 나란히 와도 줄을 잃지 않는다.

    O_APPEND 는 POSIX 에서만 프로세스 사이 원자다(Windows 는 끝으로 옮기기와 쓰기가 따로)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7031")
    events: list[tuple[str, str]] = []
    real_lock, real_append = delegate_copy_store.fs.exclusive_file_lock, delegate_copy_store.fs.append_atomic

    @contextlib.contextmanager
    def recording_lock(lock_path, **kwargs):
        with real_lock(lock_path, **kwargs):
            events.append(("lock", Path(lock_path).name))
            yield
            events.append(("unlock", Path(lock_path).name))

    def recording_append(path, text, **kwargs):
        events.append(("append", Path(path).name))
        real_append(path, text, **kwargs)

    monkeypatch.setattr(delegate_copy_store.fs, "exclusive_file_lock", recording_lock)
    monkeypatch.setattr(delegate_copy_store.fs, "append_atomic", recording_append)
    delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7031", role="developer", cwd=slot, )

    record = delegate_copy_store.delegate_records.DELEGATE_ROUNDS_RECORD_REL_PATH.name
    appends = [index for index, event in enumerate(events) if event == ("append", record)]
    assert appends, events
    for index in appends:
        assert events[index - 1] == ("lock", record + ".lock")
        assert events[index + 1] == ("unlock", record + ".lock")
    assert _record_rows(pm_home)[-1]["ticket"] == "T-7031"


def test_collect_replaces_board_round_and_closes_the_run(pd, rounds_env):
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7002")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7002", role="developer", cwd=slot, )
    produced = plan.path.read_text(encoding="utf-8") + "\n## 변경 파일\n- 실산출\n"
    plan.path.write_text(produced, encoding="utf-8", newline="")

    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )

    assert result.changed is True and result.sync_ready is True
    assert plan.board_path.read_text(encoding="utf-8") == produced
    assert not plan.run_dir.exists()          # run 닫힘 = 다시 돌려받기 없음
    assert sync_log[-1][0] == "ticket-collect T-7002 developer"
    assert sync_log[-1][1] == [plan.board_path]
    assert _record_rows(pm_home)[-1]["collected_at"] is not None


def test_closed_run_cannot_be_collected_again(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7003")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7003", role="developer", cwd=slot, )
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n산출\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )

    # run-dir 이 없다 = run 이 닫혔다. 별도 "이미 돌려받음" 판정 없이 경로에서 자연 실패한다.
    with pytest.raises(delegate_errors.DelegateError, match="경로 검사 실패|읽기 실패"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


def test_unprepared_path_is_refused_before_any_read(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7004")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7004", role="developer", cwd=slot, )
    smuggled = plan.run_dir / "02-developer.md"
    smuggled.write_text("## 리뷰\n밀반입\n", encoding="utf-8", newline="\n")

    with pytest.raises(delegate_errors.DelegateError, match="준비 기록 없음"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=smuggled, cwd=slot, )


@pytest.mark.skipif(not can_symlink(), reason="symlink 생성 능력이 없는 환경")
def test_symlinked_copy_root_is_refused(pd, rounds_env, tmp_path):
    """사본 루트로 가는 길목을 symlink 로 갈아끼우면 돌려받지 않는다(이식 경계 함수)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7016")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7016", role="developer", cwd=slot, )
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n산출\n",
        encoding="utf-8", newline="",
    )
    root = slot / delegate_records.TICKET_COPY_REL_ROOT
    decoy = tmp_path / "decoy"
    shutil.move(str(root), str(decoy))
    os.symlink(decoy, root, target_is_directory=True)

    with pytest.raises(delegate_errors.DelegateError, match="symlink/비-directory 거부"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


@pytest.mark.skipif(not can_symlink(), reason="symlink 생성 능력이 없는 환경")
def test_symlink_round_file_is_refused(pd, rounds_env, tmp_path):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7005")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7005", role="developer", cwd=slot, )
    outside = tmp_path / "outside.md"
    outside.write_text("## 리뷰\n남의 파일\n", encoding="utf-8", newline="\n")
    plan.path.unlink()
    os.symlink(outside, plan.path)

    if not hasattr(os, "O_NOFOLLOW"):
        pytest.skip("O_NOFOLLOW 없는 플랫폼 — 이식 경계 함수 동작이 다름")
    with pytest.raises(delegate_errors.DelegateError, match="읽기 실패"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


# ── 산출 없음(빈 양식 그대로) ─────────────────────────────────────────────────

def test_unedited_seed_warns_keeps_run_dir_and_leaves_board_untouched(
        pd, rounds_env, capsys):
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7006", rounds=("code-reviewer",))
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7006", role="code-reviewer", cwd=slot, )
    before = plan.board_path.read_bytes()

    before_sync = list(sync_log)

    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )

    assert result.changed is False
    assert plan.board_path.read_bytes() == before
    assert plan.run_dir.exists() and plan.path.exists()
    assert sync_log == before_sync
    assert "산출 없음" in capsys.readouterr().err
    assert _record_rows(pm_home)[-1]["collected_at"] is None


def test_crlf_slot_round_is_still_judged_unedited(pd, rounds_env, capsys):
    """CRLF 로 돌아온 같은 빈 양식을 '편집됨' 으로 읽으면 산출 없는 라운드가 위장된다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7007")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7007", role="developer", cwd=slot, )
    seed = plan.path.read_text(encoding="utf-8")
    plan.path.write_bytes(seed.replace("\n", "\r\n").encode("utf-8"))

    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )

    assert result.changed is False
    assert "산출 없음" in capsys.readouterr().err


# ── 순번·병렬·resume ──────────────────────────────────────────────────────

def test_same_ticket_same_role_parallel_runs_get_distinct_ordinals(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7008", rounds=("developer", "developer"))
    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7008", role="developer", cwd=slot, )
    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7008", role="developer", cwd=slot, )

    assert (first.ordinal, second.ordinal) == (1, 2)
    assert first.run_dir != second.run_dir
    assert sorted(
        item.name for item in _rounds_dir(pm_home, "T-7008").iterdir()
    ) == ["01-developer.md", "02-developer.md"]
    # 두 번째 준비는 첫 라운드를 읽기 전용 입력으로 깐다.
    assert (second.run_dir / "rounds" / "01-developer.md").exists()


def test_resume_after_collect_opens_a_new_round(pd, rounds_env):
    """이어 시키는 것은 다시 돌려받기가 아니라 새 라운드다(`transfer_from` 이 사라진 자리)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7009", rounds=("developer", "developer"))
    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7009", role="developer", cwd=slot, )
    first.path.write_text(
        first.path.read_text(encoding="utf-8") + "\n1라운드 산출\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=first.path, cwd=slot, )

    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7009", role="developer", cwd=slot, )
    assert second.ordinal == 2
    assert "1라운드 산출" in (
        second.run_dir / "rounds" / "01-developer.md"
    ).read_text(encoding="utf-8")


def test_ordinal_is_ticket_global_across_roles(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7010", rounds=("developer", "code-reviewer"))
    dev = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7010", role="developer", cwd=slot, )
    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7010", role="code-reviewer", cwd=slot, )
    assert (dev.ordinal, reviewer.ordinal) == (1, 2)
    assert reviewer.board_path.name == "02-code-reviewer.md"


# ── 상태 검사 · ignore 검증 ─────────────────────────────────────────────

def test_done_ticket_is_refused_for_prepare(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    done = tickets.parent / "done"
    done.mkdir()
    path = done / "T-7011-rounds.md"
    path.write_text(_spec_text("T-7011", status="done"), encoding="utf-8", newline="\n")

    with pytest.raises(delegate_errors.DelegateError, match="open/claimed 또는 draft×architect"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7011", role="developer", cwd=slot, )


def test_draft_ticket_allows_architect_only(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    drafts = tickets.parent / ".drafts"
    drafts.mkdir()
    (drafts / "T-7012-rounds.md").write_text(
        _spec_text("T-7012", status="draft"), encoding="utf-8", newline="\n",
    )
    _declare_rounds(tickets, "T-7012", ("architect",))

    with pytest.raises(delegate_errors.DelegateError, match="draft×architect"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7012", role="developer", cwd=slot, )
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7012", role="architect", cwd=slot, )
    assert plan.board_path.name == "01-architect.md"


def test_slot_without_tracked_ignore_rule_is_refused(pd, rounds_env):
    """[[T-0704]] — 사본 루트를 숨기는 규칙이 정본 위치·tracked 여야 한다(유지)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7013")
    assert _git(slot, "rm", "-q", "--cached", ".project_manager/.gitignore").returncode == 0

    with pytest.raises(delegate_errors.DelegateError, match="untracked"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7013", role="developer", cwd=slot, )


# ── 사본 루트 ignore 정본은 구성마다 하나 ([[T-0903]]) ─────────────────────


def _add_bare_exclude_rule(exclude: Path, rule: str) -> None:
    """bare `info/exclude` 에 규칙 한 줄을 더한다(clone 이 깐 기본 내용 뒤)."""
    exclude.parent.mkdir(parents=True, exist_ok=True)
    with exclude.open("a", encoding="utf-8", newline="\n") as handle:
        handle.write(f"{rule}\n")


def test_prepare_accepts_a_pool_slot_ignored_by_the_bare_exclude(pd, pool_env):
    """[[T-0903]] — 비임베드 풀 슬롯의 정본은 그 풀 bare 의 `info/exclude` 다.

    앱 저장소에 `.project_manager` 가 없는 구성은 tracked 정본을 가질 수 없어, 정본을 파일
    경로 하나로 못박은 [[T-0704]] 판정으로는 구조적으로 통과할 수 없었다(finance 제보 R1).
    """
    pm_home, slot, tickets, exclude = pool_env
    _write_spec(tickets, "T-7920")
    _add_bare_exclude_rule(exclude, delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE)

    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7920", role="developer", cwd=slot, )

    assert plan.path.is_file()
    # 프레임워크 파일을 앱 저장소에 두지 않고 통과한다 — 이 파일이 생기면 임베드 구성이라
    # 이 케이스가 무효가 된다.
    assert not (slot / ".project_manager" / ".gitignore").exists()


def test_prepare_refuses_a_pool_slot_whose_bare_exclude_lacks_the_rule(pd, pool_env):
    """[[T-0903]] — 규칙 부재는 거부이고, 문구는 정본 파일 실경로와 규칙 문자열을 싣는다."""
    pm_home, slot, tickets, exclude = pool_env
    _write_spec(tickets, "T-7921")

    with pytest.raises(delegate_errors.DelegateError) as absent:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7921", role="developer", cwd=slot, )
    assert str(exclude) in str(absent.value)
    assert delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE in str(absent.value)

    # 손으로 넣은 옛 규칙(더 좁은 문자열 · adopter#0 bare 실측)도 정본이 아니다 — 구성마다
    # 정본이 정확히 하나이고, 문자열이 다르면 통과하지 않는다.
    _add_bare_exclude_rule(exclude, "/.project_manager/.local/delegate-ticket-copies/")
    with pytest.raises(delegate_errors.DelegateError) as narrow:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7921", role="developer", cwd=slot, )
    assert str(exclude) in str(narrow.value)
    assert delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE in str(narrow.value)


def test_pool_slot_judgment_ignores_a_tracked_nested_gitignore(pd, pool_env):
    """[[T-0903]] — 풀 갈래의 판정 입력은 bare 규칙 존재뿐이다(check-ignore 출처가 아니다).

    중첩 `.gitignore` 는 `info/exclude` 보다 우선순위가 높아 check-ignore 출처를 가로챈다.
    출처로 판정하면 bare 규칙이 없는 풀도 그 파일 하나로 우연히 통과한다(adopter#0 슬롯 실측).
    """
    pm_home, slot, tickets, exclude = pool_env
    _write_spec(tickets, "T-7922")
    nested = slot / ".project_manager" / ".gitignore"
    nested.parent.mkdir(parents=True)
    nested.write_text(".local/\n", encoding="utf-8", newline="\n")
    assert _git(slot, "add", ".project_manager/.gitignore").returncode == 0
    observed = _git(slot, "check-ignore", "-v", ".project_manager/.local/probe")
    assert observed.stdout.startswith(".project_manager/.gitignore:")

    with pytest.raises(delegate_errors.DelegateError) as refused:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7922", role="developer", cwd=slot, )
    assert str(exclude) in str(refused.value)

    # 같은 슬롯이 bare 규칙을 얻으면 통과한다(이관 뒤 adopter#0 구성).
    _add_bare_exclude_rule(exclude, delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE)
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7922", role="developer", cwd=slot, )
    assert plan.path.is_file()


def test_prepare_refuses_a_pool_slot_whose_copy_root_is_not_actually_ignored(pd, pool_env):
    """[[T-0903]] — 풀 갈래도 사본 루트가 **실제로 무시되는지**를 규칙 존재와 함께 요구한다.

    슬롯 안 `.gitignore` 는 bare `info/exclude` 보다 우선순위가 높아 정본 규칙을 부정 규칙
    한 줄로 뒤집을 수 있다. 규칙 존재만 보면 그 구성이 통과해, run-dir 이 무시되지 않은 채
    돌려받기의 `add -A` 에 실린다(임베드 갈래는 같은 상태를 이미 거부한다).
    """
    pm_home, slot, tickets, exclude = pool_env
    _write_spec(tickets, "T-7924")
    _add_bare_exclude_rule(exclude, delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE)
    negation = slot / ".gitignore"
    negation.write_text(
        f"!{delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE}\n", encoding="utf-8", newline="\n",
    )
    assert _git(slot, "add", ".gitignore").returncode == 0
    assert _git(slot, "commit", "-qm", "negate").returncode == 0
    probe = ".project_manager/.local/delegate-ticket-copies/probe/run/T-7924/spec.md"
    assert _git(slot, "check-ignore", "-v", probe).returncode == 1

    with pytest.raises(delegate_errors.DelegateError) as refused:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7924", role="developer", cwd=slot, )
    # 규칙은 bare 에 있다 — 거부 사유는 "규칙 부재" 가 아니라 "실제로 무시되지 않음" 이고,
    # 문구는 정본 파일 실경로와 규칙 문자열을 그대로 싣는다.
    assert "실제로 무시되지 않음" in str(refused.value)
    assert str(exclude) in str(refused.value)
    assert delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE in str(refused.value)

    # 부정 규칙을 지우면 같은 bare 규칙으로 통과한다 — 정상 풀의 오차단은 0 이다.
    assert _git(slot, "rm", "-q", "-f", ".gitignore").returncode == 0
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7924", role="developer", cwd=slot, )
    assert plan.path.is_file()


def test_embed_shape_ignore_canon_and_message_are_unchanged(pd, rounds_env):
    """[[T-0704]] 임베드 갈래의 정본·거부 문구는 [[T-0903]] 구성 분기 뒤에도 바이트 불변이다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7923", rounds=("developer",) * 3)

    # (1) 정본 = tracked `.project_manager/.gitignore` — 그대로면 통과한다.
    assert delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7923", role="developer", cwd=slot, ).path.is_file()

    # (2) 규칙이 아예 없는 거부 문구.
    assert _git(slot, "rm", "-q", "-f", ".project_manager/.gitignore").returncode == 0
    with pytest.raises(delegate_errors.DelegateError) as missing:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7923", role="developer", cwd=slot, )
    assert str(missing.value) == (
        "사본 루트가 git 무시 대상이 아님 — `.project_manager/.gitignore` 의 "
        "`.local/` 규칙을 복원하라"
    )

    # (3) 정본 위치 밖 tracked 출처의 사유·문구.
    (slot / ".gitignore").write_text(
        ".project_manager/.local/\n", encoding="utf-8", newline="\n",
    )
    assert _git(slot, "add", ".gitignore").returncode == 0
    with pytest.raises(delegate_errors.DelegateError) as elsewhere:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7923", role="developer", cwd=slot, )
    assert str(elsewhere.value) == (
        "사본 루트를 숨기는 ignore 규칙이 정본 위치(`.project_manager/.gitignore`) 밖 출처 — "
        "tracked 비정본 위치 유래 — 다른 클론에도 있지만 정본 위치가 아님 — "
        "출처=.gitignore:1 패턴='.project_manager/.local/' · `.project_manager/.gitignore` "
        "에 `.local/` 규칙을 복원하라"
    )


# ── 빈 양식 프리필 ([[T-0749]] 리뷰 F-007) ──────────────────────────────────

def test_review_seed_prefills_confirmations_from_previous_round_file(pd, rounds_env):
    """확인 대상 finding ID 의 입력은 **같은 역할의 직전 라운드 파일**이다([[T-0749]] F-007)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7014", rounds=("code-reviewer", "code-reviewer"))
    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7014", role="code-reviewer", cwd=slot, )
    block = json.dumps({
        "version": review_form.PM_REVIEW_VERSION,
        "findings": [{
            "id": "F-042", "class": "implementation-defect", "severity": "must-fix",
            "authority": "[[ADR-0090]] §경계", "evidence": "probe rc=1",
            "recommendation": "F-042만 수정", "design_change": False,
            "fix_contract": _fix_contract("F-042"),
        }],
        "confirmations": [],
    }, ensure_ascii=False)
    first.path.write_text(
        first.path.read_text(encoding="utf-8").partition("\n")[0]
        + "\n\n## must-fix\n- F-042\n\n## 판정\n판정: 반려 · finding 1건(must-fix 1건)\n\n"
        + f"```{review_form.PM_REVIEW_BLOCK}\n{block}\n```\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=first.path, cwd=slot, )

    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7014", role="code-reviewer", cwd=slot, )
    seed = second.path.read_text(encoding="utf-8")
    block_text = seed.partition(f"```{review_form.PM_REVIEW_BLOCK}")[2].replace(" ", "")
    # 확인 대상은 직전 라운드 파일의 실 ID 이고 자리표시자로 낮춰지지 않는다.
    assert '{"id":"F-042","status":"<' in block_text
    assert '"confirmations":[{"id":"F-NNN"' not in block_text


def test_review_seed_prefill_ignores_other_role_rounds(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7015", rounds=("developer", "code-reviewer"))
    dev = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7015", role="developer", cwd=slot, )
    dev.path.write_text(
        dev.path.read_text(encoding="utf-8") + "\nF-042 를 산문으로 언급\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=dev.path, cwd=slot, )

    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7015", role="code-reviewer", cwd=slot, )
    # 직전 **같은 역할** 라운드가 없으므로 자리표시자 빈 양식이다.
    block_text = reviewer.path.read_text(encoding="utf-8").partition(
        f"```{review_form.PM_REVIEW_BLOCK}"
    )[2].replace(" ", "")
    assert '"confirmations":[{"id":"F-NNN"' in block_text


# ── 다음 finding ID 실값 주입 (빈 양식·사본 프리앰블) ────────────────────────

def _tickets_root(pm_home: Path) -> Path:
    return pm_home / ".project_manager" / "wiki" / "tickets"


def _land_architect_round_citing(pd, pm_home: Path, slot: Path, ticket: str, cited: str):
    """산문에만 그 ID 가 있는 architect 라운드를 실제로 착지시킨다(실 파일 픽스처).

    리뷰 블록이 아니라 **산문 인용**이다 — 관용 스캔이 잡는 그 구성이 다음 번호를 밀어 올린다.
    """
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="architect", cwd=slot, )
    _write_round_output(plan.path, (
        f"## 경계 실측\n- 다른 티켓 리뷰의 {cited} 인용\n\n"
        "## 불변식\n- 판정 입력은 그 파일 하나\n\n"
        "## 표면 상한\n- 픽스처 1건\n\n"
        "## 테스트 전략\n- 정상·실패 경로\n\n"
        "검토 판정: 수정 후 통과\n"
    ))
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )
    return plan


def test_review_seed_and_preamble_hold_the_next_finding_id_after_a_prose_citation(
    pd, rounds_env,
):
    """이전 라운드 **산문**에만 있는 ID 도 다음 번호를 밀어 올리고, 그 실값이 빈 양식·프리앰블에 든다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7030", rounds=("architect", "code-reviewer"))
    _land_architect_round_citing(pd, pm_home, slot, "T-7030", "F-003")

    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7030", role="code-reviewer", cwd=slot, )

    seed = reviewer.path.read_text(encoding="utf-8")
    assert '"id":"F-004"' in seed.replace(" ", "")
    assert "`F-004` 부터" in seed.partition("## 판정")[0]
    assert reviewer.next_finding_id == "F-004"
    assert "`F-004` 부터" in delegate_prompt._ticket_copy_preamble(reviewer)
    assert reviewer.board_path.read_text(encoding="utf-8") == seed

    # 실 ID 를 실은 새 빈 양식도 산출이 없다(판정 입력은 그 파일 자신이다).
    loaded = round_form.load_rounds(_tickets_root(pm_home), "T-7030")
    assert [(item.ordinal, item.pending) for item in loaded] == [(1, False), (2, True)]
    problems = round_form.verify_rounds(_tickets_root(pm_home), "T-7030")
    assert [item.code for item in problems] == [round_rules.PROBLEM_PENDING]


def test_a_reply_that_uses_the_seeded_finding_id_is_collected(pd, rounds_env):
    """엔진이 빈 양식에 넣은 ID 는 선언이 아니다 — 그 번호로 쓴 회신이 자기 자신과 충돌하지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7031", rounds=("architect", "code-reviewer"))
    _land_architect_round_citing(pd, pm_home, slot, "T-7031", "F-003")
    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7031", role="code-reviewer", cwd=slot, )
    assert reviewer.next_finding_id == "F-004"

    _write_round_output(reviewer.path, _review_body(pd, "code-reviewer", ["F-004"]))
    result = delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=reviewer.path, cwd=slot, )

    assert result.changed is True
    assert not reviewer.run_dir.exists()
    assert '"id":"F-004"' in reviewer.board_path.read_text(encoding="utf-8").replace(" ", "")


def test_a_ticket_without_any_finding_id_seeds_the_first_number(pd, rounds_env):
    """0건 라운드는 첫 번호다 — 그리고 리뷰 채널이 아닌 역할에는 실을 값이 없다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7032", rounds=("code-reviewer", "developer"))

    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7032", role="code-reviewer", cwd=slot, )
    assert reviewer.next_finding_id == "F-001"
    assert '"id":"F-001"' in reviewer.path.read_text(encoding="utf-8").replace(" ", "")

    developer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7032", role="developer", cwd=slot, )
    assert developer.next_finding_id == ""
    assert "finding ID" not in delegate_prompt._ticket_copy_preamble(developer)


def test_an_abandoned_seed_gives_its_finding_id_back_to_the_next_round(pd, rounds_env):
    """표시가 붙은 라운드의 빈 양식 ID 는 다시 비어 있다 — 종결된 예약은 아무것도 선언하지 않았다.

    중간 순번 포기는 board 빈 양식을 보존한 채 표시만 붙인다. 그 빈 양식의 ID 가 스캔 corpus 에 남으면
    다음 빈 양식은 아무도 쓰지 않은 번호를 건너뛰고, 그 번호를 그대로 쓴 유효 회신은 재선언으로
    거부된다(두 쪽이 같은 술어로 표시 라운드를 빼야 한다).
    """
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(
        tickets, "T-7041",
        rounds=("code-reviewer", "code-reviewer", "code-reviewer"))
    abandoned = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7041", role="code-reviewer", cwd=slot, )
    assert abandoned.next_finding_id == "F-001"
    # 뒤 순번이 있어야 포기가 board 빈 양식을 지우지 않고 보존한다(표시 발행 분기). 그 라운드는
    # finding 0 으로 돌려받는다 — 번호를 쓰지 않아야 포기한 빈 양식의 ID 반환만 관측된다.
    later = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7041", role="code-reviewer", cwd=slot, )
    _write_round_output(later.path, _review_body(pd, "code-reviewer", []))
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=later.path, cwd=slot, )

    delegate_prepare.abandon_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=abandoned.path, cwd=slot, assume_dead=True,
    )
    assert review_form.pm_review_refused_marker_present(
        abandoned.board_path.read_text(encoding="utf-8")
    ), "표시가 발행되지 않았다(전제 붕괴)"

    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7041", role="code-reviewer", cwd=slot, )

    assert reviewer.next_finding_id == "F-001"
    assert '"id":"F-001"' in reviewer.path.read_text(encoding="utf-8").replace(" ", "")
    # 그 번호로 쓴 회신을 돌려받는다 — 표시 라운드의 빈 양식 ID 는 재선언 corpus 에도 없다.
    _write_round_output(reviewer.path, _review_body(pd, "code-reviewer", ["F-001"]))
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=reviewer.path, cwd=slot, ).changed is True
    assert '"id":"F-001"' in reviewer.board_path.read_text(
        encoding="utf-8",
    ).replace(" ", "")


def test_seed_value_inputs_have_no_default_that_folds_a_missing_value(pd, tmp_path):
    """준비가 계산하는 값은 기본값이 없다 — 안 넘기면 조용히 기본값으로 바뀌지 않고 그 자리에서 터진다.

    기본값이 있으면 값을 못 넘긴 조립이 옛 프롬프트 bytes·자리표시자 빈 양식·빈 프리필로 바뀌어,
    번호를 말하지 않는 빈 양식이 정상 산출처럼 나간다.
    """
    with pytest.raises(TypeError):
        delegate_rounds.TicketCopyPlan(
            tmp_path / "01-code-reviewer.md", tmp_path, "T-7042",
            review_form.INTERNAL_REVIEW_ROLE, 1, tmp_path / "board.md", "e" * 32,
        )
    # 적용 검증 값도 같다 — 넘기지 않은 조립은 검증 문단 없는 프롬프트로 바뀌지 않고 터진다.
    with pytest.raises(TypeError):
        delegate_rounds.TicketCopyPlan(
            tmp_path / "01-developer.md", tmp_path, "T-7042",
            "developer", 1, tmp_path / "board.md", "e" * 32, "",
        )
    with pytest.raises(TypeError):
        round_form._render_developer_round_form_body([])
    with pytest.raises(TypeError):
        round_form._render_review_round_form_body(review_form.INTERNAL_REVIEW_ROLE, ["F-001"])
    with pytest.raises(TypeError):
        review_state.PMReviewVerifyTemplate((), (), (), (), ())


# ── 돌려받기 검사: 판정 불능 verify 블록 · 자리표시자 행 ──────────────────

def test_collect_refuses_a_developer_round_whose_verify_block_is_malformed(
    pd, rounds_env,
):
    """verify 블록을 읽지 못하면 돌려받기는 거부다 — 판정 불능을 통과로 바꾸지 않는다.

    같은 빈 양식을 자리표시자 그대로 둔 산출은 돌려받을 수 있다(태만은 거부 사유가 아니다) — 그 ID 를
    짚는 것은 돌려받기가 아니라 `review verify-template` 판정면 하나다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    spec_path = _write_spec(tickets, "T-7020", rounds=("code-reviewer", "developer"))

    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7020", role="code-reviewer", cwd=slot, )
    review_payload = {
        "version": review_form.PM_REVIEW_VERSION,
        "findings": [{
            "id": "F-001", "class": "implementation-defect", "severity": "must-fix",
            "authority": "[[T-0786]]", "evidence": "probe", "recommendation": "fix",
            "fix_contract": _fix_contract("F-001"),
            "design_change": False,
        }],
        "confirmations": [],
    }
    reviewer.path.write_text(
        reviewer.path.read_text(encoding="utf-8").partition("\n")[0]
        + "\n\n## must-fix\n- F-001\n\n## 판정\n판정: 반려 · finding 1건(must-fix 1건)\n\n"
        + f"```{review_form.PM_REVIEW_BLOCK}\n" + json.dumps(review_payload) + "\n```\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=reviewer.path, cwd=slot, )

    disposition_payload = {
        "version": review_form.PM_REVIEW_DISPOSITION_VERSION, "reviewer_ordinal": 1,
        "dispositions": [{
            "id": "F-001", "decision": "accepted", "reason": "PM 수락",
            "scope": "F-001 범위", "prerequisite": "",
        }],
    }
    spec_path.write_text(
        spec_path.read_text(encoding="utf-8")
        + f"\n```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n"
        + json.dumps(disposition_payload) + "\n```\n",
        encoding="utf-8", newline="",
    )

    dev = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7020", role="developer", cwd=slot, )
    seed = dev.path.read_text(encoding="utf-8")
    assert '"id":"F-001"' in seed.partition(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}")[2]

    reserved_before = dev.board_path.read_bytes()

    # 빈 양식이 실은 ID 는 그대로 둔 채 블록만 깨뜨린다 — 지운 행이 아니라 판정 불능이다.
    dev.path.write_text(
        seed.replace('"verifications"', '"verifications') + "\n실산출\n",
        encoding="utf-8", newline="",
    )
    with pytest.raises(delegate_errors.DelegateError, match="블록을 읽지 못했습니다"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=dev.path, cwd=slot, )

    assert dev.board_path.read_bytes() == reserved_before
    assert dev.run_dir.exists()

    # 자리표시자 그대로인 행은 돌려받기 검사를 통과하고, 태만은 판정면이 이름으로 짚는다.
    dev.path.write_text(seed + "\n실산출\n", encoding="utf-8", newline="")
    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=dev.path, cwd=slot, )

    assert result.changed is True
    assert _verify_template_of(pd, pm_home, "T-7020").missing == ("F-001",)


# ── T-0805: 빈 양식 시점 의존 — 판정 미기입 거부(남는 것 없음) · 누적 프리필 ──────

def _finding_payload(
    pd, fid: str, *, design_change: bool = False,
    fix_contract: dict[str, str] | None = None,
) -> dict:
    return {
        "id": fid, "class": "implementation-defect", "severity": "must-fix",
        "authority": "[[T-0805]]", "evidence": f"{fid} probe",
        "recommendation": f"{fid} fix",
        "fix_contract": fix_contract or _fix_contract(fid),
        "design_change": design_change,
    }


def _collect_review_round(
    pd, pm_home: Path, slot: Path, ticket: str, finding_ids: list[str],
    *, design_change_ids: tuple[str, ...] = (),
    fix_contracts: dict[str, dict[str, str]] | None = None,
):
    """실 준비→편집→돌려받기로 reviewer 라운드 1개를 board 에 남긴다(조립 dict 아님)."""
    reviewer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="code-reviewer", cwd=slot, )
    payload = {
        "version": review_form.PM_REVIEW_VERSION,
        "findings": [
            _finding_payload(
                pd, fid, design_change=fid in design_change_ids,
                fix_contract=(fix_contracts or {}).get(fid),
            )
            for fid in finding_ids
        ],
        "confirmations": [],
    }
    mustfix = "\n".join(f"- {fid}" for fid in finding_ids)
    reviewer.path.write_text(
        reviewer.path.read_text(encoding="utf-8").partition("\n")[0]
        + f"\n\n## must-fix\n{mustfix}\n\n## 판정\n판정: 반려 · finding "
        f"{len(finding_ids)}건(must-fix {len(finding_ids)}건)\n\n"
        + f"```{review_form.PM_REVIEW_BLOCK}\n" + json.dumps(payload, ensure_ascii=False) + "\n```\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=reviewer.path, cwd=slot, )
    return reviewer


def _append_disposition(pd, spec_path: Path, rows: list, *, ordinal: int = 1) -> None:
    payload = {
        "version": review_form.PM_REVIEW_DISPOSITION_VERSION, "reviewer_ordinal": ordinal,
        "dispositions": rows,
    }
    spec_path.write_text(
        spec_path.read_text(encoding="utf-8")
        + f"\n```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n"
        + json.dumps(payload, ensure_ascii=False) + "\n```\n",
        encoding="utf-8", newline="",
    )


def _verify_rows_in(pd, text: str) -> list[dict]:
    """빈 양식의 verify 행 전체 — 자리표시자든 프리필된 실값이든 그대로 돌려준다.

    빈 양식의 `machine_verifiable` 자리는 따옴표 없는 raw 자리표시자라 그대로는 유효 JSON 이 아니다
    — 엔진의 구조-스캔 전처리와 같은 재-인용을 거친 뒤 파싱한다(자리표시자 문안은 렌더 소유).
    """
    body = review_form._pm_review_requote_verify_placeholder(text).partition(
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n")[2]
    if not body:
        return []
    return json.loads(body.split("\n```", 1)[0])["verifications"]


def _verify_ids_in(pd, text: str) -> list[str]:
    """빈 양식의 verify 행 ID 목록."""
    return [row["id"] for row in _verify_rows_in(pd, text)]


def _verify_fence(pd, rows: list) -> str:
    """dev 가 채운 verify 행들을 fence 로 직렬화한다(자리표시자 흉내 금지 — 실 선언 전용)."""
    return (
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + json.dumps({"version": review_form.PM_REVIEW_VERIFY_VERSION, "verifications": rows},
                     ensure_ascii=False)
        + "\n```\n"
    )


def _report_command(text: str) -> str:
    """부작용 없는 실 재현 커맨드 — 돌려받기 검사가 이 커맨드를 실제로 돌린다.

    셸 builtin(`echo`)은 Windows 에 실행 파일이 없어 `shell=False` 실행이 스폰 실패로 떨어진다 —
    실제로 도는 커맨드는 트리 내 선례(`tests/test_cluster_review_round.py`)와 같은 인터프리터
    호출로 쓴다(금지 토큰 0 · 트리·네트워크 부작용 0).
    """
    return python_argv_command("-c", f"print({text!r})")


def _fill_machine_verifiable(pd, text: str, index: int, value: str = "true") -> str:
    """빈 양식이 심은 boolean 자리표시자 중 `index` 번째만 실값으로 갈아 끼운다.

    자리표시자만 바꾸는 것이 dev 의 정상 채움 경로다 — 나머지 bytes(프리필된 command·expected)는
    빈 양식이 쓴 그대로 남아 그 행이 값 재입력 없이 재선언된다.
    """
    token = (
        f'"{review_form._PM_REVIEW_MACHINE_VERIFIABLE_KEY}":'
        + review_form._PM_REVIEW_MACHINE_VERIFIABLE_PLACEHOLDER
    )
    position = -1
    for _ in range(index + 1):
        position = text.index(token, position + 1)
    return (
        text[:position]
        + f'"{review_form._PM_REVIEW_MACHINE_VERIFIABLE_KEY}":{value}'
        + text[position + len(token):]
    )


@pytest.mark.parametrize("code", ["pending", "decision-required"])
def test_prepare_refuses_a_developer_round_until_the_pm_judgment_is_written(
    pd, rounds_env, code,
):
    """판정 미기입 상태의 준비는 **거부**다 — board 라운드 파일도 기록 행도 남지 않는다(I8).

    낮춰서 빈 양식으로 내면 검증 블록이 없는 라운드가 나가고, 두 단계 뒤 판정면의 태만 목록·rc=1 이
    dev 태만처럼 드러난다(T-0790 실증 구성).
    """
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-7030" if code == "pending" else "T-7031"
    spec_path = _write_spec(tickets, ticket, rounds=("code-reviewer", "developer"))
    _collect_review_round(pd, pm_home, slot, ticket, ["F-001"])
    if code == "decision-required":
        _append_disposition(pd, spec_path, [{
            "id": "F-001", "decision": "decision-required",
            "reason": "선행 권위 결정 필요", "scope": "",
            "prerequisite": "[[ADR-0001]] 개정 선행",
        }])

    rounds_before = sorted(item.name for item in _rounds_dir(pm_home, ticket).iterdir())
    record_before = len(_record_rows(pm_home))

    with pytest.raises(delegate_errors.DelegateError, match="빈 양식을 만들 수 없습니다") as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )

    message = str(caught.value)
    assert f"[{code}]" in message
    assert ("disposition-template" in message) if code == "pending" else (
        "현재 티켓을 정지" in message and "사용자 결정" in message
    )
    assert "재설계" not in message
    assert sorted(
        item.name for item in _rounds_dir(pm_home, ticket).iterdir()
    ) == rounds_before, "거부가 board 라운드 파일을 남겼다"
    assert len(_record_rows(pm_home)) == record_before, "거부가 기록 행을 남겼다"


def test_pending_prepare_guidance_names_the_real_ordinal_and_channel(pd, rounds_env):
    """작은 결함(PM 실측 2026-08-23) — `ticket prepare` 의 "pending" 거부 안내가
    `disposition-template` 기본값(그 채널의 **최신** ordinal)이 아니라 실제로 미판정인
    ordinal·채널·ticket 실값을 커맨드에 싣는다. 옛 ordinal(1)이 미판정이고 그 뒤 최신
    ordinal(2)은 이미 판정된 구성 — 안내대로 기본값(최신)을 그냥 실행하면 "미판정 finding이
    없습니다" 로 막히는 실측 사고를 재현한다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-7040"
    spec_path = _write_spec(
        tickets, ticket, rounds=("code-reviewer", "code-reviewer", "developer"))
    _collect_review_round(pd, pm_home, slot, ticket, ["F-001"])  # ordinal 1 — 미판정으로 남긴다
    _collect_review_round(pd, pm_home, slot, ticket, ["F-002"])  # ordinal 2 — 뒤에서 판정해 최신을 깨끗하게 만든다
    _append_disposition(pd, spec_path, [{
        "id": "F-002", "decision": "rejected", "reason": "확인됨",
        "scope": "", "prerequisite": "",
    }], ordinal=2)

    with pytest.raises(delegate_errors.DelegateError, match="빈 양식을 만들 수 없습니다") as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )

    message = str(caught.value)
    assert "--ordinal 1" in message
    assert "--reviewer-role code-reviewer" in message
    assert f"--ticket {ticket}" in message
    assert "<T-NNNN>" not in message
    assert "--ordinal 2" not in message  # 최신(잘못된 옛 기본값)을 안내하지 않는다

    # 실측 재현 — 옛 기본값(그 채널의 최신 ordinal=2)으로 실행하면 PM 이 실제로 막혔던
    # 오류가 그대로 재현된다.
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, ticket)
    with pytest.raises(review_form.PMReviewError, match="미판정 finding이 없습니다"):
        review_contract.render_pm_review_disposition_template(
            spec_text, rounds, 2, reviewer_role="code-reviewer",
        )

    # 안내가 지목한 실값(ordinal=1)으로는 정상적으로 빈 양식이 나온다.
    rendered = review_contract.render_pm_review_disposition_template(
        spec_text, rounds, 1, reviewer_role="code-reviewer",
    )
    assert "F-001" in rendered


def test_prepare_seeds_the_first_developer_round_without_fence_or_warning(
    pd, rounds_env, capsys,
):
    """역방향 확인 — 리뷰 라운드가 없는 최초 구현 라운드는 종전대로 통과한다(오탐 0)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7032")
    capsys.readouterr()

    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7032", role="developer", cwd=slot, )

    assert review_form.PM_REVIEW_VERIFY_BLOCK not in plan.path.read_text(encoding="utf-8")
    assert "경고" not in capsys.readouterr().err


def test_prepare_after_the_judgment_prefills_every_open_accepted_row(pd, rounds_env):
    """다음 빈 양식은 **열린 accepted 전건**을 최신 선언 값 그대로 싣고 여전히 pending 이다.

    라운드 2 에서 F-002 는 해소 선언, F-001 은 빈틈 보고로 끝낸다. 라운드 3 빈 양식은 둘 다 다시
    싣는다 — PM 이 fix 범위를 좁혀 F-002 를 수정 방법에서 빼도 그 행이 빈 양식에서 빠지면 개발자가
    낡은 기대값을 다시 보지 못한다(그 누락이 이 규칙의 기원이다).
    """
    pm_home, slot, tickets, _sync = rounds_env
    spec_path = _write_spec(
        tickets, "T-7033", rounds=("code-reviewer", "developer", "developer"))
    _collect_review_round(pd, pm_home, slot, "T-7033", ["F-001", "F-002"])
    _append_disposition(pd, spec_path, [
        {"id": fid, "decision": "accepted", "reason": "PM 수락",
         "scope": f"{fid} 범위", "prerequisite": ""}
        for fid in ("F-001", "F-002")
    ])

    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7033", role="developer", cwd=slot, )
    seed = first.path.read_text(encoding="utf-8")
    assert _verify_ids_in(pd, seed) == ["F-001", "F-002"]
    # reviewer v3 수정 계약의 test command/expected가 developer 빈 양식에 그대로
    # 연결된다. developer가 별도 확인 명령으로 갈아끼우는 여지는 없다.
    assert [row["command"] for row in _verify_rows_in(pd, seed)] == [
        python_argv_command("--version"), python_argv_command("--version"),
    ]
    assert [row["expected"] for row in _verify_rows_in(pd, seed)] == [
        "Python", "Python",
    ]

    rows = [
        {"id": fid, "machine_verifiable": True,
         "command": python_argv_command("--version"),
         "expected": "Python", "before": f"{fid} 재현 실패", "reason": ""}
        for fid in ("F-001", "F-002")
    ]
    first.path.write_text(
        seed.partition("\n")[0] + "\n\n## 변경 파일\n- 실산출\n\n"
        + f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + json.dumps({"version": review_form.PM_REVIEW_VERIFY_VERSION, "verifications": rows},
                     ensure_ascii=False)
        + "\n```\n",
        encoding="utf-8", newline="",
    )
    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=first.path, cwd=slot, )
    assert result.changed is True
    # 빈틈 보고는 태만이 아니다 — 그 판정은 돌려받기가 아니라 분류기가 낸다.
    assert _verify_template_of(pd, pm_home, "T-7033").missing == ()

    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7033", role="developer", cwd=slot, )
    seed_two = second.path.read_text(encoding="utf-8")
    placeholder = review_form._PM_REVIEW_MACHINE_VERIFIABLE_PLACEHOLDER
    assert _verify_rows_in(pd, seed_two) == [
        {"id": "F-001", "machine_verifiable": placeholder,
         "command": python_argv_command("--version"), "expected": "Python",
         "before": "F-001 재현 실패", "reason": ""},
        {"id": "F-002", "machine_verifiable": placeholder,
         "command": python_argv_command("--version"), "expected": "Python",
         "before": "F-002 재현 실패", "reason": ""},
    ]
    # 값이 실려도 선언 자리(`machine_verifiable`)는 자리표시자라 산출 없음 그대로다 —
    # 판정 입력은 그 파일 하나이고 주입 값은 본문 자신에서 되읽는다.
    assert _board_round_is_pending(pd, pm_home, "T-7033", second.ordinal) is True
    # 그 한 자리를 채우는 것이 곧 선언이다 — 채우면 판정이 뒤집힌다.
    assert round_form.ticket_round_body_is_pending(
        "developer", _fill_machine_verifiable(pd, seed_two, 0).partition("\n\n")[2],
    ) is False


def _verify_block_bytes(pd, text: str) -> str:
    """그 라운드 파일이 담고 있는 검증 빈 양식 블록 원문(없으면 빈 문자열)."""
    _head, fence, rest = text.partition(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n")
    return fence + rest.split("\n```", 1)[0] + "\n```" if fence else ""


def _without_verify_block(pd, text: str) -> str:
    """검증 빈 양식 블록을 통째로 걷어낸 본문 — 그 ID 의 행 자체가 없는 라운드를 만든다."""
    head, fence, rest = text.partition(f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n")
    if not fence:
        return text
    return (head + rest.split("\n```\n", 1)[1]).rstrip("\n") + "\n"


def _verify_template_of(pd, pm_home: Path, ticket: str):
    """board 에 실제로 착지한 명세·라운드 파일로 분류기를 돌린다."""
    home = pm_paths.home_at(pm_home)
    _status, spec_path = ticket_store.find_ticket_exact(home, ticket)
    spec_text = spec_path.read_text(encoding="utf-8")
    rounds = round_form.load_rounds(
        pm_paths.tickets_dir(home), ticket, ticket_text=spec_text,
    )
    return review_state.pm_review_verify_template(spec_text, rounds)


def _board_round_is_pending(pd, pm_home: Path, ticket: str, ordinal: int) -> bool:
    """board 에 착지한 그 라운드가 '산출 없음' 인가 — 실제 소비 경로(`load_rounds`)로 읽는다."""
    home = pm_paths.home_at(pm_home)
    _status, spec_path = ticket_store.find_ticket_exact(home, ticket)
    rounds = round_form.load_rounds(
        pm_paths.tickets_dir(home), ticket,
        ticket_text=spec_path.read_text(encoding="utf-8"),
    )
    return next(item.pending for item in rounds if item.ordinal == ordinal)


def _verify_template_rc(pd, pm_home: Path, monkeypatch, ticket: str) -> int:
    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: pm_home)

    return pd.main(["review", "verify-template", "--ticket", ticket])


def _gap_round_then_prepare_next(pd, pm_home: Path, slot: Path, tickets: Path, ticket: str):
    """실 준비→편집→돌려받기로 라운드 2(F-001 빈틈 보고 · F-002 기계 선언)를 남기고 라운드 3 을 준비한다.

    돌려주는 값은 라운드 3 의 준비 계획과 그 빈 양식 원문이다 — 빈 양식이 실은 자리표시자 bytes 를
    손으로 흉내내지 않고 그대로 편집해야 무편집 판정과 돌려받기 판정이 같은 입력을 본다.
    """
    spec_path = _write_spec(
        tickets, ticket, rounds=("code-reviewer", "developer", "developer"))
    _collect_review_round(pd, pm_home, slot, ticket, ["F-001", "F-002"])
    _append_disposition(pd, spec_path, [
        {"id": fid, "decision": "accepted", "reason": "PM 수락",
         "scope": f"{fid} 범위", "prerequisite": ""}
        for fid in ("F-001", "F-002")
    ])

    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    seed_two = second.path.read_text(encoding="utf-8")
    assert _verify_ids_in(pd, seed_two) == ["F-001", "F-002"]
    declared = [
        {"id": "F-001", "machine_verifiable": False, "command": "",
         "expected": "수정 방법이 정하지 않은 지점", "before": "",
         "reason": review_form.PM_REVIEW_VERIFY_GAP_REASON},
        {"id": "F-002", "machine_verifiable": True, "command": _report_command("2 passed"),
         "expected": "2 passed", "before": "1 failed", "reason": ""},
    ]
    second.path.write_text(
        _without_verify_block(pd, seed_two) + "\n"
        + f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        + json.dumps({"version": review_form.PM_REVIEW_VERIFY_VERSION, "verifications": declared},
                     ensure_ascii=False)
        + "\n```\n",
        encoding="utf-8", newline="",
    )
    gap_round = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=second.path, cwd=slot, )
    assert gap_round.changed is True
    # 빈틈 보고는 태만이 아니다(라운드 2) — 판정면이 그 ID 를 `gap` 으로 든다.
    assert _verify_template_of(pd, pm_home, ticket).missing == ()

    third = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    seed_three = third.path.read_text(encoding="utf-8")
    # 라운드 3 빈 양식은 열린 accepted 전건을 다시 싣는다(빈틈 ID 만이 아니다).
    assert _verify_ids_in(pd, seed_three) == ["F-001", "F-002"]
    return third, seed_three


def test_unfilled_seed_row_in_a_produced_round_buries_the_earlier_gap_declaration(
    pd, rounds_env, monkeypatch, capsys,
):
    """부분 태만 — 채운 행은 살고 자리표시자로 둔 행은 앞 라운드의 빈틈 보고를 덮는다.

    라운드 3 은 프리필된 F-002 의 boolean 만 갈아 끼워 재선언하고 F-001 은 손대지 않는다.
    두 ID 가 같은 라운드에서 갈리므로 태만 판정이 부분 확인을 인질로 잡지 않는다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    third, seed_three = _gap_round_then_prepare_next(
        pd, pm_home, slot, tickets, "T-7034",
    )
    edited = _fill_machine_verifiable(pd, seed_three, 1) + "\n## 메모\n- 산문만 정리했다\n"
    assert _verify_ids_in(pd, edited) == ["F-001", "F-002"]      # 행은 그대로 둔다
    third.path.write_text(edited, encoding="utf-8", newline="")

    collected = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, )

    # 자리표시자로 남은 F-001 은 이번 라운드의 '선언 없음' 이라 앞 라운드 빈틈 보고를 덮는다.
    assert collected.changed is True
    template = _verify_template_of(pd, pm_home, "T-7034")
    assert template.missing == ("F-001",) and template.gap == ()
    # 프리필 값 그대로 재선언된 F-002 는 이번 라운드 선언으로 올라간다(확인 커서 재개방).
    assert [source for source, _row in template.machine_rows] == [3]
    capsys.readouterr()
    assert _verify_template_rc(pd, pm_home, monkeypatch, "T-7034") == 1
    err = capsys.readouterr().err
    assert "verify 행이 없는 accepted finding" in err and "F-001" in err


def test_collect_refuses_a_round_that_deleted_a_seeded_verify_row(pd, rounds_env, monkeypatch):
    """빈 양식이 실은 행을 지운 산출은 돌려받지 않는다(산출로 범위를 좁힐 수 없다).

    거부는 파괴적이지 않다 — board 라운드 bytes 도 slot run-dir 도 그대로라, 행을 되돌린 사본을
    같은 경로로 다시 돌려받으면 통과한다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    third, seed_three = _gap_round_then_prepare_next(
        pd, pm_home, slot, tickets, "T-7035",
    )
    reserved_before = third.board_path.read_bytes()
    produced = _without_verify_block(pd, seed_three) + "\n## 메모\n- 산문만 정리했다\n"
    third.path.write_text(produced, encoding="utf-8", newline="")

    with pytest.raises(delegate_errors.DelegateError, match="verify 행을 지웠습니다"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, )

    assert third.board_path.read_bytes() == reserved_before
    assert third.path.read_text(encoding="utf-8") == produced
    assert third.run_dir.exists()
    assert _collect_rc(pd, monkeypatch, pm_home, slot, third.path) == 1

    third.path.write_text(
        _fill_machine_verifiable(pd, seed_three, 1) + "\n## 메모\n- 행을 되돌렸다\n",
        encoding="utf-8", newline="",
    )
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, ).changed is True
    assert not third.run_dir.exists()


def test_collect_runs_the_declared_command_and_refuses_a_stale_expected_value(
    pd, rounds_env, monkeypatch,
):
    """이번 라운드가 선언한 기계 검증 행은 돌려받기가 실제로 돌린다(실 subprocess).

    관측이 기대와 다르면 거부다 — 낡은 기대값이 board 에 착지하면 PM 의 기계 확인이 그 값으로
    막히고 라운드 파일은 돌려받기 뒤 불변이라 되돌릴 정식 수단이 없다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    third, seed_three = _gap_round_then_prepare_next(
        pd, pm_home, slot, tickets, "T-7037",
    )
    reserved_before = third.board_path.read_bytes()
    stale = [
        {"id": "F-001", "machine_verifiable": True,
         "command": _report_command("1 skipped"), "expected": "1 passed",
         "before": "1 failed", "reason": ""},
        {"id": "F-002", "machine_verifiable": True,
         "command": _report_command("2 passed"), "expected": "2 passed",
         "before": "1 failed", "reason": ""},
    ]
    third.path.write_text(
        _without_verify_block(pd, seed_three) + "\n" + _verify_fence(pd, stale),
        encoding="utf-8", newline="",
    )

    with pytest.raises(delegate_errors.DelegateError, match="관측이 기대와 다릅니다") as caught:
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, )

    # 거부 사유가 관측값을 그대로 싣는다(라운드 파일에는 기입하지 않는다).
    assert "F-001" in str(caught.value) and "rc=0" in str(caught.value)
    assert "1 skipped" in str(caught.value)
    assert third.board_path.read_bytes() == reserved_before
    assert third.run_dir.exists()
    assert _collect_rc(pd, monkeypatch, pm_home, slot, third.path) == 1
    assert _verify_block_bytes(pd, third.board_path.read_text(encoding="utf-8")) == (
        _verify_block_bytes(pd, seed_three)
    )   # 관측값 기입 0 — 예약 빈 양식 그대로다

    # 기대값을 실측으로 갱신한 사본은 같은 경로로 돌려받을 수 있다.
    fixed = [dict(stale[0], expected="1 skipped"), stale[1]]
    third.path.write_text(
        _without_verify_block(pd, seed_three) + "\n" + _verify_fence(pd, fixed),
        encoding="utf-8", newline="",
    )
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, ).changed is True
    template = _verify_template_of(pd, pm_home, "T-7037")
    assert [source for source, _row in template.machine_rows] == [3, 3]


def test_collect_runs_every_accepted_reviewer_contract_including_design_change(
    pd, rounds_env,
):
    """accepted finding은 design_change 여도 reviewer 지정 테스트를 실행한다."""
    pm_home, slot, tickets, _sync = rounds_env
    spec_path = _write_spec(tickets, "T-7038", rounds=("code-reviewer", "developer"))
    _collect_review_round(
        pd, pm_home, slot, "T-7038", ["F-001", "F-002"], design_change_ids=("F-002",),
    )
    _append_disposition(pd, spec_path, [
        # 설계 변경 finding 의 수락은 선행 권위(wikilink)를 요구한다 — 그 규칙은 종전 그대로다.
        {"id": fid, "decision": "accepted", "reason": "PM 수락",
         "scope": f"{fid} 범위",
         "prerequisite": "[[T-0805]]" if fid == "F-002" else ""}
        for fid in ("F-001", "F-002")
    ])
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7038", role="developer", cwd=slot, )
    seed = plan.path.read_text(encoding="utf-8")
    rows = [
        {"id": "F-001", "machine_verifiable": False, "command": "",
         "expected": "사람 판단 필요", "before": "", "reason": "design-judgment"},
        {"id": "F-002", "machine_verifiable": True,
         "command": _report_command("설계 변경은 돌지 않는다"), "expected": "2 passed",
         "before": "1 failed", "reason": ""},
    ]
    plan.path.write_text(
        _without_verify_block(pd, seed) + "\n" + _verify_fence(pd, rows),
        encoding="utf-8", newline="",
    )

    reserved = plan.board_path.read_bytes()
    with pytest.raises(
        delegate_rounds.TerminalFixCollectError,
        match="verify F-002.*관측이 기대와 다릅니다",
    ):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )
    assert plan.board_path.read_bytes() == reserved
    assert plan.run_dir.exists()


def _pm_owned_audit_contract() -> dict[str, str]:
    """F-003 구성 — adopter PM 홈 절대경로 감사라 repo test target이 아니다."""
    return {
        "location": (
            "/home/smahn/workspace/reference/project_manager/.project_manager/.local/"
            "review_rounds.json"
        ),
        "failure": "PM-owned legacy 기록과 current-truth 감사가 끝나지 않음",
        "design": "PM이 같은 fix 단계에서 ADR·문서·local 기록을 일회 정리",
        "test": (
            "adopter PM 홈의 두 current 기록과 ADR/index/architecture/domain을 "
            "종결 감사해 legacy resolution 합계 0을 기록한다"
        ),
        "command": python_argv_command("-c", "print(0)"),
        "expected": "0",
    }


def _prepare_single_finding_fix(
    pd, pm_home: Path, slot: Path, tickets: Path, *, ticket: str,
    finding_id: str, contract: dict[str, str], scope: str, verify_row: dict,
):
    spec_path = _write_spec(
        tickets, ticket, rounds=("code-reviewer", "developer"),
    )
    _collect_review_round(
        pd, pm_home, slot, ticket, [finding_id],
        fix_contracts={finding_id: contract},
    )
    _append_disposition(pd, spec_path, [{
        "id": finding_id, "decision": "accepted", "reason": "PM 수락",
        "scope": scope, "prerequisite": "",
    }])
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    seed = plan.path.read_text(encoding="utf-8")
    plan.path.write_text(
        _without_verify_block(pd, seed) + "\n" + _verify_fence(pd, [verify_row]),
        encoding="utf-8", newline="",
    )
    return plan


def test_pm_owned_absolute_audit_contract_skips_developer_target_and_command(
    pd, rounds_env, monkeypatch,
):
    pm_home, slot, tickets, _sync = rounds_env
    contract = _pm_owned_audit_contract()
    row = {
        "id": "F-003", "machine_verifiable": False, "command": "",
        "expected": "legacy resolution 합계 0과 current-truth 정렬을 PM이 기록한다",
        "before": "", "reason": review_form.PM_REVIEW_VERIFY_PM_OWNED_REASON,
    }
    plan = _prepare_single_finding_fix(
        pd, pm_home, slot, tickets, ticket="T-7041", finding_id="F-003",
        contract=contract, scope="pm-owned: ADR·문서·local 기록", verify_row=row,
    )
    real_run = review_command._run_required_test
    calls: list[str] = []

    def record_targeted(command, expected, *, cwd):
        calls.append(command)
        return real_run(command, expected, cwd=cwd)

    monkeypatch.setattr(review_command, "_run_required_test", record_targeted)
    result = delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )
    assert result.changed is True
    assert contract["command"] not in calls


@pytest.mark.parametrize("scope,reason", (
    ("F-003 developer 범위", "pm-owned"),
    ("pm-owned: ADR·문서·local 기록", "design-judgment"),
))
def test_pm_owned_scope_and_false_verify_must_match_loudly(
    pd, rounds_env, scope, reason,
):
    pm_home, slot, tickets, _sync = rounds_env
    suffix = "7042" if reason == "pm-owned" else "7043"
    row = {
        "id": "F-003", "machine_verifiable": False, "command": "",
        "expected": "PM 감사 완료 기준 실값", "before": "", "reason": reason,
    }
    plan = _prepare_single_finding_fix(
        pd, pm_home, slot, tickets, ticket=f"T-{suffix}", finding_id="F-003",
        contract=_pm_owned_audit_contract(), scope=scope, verify_row=row,
    )
    with pytest.raises(delegate_rounds.TerminalFixCollectError, match="PM-owned"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


# ── T-0893: 삭제 지적의 돌려받기 판정 ────────────────────────────────────────

_NO_TEST_TARGET_PROSE = "산문 회귀만 적고 repo-relative 테스트 파일은 지정하지 않는다"


def _design_judgment_row(finding_id: str) -> dict:
    """기계 재현이 아니라 사람 판단으로 닫는 developer-owned verify 행."""
    return {
        "id": finding_id, "machine_verifiable": False, "command": "",
        "expected": "사람 판단 필요", "before": "", "reason": "design-judgment",
    }


def _commit_slot_file(slot: Path, relative: str, body: str) -> Path:
    """슬롯 HEAD 에 파일 하나를 심는다 — 준비가 고정할 base_rev 의 내용이다."""
    path = slot / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8", newline="\n")
    assert _git(slot, "add", "--", relative).returncode == 0
    assert _git(slot, "commit", "-qm", f"seed {relative}").returncode == 0
    return path


def test_deleted_paths_count_as_this_round_changes(pd, rounds_env):
    """코드와 그 테스트를 함께 지운 fix 는 돌려받을 수 있다 — 삭제도 이 라운드의 산출이다."""
    pm_home, slot, tickets, _sync = rounds_env
    dead_source = _commit_slot_file(slot, "src/dead_module.py", "def dead():\n    pass\n")
    dead_test = _commit_slot_file(
        slot, "tests/test_dead_module.py",
        "from src.dead_module import dead\n\n\ndef test_dead():\n    assert dead() is None\n",
    )
    contract = dict(
        _fix_contract("F-001"),
        location="src/dead_module.py 의 dead — 남은 호출자가 없다",
        test="tests/test_dead_module.py 는 그 함수만 재는 회귀라 함께 지운다",
    )
    plan = _prepare_single_finding_fix(
        pd, pm_home, slot, tickets, ticket="T-7044", finding_id="F-001",
        contract=contract, scope="F-001 developer 범위",
        verify_row=_design_judgment_row("F-001"),
    )
    dead_test.unlink()
    dead_source.unlink()

    changed = delegate_copy_git._developer_round_changed_paths(
        pm_paths._repo_root_for_cwd(slot), base_rev="HEAD",
    )
    assert {"src/dead_module.py", "tests/test_dead_module.py"} <= changed
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, ).changed is True


def test_fix_contract_without_a_test_target_is_carried_by_location_paths(
    pd, rounds_env,
):
    """붙일 테스트가 없는 삭제 지적 — 계약이 적은 고칠 자리가 이번 diff 에 있으면 돌려받을 수 있다."""
    pm_home, slot, tickets, _sync = rounds_env
    dead_source = _commit_slot_file(slot, "src/dead_import.py", "import math\n")
    contract = dict(
        _fix_contract("F-001"),
        location="src/dead_import.py 의 import math — 이 모듈은 math 를 쓰지 않는다",
        test="죽은 import 삭제라 새로 붙일 회귀가 없다 — 전체 회귀가 그대로 초록이면 된다",
    )
    plan = _prepare_single_finding_fix(
        pd, pm_home, slot, tickets, ticket="T-7045", finding_id="F-001",
        contract=contract, scope="F-001 developer 범위",
        verify_row=_design_judgment_row("F-001"),
    )
    dead_source.unlink()

    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, ).changed is True


def test_contract_paths_untouched_by_this_round_still_reject(pd, rounds_env):
    """근거 없는 지적은 여전히 거부다 — 계약이 지목한 자리를 이번 라운드가 안 바꿨다."""
    pm_home, slot, tickets, _sync = rounds_env
    contract = dict(_fix_contract("F-001"), test=_NO_TEST_TARGET_PROSE)
    plan = _prepare_single_finding_fix(
        pd, pm_home, slot, tickets, ticket="T-7046", finding_id="F-001",
        contract=contract, scope="F-001 developer 범위",
        verify_row=_design_judgment_row("F-001"),
    )
    with pytest.raises(
        delegate_rounds.TerminalFixCollectError,
        match=r"이 fix diff에 .*\.project_manager/tools/pm_delegate\.py",
    ):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


def test_contract_naming_no_repo_path_at_all_is_refused(pd, rounds_env):
    """바꿀 자리를 대지 못한 계약은 대조할 것이 없어 거부다."""
    pm_home, slot, tickets, _sync = rounds_env
    contract = dict(
        _fix_contract("F-001"),
        location="돌려받기 판정 언저리", test=_NO_TEST_TARGET_PROSE,
    )
    plan = _prepare_single_finding_fix(
        pd, pm_home, slot, tickets, ticket="T-7047", finding_id="F-001",
        contract=contract, scope="F-001 developer 범위",
        verify_row=_design_judgment_row("F-001"),
    )
    with pytest.raises(
        delegate_rounds.TerminalFixCollectError,
        match="location 에 적힌 파일 중 이 fix diff에 바뀐 것이 없습니다: 돌려받기 판정 언저리",
    ):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


def test_architect_test_target_still_requires_a_path(pd):
    """reviewer fix 기준의 완화가 architect 기준까지 풀지 않는다."""
    with pytest.raises(delegate_errors.DelegateError, match="첫 토큰이 경로가 아닙니다"):
        review_contract._contract_target(
            _NO_TEST_TARGET_PROSE, "architect 필수 테스트 AT-001.target", required=True,
        )
    assert review_contract._contract_target(
        _NO_TEST_TARGET_PROSE, "reviewer 추가 회귀 F-001.test", required=False,
    ) is None

    payload = json.dumps({
        "version": review_form.ARCHITECT_TEST_VERSION,
        "tests": [{
            "id": "AT-001", "target": _NO_TEST_TARGET_PROSE,
            "command": python_argv_command("--version"), "expected": "Python",
            "negative": "계약 대상 누락을 거부",
        }],
    }, ensure_ascii=False)
    with pytest.raises(delegate_errors.DelegateError, match="첫 토큰이 경로가 아닙니다"):
        review_contract.parse_architect_tests(
            f"```{review_form.ARCHITECT_TEST_BLOCK}\n{payload}\n```\n"
        )


def test_deletion_is_shared_by_both_checks_and_the_architect_command_catches_it(pd, rounds_env):
    """F-007: `D` 는 두 검사가 공유하고, architect 검사는 뒤의 명령 실행이 잡는다.

    삭제를 세는 집합 하나를 reviewer fix 계약 검사와 architect 필수 테스트 대상 검사가 함께
    본다 — 그래서 계약이 지목한 테스트를 **지운** 라운드도 대상 검사만으로는 통과한다. 막는
    것은 그 직후의 계약 command 실행이다(지워진 노드를 지목한 명령은 red). 기준을 인자로
    가르지 않는 이유가 이것이라 그 사실을 회귀로 고정한다.
    """
    _pm_home, slot, _tickets, _sync = rounds_env
    contract_target = "tests/test_architect_contract_target.py"
    contract_path = _commit_slot_file(
        slot, contract_target, "def test_target():\n    assert True\n",
    )
    contract_path.unlink()

    changed = delegate_copy_git._developer_round_changed_paths(
        pm_paths._repo_root_for_cwd(slot), base_rev="HEAD",
    )
    # 대상 검사가 보는 집합에 지운 파일이 들어 있다 — 삭제 판정은 하나이고 공유된다.
    assert contract_target in changed

    # 실질 방어는 그 다음 줄이다 — 계약 command 가 그 노드를 찾지 못해 green 이 아니다.
    problem = review_command._run_required_test(
        python_argv_command("-m", "pytest", contract_target, "-q"),
        "1 passed", cwd=slot,
    )
    assert problem is not None
    assert "green이 아닙니다" in problem


def test_collect_refuses_a_verify_command_outside_the_safety_boundary(pd, rounds_env):
    """역방향 — 금지 토큰 커맨드는 종전대로 거부다(실행 전 · 파서 경계 그대로)."""
    pm_home, slot, tickets, _sync = rounds_env
    third, seed_three = _gap_round_then_prepare_next(
        pd, pm_home, slot, tickets, "T-7039",
    )
    rows = [
        {"id": "F-001", "machine_verifiable": True,
         "command": _report_command("2 passed") + " | tee out.txt",
         "expected": "2 passed", "before": "1 failed", "reason": ""},
        {"id": "F-002", "machine_verifiable": True,
         "command": _report_command("2 passed"), "expected": "2 passed",
         "before": "1 failed", "reason": ""},
    ]
    third.path.write_text(
        _without_verify_block(pd, seed_three) + "\n" + _verify_fence(pd, rows),
        encoding="utf-8", newline="",
    )

    with pytest.raises(delegate_errors.DelegateError, match="금지 토큰"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, )

    assert third.run_dir.exists()
    assert not (out := slot / "out.txt").exists(), f"셸 해석이 열렸다: {out}"


def test_collect_of_a_round_without_verify_rows_is_unchanged(pd, rounds_env):
    """역방향 — verify 행이 없는 라운드(최초 구현·리뷰 역할)의 돌려받기는 종전 그대로다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7040", rounds=("architect", "developer"))
    architect = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7040", role="architect", cwd=slot, )
    architect.path.write_text(
        architect.path.read_text(encoding="utf-8") + "\n## 메모\n- 실산출\n",
        encoding="utf-8", newline="",
    )
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=architect.path, cwd=slot, ).changed is True

    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7040", role="developer", cwd=slot, )
    assert review_form.PM_REVIEW_VERIFY_BLOCK not in first.path.read_text(encoding="utf-8")
    first.path.write_text(
        first.path.read_text(encoding="utf-8") + "\n## 메모\n- 실산출\n",
        encoding="utf-8", newline="",
    )

    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=first.path, cwd=slot, ).changed is True


def test_filled_fix_round_after_a_gap_report_stays_green(pd, rounds_env, monkeypatch, capsys):
    """역방향 — 빈 양식이 요구한 행을 전부 채운 fix 라운드는 영향받지 않는다(rc=0·남는 것 없음)."""
    pm_home, slot, tickets, _sync = rounds_env
    third, seed_three = _gap_round_then_prepare_next(
        pd, pm_home, slot, tickets, "T-7036",
    )
    rows = [
        {"id": "F-001", "machine_verifiable": True,
         "command": _report_command("1 passed"), "expected": "1 passed",
         "before": "1 failed", "reason": ""},
        {"id": "F-002", "machine_verifiable": True,
         "command": _report_command("2 passed"), "expected": "2 passed",
         "before": "1 failed", "reason": ""},
    ]
    third.path.write_text(
        _without_verify_block(pd, seed_three) + "\n" + _verify_fence(pd, rows),
        encoding="utf-8", newline="",
    )

    collected = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=third.path, cwd=slot, )

    assert collected.changed is True
    template = _verify_template_of(pd, pm_home, "T-7036")
    assert template.missing == () and template.gap == () and template.stale == ()
    assert [source for source, _row in template.machine_rows] == [3, 3]
    capsys.readouterr()
    assert _verify_template_rc(pd, pm_home, monkeypatch, "T-7036") == 0


# ── 경로 예산 · 권한 범위 ─────────────────────────────────────────────────

def test_run_dir_path_has_no_role_segment_and_fits_budget(pd):
    """`<role>` 세그먼트 제거로 Windows MAX_PATH 여유가 늘었다(경로 예산 회귀)."""
    relative = delegate_copy_store._ticket_copy_relative_path(
        "C-T-2001", "a" * 32, "T-2001", "01-code-reviewer.md")
    text = relative.as_posix()
    assert "code-reviewer/" not in text.rsplit("/", 1)[0]
    assert len(text) <= 120
    # 이전 레이아웃(`<ticket>/<role>/<run>/ticket-<ticket>.md`)보다 짧다.
    legacy = (
        delegate_records.TICKET_COPY_REL_ROOT / "T-2001" / "code-reviewer" / ("a" * 32)
        / "ticket-T-2001.md"
    ).as_posix()
    assert len(text) < len(legacy)


def _round_write_scope_of(pd, round_plan):
    """그 라운드 실행이 여는 쓰기 자리 — 엔진 함수를 그대로 쓴다(좌표 재조립 금지)."""
    return delegate_execute._round_write_scope(round_plan, review_form.INTERNAL_REVIEW_ROLE)


def _plan_for(pd, tmp_path: Path, ticket: str, run_hex: str):
    run_dir = tmp_path / "worktree" / delegate_records.TICKET_COPY_REL_ROOT / ticket / run_hex
    run_dir.mkdir(parents=True)
    copy = run_dir / "01-code-reviewer.md"
    copy.write_text("## 리뷰 (code-reviewer · 2026-08-18)\n", encoding="utf-8", newline="\n")
    return copy


def test_codex_reviewer_opens_the_legacy_row_run_dir(pd, monkeypatch, tmp_path):
    """묶음 키 없는 옛 행 구성(`<루트>/<티켓>/<run>/`)도 그 run-dir 전체를 그대로 연다."""
    temp_root = tmp_path / "pm-home-temp"
    temp_root.mkdir()
    copy = _plan_for(pd, tmp_path, "T-2001", "a" * 32)
    monkeypatch.setattr(delegate_temp, '_read_tmp_root', lambda _home: temp_root)
    argv, _stdin, prompt_path, read_tmp = delegate_transport._prepare_attempt_transport(
        pm_paths.home_at(pd.REPO), "codex", "gpt-x", None, "code-reviewer", tmp_path / "worktree", "review",
        cluster_run_dir=copy.parent,
    )
    try:
        assert argv[argv.index("-s") + 1] == "workspace-write"
        assert _codex_global_added_dirs(argv) == [str(copy.parent)]
        assert _CODEX_NETWORK_OVERRIDE_VALUE in argv[:argv.index("exec")]
        assert argv[argv.index("-C") + 1] == str(read_tmp.path)
        assert temp_root in read_tmp.path.parents      # 주입한 임시 루트에 붙었다
    finally:
        delegate_temp._cleanup_attempt_transport(prompt_path, read_tmp)


_CODEX_NETWORK_OVERRIDE_VALUE = "sandbox_workspace_write.network_access=true"


def _codex_global_added_dirs(argv: list[str]) -> list[str]:
    """argv 의 모든 `--add-dir` 값 — 하나라도 exec 뒤에 있으면 실패한다(전역 옵션)."""
    exec_index = argv.index("exec")
    positions = [index for index, token in enumerate(argv) if token == "--add-dir"]
    assert all(index < exec_index for index in positions), argv
    return [argv[index + 1] for index in positions]


def test_codex_reviewer_opens_the_whole_cluster_run_dir(
        pd, rounds_env, monkeypatch, tmp_path):
    """실 준비 산출 대조 — `--add-dir` 값이 `ClusterCopyPlan.run_dir` 과 정확히 같다.

    새 layout 에서 쓰기 허용 범위는 **묶음 run-dir 전체**다. 티켓 자리 하나(`<run>/<티켓>/`)만
    열면 같은 run 의 다른 자리가 read-only 라 묶음 라운드가 산출을 못 쓴다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7101")
    _write_spec(tickets, "T-7102")
    _declare_rounds(
        tickets, ["T-7101", "T-7102"], ("code-reviewer",), cluster="C-batch")
    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-batch", tickets=("T-7101", "T-7102"), role="code-reviewer",
        cwd=slot, )
    temp_root = tmp_path / "pm-home-temp"
    temp_root.mkdir()
    monkeypatch.setattr(delegate_temp, '_read_tmp_root', lambda _home: temp_root)

    argv, _stdin, prompt_path, read_tmp = delegate_transport._prepare_attempt_transport(
        pm_paths.home_at(pd.REPO), "codex", "gpt-x", None, "code-reviewer", slot, "review",
        cluster_run_dir=_round_write_scope_of(pd, plan.rounds[0]),
    )

    try:
        # 추가 루트는 묶음 run-dir 하나뿐이다 — 원 작업 트리·원 git 메타데이터는 열리지 않는다.
        assert _codex_global_added_dirs(argv) == [str(plan.run_dir)]
        opened = str(plan.run_dir)
        assert str(slot) not in _codex_global_added_dirs(argv)
        assert _CODEX_NETWORK_OVERRIDE_VALUE in argv[:argv.index("exec")]
        assert temp_root in read_tmp.path.parents      # 주입한 임시 루트에 붙었다
        # 자리 하나가 아니라 run 전체다 — 두 티켓 자리가 그 아래 산다.
        assert sorted(item.name for item in Path(opened).iterdir()) == [
            "T-7101", "T-7102"]
        assert {str(round_plan.run_dir) for round_plan in plan.rounds} != {opened}
        # 라운드 좌표는 준비가 실은 값 그대로다(자리 경로 역산이 아니다).
        for round_plan in plan.rounds:
            assert round_plan.cluster_run_dir == plan.run_dir
    finally:
        delegate_temp._cleanup_attempt_transport(prompt_path, read_tmp)


def test_a_plan_without_the_run_dir_coordinate_is_loud(pd, tmp_path):
    """좌표 없는 계획으로 리뷰 실행에 들어가면 쓰기 자리를 조용히 좁히지 않고 멈춘다."""
    plan = delegate_rounds.TicketCopyPlan(
        tmp_path / "slot" / "01-code-reviewer.md", tmp_path / "slot", "T-7103",
        review_form.INTERNAL_REVIEW_ROLE, 1, tmp_path / "board" / "01-code-reviewer.md",
        "d" * 32, "F-001", None,
    )

    with pytest.raises(delegate_errors.DelegateError, match="묶음 run-dir 좌표"):
        delegate_execute._round_write_scope(plan, review_form.INTERNAL_REVIEW_ROLE)
    # 라운드 준비가 없거나 리뷰 실행이 아니면 열 자리 자체가 없다(종전 구성).
    assert delegate_execute._round_write_scope(plan, "developer") is None
    assert delegate_execute._round_write_scope(None, review_form.INTERNAL_REVIEW_ROLE) is None


@pytest.mark.parametrize("harness,model", [("claude", "sonnet"), ("opencode", "prov/m")])
def test_non_codex_reviewer_warns_and_keeps_selected_target(
        pd, monkeypatch, tmp_path, capsys, harness, model):
    temp_root = tmp_path / "pm-home-temp"
    temp_root.mkdir()
    copy = _plan_for(pd, tmp_path, "T-2002", "b" * 32)
    monkeypatch.setattr(delegate_temp, '_read_tmp_root', lambda _home: temp_root)
    argv, _stdin, prompt_path, read_tmp = delegate_transport._prepare_attempt_transport(
        pm_paths.home_at(pd.REPO), harness, model, None, "code-reviewer", tmp_path / "worktree", "review",
        cluster_run_dir=copy.parent,
    )
    try:
        assert argv[0] == harness
        assert temp_root in read_tmp.path.parents      # 주입한 임시 루트에 붙었다
        if harness == "opencode":
            assert argv[argv.index("--agent") + 1] == "code-reviewer"
        warning = capsys.readouterr().err
        assert "단일-path write 격리" in warning
    finally:
        delegate_temp._cleanup_attempt_transport(prompt_path, read_tmp)


def test_all_prompt_wires_get_the_same_round_preamble(pd, tmp_path):
    run_dir = tmp_path / "run"
    run_dir.mkdir()
    plan = delegate_rounds.TicketCopyPlan(
        run_dir / "01-developer.md", run_dir, "T-3001", "developer", 1,
        tmp_path / "board" / "01-developer.md", "c" * 32, "", None,
    )
    note = delegate_prompt._ticket_copy_preamble(plan)
    assert str(plan.path) in note
    assert delegate_rounds.TICKET_COPY_SPEC_NAME in note and delegate_rounds.TICKET_COPY_ROUNDS_DIRNAME in note
    assert "(첫 줄 헤더는 그대로 두고 그 아래 빈 양식을 채운다)" in note
    assert note.endswith("이 파일은 응답과 별개로 종료 시 엔진이 돌려받는다.")
    for prompt in ("full payload", "resume 바뀐 부분", "fallback"):
        assert delegate_prompt._with_ticket_copy_preamble(prompt, plan).startswith(note)
    # 이미 붙은 프롬프트에 두 번 붙지 않는다.
    once = delegate_prompt._with_ticket_copy_preamble("full payload", plan)
    assert delegate_prompt._with_ticket_copy_preamble(once, plan) == once


def test_cluster_round_preamble_states_where_each_ticket_writes(pd, tmp_path):
    run_dir = tmp_path / "run"
    run_dir.mkdir()
    plans = tuple(
        delegate_rounds.TicketCopyPlan(
            run_dir / ticket / "01-developer.md", run_dir, ticket, "developer", 1,
            tmp_path / "board" / ticket / "01-developer.md", "d" * 32, "", None,
        )
        for ticket in ("T-3101", "T-3102")
    )
    cluster = delegate_rounds.ClusterCopyPlan(run_dir, "C-plain", "d" * 32, "developer", plans)
    note = delegate_prompt._round_copy_preamble(None, cluster)
    assert "(첫 줄 헤더는 그대로 두고 그 아래 빈 양식을 채운다)" in note
    for plan in plans:
        assert f"- {plan.ticket}: {plan.path}" in note
    assert note.endswith("이 파일들은 응답과 별개로 종료 시 엔진이 돌려받는다.")


# ── 삭제 목록 부재 ────────────────────────────────────────────────────────

@pytest.mark.parametrize("symbol", DELETED_SYMBOLS)
def test_single_file_container_devices_are_gone(pd, symbol):
    assert not hasattr(pd, symbol), f"{symbol} 이 아직 살아 있다 — 삭제가 절반만 됐다"


def test_removed_cli_surface_is_gone(pd):
    parser = delegate_cmd.build_subcommand_parser("ticket")
    text = parser.format_help()
    assert "seal-backfill" not in text
    assert "--transfer-from" not in text
    assert "--capability-stdin" not in text
    for command in ("prepare", "collect", "copies"):
        assert command in text
    copies = next(
        action.choices["copies"] for action in parser._actions
        if isinstance(action, argparse._SubParsersAction)
    )
    copies_help = copies.format_help()
    assert "--uncollected" in copies_help
    review = delegate_cmd.build_subcommand_parser("review")
    review_commands = next(
        set(action.choices) for action in review._actions
        if isinstance(action, argparse._SubParsersAction)
    )
    assert review_commands == {"accepted", "disposition-template", "verify-template"}


def test_record_relocated_to_delegate_rounds(pd, tmp_path):
    assert delegate_records.DELEGATE_ROUNDS_RECORD_REL_PATH.name == "delegate-rounds.jsonl"
    assert delegate_records._delegate_rounds_record_path(tmp_path) == (
        tmp_path.resolve() / delegate_records.DELEGATE_ROUNDS_RECORD_REL_PATH
    )


def test_role_sets_match_the_rounds_function(pd):
    """역할 집합의 단일 진실은 공용 함수다 — 라벨 사본은 두지 않는다([[ADR-0090]] R4 에서 삭제)."""
    assert not hasattr(pd, "EXTERNAL_REVIEW_SECTION_LABEL")
    assert set(delegate_records.TICKET_COPY_ROLES) == set(round_rules.ROLES)


# ── 거부된 준비는 board 를 건드리지 않는다 ([[T-0750]] 리뷰 F-001) ─────────

def _board_side_effects(pm_home: Path, ticket: str) -> tuple[list[str], list[dict]]:
    directory = _rounds_dir(pm_home, ticket)
    rounds = sorted(item.name for item in directory.iterdir()) if directory.is_dir() else []
    return rounds, [row for row in _record_rows(pm_home) if row["ticket"] == ticket]


def test_ignore_rejection_leaves_no_board_round_or_record_row(pd, rounds_env):
    """ignore 규칙 미검증 슬롯의 거부는 예약 **앞**이라 board 부작용이 0이다.

    뒤에 두면 돌려받기 불가능한 고아 라운드(기록 행이 없어 돌려받기가 거부한다)가 남고 순번 하나가
    영구 소모된다.
    """
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7200")
    assert _git(slot, "rm", "-q", "--cached", ".project_manager/.gitignore").returncode == 0

    with pytest.raises(delegate_errors.DelegateError, match="untracked"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7200", role="developer", cwd=slot, )

    assert _board_side_effects(pm_home, "T-7200") == ([], [])
    assert sync_log == []


@pytest.mark.parametrize(
    ("ticket", "role", "pattern"),
    [
        ("T-7201", "reviewer-not-a-role", "미지원 역할"),
        ("T-7299", "developer", "ticket not found"),
    ],
    ids=("role", "missing-ticket"),
)
def test_pre_reservation_rejections_have_no_board_side_effect(
        pd, rounds_env, ticket, role, pattern):
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7201")
    with pytest.raises(delegate_errors.DelegateError, match=pattern):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role=role, cwd=slot, )
    assert _board_side_effects(pm_home, ticket) == ([], [])
    assert sync_log == []


def test_done_ticket_rejection_has_no_board_side_effect(pd, rounds_env):
    pm_home, slot, tickets, sync_log = rounds_env
    done = tickets.parent / "done"
    done.mkdir()
    (done / "T-7202-rounds.md").write_text(
        _spec_text("T-7202", status="done"), encoding="utf-8", newline="\n",
    )
    with pytest.raises(delegate_errors.DelegateError, match="open/claimed 또는 draft×architect"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7202", role="developer", cwd=slot, )
    assert _board_side_effects(pm_home, "T-7202") == ([], [])
    assert sync_log == []


# ── 무편집 판정은 시점에 의존하지 않는다 ([[T-0750]] 리뷰 F-002) ───────────

def _reviewer_output(pd, form_text: str, finding_id: str) -> str:
    block = json.dumps({
        "version": review_form.PM_REVIEW_VERSION,
        "findings": [{
            "id": finding_id, "class": "implementation-defect", "severity": "must-fix",
            "authority": "[[ADR-0090]] §경계", "evidence": "probe rc=1",
            "recommendation": f"{finding_id}만 수정",
            "fix_contract": _fix_contract(finding_id), "design_change": False,
        }],
        "confirmations": [],
    }, ensure_ascii=False)
    return (
        form_text.partition("\n")[0]
        + f"\n\n## must-fix\n- {finding_id}\n\n## 판정\n판정: 반려 · finding 1건(must-fix 1건)\n\n"
        + f"```{review_form.PM_REVIEW_BLOCK}\n{block}\n```\n"
    )


def test_parallel_reviewer_rounds_keep_the_untouched_seed_unharvested(
        pd, rounds_env, capsys):
    """같은 역할 2라운드 병렬(설계가 명시 허용) — 앞 라운드 돌려받기가 뒤 라운드 판정을 뒤집지 않는다.

    빈 양식을 돌려받기 **시점**에 재렌더해 비교하면 프리필 입력이 그 사이 바뀌어, 손대지 않은 슬롯
    파일을 '산출 있음'으로 돌려받는다(board 커밋 + run 닫힘). 판정 입력은 예약이 쓴 board 라운드
    bytes 여야 한다.
    """
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7203", rounds=("code-reviewer", "code-reviewer"))
    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7203", role="code-reviewer", cwd=slot, )
    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7203", role="code-reviewer", cwd=slot, )
    assert (first.ordinal, second.ordinal) == (1, 2)
    untouched = second.path.read_bytes()

    first.path.write_text(
        _reviewer_output(pd, first.path.read_text(encoding="utf-8"), "F-001"),
        encoding="utf-8", newline="",
    )
    before_sync = list(sync_log)

    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=first.path, cwd=slot, ).changed is True
    capsys.readouterr()

    assert second.path.read_bytes() == untouched
    result = delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=second.path, cwd=slot, )
    assert result.changed is False
    assert "산출 없음" in capsys.readouterr().err
    assert second.run_dir.exists()
    assert second.board_path.read_bytes() == untouched
    assert sync_log[:len(before_sync)] == before_sync
    assert [paths for _message, paths in sync_log[len(before_sync):]] == [[first.board_path]]


def test_slot_write_failure_after_the_reservation_names_the_leftover_round(
    pd, rounds_env, monkeypatch,
):
    """예약 뒤 실패는 board 에 라운드를 남긴다 — 진단이 그 좌표와 이후 상태를 말한다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7216", rounds=("developer", "developer"))

    def _boom(*_args, **_kwargs):
        raise OSError("디스크 가득")

    monkeypatch.setattr(delegate_copy_store, "_write_exclusive_file", _boom)
    with pytest.raises(delegate_errors.DelegateError) as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7216", role="developer", cwd=slot, )

    message = str(caught.value)
    assert "티켓 라운드 사본 생성 실패" in message
    assert "01-developer.md" in message and "순번 1" in message
    assert "산출 없음" in message and "다음 순번" in message
    # 예약은 되돌리지 않는다(보상 삭제는 순번 빈틈을 만든다) — 진단이 말한 그대로다.
    assert [item.name for item in _rounds_dir(pm_home, "T-7216").iterdir()] == [
        "01-developer.md"]
    monkeypatch.undo()
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7216", role="developer", cwd=slot, )
    assert plan.ordinal == 2




def test_pending_previous_round_is_not_a_prefill_source(pd, rounds_env, capsys):
    """돌려받지 않은(pending) 앞 라운드는 자리표시자뿐이라 프리필 공급원이 아니다 ([[T-0750]] 리뷰 F-006).

    빼지 않으면 정상 경로(앞 라운드 진행 중)에서 '빈 양식으로 낮춤' 경고가 나가 진짜 이상 신호를 덮는다.
    규칙은 사이드카 함수 하나가 소유한다 — pm_delegate 는 자기 사본을 두지 않는다.
    """
    assert not hasattr(pd, "_previous_round_of_role")
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7204", rounds=("code-reviewer", "code-reviewer"))
    delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7204", role="code-reviewer", cwd=slot, )
    capsys.readouterr()
    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7204", role="code-reviewer", cwd=slot, )
    warning = capsys.readouterr().err
    assert "빈 양식으로 낮춰" not in warning
    block_text = second.path.read_text(encoding="utf-8").partition(
        f"```{review_form.PM_REVIEW_BLOCK}"
    )[2].replace(" ", "")
    assert '"confirmations":[{"id":"F-NNN"' in block_text


# ── 돌려받기 입력 검증 = 기록 인가 경로 전량 일치 ([[T-0750]] 리뷰 F-003) ──────

def _record_path(pm_home: Path) -> Path:
    return pm_home / ".project_manager" / ".local" / "delegate-rounds.jsonl"


def _append_raw_record_line(pm_home: Path, payload: str) -> None:
    path = _record_path(pm_home)
    with path.open("a", encoding="utf-8", newline="") as handle:
        handle.write(payload + "\n")


def _rewrite_last_row(pm_home: Path, **changes) -> dict:
    rows = _record_rows(pm_home)
    row = dict(rows[-1])
    row.update(changes)
    _append_raw_record_line(
        pm_home, json.dumps(row, ensure_ascii=False, sort_keys=True, separators=(",", ":")),
    )
    return row


def test_collect_refuses_a_row_whose_binding_does_not_match_the_path(pd, rounds_env):
    """기록 행의 (순번·역할)이 요청 경로와 어긋나면 돌려받지 않는다 — run 도 지우지 않는다."""
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7205")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7205", role="developer", cwd=slot, )
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n산출\n", encoding="utf-8", newline="",
    )
    _rewrite_last_row(pm_home, ordinal=2)

    before_sync = list(sync_log)

    with pytest.raises(delegate_errors.DelegateError, match="기록이 인가한 라운드 경로와 불일치"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )
    assert plan.run_dir.exists() and plan.path.exists()
    assert sync_log == before_sync


def test_collect_refuses_a_row_pointing_outside_or_above_the_run_dir(pd, rounds_env):
    """조작된 행이 run-dir 밖·상위를 가리켜도 거부한다 — `force_rmtree` 가 남의 자리를 지우지 않는다."""
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7206", rounds=("developer", "developer"))
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7206", role="developer", cwd=slot, )
    sibling = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7206", role="developer", cwd=slot, )
    above = plan.run_dir.parent / plan.path.name
    above.write_text("## 구현 보충 (developer · 2026-08-18)\n\n밀반입\n",
                     encoding="utf-8", newline="\n")
    _rewrite_last_row(pm_home, copy=str(above))

    before_sync = list(sync_log)

    with pytest.raises(delegate_errors.DelegateError, match="기록이 인가한 라운드 경로와 불일치"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=above, cwd=slot, )
    # 형제 run 과 상위 디렉터리 어느 쪽도 사라지지 않는다.
    assert sibling.run_dir.exists() and plan.run_dir.exists() and above.exists()
    assert sync_log == before_sync


def test_collect_refuses_when_the_authorising_row_is_value_corrupt(pd, rounds_env):
    """행 값이 형식을 벗어나면 그 행은 기록에서 빠지고 돌려받기는 '준비 기록 없음'으로 거부된다."""
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7207")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7207", role="developer", cwd=slot, )
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n산출\n", encoding="utf-8", newline="",
    )
    # 준비 기록을 값 손상 행으로 덮는다(run_id 형식 위반) — 남는 인가 행이 없다.
    original = _record_rows(pm_home)[-1]
    broken = dict(original, run_id="not-a-run-id")
    _record_path(pm_home).write_text(
        json.dumps(broken, ensure_ascii=False, sort_keys=True, separators=(",", ":")) + "\n",
        encoding="utf-8", newline="",
    )

    before_sync = list(sync_log)

    with pytest.raises(delegate_errors.DelegateError, match="준비 기록 없음"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )
    assert plan.run_dir.exists() and plan.board_path.exists()
    assert sync_log == before_sync


def test_corrupt_record_lines_are_skipped_loudly_without_losing_other_runs(
        pd, rounds_env, capsys):
    """한 행의 손상이 다른 run 의 돌려받기를 막지 않는다 — 건너뛰되 조용하지 않다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7208")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7208", role="developer", cwd=slot, )
    _append_raw_record_line(pm_home, "{ not json")
    _append_raw_record_line(pm_home, json.dumps({"ticket": "T-7208"}))
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n산출\n", encoding="utf-8", newline="",
    )

    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, ).changed is True
    warning = capsys.readouterr().err
    assert warning.count("위임 라운드 기록 손상 행 건너뜀") >= 2


@pytest.mark.skipif(not posix_mode_supported(), reason="POSIX mode 왕복이 되는 환경 필요")
def test_record_is_owner_only(pd, rounds_env):
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7209")
    delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7209", role="developer", cwd=slot, )
    assert stat.S_IMODE(_record_path(pm_home).stat().st_mode) == 0o600


# ── 리뷰 라운드 돌려받기 내용 검사 (fail-early) ─────────────────────────────────
#
# 판정 범위에 올릴 수 없는 리뷰 산출은 board 라운드가 되지 못한다. 픽스처는 실 board 트리·실
# 라운드 파일·실 `delegate-rounds.jsonl` 이고, 리뷰 블록은 **엔진 빈 양식 렌더**에서 key·enum 을
# 받아 값만 채운다(스키마 재타이핑 0).


def _finding_values(pd, finding_id: str) -> dict:
    return {
        "id": finding_id,
        "class": review_form.PM_REVIEW_CLASSES[0],
        "severity": review_form.PM_REVIEW_SEVERITIES[0],
        "authority": "[[ADR-0090]] §경계",
        "evidence": f"{finding_id} probe rc=1",
        "recommendation": f"{finding_id}만 수정",
        "fix_contract": _fix_contract(finding_id),
        "design_change": False,
    }


def _confirmation_values(pd, finding_id: str) -> dict:
    return {
        "id": finding_id,
        "status": review_form.PM_REVIEW_CONFIRMATION_STATES[0],
        "evidence": f"{finding_id} 회귀 rc=0",
    }


def _review_body(pd, role: str, finding_ids, confirmation_ids=()) -> str:
    """리뷰 라운드 본문 — 블록 key·fence 는 엔진 빈 양식 렌더가 소유하고 값만 채운다."""
    confirmation_ids = list(confirmation_ids)
    skeleton = review_form.render_pm_review_block_skeleton(role, confirmation_ids)
    payload = review_form._pm_review_json_blocks(skeleton)[0].value
    finding_shape = payload["findings"][0]
    confirmation_shape = (
        payload["confirmations"][0] if payload["confirmations"]
        else {key: "" for key in review_form.PM_REVIEW_CONFIRMATION_KEYS}
    )
    payload["findings"] = [
        dict(finding_shape, **_finding_values(pd, finding_id))
        for finding_id in finding_ids
    ]
    payload["confirmations"] = [
        dict(confirmation_shape, **_confirmation_values(pd, finding_id))
        for finding_id in confirmation_ids
    ]
    listed = "\n".join(f"- {finding_id}" for finding_id in finding_ids) or "- 없음"
    verdict = "반려" if finding_ids else "통과"
    return (
        f"## must-fix\n{listed}\n\n"
        f"## 판정\n판정: {verdict} · finding {len(finding_ids)}건"
        f"(must-fix {len(finding_ids)}건)\n\n"
        + review_form._pm_review_block_text(payload)
    )


def _write_round_output(path: Path, body: str) -> str:
    """슬롯 라운드 파일에 산출을 쓴다 — 첫 줄 헤더는 그대로 둔다(라운드 규약)."""
    produced = path.read_text(encoding="utf-8").partition("\n")[0] + "\n\n" + body
    path.write_text(produced, encoding="utf-8", newline="")
    return produced


def _land_review_round(pd, pm_home: Path, slot: Path, ticket: str, body: str):
    """준비 → 산출 → 돌려받기 한 사이클(정상 착지 경로)."""
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="code-reviewer", cwd=slot, )
    _write_round_output(plan.path, body)
    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )
    assert result.changed is True
    return plan


def _land_round_bypassing_the_collect_check(
    pd, pm_home: Path, slot: Path, ticket: str, role: str, body: str,
):
    """돌려받기 검사 이전에 들어간 board 상태 재현 — 예약 라운드 파일을 직접 교체한다."""
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role=role, cwd=slot, )
    round_store.replace_round(
        plan.board_path,
        plan.board_path.read_text(encoding="utf-8").partition("\n")[0] + "\n\n" + body,
    )
    return plan


def _template_ids(pd, rendered: str) -> list[str]:
    """빈 양식이 프리필한 판정 대상 ID — 블록은 엔진 파서로 읽는다."""
    return [
        row["id"]
        for row in review_form._pm_review_json_blocks(rendered)[0].value["dispositions"]
    ]


def _fill_disposition_template(pd, rendered: str) -> str:
    """빈 양식을 **그대로** 채운다 — key·순서·fence 는 엔진 렌더 그대로 두고 값만 채운다."""
    payload = review_form._pm_review_json_blocks(rendered)[0].value
    assert "accepted" in review_form.PM_REVIEW_DECISIONS
    for row in payload["dispositions"]:
        assert row["decision"] == "<accepted|rejected>"
        row["decision"] = "accepted"
        row["reason"] = f"PM {row['id']} 수락"
        row["scope"] = f"{row['id']} 허용 범위"
    return (
        f"```{review_form.PM_REVIEW_DISPOSITION_BLOCK}\n"
        + json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        + "\n```\n"
    )


def _spec_and_rounds(pd, pm_home: Path, tickets: Path, ticket: str):
    spec_path = tickets / f"{ticket}-rounds.md"
    spec_text = spec_path.read_text(encoding="utf-8")
    tickets_root = pm_home / ".project_manager" / "wiki" / "tickets"
    return spec_path, spec_text, round_form.load_rounds(
        tickets_root, ticket, ticket_text=spec_text,
    )


def _collect_rc(pd, monkeypatch, pm_home: Path, slot: Path, copy_path: Path) -> int:
    """실 CLI rc — 소유 PM 홈 해소만 픽스처 좌표로 고정한다(판정은 엔진 그대로)."""
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    return delegate_cmd._cmd_ticket(pm_paths.home_at(pd.REPO, board_root=pm_paths._board_root_at(pd.REPO)), ["collect", "--copy", str(copy_path), "--cwd", str(slot)])


def test_redeclared_prior_finding_id_is_refused_at_collect(
    pd, rounds_env, monkeypatch, capsys,
):
    """확인 라운드가 선행 finding ID 를 `findings` 에 다시 실으면 돌려받기가 거부한다.

    재현 구성은 실측 사건 그대로다 — 같은 ID 를 `findings` 와 `confirmations` 양쪽에 기재.
    """
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7230", rounds=("code-reviewer", "code-reviewer"))
    first = _land_review_round(
        pd, pm_home, slot, "T-7230", _review_body(pd, "code-reviewer", ["F-007"]),
    )
    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7230", role="code-reviewer", cwd=slot, )
    reserved = second.board_path.read_bytes()
    _write_round_output(
        second.path, _review_body(pd, "code-reviewer", ["F-007"], ["F-007"]),
    )
    capsys.readouterr()

    before_sync = list(sync_log)

    rc = _collect_rc(pd, monkeypatch, pm_home, slot, second.path)

    assert rc == 1
    assert "F-007" in capsys.readouterr().err
    # 거부가 산출을 파괴하지 않는다 — board bytes 불변 + run-dir 유지(다시 돌려받기 가능).
    assert second.board_path.read_bytes() == reserved
    assert second.run_dir.exists() and second.path.exists()
    assert _record_rows(pm_home)[-1]["collected_at"] is None
    assert sync_log == before_sync

    # `findings` 에만 다시 실은 구성도 같은 돌려받기 쪽에서 거부된다(전역 유일성 기준).
    _write_round_output(second.path, _review_body(pd, "code-reviewer", ["F-007"]))
    assert _collect_rc(pd, monkeypatch, pm_home, slot, second.path) == 1
    assert "finding ID 재선언: F-007" in capsys.readouterr().err
    assert second.board_path.read_bytes() == reserved

    # 규약대로 고친 사본은 **같은 경로로** 다시 돌려받을 수 있다 — 거부는 run 을 닫지 않는다.
    produced = _write_round_output(
        second.path, _review_body(pd, "code-reviewer", ["F-008"], ["F-007"]),
    )
    assert _collect_rc(pd, monkeypatch, pm_home, slot, second.path) == 0
    assert second.board_path.read_text(encoding="utf-8") == produced
    assert not second.run_dir.exists()


def test_first_review_round_confirming_its_own_finding_is_refused_at_collect(
    pd, rounds_env, monkeypatch, capsys,
):
    """선행 선언이 공집합인 첫 리뷰 라운드의 자기-확인도 같은 돌려받기 쪽에서 거부된다."""
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7231", rounds=("code-reviewer",))
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7231", role="code-reviewer", cwd=slot, )
    reserved = plan.board_path.read_bytes()
    _write_round_output(
        plan.path,
        _review_body(pd, "code-reviewer", ["F-001", "F-002"], ["F-001", "F-002"]),
    )
    capsys.readouterr()

    before_sync = list(sync_log)

    rc = _collect_rc(pd, monkeypatch, pm_home, slot, plan.path)

    assert rc == 1
    assert "F-001, F-002" in capsys.readouterr().err
    assert plan.board_path.read_bytes() == reserved
    assert plan.run_dir.exists() and plan.path.exists()
    assert _record_rows(pm_home)[-1]["collected_at"] is None
    assert sync_log == before_sync

    # 선행 선언이 공집합이라 **어떤** 기존 ID 참조도 판정 범위에 없다 — 자기-확인이 아닌 확인도 거부다.
    _write_round_output(
        plan.path, _review_body(pd, "code-reviewer", ["F-001"], ["F-050"]),
    )
    assert _collect_rc(pd, monkeypatch, pm_home, slot, plan.path) == 1
    assert "confirmation 대상 finding 부재: F-050" in capsys.readouterr().err
    assert plan.board_path.read_bytes() == reserved


def test_the_two_refused_shapes_map_to_distinct_parser_branches(pd, rounds_env):
    """두 픽스처는 판정 범위의 **서로 다른** malformed 분기에 대응한다.

    검사 이전에 들어간 라운드(돌려받기 쪽을 지나지 않은 board 상태)로 재현한다 — 돌려받기 쪽이 막는
    구성이 판정면에서 무엇이었는지가 이 대조의 값이다.
    """
    pm_home, slot, tickets, _sync = rounds_env

    _write_spec(tickets, "T-7232", rounds=("code-reviewer", "code-reviewer"))
    first = _land_review_round(
        pd, pm_home, slot, "T-7232", _review_body(pd, "code-reviewer", ["F-007"]),
    )
    _land_round_bypassing_the_collect_check(
        pd, pm_home, slot, "T-7232", "code-reviewer",
        _review_body(pd, "code-reviewer", ["F-007"], ["F-007"]),
    )
    _spec, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7232")
    with pytest.raises(review_form.PMReviewError) as redeclared:
        review_state.parse_pm_review_accepted(spec_text, rounds)
    assert "티켓 안 finding ID 재선언: F-007" in str(redeclared.value)
    assert first.board_path.exists()

    _write_spec(tickets, "T-7233", rounds=("code-reviewer",))
    _land_round_bypassing_the_collect_check(
        pd, pm_home, slot, "T-7233", "code-reviewer",
        _review_body(pd, "code-reviewer", ["F-001"], ["F-001"]),
    )
    _spec2, spec_text2, rounds2 = _spec_and_rounds(pd, pm_home, tickets, "T-7233")
    with pytest.raises(review_form.PMReviewError) as self_confirmed:
        review_state.parse_pm_review_accepted(spec_text2, rounds2)
    assert "confirmation이 선행 finding ID를 참조하지 않음: F-001" in str(
        self_confirmed.value
    )
    assert str(redeclared.value) != str(self_confirmed.value)


def test_confirmation_round_referencing_prior_ids_still_lands(
    pd, rounds_env, monkeypatch, capsys,
):
    """역방향 확인 — 규약대로 쓴 확인 라운드(기존 ID 는 확인만·신규는 새 ID)는 그대로 착지한다."""
    pm_home, slot, tickets, sync_log = rounds_env
    _write_spec(tickets, "T-7234", rounds=("code-reviewer", "code-reviewer"))
    _land_review_round(
        pd, pm_home, slot, "T-7234", _review_body(pd, "code-reviewer", ["F-007"]),
    )
    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7234", role="code-reviewer", cwd=slot, )
    produced = _write_round_output(
        second.path, _review_body(pd, "code-reviewer", ["F-008"], ["F-007"]),
    )
    capsys.readouterr()

    rc = _collect_rc(pd, monkeypatch, pm_home, slot, second.path)

    assert rc == 0
    assert second.board_path.read_text(encoding="utf-8") == produced
    assert not second.run_dir.exists()          # 정상 돌려받기 = run 닫힘
    assert _record_rows(pm_home)[-1]["collected_at"] is not None
    assert [paths for _message, paths in sync_log][-1] == [second.board_path]


def test_confirmation_only_and_finding_zero_rounds_pass_the_check(
    pd, rounds_env, monkeypatch, capsys,
):
    """역방향 — 확인 전용 라운드와 finding 0건 통과 라운드는 검사를 그대로 지난다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(
        tickets, "T-7240",
        rounds=("code-reviewer", "code-reviewer", "code-reviewer"))
    _land_review_round(
        pd, pm_home, slot, "T-7240", _review_body(pd, "code-reviewer", ["F-001"]),
    )
    confirming = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7240", role="code-reviewer", cwd=slot, )
    produced = _write_round_output(
        confirming.path, _review_body(pd, "code-reviewer", [], ["F-001"]),
    )
    capsys.readouterr()

    assert _collect_rc(pd, monkeypatch, pm_home, slot, confirming.path) == 0
    assert confirming.board_path.read_text(encoding="utf-8") == produced

    empty = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7240", role="code-reviewer", cwd=slot, )
    produced = _write_round_output(empty.path, _review_body(pd, "code-reviewer", []))

    assert _collect_rc(pd, monkeypatch, pm_home, slot, empty.path) == 0
    assert empty.board_path.read_text(encoding="utf-8") == produced
    assert not empty.run_dir.exists()


def test_both_review_channels_refuse_redeclaration_with_the_same_verdict(
    pd, rounds_env, monkeypatch, capsys,
):
    """채널 파리티 — 같은 구성에 두 채널이 같은 사유를 내고 어느 쪽도 산출을 잃지 않는다."""
    pm_home, slot, tickets, sync_log = rounds_env
    external = repo_files.load_module(
        pm_home / ".project_manager" / "tools" / "additional_reviewer.py",
        "additional_reviewer.py",
    )
    board = _fixture_board(pd, pm_home, sync_log)

    _write_spec(tickets, "T-7235", rounds=("code-reviewer", "code-reviewer"))
    _land_review_round(
        pd, pm_home, slot, "T-7235", _review_body(pd, "code-reviewer", ["F-007"]),
    )
    internal_round = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7235", role="code-reviewer", cwd=slot, )
    # 추가 리뷰어 채널의 선행 라운드도 같은 board 트리에 세운다(접두만 다른 같은 구성).
    # 그 채널은 슬롯 왕복이 아니라 additional_reviewer 엔진이 직접 예약한다.
    external_first = round_store.reserve_round(
        _rounds_dir(pm_home, "T-7235").parent.parent, "T-7235",
        review_form.ADDITIONAL_REVIEWER_ROLE,
        content=round_rules.render_round_header(
            review_form.ADDITIONAL_REVIEWER_ROLE, today="2026-08-22",
        ) + "\n\n" + _review_body(pd, review_form.ADDITIONAL_REVIEWER_ROLE, ["X-007"]),
        lock=fs.board_lock(pm_paths.home_at(board.REPO)),
    )
    assert external_first.exists()

    reserved = internal_round.board_path.read_bytes()
    _write_round_output(
        internal_round.path, _review_body(pd, "code-reviewer", ["F-007"], ["F-007"]),
    )
    external_reply = _review_body(pd, review_form.ADDITIONAL_REVIEWER_ROLE, ["X-007"], ["X-007"])
    capsys.readouterr()

    internal_rc = _collect_rc(pd, monkeypatch, pm_home, slot, internal_round.path)
    internal_error = capsys.readouterr().err
    external_problem = reviewer_collect._reserve_additional_reviewer_round(
        pm_paths.home_at(pm_home.resolve()), "T-7235", external_reply,
        )

    # 같은 사유 종류 — 채널 ID 접두만 빼면 문장이 bytes 로 같다.
    _spec, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7235")
    internal_problem = review_contract.review_collect_problem(
        internal_round.path.read_text(encoding="utf-8"),
        ticket_text=spec_text, rounds=rounds, reviewer_role=review_form.INTERNAL_REVIEW_ROLE,
    )
    assert external_problem is not None and internal_problem is not None
    assert internal_problem.replace("F-007", "<ID>") == external_problem.replace(
        "X-007", "<ID>",
    )
    # 같은 rc — 두 채널 다 거부이고, 거부가 산출을 파괴하지 않는다.
    assert internal_rc == 1
    assert internal_problem in internal_error
    assert internal_round.board_path.read_bytes() == reserved
    assert internal_round.run_dir.exists()
    assert _round_names(pm_home, "T-7235", review_form.ADDITIONAL_REVIEWER_ROLE) == [
        external_first.name,
    ]


def _round_names(pm_home: Path, ticket: str, role: str) -> list[str]:
    return sorted(
        item.name for item in _rounds_dir(pm_home, ticket).iterdir()
        if item.stem.endswith(f"-{role}")
    )


# ── disposition-template ↔ review accepted 일치 ──────────────────────────────────


def test_disposition_template_skeleton_is_accepted_by_review_accepted(pd, rounds_env):
    """왕복 불변식 — 빈 양식대로 채운 판정은 판정 범위가 그대로 수용한다."""
    pm_home, slot, tickets, _sync = rounds_env
    spec_path = _write_spec(tickets, "T-7236", rounds=("code-reviewer",))
    _land_review_round(
        pd, pm_home, slot, "T-7236",
        _review_body(pd, "code-reviewer", ["F-001", "F-002"]),
    )
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7236")

    rendered = review_contract.render_pm_review_disposition_template(spec_text, rounds, 1)

    prefilled = _template_ids(pd, rendered)
    assert prefilled == ["F-001", "F-002"]      # 정당한 신규 finding 은 빠지지 않는다.
    spec_path.write_text(
        spec_text + "\n" + _fill_disposition_template(pd, rendered),
        encoding="utf-8", newline="",
    )
    _path, filled_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7236")

    review_accepted = review_state.parse_pm_review_accepted(filled_text, rounds)

    assert [finding.id for finding, _row in review_accepted.accepted] == prefilled


def test_disposition_template_emits_no_skeleton_for_a_redeclaring_round(
    pd, rounds_env, capsys,
):
    """재선언 혼합 라운드에는 빈 양식을 내지 않는다 — 부분 출력은 왕복을 복구하지 못한다.

    나머지 ID 만 실은 빈 양식을 채워도 판정 범위는 같은 라운드를 통째로 거부한다(왕복 불변식은
    "빈 양식을 채우면 수용" 아니면 "빈 양식 미출력" 둘 중 하나로만 선다).
    """
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7237", rounds=("code-reviewer", "code-reviewer"))
    _land_review_round(
        pd, pm_home, slot, "T-7237", _review_body(pd, "code-reviewer", ["F-001"]),
    )
    _land_round_bypassing_the_collect_check(
        pd, pm_home, slot, "T-7237", "code-reviewer",
        _review_body(pd, "code-reviewer", ["F-001", "F-002"]),
    )
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7237")
    capsys.readouterr()

    with pytest.raises(review_form.PMReviewError) as refused:
        review_contract.render_pm_review_disposition_template(spec_text, rounds, 2)

    assert refused.value.code == "malformed"
    assert "판정 빈 양식을 내지 않습니다: F-001(티켓 전역 재선언)" in str(refused.value)
    # 부분 빈 양식도, 그 부분 출력을 알리던 경고도 없다 — 채울 값 자체가 나오지 않는다.
    assert "F-002" not in str(refused.value)
    assert "제외한 finding" not in capsys.readouterr().err
    # 판정 범위도 같은 라운드를 막는다 — template 과 수락한 지적이 같은 상태에 같은 판정을 낸다.
    with pytest.raises(review_form.PMReviewError) as surface:
        review_state.parse_pm_review_accepted(spec_text, rounds)
    assert surface.value.code == "malformed"
    assert "티켓 안 finding ID 재선언: F-001" in str(surface.value)


def test_disposition_template_emits_no_skeleton_when_every_finding_is_refused(
    pd, rounds_env, capsys,
):
    """전량 재선언 라운드도 같은 판정이다 — 빈 출력도 부분 출력도 내지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7238", rounds=("code-reviewer", "code-reviewer"))
    _land_review_round(
        pd, pm_home, slot, "T-7238", _review_body(pd, "code-reviewer", ["F-001"]),
    )
    _land_round_bypassing_the_collect_check(
        pd, pm_home, slot, "T-7238", "code-reviewer",
        _review_body(pd, "code-reviewer", ["F-001"]),
    )
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7238")
    capsys.readouterr()

    with pytest.raises(review_form.PMReviewError) as refused:
        review_contract.render_pm_review_disposition_template(spec_text, rounds, 2)

    assert refused.value.code == "malformed"
    assert "판정 빈 양식을 내지 않습니다: F-001(티켓 전역 재선언)" in str(refused.value)
    assert "제외한 finding" not in capsys.readouterr().err


def test_disposition_template_emits_no_skeleton_for_a_self_confirming_round(
    pd, rounds_env, capsys,
):
    """자기-확인 혼합 라운드도 빈 양식 미출력이다 — 판정 범위가 그 라운드를 다른 기준으로 막는다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-7239", rounds=("code-reviewer",))
    _land_round_bypassing_the_collect_check(
        pd, pm_home, slot, "T-7239", "code-reviewer",
        _review_body(pd, "code-reviewer", ["F-001", "F-002"], ["F-001"]),
    )
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7239")
    capsys.readouterr()

    with pytest.raises(review_form.PMReviewError) as refused:
        review_contract.render_pm_review_disposition_template(spec_text, rounds, 1)

    assert refused.value.code == "malformed"
    assert "판정 빈 양식을 내지 않습니다: F-001(같은 라운드 자기-확인)" in str(refused.value)
    assert "F-002" not in str(refused.value)
    assert "제외한 finding" not in capsys.readouterr().err
    with pytest.raises(review_form.PMReviewError) as surface:
        review_state.parse_pm_review_accepted(spec_text, rounds)
    assert surface.value.code == "malformed"
    assert "confirmation이 선행 finding ID를 참조하지 않음: F-001" in str(surface.value)


def test_clean_confirmation_round_skeleton_is_still_accepted_by_review_accepted(
    pd, rounds_env,
):
    """역방향 — 재선언·자기-확인이 없는 확인 라운드는 종전대로 빈 양식을 내고 수락한 지적이 수용한다."""
    pm_home, slot, tickets, _sync = rounds_env
    spec_path = _write_spec(tickets, "T-7240", rounds=("code-reviewer", "code-reviewer"))
    _land_review_round(
        pd, pm_home, slot, "T-7240", _review_body(pd, "code-reviewer", ["F-001"]),
    )
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7240")
    first = review_contract.render_pm_review_disposition_template(spec_text, rounds, 1)
    spec_path.write_text(
        spec_text + "\n" + _fill_disposition_template(pd, first),
        encoding="utf-8", newline="",
    )
    # 정상 확인 라운드 — 선행 F-001 은 `confirmations` 로만 참조하고 F-002 를 새로 낸다.
    _land_review_round(
        pd, pm_home, slot, "T-7240",
        _review_body(pd, "code-reviewer", ["F-002"], ["F-001"]),
    )
    _path, spec_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7240")

    rendered = review_contract.render_pm_review_disposition_template(spec_text, rounds, 2)

    assert _template_ids(pd, rendered) == ["F-002"]
    spec_path.write_text(
        spec_text + "\n" + _fill_disposition_template(pd, rendered),
        encoding="utf-8", newline="",
    )
    _path, filled_text, rounds = _spec_and_rounds(pd, pm_home, tickets, "T-7240")

    review_accepted = review_state.parse_pm_review_accepted(filled_text, rounds)

    assert [finding.id for finding, _row in review_accepted.accepted] == ["F-002"]


# ── 라운드 예약 거부의 부작용 경계 (묶음 예산 기준) ─────────────────────────────

# 성질 케이스가 태우는 예산 자리 수 — 이만큼 예약하면 다음 요청이 묶음 예산 기준에서 거부된다.
_DECLARED_DEVELOPER_ROUNDS = 3


def _round_plan(role: str, count: int) -> tuple[str, ...]:
    """그 역할 라운드 `count` 건을 선언하는 기록 예산 계획 — 예약 계획이 곧 예산이다.

    `count + 1` 번째 요청은 묶음 예산 기준(`ClusterRoundBudgetExceeded`)이 거부한다.
    """
    return (role,) * count


def _prepare_n_rounds(pd, pm_home: Path, slot: Path, ticket: str, role: str, n: int):
    """직접 API 호출로 n 개 라운드를 예약한다(돌려받기 없이 — pending 라운드도 카운트 대상)."""
    plan = None
    for _ in range(n):
        plan = delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role=role, cwd=slot, )
    return plan


def test_budget_rejection_leaves_no_slot_residue(pd, rounds_env):
    """이 검사는 예약(board)뿐 아니라 슬롯 run-dir 도 만들기 전에 거부한다(고아 0)."""
    pm_home, slot, tickets, _sync = rounds_env
    declared = _DECLARED_DEVELOPER_ROUNDS
    _write_spec(tickets, "T-8017", rounds=_round_plan("developer", declared))
    _prepare_n_rounds(pd, pm_home, slot, "T-8017", "developer", declared)
    copy_root = _copy_root(pd, slot, "T-8017")
    before = set(copy_root.iterdir()) if copy_root.exists() else set()

    with pytest.raises(delegate_errors.ClusterRoundBudgetExceeded):
        delegate_prepare.prepare_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), ticket="T-8017", role="developer", cwd=slot, )

    after = set(copy_root.iterdir()) if copy_root.exists() else set()
    assert after == before


def test_stale_role_limit_key_does_not_change_reservation(pd, rounds_env):
    """채택자 local.conf 에 남은 옛 역할 상한 키는 예약 판정에 끼어들지 않는다.

    엔진은 그 키를 읽지 않고, 공용 로더는 unknown 키(오타 advisory)로 잡는다. 키 문자열을
    런타임에 조립하는 이유는 이 파일에 리터럴이 남으면 삭제 검사(엔진·테스트 전수 grep
    0건)가 깨지기 때문이다.
    """
    pm_home, slot, tickets, _sync = rounds_env
    declared = _DECLARED_DEVELOPER_ROUNDS
    _write_spec(tickets, "T-8004", rounds=_round_plan("developer", declared))
    # 인접 리터럴 결합은 컴파일러가 상수로 바꿔 pyc 에 전체 문자열을 남긴다 — 어느
    # 리터럴에도 전체 키가 없도록 실행 시점에 조립한다(삭제 검사는 pycache 도 훑는다).
    stale_key = "_".join(["internal", "review", "round", "limit"]) + ".developer"
    conf_path = pm_home / ".project_manager" / "local.conf"
    conf_path.write_text(f"{stale_key}=1\n", encoding="utf-8")

    plan = _prepare_n_rounds(pd, pm_home, slot, "T-8004", "developer", declared)

    # 옛 키 값 1 이 아직 판정에 쓰이면 두 번째 라운드부터 거부된다.
    assert plan.ordinal == declared
    local_conf = conf_store
    assert stale_key in local_conf.load(conf_path).unknown


def test_no_role_round_limit_symbol_remains():
    """지운 역할별 상한 기준의 이름이 엔진·테스트·출하 사본 어디에도 없다(전수 스캔).

    검색어를 리터럴로 적으면 이 파일이 자기 스캔에 걸리고 `__pycache__` 에도 남는다 —
    인접 리터럴 결합(`"a" + "b"`)은 컴파일러가 상수로 접으므로 `str.join` 호출로 실행
    시점에 조립한다. 스캔 대상은 `.py` 소스뿐이다(생성물인 `__pycache__` 는 제외).

    뿌리는 canonical 엔진·`tests/` 에 더해 **채택자에게 나가는 출하 사본**(`templates/`
    아래 존재하는 모든 타깃의 `.project_manager/tools`)이다 — 동기가 빠져 사본에만 옛
    이름이 남는 구성을 이 가드가 보지 못하면 삭제는 절반만 된 것이다.
    """
    upper = "_".join(["ROUND", "LIMIT"])
    needles = (
        "_".join(["internal", "review", "round", "limit"]),      # 옛 conf 키 접두
        "".join(["Internal", "Round", "Limit", "Exceeded"]),     # 옛 예외 클래스
        "_".join(["DEFAULT", "INTERNAL", upper]) + "S",          # 옛 기본값 표
    )
    shipped = sorted(REPO.glob("templates/*/.project_manager/tools"))
    assert shipped, "출하 타깃 tools 가 하나도 없다 — 경로 해소가 깨졌다"
    sources = [
        path
        for root in (TOOLS, REPO / "tests", *shipped)
        for path in root.rglob("*.py")
        if "__pycache__" not in path.parts
    ]
    assert sources, "스캔 대상이 비었다 — 경로 해소가 깨졌다"

    found = [
        f"{path.relative_to(REPO).as_posix()}:{needle}"
        for path in sources
        for needle in needles
        if needle in path.read_text(encoding="utf-8")
    ]

    assert found == [], f"역할별 상한 기준의 이름이 남아 있다: {found}"


def test_researcher_round_prepare_is_refused(pd, rounds_env):
    """researcher 는 묶음 수열의 단계가 아니라 티켓 라운드를 준비하지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-8005")
    with pytest.raises(delegate_errors.DelegateError):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-8005", role="researcher", cwd=slot, )


def test_collect_and_copies_are_outside_the_check(pd, rounds_env, monkeypatch):
    """역방향: collect·copies 는 검사 밖이다 — 진행 중 라운드를 고아로 만들지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    declared = _DECLARED_DEVELOPER_ROUNDS
    _write_spec(tickets, "T-8006", rounds=_round_plan("developer", declared))
    plan = _prepare_n_rounds(pd, pm_home, slot, "T-8006", "developer", declared)
    # 예산이 소진된 상태에서도 이미 예약된 라운드의 돌려받기는 막히지 않는다.
    produced = plan.path.read_text(encoding="utf-8") + "\n## 변경 파일\n- x\n"
    plan.path.write_text(produced, encoding="utf-8", newline="")
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    rc = delegate_cmd._cmd_ticket(pm_paths.home_at(pd.REPO, board_root=pm_paths._board_root_at(pd.REPO)), ["collect", "--copy", str(plan.path), "--cwd", str(slot)])
    assert rc == 0
    monkeypatch.setattr(pm_paths, "resolve_pm_home_for_repo", lambda _repo: pm_home)

    rc2 = delegate_cmd._cmd_ticket(pm_paths.home_at(pd.REPO, board_root=pm_paths._board_root_at(pd.REPO)), ["copies", "--ticket", "T-8006"])
    assert rc2 == 0


def test_concurrent_prepares_at_the_budget_boundary_admit_exactly_one(
    pd, rounds_env, monkeypatch,
):
    """F-003 TOCTOU 회귀 — 예산 마지막 자리에서 두 동시 prepare 중 정확히 하나만 성공하고
    최종 라운드 수가 예산을 넘지 않는다(리뷰어 결정적 재현 재구성: 사전판정 직후 barrier)."""
    pm_home, slot, tickets, _sync = rounds_env
    declared = _DECLARED_DEVELOPER_ROUNDS
    _write_spec(tickets, "T-9001", rounds=_round_plan("developer", declared))
    _prepare_n_rounds(pd, pm_home, slot, "T-9001", "developer", declared - 1)

    barrier = threading.Barrier(2)
    real_refusal = delegate_rounds._cluster_budget_refusal
    call_lock = threading.Lock()
    state = {"n": 0}

    def _synced_refusal(**kwargs):
        # 처음 두 호출(양쪽 thread 의 (1.4) 사전판정)만 서로 기다린다 — phase-2(락 안·직렬)
        # 호출까지 묶으면 락을 쥔 쪽이 상대를 영원히 기다려 교착한다.
        with call_lock:
            state["n"] += 1
            my_call = state["n"]
        result = real_refusal(**kwargs)
        if my_call <= 2:
            barrier.wait(timeout=5)
        return result

    results: list = []
    errors: list = []

    def _worker():
        try:
            plan = delegate_prepare.prepare_ticket_copy(
                pm_paths.home_at(Path(pm_home).resolve()), ticket="T-9001", role="developer", cwd=slot, )
            results.append(plan)
        except delegate_errors.ClusterRoundBudgetExceeded as exc:
            errors.append(exc)

    with unittest.mock.patch.object(
        delegate_rounds, "_cluster_budget_refusal", side_effect=_synced_refusal,
    ):
        threads = [threading.Thread(target=_worker) for _ in range(2)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=10)

    assert len(results) == 1, f"동시 성공 {len(results)}건(정확히 1이어야 함) — errors={errors}"
    assert len(errors) == 1

    final = round_form.load_rounds(pm_home / ".project_manager" / "wiki" / "tickets", "T-9001")
    assert sum(1 for item in final if item.role == "developer") == declared


# ── F-005(라운드 6) — 스폰 전 검사 거부의 ticket 예약 환불 ────────────────
#
# `main()`(flat cross CLI)이 `prepare_ticket_copy` 로 board 라운드·run-dir 을 실제로 예약한
# 뒤, 스폰 전 검사(대상 저장소 다시 잡기·시크릿 스캔·egress)가 거부하면 그 예약을 `abandon_ticket_copy`
# 로 즉시 환불한다(대안 b · 새 경로 없음). 불변식: 거부 뒤 board 라운드 증가 0 · 돌려받지 않은 기록
# 행 0 · run-dir 0, 정상 실행 경로엔 환불이 발동하지 않는다(역방향).

@pytest.fixture
def refund_env(tmp_path, pd, monkeypatch):
    """cwd·PM 홈이 같은 디렉터리(자기-정박) — `main()` 이 실 prepare 로 board 라운드·기록
    행·run-dir 을 진짜로 만들게 하면서 `--cwd` 하나로 PM 홈 자체 해소가 되게 한다."""
    home = tmp_path / "home"
    pm_tools = home / ".project_manager" / "tools"
    pm_tools.mkdir(parents=True)
    for source in TOOLS.glob("*.py"):
        shutil.copy2(source, pm_tools / source.name)
    tickets = home / ".project_manager" / "wiki" / "tickets" / "claimed"
    tickets.mkdir(parents=True)
    (home / ".project_manager" / ".local").mkdir(parents=True)
    assert _git(home, "init", "-q").returncode == 0
    gitignore = home / ".project_manager" / ".gitignore"
    gitignore.write_text(".local/\n", encoding="utf-8", newline="\n")
    (home / "tracked.txt").write_text("seed\n", encoding="utf-8", newline="\n")
    assert _git(home, "add", "tracked.txt", ".project_manager/.gitignore").returncode == 0
    monkeypatch.setenv("GIT_AUTHOR_NAME", "refund")
    monkeypatch.setenv("GIT_AUTHOR_EMAIL", "refund@test.invalid")
    monkeypatch.setenv("GIT_COMMITTER_NAME", "refund")
    monkeypatch.setenv("GIT_COMMITTER_EMAIL", "refund@test.invalid")
    assert _git(home, "commit", "-qm", "seed").returncode == 0
    sync_log: list = []
    monkeypatch.setattr(conf_store, 'local_config', lambda _home: {
        "delegate_enabled": "true",
        "delegate.developer.harness": "codex", "delegate.developer.model": "gpt-x",
    })
    monkeypatch.setattr(delegate_env, '_cwd_in_git_repo', lambda *a, **k: True)
    return home, tickets


def _refund_round_file_count(pd, home: Path, ticket: str) -> int:
    rounds_dir = _rounds_dir(home, ticket)
    return len(list(rounds_dir.glob("*.md"))) if rounds_dir.is_dir() else 0


def _refund_run_dir_count(pd, home: Path, ticket: str) -> int:
    root = _copy_root(pd, home, ticket)
    return len(list(root.iterdir())) if root.is_dir() else 0


def _refund_unterminated_record_rows(pd, home: Path, ticket: str) -> int:
    """기록은 append-only다 — 같은 `copy` 의 마지막 행(추가 순서)이 그 예약의 현재 상태다."""
    rows = [row for row in _record_rows(home) if row["ticket"] == ticket]
    latest_by_copy: dict[str, dict] = {}
    for row in rows:
        latest_by_copy[row["copy"]] = row
    return sum(
        1 for row in latest_by_copy.values()
        if row.get("collected_at") is None and "abandoned_at" not in row
    )


def test_reanchor_rejection_refunds_the_reserved_ticket_copy(pd, refund_env):
    """F-005 — 엔진 코드 write 대상 저장소 다시 잡기 거부 뒤 board 라운드·run-dir·돌려받지 않은 기록 행이 0으로
    되돌아간다. adopter#0 대상 저장소 다시 잡기 판정은 canonical worktree(`work/<n>/…/additional_reviewer.py`)
    존재를 추가로 요구한다."""
    home, tickets = refund_env
    ticket = "T-9102"
    _write_spec(tickets, ticket)
    wt_tools = home / "work" / "wt1" / ".project_manager" / "tools"
    wt_tools.mkdir(parents=True)
    (wt_tools / "additional_reviewer.py").write_text("# stub", encoding="utf-8")
    before = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert before == (0, 0, 0)

    prompt = home / "task.md"
    prompt.write_text(
        "다음 파일을 수정하라: .project_manager/tools/board.py 의 함수", encoding="utf-8",
    )
    rc = cli_delegate_run.main(pm_paths.home_at(pd.REPO),
        ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
         "--ticket", ticket, "--output-dir", str(home / "raw")],
        run_fn=lambda *a, **k: pytest.fail("재앵커 거부 뒤 스폰되면 안 됨"),
    )
    assert rc == 1

    after = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert after == (0, 0, 0), f"환불 뒤 잔류 — before={before} after={after}"


def test_successful_delegation_does_not_refund_the_ticket_copy(pd, refund_env, monkeypatch):
    """역방향 — 정상 스폰·정상 종료 경로는 환불을 부르지 않는다(돌려받은 라운드가 그대로 남는다).
    스폰 이후엔 기존 돌려받기가 세 자산을 정상 종결하므로, 여기서 지키는 성질은 "환불 helper 가
    이번 호출에서 한 번도 안 불렸다"는 것 하나다."""
    home, tickets = refund_env
    ticket = "T-9104"
    _write_spec(tickets, ticket)

    refund_calls: list = []
    real_refund = delegate_prepare._refund_check_rejected_ticket_copy

    def _spy(_home, ticket_copy, **kwargs):
        refund_calls.append(ticket_copy)
        return real_refund(ticket_copy, **kwargs)

    monkeypatch.setattr(delegate_prepare, "_refund_check_rejected_ticket_copy", _spy)

    prompt = home / "task.md"
    prompt.write_text("문서를 정리하라", encoding="utf-8")
    codex_reply = "\n".join([
        json.dumps({"type": "thread.started", "thread_id": "th1"}),
        json.dumps({"type": "item.completed",
                    "item": {"type": "agent_message", "text": "DONE"}}),
        json.dumps({"type": "turn.completed", "usage": {"input_tokens": 10}}),
    ])

    def _run_fn(argv, *, stdin_text, cwd, env, timeout, harness):
        return {"returncode": 0, "stdout": codex_reply, "stderr": "", "timed_out": False}

    rc = cli_delegate_run.main(pm_paths.home_at(pd.REPO),
        ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
         "--ticket", ticket, "--output-dir", str(home / "raw")],
        run_fn=_run_fn,
    )
    assert rc == 0
    assert refund_calls == []


def _codex_reply(text: str = "DONE") -> str:
    return "\n".join([
        json.dumps({"type": "thread.started", "thread_id": "th1"}),
        json.dumps({"type": "item.completed",
                    "item": {"type": "agent_message", "text": text}}),
        json.dumps({"type": "turn.completed", "usage": {"input_tokens": 10}}),
    ])


def test_cross_delegation_binds_run_id_and_copy_to_its_delegate_rounds_reservation(
        pd, refund_env):
    """[[T-0838]] — 실 기록 조인: raw 행의 run_id·copy 가 delegate-rounds 기록의 같은 예약
    행과 문자열 그대로 일치한다(두 기록을 각자 실제 파일로 만들어 값으로 확인한다)."""
    home, tickets = refund_env
    ticket = "T-9105"
    _write_spec(tickets, ticket, rounds=("developer",))

    prompt = home / "task.md"
    prompt.write_text("문서를 정리하라", encoding="utf-8")

    def _run_fn(argv, *, stdin_text, cwd, env, timeout, harness):
        return {"returncode": 0, "stdout": _codex_reply(), "stderr": "", "timed_out": False}

    rc = cli_delegate_run.main(pm_paths.home_at(pd.REPO),
        ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
         "--ticket", ticket, "--output-dir", str(home / "raw")],
        run_fn=_run_fn,
    )
    assert rc == 0

    round_row = next(row for row in _record_rows(home) if row["ticket"] == ticket)
    raw_rows = raw_output.raw_records(home / "raw" / "raw_outputs.json")
    raw_row = next(row for row in raw_rows if row.get("ticket") == ticket)

    assert raw_row["run_id"] == round_row["run_id"]
    assert raw_row["copy"] == round_row["copy"]


def test_two_cross_runs_of_the_same_ticket_and_role_bind_1to1_not_swapped(
        pd, refund_env, monkeypatch):
    """같은 (ticket, role) 의 서로 다른 run 두 건이 각자 자기 예약에만 연결된다.

    rounds 기록은 prepare·돌려받기 두 곳이 쓰고, 돌려받기 행은 prepare 행의 `dict(row)` 복사본이라
    `run_id`·`copy` 를 그대로 복제한다(실 기록 고유 run_id 대부분이 이 모양으로 2행). `_run_fn`
    이 슬롯 라운드 파일에 실제로 산출을 써서 돌려받기가 "산출 없음" 조기 반환에 빠지지 않고 이
    복제를 실제로 만들게 한다 — 픽스처가 우연히 빈 양식 그대로 두어 복제가 안 생기는 구성을
    불변식으로 적어 두지 않는다. 예약의 정체성은 행이 아니라 `copy` 별 최신 행이므로
    `ticket_copy_records`(copy 별 최신 append)로 바꿔서 단언한다."""
    home, tickets = refund_env
    ticket = "T-9106"
    _write_spec(tickets, ticket, rounds=("developer", "developer"))

    prepared_plans: list = []
    real_prepare = delegate_prepare.prepare_ticket_copy

    def _prepare_spy(*args, **kwargs):
        plan = real_prepare(*args, **kwargs)
        prepared_plans.append(plan)
        return plan

    monkeypatch.setattr(delegate_prepare, "prepare_ticket_copy", _prepare_spy)

    def _run_fn(argv, *, stdin_text, cwd, env, timeout, harness):
        # 실 하네스가 슬롯 라운드 파일에 산출을 쓰는 구성을 재현한다 — 그래야 돌려받기가
        # 실제로 rounds 기록에 돌려받은 행(=prepared 행의 dict(row) 복사본)을 남긴다.
        plan = prepared_plans[-1]
        plan.path.write_text(
            plan.path.read_text(encoding="utf-8") + "\n## 변경 파일\n- 실산출\n",
            encoding="utf-8", newline="",
        )
        return {"returncode": 0, "stdout": _codex_reply(), "stderr": "", "timed_out": False}

    for label in ("1라운드", "2라운드"):
        prompt = home / f"task-{label}.md"
        prompt.write_text(f"{label} 지시", encoding="utf-8")
        argv = [
            "--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
            "--ticket", ticket, "--output-dir", str(home / "raw"),
        ]
        if label == "2라운드":
            # cold 재투입 거부(같은 ticket·role 완료 레코드 존재)를 명시 fresh 로 넘긴다 —
            # 이 테스트가 보려는 건 세션 재사용이 아니라 두 번째 run 의 연결 값이다.
            argv += ["--fresh", "1:1 연결 값 검증을 위한 두 번째 독립 run"]
        rc = cli_delegate_run.main(pm_paths.home_at(pd.REPO), argv, run_fn=_run_fn)
        assert rc == 0

    all_round_rows = [row for row in _record_rows(home) if row["ticket"] == ticket]
    # 실 기록 구성: run 당 prepared+돌려받은 2행(dict(row) 복사본 복제) — 총 4행, 고유 run_id 는 2.
    assert len(all_round_rows) == 4
    assert len({row["run_id"] for row in all_round_rows}) == 2

    # 예약의 정체성은 행이 아니라 copy 별 최신 행이다.
    round_rows = delegate_records.ticket_copy_records(home, ticket=ticket)
    assert len(round_rows) == 2
    assert {row["ordinal"] for row in round_rows} == {1, 2}
    assert round_rows[0]["run_id"] != round_rows[1]["run_id"]
    assert all(row["collected_at"] is not None for row in round_rows)

    raw_rows = [
        row for row in raw_output.raw_records(home / "raw" / "raw_outputs.json")
        if row.get("ticket") == ticket
    ]
    assert len(raw_rows) == 2

    for round_row in round_rows:
        # run_id 로 묶은 raw 행의 copy 가 전부 이 예약의 copy 와만 일치한다 — 다른 run 과
        # 섞이면(교차 연결) 이 set 에 다른 copy 가 섞여 값 단언이 깨진다. rounds 기록 쪽에
        # 같은 run_id 행이 2개(prepared+돌려받은) 있어도 raw 쪽 매칭 결과는 영향받지 않는다.
        matches = [row for row in raw_rows if row["run_id"] == round_row["run_id"]]
        assert matches, f"1:1 연결 위반 — run_id={round_row['run_id']} 에 raw 행 없음"
        assert {row["copy"] for row in matches} == {round_row["copy"]}

    # 서로 다른 run 이므로 raw 행의 copy 도 서로 다르다(같은 예약으로 뒤섞이지 않는다).
    assert raw_rows[0]["copy"] != raw_rows[1]["copy"]


# ── T-0846 — 단일 정리 경계(지점 삽입 대체) ─────────────────────────────────
#
# [[T-0846]] 는 [[T-0841]] 라운드 6이 꽂은 6개 지점 삽입을 `main()` 의 finally 하나로 대체한다.
# 위 F-005 테스트 3건은 그 경계를 지나는 명시 `return` 경로 회귀를 그대로 지킨다(변경 없음).
# 아래는 라운드 7 이 지점 삽입이 못 닫은 것으로 실측한 경우(전파 예외 · 정리 실패 마스킹 · 동시
# prepare 패자 run-dir)의 회귀다.


def test_propagated_exception_before_handoff_refunds_the_reserved_ticket_copy(
    pd, refund_env, monkeypatch,
):
    """T-0846 — 예약~실행 인계 사이 전파 예외(지점 `return` 이 아니다)도 단일 경계가 환불한다.
    라운드 7 재현 probe: `_resolved_adapter_directories()` 가 던지면 지점 삽입 방식에선 board·
    run-dir·돌려받지 않은 기록 = (1,1,1) 로 남았다 — 이제 (0,0,0) 이다."""
    home, tickets = refund_env
    ticket = "T-9105"
    _write_spec(tickets, ticket)

    def _raise():
        raise delegate_errors.DelegateError("probe: adapter directories 조회 실패")

    monkeypatch.setattr(install_rules, 'adapter_directories', _raise)

    before = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert before == (0, 0, 0)

    prompt = home / "task.md"
    prompt.write_text("문서를 정리하라", encoding="utf-8")
    with pytest.raises(delegate_errors.DelegateError, match="probe"):
        cli_delegate_run.main(pm_paths.home_at(pd.REPO),
            ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
             "--ticket", ticket, "--output-dir", str(home / "raw")],
            run_fn=lambda *a, **k: pytest.fail("전파 예외 뒤 스폰되면 안 됨"),
        )

    after = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert after == (0, 0, 0), f"전파 예외 뒤 잔류 — before={before} after={after}"


def test_cleanup_failure_does_not_mask_the_original_rejection(
    pd, refund_env, monkeypatch, capsys,
):
    """환불(`abandon_ticket_copy`) 자체가 실패하면 원 거부 사유와 재시도 안내를 낸 뒤 환불 실패가
    전파한다(정리 실패가 주 거부를 대신한다). 실패한 환불은 예약을 그대로 남긴다."""
    home, tickets = refund_env
    ticket = "T-9106"
    _write_spec(tickets, ticket)

    def _boom(_home, **_kwargs):
        raise RuntimeError("정리 폭발(probe)")

    monkeypatch.setattr(delegate_prepare, "abandon_ticket_copy", _boom)
    wt_tools = home / "work" / "wt1" / ".project_manager" / "tools"
    wt_tools.mkdir(parents=True)
    (wt_tools / "additional_reviewer.py").write_text("# stub", encoding="utf-8")

    prompt = home / "task.md"
    prompt.write_text(
        "다음 파일을 수정하라: .project_manager/tools/board.py 의 함수", encoding="utf-8")
    with pytest.raises(RuntimeError, match="정리 폭발"):
        cli_delegate_run.main(pm_paths.home_at(pd.REPO),
            ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
             "--ticket", ticket, "--output-dir", str(home / "raw")],
            run_fn=lambda *a, **k: pytest.fail("재앵커 거부 뒤 스폰되면 안 됨"),
        )

    err = capsys.readouterr().err
    assert "대상 저장소를 다시 잡으세요" in err, "원 거부 사유가 그대로 나와야 한다"
    assert "환불 실패" in err and "정리 폭발" in err, "재시도 안내가 loud 줄로 남아야 한다"

    after = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert after == (1, 1, 1), f"환불 실패 뒤 진단 좌표(잔류 예약)가 사라졌다 — after={after}"


def test_concurrent_prepare_loser_leaves_no_orphaned_run_dir(pd, rounds_env):
    """T-0846(F-010) — 예산 마지막 자리에서 동시 prepare 두 건 중 패자가 board 라운드·기록
    행 없이 run-dir 만 남기지 않는다(결정적 barrier 재현 — 라운드 7 실측: before=(3,3,3) →
    성공 1·거부 1 → after=(4,5,4) 였던 결함)."""
    pm_home, slot, tickets, _sync = rounds_env
    declared = _DECLARED_DEVELOPER_ROUNDS
    _write_spec(tickets, "T-9201", rounds=_round_plan("developer", declared))
    _prepare_n_rounds(pd, pm_home, slot, "T-9201", "developer", declared - 1)

    def _round_files() -> int:
        rounds_dir = _rounds_dir(pm_home, "T-9201")
        return len(list(rounds_dir.glob("*.md"))) if rounds_dir.is_dir() else 0

    def _run_dirs() -> int:
        root = _copy_root(pd, slot, "T-9201")
        return len(list(root.iterdir())) if root.is_dir() else 0

    def _unterminated_record_rows() -> int:
        rows = [row for row in _record_rows(pm_home) if row["ticket"] == "T-9201"]
        latest_by_copy: dict[str, dict] = {}
        for row in rows:
            latest_by_copy[row["copy"]] = row
        return sum(
            1 for row in latest_by_copy.values()
            if row.get("collected_at") is None and "abandoned_at" not in row
        )

    before = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert before == (declared - 1, declared - 1, declared - 1)

    barrier = threading.Barrier(2)
    real_refusal = delegate_rounds._cluster_budget_refusal
    call_lock = threading.Lock()
    state = {"n": 0}

    def _synced_refusal(**kwargs):
        # F-003 회귀와 같은 재구성 — 처음 두 호출(양쪽 thread 의 (1.4) 사전판정)만 서로 기다린다.
        with call_lock:
            state["n"] += 1
            my_call = state["n"]
        result = real_refusal(**kwargs)
        if my_call <= 2:
            barrier.wait(timeout=5)
        return result

    results: list = []
    errors: list = []

    def _worker():
        try:
            plan = delegate_prepare.prepare_ticket_copy(
                pm_paths.home_at(Path(pm_home).resolve()), ticket="T-9201", role="developer", cwd=slot, )
            results.append(plan)
        except delegate_errors.ClusterRoundBudgetExceeded as exc:
            errors.append(exc)

    with unittest.mock.patch.object(
        delegate_rounds, "_cluster_budget_refusal", side_effect=_synced_refusal,
    ):
        threads = [threading.Thread(target=_worker) for _ in range(2)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=10)

    assert len(results) == 1, f"동시 성공 {len(results)}건(정확히 1이어야 함) — errors={errors}"
    assert len(errors) == 1

    after = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert after == (declared, declared, declared), (
        f"패자 run-dir 잔류 — before={before} after={after}"
    )


# ── T-0846 라운드 3 fix — F-001(BaseException-safe 정리) · F-002(락 이탈 후 남은 문제) ──────────


def test_check_refund_control_exceptions_do_not_override_the_original_rejection_rc(
    pd, refund_env, monkeypatch, capsys,
):
    """F-001 — `main()` 환불(`abandon_ticket_copy`)에 `KeyboardInterrupt`·`SystemExit` 를
    주입하면 원 사유와 재시도 안내(유형 포함)를 낸 뒤 그 제어 예외가 전파한다."""
    home, tickets = refund_env

    for index, (exc_factory, label, exc_type) in enumerate([
        (lambda: KeyboardInterrupt(), "KeyboardInterrupt", KeyboardInterrupt),
        (lambda: SystemExit(73), "SystemExit", SystemExit),
    ]):
        ticket = f"T-9302{index}"
        _write_spec(tickets, ticket)

        def _boom(_home, **_kwargs):
            raise exc_factory()

        monkeypatch.setattr(delegate_prepare, "abandon_ticket_copy", _boom)
        wt_tools = home / "work" / f"wt{index}" / ".project_manager" / "tools"
        wt_tools.mkdir(parents=True)
        (wt_tools / "additional_reviewer.py").write_text("# stub", encoding="utf-8")

        prompt = home / "task.md"
        prompt.write_text(
            "다음 파일을 수정하라: .project_manager/tools/board.py 의 함수", encoding="utf-8")
        with pytest.raises(exc_type):
            cli_delegate_run.main(pm_paths.home_at(pd.REPO),
                ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
                 "--ticket", ticket, "--output-dir", str(home / "raw")],
                run_fn=lambda *a, **k: pytest.fail("재앵커 거부 뒤 스폰되면 안 됨"),
            )

        err = capsys.readouterr().err
        assert "대상 저장소를 다시 잡으세요" in err, f"{label}: 원 거부 사유가 그대로 나와야 한다"
        assert "환불 실패" in err and label in err, (
            f"{label}: 정리 실패가 유형과 함께 추가 loud 줄로 붙어야 한다 — err={err}"
        )

        after = (
            _refund_round_file_count(pd, home, ticket),
            _refund_run_dir_count(pd, home, ticket),
            _refund_unterminated_record_rows(pd, home, ticket),
        )
        assert after == (1, 1, 1), f"{label}: 정리 실패 뒤 예약 좌표가 사라졌다 — after={after}"


def test_check_refund_original_control_exception_still_propagates_when_cleanup_succeeds(
    pd, refund_env, monkeypatch,
):
    """역방향(F-001) — 원 예외 **자체**가 `KeyboardInterrupt` 고 환불이 성공하면, 그 예외가
    그대로 전파되고 세 값은 여전히 `(0,0,0)` 이다(정리 성공 경로는 이번 fix 로 안 바뀜)."""
    home, tickets = refund_env
    ticket = "T-9303"
    _write_spec(tickets, ticket)

    def _raise():
        raise KeyboardInterrupt()

    monkeypatch.setattr(install_rules, 'adapter_directories', _raise)

    before = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert before == (0, 0, 0)

    prompt = home / "task.md"
    prompt.write_text("문서를 정리하라", encoding="utf-8")
    with pytest.raises(KeyboardInterrupt):
        cli_delegate_run.main(pm_paths.home_at(pd.REPO),
            ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
             "--ticket", ticket, "--output-dir", str(home / "raw")],
            run_fn=lambda *a, **k: pytest.fail("전파 예외 뒤 스폰되면 안 됨"),
        )

    after = (
        _refund_round_file_count(pd, home, ticket),
        _refund_run_dir_count(pd, home, ticket),
        _refund_unterminated_record_rows(pd, home, ticket),
    )
    assert after == (0, 0, 0), f"원 제어 예외 뒤 잔류 — before={before} after={after}"


def test_prepare_rollback_control_exceptions_preserve_the_original_budget_error(
    pd, rounds_env, monkeypatch, capsys,
):
    """F-001 — `prepare_ticket_copy` 예약 전 rollback(`force_rmtree`) 에 `RuntimeError`·
    `KeyboardInterrupt`·`SystemExit` 를 주입하면 잔류 안내 뒤 그 정리 실패가 전파되고, 원
    `ClusterRoundBudgetExceeded` 는 `__context__` 로 남는다. 정리 자체는 실패하므로(주입) run-dir
    고아는 남는다."""
    pm_home, slot, tickets, _sync = rounds_env
    declared = _DECLARED_DEVELOPER_ROUNDS
    _write_spec(tickets, "T-9304", rounds=_round_plan("developer", declared))
    # (1.4) 빠른 사전판정은 통과시키고(예산 마지막 자리 하나를 남긴다), 락 안 **최종 admission**
    # 재확인만 거부시킨다(review 재현과 동일 기준 — F-003 TOCTOU 재구성 패턴 재사용). run_dir 은
    # 사전판정 뒤에 만들어지므로 이래야 force_rmtree 롤백 경로가 실제로 발동한다.
    _prepare_n_rounds(pd, pm_home, slot, "T-9304", "developer", declared - 1)

    def _round_files() -> int:
        rounds_dir = _rounds_dir(pm_home, "T-9304")
        return len(list(rounds_dir.glob("*.md"))) if rounds_dir.is_dir() else 0

    def _run_dirs() -> int:
        root = _copy_root(pd, slot, "T-9304")
        return len(list(root.iterdir())) if root.is_dir() else 0

    def _unterminated_record_rows() -> int:
        rows = [row for row in _record_rows(pm_home) if row["ticket"] == "T-9304"]
        latest_by_copy: dict[str, dict] = {}
        for row in rows:
            latest_by_copy[row["copy"]] = row
        return sum(
            1 for row in latest_by_copy.values()
            if row.get("collected_at") is None and "abandoned_at" not in row
        )

    baseline = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert baseline == (declared - 1, declared - 1, declared - 1)

    real_refusal = delegate_rounds._cluster_budget_refusal

    def _force_final_refusal(**kwargs):
        # 첫 호출((1.4) 사전판정)은 실판정을 그대로 돌려 통과시키고, 두 번째 호출(락 안 최종
        # 재확인)만 예산 소진으로 강제한다.
        state["n"] += 1
        if state["n"] == 1:
            return real_refusal(**kwargs)
        return "묶음 고정 라운드 종료(probe) — 락 안 재확인이 마지막 자리를 거부"

    def _attempt_rejected_prepare():
        state["n"] = 0
        with unittest.mock.patch.object(
            delegate_rounds, "_cluster_budget_refusal", side_effect=_force_final_refusal,
        ):
            delegate_prepare.prepare_ticket_copy(
                pm_paths.home_at(Path(pm_home).resolve()), ticket="T-9304", role="developer", cwd=slot, )

    state = {"n": 0}
    # 역방향(F-001 c) — 정리가 정상 동작하면(주입 없음) 여전히 (0,0,0) 이다.
    with pytest.raises(delegate_errors.ClusterRoundBudgetExceeded):
        _attempt_rejected_prepare()
    assert (_round_files(), _run_dirs(), _unterminated_record_rows()) == baseline

    file_lock = fs
    expected_run_dirs = baseline[1]
    for exc_factory, label, exc_type in [
        (lambda: RuntimeError("정리 폭발(probe)"), "RuntimeError", RuntimeError),
        (lambda: KeyboardInterrupt(), "KeyboardInterrupt", KeyboardInterrupt),
        (lambda: SystemExit(74), "SystemExit", SystemExit),
    ]:
        def _boom(*_a, _factory=exc_factory, **_k):
            raise _factory()

        monkeypatch.setattr(file_lock, "force_rmtree", _boom)
        capsys.readouterr()
        with pytest.raises(exc_type) as excinfo:
            _attempt_rejected_prepare()
        assert isinstance(excinfo.value.__context__, delegate_errors.ClusterRoundBudgetExceeded), (
            f"{label}: 원 예산 거부가 __context__ 로 남아야 한다"
        )
        err = capsys.readouterr().err
        assert "run-dir 정리 실패" in err and label in err, (
            f"{label}: 정리 실패가 유형과 함께 loud 줄로 붙어야 한다 — err={err}"
        )
        expected_run_dirs += 1  # 정리 자체는 주입으로 계속 실패하므로 고아 1개씩 누적한다.
        assert _round_files() == baseline[0] and _unterminated_record_rows() == baseline[2]
        assert _run_dirs() == expected_run_dirs, (
            f"{label}: run-dir 고아 누적이 어긋났다 — {_run_dirs()} != {expected_run_dirs}"
        )


def test_board_lock_exit_failure_after_reserve_preserves_run_dir_and_diagnostics(
    pd, rounds_env, monkeypatch, capsys,
):
    """F-002 — `reserve_round` 성공 뒤 두 번째 `board_lock` 의 `__exit__` 가 `OSError` 로
    실패해도, board 라운드만 남고 run-dir·좌표가 사라지는 복구 불능 구성을 만들지 않는다.
    (board,run-dir)=(1,1) 로 run-dir 이 보존되고, 진단 메시지에 board 좌표(`_reserved_round_
    residue`)가 실린다(원래는 `reserved=True` 가 락 이탈 뒤라 이 경로에서 run-dir 이 삭제돼
    (board,run-dir)=(1,0) 이었다)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-9305")

    board = _fixture_board(pd, pm_home)
    real_board_lock = fs.board_lock
    state = {"n": 0}

    @contextlib.contextmanager
    def _flaky_board_lock(_home):
        state["n"] += 1
        call_number = state["n"]
        with real_board_lock(_home):
            yield
            if call_number == 2:
                raise OSError("probe: board_lock __exit__ 실패")

    monkeypatch.setattr(fs, "board_lock", _flaky_board_lock)

    def _round_files() -> int:
        rounds_dir = _rounds_dir(pm_home, "T-9305")
        return len(list(rounds_dir.glob("*.md"))) if rounds_dir.is_dir() else 0

    def _run_dirs() -> int:
        root = _copy_root(pd, slot, "T-9305")
        return len(list(root.iterdir())) if root.is_dir() else 0

    def _unterminated_record_rows() -> int:
        rows = [row for row in _record_rows(pm_home) if row["ticket"] == "T-9305"]
        return sum(1 for row in rows if row.get("collected_at") is None)

    before = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert before == (0, 0, 0)

    with pytest.raises(OSError, match="probe: board_lock"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-9305", role="developer", cwd=slot, )

    after = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert after == (1, 1, 0), (
        f"락 이탈 실패 뒤 board 만 남는 복구 불능 형상이 됐다 — before={before} after={after}"
    )
    err = capsys.readouterr().err
    assert "예약한 board 라운드는 남습니다" in err and "T-9305" in err, (
        f"진단 메시지에 board 복구 좌표가 실려야 한다 — err={err}"
    )


# ── T-0846 라운드 5 fix — F-001 남은 문제(post-reservation 진단 좌표 초기화) ───────────────────


def test_board_relative_path_failure_after_reserve_preserves_original_exception(
    pd, rounds_env, monkeypatch, capsys,
):
    """F-001(라운드 5) — `reserve_round` 성공 뒤 `_board_relative_path` 가 계약형
    `DelegateError` 를 던져도(PM 홈 밖 해소) 그 원 예외가 그대로 전파된다(원래는 `board_rel`
    이 미초기화라 복구 분기가 `UnboundLocalError` 로 원 예외를 덮었다 — review 재현: 세 값
    `(1,1,0)`·복구 경고 없음). fallback 좌표(`str(board_path)`)로 진단 경고가 나가고 세 값은
    여전히 `(1,1,0)` 이다(run-dir 은 보존 — F-002 와 같은 이유)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-9306")

    def _raise(*_a, **_k):
        raise delegate_errors.DelegateError("probe: board 라운드 경로가 PM 홈 밖으로 해소됨")

    monkeypatch.setattr(delegate_copy_store, "_board_relative_path", _raise)

    def _round_files() -> int:
        rounds_dir = _rounds_dir(pm_home, "T-9306")
        return len(list(rounds_dir.glob("*.md"))) if rounds_dir.is_dir() else 0

    def _run_dirs() -> int:
        root = _copy_root(pd, slot, "T-9306")
        return len(list(root.iterdir())) if root.is_dir() else 0

    def _unterminated_record_rows() -> int:
        rows = [row for row in _record_rows(pm_home) if row["ticket"] == "T-9306"]
        return sum(1 for row in rows if row.get("collected_at") is None)

    before = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert before == (0, 0, 0)

    with pytest.raises(delegate_errors.DelegateError, match="probe: board 라운드 경로"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-9306", role="developer", cwd=slot, )

    after = (_round_files(), _run_dirs(), _unterminated_record_rows())
    assert after == (1, 1, 0), (
        f"_board_relative_path 실패 뒤 세 값이 review 재현값과 달라졌다 — "
        f"before={before} after={after}"
    )
    err = capsys.readouterr().err
    assert "예약한 board 라운드는 남습니다" in err and "T-9306" in err, (
        f"fallback 좌표(raw board_path)로 진단 경고가 나가야 한다(원래는 경고 자체가 없었다) "
        f"— err={err}"
    )


def test_parse_round_filename_returning_none_does_not_crash_prepare(
    pd, rounds_env, monkeypatch, capsys,
):
    """F-001(라운드 5) — `reserve_round` 가 만든 파일명을 `parse_round_filename` 이 파싱하지
    못해(`None`) 도(방어 코드 — 정상 운영에선 발생하지 않는다) `ordinal, _role = None` 언패킹
    으로 `TypeError`/`UnboundLocalError` 크래시하지 않는다. fallback(`ordinal=0`)이 쓰여
    이후 기록 스키마 검증(`ordinal>=1`)이 **제어된** `DelegateError` 로 loud 하게 거부하고,
    그 진단 메시지 자체도(`_reserved_round_residue`) fallback 값으로 크래시 없이 조립된다 —
    가짜 성공으로 조용히 넘어가지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_spec(tickets, "T-9307")

    real_parse = round_rules.parse_round_filename

    def _parse_none_for_target(name):
        if name == "01-developer.md":
            return None
        return real_parse(name)

    monkeypatch.setattr(round_rules, "parse_round_filename", _parse_none_for_target)

    with pytest.raises(delegate_errors.DelegateError, match="순번 0") as excinfo:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-9307", role="developer", cwd=slot, )
    assert not isinstance(excinfo.value, (TypeError, UnboundLocalError))
    assert "예약한 board 라운드는 남습니다" in str(excinfo.value)
    assert "T-9307" in str(excinfo.value)  # 실제 board_rel(정상 계산)이 실렸다 — fallback 아님


def _design_spec_text(
    ticket: str, *, design: str | None, section: str = "",
    raw_design_line: str | None = None,
) -> str:
    """`_spec_text` 그대로이되 `design:` 값과 `## 설계` 절을 값으로 바꾼다.

    `design=None` 은 필드 자체를 뺀다(구버전 티켓 재현). `raw_design_line` 은 YAML 을 깨는
    구성(콜론을 인용 없이 쓴 스칼라)을 frontmatter 에 그대로 박는다 — 그때 `design` 은 무시된다.
    `json.dumps` 로 값을 인용해 콜론·따옴표가 든 값도 안전하게 싣는다.
    """
    if raw_design_line is not None:
        design_line = raw_design_line
    elif design is not None:
        design_line = f"design: {json.dumps(design, ensure_ascii=False)}\n"
    else:
        design_line = ""
    return (
        "---\n"
        f"id: {ticket}\n"
        "title: 설계 근거 통과 조건\n"
        "status: claimed\n"
        "created: '2026-08-18'\n"
        "created_by: test\n"
        "claimed_by: test/slot\n"
        "claimed_at: '2026-08-18T00:00:00+00:00'\n"
        "completed_at: null\n"
        "depends_on: []\n"
        "blocks: []\n"
        "touches: []\n"
        "estimate: medium\n"
        + design_line
        + "tags: []\n"
        "---\n"
        f"# {ticket}\n\n## 목표\n설계 근거 통과 조건 검증.\n"
        + (f"\n{section}\n" if section else "")
    )


def _write_design_spec(
    tickets: Path, ticket: str, *, rounds=("developer",), cluster_record: bool = True, **kwargs,
) -> Path:
    """명세(+ 기본으로 크기 1 묶음 기록) 1건.

    `cluster_record=False` 는 **기록이 없는 티켓**이다 — 라운드 예약 명령이 `board section-add` 하나뿐인
    자리(기록이 있는 티켓의 라운드는 위임 준비만 연다).
    """
    path = tickets / f"{ticket}-rounds.md"
    path.write_text(_design_spec_text(ticket, **kwargs), encoding="utf-8", newline="\n")
    if cluster_record:
        _declare_rounds(tickets, ticket, rounds)
    return path


def _collect_architect_round(pd, pm_home: Path, slot: Path, ticket: str) -> None:
    """실 준비→편집→돌려받기로 architect 라운드 1개를 board 에 실산출로 남긴다(조립 dict 아님)."""
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="architect", cwd=slot, )
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n실측 근거\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )


# ── 정상 경로(오탐 0 · I2) ───────────────────────────────────────────────────

def test_design_check_passes_after_a_collected_architect_round(pd, rounds_env):
    """근거 ①(돌려받은 architect 라운드) — fix 라운드(2·3회차)에서도 근거는 소멸하지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8100"
    _write_design_spec(
        tickets, ticket, rounds=("architect", "developer", "developer"),
        design="n/a")
    _collect_architect_round(pd, pm_home, slot, ticket)

    first = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert first.board_path.name == "02-developer.md"
    first.path.write_text(
        first.path.read_text(encoding="utf-8") + "\n## 변경 파일\n- x\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=first.path, cwd=slot, )

    second = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert second.board_path.name == "03-developer.md"


def test_design_check_passes_with_done_and_a_filled_design_section(pd, rounds_env):
    """근거 ②(`design: done` + 설계 절 4항목 충전) — architect 라운드 없이도 통과한다."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8101"
    _write_design_spec(tickets, ticket, design="done", section=_FILLED_DESIGN_SECTION)

    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert plan.board_path.name == "01-developer.md"


def test_design_check_rejects_the_abolished_exemption_value(pd, rounds_env):
    """폐지된 면제 값은 근거가 아니라 **인식 불가**다 — 설계 단계를 건너뛰는 길이 없다."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8102"
    _write_design_spec(tickets, ticket, design="waived: 검증 스코프 밖")

    with pytest.raises(delegate_errors.DelegateError, match="design 값 인식 불가"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert [row for row in _record_rows(pm_home) if row["ticket"] == ticket] == []


def test_design_check_rejects_a_seed_only_architect_round_then_passes_after_collect(
    pd, rounds_env,
):
    """I3 — 빈 양식 그대로인 architect 라운드는 근거가 아니다. 같은 라운드를 돌려받으면 같은
    호출이 통과로 뒤집힌다(값으로)."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8103"
    _write_design_spec(tickets, ticket, rounds=("architect", "developer"), design="n/a")
    architect = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="architect", cwd=slot, )

    with pytest.raises(delegate_errors.DelegateError, match="developer 라운드 준비 거부") as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert "architect 라운드 돌려받기" in str(caught.value)
    # I8 — 거부는 board·기록에 흔적을 남기지 않는다(빈 양식 architect 라운드 파일 1개만 존재).
    assert sorted(
        item.name for item in _rounds_dir(pm_home, ticket).iterdir()
    ) == ["01-architect.md"]
    assert [row["ticket"] for row in _record_rows(pm_home) if row["role"] == "developer"] == []

    architect.path.write_text(
        architect.path.read_text(encoding="utf-8") + "\n실측 근거\n",
        encoding="utf-8", newline="",
    )
    delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=architect.path, cwd=slot, )

    developer = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert developer.board_path.name == "02-developer.md"


# ── 실패 경로(I1·I9) — 기록 없는 건너뜀 0 ────────────────────────────────────

@pytest.mark.parametrize(
    ("ticket", "kwargs"),
    [
        ("T-8110", dict(design="n/a")),
        ("T-8111", dict(design=None)),
        ("T-8112", dict(design="required")),
        ("T-8113", dict(design="done")),   # section="" — 설계 절 미충전
    ],
    ids=["na-no-rounds", "field-absent", "required", "done-unfilled"],
)
def test_design_check_rejects_when_no_evidence_is_on_record(
    pd, rounds_env, ticket, kwargs,
):
    pm_home, slot, tickets, _sync = rounds_env
    _write_design_spec(tickets, ticket, **kwargs)
    copy_root = _copy_root(pd, slot, ticket)
    slot_before = set(copy_root.iterdir()) if copy_root.exists() else set()

    with pytest.raises(delegate_errors.DelegateError, match="developer 라운드 준비 거부") as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )

    message = str(caught.value)
    # 사유에 해소 수단 2종이 실린다(architect 돌려받기·done+절 충전). 면제 항목은 폐지됐다.
    assert "architect 라운드 돌려받기" in message
    assert "design: done" in message and "설계" in message
    assert "waived" not in message
    assert not _rounds_dir(pm_home, ticket).exists() or list(
        _rounds_dir(pm_home, ticket).iterdir()
    ) == []
    assert [row for row in _record_rows(pm_home) if row["ticket"] == ticket] == []
    slot_after = set(copy_root.iterdir()) if copy_root.exists() else set()
    assert slot_after == slot_before  # 슬롯 run-dir 남은 것 0


@pytest.mark.parametrize(
    ("ticket", "design"),
    [("T-8114", "waived"), ("T-8115", "waived: 리뷰 상한 초과")],
    ids=["bare", "with-reason"],
)
def test_design_check_rejects_the_abolished_exemption_value_in_both_shapes(
    pd, rounds_env, ticket, design,
):
    """폐지된 면제 값은 사유 유무와 무관하게 통과가 아니다(`_design_state` 가 invalid 로 거부)."""
    pm_home, slot, tickets, _sync = rounds_env
    _write_design_spec(tickets, ticket, design=design)
    assert design_rules._design_state(design) == design_rules.DESIGN_INVALID

    with pytest.raises(delegate_errors.DelegateError, match="design 값 인식 불가"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )


def test_design_check_rejects_unparseable_design_scalar_without_crashing(pd, rounds_env):
    """I9 — 콜론을 인용 없이 쓴 스칼라(엔진이 이미 문서화한 손상 모드)는 판정불능이라
    통과가 아니라 제어된 거부다(`yaml.YAMLError` 가 traceback 으로 새지 않는다)."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8116"
    _write_design_spec(
        tickets, ticket, design=None,
        raw_design_line="design: waived: 인용 없는 콜론 스칼라\n",
    )

    with pytest.raises(delegate_errors.DelegateError, match="명세 파싱 실패") as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert "developer 라운드 준비 거부" in str(caught.value)


# ── F-001(fix 라운드 4) — architect shortcut 이 판정불능을 통과로 삼키면 안 된다 ─────

def test_design_check_rejects_malformed_frontmatter_even_with_a_collected_architect_round(
    pd, rounds_env,
):
    """돌려받은 architect 라운드(근거 ①)가 있어도 명세 파싱 실패는 판정불능이라 통과가
    아니다 — frontmatter 파싱은 architect shortcut 보다 먼저 수행된다."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8118"
    _write_design_spec(tickets, ticket, rounds=("architect", "developer"), design="n/a")
    _collect_architect_round(pd, pm_home, slot, ticket)
    _write_design_spec(
        tickets, ticket, rounds=("architect", "developer"), design=None,
        raw_design_line="design: waived: 인용 없는 콜론 스칼라\n",
    )

    with pytest.raises(delegate_errors.DelegateError, match="명세 파싱 실패") as caught:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
    assert "developer 라운드 준비 거부" in str(caught.value)


def test_design_check_rejects_invalid_design_even_with_a_collected_architect_round(
    pd, rounds_env,
):
    """돌려받은 architect 라운드(근거 ①)가 있어도 `design` 값 인식 불가는 판정불능이라
    통과가 아니다 — design 유효성 검사는 architect shortcut 보다 먼저 수행된다."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8119"
    _write_design_spec(tickets, ticket, rounds=("architect", "developer"), design="n/a")
    _collect_architect_round(pd, pm_home, slot, ticket)
    # 폐지된 면제 값 = invalid
    _write_design_spec(
        tickets, ticket, rounds=("architect", "developer"), design="waived")

    with pytest.raises(delegate_errors.DelegateError, match="design 값 인식 불가"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )


# ── I7 — 다른 역할·다른 면은 무영향 ───────────────────────────────────────────

def test_design_check_does_not_apply_to_non_developer_roles(pd, rounds_env):
    """근거 0(design: n/a·rounds 0)이어도 architect 준비는 막히지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    ticket = "T-8117"
    _write_design_spec(tickets, ticket, rounds=("architect",), design="n/a")

    architect = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="architect", cwd=slot, )
    assert architect.board_path.name == "01-architect.md"


# ── I4·I5 — 진입점 파리티(판정 1개소·rc 정책 1개소) ───────────────────────────

def test_all_three_entry_points_report_the_identical_rejection_reason(
    pd, refund_env, monkeypatch, capsys,
):
    """세 진입점(ticket prepare·cross 자동 준비·board section-add)이 같은 사유 문자열을
    낸다 — 판정이 한 함수에만 있다는 것의 값 형태(I4). 사유는 tid 를 싣지 않으므로(빈 양식 렌더
    함수는 실 ticket id 를 모른다) 서로 다른 티켓이어도 문자열은 동일하다."""
    home, tickets = refund_env
    _write_design_spec(tickets, "T-8140", design="n/a")

    with pytest.raises(delegate_errors.DelegateError) as caught1:
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(home).resolve()), ticket="T-8140", role="developer", cwd=home, )
    message1 = str(caught1.value)

    # 진입점 3 은 기록이 없는 티켓의 경로다 — 두 경로의 정의역이 겹치지 않으므로 대상
    # 티켓이 다르고, 그래도 사유 문자열은 같아야 한다(판정이 한 함수에만 있다).
    _write_design_spec(tickets, "T-8142", design="n/a", cluster_record=False)
    board_fixture = _fixture_board(pd, home, [])
    rc3 = board_fixture.main(["section-add", "T-8142", "--role", "developer"])
    err3 = capsys.readouterr().err
    assert rc3 == 1
    assert err3.rstrip("\n") == f"cannot section-add: {message1}"

    capsys.readouterr()
    _write_design_spec(tickets, "T-8141", design="n/a")
    prompt = home / "task.md"
    prompt.write_text("작업 내용", encoding="utf-8")
    rc2 = cli_delegate_run.main(pm_paths.home_at(pd.REPO),
        ["--role", "developer", "--prompt-file", str(prompt), "--cwd", str(home),
         "--ticket", "T-8141", "--output-dir", str(home / "raw")],
        run_fn=lambda *a, **k: pytest.fail("설계 근거 거부 뒤 스폰되면 안 됨"),
    )
    assert rc2 == 1
    err2 = capsys.readouterr().err
    assert message1 in err2


# ── 민감도 — 판정 호출을 빼면 red, 강제하면 정상 통과도 red ──────────────────

def test_disabling_the_design_check_turns_every_rejection_shape_green(
    pd, rounds_env, monkeypatch,
):
    """판정 함수를 항상-통과로 치환하면 거부 구성이 rc=0 으로 뒤집힌다 — 판정 호출을
    빼면 red 라는 것의 역방향 값 형태. entry 1·2(같은 `pd` 그래프)는 `pd._load_board()`,
    entry 3(별도 board 사본)는 그 사본의 delegate 체인에서 **같은 자리**를 무력화한다."""
    pm_home, slot, tickets, sync_log = rounds_env
    monkeypatch.setattr(
        design_rules, "design_evidence_problem", lambda *a, **k: None,
    )
    board_fixture = _fixture_board(pd, pm_home, sync_log)

    _write_design_spec(tickets, "T-8130", design="n/a")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-8130", role="developer", cwd=slot, )
    assert plan.board_path.name == "01-developer.md"

    _write_design_spec(tickets, "T-8131", design="n/a", cluster_record=False)
    rc = board_fixture.main(["section-add", "T-8131", "--role", "developer"])
    assert rc == 0


def test_forcing_the_design_check_turns_every_pass_shape_red(pd, rounds_env, monkeypatch):
    """판정 함수를 항상-거부로 치환하면 정상 통과 구성(기본 `design: done` + 설계 절)도
    red 로 뒤집힌다 — 세 진입점이 같은 함수를 지난다는 것의 값 형태."""
    pm_home, slot, tickets, sync_log = rounds_env

    def _always_block(*_args, **_kwargs):
        return "test: 강제 거부"

    monkeypatch.setattr(design_rules, "design_evidence_problem", _always_block)
    board_fixture = _fixture_board(pd, pm_home, sync_log)

    _write_spec(tickets, "T-8132")
    with pytest.raises(delegate_errors.DelegateError, match="강제 거부"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-8132", role="developer", cwd=slot, )

    # 진입점 3 의 정의역은 기록이 없는 티켓이다 — 기록을 얹으면 이 rc 는 강제 거부가 아니라
    # 정의역 거부가 되어 이 테스트가 판정을 더 이상 보지 않는다.
    _write_spec(tickets, "T-8133", cluster_record=False)
    rc = board_fixture.main(["section-add", "T-8133", "--role", "developer"])
    assert rc == 1


# ── cross 역할 수동 prepare 거부 [[T-0855]] ──────────────────────────────────
#
# `ticket prepare --role R`은 R 이 cross(PM 하네스 ≠ conf 매핑 하네스)면 rc≠0 으로 거부한다 —
# 통과시키면 cross 실 실행(`--ticket`)이 내부에서 다시 prepare 해 고아 빈 양식이 남는다. 판정은
# `delegate_channel_guard.decide`(native Agent 위임 훅과 같은 함수) 하나 — 거부는 verdict=="deny"
# 뿐이고, 판정불능(PM 하네스 미상·매핑 미설정·해소 실패)은 fail-open 이되 stderr 경고 1줄을 낸다.

_HARNESS_MARKER_KEYS = ("CLAUDECODE", "CODEX_THREAD_ID", "CODEX_CI", "OPENCODE", "OPENCODE_PID")


def _isolate_harness_env(monkeypatch) -> None:
    """실측 세션 마커를 전부 지운 뒤 각 테스트가 필요한 것만 켠다(ambient 오염 차단)."""
    for key in _HARNESS_MARKER_KEYS:
        monkeypatch.delenv(key, raising=False)


def _write_local_conf(pm_home: Path, conf: dict[str, str]) -> Path:
    path = pm_home / ".project_manager" / "local.conf"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "\n".join(f"{key}={value}" for key, value in conf.items()) + "\n",
        encoding="utf-8", newline="",
    )
    return path


def _prepare_cli(pd, slot: Path, ticket: str, role: str, *, tier: str | None = None) -> int:
    argv = ["prepare", "--ticket", ticket, "--role", role, "--cwd", str(slot)]
    if tier is not None:
        argv += ["--tier", tier]
    return delegate_cmd._cmd_ticket(pm_paths.home_at(pd.REPO, board_root=pm_paths._board_root_at(pd.REPO)), argv)


def test_cross_role_prepare_is_denied_with_no_board_or_record_side_effect(
        pd, rounds_env, monkeypatch, capsys):
    """실 ② PM 홈 구성(architect=codex) 재현 — cross 수동 prepare 는 rc≠0·부작용 0."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7900")

    rc = _prepare_cli(pd, slot, "T-7900", "architect")

    captured = capsys.readouterr()
    assert rc != 0
    assert "codex" in captured.err and "--ticket" in captured.err
    assert not _rounds_dir(pm_home, "T-7900").exists()
    assert _record_rows(pm_home) == []
    assert not _copy_root(pd, slot, "T-7900").exists()


def test_native_role_prepare_is_unaffected_by_a_cross_mapping_elsewhere(
        pd, rounds_env, monkeypatch, capsys):
    """역방향 — developer=claude(native)는 code-reviewer=codex(cross) conf 옆에서도 현행 그대로
    (prepare→돌려받기 왕복 green)."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.developer.harness": "claude",
        "delegate.developer.model": "opus",
        "delegate.code-reviewer.harness": "codex",
        "delegate.code-reviewer.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7901")

    rc = _prepare_cli(pd, slot, "T-7901", "developer")
    assert rc == 0
    plan_json = json.loads(capsys.readouterr().out.strip().splitlines()[-1])
    copy_path = Path(plan_json["copy"])
    copy_path.write_text(
        copy_path.read_text(encoding="utf-8") + "\n## 산출\n- 값\n", encoding="utf-8", newline="",
    )

    collect_rc = delegate_cmd._cmd_ticket(pm_paths.home_at(pd.REPO, board_root=pm_paths._board_root_at(pd.REPO)), ["collect", "--copy", str(copy_path), "--cwd", str(slot)])

    assert collect_rc == 0
    assert json.loads(capsys.readouterr().out.strip().splitlines()[-1])["changed"] is True


def test_prepare_denial_follows_conf_not_role_name(pd, rounds_env, monkeypatch, capsys):
    """같은 명령이 conf 를 바꾸면 판정도 바뀐다 — 역할 이름을 하드코딩하지 않았다는 고정."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7902", rounds=("architect",))

    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    assert _prepare_cli(pd, slot, "T-7902", "architect") != 0
    capsys.readouterr()

    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "claude",
        "delegate.architect.model": "opus",
    })
    assert _prepare_cli(pd, slot, "T-7902", "architect") == 0


def test_tier_hard_is_denied_when_only_hard_maps_cross(pd, rounds_env, monkeypatch, capsys):
    """tier 양방향(a) — normal 은 native, hard 만 cross 면 `--tier hard` 만 거부된다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.developer.harness": "claude",
        "delegate.developer.model": "opus",
        "delegate.developer.hard.harness": "codex",
        "delegate.developer.hard.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7903")

    assert _prepare_cli(pd, slot, "T-7903", "developer") == 0        # --tier 생략 = normal
    capsys.readouterr()
    rc = _prepare_cli(pd, slot, "T-7903", "developer", tier="hard")

    captured = capsys.readouterr()
    assert rc != 0
    assert "codex" in captured.err


def test_tier_hard_passes_when_only_normal_maps_cross(pd, rounds_env, monkeypatch, capsys):
    """tier 양방향(b) — 역구성(hard 만 native)에서 hard 는 통과하고 생략(normal)은 거부된다
    (false-deny 부재 고정)."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.developer.harness": "codex",
        "delegate.developer.model": "gpt-5.6-sol",
        "delegate.developer.hard.harness": "claude",
        "delegate.developer.hard.model": "opus",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7904")

    assert _prepare_cli(pd, slot, "T-7904", "developer", tier="hard") == 0
    capsys.readouterr()
    assert _prepare_cli(pd, slot, "T-7904", "developer") != 0        # --tier 생략 = normal = cross


def test_fail_open_when_pm_harness_marker_is_absent(pd, rounds_env, monkeypatch, capsys):
    """fail-open(a) — 세션 마커가 하나도 없으면(PM 하네스 미상) 통과하되 침묵하지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    _write_spec(tickets, "T-7905", rounds=("architect",))

    rc = _prepare_cli(pd, slot, "T-7905", "architect")

    captured = capsys.readouterr()
    assert rc == 0
    assert "fail-open" in captured.err


def test_prepare_with_unknown_pm_harness_skips_the_cross_judgment_without_calling_decide(
        pd, rounds_env, monkeypatch, capsys):
    """PM 하네스를 알 수 없으면(세션 환경 변수 없음) prepare 는 판정 함수를 부르지 않고 경고 뒤 통과한다.

    판정 함수는 알 수 없는 하네스를 판정 입력으로 받지 않으므로(예외) 이 판단은 prepare 가 한다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    _write_spec(tickets, "T-7915", rounds=("architect",))

    def _unexpected(*_args, **_kwargs):
        raise AssertionError("unknown PM harness must not reach the decision function")

    monkeypatch.setattr(delegate_channel, "decide", _unexpected)
    rc = _prepare_cli(pd, slot, "T-7915", "architect")

    captured = capsys.readouterr()
    assert rc == 0
    assert captured.err.strip().splitlines()[0] == (
        "[pm-delegate/warn] PM 하네스를 알 수 없음(하네스 세션 환경 변수가 없거나 둘 이상) — "
        "cross 역할 거부 판정 없이 prepare 통과(fail-open)"
    )


def test_fail_open_when_pm_harness_markers_collide(pd, rounds_env, monkeypatch, capsys):
    """fail-open(b) — 중첩 세션(마커 2개 동시 일치)도 통과하되 침묵하지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    monkeypatch.setenv("OPENCODE", "1")
    _write_spec(tickets, "T-7906", rounds=("architect",))

    rc = _prepare_cli(pd, slot, "T-7906", "architect")

    captured = capsys.readouterr()
    assert rc == 0
    assert "fail-open" in captured.err


def test_fail_open_and_not_silent_when_no_delegate_mapping_exists(
        pd, rounds_env, monkeypatch, capsys):
    """fail-open(c) — conf 에 `delegate.*` 매핑이 아예 없어도(새 설치) 침묵 통과가 아니다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7907", rounds=("architect",))

    rc = _prepare_cli(pd, slot, "T-7907", "architect")

    captured = capsys.readouterr()
    assert rc == 0
    assert captured.err.strip() != ""


def test_master_switch_off_denies_native_role_prepare_before_any_side_effect(
        pd, rounds_env, monkeypatch, capsys):
    """F-002 — 마스터 스위치(`delegate.enabled=false`)는 owner conf 로 판정하고, 채널
    (native/cross) 무관하게 prepare 전 rc=3·부작용 0 으로 거부한다(모듈 계약과
    tests/test_local_conf_notation.py 의 off 계약을 따른다). 침묵하지도 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "false",
        "delegate.developer.harness": "claude",
        "delegate.developer.model": "opus",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7909")

    rc = _prepare_cli(pd, slot, "T-7909", "developer")

    captured = capsys.readouterr()
    assert rc == 3
    assert "위임이 꺼져 있습니다" in captured.err
    assert not _rounds_dir(pm_home, "T-7909").exists()
    assert _record_rows(pm_home) == []
    assert not _copy_root(pd, slot, "T-7909").exists()


def test_prepare_denies_using_owner_conf_even_when_engine_copy_conf_lacks_mapping(
        pd, rounds_env, monkeypatch, capsys, tmp_path):
    """conf provenance — ① 사본 실행 구성 재현. 실행 엔진 사본(REPO) conf 에 역할 매핑이 없어도
    owner(PM 홈) conf 로 deny 된다(실측: REPO 로 읽으면 매핑 없는 사본에서 조용히 no-op)."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    engine_copy = tmp_path / "engine-copy-without-mapping"
    engine_copy.mkdir()
    monkeypatch.setattr(pd, "REPO", engine_copy)

    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7908")

    # 선-단언 — REPO(엔진 사본) conf 로 읽으면 매핑이 비어 no-op 이 된다는 전제 자체를 확인한다.
    assert conf_store.local_config(pm_paths.home_at(pd.REPO)) == {}

    rc = _prepare_cli(pd, slot, "T-7908", "architect")

    assert rc != 0
    assert _record_rows(pm_home) == []


def test_master_switch_denial_follows_owner_conf_not_engine_copy_conf(
        pd, rounds_env, monkeypatch, capsys, tmp_path):
    """F-002 — 마스터 스위치도 conf provenance 는 owner 단일 진실이다(I3 확장). 엔진 사본
    (REPO) conf 가 스위치를 아예 모르는 상태에서, owner off 는 여전히 rc=3·부작용 0 으로
    거부하고(정형) owner on 은 여전히 통과한다(역방향 — 엔진 사본 conf 는 판정에 관여하지
    않는다는 것의 값 형태)."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    engine_copy = tmp_path / "engine-copy-without-switch"
    # cross 판정은 Claude native 일치에서 카드 모델을 읽는다 — 엔진 사본에 렌더된 카드를 둔다.
    card = engine_copy / ".claude" / "agents" / "developer.md"
    card.parent.mkdir(parents=True)
    card.write_text('---\nname: developer\nmodel: "opus"\n---\n', encoding="utf-8")
    monkeypatch.setattr(pd, "REPO", engine_copy)

    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")

    # 선-단언 — REPO(엔진 사본) conf 로 읽으면 스위치 설정이 아예 없다는 전제 자체를 확인한다.
    assert conf_store.local_config(pm_paths.home_at(pd.REPO)) == {}

    _write_local_conf(pm_home, {
        "delegate.enabled": "false",
        "delegate.developer.harness": "claude",
        "delegate.developer.model": "opus",
    })
    _write_spec(tickets, "T-7910")
    rc = _prepare_cli(pd, slot, "T-7910", "developer")
    captured = capsys.readouterr()
    assert rc == 3
    assert "위임이 꺼져 있습니다" in captured.err
    assert not _rounds_dir(pm_home, "T-7910").exists()
    assert _record_rows(pm_home) == []

    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.developer.harness": "claude",
        "delegate.developer.model": "opus",
    })
    _write_spec(tickets, "T-7911")
    rc2 = _prepare_cli(pd, slot, "T-7911", "developer")
    assert rc2 == 0


def test_cross_role_prepare_denial_survives_a_reworded_deny_reason(
        pd, rounds_env, monkeypatch, capsys):
    """F-003 — cross deny 판정은 verdict(+harness/model 이 비어 있지 않음) 구조 필드로 소비한다.
    가드의 사유 문자열 접두만 바뀌어도(reason.startswith 분기 부재 고정) 거부는 warning+prepare 로
    낮춰지지 않는다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.architect.harness": "codex",
        "delegate.architect.model": "gpt-5.6-sol",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7912")

    real_decide = delegate_channel.decide

    def _reworded_decide(home, role, tier, conf, self_harness):
        result = real_decide(home, role, tier, conf, self_harness)
        if result.get("verdict") == "deny" and result.get("harness"):
            result = dict(result, reason="문구가 완전히 바뀐 새 사유")
        return result

    monkeypatch.setattr(delegate_channel, "decide", _reworded_decide)

    rc = _prepare_cli(pd, slot, "T-7912", "architect")

    captured = capsys.readouterr()
    assert rc != 0
    assert "문구가 완전히 바뀐 새 사유" in captured.err
    assert not _rounds_dir(pm_home, "T-7912").exists()
    assert _record_rows(pm_home) == []


def test_reject_cross_role_prepare_does_not_misclassify_a_master_switch_deny_as_cross(
        pd, monkeypatch, capsys):
    """역방향 — `verdict=="deny"` 이되 harness/model 이 둘 다 비어 있는 스위치-off deny(Row 0.5)는
    cross-harness 오판(`DelegateError`)으로 잘못 분류되지 않는다. `_cmd_ticket` 의 선행 검사가
    실무에서는 이 경로에 닿기 전에 이미 걸러내지만, 판정식 `_reject_cross_role_prepare` 자체의
    구조적 안전판(harness/model 비어 있음 = cross 아님)을 직접 고정한다."""
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    conf = {"delegate.enabled": "false"}

    delegate_cmd._reject_cross_role_prepare(pm_paths.home_at(pd.REPO, board_root=pm_paths._board_root_at(pd.REPO)), "developer", "normal", conf)  # raise 없이 통과해야 한다

    captured = capsys.readouterr()
    assert "위임이 꺼져 있습니다" in captured.err


def test_fail_open_and_single_stderr_line_when_decide_raises(
        pd, rounds_env, monkeypatch, capsys):
    """decide() 실행 예외는 fail-open 경고 한 줄로 접지 않고 전파한다 — 사본 예약 전에 멈춘다."""
    pm_home, slot, tickets, _sync = rounds_env
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _cwd: pm_home)
    _write_local_conf(pm_home, {
        "delegate.enabled": "true",
        "delegate.developer.harness": "claude",
        "delegate.developer.model": "opus",
    })
    _isolate_harness_env(monkeypatch)
    monkeypatch.setenv("CLAUDECODE", "1")
    _write_spec(tickets, "T-7914")


    def _boom(*_a, **_k):
        raise RuntimeError("decide 실행 실패\r\n2행째")

    monkeypatch.setattr(delegate_channel, "decide", _boom)

    with pytest.raises(RuntimeError, match="decide 실행 실패"):
        _prepare_cli(pd, slot, "T-7914", "developer")

    captured = capsys.readouterr()
    assert "prepare 통과(fail-open)" not in captured.err
    assert captured.out.strip() == ""


# ── 돌려받기 커밋의 대상 트리 ────────────────────────────────────────────────

def _head_count(tree: Path) -> int:
    return int(_git(tree, "rev-list", "--count", "HEAD").stdout.strip())


def _init_pm_home_code_tree(pm_home: Path) -> None:
    """PM 홈 자신을 git 트리로 만든다 — 임베드 채택자의 실구성(tracked ignore 정본 포함)."""
    assert _git(pm_home, "init", "-q").returncode == 0
    ignore = pm_home / ".project_manager" / ".gitignore"
    ignore.write_text(".local/\n", encoding="utf-8", newline="\n")
    assert _git(pm_home, "add", ".project_manager/.gitignore").returncode == 0
    assert _git(pm_home, "commit", "-qm", "pm home seed").returncode == 0


def _produced_developer_round(plan) -> None:
    plan.path.write_text(
        plan.path.read_text(encoding="utf-8") + "\n## 변경 파일\n- 실산출\n",
        encoding="utf-8", newline="",
    )


def test_developer_collect_refuses_a_pool_operating_pm_home_as_cwd(pd, pool_env):
    """슬롯 풀을 운영하는 PM 홈(기록 루트)을 `--cwd` 로 받은 dev 돌려받기는 커밋 앞에서 거부한다.

    거부는 부작용 0 이다 — board 라운드 파일·기록·run-dir 이 그대로라 같은 돌려받기를 `--cwd` 만
    코드 트리로 바꿔 다시 실행할 수 있다. 문구는 해결 방법으로 슬롯 절대경로를 싣는다.
    """
    pm_home, slot, tickets, _exclude = pool_env
    _init_pm_home_code_tree(pm_home)
    _write_spec(tickets, "T-7930")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7930", role="developer", cwd=pm_home, )
    _produced_developer_round(plan)
    (pm_home / "impl.py").write_text("value = 1\n", encoding="utf-8", newline="\n")
    before = (
        _head_count(pm_home), plan.board_path.read_bytes(), _record_rows(pm_home),
    )

    with pytest.raises(delegate_errors.DelegateError) as refused:
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=pm_home, )

    # 사유(기록 루트)와 해결 방법(그 풀의 코드 트리 절대경로)이 함께 나온다.
    assert str(pm_home / ".repos" / "app.git") in str(refused.value)
    assert str(slot) in str(refused.value)
    assert (
        _head_count(pm_home), plan.board_path.read_bytes(), _record_rows(pm_home),
    ) == before
    assert plan.path.is_file() and plan.run_dir.is_dir()
    assert _record_rows(pm_home)[-1]["collected_at"] is None
    # 같은 돌려받기를 다시 불러도 같은 거부다(자리가 닫히지 않았다).
    with pytest.raises(delegate_errors.DelegateError) as again:
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=pm_home, )
    assert str(again.value) == str(refused.value)


def test_developer_collect_commits_in_an_embed_single_clone(pd, rounds_env):
    """임베드 단일 clone(PM 홈 = 코드 트리 · 풀 없음)의 돌려받기 커밋은 종전 그대로다."""
    pm_home, _slot, tickets, _sync = rounds_env
    _init_pm_home_code_tree(pm_home)
    assert not (pm_home / ".repos").exists()
    _write_spec(tickets, "T-7931")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7931", role="developer", cwd=pm_home, )
    _produced_developer_round(plan)
    (pm_home / "impl.py").write_text("value = 1\n", encoding="utf-8", newline="\n")
    before = _head_count(pm_home)

    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=pm_home, )

    assert result.changed is True
    assert _head_count(pm_home) == before + 1
    assert _git(pm_home, "log", "-1", "--format=%s").stdout.strip() == "라운드 왕복"
    assert _git(pm_home, "status", "--porcelain").stdout.strip() == ""


def test_developer_collect_commits_in_a_pool_slot(pd, pool_env):
    """풀 슬롯(소유 PM 홈이 따로 있는 코드 트리)의 돌려받기 커밋도 종전 그대로다."""
    pm_home, slot, tickets, exclude = pool_env
    _add_bare_exclude_rule(exclude, delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE)
    _write_spec(tickets, "T-7932")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7932", role="developer", cwd=slot, )
    _produced_developer_round(plan)
    (slot / "impl.py").write_text("value = 1\n", encoding="utf-8", newline="\n")
    before = _head_count(slot)

    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )

    assert result.changed is True
    assert _head_count(slot) == before + 1
    assert _git(slot, "log", "-1", "--format=%s").stdout.strip() == "라운드 왕복"
    # 커밋은 코드 트리에만 생긴다 — 이 구성의 PM 홈은 git 트리조차 아니다(기록 루트).
    assert not (pm_home / ".git").exists()


def test_pool_operating_pm_home_refusal_names_a_prescription_when_no_slot_exists(pd, pool_env):
    """[[T-0904]] — 슬롯이 하나도 없는 풀은 나열 대신 슬롯 생성 커맨드를 해결 방법으로 낸다.

    repo 는 등록됐고 슬롯은 아직 만들지 않은 구성에서 나열 조각은 빈 문자열이라, 거부 문구가
    `… 의 슬롯 = ` 로 끝나 무엇을 `--cwd` 로 줘야 하는지 알 수 없다. 판정(거부)과 자리
    (board 교체 앞)는 그대로다.
    """
    pm_home, slot, tickets, _exclude = pool_env
    bare = pm_home / ".repos" / "app.git"
    assert _git(bare, "worktree", "remove", "--force", str(slot)).returncode == 0
    assert not slot.exists()
    _init_pm_home_code_tree(pm_home)
    _write_spec(tickets, "T-7933")
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-7933", role="developer", cwd=pm_home, )
    _produced_developer_round(plan)
    (pm_home / "impl.py").write_text("value = 1\n", encoding="utf-8", newline="\n")
    before = (
        _head_count(pm_home), plan.board_path.read_bytes(), _record_rows(pm_home),
    )

    with pytest.raises(delegate_errors.DelegateError) as refused:
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=pm_home, )

    message = str(refused.value)
    # 사유(기록 루트·그 풀의 bare)는 그대로이고, 해결 방법 자리가 빈 나열로 끝나지 않는다.
    assert str(pm_home.resolve()) in message
    assert str(bare) in message
    assert f"{bare} 의 슬롯 = " not in message
    assert "pm-config worktree add app --user-ack app" in message
    # 거부는 board 교체 앞이라 부작용이 0 이다(같은 자리로 다시 돌려받을 수 있다).
    assert (
        _head_count(pm_home), plan.board_path.read_bytes(), _record_rows(pm_home),
    ) == before
    assert plan.path.is_file() and plan.run_dir.is_dir()


# ── 돌려받기 검사 규칙 고지 — 빈 양식이 형식을 미리 적는다 ──────────────────────────────

def test_developer_seed_states_the_two_line_regression_rule():
    """`## 회귀` 두 행 규칙은 절 **위** 주석이다 — 절 안이면 그 고지가 파서를 깬다.

    같은 빈 양식을 실값으로 채운 본문이 파서를 통과하는지 함께 본다(고지를 더해도 판정은 불변).
    운송 픽스처(`pd`)는 이 파서를 상수 기록으로 갈아 끼우므로 여기서는 원 모듈을 직접 쓴다.
    """
    pd = _load_pd()
    body = round_form._render_developer_round_form_body([], "python3 -m pytest tests/ -q -n auto")
    notice = f"<!-- {round_form.DEVELOPER_REGRESSION_RULE} -->"
    lines = body.splitlines()
    assert notice in lines, body
    assert lines[lines.index(delegate_rounds._DEVELOPER_REGRESSION_HEADING) - 1] == notice
    assert "- 커맨드: `python3 -m pytest tests/ -q -n auto`" in lines

    # 결과 줄만 채우면 된다 — 커맨드 줄은 빈 양식이 실은 명령 그대로다.
    filled = body.replace("- 결과: <rc=0 · 실행 결과 요약>", "- 결과: rc=0 · 4212 passed")
    record = delegate_rounds.parse_developer_regression_record(filled)
    assert record.command == "python3 -m pytest tests/ -q -n auto"
    assert record.result == "rc=0 · 4212 passed"

    # 역방향 — 같은 주석을 절 **안**(헤딩 아래)으로 옮기면 파서가 세 행을 보고 거부한다.
    inside = filled.replace(
        f"{notice}\n{delegate_rounds._DEVELOPER_REGRESSION_HEADING}\n",
        f"{delegate_rounds._DEVELOPER_REGRESSION_HEADING}\n{notice}\n",
    )
    assert inside != filled
    with pytest.raises(delegate_errors.DelegateError, match="커맨드·결과 두 행"):
        delegate_rounds.parse_developer_regression_record(inside)


# 저장소 IO와 변경 집합만 격리하고 실제 돌려받기 판정과 시험 명령을 실행한다.
@pytest.fixture
def t0981_collect(tmp_path, monkeypatch):
    from types import SimpleNamespace

    module = _load_pd()
    tree = tmp_path / "code"
    tree.mkdir()
    (tree / "tests").mkdir()
    target = tree / "tests/test_existing.py"
    target.write_text("def test_existing():\n    assert True\n", encoding="utf-8")
    (tree / "src").mkdir()
    (tree / "src/implementation.py").write_text("VALUE = 1\n", encoding="utf-8")
    spec_path = tmp_path / "spec.md"
    spec_path.write_text("synthetic spec\n", encoding="utf-8")
    full = python_argv_command("-m", "pytest", "tests/", "-q")
    state = SimpleNamespace(
        module=module, tree=tree, target=target,
        changed={"src/implementation.py"}, architect=(), is_fix=True, calls=[],
    )
    monkeypatch.setattr(ticket_store, "find_ticket_exact", lambda *a: ("claimed", spec_path))
    monkeypatch.setattr(round_form, "load_rounds", lambda *a, **kw: ())
    monkeypatch.setattr(pm_paths, "_repo_root_for_cwd", lambda *a: tree)
    monkeypatch.setattr(review_evidence, "architect_tests_from_rounds", lambda *a, **kw: state.architect)
    monkeypatch.setattr(delegate_collect, "_fix_round", lambda *a: state.is_fix)
    monkeypatch.setattr(delegate_copy_git, "_developer_round_changed_paths", lambda *a, **kw: state.changed)
    monkeypatch.setattr(round_form, "_dev_round_form_verify_rows", lambda *a: ())
    real_run = review_command._run_required_test

    def run_required(command, expected, *, cwd):
        state.calls.append(command)
        return real_run(command, expected, cwd=cwd)

    monkeypatch.setattr(review_command, "_run_required_test", run_required)
    text = "## 회귀\n- 커맨드: `" + full + "`\n- 결과: rc=0 · fixture green\n"

    def check(test, *, location="src/implementation.py:entry", command=None, expected="1 passed"):
        if command is None:
            command = python_argv_command(
                "-B", "-m", "pytest", "tests/test_existing.py", "-q", "-p", "no:cacheprovider",
            )
        contract = dict(
            _fix_contract("F-003"), test=test, location=location,
            command=command, expected=expected,
        )
        finding = SimpleNamespace(id="F-003", fix_contract=contract)
        review_accepted = SimpleNamespace(accepted=[
            (finding, SimpleNamespace(scope="F-003 developer 범위")),
        ])
        monkeypatch.setattr(review_state, "parse_pm_review_accepted", lambda *a: review_accepted)
        return delegate_collect._developer_round_collect_problem(
            text, "reserved", ticket="T-0981", ordinal=4, home=pm_paths.home_at(tmp_path), cwd=tree,
            regression_command=full,
        )

    state.check = check
    return state


def test_t0981_existing_test_runs_without_changing_the_test_file(t0981_collect):
    state = t0981_collect
    before = state.target.read_bytes()
    assert state.check(
        "existing: tests/test_existing.py::test_existing 기존 1건, tests/test_missing.py는 설명",
    ) is None
    assert len(state.calls) == 1
    assert state.target.read_bytes() == before
    assert "tests/test_existing.py" not in state.changed


@pytest.mark.parametrize("changed", (set(), {"unrelated.py"}, {"tests/test_existing.py"}))
def test_t0981_existing_test_keeps_location_diff_binding(t0981_collect, changed):
    state = t0981_collect
    state.changed = changed
    assert "fix diff" in state.check("existing: tests/test_existing.py 기존 1건")
    assert state.calls == []


def test_t0981_existing_test_requires_a_repo_location(t0981_collect):
    state = t0981_collect
    problem = state.check("existing: tests/test_existing.py", location="보고 정정")
    assert problem is not None
    assert state.calls == []


def test_t0981_existing_test_requires_a_real_file_before_command(t0981_collect):
    state = t0981_collect
    problem = state.check(
        "existing: tests/test_missing.py",
        command=python_argv_command("-c", "print('green')"), expected="green",
    )
    assert problem is not None and "tests/test_missing.py" in problem
    assert state.calls == []


@pytest.mark.parametrize("value", (
    "existing:", "existing: src/test_wrong.py", "existing: tests/../test_escape.py",
    "existing:tests/test_existing.py",
    "existing: tests/test_existing.py임의접미사",
))
def test_t0981_malformed_existing_marker_is_not_prose(t0981_collect, value):
    state = t0981_collect
    assert state.check(value) is not None
    assert state.calls == []


@pytest.mark.parametrize("changed", (False, True))
def test_t0981_bare_test_path_still_requires_test_diff(t0981_collect, changed):
    state = t0981_collect
    if changed:
        state.changed.add("tests/test_existing.py")
    problem = state.check("tests/test_existing.py 기존 1건")
    assert (problem is None) == changed
    assert len(state.calls) == int(changed)


@pytest.mark.parametrize("defect", ("nonzero", "wrong_expected"))
def test_t0981_existing_test_must_return_the_expected_result(t0981_collect, defect):
    state = t0981_collect
    options = (
        {"command": python_argv_command("-c", "raise SystemExit(1)")}
        if defect == "nonzero" else {"expected": "1 failed"}
    )
    assert "green이 아닙니다" in state.check("existing: tests/test_existing.py", **options)
    assert len(state.calls) == 1


def test_t0981_existing_test_does_not_skip_architect_commands(t0981_collect):
    state = t0981_collect
    state.architect = (review_contract.ArchitectTest(
        "AT-001", "tests/test_existing.py", python_argv_command("-c", "raise SystemExit(1)"),
        "green", "실패 명령 거부",
    ),)
    problem = state.check("existing: tests/test_existing.py")
    assert "architect 필수 테스트 AT-001" in problem
    assert len(state.calls) == 1


def test_t0981_initial_developer_still_requires_architect_target_diff(t0981_collect):
    state = t0981_collect
    state.is_fix = False
    state.architect = (review_contract.ArchitectTest(
        "AT-001", "tests/test_existing.py", python_argv_command("--version"),
        "Python", "미변경 시험 거부",
    ),)
    assert "architect 필수 테스트 AT-001 대상" in state.check("existing: tests/test_existing.py")
    assert state.calls == []


def test_t1086_existing_marker_is_an_architect_target_through_the_shared_rule():
    """설계 계약과 리뷰 계약이 같은 대상 규칙을 쓴다 — `existing:` 은 표기 규칙에서만 풀린다."""
    assert review_contract._contract_test_requirement(
        "existing: tests/test_existing.py", "architect test AT-001.target", required=True,
    ) == ("existing", review_contract.ContractTarget("tests/test_existing.py", True))
    with pytest.raises(delegate_errors.DelegateError):
        review_contract._contract_target(
            "existing: tests/test_existing.py", "architect test AT-001.target", required=True,
        )


@pytest.mark.parametrize("shape", ("missing", "directory", "outside"))
def test_t1086_existing_architect_target_must_be_a_regular_file(t0981_collect, shape):
    """설계 계약의 `existing:` 대상은 트리 안이면 정규 파일이어야 하고, 트리 밖이면 명령만 돈다."""
    state = t0981_collect
    state.is_fix = False
    targets = {
        "missing": "existing: tests/test_missing.py",
        "directory": "existing: tests/test_directory.py",
        "outside": "existing: /opt/hil/run.sh",
    }
    (state.tree / "tests/test_directory.py").mkdir()
    state.architect = (review_contract.ArchitectTest(
        "AT-001", targets[shape], python_argv_command("--version"),
        "Python", "고치지 않는 기존 시험",
    ),)
    problem = state.check("existing: tests/test_existing.py")
    if shape == "missing":
        assert problem == "architect 기존 시험 AT-001 파일이 없습니다: tests/test_missing.py"
        assert state.calls == []
    elif shape == "directory":
        assert problem == "architect 기존 시험 AT-001 정규 파일이 아닙니다: tests/test_directory.py"
        assert state.calls == []
    else:
        assert problem is None
        assert len(state.calls) == 1


def test_t0981_existing_test_outside_the_tree_runs_only_the_command(t0981_collect):
    """트리 밖 기존 시험(절대 경로)은 실재 검사 없이 명령 결과만 본다 — location 바뀜은 그대로 요구한다."""
    state = t0981_collect
    assert state.check("existing: /opt/hil/test_wrong.py 장비 시험") is None
    assert len(state.calls) == 1
    state.changed.clear()
    assert "location 에 적힌 파일 중" in state.check("existing: /opt/hil/test_wrong.py 장비 시험")


def test_t0981_existing_target_inspection_error_is_not_absence(t0981_collect, monkeypatch):
    state = t0981_collect
    real_stat = Path.stat

    def stat_at(path, *args, **kwargs):
        if path == state.target:
            raise PermissionError("target inspection denied")
        return real_stat(path, *args, **kwargs)

    monkeypatch.setattr(Path, "stat", stat_at)
    with pytest.raises(PermissionError, match="target inspection denied"):
        state.check("existing: tests/test_existing.py")
    assert state.calls == []


def test_t0981_existing_test_rejects_directory_before_command(t0981_collect):
    state = t0981_collect
    (state.tree / "tests/test_directory.py").mkdir()
    problem = state.check("existing: tests/test_directory.py")
    assert problem is not None and "tests/test_directory.py" in problem
    assert state.calls == []


_T1017_ROOT_FILE_LOCATION = (
    "CHANGELOG.md:27 · CHANGELOG.md:28 · CHANGELOG.md:32 "
    "([1.8.3] Fixed 의 하위 줄 둘과 업그레이드 노트 첫 줄)"
)


def test_t1017_root_file_location_is_bound_by_this_diff(t0981_collect):
    """location 이 저장소 최상위 파일만 적어도 이번 diff 의 그 파일 변경으로 확인한다."""
    state = t0981_collect
    state.changed = {"CHANGELOG.md"}
    assert state.check(
        "시험 파일 없음 · CHANGELOG.md 문구 변경을 grep 줄 수로 확인한다",
        location=_T1017_ROOT_FILE_LOCATION,
        command=python_argv_command("-c", "print(138)"), expected="138",
    ) is None
    assert state.check(
        "existing: tests/test_existing.py", location=_T1017_ROOT_FILE_LOCATION,
    ) is None
    assert len(state.calls) == 2


def test_t1017_contract_changed_paths_reads_only_changed_names():
    """바뀐 경로와 글자 그대로 같은 낱말만 경로로 센다."""
    changed = frozenset({"CHANGELOG.md", "src/implementation.py", "tests/test_existing.py"})
    assert review_contract._contract_changed_paths(
        "CHANGELOG.md:27 · src/implementation.py:entry · src/other.py · CHANGELOG.md:28", changed,
    ) == ("CHANGELOG.md", "src/implementation.py")
    for word in (
        "v1.8.3", "e.g.", "3.14", "example.com", "subprocess.run", "test_existing.py:3",
        "/home/u/repo/CHANGELOG.md:27", "C:\\work\\repo\\CHANGELOG.md:27",
    ):
        assert review_contract._contract_changed_paths(f"{word} 문구 정정", changed) == (), word


def test_t1017_location_without_a_changed_file_is_refused(t0981_collect):
    """location 이 적은 파일을 이번 diff 가 하나도 바꾸지 않았으면 명령 실행 전에 거부한다."""
    state = t0981_collect
    state.changed = {"README.md", "tests/test_existing.py"}
    for location in (_T1017_ROOT_FILE_LOCATION, "test_existing.py:3 · v1.8.3 · e.g."):
        problem = state.check("시험 파일 없음", location=location)
        assert problem is not None, location
        assert "이 fix diff에 바뀐 것이 없습니다" in problem
        assert location in problem
    assert state.calls == []


# ── 위임 라운드의 검증 요구 — 실제 대여 행으로 상태별 준비·돌려받기 ──────────────────────
# 운송 픽스처(`pd`)는 검증 값 해소와 회귀 기록 파서를 갈아 끼우므로 여기서는 쓰지 않는다.

_VERIFY_SLOT = "work/app_1"
_VERIFY_REPO = "app"
_VERIFY_SLOT_COMMAND = "make slot-check"
_VERIFY_REPO_COMMAND = "make repo-check"
_VERIFY_AREAS_HEADER = (
    "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n"
    f"| {_VERIFY_REPO} |  | git@h:me/app.git |  | me | main |  | me |\n"
)


@pytest.fixture
def verify_env(tmp_path, monkeypatch):
    """PM 홈과 그 PM 홈의 대여 행이 있는 슬롯(`work/app_1`) — 검증 값은 케이스가 적는다."""
    pm_home = tmp_path / "pm-home"
    tickets = _seed_pm_home(pm_home)
    (pm_home / ".project_manager" / "areas.md").write_text(_VERIFY_AREAS_HEADER, encoding="utf-8")
    _set_git_identity(monkeypatch, "verify")
    slot = pm_home / _VERIFY_SLOT
    slot.mkdir(parents=True)
    assert _git(slot, "init", "-q").returncode == 0
    ignore = slot / ".project_manager" / ".gitignore"
    ignore.parent.mkdir()
    ignore.write_text(".local/\n", encoding="utf-8", newline="\n")
    (slot / "tracked.txt").write_text("seed\n", encoding="utf-8", newline="\n")
    assert _git(slot, "add", "tracked.txt", ".project_manager/.gitignore").returncode == 0
    assert _git(slot, "commit", "-qm", "seed").returncode == 0
    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths", lambda *_a: True)
    return pm_home, slot, tickets


def _set_verify(pm_home: Path, *, slot_value: str | None, repo_value: str | None) -> None:
    """슬롯 층(대여 행 `verify`)과 저장소 층(areas.md `verify`)의 검증 값을 적는다."""
    from pm_engine.app import areas_registry
    from pm_engine.domain import worktree_records
    from pm_engine.infra import pool_store

    home = pm_paths.home_at(pm_home)
    pm_paths.leases_file(home).write_text('{"leases": [], "tasks": []}\n', encoding="utf-8")
    with pool_store._lease_lock(home):
        pool_store._write_records(home, [worktree_records.Lease(
            slot=_VERIFY_SLOT, repo=_VERIFY_REPO, session="", started="t", state="idle",
            verify=slot_value,
        )])
    if repo_value is not None:
        areas_registry.areas_set_cell(home, _VERIFY_REPO, "verify", repo_value)


def _verify_architect_contract() -> str:
    payload = json.dumps({
        "version": review_form.ARCHITECT_TEST_VERSION,
        "tests": [{
            "id": "AT-001", "target": "tests/test_target.py",
            "command": python_argv_command("--version"), "expected": "Python",
            "negative": "대상 시험이 바뀌지 않으면 거부",
        }],
    }, ensure_ascii=False, separators=(",", ":"))
    return f"## 설계\n- 검증 요구\n\n```{review_form.ARCHITECT_TEST_BLOCK}\n{payload}\n```\n"


def _prepare_verify_developer(pm_home: Path, slot: Path, tickets: Path, ticket: str):
    """설계 라운드(계약 있음) 뒤 developer 라운드를 준비하고 계약 대상 시험 파일을 바꾼다."""
    _write_spec(tickets, ticket, rounds=("architect", "developer", "code-reviewer", "developer"))
    round_store.reserve_round(
        pm_paths.tickets_dir(pm_paths.home_at(pm_home)), ticket, "architect",
        content=_verify_architect_contract(), lock=contextlib.nullcontext(),
    )
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot,
    )
    target = slot / "tests" / "test_target.py"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("def test_target():\n    assert True\n", encoding="utf-8", newline="\n")
    return plan


def _fill_developer_output(path: Path, *, result: str = "rc=0 · 12 passed") -> str:
    """developer 산출 — 결과 줄만 채운다(커맨드 줄은 빈 양식 그대로)."""
    text = path.read_text(encoding="utf-8").replace(
        "- 결과: <rc=0 · 실행 결과 요약>", f"- 결과: {result}",
    ) + "\n## 산출\n- 구현 완료\n"
    path.write_text(text, encoding="utf-8", newline="")
    return text


def test_developer_form_and_collect_follow_the_slot_command_over_the_repo_command(verify_env):
    """슬롯 값(`command: A`)이 저장소 값(`command: B`)보다 먼저다 — 빈 양식·사본 안내·돌려받기가 모두 A."""
    pm_home, slot, tickets = verify_env
    _set_verify(
        pm_home, slot_value=f"command: {_VERIFY_SLOT_COMMAND}",
        repo_value=f"command: {_VERIFY_REPO_COMMAND}",
    )
    plan = _prepare_verify_developer(pm_home, slot, tickets, "T-7301")

    form = plan.path.read_text(encoding="utf-8")
    assert f"- 커맨드: `{_VERIFY_SLOT_COMMAND}`" in form.splitlines()
    assert "- 결과: <rc=0 · 실행 결과 요약>" in form.splitlines()
    assert plan.verification.value.command == _VERIFY_SLOT_COMMAND
    note = delegate_prompt._ticket_copy_preamble(plan)
    assert f"`{_VERIFY_SLOT_COMMAND}`" in note and _VERIFY_REPO_COMMAND not in note

    _fill_developer_output(plan.path)
    result = delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    )
    assert result.changed is True


def test_developer_collect_refuses_a_record_of_the_repo_command(verify_env):
    """기록이 저장소 값 B 면 적용 명령 A 와 달라 거부한다."""
    pm_home, slot, tickets = verify_env
    _set_verify(
        pm_home, slot_value=f"command: {_VERIFY_SLOT_COMMAND}",
        repo_value=f"command: {_VERIFY_REPO_COMMAND}",
    )
    plan = _prepare_verify_developer(pm_home, slot, tickets, "T-7302")
    text = _fill_developer_output(plan.path).replace(
        f"- 커맨드: `{_VERIFY_SLOT_COMMAND}`", f"- 커맨드: `{_VERIFY_REPO_COMMAND}`",
    )
    plan.path.write_text(text, encoding="utf-8", newline="")

    with pytest.raises(delegate_errors.DelegateError) as excinfo:
        delegate_collect.collect_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
        )
    message = str(excinfo.value)
    assert "적용 검증 명령과 다릅니다" in message
    assert f"기대={_VERIFY_SLOT_COMMAND!r}" in message


def test_developer_collect_without_regression_section_passes_when_verification_is_none(verify_env):
    """슬롯 값 `none` 은 저장소 명령을 가린다 — 빈 양식에 `## 회귀` 가 없고 돌려받기도 요구하지 않는다."""
    pm_home, slot, tickets = verify_env
    _set_verify(pm_home, slot_value="none", repo_value=f"command: {_VERIFY_REPO_COMMAND}")
    plan = _prepare_verify_developer(pm_home, slot, tickets, "T-7303")
    form = plan.path.read_text(encoding="utf-8")
    assert "## 회귀" not in form and round_form.DEVELOPER_REGRESSION_RULE not in form
    assert delegate_prompt_rules_note(plan) is None

    _fill_developer_output(plan.path)
    result = delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    )
    assert result.changed is True


def delegate_prompt_rules_note(plan):
    from pm_engine.domain import delegate_prompt_rules
    return delegate_prompt_rules.developer_verification_note(plan.verification)


@pytest.mark.parametrize("final_fix", (False, True), ids=("first", "final-fix"))
def test_unset_verification_stops_collect_without_touching_anything(verify_env, monkeypatch, final_fix):
    """정하지 않음 — board·기록·run-dir 을 바꾸지 않고 멈춘다. 마지막 fix 라운드에서도 종결 멈춤이 아니다."""
    pm_home, slot, tickets = verify_env
    _set_verify(pm_home, slot_value=None, repo_value=None)
    plan = _prepare_verify_developer(pm_home, slot, tickets, "T-7304")
    assert "## 회귀" not in plan.path.read_text(encoding="utf-8")
    assert "돌려받기에서 멈춘다" in delegate_prompt._ticket_copy_preamble(plan)
    _fill_developer_output(plan.path)
    monkeypatch.setattr(delegate_collect, "_terminal_developer_round", lambda **_kw: final_fix)
    board_before = plan.board_path.read_bytes()
    records_before = _record_rows(pm_home)

    with pytest.raises(delegate_errors.DelegateError) as excinfo:
        delegate_collect.collect_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
        )
    assert not isinstance(excinfo.value, delegate_rounds.TerminalFixCollectError)
    message = str(excinfo.value)
    assert "검증 방법이 정해지지 않았습니다(저장소 app)" in message
    assert "`pm-config verify app none`" in message
    # `command:` 로 정한 뒤 이어 가는 길 — 빈 양식에 없던 회귀 절을 사본에 적어야 한다.
    assert "`command:` 로 정했다면 사본 끝에 `## 회귀` 절" in message
    assert "`rc=0` 결과)을 적은 뒤 다시 돌려받으세요" in message
    assert plan.board_path.read_bytes() == board_before
    assert _record_rows(pm_home) == records_before
    assert plan.path.exists() and plan.run_dir.is_dir()

    # 값을 정하면 같은 경로로 다시 돌려받는다.
    _set_verify(pm_home, slot_value="none", repo_value=None)
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    ).changed is True


@pytest.mark.parametrize("command", ("python3 -m pytest tests/ -q -n auto", None), ids=("command", "no-command"))
def test_both_developer_forms_are_pending_until_filled(command):
    """명령을 실은 양식과 `## 회귀` 없는 양식 모두 손대지 않으면 빈 양식 그대로, 채우면 산출 있음이다."""
    body = round_form._render_developer_round_form_body([], command)
    assert round_form.ticket_round_body_is_pending("developer", body) is True
    if command is None:
        assert "## 회귀" not in body
        filled = body.replace("<변경 내용과 이유>", "구현")
    else:
        assert f"- 커맨드: `{command}`" in body.splitlines()
        filled = body.replace("- 결과: <rc=0 · 실행 결과 요약>", "- 결과: rc=0 · 3 passed")
        # 커맨드 줄을 읽지 못하는 `## 회귀` 절은 빈 양식 그대로로 볼 수 없다.
        broken = body.replace(f"- 커맨드: `{command}`", "- 커맨드: 깨진 줄")
        assert round_form.ticket_round_body_is_pending("developer", broken) is False
    assert round_form.ticket_round_body_is_pending("developer", filled) is False


@pytest.mark.parametrize("command", ("./ci.sh < /dev/null 2>&1", "na-run tests"), ids=("redirection", "na-prefix"))
def test_developer_collect_accepts_a_verify_command_with_shell_redirection(verify_env, command):
    """커맨드 줄은 적용 명령과 글자 그대로 대조할 뿐이다 — 자리표시자처럼 생긴 실제 명령
    (`<`·`>` 리다이렉션, `na` 로 시작)도 결과 줄만 채우면 돌려받는다. 빈 양식의 옛 자리표시자 커맨드는
    적용 명령과 달라 거부된다."""
    pm_home, slot, tickets = verify_env
    _set_verify(pm_home, slot_value=f"command: {command}", repo_value=None)
    plan = _prepare_verify_developer(pm_home, slot, tickets, "T-7310")
    assert f"- 커맨드: `{command}`" in plan.path.read_text(encoding="utf-8").splitlines()
    filled = _fill_developer_output(plan.path)

    stale = filled.replace(f"- 커맨드: `{command}`", "- 커맨드: `<실행 커맨드>`")
    plan.path.write_text(stale, encoding="utf-8", newline="")
    with pytest.raises(delegate_errors.DelegateError, match="적용 검증 명령과 다릅니다"):
        delegate_collect.collect_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
        )

    plan.path.write_text(filled, encoding="utf-8", newline="")
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    ).changed is True


# ── 계약 기대값의 개수와 고치지 않는 설계 계약 대상 — 실제 pytest 하위 프로세스로 라운드를 돈다 ──────────

_COUNT_PYTEST_INI = "[pytest]\nmarkers =\n    release: release only\n"
_COUNT_FEATURE_HEAD = "import pytest\n\n"
_COUNT_FEATURE_BASE = "".join(
    f"\n\ndef test_{name}():\n    assert True\n" for name in ("a", "b", "c")
) + "".join(
    f"\n\n@pytest.mark.release\n@pytest.mark.skip(reason=\"release only\")\ndef test_r{index}():\n    assert True\n"
    for index in (1, 2, 3)
)
_COUNT_FEATURE_COMMAND = python_argv_command(
    "-B", "-m", "pytest", "tests/test_feature.py", "-q", "-p", "no:cacheprovider",
)
_COUNT_RELEASE_COMMAND = python_argv_command(
    "-B", "-m", "pytest", "tests/test_feature.py", "-m", "release", "--collect-only", "-q",
    "-p", "no:cacheprovider",
)
_COUNT_ITEMS_COMMAND = python_argv_command(
    "-B", "-m", "pytest", "tests/test_feature.py", "-q", "-k", "items", "-p", "no:cacheprovider",
)


def _count_architect_contract(rows: list[dict]) -> str:
    payload = json.dumps({
        "version": review_form.ARCHITECT_TEST_VERSION, "tests": rows,
    }, ensure_ascii=False, separators=(",", ":"))
    return f"## 설계\n- 시험 계약\n\n```{review_form.ARCHITECT_TEST_BLOCK}\n{payload}\n```\n"


def _count_architect_row(test_id: str, target: str, command: str, expected: str) -> dict:
    return {
        "id": test_id, "target": target, "command": command, "expected": expected,
        "negative": "명령이 실패하거나 기대값이 없으면 거부",
    }


def _run_in(slot: Path, command: str) -> str:
    result = subprocess.run(
        shlex.split(command), cwd=str(slot), capture_output=True, text=True,
        encoding="utf-8", errors="replace", check=False,
    )
    return result.stdout + result.stderr


def _collect_initial_count_developer(
    pm_home: Path, slot: Path, tickets: Path, ticket: str, architect_rows: list[dict], feature: str,
) -> Path:
    """설계 계약을 예약하고 구현 라운드(시험 파일 새로)를 돌려받는다."""
    _set_verify(pm_home, slot_value=f"command: {_VERIFY_SLOT_COMMAND}", repo_value=None)
    _commit_slot_file(slot, "pytest.ini", _COUNT_PYTEST_INI)
    spec_path = _write_spec(
        tickets, ticket, rounds=("architect", "developer", "code-reviewer", "developer"),
    )
    round_store.reserve_round(
        pm_paths.tickets_dir(pm_paths.home_at(pm_home)), ticket, "architect",
        content=_count_architect_contract(architect_rows), lock=contextlib.nullcontext(),
    )
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot,
    )
    feature_path = slot / "tests" / "test_feature.py"
    feature_path.parent.mkdir(parents=True, exist_ok=True)
    feature_path.write_text(feature, encoding="utf-8", newline="\n")
    _fill_developer_output(plan.path)
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    ).changed is True
    # 돌려받기가 구현 라운드 변경을 슬롯에 커밋한다 — 수정 라운드의 기준이 그 커밋이다.
    assert _git(slot, "status", "--porcelain", "--", "tests").stdout == ""
    return spec_path


def _prepare_count_fix(
    pm_home: Path, slot: Path, spec_path: Path, ticket: str, *,
    command: str, expected: str, before: str, feature: str,
):
    """리뷰 지적 하나(대상 `tests/test_feature.py`)를 받아 수정 라운드 사본에 확인 행과 시험을 쓴다."""
    contract = {
        "location": "tests/test_feature.py:test_feature",
        "failure": "받은 지적이 요구한 시험이 없음",
        "design": "tests/test_feature.py 에 시험 하나를 더한다",
        "test": "tests/test_feature.py 에 시험 하나 추가",
        "command": command, "expected": expected,
    }
    _collect_review_round(None, pm_home, slot, ticket, ["F-001"], fix_contracts={"F-001": contract})
    _append_disposition(None, spec_path, [{
        "id": "F-001", "decision": "accepted", "reason": "PM 수락",
        "scope": "F-001 범위", "prerequisite": "",
    }], ordinal=3)
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot,
    )
    (slot / "tests" / "test_feature.py").write_text(feature, encoding="utf-8", newline="\n")
    seed = _fill_developer_output(plan.path)
    row = {
        "id": "F-001", "machine_verifiable": True, "command": command,
        "expected": expected, "before": before, "reason": "",
    }
    plan.path.write_text(
        _without_verify_block(None, seed) + "\n" + _verify_fence(None, [row]),
        encoding="utf-8", newline="",
    )
    return plan


def _t1082_contract_rows() -> list[dict]:
    return [
        _count_architect_row("AT-001", "tests/test_feature.py", _COUNT_FEATURE_COMMAND, "3 passed, 3 skipped"),
        _count_architect_row(
            "AT-002", "tests/test_feature.py", _COUNT_RELEASE_COMMAND, "3/6 tests collected (3 deselected)",
        ),
    ]


def test_t1086_final_fix_collects_when_an_accepted_finding_adds_a_test(verify_env):
    """받은 지적이 설계 계약 대상 파일에 시험을 더해 개수만 달라진 마지막 수정 라운드를 돌려받는다."""
    pm_home, slot, tickets = verify_env
    ticket = "T-7401"
    spec_path = _collect_initial_count_developer(
        pm_home, slot, tickets, ticket, _t1082_contract_rows(),
        _COUNT_FEATURE_HEAD + _COUNT_FEATURE_BASE,
    )
    plan = _prepare_count_fix(
        pm_home, slot, spec_path, ticket,
        command=_COUNT_FEATURE_COMMAND, expected="4 passed, 3 skipped", before="3 passed, 3 skipped",
        feature=_COUNT_FEATURE_HEAD + _COUNT_FEATURE_BASE + "\n\ndef test_d():\n    assert True\n",
    )
    assert "4 passed, 3 skipped" in _run_in(slot, _COUNT_FEATURE_COMMAND)
    assert "3/7 tests collected (4 deselected)" in _run_in(slot, _COUNT_RELEASE_COMMAND)

    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    ).changed is True


def test_t1086_final_fix_still_stops_when_the_contract_test_fails(verify_env):
    """받은 지적이 더한 시험이 실패하면 개수와 무관하게 terminal stop 이고 증거는 그대로다."""
    pm_home, slot, tickets = verify_env
    ticket = "T-7402"
    spec_path = _collect_initial_count_developer(
        pm_home, slot, tickets, ticket, _t1082_contract_rows(),
        _COUNT_FEATURE_HEAD + _COUNT_FEATURE_BASE,
    )
    plan = _prepare_count_fix(
        pm_home, slot, spec_path, ticket,
        command=_COUNT_FEATURE_COMMAND, expected="4 passed, 3 skipped", before="3 passed, 3 skipped",
        feature=_COUNT_FEATURE_HEAD + _COUNT_FEATURE_BASE + "\n\ndef test_d():\n    assert False\n",
    )
    reserved = plan.board_path.read_bytes()

    with pytest.raises(
        delegate_rounds.TerminalFixCollectError, match="architect 필수 테스트 AT-001 green이 아닙니다",
    ) as caught:
        delegate_collect.collect_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
        )
    assert "rc=1" in str(caught.value)
    assert plan.board_path.read_bytes() == reserved
    assert plan.run_dir.exists()


def test_t1086_final_fix_collects_when_a_reviewer_count_is_off(verify_env):
    """리뷰 계약의 개수만 틀린 경우(기대 `1 passed`, 수정 뒤 `2 passed`)도 돌려받는다."""
    pm_home, slot, tickets = verify_env
    ticket = "T-7403"
    base = _COUNT_FEATURE_HEAD + _COUNT_FEATURE_BASE + "\n\ndef test_items_one():\n    assert True\n"
    spec_path = _collect_initial_count_developer(
        pm_home, slot, tickets, ticket,
        [_count_architect_row("AT-001", "tests/test_feature.py", _COUNT_FEATURE_COMMAND, "passed")],
        base,
    )
    plan = _prepare_count_fix(
        pm_home, slot, spec_path, ticket,
        command=_COUNT_ITEMS_COMMAND, expected="1 passed", before="1 failed",
        feature=base + "\n\ndef test_items_two():\n    assert True\n",
    )
    assert "2 passed, 6 deselected" in _run_in(slot, _COUNT_ITEMS_COMMAND)

    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
    ).changed is True


@pytest.mark.parametrize("marked", (True, False), ids=("existing", "bare-path"))
def test_t1086_initial_developer_accepts_an_existing_architect_target(verify_env, marked):
    """고치지 않는 기존 시험을 `existing:` 으로 적으면 구현이 그 파일을 고치지 않아도 돌려받는다."""
    pm_home, slot, tickets = verify_env
    ticket = "T-7404" if marked else "T-7405"
    _set_verify(pm_home, slot_value=f"command: {_VERIFY_SLOT_COMMAND}", repo_value=None)
    _commit_slot_file(slot, "tests/test_guard.py", "def test_guard():\n    assert True\n")
    guard_command = python_argv_command(
        "-B", "-m", "pytest", "tests/test_guard.py", "-q", "-p", "no:cacheprovider",
    )
    _write_spec(tickets, ticket, rounds=("architect", "developer", "code-reviewer", "developer"))
    round_store.reserve_round(
        pm_paths.tickets_dir(pm_paths.home_at(pm_home)), ticket, "architect",
        content=_count_architect_contract([
            _count_architect_row("AT-001", "tests/test_feature.py", _COUNT_FEATURE_COMMAND, "passed"),
            _count_architect_row(
                "AT-002", "existing: tests/test_guard.py" if marked else "tests/test_guard.py",
                guard_command, "1 passed",
            ),
        ]),
        lock=contextlib.nullcontext(),
    )
    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot,
    )
    (slot / "app.py").write_text("VALUE = 1\n", encoding="utf-8", newline="\n")
    (slot / "tests" / "test_feature.py").write_text(
        "def test_feature():\n    assert True\n", encoding="utf-8", newline="\n",
    )
    _fill_developer_output(plan.path)

    if marked:
        assert delegate_collect.collect_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
        ).changed is True
        return
    with pytest.raises(
        delegate_errors.DelegateError,
        match="AT-002 대상이 이 developer diff에 추가·수정되지 않았습니다: tests/test_guard.py",
    ) as caught:
        delegate_collect.collect_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot,
        )
    assert not isinstance(caught.value, delegate_rounds.TerminalFixCollectError)
