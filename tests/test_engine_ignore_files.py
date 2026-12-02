"""엔진이 만드는 파일의 git 무시 — 루트 `.gitignore` 와 전역 git 설정에 기대지 않는다.

설치·하네스 추가·`repo add`·`worktree add`·적용·갱신이 만드는 PC 전용 설정 파일, 바이트코드, bare 저장소 폴더,
작업 폴더가, 루트 `.gitignore` 에 엔진 줄이 없는 홈에서도 `git status --porcelain` 에 나오지 않는다. git 은 전역
설정(`core.excludesFile`·`$XDG_CONFIG_HOME/git/ignore`)을 읽지 않게 돌린다(그 PC 의 전역 무시 줄이 결과를 가리지 않게).
"""
from __future__ import annotations

import datetime
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

from _manager_home import known_ctx_env, make_committed_source
from _opencode_model import SHIPPED_MODEL
from _win_skip import _can_symlink

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
# 엔진 줄이 하나도 없는 사용자 루트 무시 파일(코드 저장소의 흔한 꼴).
USER_IGNORE = "node_modules/\n"
requires_symlink = pytest.mark.skipif(not _can_symlink(), reason="symlink 를 만들 수 없는 환경")


@pytest.fixture(scope="module")
def committed_source(tmp_path_factory):
    return make_committed_source(tmp_path_factory.mktemp("committed-source"))


def _git_env(tmp_path: Path) -> dict:
    empty = tmp_path / "git-global-empty"
    if not empty.exists():
        empty.write_text("", encoding="utf-8")
    xdg = tmp_path / "xdg-empty"
    xdg.mkdir(exist_ok=True)
    env = {**os.environ, "GIT_CONFIG_GLOBAL": str(empty), "XDG_CONFIG_HOME": str(xdg),
           "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
           "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid"}
    env.pop("PYTHONDONTWRITEBYTECODE", None)  # 바이트코드가 실제로 생기는 평소 실행과 같게
    return env


def _git(tmp_path: Path, root: Path, *argv: str) -> subprocess.CompletedProcess:
    completed = subprocess.run(["git", "-C", str(root), *argv], capture_output=True, text=True,
                               encoding="utf-8", errors="replace", env=_git_env(tmp_path))
    assert completed.returncode == 0, f"git {' '.join(argv)}\n{completed.stderr}"
    return completed


def _status(tmp_path: Path, root: Path) -> str:
    return _git(tmp_path, root, "status", "--porcelain", "--untracked-files=all").stdout


def _commit_all(tmp_path: Path, root: Path, message: str) -> None:
    _git(tmp_path, root, "add", "-A")
    _git(tmp_path, root, "commit", "-q", "-m", message)


def _engine(tmp_path: Path, cwd: Path, *argv: str) -> subprocess.CompletedProcess:
    env = known_ctx_env({**_git_env(tmp_path), "PM_NONINTERACTIVE": "1"},
                        native_bin=tmp_path / "known-ctx-native")
    return subprocess.run([sys.executable, *argv], cwd=str(cwd), capture_output=True, text=True,
                          encoding="utf-8", errors="replace", env=env, timeout=300)


def _install(tmp_path: Path, source: Path, dest: Path, *argv: str) -> None:
    run = _engine(tmp_path, tmp_path, str(TOOLS / "pm_import.py"), *argv, "--fill", "manual",
                  "--from", str(source))
    assert run.returncode == 0, run.stdout + run.stderr


def _run_statusline(tmp_path: Path, home: Path) -> None:
    """Claude 상태줄 훅을 한 번 돌린다 — 같은 폴더의 `ctx_guard` 를 import 해 `.claude/__pycache__` 가 생긴다."""
    run = subprocess.run([sys.executable, str(home / ".claude" / "ctx_statusline.py")], cwd=str(home),
                         input="{}", capture_output=True, text=True, encoding="utf-8", errors="replace",
                         env=_git_env(tmp_path), timeout=60)
    assert run.returncode == 0, run.stdout + run.stderr


