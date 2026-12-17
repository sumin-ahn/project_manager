"""두 판 대조 "완료 기록"(R4-12) Python 판 구동기 — Rust 예제 `crates/pm-cli/examples/finrec_drive.rs` 와 인자·결과 꼴이 같다.

사용: `python3 -B finrec_drive.py <엔진 tools 폴더> --home <홈> --tree <코드 트리> --cluster <묶음> --task <task> --ticket <T>
--action <preflight|plans|run|run-dry> --out <결과 파일>`

`TicketFinisher(home)` 에 `use_code_tree(<코드 트리>)` 를 건 뒤 완료 기록 몫 선검사(DoD·남은 변경, 사설 참조 판정은 Rust 판이 옮기지
않아 부르지 않는다, 설계 6.3절)·`_stage_plans`·`run(close=True, cluster_close=<묶음>, board_identity_args=["--task", <task>])` 을 부른다.
board 완료는 `<엔진 tools>/board.py` 하위 프로세스다(그 사본의 위치가 홈이다). 머리 기록 날짜는 2026-12-10 으로 고정한다.
결과 파일은 JSON 한 줄 `{"action", "exit" | "raise"+"text", "value", "stdout", "stderr"}`(키 정렬)이다.
"""
import sys

sys.dont_write_bytecode = True
import argparse
import contextlib
import datetime
import io
import json
from pathlib import Path

FIXED_DATE = datetime.date(2026, 12, 10)


class _FixedDate(datetime.date):
    @classmethod
    def today(cls):
        return FIXED_DATE


class _FixedDatetimeModule:
    """`finish_record` 이 쓰는 `datetime.date.today()` 만 고정한 모듈 대역."""
    date = _FixedDate

    def __getattr__(self, name):
        return getattr(datetime, name)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("tools", type=Path)
    for name in ("--home", "--tree", "--out"):
        parser.add_argument(name, type=Path, required=True)
    for name in ("--cluster", "--task", "--ticket"):
        parser.add_argument(name, required=True)
    parser.add_argument("--action", required=True, choices=("preflight", "plans", "run", "run-dry"))
    arguments = parser.parse_args()
    sys.path.insert(0, str(arguments.tools))
    from pm_engine.cli import finish_record  # noqa: E402
    from pm_engine.infra import pm_paths  # noqa: E402

    finish_record.datetime = _FixedDatetimeModule()
    home = pm_paths.home_at(arguments.home)
    finisher = finish_record.TicketFinisher(home, board_py=arguments.tools / "board.py", venv_python=sys.executable)
    finisher.use_code_tree(arguments.tree)
    row: dict = {"action": arguments.action}
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            if arguments.action == "preflight":
                blocks = [finisher._dod_block_fn(arguments.ticket), finisher._residual_block_fn(arguments.ticket)]
                row["value"] = [block for block in blocks if block]
            elif arguments.action == "plans":
                row["value"] = [[plan.label, str(plan.cwd), list(plan.scope.pathspec), plan.scope.error]
                                for plan in finisher._stage_plans(arguments.ticket)]
            else:
                row["exit"] = finisher.run(arguments.ticket, None, arguments.action == "run-dry", task=arguments.task,
                                           board_identity_args=["--task", arguments.task], close=True,
                                           cluster_close=arguments.cluster)
                row["value"] = None
        except Exception as exc:  # 대조 자료로 종류와 글을 적는다(구동기는 끝까지 결과를 쓴다).
            # 관측 실패 형은 Python 이 `_CloseObservationFailure`(모듈 안 이름), Rust 가 `CloseObservationFailure` 다. 앞 `_` 를 뗀다.
            row.update({"raise": type(exc).__name__.lstrip("_"), "text": str(exc)})
    row["stdout"] = out.getvalue()
    row["stderr"] = err.getvalue()
    arguments.out.write_bytes((json.dumps(row, ensure_ascii=False, sort_keys=True) + "\n").encode("utf-8"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
