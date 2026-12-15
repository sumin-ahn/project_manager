"""파이썬 위임 채널 훅의 순수 규칙을 입력마다 돌린 결과를 hex 로 적는다 (Rust `pm-infra` 대조 입력, R7-03).

사용: python3 -B tools/twoway/gen_hook_channel_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/hook_channel_cases.hex` 다.

한 줄은 `함수 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON, 결과는 Python 반환값의 JSON 이다(구분자 `,`·`:`, 글자 그대로).
- `normalize_agent_name` [이름, 하네스, 등급 또는 null] → [역할, 등급], null, 또는 {"error": 예외 이름, "message": 글}
- `is_absolute` [OS("windows"·"posix"), 경로] → 참거짓(`PureWindowsPath`·`PurePosixPath` 의 `is_absolute`, Python 3.12)
- `materialize_cwd` [OS, 사유, cwd 또는 null] → 사유(`_materialize_cwd`, 실행 OS 판정을 그 OS 로 바꿔 끼움)
- `bounded_observation_text` [값, 한도] → 글
- `codex_spawn_role` [입력 객체] → 글
- `codex_envelope` [답("allow"·"deny"·"observed"), 사유, 실패 또는 null, 구분자("compact"·"one-line")] → 응답 JSON 글. 실패는
  [예외 이름, 글] 이고 Python 은 그 이름의 OSError 하위 형으로 `_codex_observation_failure` 를 부른다.
- `observation_line` [사건("PreToolUse"·"SubagentStart"), 판정, 사유, 입력 객체] → 관측 줄(시각은 `FIXED_TIME`)
같은 엔진이면 다시 만들어도 바이트가 같다.
"""
import argparse
import datetime as dt
import json
import sys
import tempfile
from pathlib import Path, PurePosixPath, PureWindowsPath

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "hook_channel_cases.hex"
FIXED_TIME = dt.datetime(2026, 12, 11, 5, 6, 7, 123456, tzinfo=dt.timezone.utc)

AGENT_NAMES = ["developer", " developer ", "developer-hard", "code-reviewer", "researcher", "architect", "Developer",
               "general-purpose", "default", "", "developer\u3000", "개발자"]
HARNESSES = ["claude", "codex", "opencode", " OpenCode ", "CLAUDE", "gemini", ""]
TIERS = [None, "normal", "hard", " HARD ", "Normal", "", "legendary"]

ABSOLUTE_INPUTS = [
    "C:\\x", "C:/x", "C:x", "C:", "c:\\", "\\x", "/x", "\\\\server\\share", "\\\\server\\share\\x", "//server/share/x",
    "\\\\server", "\\\\", "\\\\?\\C:\\x", "\\\\.\\pipe\\x", "\\\\?\\UNC\\server\\share\\x", "//server", "///x",
    "\\\\server\\\\share", "x", "", " /x", "/x ", "C:\\fixture\\work tree", "/fixture/worktree", "~/x", "1:\\x", "ab:\\x",
    "C:\\x\x00",
]

REASONS = [
    "[delegate-channel/deny] conf 는 codex/gpt — /pm-dev-delegate 스킬로 위임하라 (… --cwd <worktree> --ticket <T-NNNN>`)",
    "a <worktree> b <worktree>",
    "[delegate-channel/allow] conf 와 native harness 일치(codex)",
    "",
]
CWDS = [None, "", "   ", "/fixture/worktree", " /fixture/work tree ", "/a'b c", "C:\\fixture\\worktree", "C:\\fixture\\work tree",
        "C:\\a\"b", "C:\\x\\", "/한글 경로", "rel/x", "a&b", "100%"]

BOUNDED = [(None, 4), (5, 4), ("  abc  ", 4), ("abcd", 4), ("abcde", 4), ("가" * 512, 512), ("가" * 513, 512), ("\u3000x\u3000", 4),
           ("a\nb", 2), ("t" * 600, 512), ("", 1)]

SPAWN_INPUTS = [
    {"tool_input": {"agent_type": " developer "}}, {"tool_input": {"agent_type": 7}}, {"tool_input": "developer"},
    {"agent_type": "developer"}, {}, {"tool_input": {"agent_type": "x" * 300}}, {"tool_input": None},
]

FAILURES = [None, ["FileExistsError", "[Errno 17] File exists: '/h/.project_manager/.local/delegate-channel'"],
            ["PermissionError", "[Errno 13] Permission denied: '/h/d/codex-observations.jsonl.lock'"], ["OSError", " a\nb\r\nc "],
            ["OSError", ""], ["OSError", " \n "]]
DENY_REASONS = ["R 한", " ;R", "[delegate-channel/deny] 위임이 꺼져 있습니다 — x"]

