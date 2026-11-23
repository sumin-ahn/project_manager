"""핸드오프·부트스트랩의 검증 표시 (T-1072 · ADR-0110 · 설계 문서 3.5절 · 2.4절 H1).

핸드오프와 부트스트랩은 검증 명령을 실행하지 않고 최근 회귀 기록의 상태만 읽어 보인다. 실제 git
(`git init`·origin·`.repos/<repo>.git`)과 실제 `areas.md`·대여 기록으로 분리 형상 PM 홈을 만들고(홈과
슬롯이 각자 git 저장소라 기록 폴더 판정이 상위 폴더로 새지 않는다), 검증 값은 `pm-config verify`
(`config_cmd.main`)로, 기록은 `board.py regression run`(`board_cmd.main`)으로 만든다. 검증 명령은
`"<sys.executable>" -c "raise SystemExit(N)"` 이다(Windows 에서도 돈다).
"""
from __future__ import annotations

import argparse
import inspect
import json
import shlex
import subprocess
import sys
from pathlib import Path

import pytest

from _git import commit_env
from pm_engine.app import board_sync, bootstrap_slots, handoff_log, regression, verification
from pm_engine.cli import board_cmd, bootstrap as bootstrap_cli, bootstrap_card, bootstrap_report
from pm_engine.cli import config_cmd, handoff
from pm_engine.domain import bootstrap_rules, handoff_text, identity_args, verify_rules, worktree_records
from pm_engine.domain import pytest_report
from pm_engine.infra import pm_paths, pool_store

TASK = "t1"
_AREAS_HEADER = (
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner | verify |\n"
    "|---|---|---|---|---|---|---|---|---|\n")
_TASK_PM_STATE = """# task state

## 세션 식별 (현재까지 사용된 이름)

최근 N 차 (sliding window, 기본 3 차):
  - **1차** (2026-08-09 · 첫 세션): 첫 세션.

## 진행 중인 의사결정

표 내용.
"""
_UNSET_TEXT = "정하지 않음"


def _git(cwd: Path, *argv: str) -> str:
    done = subprocess.run(["git", *argv], cwd=str(cwd), capture_output=True, text=True,
                          env=commit_env(), check=True)
    return done.stdout.strip()


def _commit_tree(tree: Path) -> None:
    tree.mkdir(parents=True, exist_ok=True)
    _git(tree, "init", "-q", "-b", "main")
    (tree / "seed.txt").write_text("seed\n", encoding="utf-8")
    _git(tree, "add", "seed.txt")
    _git(tree, "commit", "-qm", "seed")


def _new_commit(tree: Path, name: str) -> None:
    (tree / name).write_text(name, encoding="utf-8")
    _git(tree, "add", name)
    _git(tree, "commit", "-qm", name)


def _exit(rc: int) -> str:
    return f'"{sys.executable}" -c "raise SystemExit({rc})"'


def _lease(slot: str, repo: str, verify: str | None = None) -> worktree_records.Lease:
    return worktree_records.Lease(slot=slot, repo=repo, session=TASK, started="t",
                                  state="leased", verify=verify)


def _write_records(home, leases) -> None:
    pm_paths.leases_file(home).write_text('{"leases": [], "tasks": []}\n', encoding="utf-8")
    with pool_store._lease_lock(home):
        pool_store._write_records(home, list(leases))
        pool_store._write_tasks(home, [worktree_records.Task(TASK, started="t")])


def _areas(root: Path, *, lib_verify: str = "") -> None:
    (root / ".project_manager" / "areas.md").write_text(
        _AREAS_HEADER
        + "| app |  | https://example.invalid/me/app.git |  | me | main |  | me |  |\n"
        + f"| lib |  | https://example.invalid/me/lib.git |  | me | main |  | me | {lib_verify} |\n",
        encoding="utf-8")


