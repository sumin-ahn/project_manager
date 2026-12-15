"""Python 판 `pm-config`·`worktree_pool.py`·`board.py`·`local_conf.py` 명령 드라이버 (Rust 쪽은
`crates/pm-cli/examples/pm_drive.rs` 의 `config`·`worktree`·`board`·`local-conf`).

사용: python3 tools/twoway/stage3_cmd_drive.py <엔진 tools 폴더> <홈 뿌리> -- <config|worktree|board|local-conf> <인자…>

엔진 모듈을 불러 시각 출처(`clock.now_utc`·`clock._now_local`, `task_store`·`config_status`·`board_init`·`adapter_accept` 의 `datetime`)를
`PM_DRIVE_NOW` 값(현지 오프셋 0)으로 바꾼 뒤 `pm_config.py` 와 같은 진입(`config_cmd.main`), `worktree_pool.py` 와 같은 진입
(`worktree_cmd.main`), `board.py` 와 같은 진입(`board_cmd.main`) 또는 `local_conf.py` 와 같은 진입(`local_conf.main`, 홈을 쓰지
않는다)을 부른다. 예외는 잡지 않는다(traceback 과 종료 코드 1 이 실제 실행과 같다). `PM_DRIVE_NOW` 가 없으면
종료 코드 2 로 멈춘다(기본 시각 없음).
"""
import datetime
import os
import sys
import types
from pathlib import Path

NOW_VARIABLE = "PM_DRIVE_NOW"
USAGE_EXIT = 2
TOOLS = ("config", "worktree", "board", "local-conf")


def fix_clock(now: str) -> None:
    from pm_engine.app import adapter_accept
    from pm_engine.cli import board_init, config_status
    from pm_engine.infra import clock, task_store

    moment = datetime.datetime.fromisoformat(now).astimezone(datetime.timezone.utc)

    class FixedDate(datetime.date):
        @classmethod
        def today(cls):
            return moment.date()

    class FixedDateTime(datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return moment if tz is not None else moment.replace(tzinfo=None)

    clock.now_utc = lambda: moment.isoformat(timespec="seconds")
    # `add_task_todo` 는 시각 함수를 정의 때 기본값으로 묶는다(바꾼 `clock.now_utc` 를 보게 다시 묶는다).
    from pm_engine.app import task_lifecycle
    task_lifecycle.add_task_todo.__kwdefaults__["now"] = clock.now_utc
    clock._now_local = lambda: moment.isoformat(timespec="seconds")
    fixed = types.SimpleNamespace(
        date=FixedDate, datetime=FixedDateTime, timezone=datetime.timezone, timedelta=datetime.timedelta)
    task_store.datetime = fixed
    config_status.datetime = fixed
    board_init.datetime = fixed
    # 어댑터 설정 받아들이기의 백업 날짜 폴더(R6-03).
    adapter_accept.datetime = fixed


def main(argv: list[str]) -> int:
    if len(argv) < 4 or argv[2] != "--" or argv[3] not in TOOLS:
        sys.stderr.write("사용: stage3_cmd_drive.py <엔진 tools 폴더> <홈 뿌리> -- <config|worktree|board|local-conf> <인자…>\n")
        return USAGE_EXIT
    now = os.environ.get(NOW_VARIABLE)
    if not now:
        sys.stderr.write(f"stage3_cmd_drive: {NOW_VARIABLE} 에 고정 시각이 없다\n")
        return USAGE_EXIT
    sys.path.insert(0, argv[0])
    from pm_engine.cli import board_cmd, config_cmd, local_conf, worktree_cmd
    from pm_engine.infra import console, pm_paths

    fix_clock(now)
    console.configure_console_utf8()
    if argv[3] == "local-conf":
        return local_conf.main(argv[4:])
    home = pm_paths.home_at(Path(argv[1]).resolve())
    entry = {"config": config_cmd.main, "worktree": worktree_cmd.main, "board": board_cmd.main}[argv[3]]
    return entry(home, argv[4:])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
