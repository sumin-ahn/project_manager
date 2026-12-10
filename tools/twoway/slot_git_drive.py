"""Python 판 슬롯 git 조작 구동기 (Rust 쪽은 `crates/pm-infra/examples/slot_git_drive.rs`, 출력이 같다. T-1114 설계 13장).

사용: python3 tools/twoway/slot_git_drive.py <엔진 tools 폴더> --home <홈 뿌리> --repo <이름> --out <결과 파일>

홈에는 `.repos/<이름>.git`(원본의 bare clone, `refs/remotes/origin/*` 받기 끝남)이 있어야 한다. 단계를 차례로 돌리고 단계마다
결과를 JSON 한 줄(`{"step", "value"}` 또는 `{"step", "raise", "text"}`, 엔진이 표준 오류에 쓴 글이 있으면 `"stderr"`)로 결과
파일에 쓴다. 단계 사이의 준비 git(브랜치 만들기·커밋 등)은 엔진 밖에서 같은 명령으로 돈다. 시각은 두 판 모두
2026-12-10T00:00:00Z·현지 +09:00 로 고정한다(`clock.now_utc`·`clock._now_local` 을 바꾼다). 잡지 않은 예외는 종료 코드 1 이다.
단계 이름과 값의 꼴은 Rust 구동기와 한 글자도 다르지 않아야 한다.
"""
import argparse
import contextlib
import io
import json
import shutil
import subprocess
import sys
from pathlib import Path

FIXED_UTC = "2026-12-10T00:00:00+00:00"
FIXED_LOCAL = "2026-12-10T09:00:00+09:00"
SLOT = "work/{repo}_1"
SPARSE_SLOT = "work/{repo}_2"
FOLDERS = ["a", "한글 폴더", "sp ace"]
REFUSED_FOLDERS = ["top.txt", "vendor/sub", "nope"]

parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("tools", type=Path)
parser.add_argument("--home", type=Path, required=True)
parser.add_argument("--repo", required=True)
parser.add_argument("--out", type=Path, required=True)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.tools))
from pm_engine.domain import worktree_records  # noqa: E402
from pm_engine.infra import (  # noqa: E402
    branch_store, clock, git, pm_paths, pool_store, slot_snapshot, sparse_checkout, submodule_git, worktree_git,
)

clock.now_utc = lambda: FIXED_UTC
clock._now_local = lambda: FIXED_LOCAL
LINES: list[str] = []


def setup_git(cwd: Path, *args: str) -> str:
    """준비 git(엔진 밖). 실패하면 그 자리에서 끝난다."""
    completed = subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise SystemExit(f"준비 git {args} rc={completed.returncode}: {completed.stderr.decode('utf-8', 'replace')}")
    return completed.stdout.decode("utf-8")


def step(name: str, function) -> None:
    """단계 하나 — 값 또는 예외(이름·글)와 엔진이 표준 오류에 쓴 글."""
    captured = io.StringIO()
    row: dict = {"step": name}
    with contextlib.redirect_stderr(captured):
        try:
            row["value"] = function()
        except (worktree_records.SlotFoldersRefused, branch_store.BranchParentError) as exc:
            row.update({"raise": type(exc).__name__, "text": str(exc)})
    if captured.getvalue():
        row["stderr"] = captured.getvalue()
    LINES.append(json.dumps(row, ensure_ascii=False))


def worktrees(entries) -> list:
    return [[entry.path, entry.slot, entry.branch, entry.detached, entry.bare] for entry in entries]


def deletion(result) -> dict:
    return {"branch": result.branch, "action": result.action, "reason": result.reason, "parent": result.parent,
            "parent_ref": result.parent_ref, "children": result.children, "unmerged_commits": result.unmerged_commits,
            "origin": result.origin, "detail": result.detail}


def statuses(items) -> list:
    return [[item.path, item.kind, item.warning, item.dirty] for item in items]


def received(pair) -> list:
    return [pair[0], pair[1]]


def nothing(function):
    def run():
        function()
        return None
    return run