@pytest.fixture
def split(tmp_path, monkeypatch):
    """분리 형상 PM 홈(origin, 풀 `.repos/app.git`·`.repos/lib.git`)과 task `t1` 의 대여 슬롯 `work/app_1`·`work/lib_1`."""
    monkeypatch.setattr(board_sync, "_board_git_sync_best_effort",
                        lambda _home, message, paths=None: True)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    root = tmp_path / "home"
    (root / ".project_manager" / ".local").mkdir(parents=True)
    _commit_tree(root)
    _git(root, "remote", "add", "origin", "https://example.invalid/me/home.git")
    _areas(root)
    for repo in ("app", "lib"):
        bare = root / ".repos" / f"{repo}.git"
        bare.mkdir(parents=True)
        _git(bare, "init", "-q", "--bare")
    slot = root / "work" / "app_1"
    lib_slot = root / "work" / "lib_1"
    _commit_tree(slot)
    _commit_tree(lib_slot)
    home = pm_paths.home_at(root)
    _write_records(home, [_lease("work/app_1", "app"), _lease("work/lib_1", "lib")])
    return argparse.Namespace(root=root, home=home, slot=slot, lib_slot=lib_slot,
                              flag=root / ".project_manager" / ".local" / "regression.json")


def _verify(env, target: str, value: str) -> None:
    assert config_cmd.main(env.home, ["verify", target, value]) == 0


def _run_regression(env, *argv: str) -> int:
    return board_cmd.main(env.home, ["regression", "run", *argv])


def _state(env, slot: str = "work/app_1", command: str | None = None) -> regression.SlotRecord:
    repo = slot.split("/", 1)[1].rsplit("_", 1)[0]
    return regression.slot_record_state(env.home, identity_args.Workspace(slot, repo, TASK),
                                        command or _exit(0))


def _head8(tree: Path) -> str:
    return _git(tree, "rev-parse", "HEAD")[:8]


def _forbid_execution(monkeypatch) -> None:
    """검증 명령 실행 금지 — `verification.run`·플랫폼 칸 실행·pytest 하위 프로세스를 부르면 실패한다."""
    def refuse(*_args, **_kwargs):
        raise AssertionError("검증 명령을 실행하면 안 된다")

    real_run = subprocess.run

    def run_without_pytest(argv, *args, **kwargs):
        tokens = shlex.split(argv) if isinstance(argv, str) else [str(token) for token in argv]
        if any(Path(token).name == "pytest" for token in tokens):   # `pytest …`·`python -m pytest …`
            raise AssertionError(f"pytest 하위 프로세스 호출: {argv}")
        if any("SystemExit" in token for token in tokens):         # 시험이 정한 검증 명령(`_exit(N)`).
            raise AssertionError(f"검증 명령 직접 실행: {argv}")
        return real_run(argv, *args, **kwargs)

    monkeypatch.setattr(verification, "run", refuse)
    monkeypatch.setattr(regression, "_run_regression_cmd", refuse)
    monkeypatch.setattr(subprocess, "run", run_without_pytest)


# ── regression.slot_record_state (설계 점검 E2 표) ───────────────────────────


