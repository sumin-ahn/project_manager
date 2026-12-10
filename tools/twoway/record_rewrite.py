"""Python 판 기록 다시 쓰기 (Rust 쪽은 `crates/pm-infra/examples/record_rewrite.rs`, 하는 일과 출력이 같다).

사용: python3 tools/twoway/record_rewrite.py <엔진 tools 폴더> <홈 뿌리> [task 이름…]

대여 기록 잠금 안에서 `_write_records(home, _read_records_strict(home))` 뒤 `_write_tasks(home, _read_tasks_strict(home))`, 이름마다
할 일 잠금 안에서 `_write_todo_doc(home, 이름, _read_todo_doc(home, 이름))` 을 한다. 한 일마다 `leases: ok` 처럼 한 줄을 찍고,
실패하면 그 줄에 `오류` 를 찍은 뒤 다음 일로 간다.
"""
import sys
from pathlib import Path


def step(label: str, func) -> None:
    try:
        func()
        print(f"{label}: ok")
    except Exception:  # noqa: BLE001 — 오류 여부만 비교한다(오류 글은 두 판이 다르다)
        print(f"{label}: 오류")


def main(argv: list[str]) -> int:
    sys.path.insert(0, argv[0])
    from pm_engine.infra import pm_paths, pool_store, task_store

    home = pm_paths.home_at(Path(argv[1]))

    def records() -> None:
        with pool_store._lease_lock(home):
            pool_store._write_records(home, pool_store._read_records_strict(home))
            pool_store._write_tasks(home, pool_store._read_tasks_strict(home))

    step("leases·tasks", records)
    for name in argv[2:]:
        def todo(name=name) -> None:
            with task_store._task_todo_lock(home, name):
                task_store._write_todo_doc(home, name, task_store._read_todo_doc(home, name))

        step(f"todo {name}", todo)
    return 0


if __name__ == "__main__":
    # 표준 출력을 UTF-8·LF 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main(sys.argv[1:]))
