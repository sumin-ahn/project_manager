"""묶음 라운드 왕복 — `ticket prepare --cluster` (run-dir 1 · 라운드 파일 N) 과 run-dir 돌려받기.

여기서 지키는 성질은 다섯이다.
  (1) 준비 단위는 묶음이다 — run-dir 하나 안에서 티켓마다 자기 자리를 갖는다.
  (2) 크기 1 묶음은 별도 코드 경로가 아니다 — `--ticket` 은 그 묶음을 가리키는 표기다.
  (3) 돌려받기는 **티켓별 독립**이다 — 파일마다 교체·경고·거부를 따로 내고 요약 1줄로 집계한다.
  (4) 인가는 여전히 기록 행이 한다 — 디렉터리 인자는 행을 찾는 입력 형식일 뿐이다.
  (5) 묶음 키가 없는 옛 기록 행은 종전 경로로 그대로 돌려받을 수 있다(엔진 교체가 열린 run 을 죽이지
      않는다).

hermetic 패턴은 `test_pm_delegate_rounds.py` 와 같은 구조 — PM 홈(board 데이터 + 엔진 사본)과
ignore 된 슬롯 git 트리 한 쌍을 tmp 에 세운다.
"""
from __future__ import annotations

from pm_engine.cli import delegate_cmd

from pm_engine.infra import delegate_copy_store
from pm_engine.app import delegate_execute
from pm_engine.app import delegate_collect
from pm_engine.app import delegate_prepare

from pm_engine.infra import conf_store

from pm_engine.cli import board_ticket


from pm_engine.app import round_maintenance
from pm_engine.infra import cluster_store


import argparse
import importlib.util
import json
import shutil
import subprocess
from contextlib import contextmanager
from pathlib import Path

from pm_engine.infra import repo_files

import pytest
from pm_engine.infra import pm_paths, ticket_store
from pm_engine.domain import delegate_errors, round_rules, verify_rules
from pm_engine.app import review_evidence
from pm_engine.infra import delegate_records, round_store
from pm_engine.app import round_form

from pm_engine.infra import fs

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
PM_DELEGATE = TOOLS / "pm_delegate.py"

# 설계 근거 통과 조건이 인정하는 `design: done` 의 짝 — 4항목이 값으로 채워진 설계 절.
_FILLED_DESIGN_SECTION = (
    "## 설계\n"
    "- **경계 실측**: 묶음 라운드 왕복 픽스처\n"
    "- **불변식**: run-dir 하나에 티켓 자리 N\n"
    "- **표면 상한**: 라운드 파일 티켓당 1개\n"
    "- **테스트 전략**: 정상 왕복·부분 빈 양식·위조 경로\n"
)


@pytest.fixture(autouse=True)
def _isolate_round_sync(monkeypatch):
    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths",
                        round_maintenance._rounds_mutation_sync_paths)