def test_slot_record_state_reads_single_records_of_this_slot(split, capsys):
    """기록 전 missing → `--cwd` 실행 green → 새 커밋 stale(HEAD 다름) → rc 1 red → 값 되돌림 stale(명령 바뀜)."""
    assert _state(split) == regression.SlotRecord("missing", None, None, None)
    _verify(split, "work/app_1", f"command: {_exit(0)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 0
    head = _git(split.slot, "rev-parse", "HEAD")
    assert _state(split) == regression.SlotRecord("green", 0, None, head)

    _new_commit(split.slot, "next.txt")
    stale = _state(split)
    assert stale.state == "stale"
    assert stale.reason == f"기록 {head[:8]} ≠ HEAD {_head8(split.slot)}"

    _verify(split, "work/app_1", f"command: {_exit(1)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 1
    red = _state(split, command=_exit(1))
    assert (red.state, red.rc, red.head) == ("red", 1, _git(split.slot, "rev-parse", "HEAD"))
    changed = _state(split, command=_exit(0))
    assert (changed.state, changed.reason) == ("stale", "검증 명령이 바뀌었다")
    capsys.readouterr()


def test_slot_record_state_old_keys_and_unreadable_record_are_stale(split):
    _verify(split, "work/app_1", f"command: {_exit(0)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 0
    record = json.loads(split.flag.read_text(encoding="utf-8"))
    split.flag.write_text(json.dumps({**record, "scope": "full", "collected": 3}), encoding="utf-8")
    assert _state(split).reason == "기록 형식이 다르다(옛 기록)"
    split.flag.write_text("{broken", encoding="utf-8")
    assert _state(split) == regression.SlotRecord("stale", None, "회귀 기록 판독 실패", None)


def test_slot_record_state_ignores_another_slots_single_record(split):
    """단일 기록은 conf_anchor 가 이 슬롯일 때만 이 슬롯 것이다 — 다른 슬롯 기록은 `기록 없음`."""
    _verify(split, "lib", f"command: {_exit(0)}")
    assert _run_regression(split, "--cwd", str(split.lib_slot)) == 0
    assert _state(split, "work/lib_1").state == "green"
    assert _state(split, "work/app_1").state == "missing"


def test_slot_record_state_reads_walk_records_and_the_later_one_wins(split):
    """순회 실행의 작업공간 기록도 읽는다 — 단일 기록과 함께 있으면 ts 가 늦은 것."""
    _verify(split, "app", f"command: {_exit(0)}")
    _verify(split, "lib", f"command: {_exit(0)}")
    assert _run_regression(split) == 0      # 대여 work 슬롯 둘 = 순회(작업공간 기록).
    assert not split.flag.exists()
    assert _state(split, "work/app_1").state == "green"
    assert _state(split, "work/lib_1").state == "green"

    _verify(split, "work/app_1", f"command: {_exit(1)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 1   # 나중 단일 기록 red.
    assert _state(split, "work/app_1", command=_exit(1)).state == "red"


def test_slot_record_state_walk_record_newer_than_single_wins(split):
    """단일 기록이 더 오래되고 순회 기록이 더 늦으면 순회 기록을 읽는다."""
    _verify(split, "app", f"command: {_exit(0)}")
    _verify(split, "lib", f"command: {_exit(0)}")
    _verify(split, "work/app_1", f"command: {_exit(1)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 1    # 단일 기록 red.
    record = json.loads(split.flag.read_text(encoding="utf-8"))
    split.flag.write_text(json.dumps({**record, "ts": "2000-01-01T00:00:00+00:00"}), encoding="utf-8")
    _verify(split, "work/app_1", f"command: {_exit(0)}")
    assert _run_regression(split) == 0                               # 순회(작업공간 기록) green.
    assert _state(split, "work/app_1", command=_exit(0)).state == "green"


def test_slot_record_state_folder_gone_is_stale_head(split):
    _verify(split, "work/app_1", f"command: {_exit(0)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 0
    gone = split.root / "work" / "gone_1"
    split.slot.rename(gone)
    tree = str(split.root / "work" / "app_1")
    assert _state(split) == regression.SlotRecord("stale", 0, f"{tree} 의 HEAD 해소 실패", None)


# ── 상태 글·검증 줄 (handoff_text) ─────────────────────────────────────────


def _resolved(value: str | None, source: str | None = verify_rules.LAYER_SLOT) -> verify_rules.Resolved:
    if value is None:
        return verify_rules.Resolved(None, None)
    return verify_rules.Resolved(verify_rules.parse(value, layer=source), source)


@pytest.mark.parametrize("resolved,record,expected", [
    (_resolved(None), None, "정하지 않음"),
    (_resolved("none", verify_rules.LAYER_REPO), None, "없음 (출처: 저장소)"),
    (_resolved("command: make check"), regression.SlotRecord("green", 0, None, "0123456789"),
     "`make check` (출처: 슬롯) green @ 01234567"),
    (_resolved("command: make check", verify_rules.LAYER_REPO),
     regression.SlotRecord("red", 2, None, "abcdef0123"), "`make check` (출처: 저장소) red (rc=2) @ abcdef01"),
    (_resolved("command: make check"), regression.SlotRecord("stale", 0, "검증 명령이 바뀌었다", "x"),
     "`make check` (출처: 슬롯) stale(검증 명령이 바뀌었다)"),
    (_resolved("command: make check"), regression.SlotRecord("missing", None, None, None),
     "`make check` (출처: 슬롯) 기록 없음"),
])
def test_verify_state_text_six_states(resolved, record, expected):
    assert handoff_text.verify_state_text(resolved, record) == expected


def test_verify_entry_line_lists_slots_or_the_reason():
    items = [("work/a_1", "정하지 않음"), ("work/b_1", "없음 (출처: 슬롯)")]
    assert handoff_text.verify_entry_line(items) == "- 검증: work/a_1 정하지 않음; work/b_1 없음 (출처: 슬롯)"
    assert handoff_text.verify_entry_line([], "보유 슬롯 없음") == "- 검증: 보유 슬롯 없음"
    assert handoff_text.verify_entry_line([], "바뀐 슬롯 없음") == "- 검증: 바뀐 슬롯 없음"


def test_upsert_verify_line_replaces_inserts_appends_and_keeps_crlf():
    line = "- 검증: work/a_1 정하지 않음"
    with_line = "## h\r\n- 검증: 옛 상태\r\n- 회귀/incident: 없음\r\n"
    replaced = handoff_text.upsert_verify_line(with_line, line, "\r\n")
    assert replaced == f"## h\r\n{line}\r\n- 회귀/incident: 없음\r\n"
    assert handoff_text.upsert_verify_line(replaced, line, "\r\n") == replaced   # 두 번 돌려도 같다.
    old_entry = "## h\n- pending user intent: x\n- 회귀/incident: 없음\n"
    assert handoff_text.upsert_verify_line(old_entry, line) == (
        f"## h\n- pending user intent: x\n{line}\n- 회귀/incident: 없음\n")
    assert handoff_text.upsert_verify_line("## h\n- 메모", line) == f"## h\n- 메모\n{line}\n"


@pytest.mark.parametrize("label,upsert", [
    (handoff_text.DIRTY_ACK_ENTRY_LABEL, handoff_text.upsert_dirty_ack_line),
    ("- 검증", handoff_text.upsert_verify_line),
], ids=["ack", "verify"])
@pytest.mark.parametrize("case", ["replace", "insert", "append", "crlf"])
def test_machine_line_upsert_puts_both_kinds_in_the_same_place(label, upsert, case):
    """검증 줄과 dirty-tree ack 줄은 같은 자리 규칙이다 — 교체·`- 회귀/incident:` 앞 삽입·끝 붙임·CRLF 유지."""
    new_line = f"{label}: 새 값"
    arg = "새 값" if upsert is handoff_text.upsert_dirty_ack_line else new_line
    if case == "replace":
        entry, newline = f"## h\n{label}: 옛 값\n- 회귀/incident: 없음\n", "\n"
        expected = f"## h\n{new_line}\n- 회귀/incident: 없음\n"
    elif case == "insert":
        entry, newline = "## h\n- pending user intent: x\n- 회귀/incident: 없음\n", "\n"
        expected = f"## h\n- pending user intent: x\n{new_line}\n- 회귀/incident: 없음\n"
    elif case == "append":
        entry, newline = "## h\n- 메모", "\n"
        expected = f"## h\n- 메모\n{new_line}\n"
    else:
        entry, newline = f"## h\r\n{label}: 옛 값\r\n- 회귀/incident: 없음\r\n", "\r\n"
        expected = f"## h\r\n{new_line}\r\n- 회귀/incident: 없음\r\n"
    assert upsert(entry, arg, newline) == expected


def test_new_skeleton_carries_the_engine_line_and_no_count_instruction():
    sk = handoff_text.build_handoff_log_skeleton(3, date="2026-11-23", verify_line="- 검증: 보유 슬롯 없음")
    assert f"- pending user intent: {handoff_text.PENDING_INTENT_PLACEHOLDER}\n- 검증: 보유 슬롯 없음\n- 회귀/incident:" in sk
    assert "N passed" not in sk


# ── 핸드오프 끝까지 ────────────────────────────────────────────────────────


def _handoff(env, tmp_path) -> handoff.PmHandoff:
    state = tmp_path / "pm_state.md"
    if not state.exists():
        state.write_text(_TASK_PM_STATE, encoding="utf-8")
    playbook = tmp_path / "pm_playbook.md"
    playbook.write_text("# pm_playbook (no marker)\n", encoding="utf-8")
    return handoff.PmHandoff(
        env.home, run_git_fn=lambda _args: (0, ""), log_file=tmp_path / "current.md",
        pm_playbook_file=playbook, pm_state_file=state, dashboard_file=tmp_path / "dashboard.md",
        raw_record_file=tmp_path / "absent_raw_outputs.json", peer_raw_record_files=())


def _verify_lines(log: Path) -> list[str]:
    return [line for line in log.read_text(encoding="utf-8").splitlines() if line.startswith("- 검증:")]


def test_handoff_red_record_does_not_block_and_rerun_replaces_the_line(split, tmp_path, monkeypatch, capsys):
    """red 기록이어도 rc 0 이고 검증 줄에 red 를 적는다. 같은 차수 재실행은 줄 하나를 그 시점 상태로 바꾼다."""
    _verify(split, "work/app_1", f"command: {_exit(1)}")
    _verify(split, "lib", "none")
    assert _run_regression(split, "--cwd", str(split.slot)) == 1
    head = _head8(split.slot)
    capsys.readouterr()
    _forbid_execution(monkeypatch)

    inst = _handoff(split, tmp_path)
    assert inst.run(TASK, user_ack=TASK) == 0
    out = capsys.readouterr().out
    red_text = f"`{_exit(1)}` (출처: 슬롯) red (rc=1) @ {head}"
    assert "[1/7] 검증 기록 (바뀐 슬롯의 최근 기록 · 실행하지 않음)" in out
    assert f"  · work/app_1 검증: {red_text}" in out
    assert "  · work/lib_1 검증: 없음 (출처: 저장소)" in out
    assert _verify_lines(inst._log_file) == [
        f"- 검증: work/app_1 {red_text}; work/lib_1 없음 (출처: 저장소)"]

    monkeypatch.undo()
    monkeypatch.setattr(board_sync, "_board_git_sync_best_effort",
                        lambda _home, message, paths=None: True)
    _verify(split, "work/app_1", f"command: {_exit(0)}")
    _new_commit(split.slot, "fix.txt")
    _new_commit(split.lib_slot, "lib.txt")
    assert _run_regression(split, "--cwd", str(split.slot)) == 0
    capsys.readouterr()
    _forbid_execution(monkeypatch)
    rerun = _handoff(split, tmp_path)
    assert rerun.run(TASK, user_ack=TASK) == 0
    assert "같은 차수" in capsys.readouterr().out
    assert _verify_lines(rerun._log_file) == [
        f"- 검증: work/app_1 `{_exit(0)}` (출처: 슬롯) green @ {_head8(split.slot)}; "
        "work/lib_1 없음 (출처: 저장소)"]


def test_handoff_unset_slot_and_missing_folder_do_not_block(split, tmp_path, monkeypatch, capsys):
    """정하지 않음과 worktree 폴더 없는 바뀐 슬롯도 핸드오프를 막지 않는다."""
    _verify(split, "lib", f"command: {_exit(0)}")
    assert _run_regression(split, "--cwd", str(split.lib_slot)) == 0
    split.lib_slot.rename(split.root / "work" / "moved")
    capsys.readouterr()
    _forbid_execution(monkeypatch)
    inst = _handoff(split, tmp_path)
    assert inst.run(TASK, user_ack=TASK) == 0
    out = capsys.readouterr().out
    lib_tree = str(split.root / "work" / "lib_1")
    assert "  · work/app_1 검증: 정하지 않음" in out
    assert f"  · work/lib_1 검증: `{_exit(0)}` (출처: 저장소) stale({lib_tree} 의 HEAD 해소 실패)" in out


def test_handoff_dry_run_previews_the_same_line_without_writing(split, tmp_path, monkeypatch, capsys):
    _verify(split, "app", "none")
    _forbid_execution(monkeypatch)
    inst = _handoff(split, tmp_path)
    assert inst.run(TASK, dry_run=True) == 0
    out = capsys.readouterr().out
    assert "- 검증: work/app_1 없음 (출처: 저장소); work/lib_1 정하지 않음" in out
    assert not inst._log_file.exists()


def test_handoff_stored_notation_error_stops_before_the_first_write(split, tmp_path, monkeypatch, capsys):
    """대여 행 `"verify": "user"` — [1/7] 에서 `[중단]` rc 1, log·dashboard 무접촉."""
    _write_records(split.home, [_lease("work/app_1", "app", verify="user"), _lease("work/lib_1", "lib")])
    log = tmp_path / "current.md"
    log.write_text("# log\n", encoding="utf-8")
    _forbid_execution(monkeypatch)
    inst = _handoff(split, tmp_path)
    assert inst.run(TASK, user_ack=TASK) == 1
    err = capsys.readouterr().err
    assert "[중단] work/app_1 의 슬롯 값 'user'" in err
    assert "log/current.md·pm_state.md 어떤 것도 건드리지 않는다" in err
    assert log.read_text(encoding="utf-8") == "# log\n"
    assert not (tmp_path / "dashboard.md").exists()


def test_handoff_rejects_the_removed_option():
    with pytest.raises(SystemExit) as exc:
        handoff.build_parser().parse_args(["--no-pytest"])
    assert exc.value.code == 2


# ── 부트스트랩 ─────────────────────────────────────────────────────────────


def _bootstrap(env, tmp_path, monkeypatch) -> bootstrap_cli.PmBootstrap:
    """`_collect_verify` 와 출력 조립만 실제로 도는 PmBootstrap — 나머지 수집은 대역이다."""
    inst = bootstrap_cli.PmBootstrap(env.home, run_board_fn=lambda _args: (0, ""),
                                     run_git_fn=lambda _args: (0, ""),
                                     log_file=tmp_path / "current.md")
    state = tmp_path / "task_pm_state.md"
    state.write_text("# state\n", encoding="utf-8")
    leases = pool_store.list_leases(env.home)
    monkeypatch.setattr(inst, "_phase0_preflight", lambda: 0)
    monkeypatch.setattr(inst, "_resolve_task_slot_leases", lambda _task: leases)
    monkeypatch.setattr(inst, "_bind_task_or_reject",
                        lambda task, force=False: {"name": task, "pm_state_path": str(state)})
    monkeypatch.setattr(inst, "_validate_task_slot_set", lambda _name, leases=None: 0)
    monkeypatch.setattr(inst, "_task_slot_set_rows", lambda _name, leases=None: [])
    monkeypatch.setattr(bootstrap_slots, "_reconcile_protected_sidecar", lambda _home, _repo: False)
    monkeypatch.setattr(bootstrap_report, "_build_task_identity_markdown", lambda _info: "")
    monkeypatch.setattr(inst, "_collect_freshness", lambda: [])
    monkeypatch.setattr(inst, "_collect_board", lambda: {
        "counts": {"done": 0, "open": 0, "claimed": 0, "blocked": 0},
        "open_tickets": [], "lint": "clean"})
    monkeypatch.setattr(inst, "_collect_git", lambda: {
        "branch": "main", "commits": [], "working_tree": "clean"})
    monkeypatch.setattr(inst, "_collect_board_git", lambda: None)
    monkeypatch.setattr(inst, "_read_log_text", lambda: None)
    monkeypatch.setattr(inst, "_collect_log_entry", lambda: None)
    monkeypatch.setattr(inst, "_collect_user_continuity", lambda _log: None)
    monkeypatch.setattr(inst, "_collect_handoff_context", lambda _log=None: None)
    monkeypatch.setattr(inst, "_collect_dashboard_others", lambda: None)
    monkeypatch.setattr(bootstrap_card, "_build_command_card_markdown",
                        lambda _home, _task_name, *, environment=None: "")
    return inst


def test_bootstrap_shows_unset_repos_commands_and_the_same_slot_text(split, tmp_path, monkeypatch, capsys):
    _verify(split, "lib", "none")
    _verify(split, "work/app_1", f"command: {_exit(1)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 1
    capsys.readouterr()
    _forbid_execution(monkeypatch)
    assert _bootstrap(split, tmp_path, monkeypatch).run(task=TASK) == 0
    out = capsys.readouterr().out
    red_text = f"`{_exit(1)}` (출처: 슬롯) red (rc=1) @ {_head8(split.slot)}"
    section = out[out.index("### 검증 (실행하지 않음 · 최근 기록)"):out.index("### log/current.md 마지막 entry")]
    assert ("- 저장소 app: 정하지 않음. 정하는 명령: `pm-config verify app none` 또는 "
            '`pm-config verify app "command: <명령>"`') in section
    assert "저장소 lib" not in section
    assert f"- work/app_1: {red_text}" in section
    assert "- work/lib_1: 없음 (출처: 저장소)" in section
    assert "- 검증 방법을 정하지 않은 저장소: app — 저장소를 보고 후보를 제안해 사용자와 정한다." in out
    assert "회귀:" not in out

    # 핸드오프 인계 기록이 같은 글을 싣는다.
    _forbid_execution(monkeypatch)
    inst = _handoff(split, tmp_path)
    assert inst.run(TASK, user_ack=TASK) == 0
    assert _verify_lines(inst._log_file) == [
        f"- 검증: work/app_1 {red_text}; work/lib_1 없음 (출처: 저장소)"]


def test_bootstrap_json_has_verify_and_no_pytest_key(split, tmp_path, monkeypatch, capsys):
    _verify(split, "work/app_1", f"command: {_exit(0)}")
    assert _run_regression(split, "--cwd", str(split.slot)) == 0
    capsys.readouterr()
    _forbid_execution(monkeypatch)
    assert _bootstrap(split, tmp_path, monkeypatch).run(task=TASK, output_json=True) == 0
    data = json.loads(capsys.readouterr().out)
    assert "pytest" not in data
    assert data["verify"] == {"unset_repos": ["app", "lib"], "slots": [
        {"slot": "work/app_1", "repo": "app", "value": f"command: {_exit(0)}", "source": "slot",
         "record": {"state": "green", "rc": 0, "reason": None}},
        {"slot": "work/lib_1", "repo": "lib", "value": None, "source": None, "record": None},
    ]}


def test_bootstrap_skips_areas_rows_without_repo_name(split, tmp_path, monkeypatch):
    """repo 칸이 빈 areas.md 행은 정하지 않은 저장소가 아니다 — 이름 없는 줄·정하는 명령을 내지 않는다."""
    areas = split.root / ".project_manager" / "areas.md"
    areas.write_text(areas.read_text(encoding="utf-8") + "|  |  |  |  | me |  |  |  |  |\n", encoding="utf-8")
    inst = bootstrap_cli.PmBootstrap(split.home, run_board_fn=lambda _args: (0, ""),
                                     run_git_fn=lambda _args: (0, ""), log_file=tmp_path / "current.md")
    assert inst._collect_verify([])["unset_repos"] == ["app", "lib"]


def test_bootstrap_stored_repo_notation_error_stops(split, tmp_path, monkeypatch, capsys):
    _areas(split.root, lib_verify="user")
    _forbid_execution(monkeypatch)
    assert _bootstrap(split, tmp_path, monkeypatch).run(task=TASK) == 1
    captured = capsys.readouterr()
    assert "[중단] lib 의 저장소 값 'user'" in captured.err
    assert "### 검증" not in captured.out


def test_bootstrap_rejects_the_removed_option():
    with pytest.raises(SystemExit) as exc:
        bootstrap_cli.build_parser().parse_args(["--task", TASK, "--with-pytest"])
    assert exc.value.code == 2


def test_forbid_execution_refuses_the_verify_command_itself(monkeypatch):
    """대역이 시험의 검증 명령을 셸로 바로 띄우는 것도 막는다 — 실행 0회 단언의 빈 자리가 없다."""
    _forbid_execution(monkeypatch)
    with pytest.raises(AssertionError, match="검증 명령 직접 실행"):
        subprocess.run(_exit(0), shell=True)


# ── 지운 이름 ──────────────────────────────────────────────────────────────


@pytest.mark.parametrize("module,name", [
    (handoff_text, "parse_pytest_summary"), (handoff_text, "is_pytest_green"),
    (handoff_text, "_check_is_pytest"), (handoff_text, "_check_label"),
    (handoff_text, "_regression_is_green"), (handoff_text, "_DEFAULT_CHECK_LABEL"),
    (handoff_text, "_PYTEST_CHECK_TOKEN"), (pytest_report, "_pytest_summary_tail"),
    (bootstrap_rules, "parse_pytest_counts"),
    (handoff.PmHandoff, "_default_run_pytest"), (handoff.PmHandoff, "_run_task_regressions"),
    (handoff.PmHandoff, "_slot_worktree_missing"), (handoff.PmHandoff, "_run_regression_for_slot"),
    (bootstrap_cli.PmBootstrap, "_default_run_pytest"), (bootstrap_cli.PmBootstrap, "_collect_pytest"),
    (bootstrap_cli.PmBootstrap, "_collect_pytest_for_scope"),
])
def test_removed_names_are_gone(module, name):
    assert not hasattr(module, name)


def test_removed_parameters_are_gone():
    assert "run_pytest_fn" not in inspect.signature(handoff.PmHandoff).parameters
    assert "venv_python" not in inspect.signature(handoff.PmHandoff).parameters
    assert "skip_pytest" not in inspect.signature(handoff.PmHandoff.run).parameters
    assert "run_pytest_fn" not in inspect.signature(bootstrap_cli.PmBootstrap).parameters
    assert "with_pytest" not in inspect.signature(bootstrap_cli.PmBootstrap.run).parameters
    assert "verify_line" in inspect.signature(handoff_log._commit_handoff_log_change).parameters
