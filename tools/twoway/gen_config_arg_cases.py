"""`pm config`·`pm worktree` 인자 해석 사례의 Python 판 결과를 적는다 (Rust `config_cli::tests` 대조 입력).

사용: python3 tools/twoway/gen_config_arg_cases.py [--out <파일>]
기본 출력은 `crates/pm-cli/tests/fixtures/config_arg_cases.tsv` 다.

사례는 R3-05 하위 명령 아홉(`pm-config`)과 일곱(`worktree_pool.py`)의 해석 사례 150개다(T-1118 설계 5.2절). 처리 함수는 돌리지 않고
Python 파서로 해석만 한다: `pm-config` 는 `config_cmd._main` 의 해석 앞 분기(인자 없음 → 도움말과 1, 하위 동작이 빠진 그룹 →
`parse_args([그룹, "--help"])` 의 종료 코드)를, `worktree_pool.py` 는 `worktree_cmd.main` 안의 파서를 쓴다. 한 줄은
`묶음<TAB>도구<TAB>인자 JSON<TAB>결과<TAB>값 JSON` 이고 결과는 `ok` 또는 종료 코드다. 값은 해석 성공 때의 R3-05 칸(`--slot` 이
i64 를 넘으면 자릿수 표시)이다. 어느 묶음이 0건이면 실패로 끝난다. 다시 돌리면 같은 바이트다.
"""
import argparse
import contextlib
import io
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-cli" / "tests" / "fixtures" / "config_arg_cases.tsv"
I64_LIMIT = 2**63
FULLWIDTH_SEVEN = "７"
BIG = "99999999999999999999"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(REPO_ROOT / ".project_manager" / "tools"))
from pm_engine.cli import config_cmd, worktree_cmd  # noqa: E402

CONFIG = {
    "틀": [[], ["bogus"], ["rep", "list"], ["help"], ["-h"], ["--help"], ["--version"], ["repo"], ["worktree"],
          ["repo", "bogus"], ["worktree", "bogus"], ["repo", "-h"], ["--hel"], ["verify", "--h"]],
    "repo add": [["repo", "add", "code", "--git", "u"], ["repo", "add", "code", "--g", "u"], ["repo", "add", "code", "--git=u"],
                 ["repo", "add"], ["repo", "add", "a", "b"], ["repo", "add", "code", "--git"],
                 ["repo", "add", "code", "--protected", "main,develop"], ["repo", "add", "code", "--p", "x"],
                 ["repo", "add", "code", "--o", "me"], ["repo", "add", "code", "--u", "me"], ["repo", "add", "code", "--b", "dev"],
                 ["repo", "add", "-x"], ["repo", "add", "code", "--git", "-u"], ["repo", "add", "code", "--git", "-u v"],
                 ["repo", "add", "code", "--protected", "-1"], ["repo", "add", "code", "--git", "a", "--git", "b"],
                 ["repo", "add", "code", "--home", "x"], ["repo", "add", "--", "-x"], ["repo", "add", "code", "--git", ""],
                 ["repo", "add", "code", "--git", "u", "--"], ["repo", "add", "code", "--owner=", "--user="]],
    "repo protected": [["repo", "protected", "code"], ["repo", "protected", "code", "main,release"],
                       ["repo", "protected", "code", "default"], ["repo", "protected"], ["repo", "protected", "code", "a", "b"],
                       ["repo", "protected", "code", "-x"], ["repo", "protected", "code", ""], ["repo", "pro", "code"],
                       ["repo", "protected", "code", "--", "-x"]],
    "repo list": [["repo", "list"], ["repo", "list", "x"], ["repo", "list", "--x"]],
    "worktree add": [["worktree", "add", "code", "--user-ack", "code"], ["worktree", "add", "code"],
                     ["worktree", "add", "code", "--user", "code"], ["worktree", "add", "code", "--u", "code"],
                     ["worktree", "add", "code", "--readonly"], ["worktree", "add", "code", "--readonly=1"],
                     ["worktree", "add", "code", "--r"], ["worktree", "add", "code", "--task", "t1", "--user-ack", "code"],
                     ["worktree", "add", "code", "--t", "t1"], ["worktree", "add", "code", "--folders", "a,b"],
                     ["worktree", "add", "code", "--f", "a"], ["worktree", "add", "code", "--user-ack", "a", "--user-ack", "b"],
                     ["worktree", "add"], ["worktree", "add", "code", "--folders", "-a"], ["worktree", "add", "code", "--user-ack="]],
    "worktree remove": [["worktree", "remove", "work/code_1", "--user-ack", "work/code_1"],
                        ["worktree", "remove", "work/code_1", "--user-ack", "a", "--user-ack", "b"],
                        ["worktree", "remove", "work/code_1", "--force"], ["worktree", "remove", "work/code_1", "--f"],
                        ["worktree", "remove"], ["worktree", "remove", "a", "b"],
                        ["worktree", "remove", "work/code_1", "--user-ack"],
                        ["worktree", "remove", "work/code_1", "--user-ack", "-x"],
                        ["worktree", "remove", "work/code_1", "--force", "--force"]],
    "worktree prune-stale": [["worktree", "prune-stale"], ["worktree", "prune-stale", "x"], ["worktree", "prune"]],
    "verify": [["verify", "code"], ["verify", "code", "none"], ["verify", "code", "command: x"], ["verify"],
               ["verify", "a", "b", "c"], ["verify", "work/code_1", "inherit"], ["verify", "code", "-x"],
               ["verify", "code", "--", "-x"], ["verify", "code", "-x y"]],
    "alloc": [["alloc", "code", "--task", "t1"], ["alloc", "code"], ["alloc", "--task", "t1"], ["alloc", "code", "--t", "t1"],
              ["alloc", "code", "--task", "t1", "--folders", "a"], ["alloc", "code", "--task"], ["alloc", "code", "--task=t1"],
              ["alloc", "code", "--task", "-t"], ["alloc", "code", "--task", "a", "--task", "b"]],
    "release": [["release", "work/code_1"], ["release", "work/code_1", "--task", "t1"], ["release", "work/code_1", "--force"],
                ["release", "work/code_1", "--f"], ["release"], ["release", "work/code_1", "--force=yes"],
                ["release", "work/code_1", "--t", "t1"]],
}
WORKTREE = {
    "틀": [[], ["bogus"], ["-h"], ["stat"], ["help"], ["--version"]],
    "status": [["status"], ["status", "code_1"], ["status", "--task", "t1"], ["status", "code_1", "--task", "t1"],
               ["status", "a", "b"], ["status", "--t", "t1"], ["status", "-x"]],
    "rebase": [["rebase"], ["rebase", "code_1"], ["rebase", "--task", "t1"], ["rebase", "code_1", "--onto", "develop"],
               ["rebase", "--o", "develop"], ["rebase", "--onto"], ["rebase", "code_1", "--onto", "-x"],
               ["rebase", "code_1", "--task", "a", "--task", "b"]],
    "refresh": [["refresh", "code_4"], ["refresh"], ["refresh", "code_4", "--onto", "origin/main"], ["refresh", "code_4", "--o", "x"]],
    "record": [["record", "code_1"], ["record"], ["record", "a", "b"]],
    "switch": [["switch", "code_1", "feat-x"], ["switch", "code_1"], ["switch", "code_1", "-b"], ["switch", "code_1", "--", "-b"],
               ["switch", "code_1", "@{-1}"]],
    "dev": [["dev", "vendor/sub", "devb", "--repo", "code", "--slot", "1"], ["dev", "vendor/sub"],
            ["dev", "vendor/sub", "devb", "--slot", "x"], ["dev", "vendor/sub", "devb", "--slot", " 7 "],
            ["dev", "vendor/sub", "devb", "--slot", FULLWIDTH_SEVEN], ["dev", "vendor/sub", "devb", "--slot", "1_0"],
            ["dev", "vendor/sub", "devb", "--slot", "-1"], ["dev", "vendor/sub", "devb", "--task", "t1"],
            ["dev", "vendor/sub", "devb", "--r", "code"], ["dev", "vendor/sub", "devb", "--s", "1"],
            ["dev", "vendor/sub", "devb", "--slot", BIG], ["dev", "vendor/sub", "devb", "--slot", "+2"]],
    "sync": [["sync"], ["sync", "--repo", "code"], ["sync", "--repo", "code", "--slot", "1"], ["sync", "x"],
             ["sync", "--slot", "0"], ["sync", "--ta", "t"]],
}
CONFIG_FIELDS = ("command", "repo_command", "worktree_command", "name", "git", "owner", "user", "base", "protected",
                 "value", "repo", "readonly", "task", "user_ack", "folders", "slot", "force", "target")