def _load_pd():
    spec = importlib.util.spec_from_file_location("pm_delegate_cluster", PM_DELEGATE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def pd():
    return _load_pd()


def _git(cwd: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", "-C", str(cwd), *args], capture_output=True, text=True,
        encoding="utf-8", errors="replace", check=False,
    )


def _spec_text(ticket: str, *, design: str = "done", status: str = "claimed") -> str:
    section = f"\n{_FILLED_DESIGN_SECTION}" if design == "done" else ""
    cluster_line = ""
    return (
        "---\n"
        f"id: {ticket}\n"
        "title: 묶음 라운드\n"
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
        f"design: {design}\n"
        f"{cluster_line}"
        "tags: []\n"
        "---\n"
        f"# {ticket}\n\n## 목표\n묶음 라운드 왕복.\n" + section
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


@pytest.fixture
def cluster_env(tmp_path, pd, monkeypatch):
    """PM 홈(board 데이터+엔진 사본)과 ignore 된 슬롯 git 트리 한 쌍."""
    pm_home = tmp_path / "pm-home"
    slot = tmp_path / "slot"
    pm_tools = pm_home / ".project_manager" / "tools"
    pm_tools.mkdir(parents=True)
    for source in TOOLS.glob("*.py"):
        shutil.copy2(source, pm_tools / source.name)
    tickets = pm_home / ".project_manager" / "wiki" / "tickets" / "claimed"
    tickets.mkdir(parents=True)
    (pm_home / ".project_manager" / ".local").mkdir(parents=True)
    slot.mkdir()
    assert _git(slot, "init", "-q").returncode == 0
    slot_ignore = slot / ".project_manager" / ".gitignore"
    slot_ignore.parent.mkdir()
    slot_ignore.write_text(".local/\n", encoding="utf-8", newline="\n")
    (slot / "tracked.txt").write_text("seed\n", encoding="utf-8", newline="\n")
    assert _git(slot, "add", "tracked.txt", ".project_manager/.gitignore").returncode == 0
    monkeypatch.setenv("GIT_AUTHOR_NAME", "cluster")
    monkeypatch.setenv("GIT_AUTHOR_EMAIL", "cluster@test.invalid")
    monkeypatch.setenv("GIT_COMMITTER_NAME", "cluster")
    monkeypatch.setenv("GIT_COMMITTER_EMAIL", "cluster@test.invalid")
    assert _git(slot, "commit", "-qm", "seed").returncode == 0
    _fixture_board(pd, pm_home)
    # 슬롯은 대여 행이 없는 폴더다 — 검증 값 해소는 이 파일의 관심사(묶음 준비·돌려받기) 밖이라
    # 명령 실행으로 고정한다(설계 계약이 필요한 조건).
    monkeypatch.setattr(review_evidence, "delegate_verification", lambda _home, _tree: (
        review_evidence.DelegateVerification("app", verify_rules.Resolved(
            verify_rules.VerifyValue(verify_rules.METHOD_COMMAND, "make check"), verify_rules.LAYER_REPO,
        ))
    ))
    return pm_home, slot, tickets


def _write_spec(tickets: Path, ticket: str, **kwargs) -> Path:
    path = tickets / f"{ticket}-cluster.md"
    path.write_text(_spec_text(ticket, **kwargs), encoding="utf-8", newline="\n")
    return path


def _write_cluster(pm_home: Path, cluster: str, tickets: list[str]) -> Path:
    """묶음 기록 1건 — board 가 읽는 자리에 frontmatter 만 쓴다."""
    directory = pm_home / ".project_manager" / "wiki" / "tickets" / "clusters"
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{cluster}.md"
    path.write_text(
        "---\n"
        f"id: {cluster}\n"
        "tickets:\n" + "".join(f"- {item}\n" for item in tickets)
        + "base_branch: task/main\n"
        f"branch: task/{cluster[2:]}\n"
        "spike: null\n"
        # 예산 4키는 기록이 만들어질 때 박힌다 — 부분 선언은 판정 입력이 아니다.
        "budget:\n  architect: 1\n  developer_per_ticket: 1\n"
        "  code-reviewer: 1\n  fix: 1\n"
        "replans: []\n"
        "status: open\n"
        "---\n",
        encoding="utf-8", newline="\n")
    return path


def _seed_cluster(pm_home: Path, tickets_dir: Path, cluster: str,
                  members: list[str], **kwargs) -> Path:
    for ticket in members:
        path = _write_spec(tickets_dir, ticket, **kwargs)
        text = path.read_text(encoding="utf-8")
        path.write_text(
            text.replace("tags: []\n", f"cluster: {cluster}\ntags: []\n", 1),
            encoding="utf-8", newline="\n")
    return _write_cluster(pm_home, cluster, members)


def _rounds_dir(pm_home: Path, ticket: str) -> Path:
    return pm_home / ".project_manager" / "wiki" / "tickets" / "rounds" / ticket


def _record_rows(pm_home: Path) -> list[dict]:
    path = pm_home / ".project_manager" / ".local" / "delegate-rounds.jsonl"
    if not path.exists():
        return []
    return [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines() if line.strip()
    ]


def _fill(path: Path, marker: str) -> None:
    text = path.read_text(encoding="utf-8")
    if "```pm-architect-tests-v1" in text:
        replacements = {
            "<테스트 파일/케이스 또는 검증 대상 · 첫 공백 구분 토큰 하나만 결속한다"
            "(여러 파일은 계약 행을 여러 개 쓴다)>":
                "tests/test_delegate_cluster_rounds.py",
            "<실행할 비파괴 커맨드>": "python3 --version",
            "<shell 메타문자 없는 단일 테스트 명령>": "python3 --version",
            "<stdout/stderr/exit 또는 output에 포함될 짧은 문자열>": "Python",
            "<성공 output에 포함될 짧은 문자열>": "Python",
            "<변경 전 실패하거나 거부돼야 하는 음성 사례>": "계약 누락은 돌려받기를 거부한다",
        }
        for old, new in replacements.items():
            text = text.replace(old, new)
    path.write_text(text + f"\n{marker}\n", encoding="utf-8", newline="")


# ════════════════════════════════════════════════════════════════════════
# 준비 — run-dir 1 · 라운드 파일 N
# ════════════════════════════════════════════════════════════════════════

def test_cluster_prepare_lays_one_run_dir_with_a_seat_per_ticket(pd, cluster_env):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-batch", ["T-6001", "T-6002"])

    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-batch", role="architect", cwd=slot, )

    assert plan.cluster == "C-batch" and plan.role == "architect"
    assert len(plan.rounds) == 2
    # run-dir 은 하나이고 티켓 자리가 그 안에 산다(쓰기 허용 범위 = run-dir 전체).
    assert {round_plan.run_dir.parent for round_plan in plan.rounds} == {plan.run_dir}
    assert sorted(item.name for item in plan.run_dir.iterdir()) == ["T-6001", "T-6002"]
    for round_plan in plan.rounds:
        names = sorted(item.name for item in round_plan.run_dir.iterdir())
        assert names == ["01-architect.md", "rounds", "spec.md"]
        assert round_plan.path.name == "01-architect.md"
        assert round_plan.board_path == (
            _rounds_dir(pm_home, round_plan.ticket) / "01-architect.md")
        assert round_plan.path.read_bytes() == round_plan.board_path.read_bytes()
        assert (round_plan.run_dir / "spec.md").read_text(encoding="utf-8") == (
            (tickets / f"{round_plan.ticket}-cluster.md").read_text(encoding="utf-8"))
    # 기록은 티켓당 한 행이고 같은 run 을 가리킨다(묶음 키 포함).
    rows = _record_rows(pm_home)
    assert len(rows) == 2
    assert {row["run_id"] for row in rows} == {plan.run_id}
    assert {row["cluster"] for row in rows} == {"C-batch"}
    assert {row["ticket"] for row in rows} == {"T-6001", "T-6002"}


def _t0928_prior_roles(pd, pm_home, tickets, members, role):
    for ticket in members:
        spec = (tickets / f"{ticket}-cluster.md").read_text(encoding="utf-8")
        for previous_role in ("architect", "developer")[:
                (0 if role == "architect" else 1 if role == "developer" else 2)]:
            previous = round_form.load_rounds(tickets.parent, ticket, ticket_text=spec)
            seed = delegate_prepare._ticket_round_form(previous_role, spec, None,
                                        today="2026-10-02", rounds=previous,
                                        regression_command=None)
            path = round_store.reserve_round(tickets.parent, ticket, previous_role, content=seed,
                                        lock=fs.board_lock(pm_paths.home_at(_fixture_board(pd, pm_home).REPO)))
            _fill(path, "## 실측\n- 이전 단계 완료")


def _t0928_set_status(board, ticket, status):
    old_status, path = ticket_store.find_ticket_exact(pm_paths.home_at(board.REPO), ticket)
    target_dir = pm_paths.drafts_dir(pm_paths.home_at(board.REPO)) if status == "draft" else pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / status
    target_dir.mkdir(parents=True, exist_ok=True)
    path.write_text(path.read_text(encoding="utf-8").replace(
        f"status: {old_status}", f"status: {status}"), encoding="utf-8")
    path.rename(target_dir / path.name)


@pytest.mark.parametrize("role", ["architect", "developer", "code-reviewer"])
@pytest.mark.parametrize("size", [1, 2])
def test_t0928_formal_prepare_records_only_new_seeds_after_all_record_rows(
        pd, cluster_env, monkeypatch, role, size):
    pm_home, slot, tickets = cluster_env
    members = ["T-6101", "T-6102"][:size]
    _seed_cluster(pm_home, tickets, "C-seeds", members)
    _t0928_prior_roles(pd, pm_home, tickets, members, role)
    board = _fixture_board(pd, pm_home)
    original_lock = fs.board_lock
    active = []
    syncs = []

    @contextmanager
    def lock(_home):
        with original_lock(_home):
            active.append(True)
            try:
                yield
            finally:
                active.pop()

    def sync(_home, message, paths):
        assert not active
        rows = _record_rows(pm_home)
        assert {row["ticket"] for row in rows} == set(members)
        assert all(Path(row["copy"]).is_file() for row in rows)
        assert all((Path(row["copy"]).parent / "spec.md").is_file() for row in rows)
        previous_count = {"architect": 0, "developer": 1, "code-reviewer": 2}[role]
        assert all(len(list((Path(row["copy"]).parent / "rounds").iterdir())) == previous_count
                   for row in rows)
        syncs.append((message, tuple(paths)))
        return True

    monkeypatch.setattr(fs, "board_lock", lock)
    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths", sync)
    if size == 1:
        plans = (delegate_prepare.prepare_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), ticket=members[0], role=role,
                                        cwd=slot, ),)
    else:
        plans = delegate_prepare.prepare_cluster_copy(pm_paths.home_at(Path(pm_home).resolve()), cluster="C-seeds", role=role,
                                         cwd=slot, ).rounds
    assert len(syncs) == 1
    assert set(syncs[0][1]) == {plan.board_path for plan in plans}