def test_new_claude_home_hides_engine_files_without_root_ignore_rules(tmp_path, committed_source):
    """새 설치 홈의 루트 무시 파일에 엔진 줄이 없어도 PC 전용 설정 파일·엔진 바이트코드·훅 바이트코드가 git 에 안 보인다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    (home / ".gitignore").write_text(USER_IGNORE, encoding="utf-8")
    _commit_all(tmp_path, home, "base")

    applied = _engine(tmp_path, home, str(home / ".project_manager/tools/pm_config.py"), "apply",
                      "--set", "harness.claude.ctx_window_tokens=150000")
    assert applied.returncode == 0, applied.stdout + applied.stderr
    _run_statusline(tmp_path, home)

    assert (home / ".claude" / "settings.local.json").is_file()
    assert (home / ".claude" / "__pycache__").is_dir()
    assert _git(tmp_path, home, "ls-files", ".claude/settings.local.json").stdout == ""
    assert _status(tmp_path, home) == ""


def test_into_install_keeps_the_projects_gitignore_and_hides_pc_settings(tmp_path, committed_source):
    """자기 `.gitignore` 가 있는 저장소에 `--into` 로 깔면 그 파일은 그대로이고 PC 전용 설정 파일은 커밋에 실리지 않는다."""
    project = tmp_path / "project"
    project.mkdir()
    (project / ".gitignore").write_text(USER_IGNORE, encoding="utf-8")
    (project / "app.js").write_text("console.log(1)\n", encoding="utf-8")
    _git(tmp_path, project, "init", "-q")
    _commit_all(tmp_path, project, "existing project")

    _install(tmp_path, committed_source, project, "--into", str(project), "--harness", "claude")
    _commit_all(tmp_path, project, "PM import")

    assert (project / ".gitignore").read_text(encoding="utf-8") == USER_IGNORE
    assert (project / ".claude" / "settings.local.json").is_file()
    assert _git(tmp_path, project, "ls-files", ".claude/settings.local.json").stdout == ""
    assert _status(tmp_path, project) == ""


def _pool_home(tmp_path: Path, source: Path) -> Path:
    """엔진 줄 없는 루트 무시 파일로 커밋한 claude 홈 + 원본 저장소 하나를 `repo add`·`worktree add` 한 상태."""
    home = tmp_path / "home"
    _install(tmp_path, source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    (home / ".gitignore").write_text(USER_IGNORE, encoding="utf-8")
    _git(tmp_path, home, "config", "user.email", "t@example.invalid")
    _commit_all(tmp_path, home, "base")
    origin = tmp_path / "origin-src"
    origin.mkdir()
    (origin / "app.py").write_text("print(1)\n", encoding="utf-8")
    _git(tmp_path, origin, "init", "-q")
    _commit_all(tmp_path, origin, "init")
    bare = tmp_path / "origin.git"
    _git(tmp_path, tmp_path, "clone", "-q", "--bare", str(origin), str(bare))
    tool = str(home / ".project_manager/tools/pm_config.py")
    added = _engine(tmp_path, home, tool, "repo", "add", "app", "--git", str(bare))
    assert added.returncode == 0, added.stdout + added.stderr
    slot = _engine(tmp_path, home, tool, "worktree", "add", "app", "--user-ack", "app")
    assert slot.returncode == 0, slot.stdout + slot.stderr
    _git(tmp_path, home, "add", ".project_manager/areas.md")
    _git(tmp_path, home, "commit", "-q", "-m", "register app")
    return home


def test_pool_folders_stay_out_of_git_status_without_root_ignore_rules(tmp_path, committed_source):
    """`repo add` 의 bare 저장소 폴더와 `worktree add` 의 작업 폴더는 그 안의 `.gitignore`(`*`)가 git 에서 뺀다."""
    home = _pool_home(tmp_path, committed_source)

    assert (home / ".repos" / ".gitignore").read_text(encoding="utf-8") == "*\n"
    assert (home / "work" / ".gitignore").read_text(encoding="utf-8") == "*\n"
    assert _status(tmp_path, home) == ""
    assert _status(tmp_path, home / "work" / "app_1") == ""


def test_update_hides_pool_folders_made_before_the_ignore_files(tmp_path, committed_source):
    """폴더 안 무시 파일이 없던 때 만든 `.repos/`·`work/` 는 다음 갱신 한 번이 가리고, 그다음 갱신은 바꾸는 것이 없다."""
    home = _pool_home(tmp_path, committed_source)
    for folder in (".repos", "work"):
        ignore = home / folder / ".gitignore"
        if ignore.exists():
            ignore.unlink()
    tool = str(home / ".project_manager/tools/pm_config.py")

    first = _engine(tmp_path, home, tool, "update")
    assert first.returncode == 0, first.stdout + first.stderr
    assert _status(tmp_path, home) == ""
    second = _engine(tmp_path, home, tool, "update")
    assert second.returncode == 0, second.stdout + second.stderr
    assert "최신 — 변경 없음." in second.stdout, second.stdout
    assert _status(tmp_path, home) == ""


def test_claude_ignore_file_arrives_only_with_the_claude_harness(tmp_path, committed_source):
    """Claude 를 깔지 않은 홈에는 `.claude/.gitignore` 가 없고, 하네스 추가로 Claude 를 얹을 때 함께 깔린다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "opencode", "--name", "Home",
             "--opencode-model", SHIPPED_MODEL)
    assert not (home / ".claude" / ".gitignore").exists()
    (home / ".gitignore").write_text(USER_IGNORE, encoding="utf-8")
    _commit_all(tmp_path, home, "base")

    added = _engine(tmp_path, home, str(home / ".project_manager/tools/pm_config.py"), "add-harness", "claude",
                    "--from", str(committed_source))
    assert added.returncode == 0, added.stdout + added.stderr

    assert (home / ".claude" / ".gitignore").is_file()
    assert (home / ".claude" / "settings.local.json").is_file()
    assert ".claude/settings.local.json" not in _status(tmp_path, home)


