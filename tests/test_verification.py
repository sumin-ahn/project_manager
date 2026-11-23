"""검증 방법 해소·대상 트리 판정·실행 `app.verification` (T-1069 · ADR-0110).

- `resolve` 는 실제 `areas.md`(8열 머리에 `areas_set_cell` 로 `verify` 를 씀)와 실제 대여 기록으로 돈다.
- `tree_target` 은 실제 git(`git init`·`git remote add origin`·`git init --bare .repos/<repo>.git`)으로
  설계 문서 3.5.2절의 PM 홈 형상 다섯 행과 "맞는 행 둘 이상이면 멈춤" 을 본다.
- `run` 은 `sys.executable -c` 명령으로 종료 코드와 실행 폴더를 본다(Windows 에서도 도는 명령).
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

from _git import commit_env
from pm_engine.app import areas_registry, verification
from pm_engine.domain import verify_rules, worktree_records
from pm_engine.infra import pm_paths, pool_store

_EIGHT_COLUMN_HEADER = (
    "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n")


def _git(cwd: Path, *argv: str) -> str:
    done = subprocess.run(["git", *argv], cwd=str(cwd), capture_output=True, text=True,
                          env=commit_env(), check=True)
    return done.stdout


def _home(root: Path) -> Path:
    (root / ".project_manager" / ".local").mkdir(parents=True, exist_ok=True)
    return root


def _git_home(root: Path, *, origin: str | None = None) -> Path:
    home = _home(root)
    _git(home, "init", "-q", "-b", "main")
    if origin is not None:
        _git(home, "remote", "add", "origin", origin)
    return home


def _areas(home: Path, rows: list[tuple[str, str]]) -> None:
    """(repo, git) 행으로 8열 areas.md 를 쓴다."""
    body = "".join(f"| {repo} |  | {git} |  | me | main |  | me |\n" for repo, git in rows)
    (home / ".project_manager" / "areas.md").write_text(_EIGHT_COLUMN_HEADER + body, encoding="utf-8")


def _bare(home: Path, repo: str) -> None:
    bare = home / ".repos" / f"{repo}.git"
    bare.mkdir(parents=True)
    _git(bare, "init", "-q", "--bare")


def _leases(home: Path, *leases: worktree_records.Lease) -> None:
    h = pm_paths.home_at(home)
    pm_paths.leases_file(h).write_text('{"leases": [], "tasks": []}\n', encoding="utf-8")
    with pool_store._lease_lock(h):
        pool_store._write_records(h, list(leases))


def _lease(slot: str, repo: str, verify: str | None = None) -> worktree_records.Lease:
    return worktree_records.Lease(slot=slot, repo=repo, session="", started="t", state="idle",
                                  verify=verify)


# ── resolve — 슬롯 다음 저장소 ────────────────────────────────────────────────


@pytest.mark.parametrize("slot_value, repo_value, rendered, source", [
    ("command: make slot", "command: make repo", "command: make slot", "slot"),
    ("none", None, "none", "slot"),
    (None, "command: make repo", "command: make repo", "repo"),
    (None, None, None, None),
])
def test_resolve_two_layers(tmp_path, slot_value, repo_value, rendered, source):
    home = _home(tmp_path)
    _areas(home, [("app", "git@h:me/app.git")])
    h = pm_paths.home_at(home)
    if repo_value is not None:
        areas_registry.areas_set_cell(h, "app", "verify", repo_value)
        assert (home / ".project_manager" / "areas.md").read_text(encoding="utf-8").splitlines()[0] \
            == "| repo | prefix | git | verify | owner | base | protected | area_owner |"
    _leases(home, _lease("work/app_1", "app", slot_value))

    resolved = verification.resolve(h, "app", "work/app_1")

    assert resolved.source == source
    assert (None if resolved.value is None else verify_rules.render(resolved.value)) == rendered


def test_resolve_slot_none_hides_the_repo_command(tmp_path):
    home = _home(tmp_path)
    _areas(home, [("app", "git@h:me/app.git")])
    h = pm_paths.home_at(home)
    areas_registry.areas_set_cell(h, "app", "verify", "command: make check")
    _leases(home, _lease("work/app_1", "app", "none"))
    assert verification.resolve(h, "app", "work/app_1") == verify_rules.Resolved(
        verify_rules.VerifyValue("none"), "slot")
    assert verification.resolve(h, "app", None).source == "repo"


def test_resolve_stops_on_a_bad_slot_value_and_names_the_fix(tmp_path):
    home = _home(tmp_path)
    _areas(home, [("app", "git@h:me/app.git")])
    h = pm_paths.home_at(home)
    areas_registry.areas_set_cell(h, "app", "verify", "command: make check")
    _leases(home, _lease("work/app_1", "app", "make test"))
    with pytest.raises(verify_rules.VerifyNotationError) as excinfo:
        verification.resolve(h, "app", "work/app_1")
    message = str(excinfo.value)
    assert "work/app_1" in message and "pm-config verify work/app_1 <값>" in message


def test_resolve_stops_on_a_bad_repo_value_and_names_the_repo(tmp_path):
    home = _home(tmp_path)
    (home / ".project_manager" / "areas.md").write_text(
        "| repo | git | verify |\n|---|---|---|\n| app | g | pytest -q |\n", encoding="utf-8")
    with pytest.raises(verify_rules.VerifyNotationError) as excinfo:
        verification.resolve(pm_paths.home_at(home), "app", None)
    assert "pm-config verify app <값>" in str(excinfo.value)


def test_resolve_does_not_read_the_old_names(tmp_path):
    """옛 저장 이름(`test_cmd` 칸·대여 행 `test_cmd`·local.conf `test.cmd`)은 읽지 않는다."""
    home = _home(tmp_path)
    (home / ".project_manager" / "areas.md").write_text(
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        "| app |  | g | make old | me | main |  | me |\n", encoding="utf-8")
    (home / ".project_manager" / "local.conf").write_text("test.cmd=make conf\n", encoding="utf-8")
    old = worktree_records.Lease(slot="work/app_1", repo="app", session="", started="t",
                                 state="idle", extra={"test_cmd": "make lease"})
    _leases(home, old)
    assert verification.resolve(pm_paths.home_at(home), "app", "work/app_1") == \
        verify_rules.Resolved(None, None)


def test_resolve_missing_lease_is_a_key_error(tmp_path):
    home = _home(tmp_path)
    _areas(home, [("app", "g")])
    _leases(home, _lease("work/app_1", "app"))
    with pytest.raises(KeyError):
        verification.resolve(pm_paths.home_at(home), "app", "work/app_9")


# ── self_repo_git — 브랜치를 보지 않는 PM 홈 좌표 ──────────────────────────────


def test_self_repo_git_origin_and_path_and_not_top(tmp_path):
    with_origin = _git_home(tmp_path / "a", origin="git@h:me/a.git")
    assert areas_registry.self_repo_git(pm_paths.home_at(with_origin)) == "git@h:me/a.git"
    without_origin = _git_home(tmp_path / "b")
    assert areas_registry.self_repo_git(pm_paths.home_at(without_origin)) == str(without_origin)
    nested = _home(without_origin / "inner")
    assert areas_registry.self_repo_git(pm_paths.home_at(nested)) is None
    plain = _home(tmp_path / "c")
    assert areas_registry.self_repo_git(pm_paths.home_at(plain)) is None


# ── tree_target — PM 홈 형상 다섯 행 ──────────────────────────────────────────


def test_split_home_like_this_pm_home_is_not_a_target(tmp_path):
    """폴더 이름과 제품 행 이름이 같아도(`project_manager`) 폴더 이름으로 맞추지 않는다."""
    home = _git_home(tmp_path / "project_manager",
                     origin="git@github.com:me/project_manager_dev.git")
    _areas(home, [("project_manager", "git@github.com:me/project_manager.git")])
    _bare(home, "project_manager")
    assert verification.tree_target(pm_paths.home_at(home), home) is None


def test_split_home_with_own_row_is_not_a_target(tmp_path):
    home = _git_home(tmp_path / "home", origin="git@h:me/home.git")
    _areas(home, [("home", "git@h:me/home.git"), ("app", "git@h:me/app.git")])
    _bare(home, "app")
    assert verification.tree_target(pm_paths.home_at(home), home) is None


def test_embedded_home_with_slots_is_its_own_row(tmp_path):
    home = _git_home(tmp_path / "home", origin="git@h:me/home.git")
    _areas(home, [("home", "git@h:me/home.git")])
    _bare(home, "home")
    assert verification.tree_target(pm_paths.home_at(home), home) == ("home", None)


def test_embedded_home_without_slots_or_origin_matches_its_path(tmp_path):
    home = _git_home(tmp_path / "home")
    _areas(home, [("home", str(home))])
    assert verification.tree_target(pm_paths.home_at(home), home) == ("home", None)


def test_split_home_before_the_first_repo_is_its_own_row(tmp_path):
    home = _git_home(tmp_path / "home", origin="https://h.example/me/home.git")
    _areas(home, [("home", "https://h.example/me/home.git")])
    assert verification.tree_target(pm_paths.home_at(home), home) == ("home", None)


def test_two_rows_naming_the_same_repository_stop(tmp_path):
    home = _git_home(tmp_path / "home", origin="ssh://git@host:22/me/home")
    _areas(home, [("home", "git@host:me/home.git"), ("mirror", "https://host/me/home")])
    with pytest.raises(verification.VerifyTargetError) as excinfo:
        verification.tree_target(pm_paths.home_at(home), home)
    message = str(excinfo.value)
    assert "home" in message and "mirror" in message
    assert "ssh://" not in message                    # 좌표 값은 싣지 않는다


def test_branchless_home_head_is_still_judged(tmp_path):
    """PM 홈 HEAD 가 브랜치 없이 있어도 판정한다 — 자기 행 기록 좌표(브랜치 필요)와 다르다."""
    home = _git_home(tmp_path / "home", origin="git@h:me/home.git")
    (home / "seed.txt").write_text("x\n", encoding="utf-8")
    _git(home, "add", "seed.txt")
    _git(home, "commit", "-q", "-m", "seed")
    _git(home, "checkout", "-q", "--detach")
    _areas(home, [("home", "git@h:me/home.git")])
    h = pm_paths.home_at(home)
    assert areas_registry.self_repo_coordinates(h) is None
    assert verification.tree_target(h, home) == ("home", None)


def test_home_that_is_not_a_git_top_is_not_a_target(tmp_path):
    home = _home(tmp_path / "home")
    _areas(home, [("home", str(home))])
    assert verification.tree_target(pm_paths.home_at(home), home) is None


def test_slot_folder_is_its_lease_row(tmp_path):
    home = _home(tmp_path / "home")
    (home / "work" / "app_1").mkdir(parents=True)
    _leases(home, _lease("work/app_1", "app"))
    h = pm_paths.home_at(home)
    assert verification.tree_target(h, home / "work" / "app_1") == ("app", "work/app_1")
    assert verification.tree_target(h, str(home / "work" / "app_1")) == ("app", "work/app_1")


@pytest.mark.parametrize("relative", ["work/app_1/src", "work/app_9", "docs"])
def test_other_folders_are_errors(tmp_path, relative):
    home = _home(tmp_path / "home")
    (home / relative).mkdir(parents=True)
    _leases(home, _lease("work/app_1", "app"))
    with pytest.raises(verification.VerifyTargetError):
        verification.tree_target(pm_paths.home_at(home), home / relative)


def test_corrupt_lease_records_stop_tree_target_with_the_original_error(tmp_path):
    """손상된 대여 기록은 "대상 아님"(VerifyTargetError)으로 바꾸지 않고 원래 예외로 멈춘다."""
    home = _home(tmp_path / "home")
    (home / "work" / "app_1").mkdir(parents=True)
    pm_paths.leases_file(pm_paths.home_at(home)).write_text('{"leases": "broken"}\n', encoding="utf-8")
    with pytest.raises(ValueError) as excinfo:
        verification.tree_target(pm_paths.home_at(home), home / "work" / "app_1")
    assert not isinstance(excinfo.value, verification.VerifyTargetError)


# ── run — 대상 트리에서 셸 실행, rc 만 ────────────────────────────────────────


def _python(code: str) -> str:
    return f'"{sys.executable}" -c "{code}"'


@pytest.mark.parametrize("code", [0, 1, 3])
def test_run_returns_the_exit_code(tmp_path, code):
    home = _home(tmp_path / "home")
    tree = home / "work" / "app_1"
    tree.mkdir(parents=True)
    rc = verification.run(pm_paths.home_at(home), tree,
                          _python(f"open('ran.txt', 'w').close(); raise SystemExit({code})"))
    assert rc == code
    assert (tree / "ran.txt").is_file()               # 대상 트리에서 돌았다
    assert not (home / "ran.txt").exists()