def test_t0928_formal_prepare_preserves_single_ticket_machine_stdout(pd, cluster_env,
                                                                   monkeypatch, capsys):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-machine", ["T-6103"])
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _: pm_home)
    monkeypatch.setattr(pm_paths, '_repo_root_for_cwd', lambda cwd: Path(cwd))
    monkeypatch.setattr(conf_store, 'local_config', lambda *a, **k: {})
    monkeypatch.setattr(delegate_cmd, "_reject_cross_role_prepare", lambda *a, **k: None)
    assert pd.main(["ticket", "prepare", "--ticket", "T-6103", "--role", "architect",
                    "--cwd", str(slot)]) == 0
    captured = capsys.readouterr()
    row = json.loads(captured.out)
    assert set(row) == {"copy", "ordinal", "run_dir"}
    assert Path(row["copy"]).parent.name == "T-6103"
    assert Path(row["copy"]).is_file()
    assert "별도 board-git 없음" in captured.err


@pytest.mark.parametrize("state", ["draft", "mixed", "final-draft", "final-formal"])
def test_t0928_prepare_boundaries_use_final_reservation_status(pd, cluster_env,
                                                              monkeypatch, state):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-status", ["T-6111", "T-6112"])
    board = _fixture_board(pd, pm_home)
    syncs = []
    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths",
                        lambda _home, message, paths: syncs.append(tuple(paths)) or True)
    if state in ("draft", "mixed", "final-formal"):
        _t0928_set_status(board, "T-6112", "draft")
    if state == "draft":
        _t0928_set_status(board, "T-6111", "draft")
    original_seed = delegate_prepare._ticket_round_form

    def seed(*args, **kwargs):
        result = original_seed(*args, **kwargs)
        if state.startswith("final-"):
            _t0928_set_status(board, "T-6112", "draft" if state == "final-draft" else "open")
        return result

    monkeypatch.setattr(delegate_prepare, "_ticket_round_form", seed)
    plan = delegate_prepare.prepare_cluster_copy(pm_paths.home_at(Path(pm_home).resolve()), cluster="C-status", role="architect",
                                   cwd=slot, )
    expected = {item.board_path for item in plan.rounds
                if state != "draft" and (item.ticket == "T-6111" or state == "final-formal")}
    assert syncs == ([tuple(item.board_path for item in plan.rounds
                            if item.board_path in expected)] if expected else [])


