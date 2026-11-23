"""갱신 끝 단계의 슬롯 이름 브랜치 정리 (T-1065).

옛 `create_slot` 은 슬롯마다 같은 이름의 브랜치(`<repo>_<N>`)와 부모 기록(`branch.<repo>_<N>.pm-parent`·
`pm-fork`)을 만들었고, 슬롯을 작업 브랜치로 옮긴 뒤 제거하면 그 브랜치가 공용 저장소에 남았다.
`update_finish.drop_slot_name_branches` 가 이미 설치한 곳의 잔존분을 슬롯 제거와 같은 판정
(`branch_store.delete_branch_by_rule`)으로 정리한다. 실제 git 저장소(임시 폴더의 bare 와 작업 폴더)로 잰다.
"""
from __future__ import annotations

import ast
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from _git import commit_env
from pm_engine.app import update_finish

_GIT = shutil.which("git")
pytestmark = pytest.mark.skipif(_GIT is None, reason="git 바이너리 없음")

REPO = Path(__file__).resolve().parents[1]
UPDATE_CMD = REPO / ".project_manager" / "tools" / "pm_engine" / "cli" / "update_cmd.py"


def _git(cwd: Path, *argv: str) -> str:
    done = subprocess.run([_GIT, "-C", str(cwd), *argv], capture_output=True, text=True,
                          encoding="utf-8", errors="replace", env=commit_env(), check=False)
    assert done.returncode == 0, f"git {' '.join(argv)} (rc={done.returncode}): {done.stderr}"
    return done.stdout


def _record_parent(bare: Path, branch: str, parent: str, fork: str) -> None:
    _git(bare, "config", f"branch.{branch}.pm-parent", parent)
    _git(bare, "config", f"branch.{branch}.pm-fork", fork)


def _state(bare: Path) -> tuple[str, str]:
    """공용 저장소의 브랜치 목록(이름·끝 커밋)과 `branch.*` 설정 — 쓰기 여부 비교용."""
    refs = _git(bare, "for-each-ref", "--format=%(refname:short) %(objectname)", "refs/heads")
    config = subprocess.run([_GIT, "-C", str(bare), "config", "--get-regexp", r"^branch\."],
                            capture_output=True, text=True, encoding="utf-8").stdout
    return refs, config


def _branches(bare: Path) -> set[str]:
    return set(_git(bare, "for-each-ref", "--format=%(refname:short)", "refs/heads").split())


def _branch_config(bare: Path, branch: str) -> list[str]:
    done = subprocess.run([_GIT, "-C", str(bare), "config", "--get-regexp", rf"^branch\.{re.escape(branch)}\."],
                          capture_output=True, text=True, encoding="utf-8")
    return done.stdout.splitlines()


