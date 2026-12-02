"""회귀 기록 `board.py regression run`·`check` — 대상 트리의 검증 값 적용과 기록 판정 (T-1070 · ADR-0110).

run 은 대상 트리의 적용 검증 값(`verification.tree_target` 다음 `verification.resolve`)이 명령 실행일 때만
그 명령을 실행하고 rc 로 green·red 를 기록한다. check 는 명령을 실행하지 않고 같은 트리·HEAD·명령의
green 기록인지만 본다. 기록 키는 head·status·rc·conf_anchor·command·ts(작업공간 기록은 session 추가)다.
선언 플랫폼 칸 실행기·pytest 요약행 공용 파서·pre-push 훅 버전 판정도 이 파일이 다룬다.

**hermetic 필수**: board.py 의 경로 전역(`REPO`)은 import 시점에 실 repo 절대경로로 굳는다 — tmp
프로젝트로 monkeypatch 재지정해 실 루트의 기록을 읽거나 쓰지 않는다. 검증 명령은 실기동하지 않는다 —
실행 지점(`verification.run`)을 rc 주입 대역(`_install_core`)으로 갈아끼운다.
"""
from __future__ import annotations

from pm_engine.infra import pm_paths

import argparse
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from _textio import utf8_child_env
from _engine_tree import engine_python_files
from pm_engine.cli import regression_cmd
from pm_engine.domain import ticket_rules
from pm_engine.infra import git, pm_paths, pre_push_hook, python_env, regression_store, review_rounds, ticket_store
from pm_engine.app import areas_lint, areas_registry, regression, verification

from pm_engine.infra import lease_store
from pm_engine.infra import ticket_store
from pm_engine.cli import board_lint
from pm_engine.infra import fs

requires_git = pytest.mark.skipif(
    shutil.which("git") is None,
    reason="git 바이너리 부재 — 권위 해소(rev-parse) 케이스 skip.",
)

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"


def _load_board():
    """board.py 를 (패키지 아님) importlib 로 경로 로드 — test_board_multipm 과 동일."""
    spec = importlib.util.spec_from_file_location("board_regression", TOOLS / "board.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod



@pytest.fixture
def board(tmp_path, monkeypatch):
    """회귀 경로를 hermetic 하게 만든 board — 기록/슬롯 대여 기록/HEAD 를 tmp·fake 로 격리.

    대상 트리(PM 홈 `proj`)는 임베드 형상이다 — `areas.md` 자기 행의 git 칸이 홈 절대경로이고 verify
    칸이 `command: core-full`(`CORE_CMD`)이다. git 좌표 판정(`areas_registry.self_repo_git`)은 홈
    절대경로로 고정하고, 검증 명령 실행(`verification.run`)은 `_install_core` 대역으로 바꾼다(자식 실기동 0).
    LEASES_FILE 은 기본 부재(leased 0)이고 순회 시험만 슬롯 대여 기록을 직접 심는다.
    """
    proj = tmp_path / "proj"
    pm = proj / ".project_manager"
    local = pm / ".local"
    local.mkdir(parents=True, exist_ok=True)
    (proj / "tests").mkdir(parents=True, exist_ok=True)
    _write_areas(proj, {"proj": (str(proj), f"command: {CORE_CMD}")})
    mod = _load_board()
    overrides = {'REPO': proj}
    for name, val in overrides.items():
        monkeypatch.setattr(mod, name, val)
    monkeypatch.setattr(areas_registry, "self_repo_git", lambda home: str(home.root))
    monkeypatch.setattr(git, "_git_head", lambda _home: "deadbeef01234567")
    monkeypatch.setattr(git, "_git_head_at", lambda _cwd: "deadbeef01234567")
    monkeypatch.setattr(lease_store, "_git_config_email", lambda _home: None)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    mod._proj = proj
    return mod



@pytest.fixture
def actual_git_board(tmp_path, monkeypatch):
    """PM 홈과 분리된 실제 Git target(대여 행이 있는 슬롯 `work/app_1`)으로 단일 기록 좌표를 검증한다."""
    home = tmp_path / "pm-home"
    local = home / ".project_manager" / ".local"
    local.mkdir(parents=True)
    target = home / "work" / "app_1"
    (target / "tests").mkdir(parents=True)
    (target / "tests" / "test_sample.py").write_text(
        "def test_sample():\n    assert True\n", encoding="utf-8")
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=target, check=True)
    subprocess.run(["git", "add", "-A"], cwd=target, check=True)
    git_env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
        "GIT_COMMITTER_NAME": "test", "GIT_COMMITTER_EMAIL": "test@example.invalid",
    }
    subprocess.run(["git", "commit", "-qm", "initial"], cwd=target,
                   env=git_env, check=True)
    _write_areas(home, {"app": ("https://example.invalid/me/app.git", f"command: {CORE_CMD}")})
    _write_lease_rows(home, [{"slot": "work/app_1", "repo": "app", "session": "t1", "state": "leased"}])

    mod = _load_board()
    for name, value in {'REPO': home}.items():
        monkeypatch.setattr(mod, name, value)
    monkeypatch.setattr(pre_push_hook, "_stale_pre_push_hook_refusal", lambda _home: None)
    monkeypatch.setattr(verification, "run", lambda _home, _tree, _command: 0)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    return mod, target, git_env


def _patch_atomic_replace(monkeypatch, module, fake):
    """엔진이 원자 교체에 **실제로 부르는** 함수(`file_lock.atomic_replace`)를 대역으로 바꾼다.

    `os.replace` 는 그 함수의 POSIX 분기 구현 세부다 — Windows 분기는 Win32 rename 이라
    `os.replace` 에 건 주입을 지나지 않는다. 관측 지점이 엔진의 호출 지점과 같아야 두 OS 에서
    같은 성질이 고정된다. 엔진 패키지가 쓰는 교체 지점 모듈(`pm_engine.infra.fs`)에 건다.
    반환값은 교체 지점 모듈 — 실패 주입이 Windows 분기와 같은 예외 클래스
    (`AtomicReplaceError`·`OSError` 서브클래스)를 쓸 수 있다.
    """
    override = fs
    monkeypatch.setattr(override, "atomic_replace", fake)
    return override



CORE_CMD = "core-full"
_AREAS_HEADER = ("| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
                 "|---|---|---|---|---|---|---|---|\n")
_CORE_RECORD_KEYS = {"head", "status", "rc", "conf_anchor", "command", "ts"}


def _write_areas(root: Path, rows: dict) -> None:
    """`{repo: (git, verify)}` 로 8열 areas.md 를 쓴다."""
    body = "".join(f"| {repo} |  | {git_cell} | {verify or ''} | me | main |  | me |\n"
                   for repo, (git_cell, verify) in rows.items())
    (root / ".project_manager" / "areas.md").write_text(_AREAS_HEADER + body, encoding="utf-8")


def _write_lease_rows(root: Path, rows: list) -> None:
    """대여 기록 행을 그대로 쓴다(검증 값은 행의 `verify`)."""
    leases = root / ".project_manager" / ".local" / "worktree-leases.json"
    leases.parent.mkdir(parents=True, exist_ok=True)
    full = [{"started": "2026-11-23T00:00:00+00:00", "role": "work", **row} if isinstance(row, dict) else row
            for row in rows]
    leases.write_text(json.dumps({"leases": full, "tasks": []}), encoding="utf-8")


class _CoreRun:
    """`verification.run` 대역 — 호출(트리·명령)을 기록하고 rc 를 돌려준다(명령별·트리별 rc 가능)."""

    def __init__(self, rc: int = 0, by_command: dict | None = None, on_call=None):
        self.rc = rc
        self.by_command = by_command or {}
        self.on_call = on_call
        self.calls: list[tuple[str, str]] = []

    def __call__(self, _home, tree, command):
        self.calls.append((str(tree), command))
        if self.on_call is not None:
            self.on_call(str(tree), command)
        return self.by_command.get(command, self.rc)


def _install_core(monkeypatch, rc: int = 0, **kwargs) -> _CoreRun:
    """검증 명령 실행 지점(`verification.run`)을 대역으로 덮는다.

    가짜 `.git` 폴더 고정값의 git 설정 조회가 상위 저장소로 새지 않게 `_git_config_get` 도 막는다.
    """
    monkeypatch.setattr(git, "_git_config_get", lambda cwd, key: None)
    fake = _CoreRun(rc, **kwargs)
    monkeypatch.setattr(verification, "run", fake)
    return fake


def _run_args(**over):
    base = dict(action="run", cwd=None, task=None)
    base.update(over)
    return argparse.Namespace(**base)


def _check_args(**over):
    return _run_args(action="check", **over)


def _core_record(board, **over) -> dict:
    record = {"head": "deadbeef01234567", "status": "pass", "rc": 0,
              "conf_anchor": str(board.REPO), "command": CORE_CMD,
              "ts": "2026-08-07T00:00:00+00:00"}
    record.update(over)
    return record


def _write_core(board, **over) -> None:
    pm_paths.home_at(board.REPO).local_dir.mkdir(parents=True, exist_ok=True)
    pm_paths.regression_flag(pm_paths.home_at(board.REPO)).write_text(
        json.dumps(_core_record(board, **over)), encoding="utf-8")