def test_t0928_prepare_boundaries_reopen_records_nothing(pd, cluster_env, monkeypatch):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-reopen", ["T-6121"])
    board = _fixture_board(pd, pm_home)
    syncs = []
    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths",
                        lambda _home, message, paths: syncs.append(tuple(paths)) or True)
    original = delegate_prepare.prepare_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), ticket="T-6121", role="architect",
                                      cwd=slot, )
    _fill(original.board_path, "## 실측\n- 충전된 입력")
    syncs.clear()
    reopened = delegate_prepare.prepare_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), ticket="T-6121", role="architect", cwd=slot,
                                      reopen_ordinal=original.ordinal)
    assert reopened.path.read_bytes() == original.board_path.read_bytes()
    assert syncs == []


@pytest.mark.parametrize("failure", ["before-reserve", "after-reserve", "laydown",
                                     "record-first", "record-second", "sync"])
def test_t0928_prepare_boundaries_preserve_failure_evidence(pd, cluster_env, monkeypatch,
                                                           capsys, failure):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-failure", ["T-6131", "T-6132"])
    board = _fixture_board(pd, pm_home)
    syncs = []

    def sync(_home, message, paths):
        syncs.append(tuple(paths))
        if failure == "sync":
            raise OSError("고정 기록 오류")
        return True

    monkeypatch.setattr(round_maintenance, "_rounds_mutation_sync_paths", sync)
    if failure == "before-reserve":
        monkeypatch.setattr(delegate_prepare, "_ticket_round_form",
                            lambda *a, **k: (_ for _ in ()).throw(delegate_errors.DelegateError("예약 전 오류")))
    elif failure == "after-reserve":
        monkeypatch.setattr(round_rules, "parse_round_filename",
                            lambda *a: (_ for _ in ()).throw(OSError("예약 후 오류")))
    elif failure == "laydown":
        original = delegate_copy_store._write_exclusive_file

        def write(path, *args, **kwargs):
            if Path(path).name == "spec.md":
                raise OSError("사본 쓰기 오류")
            return original(path, *args, **kwargs)

        monkeypatch.setattr(delegate_copy_store, "_write_exclusive_file", write)
    elif failure.startswith("record-"):
        original = delegate_copy_store._append_delegate_rounds_record
        count = []

        def append(home, row):
            count.append(row)
            if len(count) == (1 if failure == "record-first" else 2):
                raise delegate_errors.DelegateError("기록 오류")
            return original(home, row)

        monkeypatch.setattr(delegate_copy_store, "_append_delegate_rounds_record", append)
    with pytest.raises((delegate_errors.DelegateError, OSError)) as caught:
        delegate_prepare.prepare_cluster_copy(pm_paths.home_at(Path(pm_home).resolve()), cluster="C-failure", role="architect",
                                cwd=slot, )
    seeds = list((tickets.parent / "rounds").glob("*/*.md"))
    run_root = slot / delegate_records.TICKET_COPY_REL_ROOT / "C-failure"
    if failure == "before-reserve":
        assert seeds == []
        assert not list(run_root.glob("*"))
    else:
        assert seeds and list(run_root.glob("*"))
        diagnostic = str(caught.value) + capsys.readouterr().err
        assert "예약한 board 라운드" in diagnostic
        assert str(run_root) in diagnostic
    assert len(_record_rows(pm_home)) == (
        2 if failure == "sync" else 1 if failure == "record-second" else 0)
    assert len(syncs) == (1 if failure == "sync" else 0)


