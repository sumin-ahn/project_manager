"""Python 판 시각 글 (Rust 쪽은 `crates/pm-infra/examples/clock_read.rs`, 형식이 같다).

사용: python3 tools/twoway/clock_read.py < 순간 목록

표준 입력의 줄마다 1970-01-01 UTC 부터의 초 t 를 읽어 탭으로 이은 네 글을 찍는다: 현지 시각
`datetime.fromtimestamp(t).astimezone().isoformat(timespec="seconds")`(`clock._now_local` 과 같은 C 경로), 현지 날짜
`date.fromtimestamp(t).isoformat()`(`date.today()` 와 같은 경로), UTC 시각 `isoformat(timespec="seconds")`(`clock.now_utc`),
UTC `%Y%m%d`. 현지 시간대는 프로세스 환경 `TZ`(없으면 시스템 시간대)다. 그 줄의 변환이 `ValueError`·`OSError`·`OverflowError` 로
끝나면(예: 오프셋이 하루 이상인 TZ) Rust 판처럼 `오류<TAB><이름>: <글>` 을 찍는다.
"""
import datetime
import sys


def main() -> int:
    for line in sys.stdin:
        t = int(line)
        try:
            utc = datetime.datetime.fromtimestamp(t, datetime.timezone.utc)
            fields = [datetime.datetime.fromtimestamp(t).astimezone().isoformat(timespec="seconds"),
                      datetime.date.fromtimestamp(t).isoformat(), utc.isoformat(timespec="seconds"), utc.strftime("%Y%m%d")]
        except (ValueError, OSError, OverflowError) as error:
            print(f"오류\t{type(error).__name__}: {error}")
            continue
        print("\t".join(fields))
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main())