def _flag(board) -> dict:
    return json.loads(pm_paths.regression_flag(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8"))


def _set_platforms(board, declaration="windows", **commands) -> None:
    lines = [f"qa.platforms={declaration}"]
    lines.extend(f"test.{name}.cmd={command}" for name, command in commands.items())
    pm_paths.home_at(board.REPO).local_conf.parent.mkdir(parents=True, exist_ok=True)
    pm_paths.home_at(board.REPO).local_conf.write_text("\n".join(lines) + "\n", encoding="utf-8")


def _marker(platform: str, head: str, collected=3, status="pass") -> str:
    return "PM_QA_RESULT_V1=" + json.dumps({
        "platform": platform, "head": head, "status": status, "collected": collected,
    }, separators=(",", ":")) + "\n"


def _duplicate_marker(key: str) -> str:
    good = {
        "platform": "windows", "head": "deadbeef01234567",
        "status": "pass", "collected": 3,
    }
    bad = {
        "platform": "other", "head": "stale-head",
        "status": "fail", "collected": 0,
    }
    members = []
    for name, value in good.items():
        if name == key:
            members.append(f"{json.dumps(name)}:{json.dumps(bad[name])}")
        members.append(f"{json.dumps(name)}:{json.dumps(value)}")
    return "PM_QA_RESULT_V1={" + ",".join(members) + "}\n"


# ════════════════════════════════════════════════════════════════════════

def _measure_declared_platforms(board):
    """core 기록 뒤 플랫폼 칸 실행기(`_run_platform_cells`)의 marker/aggregate oracle 을 직접 검증한다."""
    regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args())
    flag = pm_paths.regression_flag(pm_paths.home_at(board.REPO))
    core = json.loads(flag.read_text(encoding="utf-8"))
    commands = regression._platform_test_commands(pm_paths.home_at(board.REPO), str(board.REPO))
    env = {**os.environ, "PYTHONUTF8": "1", "PYTHONIOENCODING": "utf-8"}
    cells, passed, platform_rc = regression._run_platform_cells(
        commands, str(board.REPO), core["head"], env,
        core_passed=regression._core_record_green(core),
        head_after_core=git._git_head_at(str(board.REPO)))
    aggregate = {key: value for key, value in core.items() if key != "command"}
    aggregate.update(platforms=cells, status="pass" if passed else "fail",
                     rc=core["rc"] if core["rc"] != 0 else platform_rc)
    flag.write_text(json.dumps(aggregate), encoding="utf-8")
    return 0 if passed else 1


# T-0875 — declared platform FULL matrix
# ════════════════════════════════════════════════════════════════════════



def test_no_platform_core_keeps_one_child_and_the_flat_record_shape(
        board, monkeypatch):
    fake = _install_core(monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert fake.calls == [(str(board.REPO), CORE_CMD)]
    assert set(_flag(board)) == _CORE_RECORD_KEYS



def test_declared_platforms_run_after_core_in_order_with_exact_env_and_record(
        board, monkeypatch, capsys):
    _set_platforms(board, declaration="linux-arm,windows",
                   **{"linux-arm": "run-arm", "windows": "run-windows"})
    head = "deadbeef01234567"
    calls = []

    def run(cmd, cwd, env):
        calls.append((cmd, dict(env)))
        if cmd == "run-arm":
            return 0, _marker("linux-arm", head), ""
        return 0, _marker("windows", head), ""

    core = _install_core(monkeypatch)
    monkeypatch.setattr(regression, "_run_regression_cmd", run)
    assert _measure_declared_platforms(board) == 0
    assert core.calls == [(str(board.REPO), CORE_CMD)]
    assert [call[0] for call in calls] == ["run-arm", "run-windows"]
    assert [(call[1]["PM_QA_PLATFORM"], call[1]["PM_QA_EXPECTED_HEAD"])
            for call in calls] == [("linux-arm", head), ("windows", head)]
    evidence = _flag(board)
    assert set(evidence) == {"head", "status", "rc", "conf_anchor", "ts", "platforms"}
    assert [cell["name"] for cell in evidence["platforms"]] == ["linux-arm", "windows"]
    assert evidence["status"] == "pass"
    out = capsys.readouterr().out
    assert "regression platform[linux-arm]: pass · collected 3 · HEAD deadbeef" in out
    assert "regression platform[windows]: pass · collected 3 · HEAD deadbeef" in out
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



def test_platform_record_validator_owns_top_level_status_check(board):
    """공용 validator 자체가 status=fail을 거부한다 — 호출부 선행순서에 기대지 않는다."""
    _set_platforms(board, windows="run-windows")
    commands = regression._platform_test_commands(pm_paths.home_at(board.REPO), str(board.REPO))
    record = {
        "head": "deadbeef01234567", "status": "fail", "rc": 0,
        "conf_anchor": str(board.REPO.resolve()),
        "ts": "2026-08-29T00:00:00+00:00",
        "platforms": [{
            "name": "windows", "command": "run-windows",
            "head": "deadbeef01234567", "status": "pass", "rc": 0,
            "collected": 3, "ts": "2026-08-29T00:00:00+00:00",
        }],
    }

    assert regression._platform_record_problem(
        record, str(board.REPO.resolve()), "deadbeef01234567", commands,
    ) == "aggregate status mismatch"


def _platform_live_record(board, **extra) -> dict:
    """플랫폼 선언 릴리즈의 통과 기록 한 건 — 키는 `_PLATFORM_LIVE_TEST_KEYS` 그대로(`n` 없음)."""
    record = {
        "head": "deadbeef01234567", "status": "pass", "rc": 0,
        "conf_anchor": str(board.REPO.resolve()),
        "ts": "2026-08-29T00:00:00+00:00",
        "platforms": [{
            "name": "windows", "command": "run-windows",
            "head": "deadbeef01234567", "status": "pass", "rc": 0,
            "collected": 3, "ts": "2026-08-29T00:00:00+00:00",
        }],
    }
    record.update(extra)
    return record


def test_platform_live_test_record_has_no_run_count(board):
    """라이브 시험 기록은 실행 수(`n`)를 갖지 않는다 — 엔진은 설정된 명령의 rc 만 본다."""
    assert "n" not in regression._PLATFORM_LIVE_TEST_KEYS
    _set_platforms(board, windows="run-windows")
    commands = regression._platform_test_commands(pm_paths.home_at(board.REPO), str(board.REPO))

    assert regression._platform_record_problem(
        _platform_live_record(board), str(board.REPO.resolve()), "deadbeef01234567", commands,
    ) is None


def test_platform_live_test_record_from_the_old_engine_must_be_measured_again(board):
    """옛 엔진이 쓴 `n` 있는 기록은 읽어 주지 않는다 — 키가 달라 다시 재라고 막는다."""
    _set_platforms(board, windows="run-windows")
    commands = regression._platform_test_commands(pm_paths.home_at(board.REPO), str(board.REPO))

    assert regression._platform_record_problem(
        _platform_live_record(board, n=22), str(board.REPO.resolve()), "deadbeef01234567", commands,
    ) == "aggregate schema mismatch"



@pytest.mark.parametrize("core_rc", (1, 3))
def test_platform_core_red_preserves_core_reason_in_run_and_check(
        board, monkeypatch, capsys, core_rc):
    _set_platforms(board, windows="run-windows")
    platform = []
    monkeypatch.setattr(regression, "_run_regression_cmd", lambda cmd, cwd, env: platform.append(cmd))
    core = _install_core(monkeypatch, rc=core_rc)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1
    assert len(core.calls) == 1 and platform == []
    assert _flag(board)["rc"] == core_rc

    capsys.readouterr()
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    err = capsys.readouterr().err
    assert "regression: RED" in err and f"rc={core_rc}" in err
    assert "stale" not in err



@pytest.mark.parametrize("platform_result", (
    (0, "wrapper ok\n"),
    (0, _marker("windows", "deadbeef01234567") * 2),
    (0, _marker("windows", "different-head")),
    (0, _marker("other", "deadbeef01234567")),
    (0, _marker("windows", "deadbeef01234567", collected=0)),
    (0, _marker("windows", "deadbeef01234567", status="fail")),
    (7, _marker("windows", "deadbeef01234567")),
))
def test_any_platform_result_defect_turns_the_aggregate_red(
        board, monkeypatch, platform_result):
    _set_platforms(board, windows="run-windows")
    _install_core(monkeypatch)
    monkeypatch.setattr(regression, "_run_regression_cmd",
                        lambda cmd, cwd, env: (platform_result[0], platform_result[1], ""))
    assert _measure_declared_platforms(board) == 1
    evidence = _flag(board)
    assert evidence["status"] == "fail"
    assert evidence["platforms"][0]["status"] == "fail"
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



@pytest.mark.parametrize("duplicate_key", ("platform", "head", "status", "collected"))
def test_duplicate_platform_marker_member_is_invalid_for_run_and_check(
        board, monkeypatch, duplicate_key):
    _set_platforms(board, windows="run-windows")
    _install_core(monkeypatch)
    monkeypatch.setattr(regression, "_run_regression_cmd",
                        lambda cmd, cwd, env: (0, _duplicate_marker(duplicate_key), ""))
    assert _measure_declared_platforms(board) == 1
    assert _flag(board)["platforms"][0]["rc"] == "invalid-result"
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



@pytest.mark.parametrize("damage", (
    "rc", "rc-bool", "timestamp", "schema", "old-key", "command", "anchor",
))
def test_check_rejects_a_damaged_core_record(board, monkeypatch, damage):
    _install_core(monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 0
    evidence = _flag(board)
    if damage == "rc":
        evidence["rc"] = 7
    elif damage == "rc-bool":
        evidence["rc"] = False
    elif damage == "timestamp":
        evidence["ts"] = ""
    elif damage == "schema":
        evidence["unexpected"] = "member"
    elif damage == "old-key":
        evidence["collected"] = 3
    elif damage == "command":
        evidence["command"] = "other"
    else:
        evidence["conf_anchor"] = "relative"
    pm_paths.regression_flag(pm_paths.home_at(board.REPO)).write_text(json.dumps(evidence), encoding="utf-8")

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



def test_core_red_skips_every_declared_platform_and_records_not_run(board, monkeypatch):
    _set_platforms(board, declaration="linux,windows", linux="run-linux", windows="run-windows")
    platform = []
    monkeypatch.setattr(regression, "_run_regression_cmd", lambda cmd, cwd, env: platform.append(cmd))
    core = _install_core(monkeypatch, rc=1)
    assert _measure_declared_platforms(board) == 1
    assert len(core.calls) == 1 and platform == []
    evidence = _flag(board)
    assert [cell["status"] for cell in evidence["platforms"]] == ["not-run", "not-run"]
    assert evidence["status"] == "fail"



def test_head_drift_during_the_core_run_is_red(board, monkeypatch):
    heads = iter(("deadbeef01234567", "moved-head"))
    monkeypatch.setattr(git, "_git_head_at", lambda _cwd: next(heads))
    core = _install_core(monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1
    assert len(core.calls) == 1
    assert _flag(board)["head"] == "deadbeef01234567"
    assert _flag(board)["rc"] == "head-drift"
    assert "platforms" not in _flag(board)


def test_platform_declaration_preflight_is_fail_closed_before_core(board, monkeypatch):
    _set_platforms(board, declaration="windows")
    called = False

    def forbidden(*_args):
        nonlocal called
        called = True
        raise AssertionError("core must not run")

    monkeypatch.setattr(regression, "_run_regression_cmd", forbidden)
    with pytest.raises(regression.PlatformConfigError):
        regression._platform_test_commands(pm_paths.home_at(board.REPO), str(board.REPO))
    assert not called
    assert not pm_paths.regression_flag(pm_paths.home_at(board.REPO)).exists()



def test_check_rejects_old_record_and_command_drift(board, monkeypatch, capsys):
    _write_core(board, scope="full", collected=3, previous_collected=None)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    assert "기록 형식이 다르다(옛 기록)" in capsys.readouterr().err

    _install_core(monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 0
    _write_areas(board.REPO, {"proj": (str(board.REPO), "command: changed-core")})
    capsys.readouterr()
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    assert "검증 명령이 바뀌었다" in capsys.readouterr().err


# ════════════════════════════════════════════════════════════════════════
# T-0872 — single FULL 실행 cwd/HEAD/conf 대상 저장소 좌표 일치
# ════════════════════════════════════════════════════════════════════════



@requires_git
def test_single_run_records_target_cwd_head_and_anchor(actual_git_board):
    board, target, _git_env = actual_git_board
    target_head = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=target, check=True,
        capture_output=True, text=True, encoding="utf-8",
    ).stdout.strip()

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args(cwd=str(target))) == 0

    evidence = _flag(board)
    assert evidence["head"] == target_head
    assert evidence["conf_anchor"] == str(target.resolve())
    assert evidence["command"] == CORE_CMD



@requires_git
def test_single_check_turns_stale_when_recorded_target_head_changes(
        actual_git_board, capsys):
    board, target, git_env = actual_git_board
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args(cwd=str(target))) == 0
    first_head = _flag(board)["head"]
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args(cwd=str(target))) == 0
    (target / "second.txt").write_text("second\n", encoding="utf-8")
    subprocess.run(["git", "add", "second.txt"], cwd=target, check=True)
    subprocess.run(["git", "commit", "-qm", "second"], cwd=target,
                   env=git_env, check=True)

    capsys.readouterr()
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args(cwd=str(target))) == 1
    assert first_head != git._git_head_at(str(target))
    assert "stale" in capsys.readouterr().err



@requires_git
@pytest.mark.parametrize("target_repo_kind", ["empty", "relative", "removed", "non-git", "other-slot"])
def test_single_check_fails_closed_for_a_record_of_another_tree(
        actual_git_board, tmp_path, target_repo_kind, capsys):
    board, target, _git_env = actual_git_board
    target_head = git._git_head_at(str(target))
    anchor = {
        "empty": "", "relative": "relative/target", "removed": str(tmp_path / "removed"),
        "non-git": str(tmp_path), "other-slot": str(board.REPO / "work" / "app_2"),
    }[target_repo_kind]
    _write_core(board, head=target_head, conf_anchor=anchor)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args(cwd=str(target))) == 1
    assert "stale(다른 트리의 기록)" in capsys.readouterr().err


# ════════════════════════════════════════════════════════════════════════
# ② core 실행 — rc 만 본다(rc 0 만 green) · 기록은 대상 트리 절대경로
# ════════════════════════════════════════════════════════════════════════

def test_run_real_red_keeps_its_rc(board, monkeypatch):
    """실 red(rc≠0)의 기록 rc 는 그 rc 그대로다."""
    _install_core(monkeypatch, rc=1)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1
    data = _flag(board)
    assert data["status"] == "fail"
    assert data["rc"] == 1


def test_recorded_anchor_is_absolute(board, monkeypatch):
    """상대 `--cwd` 도 절대경로로 정규화해 실행·기록한다 — 이후 해소가 프로세스 cwd 에 안 흔들린다."""
    _write_lease_rows(board.REPO, [{"slot": "work/A_1", "repo": "r", "session": "A_1", "state": "leased",
                                    "verify": "command: core-slot"}])
    (board.REPO / "work" / "A_1").mkdir(parents=True)
    monkeypatch.chdir(board.REPO)
    fake = _install_core(monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args(cwd="work/A_1")) == 0
    assert fake.calls == [(str(board.REPO / "work" / "A_1"), "core-slot")]
    assert _flag(board)["conf_anchor"] == str(board.REPO / "work" / "A_1")


# ════════════════════════════════════════════════════════════════════════
# ③ 플랫폼 칸 러너 tee — 실시간 출력(무출력 대기 근절) + 결과 줄 판독은 stdout 단독
# ════════════════════════════════════════════════════════════════════════


def test_tee_stream_echoes_each_line_and_returns_all(board):
    """tee 는 줄 단위로 즉시 echo 하면서 전체를 모아 돌려준다 (가시성 + 파싱 버퍼 동시)."""
    echoed: list[str] = []
    text = regression._tee_stream(io.StringIO("a\nb\nc\n"), echoed.append)
    assert echoed == ["a\n", "b\n", "c\n"], "줄이 모이고 나서 한꺼번에 나오면 무출력 대기가 남는다"
    assert text == "a\nb\nc\n"


def test_tee_stream_handles_missing_stream(board):
    """스트림 미개방(None)은 빈 문자열 — 러너가 죽지 않는다."""
    assert regression._tee_stream(None, lambda line: None) == ""



def test_run_regression_cmd_with_real_child_splits_streams(board, tmp_path, capsys):
    """실 자식 1개로 플랫폼 칸 러너 연결을 확인한다 — rc·stdout/stderr 분리·교착 없음.

    대역은 스레드 tee 의 실 동작(파이프가 차서 자식이 멈추는 교착)을 증명하지 못한다. pytest 가
    아니라 두 스트림에 쓰고 종료하는 최소 스크립트를 돌린다(하네스 무관·프로덕션 진입점 아님).
    """
    script = tmp_path / "emit.py"
    script.write_text(
        "import sys\n"
        "sys.stdout.write('PM_QA_RESULT_V1={}\\n')\n"
        "sys.stderr.write('노이즈 PM_QA_RESULT_V1={}\\n')\n"
        "sys.exit(3)\n", encoding="utf-8")
    cmd = f'"{sys.executable}" "{script}"'
    rc, out, err = regression._run_regression_cmd(cmd, str(tmp_path), utf8_child_env())
    assert rc == 3
    assert out == "PM_QA_RESULT_V1={}\n"
    assert "노이즈" in err
    assert "노이즈" not in out, "stderr 가 stdout 버퍼로 섞이면 결과 줄 판독이 오염된다"
    streamed = capsys.readouterr()
    assert "PM_QA_RESULT_V1" in streamed.out and "노이즈" in streamed.err   # 실시간 tee.