def test_cluster_prepare_reserves_nothing_when_one_member_fails_the_judgment(
        pd, cluster_env):
    """부분 예약 금지 — 멤버 하나가 상태 판정에서 막히면 board 도 슬롯도 무변경이다."""
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-part", ["T-6003"])
    _write_spec(tickets, "T-6004", status="claimed")
    blocked = pm_home / ".project_manager" / "wiki" / "tickets" / "blocked"
    blocked.mkdir(parents=True)
    (tickets / "T-6004-cluster.md").rename(blocked / "T-6004-cluster.md")
    _write_cluster(pm_home, "C-part", ["T-6003", "T-6004"])

    with pytest.raises(delegate_errors.DelegateError, match="open/claimed 또는 draft×architect만 허용"):
        delegate_prepare.prepare_cluster_copy(
            pm_paths.home_at(Path(pm_home).resolve()), cluster="C-part", role="architect", cwd=slot, )

    assert not _rounds_dir(pm_home, "T-6003").exists()
    assert _record_rows(pm_home) == []
    assert not (slot / delegate_records.TICKET_COPY_REL_ROOT / "C-part").exists()


def test_single_ticket_prepare_uses_the_same_cluster_keyed_path(pd, cluster_env):
    """크기 1 = 별도 코드 경로 0 — `--ticket` 도 묶음 키 run-dir 에 앉고 기록이 그 키를 싣는다.

    `cluster` 필드가 없는 티켓은 `C-<티켓 ID>` 크기 1 묶음으로 읽힌다(명세 마이그레이션 0) —
    그 이름의 기록이 예산을 선언하고 준비는 그 선언만 읽는다.
    """
    pm_home, slot, tickets = cluster_env
    _write_spec(tickets, "T-6005")
    _write_cluster(pm_home, "C-T-6005", ["T-6005"])

    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-6005", role="architect", cwd=slot, )

    assert plan.cluster == "C-T-6005"
    assert plan.run_dir == (
        slot / delegate_records.TICKET_COPY_REL_ROOT / "C-T-6005" / plan.run_id / "T-6005")
    # board 라운드 자리는 종전과 같다(라운드 파일 위치 불변).
    assert plan.board_path == _rounds_dir(pm_home, "T-6005") / "01-architect.md"
    row = _record_rows(pm_home)[-1]
    assert row["cluster"] == "C-T-6005" and row["ticket"] == "T-6005"

    _fill(plan.path, "## 경계 실측\n- 실측")
    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=plan.path, cwd=slot, )

    assert result.changed is True
    # 자리를 닫으면 빈 run-dir 도 함께 걷힌다 — 크기 1 이면 곧 run 닫힘이다.
    assert not plan.run_dir.exists()
    assert not plan.run_dir.parent.exists()


