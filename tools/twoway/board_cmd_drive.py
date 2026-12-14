"""Python 판 명령 드라이버 (Rust 쪽은 `crates/pm-cli/examples/pm_drive.rs`).

사용: python3 tools/twoway/board_cmd_drive.py <엔진 tools 폴더> <홈 뿌리> -- <board 인자…>

엔진 모듈을 불러 시계(`clock.now_utc`)를 `PM_DRIVE_NOW` 값으로, `board_ticket.datetime`·`board_round.datetime`(section-add 날짜) 을
그 값의 날짜를 `date.today()` 로 돌려주는 대역으로 바꾼 뒤 `board.py` 와 같은 진입(`board_cmd.main`)을 부른다. `PM_DRIVE_TIMEOUT_AT=
"<인자 앞부분>@<몇 번째>"` 가 있으면 board git 호출(`git._board_git`) 가운데 인자가 그 앞부분으로 시작하는 그 번째 호출을
띄우지 않고 `subprocess.TimeoutExpired` 로 답한다(Rust 드라이버와 같은 규칙). 예외는 잡지 않는다(traceback 과 종료 코드 1 이
실제 실행과 같다). `PM_DRIVE_NOW` 가 없으면 종료 코드 2 로 멈춘다(기본 시각 없음).
"""
import datetime
import os
import subprocess
import sys
from pathlib import Path

NOW_VARIABLE = "PM_DRIVE_NOW"
TIMEOUT_AT_VARIABLE = "PM_DRIVE_TIMEOUT_AT"
USAGE_EXIT = 2


def inject_timeout(spec: str) -> None:
    from pm_engine.infra import git

    prefix, nth = spec.rsplit("@", 1)
    words, nth, seen = prefix.split(" "), int(nth), [0]
    real = git._board_git

    def board_git(home, args, **kwargs):
        if list(args[:len(words)]) == words:
            seen[0] += 1
            if seen[0] == nth:
                timeout = kwargs.get("timeout") or git._BOARD_GIT_TIMEOUT_SECONDS
                raise subprocess.TimeoutExpired(["git", "-C", str(home.board_root), *args], timeout)
        return real(home, args, **kwargs)

    git._board_git = board_git


def fix_clock(now: str) -> None:
    from pm_engine.cli import board_round, board_ticket
    from pm_engine.infra import clock

    moment = datetime.datetime.fromisoformat(now)

    class FixedDate(datetime.date):
        @classmethod
        def today(cls):
            return moment.date()

    class FixedDatetime:
        date = FixedDate

    clock.now_utc = lambda: moment.astimezone(datetime.timezone.utc).isoformat(timespec="seconds")
    board_ticket.datetime = FixedDatetime
    board_round.datetime = FixedDatetime


def main(argv: list[str]) -> int:
    if len(argv) < 3 or argv[2] != "--":
        sys.stderr.write("사용: board_cmd_drive.py <엔진 tools 폴더> <홈 뿌리> -- <board 인자…>\n")
        return USAGE_EXIT
    now = os.environ.get(NOW_VARIABLE)
    if not now:
        sys.stderr.write(f"board_cmd_drive: {NOW_VARIABLE} 에 고정 시각이 없다\n")
        return USAGE_EXIT
    sys.path.insert(0, argv[0])
    from pm_engine.cli import board_cmd
    from pm_engine.infra import console, pm_paths

    fix_clock(now)
    if os.environ.get(TIMEOUT_AT_VARIABLE):
        inject_timeout(os.environ[TIMEOUT_AT_VARIABLE])
    console.configure_console_utf8()
    return board_cmd.main(pm_paths.home_at(Path(argv[1]).resolve()), argv[3:])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