# ════════════════════════════════════════════════════════════════════════
# ④ M>1 슬롯 순회 — 슬롯마다 자기 적용 값·작업공간 기록 · check 라벨에 상태와 rc
# ════════════════════════════════════════════════════════════════════════


def _write_records(board, *sessions: str, verify: str | None = None) -> None:
    """슬롯 대여 기록에 leased 행을 쓴다 (`slot=work/<session>` · 검증 값은 행의 `verify`)."""
    _write_lease_rows(board.REPO, [
        {"slot": f"work/{s}", "repo": "r", "session": s, "state": "leased",
         **({"verify": verify} if verify is not None else {})}
        for s in sessions])


def _slot_cwd(board, session: str) -> str:
    return str(board.REPO / "work" / session)



@pytest.fixture
def multi_board(board, monkeypatch):
    """board + 2 leased 슬롯(A_1·B_1, 슬롯 값 `command: core-slot`)·슬롯별 HEAD mock — 순회 전제."""
    _write_records(board, "A_1", "B_1", verify="command: core-slot")
    heads = {_slot_cwd(board, "A_1"): "HEAD_A", _slot_cwd(board, "B_1"): "HEAD_B"}
    monkeypatch.setattr(git, "_git_head_at", lambda cwd: heads.get(cwd, "HEAD_?"))
    return board


def _workspace(board, session: str):
    from pm_engine.domain import identity_args
    return identity_args.Workspace(f"work/{session}", "r", session)


def _write_workspace_record(board, session: str, **over) -> None:
    record = {"head": "HEAD_" + session[0], "status": "pass", "rc": 0,
              "conf_anchor": _slot_cwd(board, session), "command": "core-slot",
              "session": session, "ts": "2026-08-25T00:00:00+00:00", **over}
    flag = regression_store._regression_flag_for(
        pm_paths.home_at(board.REPO), session, workspace=f"work/{session}")
    flag.parent.mkdir(parents=True, exist_ok=True)
    flag.write_text(json.dumps(record), encoding="utf-8")



def test_multi_slot_regression_keeps_per_slot_head_override(multi_board, monkeypatch):
    board = multi_board
    home = pm_paths.home_at(board.REPO)
    for session in ("A_1", "B_1"):
        _write_workspace_record(board, session)
    assert regression._regression_slot_state(home, _workspace(board, "A_1"), "core-slot").state == "green"
    assert regression._regression_slot_state(home, _workspace(board, "B_1"), "core-slot").state == "green"
    assert regression._regression_slot_state(home, _workspace(board, "A_1"), "other").state == "stale"

    monkeypatch.setattr(git, "_git_head_at",
                        lambda cwd: "HEAD_A_2" if cwd == _slot_cwd(board, "A_1") else "HEAD_B")
    assert regression._regression_slot_state(home, _workspace(board, "A_1"), "core-slot").state == "stale"
    assert regression._regression_slot_state(home, _workspace(board, "B_1"), "core-slot").state == "green"



def test_multi_check_label_names_rc_and_missing(multi_board, capsys):
    """check 라벨 — red 는 `=red(rc=N)`, 기록 없음은 상태만(`=missing`)."""
    b = multi_board
    _write_workspace_record(b, "A_1", status="fail", rc=3)
    assert regression_cmd.cmd_regression(pm_paths.home_at(b.REPO), _check_args()) == 1
    err = capsys.readouterr().err
    assert "A_1@work/A_1=red(rc=3)" in err
    assert "B_1@work/B_1=missing" in err and "B_1@work/B_1=missing(" not in err



def test_multi_run_skips_green_slots(multi_board, monkeypatch, capsys):
    """같은 트리·HEAD·명령의 green 슬롯은 재실행하지 않는다."""
    b = multi_board
    for session in ("A_1", "B_1"):
        _write_workspace_record(b, session)
    fake = _install_core(monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(b.REPO), _run_args()) == 0
    assert not fake.calls, "green 슬롯을 재실행했다"
    assert "skip 2 · run 0" in capsys.readouterr().out


# ════════════════════════════════════════════════════════════════════════
# ⑥ 요약행 정규식 리터럴 — 도구에 다시 박지 않는다
# ════════════════════════════════════════════════════════════════════════
#
# 첫-매칭 `re.search` 파서가 도구마다 복제돼 캡처 출력의 `N passed`·`N failed` 로그를 요약행으로
# 오판하던 자리다. 엔진은 이제 시험 출력을 읽지 않으므로(회귀·릴리즈 라이브 시험 모두 rc 판정) 이런
# 정규식이 도구에 다시 생기지 않게 막는다.

# 예전에 요약행 정규식을 품었던 도구.
_SHARED_PARSER_CONSUMER_TOOLS = ("board.py", "pm_bootstrap.py", "pm_engine/domain/finish_rules.py", "pm_engine/domain/handoff_text.py")
# 소스에 박힌 outcome 정규식 리터럴(`(\d+) passed`·`\d+ failed` …) 탐지용.
_LOCAL_OUTCOME_REGEX = re.compile(r"\\d\+\)? (?:passed|failed|deselected|skipped|errors?)")


def test_no_consumer_keeps_local_outcome_regex():
    """소비처 소스에 outcome 정규식 리터럴이 남으면 red.

    공용 파서는 종류 이름을 인자로 받아 패턴을 만든다(리터럴 0). 어느 도구든 `\\d+ passed` 류를
    다시 박으면 그 지점이 첫-매칭 오판을 되살리므로 여기서 막는다.
    """
    offenders = [
        name for name in _SHARED_PARSER_CONSUMER_TOOLS
        if _LOCAL_OUTCOME_REGEX.search((TOOLS / name).read_text(encoding="utf-8"))
    ]
    assert not offenders, offenders


# ── 티켓 조회 공용 함수 (T-0603 ④) ──────────────────────────────────────────


def _seed_ticket_file(board, tid: str, *, status: str, slug: str,
                      touches: str = "src/pay.py") -> Path:
    """tmp 보드에 실 티켓 파일을 심는다 (조회는 실 `find_ticket` glob 을 탄다)."""
    path = pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / status / f"{tid}-{slug}.md"
    path.parent.mkdir(parents=True, exist_ok=True)
    declared = f"touches:\n- {touches}" if touches else "touches: []"
    path.write_text(
        f"---\nid: {tid}\ntitle: 픽스처\nstatus: {status}\n{declared}\n---\n\n# 본문\n",
        encoding="utf-8")
    return path


def test_find_ticket_exact_answers_only_for_the_canonical_id(board):
    """공존 픽스처에서 정확-일치 공용 함수는 각 ID 에 그 ID 의 파일만 돌려준다."""
    _seed_ticket_file(board, "T-0036", status="claimed", slug="본래-티켓")
    _seed_ticket_file(board, "T-0036-001", status="open", slug="다른-티켓",
                      touches="src/unrelated.py")

    legacy = ticket_store.find_ticket_exact(pm_paths.home_at(board.REPO), "T-0036")
    prefixed = ticket_store.find_ticket_exact(pm_paths.home_at(board.REPO), "T-0036-001")
    assert legacy is not None and legacy[0] == "claimed"
    assert legacy[1].name.startswith("T-0036-본래")
    assert prefixed is not None and prefixed[0] == "open"
    assert ticket_store.find_ticket_exact(pm_paths.home_at(board.REPO), "T-0036-002") is None      # 없는 ID 는 None


def test_find_ticket_prefers_the_exact_match_over_the_first_glob_hit(board):
    """`find_ticket` 도 정확 일치를 먼저 본다 — 이 조회를 쓰는 모든 소비처가 상속한다."""
    _seed_ticket_file(board, "T-0036", status="done", slug="본래-티켓")
    _seed_ticket_file(board, "T-0036-001", status="open", slug="다른-티켓")

    status, path = ticket_store.find_ticket(pm_paths.home_at(board.REPO), "T-0036")
    assert (status, path.name.startswith("T-0036-본래")) == ("done", True)


def test_find_ticket_still_falls_back_when_no_exact_candidate_exists(board):
    """정확 일치 후보가 없으면 종전 glob 첫 매칭 그대로 — legacy 티켓 조회가 회귀하지 않는다."""
    path = pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0038-fix-123.md"
    path.parent.mkdir(parents=True, exist_ok=True)
    # frontmatter `id:` 부재 + 숫자로 끝나는 slug — 파일명 파서가 `T-0038-fix-123` 으로 읽어
    # canonical 이 `T-0038` 과 어긋나는 legacy 구성(`_canonical_ticket_id` 주석의 그 모호성).
    path.write_text("---\ntitle: 픽스처\nstatus: open\n---\n\n# 본문\n", encoding="utf-8")

    assert ticket_store.find_ticket_exact(pm_paths.home_at(board.REPO), "T-0038") is None
    assert ticket_store.find_ticket(pm_paths.home_at(board.REPO), "T-0038")[1] == path


def test_pre_push_hook_runs_the_engine_judgement(board, monkeypatch):
    """훅의 회귀 줄은 엔진 판정(`regression check --cwd .` → `regression run --cwd .`)이다 — `--final` 없음."""
    # 설치는 자기 `.git` 아래로 해소될 때만 선다(T-0899) — 훅 폴더는 엔진이 만든다.
    (board.REPO / ".git").mkdir(parents=True, exist_ok=True)
    hooks = board.REPO / ".git" / "hooks"
    monkeypatch.setattr(pre_push_hook, "_hooks_dir", lambda _home: hooks)
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    assert pre_push_hook.install_pre_push_hook(pm_paths.home_at(board.REPO)) is True
    text = (hooks / "pre-push").read_text(encoding="utf-8")
    assert "regression run --cwd ." in text
    assert "--final" not in text
    assert text == pre_push_hook.pre_push_hook_body()      # 설치 본문 = drift 대조 본문(단일 진실)


# ── 구형 서명 훅 = 차단 (fail-closed) ───────────────────────────────────────
# 훅 본문은 설치 시점에 고정되므로, 엔진이 통과 조건 명령을 바꿔도 이미 설치된 훅은 옛 명령을 돈다.
# 실측 클래스: `--final` 없는 구버전 훅이 수준을 낮춘 실행의 rc0 을 push 허가로 읽어 FULL 플래그 없이
# push 가 열린다. 통과 조건은 그 훅을 고치지 않고 **막는다** — 안내는 `pm-config init` 이다(갱신·부트스트랩도 다시 쓴다).
#
# 이 군은 옛 자기치유 테스트 군을 **차단 의미로 대체**한 것이다. 케이스 수가 준 만큼 커버리지가
# 준 게 아니라 검증할 대상이 없어졌다: 표시 TTL·일회성 소비·표시 탈취·치유 실패 fail-soft 는
# 전부 "치유 사실을 다음 프로세스에 전달하는" 상태 기계의 케이스였고, 그 기계가 사라졌다. 남은
# 기준은 판정 하나(현재 버전인가)와 그 결론(차단 / 무간섭)뿐이라 여기 케이스도 그 둘만 센다.


def _legacy_hook(py: str = "python3") -> str:
    return board_legacy_body(py)


def board_legacy_body(py: str) -> str:
    """옛 버전 본문은 엔진 registry 가 소유한다 — 테스트가 사본을 두면 registry 가 죽어도 green."""
    mod = _load_board()
    return pre_push_hook._legacy_pre_push_hook_bodies(py)[0]


def _hooked_repo(board, monkeypatch, tmp_path, body: str | None):
    """`.git` 디렉토리를 갖춘 tmp REPO + (선택) 설치된 훅 — 버전 판정 진입 조건 재현.

    훅 경로는 실제 해소 규칙(`REPO/.git/hooks`)을 그대로 태운다 — `_hooks_dir` 를 스텁하면
    "git 호출 없이 해소한다"는 이 판정의 성질이 검증되지 않는다."""
    hooks = board.REPO / ".git" / "hooks"
    hooks.mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    hook = hooks / "pre-push"
    if body is not None:
        hook.write_text(body, encoding="utf-8")
        hook.chmod(0o755)
    return hook


def test_regression_run_refuses_a_legacy_hook(board, monkeypatch, tmp_path, capsys):
    """구버전 훅(`--final` 부재)이면 회귀를 돌리지 않고 rc 1 로 막고 `init` 을 안내한다.

    차단은 **어떤 부작용보다 앞**이다 — pytest 를 돌리지도, 통과 조건 플래그를 쓰지도 않는다
    (기록이 남으면 그게 다음 실행의 green 재사용 입력이 된다)."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    fake = _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1

    assert hook.read_text(encoding="utf-8") == _legacy_hook()   # 고치지 않는다
    assert fake.calls == []                                     # 회귀 미실행
    assert not pm_paths.regression_flag(pm_paths.home_at(board.REPO)).exists()                   # 기록 없음
    err = capsys.readouterr().err
    assert "구버전" in err and "pm-config init" in err and "board.py init" not in err


def test_regression_check_refuses_a_legacy_hook_too(board, monkeypatch, tmp_path, capsys):
    """`check` 진입도 같은 판정을 탄다 — 훅이 부르는 첫 명령이 check 다."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    _write_core(board)                     # green 기록이 있어도 막힌다

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1

    assert hook.read_text(encoding="utf-8") == _legacy_hook()
    assert "pm-config init" in capsys.readouterr().err