def test_developer_round_after_reopen_is_prepared(pd, cluster_env):
    """재개방한 옛 티켓의 라운드가 열린다 — `reopen` 이 open 진입 자리에서 기록을 만든다.

    기록 도입 이전 종결 티켓은 `cluster` 필드도 기록도 없어, 되돌린 뒤 준비가 "묶음 기록이
    없습니다" 로 멈췄다(기록을 손으로 만들어야 진행되던 실증). 라운드 0건 티켓으로 세운다 —
    라운드가 이미 쌓인 티켓은 기록과 무관하게 고정 수열이 먼저 거부한다.
    """
    pm_home, slot, tickets = cluster_env
    done = tickets.parent / "done"
    done.mkdir(parents=True, exist_ok=True)
    (done / "T-6020-legacy.md").write_text(
        _spec_text("T-6020", status="done"), encoding="utf-8", newline="\n")
    board = _fixture_board(pd, pm_home)

    assert board_ticket.cmd_reopen(pm_paths.home_at(board.REPO), argparse.Namespace(id="T-6020", reason="오처리 복구")) == 0

    assert cluster_store.load_cluster(pm_paths.home_at(board.REPO), "C-T-6020")["tickets"] == ["T-6020"]
    assert not _rounds_dir(pm_home, "T-6020").exists()
    architect = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-6020", role="architect", cwd=slot, )
    _fill(architect.path, "## 경계 실측\n- 실측")
    assert delegate_collect.collect_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), copy_path=architect.path, cwd=slot, ).changed is True

    plan = delegate_prepare.prepare_ticket_copy(
        pm_paths.home_at(Path(pm_home).resolve()), ticket="T-6020", role="developer", cwd=slot, )

    assert plan.cluster == "C-T-6020"
    assert plan.path.name == "02-developer.md"
    assert plan.board_path == _rounds_dir(pm_home, "T-6020") / "02-developer.md"
    assert _record_rows(pm_home)[-1]["cluster"] == "C-T-6020"


# ════════════════════════════════════════════════════════════════════════
# 돌려받기 — 티켓별 독립(교차 원자성 없음)
# ════════════════════════════════════════════════════════════════════════

def test_run_dir_collect_replaces_every_filled_round_and_closes_the_run(
        pd, cluster_env):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-full", ["T-6010", "T-6011"])
    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-full", role="architect", cwd=slot, )
    for round_plan in plan.rounds:
        _fill(round_plan.path, f"## 경계 실측\n- {round_plan.ticket} 실측")

    outcomes = delegate_collect.collect_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), run_dir=plan.run_dir, cwd=slot, )

    assert [item.ticket for item in outcomes] == ["T-6010", "T-6011"]
    assert all(item.refusal is None and item.result.changed for item in outcomes)
    for round_plan in plan.rounds:
        board_text = round_plan.board_path.read_text(encoding="utf-8")
        assert f"{round_plan.ticket} 실측" in board_text
    assert not plan.run_dir.exists()        # 마지막 자리가 닫히면 run 도 닫힌다.
    assert all(row["collected_at"] is not None
               for row in _record_rows(pm_home) if row["collected_at"] is not None)
    assert len([row for row in _record_rows(pm_home)
                if row["collected_at"] is not None]) == 2


def test_run_dir_collect_warns_per_ticket_when_one_seat_is_still_the_seed(
        pd, cluster_env, capsys):
    """부분 빈 양식 — 그 티켓만 경고·board 무변경이고 나머지는 교체된다(교차 원자성 없음)."""
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-partial", ["T-6012", "T-6013"])
    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-partial", role="architect", cwd=slot, )
    filled, seeded = plan.rounds[0], plan.rounds[1]
    seed_bytes = seeded.board_path.read_bytes()
    _fill(filled.path, "## 경계 실측\n- 채운 산출")
    capsys.readouterr()

    outcomes = delegate_collect.collect_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), run_dir=plan.run_dir, cwd=slot, )

    by_ticket = {item.ticket: item for item in outcomes}
    assert by_ticket[filled.ticket].result.changed is True
    assert by_ticket[seeded.ticket].result.changed is False
    assert by_ticket[seeded.ticket].refusal is None      # 거부가 아니라 경고다.
    assert seeded.board_path.read_bytes() == seed_bytes  # board 무변경.
    err = capsys.readouterr().err
    assert "산출 없음" in err and seeded.ticket in err
    # 채운 자리는 닫히고 빈 양식 자리는 남는다 — 같은 세션을 이어 시킬 수 있다.
    assert not filled.run_dir.exists()
    assert seeded.run_dir.is_dir()
    assert plan.run_dir.is_dir()