def test_tracked_pc_settings_file_stays_tracked(tmp_path, committed_source):
    """사용자가 커밋해 둔 `.claude/settings.local.json` 은 엔진이 추적에서 빼지 않는다 — 적용이 그 파일에 이 PC 값을
    쓰고 git 은 그 변경을 보인다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    (home / ".gitignore").write_text(USER_IGNORE, encoding="utf-8")
    _git(tmp_path, home, "add", "-f", ".claude/settings.local.json")
    _commit_all(tmp_path, home, "base with local settings")

    applied = _engine(tmp_path, home, str(home / ".project_manager/tools/pm_config.py"), "apply",
                      "--set", "harness.claude.ctx_window_tokens=150000")
    assert applied.returncode == 0, applied.stdout + applied.stderr

    assert "✓ 반영: .claude/settings.local.json autoCompactWindow 180000 → 135000" in applied.stdout, applied.stdout
    assert _git(tmp_path, home, "ls-files", ".claude/settings.local.json").stdout == ".claude/settings.local.json\n"
    assert _status(tmp_path, home) == " M .claude/settings.local.json\n"


@requires_symlink
def test_symlinked_work_folder_gets_no_ignore_file(tmp_path, committed_source):
    """작업 폴더가 심볼릭 링크면 `worktree add` 는 전처럼 슬롯을 만들고 링크 너머에 무시 파일을 쓰지 않는다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    _git(tmp_path, home, "config", "user.email", "t@example.invalid")
    _commit_all(tmp_path, home, "base")
    origin = tmp_path / "origin-src"
    origin.mkdir()
    (origin / "app.py").write_text("print(1)\n", encoding="utf-8")
    _git(tmp_path, origin, "init", "-q")
    _commit_all(tmp_path, origin, "init")
    bare = tmp_path / "origin.git"
    _git(tmp_path, tmp_path, "clone", "-q", "--bare", str(origin), str(bare))
    tool = str(home / ".project_manager/tools/pm_config.py")
    added = _engine(tmp_path, home, tool, "repo", "add", "app", "--git", str(bare))
    assert added.returncode == 0, added.stdout + added.stderr
    outside = tmp_path / "other-disk-work"
    outside.mkdir()
    (home / "work").symlink_to(outside, target_is_directory=True)

    slot = _engine(tmp_path, home, tool, "worktree", "add", "app", "--user-ack", "app")

    assert slot.returncode == 0, slot.stdout + slot.stderr
    assert (outside / "app_1").is_dir()
    assert not (outside / ".gitignore").exists()