def test_the_check_then_run_sequence_stays_blocked(board, monkeypatch, tmp_path, capsys):
    """훅 본문은 `check || run` **2프로세스**다 — 두 단계 모두 차단으로 끝난다."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    fake = _install_core(monkeypatch)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1   # 훅 1단계
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1     # 훅 2단계

    assert hook.read_text(encoding="utf-8") == _legacy_hook()
    assert fake.calls == []
    assert not pm_paths.regression_flag(pm_paths.home_at(board.REPO)).exists()
    err = capsys.readouterr().err
    assert err.count("pm-config init") == 2     # 두 단계 모두 같은 해결 방법을 말한다


def test_an_unknown_pm_hook_body_is_refused_too(board, monkeypatch, tmp_path, capsys):
    """서명은 있는데 **엔진이 모르는 본문**(채택자 커스터마이즈)도 차단이다.

    아는 버전만 골라 다루던 옛 경계는 *덮어쓰기*가 있을 때의 것이었다. 덮지 않는 지금은
    "이 훅이 무엇을 강제하는지 확정할 수 없다"가 곧 차단 사유고, 조용한 통과 경로를 남기지 않는다.
    """
    custom = _legacy_hook() + "python3 scripts/company_policy_check.py || exit 1\n"
    hook = _hooked_repo(board, monkeypatch, tmp_path, custom)
    fake = _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1

    assert hook.read_text(encoding="utf-8") == custom           # 미접촉
    assert fake.calls == []
    err = capsys.readouterr().err
    assert "엔진이 모르는 본문" in err and "pm-config init 을 실행한 뒤 다시 시도하십시오." in err
    assert "board.py init" not in err



def test_a_current_generation_hook_passes_untouched(board, monkeypatch, tmp_path, capsys):
    """현재 버전(`board.py init` 이 방금 설치한 본문)은 무소음 통과다 — 설치↔판정이 닫힌다."""
    hooks = board.REPO / ".git" / "hooks"
    hooks.mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    monkeypatch.setattr(pre_push_hook, "_hooks_dir", lambda _home: hooks)
    assert pre_push_hook.install_pre_push_hook(pm_paths.home_at(board.REPO)) is True
    hook = hooks / "pre-push"
    inode = hook.stat().st_ino
    _install_core(monkeypatch)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0

    assert hook.stat().st_ino == inode                          # 다시 쓰지 않는다
    assert _flag(board)["status"] == "pass"
    out, err = capsys.readouterr()
    assert "구버전" not in err and "구버전" not in out


def test_a_current_hook_with_the_adopters_launcher_passes(board, monkeypatch, tmp_path):
    """채택자의 런처 선택(`py -3.12`)이 버전 판정을 뒤집지 않는다 — 설치된 인터프리터로 대조."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, None)
    hook.write_text(pre_push_hook.pre_push_hook_body("py -3.12"), encoding="utf-8")
    _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) is None


def test_a_foreign_hook_is_not_our_business(board, monkeypatch, tmp_path, capsys):
    """남의 pre-push 훅(pm 서명 없음)은 판정 대상이 아니다 — 차단도 경고도 없다."""
    foreign = "#!/bin/sh\n# someone else's check\nexit 0\n"
    hook = _hooked_repo(board, monkeypatch, tmp_path, foreign)
    _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0

    assert hook.read_text(encoding="utf-8") == foreign
    assert capsys.readouterr().err == ""


def test_a_missing_hook_is_not_our_business(board, monkeypatch, tmp_path):
    """훅 미설치 구성(솔로 legacy·의도적 미설치)은 무영향 — 심지도, 막지도 않는다."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, None)
    _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert not hook.exists()


def test_an_unreadable_hook_is_refused(board, monkeypatch, tmp_path, capsys):
    """훅 파일을 읽지 못하면(OSError) 차단이고, 안내는 파일을 읽을 수 있게 하라는 것이다. 다시 쓸 대상이 아니다.

    판정은 훅을 바이트로 한 번 읽는다 — 주입도 그 공유 읽기 함수에 건다."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    real_read_bytes = fs.read_bytes_shared
    reads = []

    def _denied(target, *args, **kwargs):
        if Path(target) == hook:
            reads.append(target)
            raise PermissionError(13, "Permission denied", str(hook))
        return real_read_bytes(target, *args, **kwargs)

    monkeypatch.setattr(fs, "read_bytes_shared", _denied)
    fake = _install_core(monkeypatch, rc=0)
    home = pm_paths.home_at(board.REPO)

    assert regression_cmd.cmd_regression(home, _run_args()) == 1

    assert fake.calls == []
    expected = pre_push_hook._UNREADABLE_HOOK_REFUSAL.format(
        hook=hook, error=PermissionError(13, "Permission denied", str(hook)))
    err = capsys.readouterr().err
    assert expected in err and expected.endswith("이 파일을 읽을 수 있게 한 뒤 다시 시도하십시오.")
    assert "pm-config init" not in err
    reads.clear()
    assert pre_push_hook.pm_hook_to_rewrite(home) is False
    assert len(reads) == 1


def test_a_current_hook_is_judged_without_calling_git(board, monkeypatch, tmp_path):
    """순수 해소 자리의 훅이 **현행이면** git 을 부르지 않는다 — 회귀 진입에 subprocess 0.

    git 을 부르는 지점(`_hooks_dir_resolution`)과 그 얇은 입구(`_hooks_dir`)를 둘 다 막는다.
    현행이 아닌 훅만 git 의 권위 해소를 한 번 묻는다(아래 전역 hooksPath 절)."""
    def _forbidden(_home):
        raise AssertionError("git 조회 금지")

    monkeypatch.setattr(pre_push_hook, "_hooks_dir", _forbidden)
    monkeypatch.setattr(pre_push_hook, "_hooks_dir_resolution", _forbidden)
    _hooked_repo(board, monkeypatch, tmp_path, pre_push_hook.pre_push_hook_body("python3"))
    home = pm_paths.home_at(board.REPO)
    assert pre_push_hook._stale_pre_push_hook_refusal(home) is None


def test_a_hook_written_with_crlf_is_judged_like_lf(board, monkeypatch, tmp_path):
    """줄 끝만 CRLF 인 훅은 LF 훅과 같게 판정한다 — 현행 본문은 git 을 부르지 않고 통과, 옛 판 본문은 `구버전` 거절."""
    home = pm_paths.home_at(board.REPO)
    rev2 = next(body for body in pre_push_hook._legacy_pre_push_hook_bodies("python3")
                if f"{pre_push_hook._PM_HOOK_REV_PREFIX}2" in body)
    hook = _hooked_repo(board, monkeypatch, tmp_path, None)
    hook.write_bytes(rev2.replace("\n", "\r\n").encode("utf-8"))
    refusal = pre_push_hook._stale_pre_push_hook_refusal(home)
    assert refusal is not None and "구버전" in refusal, refusal

    def _forbidden(_home):
        raise AssertionError("git 조회 금지")

    monkeypatch.setattr(pre_push_hook, "_hooks_dir", _forbidden)
    monkeypatch.setattr(pre_push_hook, "_hooks_dir_resolution", _forbidden)
    hook.write_bytes(pre_push_hook.pre_push_hook_body("python3").replace("\n", "\r\n").encode("utf-8"))
    assert pre_push_hook._stale_pre_push_hook_refusal(home) is None


def test_non_git_trees_are_left_alone(board, monkeypatch):
    """`.git` 없는 트리는 해소 자체가 None — 판정 밖(비-훅 구성을 차단하지 않는다)."""
    monkeypatch.setattr(pre_push_hook, "_hooks_dir",
                        lambda _home: (_ for _ in ()).throw(AssertionError("git 조회 금지")))
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) is None
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) is None


def test_failed_replace_leaves_no_tmp_residue(board, monkeypatch, tmp_path):
    """교체가 실패해도 `pre-push.<pid>.tmp` 를 남기지 않는다 (T-0600 — 실패는 그대로 올린다).

    잔재는 git 이 실행하지 않는 이름이라 무해했지만, 실패마다 훅 디렉토리에 쌓인다.
    """
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    override = fs
    _patch_atomic_replace(
        monkeypatch, board,
        # Windows 분기가 실패에서 내는 클래스 그대로(OSError 서브클래스).
        lambda *a, **k: (_ for _ in ()).throw(override.AtomicReplaceError("교체 실패")),
    )

    with pytest.raises(OSError):
        pre_push_hook._write_hook_atomic(hook, pre_push_hook.pre_push_hook_body("python3"))

    assert not list(hook.parent.glob("pre-push.*.tmp"))
    assert hook.read_text(encoding="utf-8") == _legacy_hook()   # 원본 미변경


