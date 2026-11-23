"""PM 홈 pre-push 훅(rev 5)의 형상별 실제 git push (T-1074 · ADR-0110 설계 3.5.2절).

PM 홈 훅은 `regression check --cwd .`(실패면 `regression run --cwd .`) 다음 `lint --blocking` 을 부른다.
PM 홈을 검증할지는 시험 폴더가 아니라 엔진 판정(`verification.tree_target`)이 정한다. 그래서 모든 홈에
`tests/` 폴더를 두고, 형상(원격 주소·`areas.md` 행·`.repos/*.git` 풀)만 바꿔 결과를 본다.

- 홈마다 실제 엔진 사본(`.project_manager/tools`)·`git init`·origin bare 를 두고 엔진의
  `pre_push_hook.install_pre_push_hook` 으로 훅을 깐다. push 는 실제 `git push origin main` 이다.
- 훅의 인터프리터는 PATH 맨 앞 `python3` 대역(이 시험의 인터프리터로 넘김)이다.
- git 설정은 시험 폴더로 격리한다(`GIT_CONFIG_GLOBAL`·`GIT_CONFIG_SYSTEM`). 모든 쓰기는 `tmp_path` 안이다.
- 검증 명령은 `"<sys.executable>" -c "…"` 꼴이다(저장소 칸에는 `|` 를 쓸 수 없다).
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from pm_engine.infra import pm_paths, pre_push_hook, python_env

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"

pytestmark = pytest.mark.skipif(
    shutil.which("git") is None or shutil.which("sh") is None,
    reason="git 또는 sh 부재(PM 홈 훅 실제 push 불가)")

_AREAS_HEADER = (
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner | verify |\n"
    "|---|---|---|---|---|---|---|---|---|\n")
_GREEN = f'command: "{sys.executable}" -c "raise SystemExit(0)"'
_RED = f'command: "{sys.executable}" -c "raise SystemExit(1)"'
_NOT_A_TARGET = "regression: 검증 대상 아님(PM 홈이 담은 등록 저장소가 없다)"


@pytest.fixture
def push_env(tmp_path, monkeypatch):
    """격리한 git 설정 + PATH 맨 앞 `python3` 대역. 설치(같은 프로세스)도 같은 git 설정을 본다."""
    bin_dir = tmp_path / "python3-first-bin"
    bin_dir.mkdir()
    shim = bin_dir / "python3"
    shim.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n', encoding="utf-8")
    shim.chmod(0o755)
    isolated = {
        "GIT_CONFIG_GLOBAL": str(tmp_path / "global.gitconfig"),
        "GIT_CONFIG_SYSTEM": str(tmp_path / "system.gitconfig"),
    }
    for name, value in isolated.items():
        monkeypatch.setenv(name, value)
    env = dict(os.environ)
    env.update(isolated)
    env.update({
        "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
        "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
        "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
        "PYTHONUTF8": "1",
    })
    monkeypatch.setattr(python_env, "_detect_py", lambda: "python3")
    return env


def _git(cwd: Path, env: dict, *argv: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *argv], cwd=str(cwd), env=env, capture_output=True,
                          text=True, encoding="utf-8", errors="replace")


def _ok(done: subprocess.CompletedProcess) -> subprocess.CompletedProcess:
    assert done.returncode == 0, done.stdout + done.stderr
    return done


def _home(root: Path, env: dict, *, folder: str = "home", origin: str = "home.git") -> tuple[Path, Path]:
    """엔진 사본·`tests/`·origin bare 를 갖춘 PM 홈 git 저장소와 엔진이 깐 현행 훅."""
    home = root / folder
    shutil.copytree(TOOLS, home / ".project_manager" / "tools",
                    ignore=shutil.ignore_patterns("__pycache__"))
    (home / ".project_manager" / ".local").mkdir(parents=True)
    (home / "tests").mkdir()
    (home / "tests" / "test_seed.py").write_text("def test_seed():\n    assert True\n",
                                                 encoding="utf-8")
    (home / "README.md").write_text("seed\n", encoding="utf-8")
    (home / ".gitignore").write_text(".project_manager/.local/\n.repos/\n__pycache__/\n",
                                     encoding="utf-8")
    origin_bare = root / origin
    _ok(_git(root, env, "init", "-q", "-b", "main", str(home)))
    _ok(_git(root, env, "init", "-q", "--bare", str(origin_bare)))
    _ok(_git(home, env, "remote", "add", "origin", str(origin_bare)))
    _ok(_git(home, env, "add", "-A"))
    _ok(_git(home, env, "commit", "-qm", "seed"))
    assert pre_push_hook.install_pre_push_hook(pm_paths.home_at(home)) is True
    return home, origin_bare


def _areas(home: Path, rows: list[tuple[str, str, str]]) -> None:
    """`(행 이름, git 칸, verify 칸)` 행으로 9열 areas.md 를 쓴다."""
    body = "".join(f"| {name} |  | {git} |  | me | main |  | me | {verify} |\n"
                   for name, git, verify in rows)
    (home / ".project_manager" / "areas.md").write_text(_AREAS_HEADER + body, encoding="utf-8")


def _pool(home: Path, env: dict, name: str) -> None:
    """풀 자리 `.repos/<name>.git` 에 bare 하나."""
    _ok(_git(home, env, "init", "-q", "--bare", str(home / ".repos" / f"{name}.git")))


def _push(home: Path, env: dict, label: str) -> subprocess.CompletedProcess:
    """새 커밋을 만들어(push 가 ref 를 실제로 옮겨야 훅이 돈다) `git push origin main`."""
    (home / f"{label}.txt").write_text(f"{label}\n", encoding="utf-8")
    _ok(_git(home, env, "add", "-A"))
    _ok(_git(home, env, "commit", "-qm", label))
    return _git(home, env, "push", "-q", "origin", "main")


def _remote_main(origin: Path, env: dict) -> str | None:
    done = _git(origin, env, "rev-parse", "--verify", "-q", "main")
    return done.stdout.strip() if done.returncode == 0 else None


def _head(home: Path, env: dict) -> str:
    return _ok(_git(home, env, "rev-parse", "HEAD")).stdout.strip()


def _regression_record(home: Path) -> Path:
    return home / ".project_manager" / ".local" / "regression.json"


# ── 분리 형상 — 검증을 돌리지 않고 lint 만 본다 ─────────────────────────────────

def test_split_home_shaped_like_this_pm_home_is_not_verified(tmp_path, push_env):
    """폴더 이름과 같은 이름의 제품 행(다른 git 칸·red 값)과 그 풀이 있어도 PM 홈 push 는 검증하지 않는다."""
    home, origin = _home(tmp_path, push_env, folder="project_manager",
                         origin="project_manager_dev.git")
    _areas(home, [("project_manager", str(tmp_path / "project_manager.git"), _RED)])
    _pool(home, push_env, "project_manager")

    push = _push(home, push_env, "split-like-this-home")

    output = push.stdout + push.stderr
    assert push.returncode == 0, output
    assert _NOT_A_TARGET in output
    assert _remote_main(origin, push_env) == _head(home, push_env)
    assert not _regression_record(home).exists()


def test_split_home_with_its_own_row_is_not_verified(tmp_path, push_env):
    """자기 행(git 칸 = origin, red 값)이 있어도 풀에 자기 bare 가 없으면 검증 대상이 아니다."""
    home, origin = _home(tmp_path, push_env)
    _areas(home, [("home", str(origin), _RED),
                  ("app", str(tmp_path / "app.git"), "")])
    _pool(home, push_env, "app")

    push = _push(home, push_env, "split-own-row")

    output = push.stdout + push.stderr
    assert push.returncode == 0, output
    assert _NOT_A_TARGET in output
    assert _remote_main(origin, push_env) == _head(home, push_env)
    assert not _regression_record(home).exists()


def test_home_without_areas_is_not_verified(tmp_path, push_env):
    """`areas.md` 가 없는 홈(옛 한 트리 설치 모양)은 자기 행이 없어 검증 대상이 아니다(lint 만)."""
    home, origin = _home(tmp_path, push_env)

    push = _push(home, push_env, "no-areas")

    output = push.stdout + push.stderr
    assert push.returncode == 0, output
    assert _NOT_A_TARGET in output
    assert _remote_main(origin, push_env) == _head(home, push_env)


# ── 임베드 형상 — 자기 행 값으로 검증한다 ──────────────────────────────────────

@pytest.mark.parametrize("with_pool", [False, True], ids=["no-pool", "own-bare-in-pool"])
@pytest.mark.parametrize(
    ("verify", "accepted", "expected_text"),
    [
        ("", False, "pm-config verify home none"),
        ("none", True, "regression: 검증 없음(출처: 저장소)"),
        (_RED, False, "regression: fail (rc=1)"),
        (_GREEN, True, "regression: pass (rc=0)"),
    ],
    ids=["unset", "none", "red", "green"],
)
def test_embedded_home_is_verified_with_its_own_row(
        tmp_path, push_env, with_pool, verify, accepted, expected_text):
    """자기 행(git 칸 = origin)의 값으로 정하지 않음 거부, 없음 통과, red 거부, green 통과."""
    home, origin = _home(tmp_path, push_env)
    _areas(home, [("home", str(origin), verify)])
    if with_pool:
        _pool(home, push_env, "home")

    push = _push(home, push_env, "embedded")

    output = push.stdout + push.stderr
    assert expected_text in output, output
    if accepted:
        assert push.returncode == 0, output
        assert _remote_main(origin, push_env) == _head(home, push_env)
    else:
        assert push.returncode != 0
        assert _remote_main(origin, push_env) is None


def test_two_matching_rows_refuse_the_push(tmp_path, push_env):
    """PM 홈 git 좌표와 맞는 행이 둘 이상이면 어느 값으로 검증할지 정할 수 없어 거부한다."""
    home, origin = _home(tmp_path, push_env)
    _areas(home, [("home", str(origin), "none"), ("home2", str(origin), "none")])

    push = _push(home, push_env, "two-rows")

    output = push.stdout + push.stderr
    assert push.returncode != 0
    assert "areas.md 행이 둘 이상이다" in output
    assert _remote_main(origin, push_env) is None
