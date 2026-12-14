"""`pm config` task·현황 명령, `pm local-conf`, `pm board init` 인자 해석 사례의 Python 판 결과를 적는다 (Rust `config_cli::tests` 대조 입력).

사용: python3 tools/twoway/gen_task_arg_cases.py [--out <파일>]
기본 출력은 `crates/pm-cli/tests/fixtures/task_arg_cases.tsv` 다.

사례는 R3-06 의 해석 사례 139개다(T-1119 설계 5.2절). 처리 함수는 돌리지 않고 Python 파서로 해석만 한다: `pm-config` 는
`config_cmd._main` 의 해석 앞 분기(하위 동작이 빠진 `task`·`task todo` 는 `parse_args([…, "--help"])` 의 종료 코드)와 `status`
처리 함수 첫 줄의 `_status_json_usage_error`(종료 코드 2)를, `local_conf.py` 는 `cli/local_conf.main` 의 모양 판정을, `board.py` 는
`board_cmd.build_parser().parse_args` 를 쓴다. 한 줄은 `묶음<TAB>도구<TAB>인자 JSON<TAB>결과<TAB>값 JSON` 이고 결과는 `ok` 또는
종료 코드다. `todo_id` 가 i64 를 넘으면 자릿수 표시다. 어느 묶음이 0건이면 실패로 끝난다. 다시 돌리면 같은 바이트다.
"""
import argparse
import contextlib
import io
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-cli" / "tests" / "fixtures" / "task_arg_cases.tsv"
I64_LIMIT = 2**63
FULLWIDTH_THREE = "３"
BIG = "99999999999999999999"
KEYS_USAGE = "사용법: local_conf.py --keys [--json]"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(REPO_ROOT / ".project_manager" / "tools"))
from pm_engine.cli import board_cmd, config_cmd, config_status  # noqa: E402

CASES = {
    ("status", "config"): [
        ["status"], ["status", "--json"], ["status", "--json", "--with-remote"], ["status", "--with-remote"], ["status", "--js"],
        ["status", "--with-r", "--json"], ["status", "--json", "--json"], ["status", "--with-board", "--json"],
        ["status", "--with-adapters", "--json"], ["status", "--json", "--from", "x"], ["status", "--from", "x"],
        ["status", "--with-board"], ["status", "x"], ["status", "--json=1"], ["status", "-h"], ["stat"], ["status", "--json", "--"],
        ["status", "--", "--json"]],
    ("whoami", "config"): [["whoami"], ["whoami", "--json"], ["whoami", "x"], ["whoami", "--with-remote"], ["who"]],
    ("task 틀", "config"): [
        ["task"], ["task", "todo"], ["task", "-h"], ["task", "todo", "-h"], ["task", "bogus"], ["task", "todo", "bogus"],
        ["task", "ne", "t1"], ["task", "todo", "ad", "t1", "x"]],
    ("task new", "config"): [
        ["task", "new", "t1"], ["task", "new"], ["task", "new", "t1", "t2"], ["task", "new", "t1", "--prefix", "px"],
        ["task", "new", "-1"], ["task", "new", "-x"], ["task", "new", "--", "-x"], ["task", "new", "한글"], ["task", "new", ""],
        ["task", "new", "t1", "--"]],
    ("task end", "config"): [["task", "end", "t1"], ["task", "end"], ["task", "end", "t1", "--force"], ["task", "end", "-5"]],
    ("task close", "config"): [
        ["task", "close", "t1"], ["task", "close"], ["task", "close", "t1", "--expiry", "1"], ["task", "close", "t1", "--grace", "1"],
        ["task", "close", "t1", "t2"]],
    ("task reopen", "config"): [
        ["task", "reopen", "t1"], ["task", "reopen", "t1", "--archive", "t1-20261210"], ["task", "reopen", "t1", "--arch", "a"],
        ["task", "reopen", "t1", "--archive"], ["task", "reopen", "--archive", "a", "t1"],
        ["task", "reopen", "t1", "--archive", "a", "--archive", "b"], ["task", "reopen", "t1", "--archive=-x"], ["task", "reopen"]],
    ("task prefix", "config"): [
        ["task", "prefix", "t1", "px"], ["task", "prefix", "t1", "px", "--user-ack", "px"], ["task", "prefix", "t1", "none"],
        ["task", "prefix", "t1"], ["task", "prefix", "t1", "px", "--user", "px"], ["task", "prefix", "t1", "px", "--u", "px"],
        ["task", "prefix", "t1", "px", "--user-ack"], ["task", "prefix", "t1", "px", "--user-ack", "a", "--user-ack", "b"],
        ["task", "prefix", "t1", "px", "--user-ack="], ["task", "prefix", "t1", "-1"], ["task", "prefix", "t1", "-x"],
        ["task", "prefix", "--user-ack", "px", "t1", "px"], ["task", "prefix", "t1", "px", "extra"]],
    ("task branch", "config"): [
        ["task", "branch", "t1", "code_1", "feat", "--from", "main"], ["task", "branch", "t1", "code_1", "feat"],
        ["task", "branch", "t1", "code_1", "--from", "main"], ["task", "branch", "t1", "work/code_1", "feat", "--fr", "main"],
        ["task", "branch", "--from", "main", "t1", "s", "b"], ["task", "branch", "t1", "s", "b", "--from", "a", "--from", "b"],
        ["task", "branch", "t1", "s", "b", "--from"], ["task", "branch", "t1", "s", "-b", "--from", "m"],
        ["task", "branch", "t1", "s", "b", "--from", "-m"], ["task", "branch", "t1", "s", "b", "x", "--from", "m"]],
    ("task todo add", "config"): [
        ["task", "todo", "add", "t1", "할 일"], ["task", "todo", "add", "t1"], ["task", "todo", "add", "t1", "a", "b"],
        ["task", "todo", "add", "t1", "-x"], ["task", "todo", "add", "t1", "-1"], ["task", "todo", "add", "t1", "--", "-x"],
        ["task", "todo", "add", "t1", ""]],
    ("task todo list", "config"): [["task", "todo", "list", "t1"], ["task", "todo", "list"], ["task", "todo", "list", "t1", "x"]],
    ("task todo done", "config"): [
        ["task", "todo", "done", "t1", "3"], ["task", "todo", "done", "t1", "+3"], ["task", "todo", "done", "t1", " 3 "],
        ["task", "todo", "done", "t1", "3_000"], ["task", "todo", "done", "t1", "-1"], ["task", "todo", "done", "t1", "#3"],
        ["task", "todo", "done", "t1", "x"], ["task", "todo", "done", "t1", FULLWIDTH_THREE], ["task", "todo", "done", "t1", BIG],
        ["task", "todo", "done", "t1"], ["task", "todo", "done", "t1", "0"], ["task", "todo", "done", "t1", "3.0"]],
    ("keys", "keys"): [
        ["--keys"], ["--keys", "--json"], [], ["--json"], ["--json", "--keys"], ["--keys", "--json", "--json"], ["--keys", "--nope"],
        ["--keys", "x"], ["--k"], ["--keys", "--js"], ["-h"], ["--help"], ["--keys", "--keys"], ["--keys=1"], ["keys"]],
    ("board init", "board"): [
        ["init"], ["init", "--prefix", "px"], ["init", "--prefix", "px", "--user-ack", "px"],
        ["init", "--prefix", "px", "--user-ack", "px", "--area", "설명"], ["init", "--owner", "나"], ["init", "--user", "u"],
        ["init", "--repo", "r"], ["init", "--task", "t1"], ["init", "--pre", "px"], ["init", "--u", "x"], ["init", "--user-a", "px"],
        ["init", "--prefix"], ["init", "--prefix", "-px"], ["init", "--prefix", "-1"], ["init", "x"], ["init", "--session", "s"],
        ["init", "--prefix", "a", "--prefix", "b"], ["init", "--area="], ["init", "--repo", "a|b"], ["init", "-h"], ["ini"]],
}
CONFIG_FIELDS = ("command", "task_command", "todo_command", "json", "with_remote", "name", "value", "user_ack", "archive", "slot",
                 "branch", "parent", "text", "todo_id")
