"""Python 판 도구 호출 가드 구동기 (Rust 쪽은 `crates/pm-infra/examples/guard_drive.rs`, 출력이 같다. T-1144 설계 10.4절).

사용: python3 tools/twoway/guard_drive.py <엔진 tools 폴더> --home <홈 뿌리> --cases <사례 파일> --out <결과 파일>

홈은 대조 장치가 만든 4.1절 홈이다(슬롯 `work/code_1`, 기록 밖 worktree `work/code_9`, 홈 부모 폴더의 `foreign`·`nonrepo`).
사례 파일(`gen_guard_cases.py`)을 차례로 돌린다. 판정 사례마다 `{"id", "result"}`(판정 JSON 이나 허용 목록), `{"id",
"rejected"}`(허용 기록 거절 글), `{"id", "error"}`(엔진 오류) 가운데 하나와 그 뒤 허용 기록·세션 기록 폴더의 파일 이름과 내용
(`"files"`)을 JSON 한 줄로 쓴다. 상태 단계(`reset`·`rewrite_grants`·`todo`)는 줄을 쓰지 않는다. 홈 경로는 `{홈}`, 홈 부모는
`{밖}` 으로 가린다.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ERROR_TEXT = "엔진 오류"
SESSION_CLAIMS = "task-session-claims"

parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("tools", type=Path)
parser.add_argument("--home", type=Path, required=True)
parser.add_argument("--cases", type=Path, required=True)
parser.add_argument("--out", type=Path, required=True)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.tools))
from pm_engine.cli import hooks as cli_hooks  # noqa: E402
from pm_engine.domain import git_policy  # noqa: E402
from pm_engine.infra import pm_paths  # noqa: E402

HOME = arguments.home.resolve()
OUTSIDE = HOME.parent
LOCAL = HOME / ".project_manager" / ".local"
GRANT_DIR = LOCAL / git_policy.GIT_GRANT_DIR_NAME
CLAIM_DIR = LOCAL / SESSION_CLAIMS
LEASES = LOCAL / "worktree-leases.json"
TODO = LOCAL / "tasks" / "t1" / "todo.json"
ORIGINAL_LEASES = LEASES.read_bytes()
CWDS = {"home": HOME, "slot": HOME / "work" / "code_1", "shared": HOME / ".repos" / "code.git", "worktree": HOME / "work" / "code_9",
        "foreign": OUTSIDE / "foreign", "nonrepo": OUTSIDE / "nonrepo"}


def filled(text: str) -> str:
    return (text.replace("{SLOT}", str(CWDS["slot"])).replace("{BARE}", str(CWDS["shared"])).replace("{H}", str(HOME))
            .replace("{GRANTS}", git_policy.GIT_GRANT_DIR_NAME))


def filled_value(value):
    if isinstance(value, str):
        return filled(value)
    if isinstance(value, list):
        return [filled_value(item) for item in value]
    if isinstance(value, dict):
        return {filled(key): filled_value(item) for key, item in value.items()}
    return value


def listing() -> dict[str, str]:
    found = {}
    for folder in (GRANT_DIR, CLAIM_DIR):
        if folder.is_dir():
            for item in sorted(folder.iterdir()):
                relative = item.relative_to(LOCAL).as_posix()
                found[relative] = item.read_bytes().decode("utf-8", "replace") if item.is_file() else "<폴더>"
    return found


def reset() -> None:
    LEASES.write_bytes(ORIGINAL_LEASES)
    for folder in (GRANT_DIR, CLAIM_DIR):
        if folder.exists():
            shutil.rmtree(folder)
    if TODO.exists():
        TODO.unlink()


def rewrite_grants(form: str) -> None:
    for item in sorted(GRANT_DIR.iterdir()):
        if form == "cwd_home":
            data = json.loads(item.read_text(encoding="utf-8"))
            item.write_text(json.dumps({**data, "cwd": str(HOME)}) + "\n", encoding="utf-8", newline="\n")
        else:
            item.write_text("not json\n", encoding="utf-8", newline="\n")


def judge(case: dict) -> dict:
    home = pm_paths.home_at(HOME)
    cwd = str(CWDS[case["cwd"]])
    kind = case["kind"]
    if kind == "command":
        return cli_hooks.judge_git_check_command(
            home, case["session"], cwd, filled(case["command"]), shell=case["shell"], main_thread=case["main_thread"],
            grants=case["grants"], runner=subprocess.run,
        )
    if kind == "tool":
        return cli_hooks.judge_tool_input(home, case["session"], cwd, case["tool"], filled_value(case["input"]),
                                          main_thread=case["main_thread"])
    return cli_hooks.record_git_grants(home, case["session"], cwd, case["prompt"])


def run(case: dict) -> dict:
    row: dict = {"id": case["id"]}
    for name, value in case.get("env", {}).items():
        os.environ[name] = value
    try:
        row["result"] = judge(case)
    except ValueError as exc:
        if case["kind"] == "grant":
            row["rejected"] = str(exc)
        else:
            row["error"] = ERROR_TEXT
    except Exception:  # 엔진 오류의 형·글은 두 판이 다르다(D8). 일어났다는 사실만 맞댄다.
        row["error"] = ERROR_TEXT
    finally:
        for name in case.get("env", {}):
            os.environ.pop(name, None)
    row["files"] = listing()
    return row


def main() -> int:
    lines = []
    for case in json.loads(arguments.cases.read_text(encoding="utf-8")):
        kind = case["kind"]
        if kind == "reset":
            reset()
        elif kind == "rewrite_grants":
            rewrite_grants(case["form"])
        elif kind == "todo":
            TODO.parent.mkdir(parents=True, exist_ok=True)
            TODO.write_text(case["text"], encoding="utf-8", newline="\n")
        else:
            lines.append(json.dumps(run(case), ensure_ascii=False))
    arguments.out.write_text("".join(f"{line}\n" for line in lines), encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