def test_update_backs_up_an_uncommitted_file_at_a_newly_owned_path(tmp_path, committed_source):
    """갱신이 처음 소유하는 자리(이 홈 manifest 에 아직 없는 `.claude/.gitignore`)에 커밋하지 않은 사용자 파일이
    있으면 덮기 전에 `.pm_import_backups/<날짜>/` 에 둔다. 다음 갱신은 그 자리를 이미 소유해 백업하지 않는다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    _commit_all(tmp_path, home, "base")
    manifest = home / ".project_manager" / "engine.manifest"
    kept = [line for line in manifest.read_text(encoding="utf-8").splitlines(keepends=True)
            if not line.startswith(".claude/.gitignore")]
    manifest.write_text("".join(kept), encoding="utf-8")   # 이 자리를 아직 소유하지 않은 옛 홈
    _git(tmp_path, home, "rm", "-q", "--cached", "--ignore-unmatch", ".claude/.gitignore")
    _git(tmp_path, home, "add", "-A")
    _git(tmp_path, home, "commit", "-q", "--allow-empty", "-m", "home before the engine owns .claude/.gitignore")
    (home / ".claude" / ".gitignore").write_text("scratch/\n", encoding="utf-8")   # 커밋하지 않은 사용자 파일
    tool = str(home / ".project_manager/tools/pm_config.py")

    first = _engine(tmp_path, home, tool, "update")

    assert first.returncode == 0, first.stdout + first.stderr
    backups = list((home / ".pm_import_backups").glob("*/.claude/.gitignore"))
    assert [path.read_text(encoding="utf-8") for path in backups] == ["scratch/\n"]
    assert "  백업: .claude/.gitignore → .pm_import_backups/" in first.stdout, first.stdout
    assert "/settings.local.json" in (home / ".claude" / ".gitignore").read_text(encoding="utf-8")
    second = _engine(tmp_path, home, tool, "update")
    assert second.returncode == 0, second.stdout + second.stderr
    assert "최신 — 변경 없음." in second.stdout, second.stdout
    assert "백업:" not in second.stdout


def _occupy_todays_backup_slot(home: Path, rel: str) -> Path:
    """같은 날 앞선 백업이 `.pm_import_backups/<오늘>/<rel>` 를 이미 차지한 상태를 만든다."""
    earlier = home / ".pm_import_backups" / datetime.date.today().isoformat() / rel
    earlier.parent.mkdir(parents=True, exist_ok=True)
    earlier.write_text("earlier backup\n", encoding="utf-8")
    return earlier


def test_backup_line_names_the_path_actually_written(tmp_path, committed_source):
    """같은 날 같은 경로의 백업이 이미 있으면 갱신의 `백업:` 줄은 실제로 쓴 자리(`.1`)를 보이고, 그 자리에 덮기 전
    글이 있다. 앞선 백업은 그대로다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    _commit_all(tmp_path, home, "base")
    manifest = home / ".project_manager" / "engine.manifest"
    kept = [line for line in manifest.read_text(encoding="utf-8").splitlines(keepends=True)
            if not line.startswith(".claude/.gitignore")]
    manifest.write_text("".join(kept), encoding="utf-8")   # 이 자리를 아직 소유하지 않은 옛 홈
    _git(tmp_path, home, "rm", "-q", "--cached", "--ignore-unmatch", ".claude/.gitignore")
    _git(tmp_path, home, "add", "-A")
    _git(tmp_path, home, "commit", "-q", "--allow-empty", "-m", "home before the engine owns .claude/.gitignore")
    (home / ".claude" / ".gitignore").write_text("scratch/\n", encoding="utf-8")   # 커밋하지 않은 사용자 파일
    earlier = _occupy_todays_backup_slot(home, ".claude/.gitignore")

    run = _engine(tmp_path, home, str(home / ".project_manager/tools/pm_config.py"), "update")

    assert run.returncode == 0, run.stdout + run.stderr
    shown = re.findall(r"^  백업: \.claude/\.gitignore → (\S+)$", run.stdout, re.MULTILINE)
    assert len(shown) == 1, run.stdout
    assert shown[0].endswith("/.claude/.gitignore.1"), shown
    assert (home / shown[0]).read_text(encoding="utf-8") == "scratch/\n"
    assert earlier.read_text(encoding="utf-8") == "earlier backup\n"


def test_install_backup_plan_line_names_the_path_actually_written(tmp_path, committed_source):
    """같은 날 같은 경로의 백업이 이미 있으면 재설치 계획의 `[backup+copy] … (→ …)` 는 실제로 쓰는 자리(`.1`)를 보이고,
    그 자리에 덮기 전 글이 있다."""
    home = tmp_path / "home"
    _install(tmp_path, committed_source, home, "--new", str(home), "--harness", "claude", "--name", "Home")
    _commit_all(tmp_path, home, "base")
    (home / ".claude" / ".gitignore").write_text("scratch/\n", encoding="utf-8")   # 커밋 뒤 고친 파일
    earlier = _occupy_todays_backup_slot(home, ".claude/.gitignore")

    run = _engine(tmp_path, tmp_path, str(TOOLS / "pm_import.py"), "--into", str(home), "--harness", "claude",
                  "--fill", "manual", "--from", str(committed_source))

    assert run.returncode == 0, run.stdout + run.stderr
    shown = re.findall(r"^  \[backup\+copy\] \S*\.claude/\.gitignore  \(→ (\S+)\)$", run.stdout, re.MULTILINE)
    assert len(shown) == 1, run.stdout
    assert shown[0].endswith("/.claude/.gitignore.1"), shown
    assert (home / shown[0]).read_text(encoding="utf-8") == "scratch/\n"
    assert earlier.read_text(encoding="utf-8") == "earlier backup\n"