BOARD_FIELDS = ("prefix", "user_ack", "area", "owner", "user", "repo", "task")


def parse_config(argv):
    parser_ = config_cmd.build_parser()
    ns = parser_.parse_args(argv)
    if getattr(ns, "command", None) is None:
        return 1, None
    if ns.command == "task" and getattr(ns, "task_command", None) is None:
        parser_.parse_args(["task", "--help"])
        return 1, None
    if ns.command == "task" and ns.task_command == "todo" and getattr(ns, "todo_command", None) is None:
        parser_.parse_args(["task", "todo", "--help"])
        return 1, None
    if ns.command in ("status", "whoami") and config_status._status_json_usage_error(ns) is not None:
        return 2, None
    return "ok", {k: getattr(ns, k) for k in CONFIG_FIELDS if hasattr(ns, k)}


def parse_keys(argv):
    if argv[:1] == ["--keys"] and argv[1:] in ([], ["--json"]):
        return "ok", {"keys": True, "json": bool(argv[1:])}
    print(KEYS_USAGE, file=sys.stderr)
    return 2, None


def parse_board(argv):
    ns = board_cmd.build_parser().parse_args(argv)
    return "ok", {k: getattr(ns, k) for k in BOARD_FIELDS if hasattr(ns, k)}


PARSERS = {"config": parse_config, "keys": parse_keys, "board": parse_board}
lines = []
for (group, tool), cases in CASES.items():
    if not cases:
        print(f"[중단] 묶음 {group} 이 비었다", file=sys.stderr)
        sys.exit(1)
    for argv in cases:
        rc, values = "ok", None
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            try:
                rc, values = PARSERS[tool](argv)
            except SystemExit as exc:
                rc = exc.code
        if values is not None and isinstance(values.get("todo_id"), int) and abs(values["todo_id"]) >= I64_LIMIT:
            values["todo_id"] = f"큰 정수({len(str(values['todo_id']))}자리)"
        lines.append("\t".join([group, tool, json.dumps(argv, ensure_ascii=False), str(rc),
                                json.dumps(values, ensure_ascii=False, sort_keys=True)]))
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
print(f"인자 사례 {len(lines)}")