@pytest.fixture
def leftover_home(tmp_path):
    """옛 엔진이 남긴 모양의 홈 — `.repos/A.git` 에 판정 경우마다 브랜치 하나.

    - A_7  : 끝 커밋 = 갈라진 커밋(main 에 합쳐짐) · 부모 기록 있음 → 삭제
    - A_8  : 부모 밖 커밋 1개 · 부모 기록 있음 → 보존(합쳐지지 않음)
    - A_9  : 합쳐짐 · 부모 기록 있음 · 작업 폴더 `work/A_9` 가 체크아웃 → 판정하지 않음
    - A_10 : 합쳐짐 · 부모 기록 없음(v1.8.0 전 생성분) → 보존(부모 기록 없음)
    - A_x1·A_01 : 합쳐짐 · 부모 기록 있음 · 이름 모양이 `A_<숫자>` 가 아님 → 후보 아님
    """
    home = tmp_path / "home"
    (home / ".project_manager" / ".local").mkdir(parents=True)
    origin = tmp_path / "A-origin"
    origin.mkdir()
    _git(origin, "init", "-q", "-b", "main")
    (origin / "README.md").write_text("seed\n", encoding="utf-8")
    _git(origin, "add", "README.md")
    _git(origin, "commit", "-q", "-m", "init")
    bare = home / ".repos" / "A.git"
    bare.parent.mkdir(parents=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))
    _git(bare, "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
    _git(bare, "fetch", "-q", "origin")
    main_tip = _git(bare, "rev-parse", "main").strip()

    for name in ("A_7", "A_9", "A_x1", "A_01"):
        _git(bare, "branch", name, "main")
        _record_parent(bare, name, "main", main_tip)
    tree = _git(bare, "rev-parse", "main^{tree}").strip()
    ahead = _git(bare, "commit-tree", tree, "-p", main_tip, "-m", "slot work").strip()
    _git(bare, "update-ref", "refs/heads/A_8", ahead)
    _record_parent(bare, "A_8", "main", main_tip)
    _git(bare, "branch", "A_10", "main")
    _git(bare, "worktree", "add", "-q", str(home / "work" / "A_9"), "A_9")
    return home, bare


def test_dry_run_names_candidates_and_writes_nothing(leftover_home, capsys):
    """`write=False` — 후보(이름 모양 일치 · 체크아웃 안 됨) 수를 돌려주고 이름만 알린다. git 쓰기 0."""
    home, bare = leftover_home
    before = _state(bare)

    assert update_finish.drop_slot_name_branches(home, write=False) == 3

    assert _state(bare) == before
    assert capsys.readouterr().out == "[dry-run] 슬롯 이름 브랜치 판정 예정 (A): A_10, A_7, A_8\n"


def test_write_deletes_only_merged_slot_name_branch_with_its_config(leftover_home, capsys):
    """`write=True` — 합쳐진 `A_7` 과 `branch.A_7.*` 만 사라지고, 커밋 얹힌 것·부모 기록 없는 것은 보존(보존 기록
    없음), 체크아웃된 것·이름 모양이 다른 것은 손대지 않는다. 재실행은 지우는 것이 0이다."""
    home, bare = leftover_home
    kept_before = {name: (_git(bare, "rev-parse", name).strip(), _branch_config(bare, name))
                   for name in ("A_8", "A_9", "A_10", "A_x1", "A_01")}

    assert update_finish.drop_slot_name_branches(home, write=True) == 1

    assert "A_7" not in _branches(bare)
    assert _branch_config(bare, "A_7") == []
    for name, (tip, config) in kept_before.items():
        assert _git(bare, "rev-parse", name).strip() == tip, name
        assert _branch_config(bare, name) == config, name
    out = capsys.readouterr().out
    assert "브랜치 A_7 삭제 (부모 origin/main 에 다 합쳐짐)" in out
    assert "브랜치 A_8 보존 (부모 origin/main 에 합쳐지지 않은 커밋 1개" in out
    assert "브랜치 A_10 보존 (부모 기록 없음" in out
    assert "A_9" not in out and "A_x1" not in out and "A_01" not in out

    after_first = _state(bare)
    assert update_finish.drop_slot_name_branches(home, write=True) == 0
    assert _state(bare) == after_first


def test_home_without_shared_repositories_is_untouched(tmp_path, capsys):
    """`.repos` 가 없는 홈 — 반환 0 · 출력 0."""
    home = tmp_path / "home"
    (home / ".project_manager").mkdir(parents=True)
    assert update_finish.drop_slot_name_branches(home, write=True) == 0
    assert update_finish.drop_slot_name_branches(home, write=False) == 0
    assert capsys.readouterr().out == ""


def test_update_completion_calls_cleanup_at_every_finish_site():
    """갱신 끝 단계(변경 0·dry-run·적용)의 세 자리 모두 기존 마무리 호출 바로 뒤에서 같은 `write` 값으로 정리를 부른다."""
    tree = ast.parse(UPDATE_CMD.read_text(encoding="utf-8"))
    sites = []
    for node in ast.walk(tree):
        body = getattr(node, "body", None)
        if not isinstance(body, list):
            continue
        calls = [statement.value for statement in body
                 if isinstance(statement, ast.Expr) and isinstance(statement.value, ast.Call)
                 and isinstance(statement.value.func, ast.Attribute)]
        names = [call.func.attr for call in calls]
        for index, name in enumerate(names[:-1]):
            if name == "fill_self_repo_row":
                following = calls[index + 1]
                assert following.func.attr == "drop_slot_name_branches"
                assert ast.dump(following.keywords[0].value) == ast.dump(calls[index].keywords[0].value)
                sites.append(ast.unparse(following.keywords[0].value))
    assert sorted(sites) == ["False", "True", "not args.dry_run"]
