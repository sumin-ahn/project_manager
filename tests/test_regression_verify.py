"""`board.py regression run`·`check` 의 검증 방법 적용 (T-1070 · ADR-0110 · 설계 문서 3.5절).

실제 git(`git init`·origin·`.repos/<repo>.git`)과 실제 `areas.md`·대여 기록으로 분리 형상 PM 홈과
임베드 형상 PM 홈을 만들고, 검증 값은 `pm-config verify` 명령(`config_cmd.main`)으로 적는다. 검증 명령은
pytest 가 아닌 `"<sys.executable>" -c …` 이다(종료 코드 0·1·3, 대상 트리에 표시 파일 쓰기 · Windows 에서도 돈다).
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

import pytest

from _git import commit_env
from pm_engine.app import board_sync, verification
from pm_engine.cli import board_cmd, config_cmd
from pm_engine.domain import worktree_records
from pm_engine.infra import pm_paths, pool_store

_AREAS_HEADER = (
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner | verify |\n"
    "|---|---|---|---|---|---|---|---|---|\n")
TOOLS = Path(__file__).resolve().parents[1] / ".project_manager" / "tools"
_RECORD_KEYS = {"head", "status", "rc", "conf_anchor", "command", "ts"}
_OLD_KEYS = {"scope", "collected", "previous_collected"}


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


def _command(code: str) -> str:
    return f'"{sys.executable}" -c "{code}"'


def _exit(rc: int) -> str:
    return _command(f"raise SystemExit({rc})")


def _marker(name: str) -> str:
    """대상 트리(실행 폴더)에 표시 파일 `name` 을 쓰고 rc 0 으로 끝나는 명령."""
    return _command(f"open('{name}', 'w').write('ran')")


def _lease(slot: str, repo: str, session: str, verify: str | None = None) -> worktree_records.Lease:
    return worktree_records.Lease(slot=slot, repo=repo, session=session, started="t",
                                  state="leased", verify=verify)


def _write_leases(home, leases) -> None:
    pm_paths.leases_file(home).write_text('{"leases": [], "tasks": []}\n', encoding="utf-8")
    with pool_store._lease_lock(home):
        pool_store._write_records(home, list(leases))


@pytest.fixture
def split(tmp_path, monkeypatch):
    """분리 형상 PM 홈(origin 있음, 풀 `.repos/app.git`·`.repos/lib.git`)과 대여 work 슬롯 `work/app_1`."""
    monkeypatch.setattr(board_sync, "_board_git_sync_best_effort",
                        lambda _home, message, paths=None: True)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    root = tmp_path / "home"
    (root / ".project_manager" / ".local").mkdir(parents=True)
    _commit_tree(root)
    _git(root, "remote", "add", "origin", "https://example.invalid/me/home.git")
    (root / ".project_manager" / "areas.md").write_text(
        _AREAS_HEADER
        + "| app |  | https://example.invalid/me/app.git |  | me | main |  | me |  |\n"
        + "| lib |  | https://example.invalid/me/lib.git |  | me | main |  | me |  |\n",
        encoding="utf-8")
    for repo in ("app", "lib"):
        bare = root / ".repos" / f"{repo}.git"
        bare.mkdir(parents=True)
        _git(bare, "init", "-q", "--bare")
    slot = root / "work" / "app_1"
    _commit_tree(slot)
    home = pm_paths.home_at(root)
    _write_leases(home, [_lease("work/app_1", "app", "t1")])
    return argparse.Namespace(root=root, home=home, slot=slot,
                              flag=root / ".project_manager" / ".local" / "regression.json")


def _verify(env, target: str, value: str) -> None:
    assert config_cmd.main(env.home, ["verify", target, value]) == 0


def _board(env, *argv: str) -> int:
    return board_cmd.main(env.home, list(argv))


def _record(env) -> dict:
    return json.loads(env.flag.read_text(encoding="utf-8"))


def _forbid_run(monkeypatch) -> None:
    def refuse(*_args, **_kwargs):
        raise AssertionError("검증 명령을 실행하면 안 된다")
    monkeypatch.setattr(verification, "run", refuse)


# ── 상태 셋: 정하지 않음 · 없음 · 명령 실행 ──────────────────────────────────


@pytest.mark.parametrize("action", ["run", "check"])
def test_unset_runs_nothing_and_names_the_two_commands(split, monkeypatch, capsys, action):
    _forbid_run(monkeypatch)
    assert _board(split, "regression", action, "--cwd", str(split.slot)) == 1
    err = capsys.readouterr().err
    assert "검증 방법을 정하지 않았다(work/app_1)" in err
    assert "`pm-config verify app none`" in err
    assert '`pm-config verify app "command: <명령>"`' in err
    assert "`pm-config verify work/app_1 <값>`" in err
    assert not split.flag.exists()


@pytest.mark.parametrize("action", ["run", "check"])
def test_none_runs_nothing_and_writes_no_record(split, monkeypatch, capsys, action):
    _verify(split, "app", "none")
    capsys.readouterr()
    _forbid_run(monkeypatch)
    assert _board(split, "regression", action, "--cwd", str(split.slot)) == 0
    assert "검증 없음(출처: 저장소)" in capsys.readouterr().out
    assert not split.flag.exists()


def test_command_rc0_is_green_with_the_new_record_keys(split, capsys):
    command = _exit(0)
    _verify(split, "app", f"command: {command}")
    capsys.readouterr()
    assert _board(split, "regression", "run", "--cwd", str(split.slot)) == 0
    out = capsys.readouterr().out
    assert f"regression: $ {command}" in out and "pass (rc=0)" in out
    record = _record(split)
    assert set(record) == _RECORD_KEYS and not (_OLD_KEYS & set(record))
    assert record["status"] == "pass" and record["rc"] == 0
    assert record["command"] == command
    assert record["conf_anchor"] == str(split.slot.resolve())
    assert record["head"] == _git(split.slot, "rev-parse", "HEAD")
    assert _board(split, "regression", "check", "--cwd", str(split.slot)) == 0
    assert "green @" in capsys.readouterr().out


@pytest.mark.parametrize("rc", [1, 3])
def test_command_nonzero_rc_is_recorded_red(split, capsys, rc):
    _verify(split, "app", f"command: {_exit(rc)}")
    assert _board(split, "regression", "run", "--cwd", str(split.slot)) == 1
    record = _record(split)
    assert record["status"] == "fail" and record["rc"] == rc
    capsys.readouterr()
    assert _board(split, "regression", "check", "--cwd", str(split.slot)) == 1
    assert "RED @ " in capsys.readouterr().err


def test_head_moving_during_the_run_is_red_head_drift(split, monkeypatch):
    """실행 중 대상 트리 HEAD 가 바뀌면 rc 0 이어도 red(head-drift)다."""
    code = "import subprocess; subprocess.run(['git', 'commit', '-q', '--allow-empty', '-m', 'x'], check=True)"
    _verify(split, "app", f"command: {_command(code)}")
    for key, value in commit_env().items():
        if key.startswith("GIT_"):
            monkeypatch.setenv(key, value)
    assert _board(split, "regression", "run", "--cwd", str(split.slot)) == 1
    record = _record(split)
    assert record["status"] == "fail" and record["rc"] == "head-drift"


# ── 슬롯 값과 저장소 값 ───────────────────────────────────────────────────────


def test_slot_value_overrides_the_repo_value(split):
    _verify(split, "app", f"command: {_marker('repo-ran.txt')}")
    slot_command = _marker("slot-ran.txt")
    _verify(split, "work/app_1", f"command: {slot_command}")
    assert _board(split, "regression", "run", "--cwd", str(split.slot)) == 0
    assert (split.slot / "slot-ran.txt").exists()
    assert not (split.slot / "repo-ran.txt").exists()
    assert _record(split)["command"] == slot_command


def test_slot_none_turns_off_the_repo_command(split, monkeypatch, capsys):
    _verify(split, "app", f"command: {_exit(0)}")
    _verify(split, "work/app_1", "none")
    capsys.readouterr()
    _forbid_run(monkeypatch)
    assert _board(split, "regression", "run", "--cwd", str(split.slot)) == 0
    assert "검증 없음(출처: 슬롯)" in capsys.readouterr().out
    assert not split.flag.exists()


# ── check: 실행하지 않음 · 같은 트리·HEAD·명령 ───────────────────────────────


def test_check_never_runs_and_a_changed_command_is_stale(split, monkeypatch, capsys):
    _verify(split, "app", f"command: {_exit(0)}")
    assert _board(split, "regression", "run", "--cwd", str(split.slot)) == 0
    _forbid_run(monkeypatch)
    assert _board(split, "regression", "check", "--cwd", str(split.slot)) == 0
    _verify(split, "app", f"command: {_marker('other.txt')}")
    capsys.readouterr()
    assert _board(split, "regression", "check", "--cwd", str(split.slot)) == 1
    assert "stale(검증 명령이 바뀌었다)" in capsys.readouterr().err


def test_check_without_record_is_missing(split, capsys):
    _verify(split, "app", f"command: {_exit(0)}")
    capsys.readouterr()
    assert _board(split, "regression", "check", "--cwd", str(split.slot)) == 1
    assert "기록 없음" in capsys.readouterr().err


def test_check_old_key_record_is_stale(split, capsys):
    command = _exit(0)
    _verify(split, "app", f"command: {command}")
    split.flag.write_text(json.dumps({
        "head": _git(split.slot, "rev-parse", "HEAD"), "status": "pass", "rc": 0,
        "scope": "full", "collected": 3, "previous_collected": None,
        "conf_anchor": str(split.slot.resolve()), "command": command, "ts": "t",
    }), encoding="utf-8")
    capsys.readouterr()
    assert _board(split, "regression", "check", "--cwd", str(split.slot)) == 1
    assert "기록 형식이 다르다(옛 기록)" in capsys.readouterr().err


# ── 대상 트리 판정 ───────────────────────────────────────────────────────────


@pytest.mark.parametrize("action", ["run", "check"])
def test_split_home_is_not_a_target(split, monkeypatch, capsys, action):
    _verify(split, "app", f"command: {_exit(0)}")
    _forbid_run(monkeypatch)
    capsys.readouterr()
    assert _board(split, "regression", action) == 0
    assert "검증 대상 아님(PM 홈이 담은 등록 저장소가 없다)" in capsys.readouterr().out
    assert not split.flag.exists()


@pytest.mark.parametrize("action", ["run", "check"])
def test_folder_without_lease_is_refused(split, tmp_path, monkeypatch, capsys, action):
    _verify(split, "app", f"command: {_exit(0)}")
    stray = tmp_path / "stray"
    _commit_tree(stray)
    _forbid_run(monkeypatch)
    capsys.readouterr()
    assert _board(split, "regression", action, "--cwd", str(stray)) == 1
    assert capsys.readouterr().err.startswith("[중단] ")
    assert not split.flag.exists()


@pytest.mark.parametrize("action", ["run", "check"])
def test_bad_stored_slot_value_is_refused(split, monkeypatch, capsys, action):
    _write_leases(split.home, [_lease("work/app_1", "app", "t1", verify="user")])
    _forbid_run(monkeypatch)
    assert _board(split, "regression", action, "--cwd", str(split.slot)) == 1
    err = capsys.readouterr().err
    assert err.startswith("[중단] ") and "pm-config verify work/app_1 <값>" in err
    assert not split.flag.exists()


def test_embedded_home_runs_its_own_row_value(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(board_sync, "_board_git_sync_best_effort",
                        lambda _home, message, paths=None: True)
    root = tmp_path / "embedded"
    (root / ".project_manager" / ".local").mkdir(parents=True)
    _commit_tree(root)
    (root / ".project_manager" / "areas.md").write_text(
        _AREAS_HEADER + f"| self |  | {root} |  | me | main |  | me |  |\n", encoding="utf-8")
    env = argparse.Namespace(root=root, home=pm_paths.home_at(root),
                             flag=root / ".project_manager" / ".local" / "regression.json")
    assert _board(env, "regression", "run") == 1          # 자기 행이 정하지 않음
    assert "검증 방법을 정하지 않았다(self)" in capsys.readouterr().err
    command = _marker("home-ran.txt")
    _verify(env, "self", f"command: {command}")
    assert _board(env, "regression", "run") == 0
    assert (root / "home-ran.txt").exists()
    assert _record(env)["command"] == command
    assert _board(env, "regression", "check") == 0


# ── 지운 옵션 ─────────────────────────────────────────────────────────────────


@pytest.mark.parametrize("argv", [
    ["--final"], ["--cmd", "true"], ["--ticket", "T-1"], ["--touches", "a.py"],
])
def test_removed_options_are_rejected_by_argparse(argv):
    with pytest.raises(SystemExit) as excinfo:
        board_cmd.build_parser().parse_args(["regression", "run", *argv])
    assert excinfo.value.code == 2


# ── 순회(대여 work 슬롯 둘) ───────────────────────────────────────────────────


@pytest.fixture
def two_slots(split):
    lib = split.root / "work" / "lib_1"
    _commit_tree(lib)
    _write_leases(split.home, [_lease("work/app_1", "app", "t1"), _lease("work/lib_1", "lib", "t2")])
    split.lib = lib
    return split


def _workspace_records(env) -> list[dict]:
    local = env.root / ".project_manager" / ".local"
    return [json.loads(p.read_text(encoding="utf-8")) for p in sorted(local.glob("regression-workspace-*.json"))]


def test_walk_with_one_unset_slot_runs_nothing(two_slots, monkeypatch, capsys):
    _verify(two_slots, "app", f"command: {_exit(0)}")
    _forbid_run(monkeypatch)
    capsys.readouterr()
    assert _board(two_slots, "regression", "run") == 1
    assert "검증 방법을 정하지 않았다(work/lib_1)" in capsys.readouterr().err
    assert _workspace_records(two_slots) == [] and not two_slots.flag.exists()
    assert _board(two_slots, "regression", "check") == 1


def test_walk_runs_each_slot_with_its_own_value(two_slots, capsys):
    app_command, lib_command = _marker("app-ran.txt"), _marker("lib-ran.txt")
    _verify(two_slots, "app", f"command: {app_command}")
    _verify(two_slots, "lib", f"command: {lib_command}")
    capsys.readouterr()
    assert _board(two_slots, "regression", "run") == 0
    assert "skip 0 · run 2" in capsys.readouterr().out
    assert (two_slots.slot / "app-ran.txt").exists() and (two_slots.lib / "lib-ran.txt").exists()
    records = {r["session"]: r for r in _workspace_records(two_slots)}
    assert set(records) == {"t1", "t2"}
    assert records["t1"]["command"] == app_command and records["t2"]["command"] == lib_command
    assert all(set(r) == _RECORD_KEYS | {"session"} for r in records.values())
    assert _board(two_slots, "regression", "check") == 0
    assert _board(two_slots, "regression", "run") == 0
    assert "skip 2 · run 0" in capsys.readouterr().out


def test_walk_skips_none_slots_and_reports_red(two_slots, capsys):
    _verify(two_slots, "app", "none")
    _verify(two_slots, "lib", f"command: {_exit(3)}")
    capsys.readouterr()
    assert _board(two_slots, "regression", "run") == 1
    captured = capsys.readouterr()
    assert "검증 없음 [t1@work/app_1]" in captured.err and "RED [t2@work/lib_1]" in captured.err
    assert "regression(M=2): skip 0 · run 1 · 검증 없음 [t1@work/app_1]" in captured.err
    assert [r["session"] for r in _workspace_records(two_slots)] == ["t2"]
    assert _board(two_slots, "regression", "check") == 1
    assert "t2@work/lib_1=red(rc=3)" in capsys.readouterr().err


def test_walk_check_lists_no_verify_slots_outside_green(two_slots, capsys):
    """검증 없음 슬롯은 green 목록에 들지 않고 따로 적힌다."""
    _verify(two_slots, "app", "none")
    _verify(two_slots, "lib", f"command: {_exit(0)}")
    assert _board(two_slots, "regression", "run") == 0
    assert "skip 0 · run 1 · 검증 없음 [t1@work/app_1]" in capsys.readouterr().out
    assert _board(two_slots, "regression", "check") == 0
    assert "regression(M=2): green [t2@work/lib_1] · 검증 없음 [t1@work/app_1]" in capsys.readouterr().out


def test_piped_walk_prints_each_label_before_its_child_output(two_slots, tmp_path, monkeypatch):
    """표준 출력이 파이프여도 슬롯마다 실행 안내 줄이 그 슬롯 자식 출력보다 먼저 나온다."""
    _verify(two_slots, "app", f"command: {_command('print(1000 + 1)')}")
    _verify(two_slots, "lib", f"command: {_command('print(2000 + 2)')}")
    script = tmp_path / "run_walk.py"
    script.write_text(
        "import sys\n"
        f"sys.path.insert(0, {str(TOOLS)!r})\n"
        "from pathlib import Path\n"
        "from pm_engine.cli import board_cmd\n"
        "from pm_engine.infra import pm_paths\n"
        f"sys.exit(board_cmd.main(pm_paths.home_at(Path({str(two_slots.root)!r})), ['regression', 'run']))\n",
        encoding="utf-8")
    env = {key: value for key, value in commit_env().items()
           if key not in ("PM_SESSION_NAME", "CLAUDE_SESSION_NAME")}
    done = subprocess.run([sys.executable, str(script)], capture_output=True, text=True,
                          encoding="utf-8", env=env, cwd=str(tmp_path))
    assert done.returncode == 0, done.stdout + done.stderr
    lines = done.stdout.splitlines()
    label_app = next(i for i, line in enumerate(lines) if line.startswith("regression[t1@work/app_1]: $ "))
    label_lib = next(i for i, line in enumerate(lines) if line.startswith("regression[t2@work/lib_1]: $ "))
    assert label_app < lines.index("1001") < label_lib < lines.index("2002"), lines


def test_cwd_turns_off_the_walk(two_slots, capsys):
    _verify(two_slots, "app", f"command: {_exit(0)}")
    _verify(two_slots, "lib", f"command: {_exit(0)}")
    assert _board(two_slots, "regression", "run") == 0
    capsys.readouterr()
    assert _board(two_slots, "regression", "check", "--cwd", str(two_slots.slot)) == 1
    assert "기록 없음" in capsys.readouterr().err
    assert _board(two_slots, "regression", "run", "--cwd", str(two_slots.slot)) == 0
    assert _record(two_slots)["conf_anchor"] == str(two_slots.slot.resolve())