def test_failed_chmod_leaves_no_tmp_residue(board, monkeypatch, tmp_path):
    """교체 **앞 단계**(쓰기·chmod) 실패도 tmp 를 남기지 않는다 (T-0603 suggestion).

    정리 범위가 `os.replace` 뿐이면 chmod 가 죽은 실행마다 `pre-push.<pid>.tmp` 가 쌓인다 —
    문서 서술("교체 전 tmp 에 권한을 준다")과 실제 정리 범위가 어긋난 자리다."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    real_chmod = Path.chmod

    def _boom(self, mode, **kwargs):
        if self.name.endswith(".tmp"):
            raise OSError("chmod 실패")
        return real_chmod(self, mode, **kwargs)

    monkeypatch.setattr(Path, "chmod", _boom)

    with pytest.raises(OSError):
        pre_push_hook._write_hook_atomic(hook, pre_push_hook.pre_push_hook_body("python3"))

    assert not list(hook.parent.glob("pre-push.*.tmp"))
    assert hook.read_text(encoding="utf-8") == _legacy_hook()   # 원본 미변경


def test_pure_hooks_dir_follows_a_linked_worktree_to_the_shared_hooks(board, tmp_path):
    """linked worktree(`.git` 파일 + `commondir`)는 **공용** 훅 디렉토리로 해소된다."""
    main_git = tmp_path / "main" / ".git"
    (main_git / "hooks").mkdir(parents=True)
    wt_git = main_git / "worktrees" / "slot1"
    wt_git.mkdir(parents=True)
    (wt_git / "commondir").write_text("../..\n", encoding="utf-8")
    (board.REPO / ".git").write_text(f"gitdir: {wt_git}\n", encoding="utf-8")
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == (main_git / "hooks").resolve()


# ── `core.hooksPath` 값 파싱 ────────────────────────────────────────────────
# 존재-only 감지는 선언이 있기만 하면 판정을 포기했다 — 기본 위치를 가리키는 선언까지 버전 관리
# 밖에 남는다. 값을 순수 파이썬으로 읽어 그 경로를 훅 위치로 쓴다(subprocess 0).
# git 은 섹션·키를 대소문자 무관으로 다루고, 상대 경로는 worktree 루트 기준으로 해소한다.


def _write_git_config(board, text: str) -> None:
    git_dir = board.REPO / ".git"
    (git_dir / "hooks").mkdir(parents=True, exist_ok=True)
    (git_dir / "config").write_text(text, encoding="utf-8")


def test_pure_hooks_dir_parses_a_relative_hooks_path(board):
    """상대 `core.hooksPath` 는 worktree 루트(REPO) 기준으로 해소한다 (프로세스 cwd 아님)."""
    _write_git_config(board, "[core]\n\thooksPath = .githooks\n")
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == (board.REPO / ".githooks").resolve()


def test_pure_hooks_dir_parses_an_absolute_hooks_path(board, tmp_path):
    """절대 `core.hooksPath`(보호훅 구성)는 그 경로 그대로다."""
    elsewhere = tmp_path / "repo-hooks" / "proj"
    elsewhere.mkdir(parents=True)
    _write_git_config(board, f"[core]\n\thooksPath = {elsewhere}\n")
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == elsewhere.resolve()


@pytest.mark.parametrize("text", [
    "[CORE]\n\thooksPath = .githooks\n",          # 섹션 대문자
    "[core]\n\tHOOKSPATH = .githooks\n",          # 키 대문자
    "[Core]\n\tHooksPath=.githooks\n",            # 혼합 + 공백 없음
    '[core]\n\thooksPath = ".githooks"\n',        # 인용값
    "[core]\n\thooksPath = .old\n[core]\n\thooksPath = .githooks\n",   # last-wins
    "# 주석\n[core]\n\t; 세미콜론 주석\n\thooksPath = .githooks\n",
    "[core]\n\thooksPath = .githooks  # 사내 표준\n",                  # 인용 밖 후행 주석
])
def test_hooks_path_key_is_case_insensitive_and_last_wins(board, text):
    """git config 키/섹션은 대소문자 무관이고 마지막 선언이 이긴다."""
    _write_git_config(board, text)
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == (board.REPO / ".githooks").resolve()


@pytest.mark.parametrize("text", [
    "[core]\n\tbare = false\n",                       # 선언 없음
    "[receive]\n\thooksPath = .githooks\n",           # 다른 섹션의 동명 키
    "[core]\n\thooksPathExtra = .githooks\n",         # 다른 키
])
def test_absent_hooks_path_keeps_the_default_location(board, text):
    """`core.hooksPath` 선언이 없으면 기본 `.git/hooks` — 오탐 0."""
    _write_git_config(board, text)
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == (board.REPO / ".git" / "hooks").resolve()


@pytest.mark.parametrize("text", [
    "[include]\n\tpath = ../shared.config\n",
    '[includeIf "gitdir:~/work/"]\n\tpath = ../work.config\n',
    "[core]\n\thooksPath =\n",                        # 빈 값
])
def test_unresolvable_config_leaves_the_check_alone(board, text):
    """include/includeIf·빈 값은 git 없이 확정 불가 — 훅 위치를 모르면 판정 자체가 없다.

    여기서 막으면 **훅을 안 쓰는 구성까지** 회귀가 멈춘다(차단 사유는 '구형 훅이 실재한다'뿐)."""
    _write_git_config(board, text)
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) is None
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) is None


def test_a_hooks_path_at_the_default_location_is_covered(board, monkeypatch, tmp_path):
    """기본 위치를 가리키는 선언도 판정이 커버한다 — 선언 형태가 버전 관리를 끊지 않는다."""
    _write_git_config(board, "[core]\n\thooksPath = .git/hooks\n")
    hook = _hooked_repo(board, monkeypatch, tmp_path, _legacy_hook())
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == (board.REPO / ".git" / "hooks").resolve()
    assert "구버전" in (pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) or "")
    assert hook.read_text(encoding="utf-8") == _legacy_hook()


def test_a_hook_under_a_custom_hooks_path_is_covered(board, monkeypatch, tmp_path):
    """커스텀 위치의 엔진 훅도 판정 대상이다 — 위치 선언이 버전 관리를 끊지 않는다."""
    custom = board.REPO / ".githooks"
    custom.mkdir(parents=True)
    _write_git_config(board, "[core]\n\thooksPath = .githooks\n")
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    hook = custom / "pre-push"
    hook.write_text(_legacy_hook(), encoding="utf-8")
    hook.chmod(0o755)

    assert "구버전" in (pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) or "")
    assert hook.read_text(encoding="utf-8") == _legacy_hook()


# ── repo config 밖 `core.hooksPath` = git 권위 해소 (T-0605 ②) ────────────────
# codex R5 지적: 훅 위치 판정이 **저장소 config 만** 읽어 global/system/worktree 선언을 놓쳤다.
# git 과 설치기는 그 선언을 따르므로 옛 버전 훅은 선언된 경로에서 계속 실행되는데, 판정은
# `.git/hooks` 를 보고 "미설치"로 읽어 버전 차단이 통째로 우회됐다. 순수 해소가 훅을 못 찾은
# 자리에서만 git 에 권위 해소(`rev-parse --git-path hooks`)를 묻는다 — 훅이 이미 순수 위치에
# 있으면 그 파일로 판정하므로 회귀 진입의 subprocess 는 0 이다(위 절).


def _real_git_repo(board, monkeypatch, tmp_path) -> Path:
    """실 git 저장소로 만든 tmp REPO — 권위 해소(`rev-parse`)가 실제로 답하게 한다.

    global/system config 는 격리한다(실행 환경의 사용자 설정이 판정을 흔들지 않게).
    """
    subprocess.run(["git", "init", "-q", "-b", "main", str(board.REPO)],
                   check=True, capture_output=True, text=True,
                   encoding="utf-8", errors="replace")
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(tmp_path / "global.gitconfig"))
    monkeypatch.setenv("GIT_CONFIG_SYSTEM", str(tmp_path / "system.gitconfig"))
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    return board.REPO


def _declare_global_hooks_path(tmp_path: Path, hooks: Path) -> None:
    """global config 에 `core.hooksPath` 를 **git 이 파싱할 수 있는 표기**로 선언한다.

    git config 는 값의 백슬래시를 이스케이프로 읽으므로 Windows 표기(`C:\\Users\\…`)를 그대로
    쓰면 `fatal: bad config line` 으로 **그 repo 의 모든 git 호출이 rc≠0** 이 된다 — 그러면 훅
    위치 해소가 통째로 실패해 아래 판정들이 무엇도 검증하지 못한다(Windows 실측 false-green).
    `as_posix()` 는 두 플랫폼 모두에서 git 이 받는 표기다.
    """
    (tmp_path / "global.gitconfig").write_text(
        f"[core]\n\thooksPath = {hooks.as_posix()}\n", encoding="utf-8")


@requires_git
def test_a_global_hooks_path_is_covered_by_the_authoritative_resolution(
        board, monkeypatch, tmp_path):
    """global `core.hooksPath` 아래의 옛 버전 훅도 차단된다 (재현 → 차단·DoD).

    재현: repo config 에는 선언이 없고 global config 만 hooksPath 를 가리킨다. 순수 해소는
    `.git/hooks`(훅 없음)를 답하므로 판정이 서지 않았다 — git 의 권위 해소가 그 자리를 메운다."""
    _real_git_repo(board, monkeypatch, tmp_path)
    hooks = tmp_path / "company-hooks"
    hooks.mkdir()
    _declare_global_hooks_path(tmp_path, hooks)
    hook = hooks / "pre-push"
    hook.write_text(_legacy_hook(), encoding="utf-8")
    hook.chmod(0o755)

    # 재현 단계 — 순수 해소만 보면 이 훅은 보이지 않는다(우회가 성립하던 자리).
    assert pre_push_hook._pure_hooks_dir(pm_paths.home_at(board.REPO)) == (board.REPO / ".git" / "hooks").resolve()
    assert not (board.REPO / ".git" / "hooks" / "pre-push").exists()
    # 차단 단계 — git 권위 해소가 실제 실행되는 훅을 찾아 버전을 판정한다.
    assert pre_push_hook._hooks_dir_resolution(pm_paths.home_at(board.REPO))[0] == hooks.resolve()
    assert "구버전" in (pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) or "")
    assert hook.read_text(encoding="utf-8") == _legacy_hook()   # 고치지 않는다


@requires_git
def test_a_current_hook_under_a_global_hooks_path_passes(board, monkeypatch, tmp_path):
    """같은 구성의 **현재 버전** 훅은 무소음 통과다 — 위치 확장이 과차단을 만들지 않는다.

    통과(`None`)만 단언하면 **판정이 아예 안 돌아도 같은 값**이라(위치 해소 실패 → 무영향) 가드가
    없는 상태와 구분되지 않는다 — Windows 실측에서 이 테스트가 정확히 그렇게 통과했다. 그래서
    판정이 이 위치를 실제로 봤음을 값으로 확인한다: (1) 권위 해소가 그 훅 디렉토리를 짚고
    (2) 같은 자리의 본문을 옛 버전으로 바꾸면 차단이 선다([[guard-must-cover-its-own-surface]])."""
    _real_git_repo(board, monkeypatch, tmp_path)
    hooks = tmp_path / "company-hooks"
    hooks.mkdir()
    _declare_global_hooks_path(tmp_path, hooks)
    hook = hooks / "pre-push"
    hook.write_text(pre_push_hook.pre_push_hook_body("python3"), encoding="utf-8")

    # 판정이 돌았음의 근거 — 해소가 실패하면 아래 통과는 아무 것도 뜻하지 않는다.
    assert pre_push_hook._hooks_dir_resolution(pm_paths.home_at(board.REPO))[0] == hooks.resolve()
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) is None
    # 같은 자리의 옛 버전 본문은 차단된다 — 통과가 '판정 부재'가 아니라 '현행 판정'임을 가른다.
    hook.write_text(_legacy_hook(), encoding="utf-8")
    assert "구버전" in (pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) or "")


@requires_git
def test_an_unanswerable_git_hooks_query_is_loud_instead_of_silent(
        board, monkeypatch, tmp_path, capsys):
    """git 이 훅 위치를 답하지 못하면 **사유를 남기고** 판정을 생략한다 (침묵 no-op 금지).

    재현(Linux 에서 Windows 표기를 직접 주입): global config 의 `hooksPath` 를 백슬래시 표기로
    적으면 git config 파서가 값의 `\\U` 를 이스케이프로 읽어 파싱에 실패하고, 그 repo 의 **모든**
    git 호출이 rc≠0 이 된다. 종전엔 그 실패가 `None` 으로 삼켜져 훅 버전 판정이 전면 no-op 이
    됐는데도 호출부는 '통과'와 구분할 수 없었다(Windows 실측 false-green 의 뿌리)."""
    _real_git_repo(board, monkeypatch, tmp_path)
    (tmp_path / "global.gitconfig").write_text(
        "[core]\n\thooksPath = C:\\Users\\pm\\company-hooks\n", encoding="utf-8")

    # 재현 단계 — git 이 답을 못 한다(rc≠0). 사유는 침묵 대신 값으로 나온다.
    hooks_dir, reason = pre_push_hook._hooks_dir_resolution(pm_paths.home_at(board.REPO))
    assert hooks_dir is None
    assert reason and "rc=" in reason
    assert pre_push_hook._hooks_dir_resolution(pm_paths.home_at(board.REPO))[0] is None

    # 관측성 확인 — 판정 생략이 사유와 함께 stderr 에 남는다(판정 부재를 통과로 읽지 않게).
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) is None
    err = capsys.readouterr().err
    assert "훅 디렉토리를 해소하지 못해" in err
    assert "rc=" in err


def test_an_uncallable_git_stays_silent_and_keeps_the_pure_verdict(board, monkeypatch, capsys):
    """git 을 **부르지 못하는** 환경은 사유 없이 조용하다 — 훅이 실행되지 않는 구성은 판정 대상 밖.

    `(None, None)` 은 '판정 불능'이 아니라 '판정 대상 없음'이다. 여기까지 시끄러우면 git 없는
    트리의 모든 회귀 실행에 경고가 붙는다."""
    def _no_git(*_args, **_kwargs):
        raise FileNotFoundError("git 없음")

    monkeypatch.setattr(subprocess, "run", _no_git)
    assert pre_push_hook._hooks_dir_resolution(pm_paths.home_at(board.REPO)) == (None, None)
    assert pre_push_hook._hooks_dir(pm_paths.home_at(board.REPO)) is None
    assert pre_push_hook._hooks_dir_resolution(pm_paths.home_at(board.REPO))[0] is None
    assert capsys.readouterr().err == ""


def test_a_failed_git_resolution_keeps_the_pure_verdict(board, monkeypatch, tmp_path):
    """git 호출이 실패해도 판정은 현행 순수 해소 그대로다 (무간섭 아님·대체).

    스텁 대상은 **git 을 부르는 그 지점**(`_hooks_dir_resolution`)이다 — 얇은 wrapper 만 막으면
    실제 호출 경로가 스텁을 지나쳐 이 테스트가 아무 것도 주입하지 못한다."""
    monkeypatch.setattr(pre_push_hook, "_hooks_dir_resolution",
                        lambda _home: (None, "git rev-parse --git-path hooks rc=128: fatal: not a git repository"))
    _write_git_config(board, "[core]\n\thooksPath = .githooks\n")
    custom = board.REPO / ".githooks"
    custom.mkdir(parents=True)
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    (custom / "pre-push").write_text(_legacy_hook(), encoding="utf-8")

    assert "구버전" in (pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) or "")


def test_a_tree_without_git_never_asks_git(board, monkeypatch):
    """`.git` 없는 트리는 권위 해소도 묻지 않는다 — 판정 대상 밖(조상 repo 를 끌어오지 않는다)."""
    def _forbidden(_home):
        raise AssertionError("git 조회 금지")

    monkeypatch.setattr(pre_push_hook, "_hooks_dir", _forbidden)
    monkeypatch.setattr(pre_push_hook, "_hooks_dir_resolution", _forbidden)   # 실 git 호출 지점
    assert pre_push_hook._repo_git_dir(pm_paths.home_at(board.REPO)) is None
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(board.REPO)) is None


# ── touches 정규화 = 리스트[str] 강제 (T-0605 ③) ─────────────────────────────
# `touches` 가 YAML 스칼라 문자열이면 `list(...)` 가 **문자 목록**을 만든다 — 형식이 불명이면 확정
# 실패(None)다.


@pytest.mark.parametrize("raw, expected", [
    (None, []),                                   # 선언 없음
    ([], []),                                     # 빈 목록
    (["src/pay.py", " src/fee.py "], ["src/pay.py", "src/fee.py"]),
    (["src/pay.py", "  "], ["src/pay.py"]),       # 빈 원소는 걷는다
    ("src/pay.py", None),                         # 스칼라 문자열 — 형식 불명
    (["src/pay.py", 3], None),                    # 비문자열 원소 — 형식 불명
    ({"path": "src/pay.py"}, None),               # 매핑 — 형식 불명
])
def test_touches_normalization_forces_a_list_of_strings(board, raw, expected):
    """정규화는 리스트[str] 만 인정하고 그 밖은 None(=확정 실패) 이다."""
    assert ticket_rules._normalized_touches(raw) == expected


# ── 옛 형식 outcome 정렬 = 신기록보다 앞 (T-0605 ⑥) ──────────────────────────
# `sequence` 없는 구기록을 신기록 **뒤**에 두면 업그레이드 후 새 통과가 쌓여도 옛 반려가 영원히
# '최신'이 된다.


def test_a_sequenceless_old_rejection_is_not_the_latest_round(board):
    """순번 없는 구기록 반려 + 순번 있는 신기록 통과 → **최신은 통과**."""
    assert review_rounds._last_round_verdict({"rounds": [
        {"verdict": 1}, {"sequence": 1, "verdict": 0}]}) == 0



def test_a_sequenceless_round_is_still_the_latest_when_alone(board):
    """정상 경로 무변경 — 구기록만 있으면 그 판정이 그대로 최신이다."""
    assert review_rounds._last_round_verdict({"rounds": [{"verdict": 1, "must_fix": 2}]}) == 1


def test_round_order_key_puts_sequenced_rounds_after_legacy_ones(board):
    """공용 정렬 함수 — 순번 없는 기록이 앞, 순번 있는 기록이 순번 순으로 뒤."""
    rounds = [{"sequence": 2}, {"verdict": 1}, {"sequence": 1}]
    ordered = sorted(rounds, key=review_rounds.round_outcome_order_key)
    assert ordered == [{"verdict": 1}, {"sequence": 1}, {"sequence": 2}]


# ════════════════════════════════════════════════════════════════════════
# 훅 호출 순서 — 회귀 통과 조건은 엔진 판정 · lint 통과 조건은 항상 (T-0733 → T-1074)
# ════════════════════════════════════════════════════════════════════════
# 회귀 단위는 push 되는 트리 자신이다. PM 홈을 검증할지는 훅이 시험 폴더(`tests/`)로 가리지 않고
# 엔진 판정(`verification.tree_target`)이 정한다 — 분리 형상 PM 홈은 엔진이 "검증 대상 아님" rc0 을
# 내고, 임베드 형상은 그 저장소의 검증 값으로 판정한다(형상별 실제 엔진 시험은
# `tests/test_pm_home_pre_push_shapes.py`).
#
# 아래 e2e 는 **실 git push** 로 훅의 셸 순서를 태운다 — 훅 본문이 산출물이라 파이썬에서 문자열만
# 대조하면 "git 이 이 스크립트를 어떻게 실행하는가"(cwd·순서·종료코드 전파)가 검증되지 않는다.
# 통과 조건 명령 자리에는 인자를 기록하는 sh 대역을 둔다(실 엔진·실 검증 명령을 돌리지 않는다).

_FAKE_BOARD_SH = """#!/bin/sh
echo "$*" >> "$PM_TEST_CHECK_LOG"
case "$*" in
  regression*) exit ${PM_TEST_RC_REGRESSION:-0} ;;
  *lint*) exit ${PM_TEST_RC_LINT:-0} ;;