WORKTREE_FIELDS = ("command", "submodule", "branch", "repo", "slot", "task", "onto")
GROUP_DEST = {"repo": "repo_command", "worktree": "worktree_command"}


class Parsed(Exception):
    def __init__(self, namespace):
        self.namespace = namespace


def parse_config(argv):
    if not argv:
        return 1, None
    parser_ = config_cmd.build_parser()
    ns = parser_.parse_args(argv)
    if getattr(ns, "command", None) is None:
        return 1, None
    dest = GROUP_DEST.get(ns.command)
    if dest and getattr(ns, dest, None) is None:
        parser_.parse_args([ns.command, "--help"])
        return 1, None
    return "ok", {k: getattr(ns, k) for k in CONFIG_FIELDS if hasattr(ns, k)}


def parse_worktree(argv):
    real = argparse.ArgumentParser.parse_args

    def capture(self, args=None, namespace=None):
        raise Parsed(real(self, args, namespace))

    argparse.ArgumentParser.parse_args = capture
    try:
        worktree_cmd.main(None, argv)
    except Parsed as parsed:
        return "ok", {k: getattr(parsed.namespace, k) for k in WORKTREE_FIELDS if hasattr(parsed.namespace, k)}
    finally:
        argparse.ArgumentParser.parse_args = real
    raise AssertionError("해석 뒤 빠져나오지 않았다")


lines = []
for tool, groups in (("config", CONFIG), ("worktree", WORKTREE)):
    for group, cases in groups.items():
        if not cases:
            print(f"[중단] 묶음 {tool} {group} 이 비었다", file=sys.stderr)
            sys.exit(1)
        for argv in cases:
            rc, values = "ok", None
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                try:
                    rc, values = (parse_config if tool == "config" else parse_worktree)(argv)
                except SystemExit as exc:
                    rc = exc.code
            if values is not None and isinstance(values.get("slot"), int) and abs(values["slot"]) >= I64_LIMIT:
                values["slot"] = f"큰 정수({len(str(values['slot']))}자리)"
            lines.append("\t".join([group, tool, json.dumps(argv, ensure_ascii=False), str(rc),
                                    json.dumps(values, ensure_ascii=False, sort_keys=True)]))
arguments.out.write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
print(f"인자 사례 {len(lines)}")