def test_run_dir_collect_refuses_a_seat_the_record_does_not_authorize(
        pd, cluster_env):
    """디렉터리 인자는 입력 형식일 뿐 — 인가는 기록 행이 한다(위조 자리는 돌려받지 않는다)."""
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-forge", ["T-6014"])
    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-forge", role="architect", cwd=slot, )
    smuggled_dir = plan.run_dir / "T-9999"
    smuggled_dir.mkdir()
    smuggled = smuggled_dir / "01-architect.md"
    smuggled.write_text("## 설계\n밀반입\n", encoding="utf-8", newline="\n")
    _fill(plan.rounds[0].path, "## 경계 실측\n- 실측")

    outcomes = delegate_collect.collect_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), run_dir=plan.run_dir, cwd=slot, )

    assert [item.ticket for item in outcomes] == ["T-6014"]   # 기록 행만 돌려받기 대상이다.
    assert not _rounds_dir(pm_home, "T-9999").exists()
    with pytest.raises(delegate_errors.DelegateError, match="준비 기록 없음"):
        delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=smuggled, cwd=slot, )


def test_run_dir_collect_refuses_when_no_uncollected_row_matches(pd, cluster_env):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-empty", ["T-6015"])
    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-empty", role="architect", cwd=slot, )
    _fill(plan.rounds[0].path, "## 경계 실측\n- 실측")
    delegate_collect.collect_cluster_copy(pm_paths.home_at(Path(pm_home).resolve()), run_dir=plan.run_dir, cwd=slot, )

    with pytest.raises(delegate_errors.DelegateError, match="돌려받지 않은 준비가 없습니다"):
        delegate_collect.collect_cluster_copy(pm_paths.home_at(Path(pm_home).resolve()), run_dir=plan.run_dir, cwd=slot, )


def test_a_record_row_without_the_cluster_key_keeps_the_legacy_path(pd, cluster_env):
    """마이그레이션 불변식 — 묶음 키가 없는 옛 행은 종전 경로로 그대로 돌려받을 수 있다."""
    pm_home, slot, tickets = cluster_env
    _write_spec(tickets, "T-6016")
    board = _fixture_board(pd, pm_home)
    seed = round_form.render_round_form(
        "architect", (tickets / "T-6016-cluster.md").read_text(encoding="utf-8"),
        today="2026-01-01")
    board_path = round_store.reserve_round(
        pm_paths.tickets_dir(pm_paths.home_at(board.REPO)), "T-6016", "architect", content=seed,
        lock=fs.board_lock(pm_paths.home_at(board.REPO)),
    )
    legacy_dir = slot / delegate_records.TICKET_COPY_REL_ROOT / "T-6016" / ("b" * 32)
    legacy_dir.mkdir(parents=True)
    copy_path = legacy_dir / "01-architect.md"
    copy_path.write_text(seed, encoding="utf-8", newline="")
    _fill(copy_path, "## 경계 실측\n- 옛 세대 산출")
    delegate_copy_store._append_delegate_rounds_record(pm_paths.home_at(Path(pm_home).resolve()), {
        "ticket": "T-6016", "role": "architect", "ordinal": 1, "run_id": "b" * 32,
        "copy": str(copy_path), "board_rel": str(
            board_path.relative_to(pm_home)).replace("\\", "/"),
        "prepared_at": "2026-01-01T00:00:00+00:00", "collected_at": None,
    })

    result = delegate_collect.collect_ticket_copy(pm_paths.home_at(Path(pm_home).resolve()), copy_path=copy_path, cwd=slot, )

    assert result.changed is True
    assert "옛 세대 산출" in board_path.read_text(encoding="utf-8")
    assert not legacy_dir.exists()


# ════════════════════════════════════════════════════════════════════════
# architect 선행 통과 조건 — 묶음 산출이 곧 티켓 파일이다(판정식 불변)
# ════════════════════════════════════════════════════════════════════════

def test_cluster_architect_round_satisfies_the_per_ticket_design_check(pd, cluster_env):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-check", ["T-6020", "T-6021"], design="n/a")

    # 설계 단계를 건너뛴 요청 — 순서 검사가 먼저 말한다(예약 자체가 없으므로 근거를 볼 것도 없다).
    for ticket in ("T-6020", "T-6021"):
        with pytest.raises(delegate_errors.ClusterRoundBudgetExceeded, match="다음 라운드는 architect"):
            delegate_prepare.prepare_ticket_copy(
                pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )

    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-check", role="architect", cwd=slot, )

    # 예약만 되고 돌려받기 전인 빈 양식 라운드는 근거가 아니다 — 이번엔 설계 근거 검사가 거부한다.
    with pytest.raises(delegate_errors.DelegateError, match="developer 착수 전 architect 테스트 계약"):
        delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket="T-6020", role="developer", cwd=slot, )

    for round_plan in plan.rounds:
        _fill(round_plan.path, f"## 경계 실측\n- {round_plan.ticket} 실측")
    delegate_collect.collect_cluster_copy(pm_paths.home_at(Path(pm_home).resolve()), run_dir=plan.run_dir, cwd=slot, )

    for ticket in ("T-6020", "T-6021"):
        developer = delegate_prepare.prepare_ticket_copy(
            pm_paths.home_at(Path(pm_home).resolve()), ticket=ticket, role="developer", cwd=slot, )
        assert developer.board_path.name == "02-developer.md"


