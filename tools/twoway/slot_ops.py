"""Python 판 슬롯·task 조작 예제 (Rust 쪽은 `crates/pm-infra/examples/slot_ops.rs`, 출력이 같다. T-1116 설계 13.1절).

사용: python3 tools/twoway/slot_ops.py --home <홈> --clock <UTC 초> <조작> [인자…]

홈의 엔진(`.project_manager/tools`)을 읽어 조작 하나를 돌린다. 성공이면 결과 JSON 한 줄을 표준 출력에 쓰고 0, 거절이면
`<형 이름>: <글>` 한 줄을 표준 오류에 쓰고 1, 엔진 오류(거절 형이 아닌 예외)면 `[엔진 오류] <형 이름>: <글>` 과 1 이다.
엔진이 쓰는 경고·알림은 그대로 표준 오류에 간다. 시각은 `--clock` 의 UTC 초, 현지 오프셋은 +09:00 로 고정한다
(`clock.now_utc`·`clock._now_local` 과 `task_store` 가 쓰는 `datetime` 을 바꾼다). 인자 꼴은 Rust 예제와 같다.
"""
import datetime
import json
import sys
import types
from pathlib import Path

LOCAL_OFFSET = datetime.timezone(datetime.timedelta(hours=9))
FLAGS = ("--readonly", "--force")
NONE_VALUE = "-"
# Rust `SlotRefusal` 변형과 맞는 Python 형 이름. 이 밖의 예외는 엔진 오류다.
REFUSAL_TYPES = {
    "NeedsCreate", "ReleaseRefused", "NotTaskOwner", "RemoveRefused", "BareRepoMissing", "CheckoutFailed",
    "RefreshRefused", "SwitchRefused", "TaskBranchRefused", "SubmoduleNotInSlot", "SlotResolutionError",
    "TaskArchived", "TaskEndRefused", "TaskReopenRefused", "InvalidTaskName", "ReadonlySlotMutation",
    "ReadonlySlotNotLeasable", "SlotFoldersRefused", "BranchParentError", "RuntimeError", "ValueError", "KeyError",
    "LookupError", "VerifyNotationError",
}


def option_value(argv: list[str], name: str) -> str:
    return argv[argv.index(name) + 1]


class Arguments:
    """위치 인자와 `--이름 값`·깃발."""

    def __init__(self, raw: list[str]):
        self.positional: list[str] = []
        self.options: dict[str, str | None] = {}
        index = 0
        while index < len(raw):
            item = raw[index]
            if item in FLAGS:
                self.options[item] = None
            elif item.startswith("--"):
                self.options[item] = raw[index + 1]
                index += 1
            else:
                self.positional.append(item)
            index += 1

    def at(self, index: int) -> str:
        return self.positional[index]

    def maybe(self, index: int) -> str | None:
        value = self.positional[index] if index < len(self.positional) else None
        return None if value == NONE_VALUE else value

    def option(self, name: str) -> str | None:
        return self.options.get(name)

    def flag(self, name: str) -> bool:
        return name in self.options

    def list(self, name: str) -> list[str] | None:
        value = self.options.get(name)
        return None if value is None else [item for item in value.split(",") if item]


