"""Python 판 추가 리뷰어 명령 드라이버 (Rust 쪽은 `crates/pm-cli/examples/pm_drive.rs` 를 `-- --home <홈> additional-reviewer …` 로 쓴다).

사용: python3 tools/twoway/reviewer_cmd_drive.py <엔진 tools 폴더> <홈 뿌리> -- <additional-reviewer 인자…>

엔진 모듈을 불러 시계(`clock.now_utc`)를 `PM_DRIVE_NOW` 값으로, `reviewer_collect.datetime`(라운드 파일 머리 날짜)을 그 값의 날짜를
`date.today()` 로 돌려주는 대역으로 바꾼 뒤 `additional_reviewer.py` 와 같은 진입(`cli.additional_reviewer.main`)을 부른다. 인자 해석 오류
글의 프로그램 이름이 실제 진입과 같도록 `sys.argv[0]` 을 `additional_reviewer.py` 로 둔다. 예외는 잡지
않는다(traceback 과 종료 코드 1 이 실제 실행과 같다). `PM_DRIVE_NOW` 가 없으면 종료 코드 2 로 멈춘다(기본 시각 없음).
"""
import datetime
import os
import sys
from pathlib import Path

NOW_VARIABLE = "PM_DRIVE_NOW"
USAGE_EXIT = 2
PROGRAM_NAME = "additional_reviewer.py"


def fix_clock(now: str) -> None:
    from pm_engine.app import reviewer_collect
    from pm_engine.infra import clock

    moment = datetime.datetime.fromisoformat(now)

    class FixedDate(datetime.date):
        @classmethod
        def today(cls):
            return moment.date()

    class FixedDatetime:
        date = FixedDate

    clock.now_utc = lambda: moment.astimezone(datetime.timezone.utc).isoformat(timespec="seconds")
    reviewer_collect.datetime = FixedDatetime


def main(argv: list[str]) -> int:
    if len(argv) < 3 or argv[2] != "--":
        sys.stderr.write("사용: reviewer_cmd_drive.py <엔진 tools 폴더> <홈 뿌리> -- <additional-reviewer 인자…>\n")
        return USAGE_EXIT
    now = os.environ.get(NOW_VARIABLE)
    if not now:
        sys.stderr.write(f"reviewer_cmd_drive: {NOW_VARIABLE} 에 고정 시각이 없다\n")
        return USAGE_EXIT
    sys.path.insert(0, argv[0])
    from pm_engine.cli import additional_reviewer
    from pm_engine.infra import console, pm_paths

    fix_clock(now)
    sys.argv[0] = PROGRAM_NAME
    console.configure_console_utf8()
    return additional_reviewer.main(pm_paths.home_at(Path(argv[1]).resolve()), argv[3:])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