def main() -> None:
    home = pm_paths.home_at(arguments.home.resolve())
    repo = arguments.repo
    bare = pm_paths.bare_repo_path(home, repo)
    slot = SLOT.format(repo=repo)
    slot_path = pm_paths.slot_path(home, slot)
    sparse_slot = SPARSE_SLOT.format(repo=repo)
    sparse_path = pm_paths.slot_path(home, sparse_slot)
    bare_runner = worktree_git._real_git_runner(bare)

    step("is_valid_bare", lambda: worktree_git._is_valid_bare(bare, runner=bare_runner))
    step("is_valid_bare(clone)", lambda: worktree_git._is_valid_bare(bare, runner=git._real_clone_runner()))
    step("bare_missing_branches", lambda: git._bare_missing_branches(home, repo, ["main", "nope"]))
    step("worktree add", lambda: worktree_git._real_git_runner_interactive(bare, timeout=worktree_git.GIT_TIMEOUT_SECONDS)(
        ["worktree", "add", "--detach", str(slot_path), "origin/main"])[0])
    step("submodule update", lambda: worktree_git._real_git_runner_interactive(slot_path)(
        ["submodule", "update", "--init", "--recursive", "--force"])[0])
    step("list_git_worktrees(repo)", lambda: worktrees(worktree_git.list_git_worktrees(home, repo)))
    step("list_git_worktrees", lambda: worktrees(worktree_git.list_git_worktrees(home)))
    step("git_slot_numbers", lambda: sorted(worktree_git._git_slot_numbers(home, repo)))
    step("worktree_registered", lambda: worktree_git._worktree_registered(home, slot_path, git_runner=bare_runner))
    step("current_branch(분리)", lambda: worktree_git.current_branch(home, slot))
    step("is_dirty(깨끗함)", lambda: worktree_git._is_dirty(slot_path))
    slot_runner = worktree_git._real_git_runner(slot_path)
    step("submodule_statuses", lambda: statuses(submodule_git._submodule_statuses(slot_runner, target=str(slot_path))))
    with pool_store._lease_lock(home):
        pool_store._write_records(home, [worktree_records.Lease(slot=slot, repo=repo, session="t", started="x",
                                                                state="leased")])
    step("record_git_snapshot", lambda: slot_snapshot.record_git_snapshot(home, slot).git)
    step("record_git_snapshot(없는 슬롯)", lambda: slot_snapshot.record_git_snapshot(home, "work/none_1"))

    step("checkout(없는 브랜치)", lambda: received(submodule_git._checkout(slot_path, "t1")))
    setup_git(slot_path, "checkout", "-q", "-b", "t1", "origin/main")
    fork = setup_git(slot_path, "rev-parse", "HEAD").strip()
    step("record_branch_parent", nothing(lambda: branch_store.record_branch_parent("t1", "main", fork, git_runner=slot_runner)))
    step("read_branch_parent", lambda: branch_store.read_branch_parent("t1", git_runner=slot_runner))
    step("branch_children", lambda: branch_store.branch_children("main", git_runner=slot_runner))
    step("parent_ref", lambda: branch_store.parent_ref("main", git_runner=slot_runner))
    step("origin_or_local_base_ref", lambda: branch_store._origin_or_local_base_ref("main", slot=slot, runner=slot_runner))
    step("resolve_base_commit", lambda: branch_store._resolve_base_commit(home, slot, "origin/main"))
    step("slot_parent_status", lambda: branch_store._slot_parent_status("t1", None, git_runner=slot_runner,
                                                                        shared={"refs": {}}))
    step("branch_stash_count", lambda: branch_store._branch_stash_count("t1", branch_store._stash_subjects(slot_runner)))
    step("local_branch_exists", lambda: branch_store._local_branch_exists("t1", git_runner=slot_runner))
    step("branch_protected_upstream", lambda: branch_store._branch_protected_upstream("t1", ["main"], git_runner=slot_runner))
    step("non_branch_ref_kind", lambda: branch_store._non_branch_ref_kind("origin/main", git_runner=slot_runner))
    step("branch_df_conflict", lambda: branch_store._branch_df_conflict("t1/x", git_runner=slot_runner))
    step("branch_checked_out_elsewhere", lambda: branch_store._branch_checked_out_elsewhere(
        home, "t1", f"work/{repo}_9", git_runner=slot_runner))
    step("current_branch(브랜치)", lambda: worktree_git.current_branch(home, slot))
    (slot_path / "a" / "x.txt").write_text("changed\n", encoding="utf-8", newline="\n")
    step("is_dirty(바뀜)", lambda: worktree_git._is_dirty(slot_path))
    setup_git(slot_path, "checkout", "-q", "--", "a/x.txt")

    def delete(name: str, branch: str, acked=frozenset()):
        step(name, lambda: deletion(branch_store.delete_branch_by_rule(home, branch, repo=repo, acked_branches=acked,
                                                                       git_runner=bare_runner)))

    setup_git(slot_path, "checkout", "-q", "--detach")
    delete("delete(합쳐짐)", "t1")
    setup_git(slot_path, "checkout", "-q", "-b", "t2", "origin/main")
    (slot_path / "new.txt").write_text("n\n", encoding="utf-8", newline="\n")
    setup_git(slot_path, "add", "-A")
    setup_git(slot_path, "commit", "-q", "-m", "t2 커밋")
    branch_store.record_branch_parent("t2", "main", fork, git_runner=slot_runner)
    setup_git(slot_path, "checkout", "-q", "--detach")
    delete("delete(합쳐지지 않음)", "t2")
    delete("delete(승인)", "t2", frozenset({"t2"}))
    delete("delete(보호)", "develop")
    setup_git(bare, "symbolic-ref", "HEAD", "refs/heads/release")
    delete("delete(공용 기본)", "release")
    setup_git(bare, "symbolic-ref", "HEAD", "refs/heads/main")
    setup_git(slot_path, "checkout", "-q", "-b", "t3", "origin/main")
    branch_store.record_branch_parent("t3", "main", fork, git_runner=slot_runner)
    setup_git(slot_path, "branch", "t4")
    branch_store.record_branch_parent("t4", "t3", fork, git_runner=slot_runner)
    delete("delete(자식)", "t3")
    setup_git(slot_path, "branch", "t5")
    delete("delete(부모 기록 없음)", "t5")
    branch_store.record_branch_parent("t5", "gone", fork, git_runner=slot_runner)
    delete("delete(부모 사라짐)", "t5")
    branch_store.record_branch_parent("t4", "main", fork, git_runner=slot_runner)
    setup_git(slot_path, "checkout", "-q", "t4")
    delete("delete(다른 작업 폴더가 쥠)", "t4")
    setup_git(slot_path, "checkout", "-q", "--detach")

    step("record_preserved_branch", nothing(lambda: branch_store.record_preserved_branch(
        "t5", slot=slot, reason="unmerged", git_runner=bare_runner)))
    step("preserved_branches", lambda: branch_store.preserved_branches(home))
    step("clear_preserved_branch", nothing(lambda: branch_store.clear_preserved_branch("t5", git_runner=bare_runner)))
    step("preserved_branches(지운 뒤)", lambda: branch_store.preserved_branches(home))

    setup_git(slot_path, "checkout", "-q", "t5")
    step("checkout(있는 브랜치)", lambda: received(submodule_git._checkout(slot_path, "t3")))
    step("resync(깨끗함)", nothing(lambda: submodule_git._resync_submodules_selective(slot_path)))
    (slot_path / "vendor" / "sub" / "s.txt").write_text("dirty\n", encoding="utf-8", newline="\n")
    setup_git(slot_path / "libs" / "한 글", "checkout", "-q", "-b", "dev")
    step("resync(dirty·브랜치)", nothing(lambda: submodule_git._resync_submodules_selective(slot_path)))
    step("submodule_statuses(dirty·브랜치)", lambda: statuses(submodule_git._submodule_statuses(
        slot_runner, target=str(slot_path))))

    step("worktree add(폴더 제한)", lambda: worktree_git._real_git_runner_interactive(
        bare, timeout=worktree_git.GIT_TIMEOUT_SECONDS)(
        ["worktree", "add", "--no-checkout", "--detach", str(sparse_path), "origin/main"])[0])
    step("require_sparse_git", nothing(lambda: sparse_checkout._require_sparse_git(bare_runner, target=sparse_slot)))
    step("require_tree_folders", nothing(lambda: sparse_checkout._require_tree_folders(
        FOLDERS, "origin/main", bare_runner, target=sparse_slot)))
    for folder in REFUSED_FOLDERS:
        step(f"require_tree_folders({folder})", nothing(lambda: sparse_checkout._require_tree_folders(
            [folder], "origin/main", bare_runner, target=sparse_slot)))
    step("checkout_folders", nothing(lambda: sparse_checkout._checkout_folders(sparse_slot, sparse_path, FOLDERS,
                                                                                git_runner=None)))
    sparse_runner = worktree_git._real_git_runner(sparse_path)
    step("index_gitlink_tags", lambda: [list(pair) for pair in sparse_checkout._index_gitlink_tags(
        sparse_runner, target=sparse_slot).items()])
    step("slot_folders", lambda: sparse_checkout.slot_folders(home, sparse_slot))
    step("require_clean_for_folders", nothing(lambda: sparse_checkout._require_clean_for_folders(
        home, sparse_slot, sparse_runner)))
    step("run_sparse_checkout", nothing(lambda: sparse_checkout._run_sparse_checkout(
        sparse_runner, ["set", "--cone", "--", "b"], target=sparse_slot)))
    step("submodule_statuses(폴더 제한)", lambda: statuses(submodule_git._submodule_statuses(sparse_runner, target=sparse_slot)))
    step("slot_folders(제한 없음)", lambda: sparse_checkout.slot_folders(home, slot))
    (sparse_path / "b" / "y.txt").write_text("changed\n", encoding="utf-8", newline="\n")
    step("require_clean_for_folders(바뀜)", nothing(lambda: sparse_checkout._require_clean_for_folders(
        home, sparse_slot, sparse_runner)))

    step("rollback_worktree", nothing(lambda: worktree_git._rollback_worktree(home, repo, sparse_path)))
    shutil.rmtree(slot_path)
    step("rollback_worktree(prune)", nothing(lambda: worktree_git._rollback_worktree(home, repo, slot_path)))
    step("list_git_worktrees(정리 뒤)", lambda: worktrees(worktree_git.list_git_worktrees(home, repo)))
    arguments.out.write_text("".join(line + "\n" for line in LINES), encoding="utf-8", newline="\n")


main()