# ════════════════════════════════════════════════════════════════════════
# CLI — 기계 줄과 요약
# ════════════════════════════════════════════════════════════════════════

def _machine_lines(out: str) -> list[dict]:
    rows: list[dict] = []
    for line in out.splitlines():
        stripped = line.strip()
        if stripped.startswith("{") and stripped.endswith("}"):
            rows.append(json.loads(stripped))
    return rows


def test_cli_prepare_and_collect_round_trip_over_a_run_dir(
        pd, cluster_env, monkeypatch, capsys):
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-cli", ["T-6030", "T-6031"])
    monkeypatch.setattr(delegate_execute, "_ticket_cli_owner", lambda _home, _repo: pm_home)
    monkeypatch.setattr(pm_paths, '_repo_root_for_cwd', lambda cwd: Path(cwd))
    monkeypatch.setattr(conf_store, 'local_config', lambda *_a, **_k: {})
    monkeypatch.setattr(delegate_cmd, "_reject_cross_role_prepare", lambda *_a, **_k: None)

    rc = pd.main(["ticket", "prepare", "--cluster", "C-cli", "--role", "architect",
                  "--cwd", str(slot)])

    assert rc == 0
    out = capsys.readouterr().out
    rows = _machine_lines(out)
    assert len(rows) == 2
    assert {row["ticket"] for row in rows} == {"T-6030", "T-6031"}
    assert {row["cluster"] for row in rows} == {"C-cli"}
    assert len({row["run_dir"] for row in rows}) == 1
    assert "라운드 2건" in out
    run_dir = Path(rows[0]["run_dir"])
    for row in rows:
        _fill(Path(row["copy"]), f"## 경계 실측\n- {row['ticket']} 실측")

    rc = pd.main(["ticket", "collect", "--copy", str(run_dir), "--cwd", str(slot)])

    out = capsys.readouterr().out
    assert rc == 0
    assert "교체 2 · 산출 없음 0 · 거부 0" in out
    assert len(_machine_lines(out)) == 2
    assert not run_dir.exists()


# ════════════════════════════════════════════════════════════════════════
# 처분 종결 멤버 — 라운드·리뷰 대상 밖
# ════════════════════════════════════════════════════════════════════════

def _discard_member(tickets: Path, ticket: str) -> None:
    """기록에 선언된 멤버 하나를 `discarded/` 로 옮긴다(`board.py discard` 의 결과 구성)."""
    source = tickets / f"{ticket}-cluster.md"
    target_dir = tickets.parent / "discarded"
    target_dir.mkdir(parents=True, exist_ok=True)
    text = source.read_text(encoding="utf-8").replace(
        "status: claimed\n", "status: discarded\n", 1)
    (target_dir / source.name).write_text(text, encoding="utf-8", newline="\n")
    source.unlink()


def test_cluster_prepare_skips_a_discarded_member(pd, cluster_env):
    """선언 멤버 중 처분된 티켓은 묶음 라운드 준비 대상이 아니다(종결의 처분 종결 멤버와 같은 규칙)."""
    pm_home, slot, tickets = cluster_env
    _seed_cluster(pm_home, tickets, "C-batch", ["T-6001", "T-6002"])
    _discard_member(tickets, "T-6002")

    plan = delegate_prepare.prepare_cluster_copy(
        pm_paths.home_at(Path(pm_home).resolve()), cluster="C-batch", role="architect", cwd=slot, )

    assert [round_plan.ticket for round_plan in plan.rounds] == ["T-6001"]
    assert sorted(item.name for item in plan.run_dir.iterdir()) == ["T-6001"]
    assert not _rounds_dir(pm_home, "T-6002").exists()
    board = _fixture_board(pd, pm_home)
    assert cluster_store.cluster_members(pm_paths.home_at(board.REPO), "C-batch") == ("T-6001", "T-6002")
    assert cluster_store.cluster_live_members(pm_paths.home_at(board.REPO), "C-batch") == ("T-6001",)