esac
exit 0
"""


def _push_env(tmp_path: Path, **extra: str) -> dict:
    """격리된 git 실행 환경 — 실행 환경의 사용자/시스템 config 가 판정을 흔들지 않게 한다."""
    env = utf8_child_env()
    env.update({
        "GIT_CONFIG_GLOBAL": str(tmp_path / "global.gitconfig"),
        "GIT_CONFIG_SYSTEM": str(tmp_path / "system.gitconfig"),
        "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
        "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
        "PM_TEST_CHECK_LOG": str(tmp_path / "check.log"),
    })
    env.update(extra)
    return env


def _git_e2e(args: list[str], cwd: Path, env: dict) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], cwd=str(cwd), env=env, capture_output=True,
                          text=True, encoding="utf-8", errors="replace")


def _pushable_repo(board, monkeypatch, tmp_path, env: dict) -> Path:
    """실 git 저장소 + bare 원격 + **엔진이 설치한** 현행 훅 — push 가 훅을 실제로 돌리는 구성.

    인터프리터를 `sh` 로 설치해 통과 조건 명령 자리의 sh 대역이 그대로 실행되게 한다 — 파이썬 경로·
    엔진 로딩 없이 훅의 셸 순서만 태운다.
    """
    repo = tmp_path / "home"
    tools = repo / ".project_manager" / "tools"
    tools.mkdir(parents=True)
    (tools / "board.py").write_text(_FAKE_BOARD_SH, encoding="utf-8", newline="\n")
    (repo / "README.md").write_text("seed\n", encoding="utf-8")
    bare = tmp_path / "remote.git"
    assert _git_e2e(["init", "-q", "-b", "main", str(repo)], tmp_path, env).returncode == 0
    assert _git_e2e(["init", "-q", "--bare", str(bare)], tmp_path, env).returncode == 0
    assert _git_e2e(["add", "-A"], repo, env).returncode == 0
    assert _git_e2e(["commit", "-qm", "seed"], repo, env).returncode == 0
    assert _git_e2e(["remote", "add", "origin", str(bare)], repo, env).returncode == 0
    # 설치는 엔진 경로 그대로 — 테스트가 본문을 손으로 쓰면 설치기와 본문 사이의 drift 를 못 본다.
    monkeypatch.setattr(board, "REPO", repo)
    monkeypatch.setattr(python_env, "_detect_py", lambda: "sh")
    assert pre_push_hook.install_pre_push_hook(pm_paths.home_at(board.REPO)) is True
    return repo


def _check_calls(tmp_path: Path) -> list[str]:
    """훅이 실제로 부른 통과 조건 명령 목록 (sh 대역이 기록·미호출이면 로그 파일 자체가 없다)."""
    log = tmp_path / "check.log"
    if not log.exists():
        return []
    return [line for line in log.read_text(encoding="utf-8").splitlines() if line]


def _remote_has_main(tmp_path: Path, env: dict) -> bool:
    """원격에 main 이 실제로 도착했는가 — 훅 차단이 push 를 막았는지 값으로 확인."""
    return _git_e2e(["rev-parse", "--verify", "-q", "main"],
                    tmp_path / "remote.git", env).returncode == 0


@requires_git
def test_a_green_engine_judgement_then_lint_lets_the_push_through(
        board, monkeypatch, tmp_path):
    """엔진 판정 check 가 rc0 이면 run 을 부르지 않고 lint 로 넘어가 push 가 통과한다."""
    env = _push_env(tmp_path)
    repo = _pushable_repo(board, monkeypatch, tmp_path, env)

    push = _git_e2e(["push", "-q", "origin", "main"], repo, env)

    assert push.returncode == 0, push.stderr
    assert _check_calls(tmp_path) == ["regression check --cwd .", "lint --blocking"]
    assert _remote_has_main(tmp_path, env)


@requires_git
def test_a_red_engine_judgement_blocks_the_push(board, monkeypatch, tmp_path):
    """엔진 판정이 red 면 push 는 막힌다 — `check` 실패 시 `run --cwd .` 재시도까지, lint 는 돌지 않는다."""
    env = _push_env(tmp_path, PM_TEST_RC_REGRESSION="1")
    repo = _pushable_repo(board, monkeypatch, tmp_path, env)

    push = _git_e2e(["push", "-q", "origin", "main"], repo, env)

    assert push.returncode != 0
    assert _check_calls(tmp_path) == ["regression check --cwd .", "regression run --cwd ."]
    assert not _remote_has_main(tmp_path, env)          # 차단은 원격에 도달하지 않는다


@requires_git
def test_the_lint_check_still_blocks_the_push(board, monkeypatch, tmp_path):
    """엔진 판정이 통과해도 lint 통과 조건은 남는다 — PM 홈 자신의 board/wiki 무결성은 계속 push 를 막는다.

    이 훅이 lint 차단을 강제하는 유일한 상시 호출자다.
    """
    env = _push_env(tmp_path, PM_TEST_RC_LINT="1")
    repo = _pushable_repo(board, monkeypatch, tmp_path, env)

    push = _git_e2e(["push", "-q", "origin", "main"], repo, env)

    assert push.returncode != 0
    assert _check_calls(tmp_path) == ["regression check --cwd .", "lint --blocking"]
    assert not _remote_has_main(tmp_path, env)


# ── 본문 버전 — 현행 rev / 옛 버전 registry ─────────────────────────────────

def test_the_current_body_calls_the_engine_judgement_and_stamps_a_new_rev(board):
    """현행 본문 rev 5 = 엔진 판정 두 줄(check → run) + 항상 도는 lint. 시험 폴더 판정·`--final` 없음."""
    body = pre_push_hook.pre_push_hook_body("python3")
    assert f"{pre_push_hook._PM_HOOK_REV_PREFIX}{pre_push_hook.PM_HOOK_REV}" in body
    assert pre_push_hook.PM_HOOK_REV == 5                      # 본문이 바뀌면 버전도 바뀐다
    assert "[ -d tests ]" not in body and "--final" not in body
    tail = body.split(f"{pre_push_hook._PM_HOOK_REV_PREFIX}5\n", 1)[1]
    assert tail == (
        "python3 .project_manager/tools/board.py regression check --cwd . || \\\n"
        "  python3 .project_manager/tools/board.py regression run --cwd . || exit 1\n"
        "python3 .project_manager/tools/board.py lint --blocking || exit 1\n")


def test_the_previous_generation_is_registered_as_legacy(board):
    """옛 버전(rev 2 · 트리를 안 보고 항상 회귀, rev 3 · lint 차단 플래그가 옛 이름, rev 4 · 시험 폴더로 가리고
    `run --final`)이 옛 본문 목록에 있다 — 정확일치 4 버전."""
    legacy = pre_push_hook._legacy_pre_push_hook_bodies("python3")
    assert len(legacy) == 4
    rev4 = next(b for b in legacy if f"{pre_push_hook._PM_HOOK_REV_PREFIX}4" in b)
    assert "if [ -d tests ]; then" in rev4 and "regression run --final" in rev4
    assert rev4.endswith("python3 .project_manager/tools/board.py lint --blocking || exit 1\n")
    rev3 = next(b for b in legacy if f"{pre_push_hook._PM_HOOK_REV_PREFIX}3" in b)
    assert "if [ -d tests ]; then" in rev3
    assert rev3.endswith("python3 .project_manager/tools/board.py lint --gate || exit 1\n")
    rev2 = next(b for b in legacy if f"{pre_push_hook._PM_HOOK_REV_PREFIX}2" in b)
    assert "if [ -d tests ]" not in rev2                # 가림 없이 항상 회귀를 요구하던 본문
    assert "regression run --final" in rev2
    assert all(b != pre_push_hook.pre_push_hook_body("python3") for b in legacy)


def test_a_rev4_hook_is_refused_with_the_init_prescription(board, monkeypatch, tmp_path, capsys):
    """rev 4 훅이 깔린 트리는 `regression run` 이 실행·기록 없이 rc 1 로 막고 `pm-config init` 을 안내한다."""
    rev4 = next(b for b in pre_push_hook._legacy_pre_push_hook_bodies("python3")
                if f"{pre_push_hook._PM_HOOK_REV_PREFIX}4" in b)
    hook = _hooked_repo(board, monkeypatch, tmp_path, rev4)
    fake = _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1

    assert hook.read_text(encoding="utf-8") == rev4      # 고치지 않는다
    assert fake.calls == []                              # 회귀 미실행
    assert not pm_paths.regression_flag(pm_paths.home_at(board.REPO)).exists()   # 기록 없음
    err = capsys.readouterr().err
    assert "구버전" in err and "pm-config init" in err


def test_the_installed_launcher_survives_the_indented_check_line(board):
    """버전 대조는 **설치된 훅의** 인터프리터로 한다 — 가림 블록 들여쓰기가 그 되읽기를 깨지 않는다.

    되읽기가 깨지면 `py -3.12` 채택자의 현행 훅이 `python3` 본문과 대조돼 상시 옛 버전으로 오판된다.
    """
    body = pre_push_hook.pre_push_hook_body("py -3.12")
    assert pre_push_hook._installed_hook_interpreter(body) == "py -3.12"
    # 되읽은 인터프리터로 조립한 본문이 그 훅과 정확히 같아야 버전 판정이 통과한다.
    assert pre_push_hook.pre_push_hook_body(pre_push_hook._installed_hook_interpreter(body)) == body


def test_a_previous_generation_hook_is_refused_with_the_init_prescription(
        board, monkeypatch, tmp_path, capsys):
    """직전 버전(rev 2) 훅이 깔린 트리는 차단된다 — 안내는 `pm-config init` 이다.

    이것이 이미 배포된 훅의 유일한 교체 경로다(엔진은 남의 훅도, 옛 훅도 손대지 않는다).
    """
    rev2 = next(b for b in pre_push_hook._legacy_pre_push_hook_bodies("python3")
                if f"{pre_push_hook._PM_HOOK_REV_PREFIX}2" in b)
    hook = _hooked_repo(board, monkeypatch, tmp_path, rev2)
    fake = _install_core(monkeypatch, rc=0)

    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1

    assert hook.read_text(encoding="utf-8") == rev2      # 고치지 않는다
    assert fake.calls == []                              # 회귀 미실행
    assert not pm_paths.regression_flag(pm_paths.home_at(board.REPO)).exists()            # 기록 없음
    err = capsys.readouterr().err
    assert "구버전" in err and "pm-config init" in err


# ── 버전 판정은 항상 도는 통과 조건 줄에도 붙는다 (T-0733 R2 · F-010) ──────────
# rev3 부터 `tests/` 없는 트리의 훅은 회귀를 부르지 않는다. 버전 판정의 호출자가 회귀뿐이면
# 그 트리는 다음 버전 교체 안내를 받을 자리가 없다 — lint 줄은 두 구성 모두 항상 돈다.

def test_a_previous_generation_hook_also_blocks_the_lint_check(
        board, monkeypatch, tmp_path, capsys):
    """스위트 없는 트리에서도 옛 버전 훅은 `lint --blocking` 이 같은 해결 방법으로 막는다."""
    rev2 = next(b for b in pre_push_hook._legacy_pre_push_hook_bodies("python3")
                if f"{pre_push_hook._PM_HOOK_REV_PREFIX}2" in b)
    hook = _hooked_repo(board, monkeypatch, tmp_path, rev2)
    shutil.rmtree(board.REPO / "tests")              # 회귀 통과 조건 비대상 트리
    (board.REPO / ".project_manager" / "areas.md").unlink()   # lint 판정 대상(등록부)이 아니다
    # 이 tmp 보드는 init 을 안 돌린 등록 0 구성이라 areas 이관 안내(advisory)가 상시 붙는다 —
    # 이 테스트의 판정 기준(훅 버전)이 아니므로 격리한다.
    monkeypatch.setattr(areas_lint, "lint_areas_repo_unregistered", lambda home: [])

    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=True)) == 1

    assert hook.read_text(encoding="utf-8") == rev2  # 고치지 않는다
    err = capsys.readouterr().err
    assert "구버전" in err and "pm-config init" in err
    # 보고 전용 `lint`(무 `--blocking`)는 차단 명령이 아니다 — 부착은 차단 모드에만.
    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=False)) == 0
    assert "구버전" not in capsys.readouterr().err


def test_the_lint_check_stays_silent_under_a_current_hook(
        board, monkeypatch, tmp_path, capsys):
    """현재 버전 훅에서는 lint 통과 조건이 무소음 통과 — 부착이 과차단을 만들지 않는다."""
    _hooked_repo(board, monkeypatch, tmp_path, pre_push_hook.pre_push_hook_body("python3"))

    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=True)) == 0
    assert "구버전" not in capsys.readouterr().err


# ── 훅 버전 안내는 호출 경로 중립 (T-0733 R3 · F-012) ───────────────────────
# 같은 판정이 `regression`(스위트 있는 트리)과 `lint --blocking`(두 구성)에서 나온다. 접두가 한
# 채널 이름이면 다른 채널의 소비자(pm_bootstrap lint dump)가 자기 산출로 읽다가 파싱에 실패한다.

def test_the_hook_notice_prefix_is_channel_neutral(board):
    """세 안내 문자열 모두 채널 중립 접두를 쓴다 — `regression:` 접두 0."""
    notices = (pre_push_hook._STALE_HOOK_REFUSAL, pre_push_hook._UNREADABLE_HOOK_REFUSAL,
               pre_push_hook._UNRESOLVED_HOOKS_NOTICE)
    for notice in notices:
        assert notice.startswith(pre_push_hook.PM_HOOK_NOTICE_PREFIX)
        assert not notice.startswith("regression:")


def test_the_lint_check_refusal_carries_the_neutral_prefix(
        board, monkeypatch, tmp_path, capsys):
    """`lint --blocking` 으로 나가는 차단 문구도 그 접두다(소비자가 채널 산출로 오독하지 않게)."""
    rev2 = next(b for b in pre_push_hook._legacy_pre_push_hook_bodies("python3")
                if f"{pre_push_hook._PM_HOOK_REV_PREFIX}2" in b)
    _hooked_repo(board, monkeypatch, tmp_path, rev2)

    assert board_lint.cmd_lint(pm_paths.home_at(board.REPO), argparse.Namespace(blocking=True)) == 1

    err = capsys.readouterr().err
    assert err.startswith(pre_push_hook.PM_HOOK_NOTICE_PREFIX)
    assert "regression:" not in err


# ════════════════════════════════════════════════════════════════════════
# ⑦ 하한 폐지의 자취 — 소스에 옛 경로가 남지 않았고 쓰는 자리는 하나다
# ════════════════════════════════════════════════════════════════════════

_TOOL_SOURCES = tuple(engine_python_files(TOOLS))
# 폐지한 하한 기준의 식별자 — 어느 도구에도 남으면 옛 경로가 살아 있는 것이다.
_ABOLISHED_FLOOR_NAMES = (
    "regression.min_collected", "REGRESSION_MIN_COLLECTED_KEY",
    "_regression_min_collected", "_green_floor_stale", "_collection_shortfall_text",
    "REGRESSION_RC_PARTIAL_COLLECTION", "partial-collection",
)


# 검증 방법 적용(T-1070)으로 지운 회귀 기록 경로의 식별자 — 수집 수·증감·rc 5·스위트 없는 트리 거부·
# 범위 좁힘·리뷰 사이클 낮춤·격리 목록·기록 대상 이어받기·옛 명령 해소.
_REMOVED_REGRESSION_NAMES = (
    "_core_command_at", "_require_collected_count", "REGRESSION_RC_UNVERIFIED_COLLECTION",
    "_regression_rc5_note", "_suiteless_tree_refusal", "_scope_args", "_review_cycle_downgrade",
    "_quarantine_args", "_inherit_flag_target_repo", "_previous_collected", "collection_change_text",
    "_collected_count", "COLLECTION_CHANGE_ALERT_PCT", "require_test_cmd",
)


def test_the_collection_floor_left_no_path_behind():
    """하한·회귀 기록 옛 경로 식별자가 `tools/` 전역에서 0건 (설정 있으면 옛날대로 하는 분기 없음)."""
    assert _TOOL_SOURCES
    for path in _TOOL_SOURCES:
        text = path.read_text(encoding="utf-8")
        for name in _ABOLISHED_FLOOR_NAMES + _REMOVED_REGRESSION_NAMES:
            assert name not in text, f"{path.name} 에 지운 옛 경로가 남았다: {name}"



def test_the_regression_record_has_exactly_one_writer():
    """회귀 기록을 쓰는 자리는 `_write_regression_flag` 하나이고 그 자리가 원자로 쓴다."""
    source = "".join(path.read_text(encoding="utf-8") for path in engine_python_files(TOOLS))
    store = (TOOLS / "pm_engine" / "infra" / "regression_store.py").read_text(encoding="utf-8")
    body = store[store.index("def _write_regression_flag("):
                 store.index("def _regression_flag_for(")]

    assert "fs.write_json_atomic(flag, record)" in body
    # 다른 자리의 직접 쓰기 0.
    assert "regression_flag.write_text" not in source
    assert "write_json_atomic(regression_flag" not in source
    assert "write_json_atomic(_regression_flag_for(" not in source
    assert source.count("_write_regression_flag(") == 1 + 2   # 정의 1 + `_run_and_record` 의 시작 HEAD 실패·종료 기록


# T-0936 개발 core 증거와 실행 단계


def _t0936_core_setup(board, monkeypatch, declaration='windows'):
    pm_paths.home_at(board.REPO).local_conf.write_text((f'qa.platforms={declaration}\n' if declaration else ''), encoding='utf-8')
    monkeypatch.setattr(pre_push_hook, '_stale_pre_push_hook_refusal', lambda _home: None)
    monkeypatch.setattr(regression_store, '_resolve_regression_flag', lambda home, cwd: (pm_paths.regression_flag(home), regression_store._LG_NO_HOOK))
    monkeypatch.setattr(regression, '_platform_test_commands', lambda _home, cwd: pytest.fail('개발 단계에서 플랫폼 선언 해소'))
    monkeypatch.setattr(regression, '_run_platform_cells', lambda *a, **k: pytest.fail('개발 단계에서 플랫폼 실행'))
    return _install_core(monkeypatch).calls



@pytest.mark.parametrize('declaration', ['', 'windows', 'missing-command'])
def test_t0936_development_core_only(board, monkeypatch, declaration):
    calls = _t0936_core_setup(board, monkeypatch, declaration)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert calls == [(str(board.REPO), CORE_CMD)]
    record = _flag(board)
    assert record['command'] == CORE_CMD and 'platforms' not in record
    assert record['head'] == 'deadbeef01234567' and record['conf_anchor'] == str(board.REPO)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 0



@pytest.mark.parametrize('defect', [None, 'red', 'stale', 'missing'])
def test_t0936_multi_slot_core_only(multi_board, monkeypatch, defect):
    board = multi_board
    calls = _t0936_core_setup(board, monkeypatch)
    local = pm_paths.home_at(board.REPO).local_dir / 'engine-root'
    local.mkdir()
    monkeypatch.setattr(regression_store, '_resolve_regression_flag', lambda _home, cwd: (local / 'regression.json', regression_store._LG_ENGINE_ROOT))
    for session in ['A_1', 'B_1']:
        Path(_slot_cwd(board, session)).mkdir(parents=True)
    _write_lease_rows(board.REPO, [
        {"slot": f"work/{s}", "repo": "r", "session": s, "state": "leased", "verify": f"command: core-{s}"}
        for s in ('A_1', 'B_1')])
    monkeypatch.setenv('PM_SESSION_NAME', 'A_1')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert [c[1] for c in calls] == ['core-A_1', 'core-B_1']
    for session in ['A_1', 'B_1']:
        flag = regression_store._regression_flag_for(pm_paths.home_at(board.REPO), session, local_dir=local, workspace="work/" + session)
        data = json.loads(flag.read_text(encoding='utf-8'))
        assert data['session'] == session and data['conf_anchor'] == _slot_cwd(board, session)
        assert set(data) == _CORE_RECORD_KEYS | {'session'}
    calls.clear()
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0 and calls == []
    if defect:
        flag = regression_store._regression_flag_for(pm_paths.home_at(board.REPO), 'B_1', local_dir=local, workspace="work/" + 'B_1')
        data = json.loads(flag.read_text(encoding='utf-8'))
        if defect == 'missing': flag.unlink()
        else:
            data.update({'status': 'fail', 'rc': 1} if defect == 'red' else {'head': 'old'})
            flag.write_text(json.dumps(data), encoding='utf-8')
        assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



@pytest.mark.parametrize('declaration', ['', 'windows'])
@pytest.mark.parametrize('drift', ['missing', 'moved'])
def test_t0936_core_start_head_binding(board, monkeypatch, declaration, drift):
    _t0936_core_setup(board, monkeypatch, declaration)
    head = ['' if drift == 'missing' else 'START']
    monkeypatch.setattr(git, '_git_head_at', lambda cwd: head[0])
    fake = _install_core(monkeypatch, on_call=lambda _tree, _command: head.__setitem__(0, 'END'))
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) != 0
    record = _flag(board)
    assert record['head'] == ('' if drift == 'missing' else 'START') and record['status'] == 'fail'
    assert record['rc'] == 'head-drift'
    assert len(fake.calls) == (0 if drift == 'missing' else 1)



@pytest.mark.parametrize('key,value', [('rc', True), ('rc', 5), ('scope', 'full'), ('collected', 3), ('previous_collected', None), ('ts', ''), ('conf_anchor', 'relative'), ('command', ''), ('extra', 1), ('status', 'fail')])
def test_t0936_core_record_integrity(board, monkeypatch, key, value):
    _t0936_core_setup(board, monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    record = _flag(board); record[key] = value
    pm_paths.regression_flag(pm_paths.home_at(board.REPO)).write_text(json.dumps(record), encoding='utf-8')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



@pytest.mark.parametrize("contents", ["[]", "{broken"])
def test_t0936_core_record_integrity_corrupt_file(board, monkeypatch, contents):
    _t0936_core_setup(board, monkeypatch)
    pm_paths.regression_flag(pm_paths.home_at(board.REPO)).write_text(contents, encoding="utf-8")
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1



def test_t0936_core_record_integrity_cold_flag_coordinates(board, monkeypatch):
    _t0936_core_setup(board, monkeypatch)
    local = board.REPO / "cold-engine" / ".project_manager" / ".local"
    monkeypatch.setattr(regression_store, "_resolve_regression_flag", lambda _home, cwd: (local / "regression.json", regression_store._LG_ENGINE_ROOT))
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert json.loads((local / "regression.json").read_text(encoding="utf-8"))["status"] == "pass"
    assert not pm_paths.regression_flag(pm_paths.home_at(board.REPO)).exists()


# T-0936 정식04 명령 우선순위와 명시 선택 경계

# T-0983 다중 작업공간 순회


def _t0983_workspaces(board, monkeypatch, owners=('alpha', 'alpha')):
    rows = [dict(slot=f'work/R_{i}', repo='R', session=owner, state='leased',
                 role='work', verify=f'command: core-{i}') for i, owner in enumerate(owners, 1)]
    for row in rows:
        (board.REPO / row['slot']).mkdir(parents=True)
    _t0983_save_rows(board, rows)
    monkeypatch.setattr(pre_push_hook, '_stale_pre_push_hook_refusal', lambda h: None)
    monkeypatch.setattr(regression_store, '_resolve_regression_flag',
                        lambda h, cwd: (h.local_dir / 'regression.json', regression_store._LG_NO_HOOK))
    monkeypatch.setattr(git, '_git_head_at', lambda cwd: 'same-head')
    return rows, _install_core(monkeypatch).calls


def _t0983_command(row) -> str:
    return row['verify'].split(': ', 1)[1]



def _t0983_save_rows(board, rows):
    full = [{'started': '2026-11-23T00:00:00+00:00', **r} if isinstance(r, dict) else r for r in rows]
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text(json.dumps({'leases': full,'tasks':[{'name':o} for o in sorted({r['session'] for r in rows if isinstance(r,dict) and isinstance(r.get('session'),str)})]}), encoding='utf-8')


def _t0983_flag(board, row):
    import hashlib
    key = hashlib.sha256(row['slot'].encode('utf-8')).hexdigest()
    return pm_paths.home_at(board.REPO).local_dir / f'regression-workspace-{key}.json'



@pytest.mark.parametrize('owners', [('alpha', 'alpha'), ('alpha', 'alpha', 'beta')])
def test_t0983_all_workspaces_run_with_own_commands_and_records(board, monkeypatch, owners):
    rows, calls = _t0983_workspaces(board, monkeypatch, owners)
    _t0983_save_rows(board, list(reversed(rows)))
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert calls == [(str(board.REPO / r['slot']), _t0983_command(r)) for r in rows]
    for row in rows:
        record = json.loads(_t0983_flag(board, row).read_text(encoding='utf-8'))
        assert record['session'] == row['session']
        assert record['command'] == _t0983_command(row)
        assert record['conf_anchor'] == str(board.REPO / row['slot'])
        assert record['head'] == 'same-head' and record['status'] == 'pass'
    assert not (pm_paths.home_at(board.REPO).local_dir / 'regression-alpha.json').exists()
    records = {flag: flag.read_bytes() for flag in pm_paths.home_at(board.REPO).local_dir.glob('regression*.json')}
    calls.clear()
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 0
    assert calls == []
    assert {flag: flag.read_bytes() for flag in records} == records



@pytest.mark.parametrize('defect', ['none', 'missing', 'red', 'head', 'command', 'anchor'])
def test_t0983_green_reuse_and_second_workspace_defects(board, monkeypatch, defect):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    calls.clear()
    flag = _t0983_flag(board, rows[1])
    if defect == 'missing':
        flag.unlink()
    elif defect != 'none':
        data = json.loads(flag.read_text(encoding='utf-8'))
        data.update({'status': 'fail', 'rc': 1} if defect == 'red' else
                    {'head': 'old'} if defect == 'head' else
                    {'command': 'old'} if defect == 'command' else
                    {'conf_anchor': str(board.REPO / rows[0]['slot'])})
        flag.write_text(json.dumps(data), encoding='utf-8')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == (0 if defect == 'none' else 1)
    assert calls == []
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert [c[0] for c in calls] == ([] if defect == 'none' else [str(board.REPO / rows[1]['slot'])])



@pytest.mark.parametrize('env_key', ['PM_SESSION_NAME', 'CLAUDE_SESSION_NAME'])
def test_t0983_env_never_narrows_the_workspaces(board, monkeypatch, env_key):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    monkeypatch.setenv(env_key, 'alpha')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert len(calls) == 2
    _t0983_flag(board, rows[1]).unlink()
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    assert len(calls) == 2



def test_t0983_idle_and_readonly_are_not_run_targets(board, monkeypatch):
    rows, calls = _t0983_workspaces(board, monkeypatch, ('alpha','alpha','beta','gamma'))
    rows[2]['state'] = 'idle'
    rows[3]['role'] = 'readonly'
    _t0983_save_rows(board, rows)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert [c[0] for c in calls] == [str(board.REPO/r['slot']) for r in rows[:2]]



@pytest.mark.parametrize('damage', ['json', 'root', 'rows', 'row', 'session', 'slot', 'repo', 'role', 'duplicate', 'traversal', 'alias', 'verify'])
def test_t0983_bad_records_is_refused_before_execution(board, monkeypatch, damage):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    if damage == 'json': pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text('{broken', encoding='utf-8')
    elif damage == 'root': pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text('[]', encoding='utf-8')
    elif damage == 'rows': pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text('{"leases":{}}', encoding='utf-8')
    else:
        if damage == 'row': rows.append('broken')
        elif damage == 'session': rows[1]['session'] = None
        elif damage == 'slot': rows[1]['slot'] = ''
        elif damage == 'repo': rows[1]['repo'] = None
        elif damage == 'role': rows[1]['role'] = 'unknown'
        elif damage == 'duplicate': rows.append(dict(rows[1], session='other'))
        elif damage == 'traversal': rows[1]['slot'] = '../outside'
        elif damage == 'alias': rows[1]['slot'] = 'work/./R_1'
        elif damage == 'verify': rows[1]['verify'] = 'user'
        _t0983_save_rows(board, rows)
    try:
        rc = regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args())
    except (SystemExit, ValueError, OSError, __import__("pm_engine.domain.identity_args",fromlist=["WorkspaceResolutionError"]).WorkspaceResolutionError):
        rc = None
    assert rc != 0
    assert calls == []
    assert list(pm_paths.home_at(board.REPO).local_dir.glob('regression*.json')) == []



@pytest.mark.parametrize('failed_rc', [1, 3])
def test_t0983_second_failure_still_runs_third_and_names_workspace(board, monkeypatch, capsys, failed_rc):
    rows, _calls = _t0983_workspaces(board, monkeypatch, ('alpha','alpha','beta'))
    fake = _install_core(monkeypatch, by_command={'core-2': failed_rc})
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1
    assert len(fake.calls) == 3
    assert 'alpha@work/R_2' in capsys.readouterr().err
    assert json.loads(_t0983_flag(board, rows[1]).read_text(encoding='utf-8'))['rc'] == failed_rc



def test_t0983_old_task_record_is_not_shared_workspace_evidence(board, monkeypatch):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    (pm_paths.home_at(board.REPO).local_dir/'regression-alpha.json').write_text(json.dumps({
        'head':'same-head','status':'pass','rc':0,'session':'alpha'}), encoding='utf-8')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    assert calls == []
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert len(calls) == 2



def test_t0983_single_pinned_and_task_selection_contracts(board, monkeypatch, capsys):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    with pytest.raises(SystemExit):
        regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args(task='alpha'))
    assert calls == []
    # 대여 행 없는 폴더는 `--cwd` 로 줘도 대상 트리가 아니다.
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args(cwd=str(board.REPO/'pinned'))) == 1
    assert capsys.readouterr().err.startswith('[중단] ')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args(cwd=str(board.REPO/'work/R_2'))) == 0
    assert calls == [(str(board.REPO/'work/R_2'), 'core-2')]
    assert (pm_paths.home_at(board.REPO).local_dir/'regression.json').exists()
    assert not list(pm_paths.home_at(board.REPO).local_dir.glob('regression-workspace-*.json'))


@pytest.mark.parametrize('key', ['command', 'session', 'conf_anchor'])
def test_t0983_workspace_record_requires_its_coordinates(board, monkeypatch, key):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    calls.clear()
    flag = _t0983_flag(board, rows[1])
    data = json.loads(flag.read_text(encoding='utf-8'))
    data.pop(key)
    flag.write_text(json.dumps(data), encoding='utf-8')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    assert calls == []


@pytest.mark.parametrize('error', [PermissionError, OSError])
def test_t0983_io_failure_never_falls_back_to_home(board, monkeypatch, error):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    original = regression.fs.read_text_shared
    def read(path, *a, **kw):
        if path == pm_paths.leases_file(pm_paths.home_at(board.REPO)): raise error('test record failure')
        return original(path,*a,**kw)
    monkeypatch.setattr(regression.fs, 'read_text_shared', read)
    with pytest.raises((SystemExit,OSError)):
        regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args())
    assert calls == [] and not list(pm_paths.home_at(board.REPO).local_dir.glob('regression*.json'))



def test_t0983_row_command_drift_only_reruns_its_workspace(board, monkeypatch):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    calls.clear()
    rows[1]['verify'] = 'command: changed-core'
    _t0983_save_rows(board, rows)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _check_args()) == 1
    assert calls == []
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 0
    assert [c[1] for c in calls] == ['changed-core']



def test_t0983_second_workspace_head_drift_is_red(board, monkeypatch):
    rows, _calls = _t0983_workspaces(board, monkeypatch)
    heads = {str(board.REPO/r['slot']):'same-head' for r in rows}
    monkeypatch.setattr(git,'_git_head_at',lambda cwd:heads[cwd])

    def move(tree, command):
        if command == 'core-2':
            heads[tree] = 'moved-head'

    fake = _install_core(monkeypatch, on_call=move)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO), _run_args()) == 1
    assert len(fake.calls) == 2
    data=json.loads(_t0983_flag(board,rows[1]).read_text(encoding='utf-8'))
    assert data['head']=='same-head' and data['rc']=='head-drift' and data['status']=='fail'



def test_t0983_broken_sidecar_never_gets_a_pass_record(board, monkeypatch):
    rows, calls = _t0983_workspaces(board, monkeypatch)
    monkeypatch.setattr(regression_store,'_resolve_regression_flag',lambda home,cwd:(home.local_dir/'regression.json',regression_store._LG_BROKEN))
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO),_run_args())==1
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO),_check_args())==1
    assert calls==[] and not list(pm_paths.home_at(board.REPO).local_dir.glob('regression*.json'))



def test_t0983_selected_task_workspace_stays_single(board, monkeypatch):
    rows,calls=_t0983_workspaces(board,monkeypatch)
    for row in rows: (board.REPO/row['slot']/'.git').mkdir()
    monkeypatch.setattr(git,'_cluster_current_branch',lambda cwd:'task/alpha')
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO),_run_args(task='alpha',repo='R',slot=2))==0
    assert calls==[(str(board.REPO/'work/R_2'),'core-2')]
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO),_check_args(task='alpha',repo='R',slot=2))==0
    assert not list(pm_paths.home_at(board.REPO).local_dir.glob('regression-workspace-*.json'))



def test_t0983_single_lease_keeps_this_tree_path(board, monkeypatch):
    rows,calls=_t0983_workspaces(board,monkeypatch,('alpha',))
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO),_run_args())==0
    assert calls==[(str(board.REPO), CORE_CMD)]
    assert (pm_paths.home_at(board.REPO).local_dir/'regression.json').exists()
    assert not list(pm_paths.home_at(board.REPO).local_dir.glob('regression-workspace-*.json'))


def test_t0983_unicode_workspace_names_have_distinct_flags(board, monkeypatch):
    rows,calls=_t0983_workspaces(board,monkeypatch)
    rows[0]['slot']='work/Aé_1'
    rows[1]['slot']='work/Aø_1'
    _t0983_save_rows(board,rows)
    assert regression_cmd.cmd_regression(pm_paths.home_at(board.REPO),_run_args())==0
    assert len(list(pm_paths.home_at(board.REPO).local_dir.glob('regression-workspace-*.json')))==2
    assert _t0983_flag(board,rows[0])!=_t0983_flag(board,rows[1])


def test_a_non_utf8_hook_without_the_pm_signature_does_not_block(board, monkeypatch, tmp_path, capsys):
    """서명 바이트가 없는 훅은 UTF-8 이 아니어도 남의 훅이다 — lint 통과 조건을 막지 않고 손대지 않는다."""
    hook = _hooked_repo(board, monkeypatch, tmp_path, None)
    body = "#!/bin/sh\n# 배포 전 검사\nexit 0\n".encode("cp949")
    hook.write_bytes(body)
    shutil.rmtree(board.REPO / "tests")
    (board.REPO / ".project_manager" / "areas.md").unlink()
    monkeypatch.setattr(areas_lint, "lint_areas_repo_unregistered", lambda home: [])
    home = pm_paths.home_at(board.REPO)

    assert board_lint.cmd_lint(home, argparse.Namespace(blocking=True)) == 0

    assert pre_push_hook.PM_HOOK_NOTICE_PREFIX not in capsys.readouterr().err
    assert pre_push_hook.pm_hook_to_rewrite(home) is False
    assert hook.read_bytes() == body


def test_a_stale_hook_outside_own_git_names_what_the_user_does(board, monkeypatch, tmp_path):
    """자기 `.git` 밖 훅 폴더(core.hooksPath)의 옛 서명 훅: 엔진이 쓰지 않는 자리임과 사용자가 할 일을 말한다."""
    shared = tmp_path / "shared-hooks"
    shared.mkdir()
    _write_git_config(board, f"[core]\n\thooksPath = {shared}\n")
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    hook = shared / "pre-push"
    hook.write_text(_legacy_hook(), encoding="utf-8")
    home = pm_paths.home_at(board.REPO)

    refusal = pre_push_hook._stale_pre_push_hook_refusal(home)

    assert refusal == pre_push_hook._OUTSIDE_HOOK_REFUSAL.format(kind="구버전", hook=shared.resolve() / "pre-push")
    assert "자기 .git 밖이라 엔진이 다시 쓰지 않습니다" in refusal and "core.hooksPath" in refusal
    assert pre_push_hook.pm_hook_to_rewrite(home) is False
    assert hook.read_text(encoding="utf-8") == _legacy_hook()


@requires_git
def test_a_leftover_hook_under_a_global_hooks_path_does_not_block(board, monkeypatch, tmp_path, capsys):
    """전역 hooksPath 가 자기 `.git` 밖을 가리키면 `.git/hooks` 의 옛 서명 훅은 git 이 실행하지 않는 남은 파일이다.

    판정은 git 이 실행하는 자리(권위 해소)의 훅으로 하므로 그 남은 파일로 막지 않고, 지우지도 않는다."""
    _real_git_repo(board, monkeypatch, tmp_path)
    hooks = tmp_path / "company-hooks"
    hooks.mkdir()
    _declare_global_hooks_path(tmp_path, hooks)
    leftover = board.REPO / ".git" / "hooks" / "pre-push"
    leftover.write_text(_legacy_hook(), encoding="utf-8")
    shutil.rmtree(board.REPO / "tests")
    (board.REPO / ".project_manager" / "areas.md").unlink()
    monkeypatch.setattr(areas_lint, "lint_areas_repo_unregistered", lambda home: [])
    home = pm_paths.home_at(board.REPO)

    assert board_lint.cmd_lint(home, argparse.Namespace(blocking=True)) == 0

    assert pre_push_hook.PM_HOOK_NOTICE_PREFIX not in capsys.readouterr().err
    assert pre_push_hook.pm_hook_to_rewrite(home) is False
    assert leftover.read_text(encoding="utf-8") == _legacy_hook()