def fix_clock(engine, seconds: int) -> None:
    """엔진의 시각 출처를 고정 시각으로 바꾼다."""
    utc = datetime.datetime.fromtimestamp(seconds, datetime.timezone.utc)
    local = utc.astimezone(LOCAL_OFFSET)
    engine.clock.now_utc = lambda: utc.isoformat(timespec="seconds")
    engine.clock._now_local = lambda: local.isoformat(timespec="seconds")

    class FixedDate(datetime.date):
        @classmethod
        def today(cls):
            return local.date()

    class FixedDateTime(datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return utc if tz is not None else local.replace(tzinfo=None)

    engine.task_store.datetime = types.SimpleNamespace(
        date=FixedDate, datetime=FixedDateTime, timezone=datetime.timezone, timedelta=datetime.timedelta)


def lease(value):
    return None if value is None else value.to_dict()


def task(value):
    return None if value is None else value.to_dict()


def switched(result) -> dict:
    return {"slot": result.slot, "branch": result.branch, "head": result.head, "requested": result.requested}


def removed(result):
    if result is None:
        return None
    deletion = result.branch_deletion
    return {
        "slot": result.slot, "branch": result.branch,
        "branch_deletion": None if deletion is None else {
            "branch": deletion.branch, "action": deletion.action, "reason": deletion.reason, "parent": deletion.parent,
            "parent_ref": deletion.parent_ref, "children": list(deletion.children),
            "unmerged_commits": list(deletion.unmerged_commits), "origin": deletion.origin, "detail": deletion.detail,
        },
        "tree_cleaned": result.tree_cleaned, "forced_state": result.forced_state,
    }


def status_rows(rows: list[dict]) -> list[dict]:
    return [{**row, "submodules": [{"path": item.path, "kind": item.kind, "warning": item.warning, "dirty": item.dirty}
                                   for item in row["submodules"]]} for row in rows]


def run(engine, home, operation: str, arguments: Arguments):
    worktree_pool, branch_checkout, task_lifecycle = engine.worktree_pool, engine.branch_checkout, engine.task_lifecycle
    if operation == "create-slot":
        return lease(worktree_pool.create_slot(
            home, arguments.at(0), base=arguments.option("--base") or "main", owner_task=arguments.option("--task"),
            readonly=arguments.flag("--readonly"), folders=arguments.list("--folders")))
    if operation == "alloc":
        return lease(worktree_pool.alloc(home, arguments.at(0), owner_task=arguments.at(1),
                                         folders=arguments.list("--folders")))
    if operation == "release":
        return lease(worktree_pool.release(home, arguments.at(0), owner_task=arguments.option("--task")))
    if operation == "force-release":
        return lease(worktree_pool.force_release(home, arguments.at(0)))
    if operation == "remove":
        return removed(worktree_pool.remove_slot(home, arguments.at(0), force=arguments.flag("--force"),
                                                 acked_branches=set(arguments.list("--ack") or [])))
    if operation == "reconcile":
        result = worktree_pool.reconcile_worktrees(home)
        return {"orphans": [[tree.path, tree.slot, tree.branch, tree.detached, tree.bare] for tree in result.orphans],
                "stale": [item.slot for item in result.stale], "incomplete": [item.slot for item in result.incomplete]}
    if operation == "prune-stale":
        return worktree_pool.prune_stale_leases(home)
    if operation == "set-verify":
        value = engine.verify_rules.parse(arguments.maybe(1), layer=engine.verify_rules.LAYER_SLOT)
        return lease(worktree_pool.set_verify(home, arguments.at(0), value))
    if operation == "refresh":
        return list(branch_checkout.refresh(home, arguments.at(0), onto=arguments.option("--onto")))
    if operation == "rebase":
        results = branch_checkout.rebase(home, [item for item in arguments.at(0).split(",") if item],
                                         onto=arguments.option("--onto"), owner_task=arguments.option("--task"))
        return [{"slot": item.slot, "outcome": item.outcome, "reason": item.reason, "base": item.base,
                 "new_head": item.new_head} for item in results]
    if operation == "switch":
        return switched(branch_checkout.switch(home, arguments.at(0), arguments.at(1)))
    if operation == "task-branch":
        return switched(branch_checkout.create_task_branch(home, arguments.at(0), arguments.at(1),
                                                           parent=arguments.at(2), owner_task=arguments.at(3)))
    if operation == "dev":
        return list(branch_checkout.dev(home, arguments.at(0), arguments.at(1), arguments.at(2)))
    if operation == "sync":
        return branch_checkout.sync(home, arguments.at(0))
    if operation == "status":
        return status_rows(engine.worktree_status.status(home, task=arguments.option("--task"),
                                                         slot=arguments.option("--slot")))
    if operation == "record":
        return lease(engine.slot_snapshot.record_git_snapshot(home, arguments.at(0), base_branch=arguments.option("--base")))
    if operation == "resolve-verify":
        resolved = engine.verification.resolve(home, arguments.at(0), arguments.maybe(1))
        value = None if resolved.value is None else engine.verify_rules.render(resolved.value)
        return [value, resolved.source]
    if operation == "home-rows":
        return engine.verification.home_rows(home)
    if operation == "current-slot":
        return engine.slot_resolution._resolve_current_slot(home, arguments.maybe(0))
    if operation == "task-new":
        return task(task_lifecycle.create_task(home, arguments.at(0), registered_repos=arguments.list("--repos")))
    if operation == "task-prefix":
        return task(task_lifecycle.set_task_prefix(home, arguments.at(0), arguments.maybe(1)))
    if operation == "todo-add":
        return task_lifecycle.add_task_todo(home, arguments.at(0), arguments.at(1), now=engine.clock.now_utc)
    if operation == "todo-done":
        closed = task_lifecycle.close_task_todo(home, arguments.at(0), int(arguments.at(1)))
        return None if closed is None else [closed[0], closed[1]]
    if operation == "task-close":
        return task(task_lifecycle.close_task_session(home, arguments.at(0)))
    if operation == "task-reopen":
        result = task_lifecycle.reopen_task(home, arguments.at(0), arguments.maybe(1))
        return {"name": result.name, "moved_from": str(result.moved_from), "moved_to": str(result.moved_to),
                "task": result.task.to_dict()}
    if operation == "task-end":
        result = task_lifecycle.end_task(home, arguments.at(0))
        return {"name": result.name, "released": result.released, "dirty": result.dirty,
                "moved_from": None if result.moved_from is None else str(result.moved_from),
                "moved_to": None if result.moved_to is None else str(result.moved_to)}
    if operation == "scan-tickets":
        scan = engine.ticket_access.scan_task_tickets(home, arguments.maybe(0), arguments.at(1), arguments.maybe(2))
        return {"claimed": scan["claimed"], "prefix_open": scan["prefix_open"]}
    raise SystemExit(f"모르는 조작: {operation}")


def load_engine(root: Path):
    sys.path.insert(0, str(root / ".project_manager" / "tools"))
    from pm_engine.app import (  # noqa: E402
        branch_checkout, slot_resolution, task_lifecycle, ticket_access, verification, worktree_pool, worktree_status,
    )
    from pm_engine.domain import verify_rules  # noqa: E402
    from pm_engine.infra import clock, pm_paths, slot_snapshot, task_store  # noqa: E402
    return types.SimpleNamespace(
        branch_checkout=branch_checkout, slot_resolution=slot_resolution, task_lifecycle=task_lifecycle,
        ticket_access=ticket_access, verification=verification, worktree_pool=worktree_pool,
        worktree_status=worktree_status, verify_rules=verify_rules, clock=clock, pm_paths=pm_paths,
        slot_snapshot=slot_snapshot, task_store=task_store)


def main(argv: list[str]) -> int:
    root = Path(option_value(argv, "--home"))
    seconds = int(option_value(argv, "--clock"))
    operation_at = argv.index("--clock") + 2
    operation = argv[operation_at]
    arguments = Arguments(argv[operation_at + 1:])
    engine = load_engine(root)
    fix_clock(engine, seconds)
    home = engine.pm_paths.home_at(root)
    try:
        value = run(engine, home, operation, arguments)
    except Exception as error:  # 조작의 실패를 결과 줄로 알린다(예제 계약: 거절 1, 엔진 오류 1).
        name = type(error).__name__
        prefix = "" if name in REFUSAL_TYPES else "[엔진 오류] "
        sys.stderr.write(f"{prefix}{name}: {error}\n")
        return 1
    sys.stdout.write(json.dumps(value, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    # Windows 의 텍스트 줄 끝 바꾸기(`\n` → `\r\n`)를 끈다(`lease_read.py` 와 같다. 명령 대조는 알려진 차이 "줄 끝" 이 맡는다).
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.stderr.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main(sys.argv[1:]))