OBSERVATION_PAYLOADS = [
    {"session_id": "s1", "turn_id": "t1", "agent_id": "a1", "tool_input": {"agent_type": "developer"}},
    {"session_id": "  s  ", "turn_id": "t" * 600, "agent_id": "a", "tool_input": {"agent_type": "x" * 300}},
    {"session_id": 42, "turn_id": None, "tool_input": "developer"},
    {"session_id": "s", "turn_id": "t", "agent_id": "가" * 600},
    {},
]
OBSERVATION_EVENTS = [("PreToolUse", "allow", "[delegate-channel/allow] 역할 매핑 미설정(delegate.developer.harness/.model)"),
                      ("PreToolUse", "deny", " 사유 " + "r" * 5000), ("SubagentStart", "", "")]


def compact(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


class FixedDateTime(dt.datetime):
    @classmethod
    def now(cls, tz=None):
        return FIXED_TIME.astimezone(tz)


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    arguments = parser.parse_args()
    sys.path.insert(0, str(arguments.engine))
    from pm_engine.app import codex_hook, delegate_channel
    from pm_engine.domain import codex_envelope, delegate_channel_rules
    from pm_engine.infra import codex_observation
    from pm_engine.infra.harness import contract

    rows = []
    for name in AGENT_NAMES:
        for harness in HARNESSES:
            for tier in TIERS:
                try:
                    normalized = delegate_channel_rules.normalize_agent_name(name, harness, tier)
                    result = list(normalized) if normalized is not None else None
                except ValueError as exc:
                    result = {"error": type(exc).__name__, "message": str(exc)}
                rows.append(("normalize_agent_name", [name, harness, tier], result))
    for path in ABSOLUTE_INPUTS:
        rows.append(("is_absolute", ["windows", path], PureWindowsPath(path).is_absolute()))
        rows.append(("is_absolute", ["posix", path], PurePosixPath(path).is_absolute()))
    original_platform = contract.running_on_windows
    try:
        for os_name in ("windows", "posix"):
            contract.running_on_windows = (lambda flag: (lambda: flag))(os_name == "windows")
            for reason in REASONS:
                for cwd in CWDS:
                    materialized = delegate_channel._materialize_cwd({"reason": reason}, cwd)["reason"]
                    rows.append(("materialize_cwd", [os_name, reason, cwd], materialized))
    finally:
        contract.running_on_windows = original_platform
    for value, limit in BOUNDED:
        rows.append(("bounded_observation_text", [value, limit], codex_observation._bounded_observation_text(value, limit)))
    for payload in SPAWN_INPUTS:
        rows.append(("codex_spawn_role", [payload], codex_envelope._codex_spawn_role(payload)))
    for failure in FAILURES:
        for answer in ("allow", "deny", "observed"):
            reasons = DENY_REASONS if answer == "deny" else [""]
            for reason in reasons:
                if answer == "observed":
                    result = {"suppressOutput": delegate_channel_rules.CODEX_OBSERVATION_SUPPRESS_OUTPUT}
                    layout = "one-line"
                else:
                    result = codex_envelope._codex_decision_envelope({"verdict": answer, "reason": reason})
                    layout = "compact"
                if failure is not None:
                    error_type = type(failure[0], (OSError,), {})
                    result = codex_hook._codex_observation_failure(result, error_type(failure[1]))
                text = compact(result) if layout == "compact" else json.dumps(result, ensure_ascii=False)
                rows.append(("codex_envelope", [answer, reason, failure, layout], text))
    original_datetime = codex_observation.dt.datetime
    codex_observation.dt.datetime = FixedDateTime
    try:
        with tempfile.TemporaryDirectory() as state:
            target = Path(state) / "codex-observations.jsonl"
            for event, verdict, reason in OBSERVATION_EVENTS:
                for payload in OBSERVATION_PAYLOADS:
                    if target.exists():
                        target.unlink()
                    status = f"decision_{verdict}" if event == "PreToolUse" else "observed"
                    if event == "SubagentStart":
                        reason_text = ("[delegate-channel/record] SubagentStart 관측 기록 — "
                                       "PreToolUse 대조는 board.py lint의 멱등 스캔이 수행")
                    else:
                        reason_text = reason
                    codex_observation._append_codex_observation(None, payload, hook_event_name=event, status=status,
                                                                reason=reason_text, state_dir=Path(state))
                    rows.append(("observation_line", [event, verdict, reason, payload], target.read_text(encoding="utf-8")))
    finally:
        codex_observation.dt.datetime = original_datetime

    lines = [f"{name}\t{compact(args).encode('utf-8').hex()}\t{compact(result).encode('utf-8').hex()}" for name, args, result in rows]
    arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    counts = {}
    for name, _, _ in rows:
        counts[name] = counts.get(name, 0) + 1
    print("cases", len(rows), " ".join(f"{name}={count}" for name, count in counts.items()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
