"""`pm-config verify <대상> [<값>]` — 검증 방법 보기·정하기 (T-1069 · ADR-0110).

`config_cmd.main(home, ["verify", …])` 로 형식 다섯과 거부 표 전부를 실제 `areas.md`·대여 기록 위에서
돌린다. 거부는 두 파일의 바이트를 바꾸지 않는다. board git 반영은 호출 기록으로 본다.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path

import pytest

from pm_engine.app import board_sync, repo_protection, verification
from pm_engine.cli import config_cmd, config_repo
from pm_engine.domain import worktree_records
from pm_engine.infra import pm_paths, pool_store

_AREAS_TEXT = (
    "# Area Registry\r\n\r\n"
    "> 설명 글은 그대로 남는다.\r\n\r\n"
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\r\n"
    "|---|---|---|---|---|---|---|---|\r\n"
    "| app |  | git@h:me/app.git | make old | me | main |  | me |\r\n"
    "| web |  | git@h:me/web.git |  | me | main | main | me |\r\n"
    "\r\n끝 글.\r\n")


@pytest.fixture
def env(tmp_path, monkeypatch):
    root = tmp_path / "home"
    (root / ".project_manager" / ".local").mkdir(parents=True)
    areas = root / ".project_manager" / "areas.md"
    areas.write_bytes(_AREAS_TEXT.encode("utf-8"))
    home = pm_paths.home_at(root)
    leases_file = pm_paths.leases_file(home)
    leases_file.write_text('{"leases": [], "tasks": []}\n', encoding="utf-8")
    with pool_store._lease_lock(home):
        pool_store._write_records(home, [
            worktree_records.Lease(slot="work/app_1", repo="app", session="", started="t",
                                   state="idle", test_cmd="make lease"),
            worktree_records.Lease(slot="work/app_2", repo="app", session="", started="t",
                                   state="idle", verify="command: make two"),
            worktree_records.Lease(slot="work/web_1", repo="web", session="", started="t",
                                   state="idle"),
        ])
    syncs: list[tuple] = []
    monkeypatch.setattr(board_sync, "_board_git_sync_best_effort",
                        lambda _home, message, paths=None: syncs.append((message, tuple(paths))) or True)
    return argparse.Namespace(root=root, home=home, areas=areas, leases_file=leases_file,
                              syncs=syncs)


def _run(env, *argv: str) -> int:
    return config_cmd.main(env.home, ["verify", *argv])


def _snapshot(env) -> tuple[bytes, bytes]:
    return env.areas.read_bytes(), env.leases_file.read_bytes()


def _lease_rows(env) -> dict:
    data = json.loads(env.leases_file.read_text(encoding="utf-8"))
    return {row["slot"]: row for row in data["leases"]}


# ── 보기 둘 ────────────────────────────────────────────────────────────────


def test_view_repo_shows_repo_value_and_each_slot(env, capsys):
    before = _snapshot(env)
    assert _run(env, "app") == 0
    out = capsys.readouterr().out
    assert "저장소 app 검증 값: (정하지 않음)" in out
    assert "work/app_1: (정하지 않음)" in out
    assert "work/app_2: command: make two (출처: 슬롯)" in out
    assert "work/web_1" not in out
    assert 'pm-config verify app none' in out and 'pm-config verify app "command: <명령>"' in out
    assert "make old" not in out and "make lease" not in out      # 옛 저장 이름은 읽지 않는다
    assert _snapshot(env) == before


def test_view_repo_after_a_value_shows_the_repo_source(env, capsys):
    assert _run(env, "app", "command: make check") == 0
    capsys.readouterr()
    assert _run(env, "app") == 0
    out = capsys.readouterr().out
    assert "저장소 app 검증 값: command: make check" in out
    assert "work/app_1: command: make check (출처: 저장소)" in out
    assert "정하는 명령" not in out


def test_view_slot_shows_slot_repo_and_effective(env, capsys):
    before = _snapshot(env)
    assert _run(env, "work/app_2") == 0
    out = capsys.readouterr().out
    assert "슬롯 값: command: make two" in out
    assert "저장소 값: (정하지 않음)" in out
    assert "적용 값: command: make two (출처: 슬롯)" in out
    assert _run(env, "work\\app_1/") == 0           # 표기 정규화(역슬래시·끝 구분자)
    out = capsys.readouterr().out
    assert "슬롯 값: (물려받음)" in out and "적용 값: (정하지 않음)" in out
    assert _snapshot(env) == before


# ── 저장소 쓰기 ─────────────────────────────────────────────────────────────


def test_write_repo_sets_the_cell_and_syncs_once(env, capsys):
    old_lines = env.areas.read_bytes().split(b"\r\n")
    assert _run(env, "app", "command :  make check  ") == 0
    out = capsys.readouterr().out
    assert "✓ areas.md verify 갱신: app  (정하지 않음) → command: make check" in out
    new_lines = env.areas.read_bytes().split(b"\r\n")
    assert new_lines[4] == (b"| repo | prefix | git | test_cmd | owner | base | protected | "
                            b"area_owner | verify |")
    assert new_lines[5] == b"|---|---|---|---|---|---|---|---|---|"
    assert new_lines[6].decode("utf-8").endswith("| me | command: make check |")
    assert "make old" in new_lines[6].decode("utf-8")              # 옛 칸은 그대로
    for index in (0, 1, 2, 3, 7, 8, 9, 10):                        # 다른 행·표 밖 글·CRLF 그대로
        assert new_lines[index] == old_lines[index]
    assert env.syncs == [("verify", (pm_paths.areas_file(env.home),))]
    assert verification.resolve(env.home, "app", None).source == "repo"


def test_write_repo_again_shows_the_old_value(env, capsys):
    assert _run(env, "app", "none") == 0
    assert _run(env, "app", "command: make check") == 0
    assert "✓ areas.md verify 갱신: app  none → command: make check" in capsys.readouterr().out
    assert len(env.syncs) == 2


# ── 슬롯 쓰기·inherit ───────────────────────────────────────────────────────


def test_write_slot_stores_the_rendered_value(env, capsys):
    before_areas = env.areas.read_bytes()
    assert _run(env, "work/app_1", "command:make slot") == 0
    out = capsys.readouterr().out
    assert "✓ 슬롯 work/app_1 verify 갱신: (물려받음) → command: make slot" in out
    rows = _lease_rows(env)
    assert rows["work/app_1"]["verify"] == "command: make slot"
    assert rows["work/app_1"]["test_cmd"] == "make lease"          # 옛 필드 그대로
    assert rows["work/app_2"]["verify"] == "command: make two"     # 다른 슬롯 그대로
    assert "verify" not in rows["work/web_1"]
    assert env.areas.read_bytes() == before_areas
    assert env.syncs == []


def test_write_slot_accepts_a_pipe(env):
    assert _run(env, "work/app_1", "command: make test | tee log") == 0
    assert _lease_rows(env)["work/app_1"]["verify"] == "command: make test | tee log"


def test_inherit_removes_the_slot_value(env, capsys):
    assert _run(env, "app", "command: make check") == 0
    capsys.readouterr()
    assert _run(env, "work/app_2", "  inherit ") == 0
    assert "✓ 슬롯 work/app_2 verify 지움 (저장소 값을 물려받는다)" in capsys.readouterr().out
    assert "verify" not in _lease_rows(env)["work/app_2"]
    resolved = verification.resolve(env.home, "app", "work/app_2")
    assert resolved.source == "repo"


def test_inherit_on_a_slot_without_a_value_is_fine(env):
    assert _run(env, "work/web_1", "inherit") == 0
    assert "verify" not in _lease_rows(env)["work/web_1"]


# ── 거부 — 파일을 바꾸지 않는다 ─────────────────────────────────────────────


@pytest.mark.parametrize("argv, words", [
    (("ghost",), "areas.md 에 repo 'ghost' 행이 없다"),
    (("ghost", "none"), "areas.md 에 repo 'ghost' 행이 없다"),
    (("app_1",), "슬롯이면 work/app_1 처럼 work/ 를 붙여 적는다"),
    (("app_1", "none"), "슬롯이면 work/app_1 처럼 work/ 를 붙여 적는다"),
    (("../x", "none"), "슬롯 '../x' 의 대여 기록이 없다"),
    (("bad name",), "형식 위반"),
    (("x.y",), "형식 위반"),
    (("work/app_9",), "슬롯 'work/app_9' 의 대여 기록이 없다"),
    (("work/app_9", "none"), "슬롯 'work/app_9' 의 대여 기록이 없다"),
    (("app", ""), "빈 값은 쓸 수 없다"),
    (("app", "   "), "빈 값은 쓸 수 없다"),
    (("work/app_1", ""), "빈 값은 쓸 수 없다"),
    (("app", "inherit"), "저장소 값에는 `inherit` 를 쓸 수 없다"),
    (("app", "command: a | b"), "파이프 문자"),
    (("app", "make test"), "모르는 검증 방법 'make test'"),
    (("app", "user"), "사용자 확인은 다음 판"),
    (("app", "command+user: make"), "사용자 확인은 다음 판"),
    (("app", "command:"), "명령이 비었다"),
    (("app", "command: a\nb"), "줄바꿈"),
    (("work/app_1", "Command: x"), "모르는 검증 방법 'Command'"),
    (("work/app_1", "none: x"), "명령을 받지 않는다"),
])
def test_refusals_change_no_file(env, capsys, argv, words):
    before = _snapshot(env)
    assert _run(env, *argv) == 1
    captured = capsys.readouterr()
    assert captured.err.startswith("[중단] ")
    assert words in captured.err
    assert _snapshot(env) == before
    assert env.syncs == []


def test_view_stops_on_a_hand_edited_bad_repo_cell(env, capsys):
    env.areas.write_bytes(_AREAS_TEXT.replace(
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |",
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner | verify |").replace(
        "| app |  | git@h:me/app.git | make old | me | main |  | me |",
        "| app |  | git@h:me/app.git | make old | me | main |  | me | pytest -q |").encode("utf-8"))
    before = _snapshot(env)
    assert _run(env, "app") == 1
    err = capsys.readouterr().err
    assert "[중단] app 의 저장소 값 'pytest -q'" in err and "pm-config verify app <값>" in err
    assert _run(env, "work/app_1") == 1
    assert "pm-config verify app <값>" in capsys.readouterr().err
    # 틀린 옛 값은 새 값으로 덮어 고칠 수 있다(쓰기는 새 값만 파서에 넣는다).
    assert _run(env, "app", "none") == 0
    assert "app  pytest -q → none" in capsys.readouterr().out
    assert _snapshot(env) != before


def test_view_stops_on_a_hand_edited_bad_slot_value(env, capsys):
    data = json.loads(env.leases_file.read_text(encoding="utf-8"))
    data["leases"][0]["verify"] = "pytest -q"
    env.leases_file.write_text(json.dumps(data), encoding="utf-8")
    assert _run(env, "work/app_1") == 1
    err = capsys.readouterr().err
    assert "work/app_1 의 슬롯 값 'pytest -q'" in err and "pm-config verify work/app_1 <값>" in err
    assert _run(env, "app") == 1
    assert "pm-config verify work/app_1 <값>" in capsys.readouterr().err


def test_duplicate_repo_rows_refuse_the_write(env, capsys):
    env.areas.write_bytes(_AREAS_TEXT.replace(
        "\r\n\r\n끝 글.", "\r\n| app |  | git@h:me/app2.git |  | me | main |  | me |\r\n\r\n끝 글.")
        .encode("utf-8"))
    before = _snapshot(env)
    assert _run(env, "app", "none") == 1
    assert "행이 2개 있다(중복)" in capsys.readouterr().err
    assert _snapshot(env) == before
    assert env.syncs == []


@pytest.mark.parametrize("argv", [[], ["app", "command:", "make", "test"]])
def test_argument_count_is_an_argparse_error(env, argv):
    with pytest.raises(SystemExit) as excinfo:
        config_cmd.main(env.home, ["verify", *argv])
    assert excinfo.value.code == 2


# ── repo add 직후 ───────────────────────────────────────────────────────────


class _CloneFake:
    """repo add 의 git 호출 대역 — clone·HEAD 해소만 흉내낸다(네트워크 0)."""

    def __call__(self, argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return 0, "true\n"
        if "rev-parse" in argv and "--verify" in argv and argv[-1] == "HEAD":
            return 0, "0123abc\n"
        if "symbolic-ref" in argv:
            return 0, "refs/heads/main\n"
        return 0, ""


def test_repo_add_leaves_the_repo_unset(env, monkeypatch, capsys):
    monkeypatch.setattr(repo_protection, "_install_protected_hook_reporting", lambda *a, **k: True)
    monkeypatch.setattr(repo_protection, "_warn_missing_protected_branches", lambda *a, **k: None)
    rc = config_repo.cmd_repo_add(
        env.home, argparse.Namespace(name="svc", git="git@h:me/svc.git", owner="me", base=None),
        clone_runner=_CloneFake(), repos_dir=env.root / ".repos")
    assert rc == 0
    capsys.readouterr()
    assert _run(env, "svc") == 0
    assert "저장소 svc 검증 값: (정하지 않음)" in capsys.readouterr().out
