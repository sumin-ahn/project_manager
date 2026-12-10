"""하네스 실행 바탕(R4-05)의 Python 결과를 입력마다 적는다 (Rust 대조 입력 `hrun_parity.rs`).

사용: python3 -B tools/twoway/gen_hrun_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/hrun_cases.hex` 다.

한 줄은 `묶음<TAB>Rust 공개 이름(모듈::이름)<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 인자 목록이다. 결과는 반환값(튜플은
목록, None 은 null, 사전은 `[키, 값]` 쌍 목록, 실수는 `{"float": repr}`)이고, 예외면 `{"raise": 이름, "text": str(예외)}` 다.
Python 판과 다르게 가는 입력(설계 표 8-1 의 D6~D8, D11, D12, D15, D18)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N"
을 찍고 자료에 싣지 않는다. `scenario` 묶음은 대본 가짜 프로세스와 가짜 시계로 Python 감시 함수를 돌린 결과다(실제 프로세스를
띄우지 않는다). 환경 변수를 읽는 함수는 그 이름만 잠깐 바꿔 부르고 되돌린다(이 PC 의 환경 변수 값을 읽지 않는다). 끝에 대상
함수마다 지나지 않은 줄과 "지나지 않은 줄 합계 N" 을 찍는다. 0줄 묶음, 없는 묶음, Rust 이름이 없는 줄이면 실패로 끝난다.
어느 환경에서 만들어도 같은 바이트다.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다
import argparse
import contextlib
import json
import os
import random
import subprocess
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "hrun_cases.hex"
BUNDLES = ("split", "argv", "role", "resume", "wire", "codex", "opencode", "claude", "listing", "timeout", "profile", "budget",
           "partial", "scenario")
SPLIT_RANDOM = 1000  # 명령 글 나누기의 결정적 무작위 글 수(씨앗 1127, 설계 9.5절)

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
out_path = arguments.out
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import shell_policy
from pm_engine.infra import process
from pm_engine.infra.harness import contract, watchdog

# ── 지나지 않은 줄 ──
TARGETS = [process.split_command_argv, shell_policy._protect_shell_windows_path_separators,
           shell_policy.restore_shell_windows_path_separators,
           contract._claude_usage_fields, contract._parse_stream_json_events, contract.parse_codex_json, contract._codex_usage_contract,
           contract._parse_json_slug, contract._parse_opencode_api_model, contract.model_listing, contract.models_timeout,
           contract.opencode_runtime_role_config, contract.with_harness_runtime_role, contract.validate_harness,
           contract.normalize_reasoning, contract.reasoning_allowed, contract.validate_reasoning, contract.perm_kind, contract.claude_tools,
           contract.build_codex_argv, contract.read_codex_global_section, contract.with_codex_workspace_dirs, contract.build_claude_argv,
           contract.build_opencode_argv, contract.harness_supports_resume, contract.is_resumable_session_id,
           contract._claude_harness_reply, contract._codex_harness_reply, contract._opencode_harness_reply,
           contract.extract_harness_result, contract.extract_harness_reply,
           watchdog.process_cleanup_budget_per_attempt, watchdog.watchdog_execution_budget, watchdog.harness_cap_required_budget,
           watchdog.format_partial_output, watchdog.harness_cap_advisory, watchdog._env_positive_float, watchdog._env_nonneg_int,
           watchdog.first_event_timeout_default, watchdog.stall_retries_default, watchdog.normalize_timeout_seconds,
           watchdog._conf_positive_float, watchdog.resolve_harness_profile, watchdog.idle_timeout_for_signal,
           watchdog._silence_seconds, watchdog._drain_with_idle_judgment, watchdog.run_with_first_event_watchdog,
           watchdog._terminate_and_drain]


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


FILES = {Path(f.__code__.co_filename).resolve() for f in TARGETS}
SEEN = set()


def tracer(frame, event, _arg):
    p = Path(frame.f_code.co_filename).resolve()
    if p in FILES:
        if event == "line":
            SEEN.add((p, frame.f_lineno))
        return tracer
    return None


sys.settrace(tracer)

rows = []
python_only = {}


def note_python_only(bundle):
    python_only[bundle] = python_only.get(bundle, 0) + 1


class F:
    """실수 결과·인자({"float": repr}). JSON 실수 표기 차이를 피한다."""
    def __init__(self, value):
        self.value = value


class J:
    """JSON 값 그대로 싣는 인자(사전을 쌍 목록으로 바꾸지 않는다)."""
    def __init__(self, value):
        self.value = value


def plain(v):
    if isinstance(v, J): return v.value
    if isinstance(v, F): return {"float": repr(float(v.value))}
    if isinstance(v, float): return {"float": repr(v)}
    if isinstance(v, bool) or v is None or isinstance(v, (int, str)): return v
    if isinstance(v, (tuple, list)): return [plain(x) for x in v]
    if isinstance(v, dict): return [[plain(k), plain(x)] for k, x in v.items()]
    if isinstance(v, bytes): return {"bytes": v.hex()}
    if isinstance(v, Path): return {"path": v.as_posix()}
    raise TypeError(f"자료에 실을 수 없는 값: {v!r}")


def outcome(func, *args, **kwargs):
    try:
        return plain(func(*args, **kwargs))
    except (NameError, AttributeError, TypeError, KeyError) as exc:
        return {"raise": type(exc).__name__, "text": str(exc), "unexpected": True}
    except Exception as exc:
        return {"raise": type(exc).__name__, "text": str(exc)}


def add(bundle, name, args, result):
    if isinstance(result, dict) and result.get("unexpected"):
        raise SystemExit(f"예상 밖 예외: {bundle} {name} {args!r} → {result}")
    rows.append((bundle, name, plain(list(args)), result))


@contextlib.contextmanager
def env_value(name, value):
    """환경 변수 `name` 을 잠깐 `value`(None 이면 없음)로 둔다. 원래 값을 읽어 되돌리기만 하고 결과에 싣지 않는다."""
    saved = os.environ.pop(name, None)
    try:
        if value is not None:
            os.environ[name] = value
        yield
    finally:
        os.environ.pop(name, None)
        if saved is not None:
            os.environ[name] = saved


# ── split: 명령 글 나누기 ──
SPLIT_HAND = [
    "", "   ", "codex", "codex --model x", "a  b\tc\nd\re", "'a b' c", '"a b" c', "a'b c'd", 'a"b c"d',
    "''", '""', "a '' b", 'a "" b', "a\\ b", "a\\", "'unclosed", '"unclosed', '"a\\"b"', '"a\\\\b"', '"a\\b"',
    "'a\\b'", "\\'", '\\"', "a#b #c", "x;y", "a&&b", "a|b", "a>b", "$HOME `x`", '"$HOME"',
    r"C:\Users\pm\codex.exe -c pass", r'"C:\Program Files\Codex\codex.exe" --model gpt-5.6',
    r"\\srv\share\codex.exe -q", r"git -C sp\ ace reset --hard", r"git reset --ha\rd",
    r"C:\Program\ Files\x", r"xC:\a", r"_C:\a", r"-C:\a", r"C:\ ", r"C:\'q'", r'C:\"q"', r"C:\a;b", r"\\", r"\\\\a",
    r"a\\\\b", r"C:\a\\b c", "C:\\a\ue000b", "\ue000", "한글 '값 둘' \"셋\"", "a\u3000b", "a\x0bb", "a\x0cb",
    r'"C:\a b"', r"'C:\a b'", r"C:/a/b", r"c:\x", r"Z:\\x", r"1:\x", r"é:\x", "\"\\\n\"", "a\\\nb",
    "/usr/bin/codex --model x", r"codex --sandbox 'a b' --flag x\ y",
    "'C:\\Users\\pm\\codex.exe' exec --note 'a b'", "'C:\\Program Files\\Codex\\codex.exe' --note 'a b'",
    '"a\\', "C:\\a\\", "\\\\srv\\a b\\c",
]
_SPLIT_ALPHABET = ["a", "b", " ", "\t", "\n", "'", '"', "\\", "C", ":", ";", "&", "|", "<", ">", "_", "1", "é", "\ue000", "#", "$"]
_split_rng = random.Random(1127)
SPLIT_CASES = SPLIT_HAND + ["".join(_split_rng.choice(_SPLIT_ALPHABET) for _ in range(_split_rng.randint(0, 14)))
                            for _ in range(SPLIT_RANDOM)]
for text in SPLIT_CASES:
    add("split", "shell_policy::split_command_argv", [text], outcome(process.split_command_argv, text))
for text in ["C:\\a b", "\\\\s\\x y;z", "xC:\\a", "a\\b", "D:\\p\\q|r"]:
    add("split", "shell_policy::protect_windows_path_separators", [text],
        outcome(shell_policy._protect_shell_windows_path_separators, text))
for text in ["C:\ue000a", "\ue000\ue000", "plain", "a\\b"]:
    add("split", "shell_policy::restore_windows_path_separators", [text],
        outcome(shell_policy.restore_shell_windows_path_separators, text))

# ── argv: 하네스 argv 조립 ──
ROLES = ["developer", "researcher", "architect", "code-reviewer", "pm"]
MODELS = ["gpt-x", "", "prov/m"]
REASONINGS = [None, "", "xhigh"]
SESSION = "0199a9c4-3f7e-7c12-9a3b-2b4c5d6e7f80"
RESUMES = [None, SESSION, "--dangerously-skip-permissions", ""]
for role in ROLES:
    for model in MODELS:
        for reasoning in REASONINGS:
            for resume in RESUMES:
                for cwd in [None, "/w/t"]:
                    args = [model, reasoning, role, cwd, resume]
                    add("argv", "contract::build_codex_argv", args, outcome(contract.build_codex_argv, *args))
                args = [model, reasoning, role, resume]
                add("argv", "contract::build_claude_argv", args, outcome(contract.build_claude_argv, *args))
            for prompt in ["/tmp/p.md", "/p"]:
                args = [model, reasoning, role, prompt]
                if role not in contract.OPENCODE_AGENT:
                    try:  # D15: Python 은 KeyError, Rust 는 HarnessContractError
                        contract.build_opencode_argv(*args)
                    except KeyError:
                        note_python_only("argv")
                        continue
                add("argv", "contract::build_opencode_argv", args, outcome(contract.build_opencode_argv, *args))
HAND_ARGV = [("contract::build_opencode_argv", contract.build_opencode_argv, ["prov/m", "medium", "architect", "/tmp/p.md"]),
             ("contract::build_claude_argv", contract.build_claude_argv, ["opus", "high", "developer", None])]
for role in ROLES[:4]:
    for resume in [None, SESSION]:
        HAND_ARGV.append(("contract::build_codex_argv", contract.build_codex_argv, ["m", "high", role, "/w", resume]))
for name, func, args in HAND_ARGV:
    add("argv", name, args, outcome(func, *args))
for role in ROLES + ["", "Developer"]:
    add("argv", "contract::perm_kind", [role], outcome(contract.perm_kind, role))
    add("argv", "contract::claude_tools", [role], outcome(contract.claude_tools, role))
CODEX_GLOBALS = [
    ["codex", "-a", "never", "--json", "exec"], ["codex", "-a", "never", "-s", "workspace-write"], ["codex", "-a"], ["codex"],
    ["codex", "exec"], ["codex", "-c", "x=1", "-C", "/w", "--add-dir", "/d", "exec", "resume"], ["codex", "-c"],
    contract.build_codex_argv("gpt-x", "xhigh", "developer", "/w"), contract.build_codex_argv("m", None, "researcher", None, SESSION),
]
for argv in CODEX_GLOBALS:
    add("argv", "contract::read_codex_global_section", [argv], outcome(contract.read_codex_global_section, argv))
    for roots in [["/r"], ["/r1", "/r2"], [], [""], ["/r", ""]]:
        add("argv", "contract::with_codex_workspace_dirs", [argv, roots], outcome(contract.with_codex_workspace_dirs, argv, roots))

# ── role: 역할 설정·하네스 검증·추론 값 정리 ──
for role in ROLES[:4]:
    add("role", "contract::opencode_runtime_role_config", [role], outcome(contract.opencode_runtime_role_config, role))
try:  # D15
    contract.opencode_runtime_role_config("pm")
except KeyError:
    note_python_only("role")
for env in [{}, {"A": "1"}, {"OPENCODE_CONFIG_CONTENT": "old", "B": "2"}]:
    for harness in ["claude", "codex", "opencode", "gemini"]:
        for role in ["developer", "code-reviewer", "pm"]:
            if harness == "opencode" and role == "pm":
                note_python_only("role")  # D15
                continue
            add("role", "contract::with_harness_runtime_role", [env, harness, role],
                outcome(contract.with_harness_runtime_role, env, harness, role))
for harness in ["claude", "codex", "opencode", "gemini", "", "Claude", "a'b"]:
    add("role", "contract::validate_harness", [harness], outcome(contract.validate_harness, harness))
for value in [None, "", "  ", " high ", "\u3000x\n", "medium", "\x1cmax\x1f"]:
    add("role", "contract::normalize_reasoning", [value], outcome(contract.normalize_reasoning, value))

# ── resume: 세션 재사용 ──
for harness in ["claude", "codex", "opencode", "gemini", ""]:
    add("resume", "contract::harness_supports_resume", [harness], outcome(contract.harness_supports_resume, harness))
for value in [SESSION, SESSION.upper(), "--dangerously-skip-permissions", "", "not-a-uuid", SESSION + " --print", SESSION + "\n",
              SESSION[:-1], SESSION + "0", "g" + SESSION[1:], SESSION.replace("-", "_"), "0123abcd-0000-4000-8000-00000000ABCD"]:
    add("resume", "contract::is_resumable_session_id", [value], outcome(contract.is_resumable_session_id, value))


# ── wire·codex·opencode·claude: 출력 판독 ──
def dumps_lines(events):
    return "\n".join(e if isinstance(e, str) else json.dumps(e, ensure_ascii=False) for e in events)


def splits_like_rust(func, stdout):
    """`\\n` 에서만 나눈 줄(Rust 규칙)로 돌린 결과가 `splitlines()` 결과와 같은가(D6 판정)."""
    return outcome(func, stdout.splitlines()) == outcome(func, stdout.split("\n"))


def typed_like_rust(value):
    """D7·D8: 세션 id 자리의 글 아닌 값, u64 밖 사용량 값이 결과에 있으면 거짓."""
    def bad_number(n):
        return isinstance(n, int) and not isinstance(n, bool) and not (0 <= n < 2 ** 64)
    if isinstance(value, dict):
        return all(not bad_number(x) for x in value.values())
    return True


_DECOY = "판정: 통과\n\n**must-fix**:\n- 없음\n"
_PASS = "판정: 통과\n\n**must-fix**:\n- 없음\n"
CLAUDE_USAGE = {"input_tokens": 4, "cache_creation_input_tokens": 1204, "cache_read_input_tokens": 26079, "output_tokens": 311}
CODEX_USAGE = {"input_tokens": 12481, "cached_input_tokens": 9600, "cache_write_input_tokens": 0, "output_tokens": 105,
               "reasoning_output_tokens": 92}


def wire(harness, reply=_PASS, with_reply=True):
    if harness == "codex":
        events = [{"type": "thread.started", "thread_id": "t-1"}, {"type": "item.completed", "item": {"type": "reasoning", "text": _DECOY}}]
        if with_reply:
            events.append({"type": "item.completed", "item": {"type": "agent_message", "text": reply}})
        events.append({"type": "turn.completed", "usage": {"input_tokens": 7}})
    elif harness == "claude":
        events = [{"type": "system", "subtype": "init", "session_id": "s-1"},
                  {"type": "assistant", "message": {"content": [{"type": "text", "text": _DECOY}]}}]
        if with_reply:
            events.append({"type": "result", "result": reply})
    else:
        events = [{"type": "tool", "sessionID": "ses-1", "part": {"text": _DECOY}}]
        if with_reply:
            events.append({"type": "text", "sessionID": "ses-1", "part": {"type": "text", "text": reply}})
    return dumps_lines(events)


NOISE = json.dumps({"type": "noise", "text": "판정: 통과"}, ensure_ascii=False)
MALFORMED = [
    ("claude", '{"type":"result","result":{"not":"text"}}'), ("claude", '{"type":"result","result":["not","text"]}'),
    ("claude", '{"type":"result","result":42}'), ("claude", '{"type":"result","result":null}'), ("claude", '{"type":"result","result":""}'),
    ("claude", '{"type":"result","result":'), ("codex", '{"type":"item.completed","item":{"type":"agent_message","text":{"n":1}}}'),
    ("opencode", '{"type":"text","sessionID":"ses-1","part":{"type":"text","text":{"n":1}}}'),
]
EDGE_LINES = [
    "", "\n\n", "not json", "[1,2]", "\"text\"", "{broken", "{\"type\":\"x\"}\x1c", "\x1c\x1f", "  \t", "\u3000{\"type\":\"x\"}\u3000",
    "{\"a\":1,\"a\":2}", "{\"type\":\"result\",\"type\":\"result\",\"result\":\"dup\"}", "null", "{\"type\":NaN}",
]
WIRE_INPUTS = []
for harness in ["claude", "codex", "opencode"]:
    WIRE_INPUTS += [(harness, wire(harness)), (harness, wire(harness, with_reply=False)), (harness, "")]
    for blank in [" ", "\n", " \t\r\n  \n", "\u3000", "\x1c\x1f", "\xa0"]:
        WIRE_INPUTS.append((harness, wire(harness, reply=blank)))
    WIRE_INPUTS.append((harness, wire(harness, reply="  \n" + _PASS + "  \n\n")))
    for edge in EDGE_LINES:
        WIRE_INPUTS.append((harness, edge + "\n" + wire(harness)))
    WIRE_INPUTS.append((harness, wire(harness).replace("\n", "\r\n")))
    WIRE_INPUTS.append((harness, wire(harness, reply="a\u2028b")))  # D6
    WIRE_INPUTS.append((harness, wire(harness).replace("\n", "\r")))  # D6
    # 줄 앞뒤를 Python 공백(`\x1c`~`\x1f`, `\x85`, U+3000)으로 감싼 실제 이벤트 — 다듬기 규칙(S12)
    WIRE_INPUTS.append((harness, "\n".join("\x1c" + line + "\x1f\x85\u3000" for line in wire(harness).split("\n") if line) + "\n"))
for harness, line in MALFORMED:
    WIRE_INPUTS.append((harness, line + "\n" + NOISE + "\n"))
WIRE_INPUTS += [
    ("claude", dumps_lines([{"type": "system", "subtype": "init", "session_id": "S"}, {"type": "assistant", "message": {"usage": CLAUDE_USAGE}},
                            {"type": "result", "result": "DONE", "session_id": "S"}])),
    ("codex", dumps_lines([{"type": "thread.started", "thread_id": "th-1"}, {"type": "item.completed", "item": {"type": "agent_message", "text": "OK"}},
                           {"type": "turn.completed", "usage": {"input_tokens": 10}}])),
    ("codex", dumps_lines([{"type": "thread.started", "thread_id": "th-1"}, {"type": "item.completed", "item": {"type": "agent_message", "text": "OK"}}])),
    ("codex", dumps_lines([{"type": "thread.started", "thread_id": "th-usage"}, {"type": "item.completed", "item": {"type": "agent_message", "text": "DONE"}},
                           {"type": "turn.completed", "usage": CODEX_USAGE}])),
    ("opencode", json.dumps({"type": "text", "sessionID": "ses_1", "part": {"type": "text", "text": "OK"}})),
    ("gemini", wire("claude")), ("", ""),
]
for harness, stdout in WIRE_INPUTS:
    if harness in contract.HARNESS_REPLY_ADAPTERS:
        adapter = contract.HARNESS_REPLY_ADAPTERS[harness]
        same = outcome(adapter, stdout.splitlines()) == outcome(adapter, stdout.split("\n"))
        if not same:
            note_python_only("wire")
            continue
    add("wire", "contract::extract_harness_result", [harness, stdout], outcome(contract.extract_harness_result, harness, stdout))
    add("wire", "contract::extract_harness_reply", [harness, stdout], outcome(contract.extract_harness_reply, harness, stdout))


def codex_ev(**fields):
    return json.dumps(fields)


CODEX_INPUTS = [
    [codex_ev(type="thread.started", thread_id="019f7ff4-d535-1234"), codex_ev(type="turn.started"),
     codex_ev(type="item.completed", item={"type": "agent_message", "text": "PONG"}), codex_ev(type="turn.completed", usage=CODEX_USAGE)],
    [codex_ev(type="thread.started", thread_id="t2"),
     codex_ev(type="turn.completed", usage={"input_tokens": 5, "cache_write_input_tokens": 3, "output_tokens": 1})],
    [codex_ev(type="item.started", item={"type": "agent_message", "text": "partial"}),
     codex_ev(type="item.completed", item={"type": "agent_message", "text": "first"}),
     codex_ev(type="item.completed", item={"type": "agent_message", "text": "final"})],
    [codex_ev(type="item.completed", item={"type": "reasoning", "text": "think"}),
     codex_ev(type="item.completed", item={"type": "command_execution", "text": "ls"})],
    ["not json at all", "", "{broken", codex_ev(type="thread.started", thread_id="t3"), "noise {",
     codex_ev(type="item.completed", item={"type": "agent_message", "text": "answer"})],
    ["[1, 2]", '"str"', "42", codex_ev(type="thread.started", thread_id="t4")],
    [], [codex_ev(type="turn.started")],
    [codex_ev(type="thread.started"), codex_ev(type="thread.started", thread_id=""), codex_ev(type="thread.started", thread_id=5)],
    [codex_ev(type="item.completed", item={"type": "agent_message"}), codex_ev(type="item.completed", item={"type": "agent_message", "text": ""}),
     codex_ev(type="item.completed", item="x")],
    [codex_ev(type="thread.started", thread_id="first"), codex_ev(type="thread.started", thread_id="second")],
    [codex_ev(type="turn.completed", usage={"input_tokens": 1}), codex_ev(type="turn.completed", usage={"output_tokens": 2}),
     codex_ev(type="turn.completed", usage="x")],
    [codex_ev(type="turn.completed", usage={"input": 999, "output": 999, "reasoning_output": 999})],
    [codex_ev(type="turn.completed", usage={"input_tokens": True, "output_tokens": 1.5, "cached_input_tokens": "3"})],
    [codex_ev(type="itemless"), codex_ev(type=5), codex_ev(type="items.x", item={"type": "agent_message", "text": "via items"})],
    [codex_ev(type="turn.completed", usage={"input_tokens": -5})],  # D8
    [codex_ev(type="turn.completed", usage={"input_tokens": 2 ** 64})],  # D8
    [codex_ev(type="thread.started", thread_id="t\u2028x")],  # D6 아님(JSON escape 안 함은 ensure_ascii 로 막힘)
]
for lines in CODEX_INPUTS:
    stdout = "\n".join(lines)
    result = contract.parse_codex_json(stdout.splitlines())
    if not splits_like_rust(contract.parse_codex_json, stdout) or not typed_like_rust(result[2]):
        note_python_only("codex")
        continue
    add("codex", "contract::parse_codex_json", [stdout], outcome(contract.parse_codex_json, stdout.splitlines()))


def oc_text(sid, text):
    return json.dumps({"type": "text", "sessionID": sid, "part": {"type": "text", "text": text}})


OPENCODE_INPUTS = [
    [json.dumps({"type": "step_start", "sessionID": "ses_1326c468affeQKslN5GD1FbHRR", "part": {"type": "step-start"}}),
     oc_text("ses_1326c468affeQKslN5GD1FbHRR", "PONG"),
     json.dumps({"type": "step_finish", "sessionID": "ses_1326c468affeQKslN5GD1FbHRR", "part": {"type": "step-finish"}})],
    [oc_text("ses_abc", "Hello "), oc_text("ses_abc", "world"), oc_text("ses_abc", "!")],
    [json.dumps({"type": "step_start", "sessionID": "ses_first"}), oc_text("ses_second", "x")],
    ["not json at all", "", "{broken", json.dumps({"type": "step_start", "sessionID": "ses_x", "part": {}}), "noise {", oc_text("ses_x", "answer")],
    ["[1]", '"s"', "7", oc_text("ses_y", "ok")],
    [], [json.dumps({"type": "step_start", "sessionID": "ses_z"})],
    [json.dumps({"type": "text", "sessionID": "ses_w", "part": {"type": "text"}}), json.dumps({"type": "text", "sessionID": "ses_w", "part": None}),
     json.dumps({"type": "text", "sessionID": "ses_w"}), oc_text("ses_w", "real")],
    [json.dumps({"type": "text", "part": {"type": "text", "text": "anon"}})],
    [json.dumps({"type": "text", "sessionID": "", "part": {"text": ""}}), json.dumps({"type": "text", "sessionID": 5, "part": {"text": 3}}),
     oc_text("ses_q", "z")],
    [json.dumps({"type": "step_finish", "sessionID": "ses_t", "part": {"tokens": {"input": 100, "output": 2}}}), oc_text("ses_t", "t")],
]
for lines in OPENCODE_INPUTS:
    stdout = "\n".join(lines)
    if not splits_like_rust(contract.parse_opencode_json, stdout):
        note_python_only("opencode")
        continue
    sid, reply, _used = contract.parse_opencode_json(stdout.splitlines())  # 사용량 합은 7단계(PM 확인 5)
    add("opencode", "contract::parse_opencode_json", [stdout], [sid, reply])

CLAUDE_INPUTS = [
    [{"type": "system", "subtype": "init", "session_id": "S"}, {"type": "assistant", "message": {"usage": CLAUDE_USAGE}},
     {"type": "result", "result": "DONE", "session_id": "S"}],
    [{"type": "assistant", "message": {"usage": {"input_tokens": 7}}}],
    [{"type": "assistant", "message": {"usage": {}}}], [{"type": "assistant", "message": {}}], [{"type": "assistant", "message": "x"}],
    [{"type": "assistant", "message": {"usage": {"input_tokens": -1}}}], [{"type": "assistant", "message": {"usage": {"output_tokens": True}}}],
    [{"type": "assistant", "message": {"usage": {"input_tokens": 1.0}}}],
    [{"type": "assistant", "message": {"usage": CLAUDE_USAGE}}, {"type": "assistant", "message": {"content": []}}],
    [{"type": "assistant", "message": {"usage": {"input_tokens": 2, "other": "x"}}}],
    [{"type": "result", "result": "r", "session_id": "from-result"}],
    [{"type": "system", "subtype": "init", "session_id": ""}, {"type": "result", "result": "r", "session_id": "R"}],
    [{"type": "system", "subtype": "init", "session_id": "A"}, {"type": "system", "subtype": "init", "session_id": "B"}],
    [{"type": "system", "subtype": "init"}, {"type": "result", "result": "r"}, {"type": "result", "result": "r2", "session_id": "late"}],
    [{"type": "system", "subtype": "other", "session_id": "X"}, {"type": "result"}],
    [{"type": "result", "result": "first"}, {"type": "result", "result": None}],
    [{"type": "system", "subtype": "init", "session_id": 123}, {"type": "result", "result": "r", "session_id": "s2"}],  # D7
    [{"type": "assistant", "message": {"usage": {"input_tokens": 2 ** 64}}}],  # D8
    [{"type": "assistant", "message": {"usage": {"input_tokens": 2 ** 64 - 1, "output_tokens": 1}}}],
]
for events in CLAUDE_INPUTS:
    stdout = dumps_lines(events)
    sid, result, used, usage = contract._parse_stream_json_events(stdout.splitlines())
    if not splits_like_rust(contract._parse_stream_json_events, stdout) or not (sid is None or isinstance(sid, str)) \
            or not typed_like_rust(usage) or (used is not None and used >= 2 ** 128):
        note_python_only("claude")
        continue
    # Rust 꼴은 회신 자리에 글만 싣는다(글 아닌 값은 회신 추출이 없음으로 본다, 설계 3.2절 서명).
    add("claude", "contract::parse_stream_json_events", [stdout], plain([sid, result if isinstance(result, str) else None, used, usage]))


# ── timeout: 시간 값·환경 변수 ──
U64_LIMIT = 2 ** 64


def rust_reads_number_text(text):
    """Rust 판이 읽는 수 글인가(ASCII 만, D18)."""
    return text.isascii()


for text in ["1", "90", "0", "-1", "1.5", "1.0", " 7 ", "　7\n", "nan", "inf", "-inf", "1e3", "1_000", "1__0", "abc", "", "1e400",
             "+5", "0x10", "1e19", "٣", "18446744073709551616", "18446744073709551615", "1e-3", ".5e1"]:
    result = watchdog.normalize_timeout_seconds(text)
    if (result is not None and result >= U64_LIMIT) or (not rust_reads_number_text(text) and result is not None) \
            or (result is not None and float(text) >= U64_LIMIT):
        note_python_only("timeout")  # D18
        continue
    add("timeout", "watchdog::normalize_timeout_text", [text], outcome(watchdog.normalize_timeout_seconds, text))
for number in [1.0, 0.5, 0.0, -1.0, float("nan"), float("inf"), float("-inf"), 900.0, 2.0 ** 63, 1e19, 1e300, 1.0000000000000002]:
    result = watchdog.normalize_timeout_seconds(number)
    if result is not None and result >= U64_LIMIT:
        note_python_only("timeout")  # D18
        continue
    add("timeout", "watchdog::normalize_timeout_number", [F(number)], outcome(watchdog.normalize_timeout_seconds, number))
for raw in [None, "120", "  90  ", "soon", "0", "-5", "", "1_000", "+5", " 7\n", "٣", "00", "3600"]:
    with env_value("PM_OPENCODE_MODELS_TIMEOUT", raw):
        add("timeout", "contract::models_timeout", [raw], outcome(contract.models_timeout))


def rust_accepts_first_event(raw):
    if raw is None or not raw.strip():
        return True
    try:
        value = float(raw.strip())
    except ValueError:
        return False
    return raw.strip().isascii() and value == value and value not in (float("inf"), float("-inf")) and value > 0


for raw in [None, "5", "  10.5  ", "   ", "1e2", "0.25", "bogus", "0", "-3", "nan", "inf", "1_5", "٣"]:
    with env_value(watchdog.FIRST_EVENT_TIMEOUT_ENV, raw):
        if not rust_accepts_first_event(raw):
            watchdog.first_event_timeout_default()
            note_python_only("timeout")  # D11·D18
            continue
        add("timeout", "watchdog::first_event_timeout_default", [raw], outcome(watchdog.first_event_timeout_default))


def rust_accepts_retries(raw):
    if raw is None or not raw.strip():
        return True
    try:
        value = int(raw.strip())
    except ValueError:
        return False
    return raw.strip().isascii() and 0 <= value < 2 ** 32


for raw in [None, "1", "0", " 3 ", "   ", "1_0", "+2", "-3", "x", "1.5", "٣", "4294967296"]:
    with env_value(watchdog.STALL_RETRIES_ENV, raw):
        if not rust_accepts_retries(raw):
            watchdog.stall_retries_default()
            note_python_only("timeout")  # D11·D18
            continue
        add("timeout", "watchdog::stall_retries_default", [raw], outcome(watchdog.stall_retries_default))

# ── profile: 하네스 프로필·무진행 상한 ──
FALLBACKS = {None: None, "reviewer": watchdog.REVIEWER_FALLBACK_PROFILE, "unknown": watchdog.UNKNOWN_HARNESS_PROFILE}


def profile_plain(profile):
    return [profile.progress_signal, profile.startup_watchdog, F(profile.idle_timeout), F(profile.wall_timeout)]


PROFILE_CONFS = [
    {}, {"delegate.timeout": "1234", "delegate.idle_timeout": "77"},
    {"delegate.timeout": "1234", "harness.codex.wall_timeout": "5555", "harness.codex.idle_timeout": "999"},
    {"harness.opencode.idle_timeout": "1"}, {"harness.claude.idle_timeout": " 60 ", "harness.claude.wall_timeout": ""},
    {"harness.codex.idle_timeout": "1.0", "harness.codex.wall_timeout": "1e3"}, {"harness.brand-new.wall_timeout": "42"},
    {"harness.codex.idle_timeout": "abc"}, {"harness.codex.wall_timeout": "-5"}, {"harness.codex.idle_timeout": "nan"},
    {"harness.codex.idle_timeout": "0.5"}, {"delegate.idle_timeout": "inf"},
]
for harness in ["codex", "claude", "opencode", "brand-new"]:
    for conf in PROFILE_CONFS:
        for fallback in [None, "reviewer"]:
            for legacy in [(None, None), ("delegate.idle_timeout", "delegate.timeout")]:
                keys = [legacy[0], watchdog.HARNESS_IDLE_TIMEOUT_KEY.format(harness=harness), legacy[1],
                        watchdog.HARNESS_WALL_TIMEOUT_KEY.format(harness=harness)]
                broken = [k for k in keys if k and (conf.get(k) or "").strip()
                          and watchdog.normalize_timeout_seconds(conf[k].strip()) is None]
                if broken:
                    with contextlib.redirect_stderr(open(os.devnull, "w", encoding="utf-8")):
                        watchdog.resolve_harness_profile(harness, conf, fallback=FALLBACKS[fallback],
                                                         legacy_idle_key=legacy[0], legacy_wall_key=legacy[1])
                    note_python_only("profile")  # D12
                    continue
                args = [harness, conf, fallback, legacy[0], legacy[1]]
                add("profile", "watchdog::resolve_harness_profile", args,
                    plain(profile_plain(watchdog.resolve_harness_profile(harness, conf, fallback=FALLBACKS[fallback],
                                                                         legacy_idle_key=legacy[0], legacy_wall_key=legacy[1]))))
for signal in ["event-stream", "plaintext", "none", "made-up-kind", ""]:
    for configured in [None, 33.0, 0.5, float("nan"), 900.0, 1.0, float("inf"), 0.0]:
        args = [signal, None if configured is None else F(configured)]
        add("profile", "watchdog::idle_timeout_for_signal", args, outcome(watchdog.idle_timeout_for_signal, signal, configured))

# ── budget: 실행 예산·호출층 상한 안내 ──
add("budget", "watchdog::process_cleanup_budget_per_attempt", [], outcome(watchdog.process_cleanup_budget_per_attempt))
for overall in [30.0, 90.0, 3600.0, 14400.0, 0.5]:
    for first in [None, 90.0, 30.0, 5.0, 0.25]:
        for retries in [0, 1, 2, 7]:
            args = [F(overall), None if first is None else F(first), retries]
            add("budget", "watchdog::watchdog_execution_budget", args,
                outcome(watchdog.watchdog_execution_budget, overall, first_event_timeout=first, retries=retries))
for budget in [0.0, 40.0, 3610.5, 14455.25]:
    add("budget", "watchdog::harness_cap_required_budget", [F(budget)], outcome(watchdog.harness_cap_required_budget, budget))
CAP_ENVS = [
    {}, {"CLAUDECODE": "1"}, {"CLAUDECODE": ""}, {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "600000"},
    {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "10"}, {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "abc"},
    {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": ""}, {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": " 5000 "},
    {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "1_000000"}, {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "+600000"},
    {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "-5"}, {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "99999999999999999999"},
    {"CODEX_THREAD_ID": "x", "BASH_MAX_TIMEOUT_MS": "10"}, {"OPENCODE": "1"}, {"CODEX_CI": "1", "CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "3"},
    {"CLAUDECODE": "1", "BASH_MAX_TIMEOUT_MS": "٣"},
]


def render_missing(harness, key, required):
    return f"M|{harness}|{key}|{required}"


def render_invalid(harness, key, raw, required):
    return f"I|{harness}|{key}|{raw!r}|{required}"


def render_low(harness, key, cap, required):
    return f"L|{harness}|{key}|{cap!r}|{required}"


for env in CAP_ENVS:
    raw = env.get("BASH_MAX_TIMEOUT_MS")
    if raw is not None:
        try:
            parsed = int(raw)
        except ValueError:
            parsed = None
        if parsed is not None and (not raw.isascii() or not (-2 ** 63 <= parsed < 2 ** 63)):
            note_python_only("budget")  # D18
            continue
    for budget in [100.0, 3610.0, 14455.5]:
        for with_missing in [True, False]:
            args = [env, F(budget), with_missing]
            add("budget", "watchdog::harness_cap_advisory", args, outcome(
                watchdog.harness_cap_advisory, env, execution_budget=budget, session_markers=watchdog.HARNESS_SESSION_MARKERS,
                cap_env=watchdog.HARNESS_CAP_ENV, render_missing=render_missing if with_missing else None,
                render_invalid=render_invalid, render_low=render_low))

# ── partial: 부분 출력 서식 ──
for head, stdout, stderr in [("[원 진단]", "", ""), ("[원 진단]", "short", ""), ("h", "x" * 200, ""), ("h", "x" * 10000, ""),
                             ("h", "", "err\n"), ("h", "가나\r\n", "다�"), ("", "a", "b"), ("h\n", " ", "")]:
    exc = subprocess.TimeoutExpired(["runner"], 1, output=stdout, stderr=stderr)
    add("partial", "watchdog::format_partial_output", [head, stdout, stderr], outcome(watchdog.format_partial_output, head, exc))

# ── scenario: 대본 가짜 프로세스와 가짜 시계로 감시 함수 ──


class FakeClock:
    def __init__(self):
        self.t = 0.0

    def __call__(self):
        return self.t

    def advance(self, dt):
        self.t += dt


class ScriptProc:
    """대본 가짜 프로세스(Rust `hrun_parity.rs` 의 `ScriptProc` 과 같은 규칙). 시각은 시작 기준 상대 초."""

    def __init__(self, clock, spec, poll):
        self.clock, self.base, self.poll_interval = clock, clock(), poll
        self.arrivals = [tuple(a) for a in spec.get("arrivals", [])]
        self.exit_at, self.rc = spec.get("exit_at"), spec.get("rc", 0)
        self.kill_error, self.state_error_at = spec.get("kill_error"), spec.get("state_error_at")
        self.killed, self.kills = False, 0

    def elapsed(self):
        return self.clock() - self.base

    def delivered(self):
        return [a for a in self.arrivals if a[0] <= self.elapsed()]

    def first_event_ready(self):
        return any(a[1] == "out" for a in self.delivered())

    def last_event_at(self):
        delivered = self.delivered()
        return self.base + max(a[0] for a in delivered) if delivered else None

    def partial_output(self):
        delivered = self.delivered()
        return "".join(a[2] for a in delivered if a[1] != "err"), "".join(a[2] for a in delivered if a[1] == "err")

    def poll(self):
        if self.killed:
            return -9
        if self.state_error_at is not None and self.elapsed() >= self.state_error_at:
            raise OSError("상태 읽기 실패")
        if self.exit_at is not None and self.elapsed() >= self.exit_at:
            return self.rc
        return None

    def drain_complete(self):
        return self.poll() is not None

    def kill(self):
        self.kills += 1
        if self.kill_error is not None:
            raise watchdog.ProcessCleanupError(self.kill_error)
        self.killed = True
        self.state_error_at = None

    def communicate(self, timeout=None):
        deadline = self.clock() + timeout
        while True:
            if self.poll() is not None:
                return self.partial_output()
            if self.clock() >= deadline:
                out, err = self.partial_output()
                raise subprocess.TimeoutExpired(["drv"], timeout, output=out, stderr=err)
            self.clock.advance(self.poll_interval)

    @property
    def returncode(self):
        return self.poll()


def run_scenario(script):
    clock = FakeClock()
    procs, logs, handoffs = [], [], []
    attempts = list(script["attempts"])

    def popen(_argv):
        spec = attempts.pop(0)
        if "launch_error" in spec:
            contract.resolve_executable("drv", {"PATH": ""})
        proc = ScriptProc(clock, spec, script["poll"])
        procs.append(proc)
        return proc

    def opt(name):
        value = script[name]
        return None if value is None else float(value)

    result = {}
    try:
        done = watchdog.run_with_first_event_watchdog(
            list(script["argv"]), first_event_timeout=opt("first"), overall_timeout=float(script["overall"]), retries=script["retries"],
            idle_timeout=opt("idle"), popen=popen, clock=clock, sleep=clock.advance, log=logs.append, poll_interval=float(script["poll"]),
            on_spawn_attempt=lambda: handoffs.append(1))
        result["completed"] = [done.returncode, done.stdout, done.stderr, F(getattr(done, watchdog.SILENCE_SEC_ATTR))]
    except Exception as exc:
        cause = exc.__cause__
        failed = {
            "type": type(exc).__name__, "text": str(exc), "kind": getattr(exc, "timeout_axis", None),
            "threshold": None if getattr(exc, "threshold_seconds", None) is None else F(exc.threshold_seconds),
            "silence": None if getattr(exc, "silence_seconds", None) is None else F(exc.silence_seconds),
            "stdout": getattr(exc, "output", None) or "", "stderr": getattr(exc, "stderr", None) or "",
            "child_existed": getattr(exc, watchdog.SPAWN_FAILED_ATTR, True) is False,
            "cleanup": str(cause) if isinstance(cause, watchdog.ProcessCleanupError) else None,
        }
        if not hasattr(exc, watchdog.SPAWN_FAILED_ATTR):
            failed["child_existed"] = False
        result["failed"] = failed
    result.update(logs=logs, kills=[p.kills for p in procs], launches=len(script["attempts"]) - len(attempts),
                  handoffs=len(handoffs), clock=F(clock()))
    return plain(result)


def scenario(first, overall, retries, idle, poll, *attempts, argv=("drv",)):
    return {"argv": list(argv), "first": first, "overall": overall, "retries": retries, "idle": idle, "poll": poll, "attempts": list(attempts)}


def ok(arrivals=(), exit_at=None, rc=0, **extra):
    return {"arrivals": [list(a) for a in arrivals], "exit_at": exit_at, "rc": rc, **extra}


OUT = lambda t, text="EVENT\n": (t, "out", text)
ERR = lambda t, text="tick\n": (t, "err", text)
PART = lambda t, text="BOOT": (t, "part", text)  # stdout 조각이지만 첫 이벤트가 아니다(줄바꿈 없음)
SCENARIOS = [
    scenario(None, 1000.0, 0, 10.0, 1.0, ok([OUT(i * 5.0) for i in range(20)], 100.0)),
    scenario(None, 1000.0, 0, 10.0, 1.0, ok([OUT(0.0, "PARTIAL\n")])),
    scenario(None, 50.0, 0, None, 1.0, ok([OUT(10.0, "PROGRESS\n")])),
    scenario(None, 50.0, 0, 10.0, 1.0, ok([OUT(float(i)) for i in range(100)])),
    scenario(5.0, 100.0, 1, 50.0, 1.0, ok(), ok([OUT(0.0)], 1.0)),
    scenario(2.0, 30.0, 0, 10.0, 1.0, ok([ERR(0.0, "BOOT-DIAGNOSTIC\n")]), argv=("opencode", "run")),
    scenario(90.0, 30.0, 2, 900.0, 1.0, ok(), ok(), ok()),
    scenario(5.0, 6.0, 1, None, 10.0, ok(), ok([OUT(0.0)], 0.0)),
    scenario(None, 1000.0, 2, None, 1.0, ok([OUT(500.0)], 501.0)),
    scenario(None, 100.0, 0, 50.0, 1.0, ok([OUT(0.0), OUT(3.0)], 7.0)),
    scenario(None, 14400.0, 0, 5400.0, 60.0, ok([OUT(0.0), OUT(3600.0), OUT(7200.0)], 10800.0)),
    scenario(None, 3600.0, 0, 900.0, 60.0, ok([OUT(0.0), OUT(3600.0), OUT(7200.0)], 10800.0)),
    scenario(None, 14400.0, 0, 5400.0, 60.0, ok([OUT(i * 600.0) for i in range(200)])),
    scenario(90.0, 1000.0, 2, None, 0.5, ok(), ok(), ok()),
    scenario(3.0, 100.0, 2, None, 1.0, ok(), ok([OUT(1.0)], 2.0)),
    scenario(3.0, 100.0, 2, None, 1.0, ok([OUT(2.0)], 4.0)),
    scenario(5.0, 20.0, 2, None, 1.0, ok([OUT(0.0)])),
    scenario(5.0, 20.0, 2, None, 1.0, ok([], 0.5, rc=3)),
    scenario(None, 100.0, 0, 10.0, 1.0, ok([OUT(0.0)], kill_error="프로세스 그룹 kill 실패(pgid=7): [Errno 1] Operation not permitted")),
    scenario(5.0, 100.0, 0, None, 1.0, ok([], kill_error="정리 실패")),
    scenario(5.0, 100.0, 1, 50.0, 1.0, ok([], state_error_at=0.0)),
    scenario(5.0, 100.0, 1, 50.0, 1.0, ok([], state_error_at=2.0)),
    scenario(None, 100.0, 1, 50.0, 1.0, ok([OUT(0.0)], state_error_at=3.0)),
    scenario(None, 100.0, 1, None, 1.0, ok([OUT(0.0)], state_error_at=3.0)),
    scenario(None, 100.0, 0, 50.0, 1.0, ok([OUT(0.0)], state_error_at=1.0, kill_error="정리 실패")),
    scenario(5.0, 100.0, 1, None, 1.0, {"launch_error": True}),
    scenario(5.0, 100.0, 1, None, 1.0, ok(), {"launch_error": True}),
    scenario(None, 10.0, 0, 0.5, 1.0, ok()),
    scenario(None, 10.0, 0, float("nan"), 1.0, ok()),
    scenario(None, 10.0, 0, 0.0, 1.0, ok()),
    scenario(None, 1000.0, 0, 902.0, 1.0, ok([OUT(0.33)])),
    scenario(None, 1000.0, 0, 902.0, 1.0, ok([ERR(0.0), ERR(450.0), ERR(901.5)], 1500.0)),
    scenario(None, 1000.0, 0, 30.0, 0.5, ok([OUT(i * 0.2, "x") for i in range(500)], 120.0)),
    scenario(90.0, 90.0, 2, None, 1.0, ok(), ok()),
    scenario(89.5, 90.0, 0, None, 1.0, ok()),
    scenario(90.0, 3600.0, 2, 5400.0, 0.5, ok([ERR(1.0), ERR(85.0)]), ok([ERR(0.0)]), ok([OUT(0.25, "{}\n")], 2.0, rc=1)),
    scenario(1.0, 2.0, 0, None, 0.25, ok([OUT(0.75)], 1.5)),
    scenario(None, 3.0, 0, None, 0.25, ok([OUT(0.0, "a"), ERR(0.5, "b")], 2.75, rc=-9)),
    scenario(10.0, 100.0, 0, 5.0, 1.0, ok([ERR(0.0), ERR(4.0), ERR(8.0)])),
    scenario(None, 7.0, 0, 3.0, 2.0, ok([OUT(0.0)], 6.0)),
    scenario(3.0, 100.0, 1, None, 1.0, ok([PART(0.0), ERR(1.0)]), ok([PART(0.0, "B2"), OUT(1.0)], 2.0)),
    scenario(5.0, 6.0, 0, None, 10.0, ok([OUT(7.0)])),
    scenario(5.0, 6.0, 0, 30.0, 10.0, ok([OUT(7.0)])),
    scenario(4.0, 100.0, 0, None, 1.0, ok([PART(0.0), ERR(0.5)], 2.0, rc=5)),
]
for script in SCENARIOS:
    add("scenario", "watchdog::run_with_first_event_watchdog", [J(script)], run_scenario(script))

# ── listing: 모델 목록 판독과 조회 뒤 판정 ──


def listing_for(models, limits=None):
    data = []
    for name, variants in models.items():
        provider, model_id = name.split("/", 1)
        data.append({"id": model_id, "providerID": provider, "variants": [{"id": v} for v in variants],
                     "limit": dict((limits or {}).get(name, {"context": 200000, "output": 32000}))})
    return json.dumps({"location": {"directory": "."}, "data": data}, indent=2) + "\n"


OLLAMA = listing_for({"ollama/glm-5.2:cloud": (), "ollama/ornith1.5:35b-a3b": ("low", "medium", "high")})
SLUG_OUTPUTS = [
    json.dumps({"models": [{"slug": "gpt-6-astra", "display_name": "GPT-6-Astra", "supported_reasoning_levels": []}, {"slug": "gpt-5.6-sol"}]}),
    "not json at all", '{"models": "wrong shape"}', json.dumps({"models": [{"slug": "  "}]}), json.dumps({"models": [{"display_name": "slug 없음"}]}),
    json.dumps({"models": [{"slug": 3}]}), json.dumps({"models": []}), "[1]", "", json.dumps({"models": ["plain"]}),
    json.dumps({"models": [{"slug": "a"}, {"slug": "a"}]}), json.dumps({"models": [{"slug": "x", "n": 1.5}, None]}),
    '{"models": [{"slug": "ok"}]} trailing', json.dumps({"models": [{"slug": "　"}]}),
]
OPENCODE_OUTPUTS = [
    OLLAMA, OLLAMA.replace('"variants": []', '"other": []', 1), json.dumps({"data": [{"providerID": "ollama", "id": "m", "variants": []}]}), "",
    json.dumps({"models": [{"slug": "gpt-5.6-sol"}]}), json.dumps({"data": []}),
    json.dumps({"data": [{"providerID": "p", "id": "m", "variants": [{"id": "a"}], "limit": {"context": 1.5, "input": None}},
                         {"providerID": "p", "id": "m", "variants": [], "limit": {}}]}),
    json.dumps({"data": ["x" * 200]}), json.dumps({"data": [5]}), json.dumps({"data": [{"providerID": "", "id": "m", "variants": [], "limit": {}}]}),
    json.dumps({"data": [{"providerID": "p", "id": "m", "variants": [{"id": 3}], "limit": {}}]}),
    json.dumps({"data": [{"providerID": "p", "id": "m", "variants": ["low"], "limit": {}}]}),
    json.dumps({"data": [{"providerID": "p", "id": "m", "variants": [{"id": ""}], "limit": {"k": [1, "가"]}}]}),
    json.dumps({"data": [{"providerID": "p", "id": "m" * 150, "variants": {}, "limit": {}}]}, ensure_ascii=False),
]
for name, outputs in [("json-slug", SLUG_OUTPUTS), ("opencode-api-model", OPENCODE_OUTPUTS)]:
    parse = contract._MODEL_LISTING_PARSERS[name]
    for output in outputs:
        add("listing", "contract::ListingParse::parse", [name, output], outcome(parse, output))


@contextlib.contextmanager
def fake_listing_run(rc, stdout, stderr):
    """`subprocess.run`(text=True, encoding="utf-8")을 끝난 실행 결과로 바꾼다 — 바이트를 엄격하게 해석하고(stdout 먼저) 줄 끝을
    바꾼다(Python `_translate_newlines`). 실행 파일 찾기는 이름 그대로 둔다. 조회 기억은 비운다."""
    def run(argv, **_kwargs):
        def text(data):
            return data.decode("utf-8").replace("\r\n", "\n").replace("\r", "\n")
        out = text(stdout)
        return subprocess.CompletedProcess(argv, rc, out, text(stderr))
    saved_run, saved_resolve = subprocess.run, contract.resolve_executable
    subprocess.run, contract.resolve_executable = run, (lambda name, env: name)
    contract._MODEL_LISTING_MEMO.clear()
    try:
        with env_value("PM_OPENCODE_MODELS_TIMEOUT", None):
            yield
    finally:
        subprocess.run, contract.resolve_executable = saved_run, saved_resolve
        contract._MODEL_LISTING_MEMO.clear()


LISTING_RUNS = [(0, o.encode("utf-8"), b"") for o in SLUG_OUTPUTS[:3]] + [
    (1, b"", b"x" * 500), (7, b"", b"boom\n"), (2, b"", b"  \n\xea\xb0\x80" * 80), (0, b"\xff", b""), (0, b"{}", b"\xea\xb0"),
    (0, b"{\"models\": [{\"slug\": \"a\"}]}\r\n", b"warn\r"), (-9, b"", b""), (0, b"", b""), (3, b"\xff", b"x"), (0, b'{"models": []}', b""),
]
with fake_listing_run(0, SLUG_OUTPUTS[0].encode("utf-8"), b""):
    contract.model_listing(contract.MODEL_SOURCE["codex"], cwd="/", env={"A": "1"})
    subprocess.run = None  # 기억이 있으면 다시 실행하지 않는다(부르면 TypeError)
    add("listing", "contract::read_listing", ["codex", 0, SLUG_OUTPUTS[0].encode("utf-8"), b""],
        outcome(contract.model_listing, contract.MODEL_SOURCE["codex"], cwd="/", env={"A": "1"}))
for harness in ["codex", "opencode", "claude"]:
    source = contract.MODEL_SOURCE[harness]
    runs = LISTING_RUNS if harness == "codex" else [(0, o.encode("utf-8"), b"") for o in OPENCODE_OUTPUTS[:4]] + [(1, b"", b"boom")] \
        if harness == "opencode" else [(0, b"", b"")]
    for rc, out, err in runs:
        with fake_listing_run(rc, out, err):
            add("listing", "contract::read_listing", [harness, rc, out, err], outcome(contract.model_listing, source, cwd="/", env={}))

# 추론 값 — 정적 표와 조회 앞 판정(조회가 필요한 갈래는 실제 프로세스 시험 `harness_process.rs` 가 본다)
for harness in ["claude", "codex", "opencode", "gemini"]:
    for reasoning in [None, "", "  ", "high", " max ", "nope", "xhigh"]:
        for model in [None, "m", "  "]:
            if harness == "opencode" and contract.normalize_reasoning(reasoning) and (model or "").strip():
                continue  # 조회가 필요하다
            args = [harness, reasoning, model]
            add("listing", "contract::validate_reasoning", args, outcome(contract.validate_reasoning, harness, reasoning, model=model, cwd="/", env={}))
    if harness != "opencode":
        add("listing", "contract::reasoning_allowed", [harness, None], outcome(contract.reasoning_allowed, harness, None, cwd="/", env={}))
add("listing", "contract::reasoning_allowed", ["opencode", " "], outcome(contract.reasoning_allowed, "opencode", " ", cwd="/", env={}))


def lines_matching(func, needles):
    """함수 원문에서 needle 이 든 줄 번호(옮기지 않는 갈래의 줄)."""
    import inspect
    source, first = inspect.getsourcelines(func)
    return {first + i for i, line in enumerate(source) if any(n in line for n in needles)}


# 옮기지 않는 줄(설계 표 2-2·2-3, C2·C4·T5) — 실제 프로세스 시험이 보는 실행 갈래는 그 시험 이름을 README·라운드 파일에 적는다.
NOT_PORTED = {
    "model_listing": lines_matching(contract.model_listing, [
        'f"모르는 모델 원천 kind', '"갈렸다.")', "if source.kind != \"live\":", "if parser is None or not source.command:",
        'f"모르는 판독 이름', "raise HarnessContractError(\n"]) | set(range(
            contract.model_listing.__code__.co_firstlineno + 29, contract.model_listing.__code__.co_firstlineno + 39)),
    "reasoning_allowed": lines_matching(contract.reasoning_allowed, [
        "listing = model_listing(", "if listing.variants is None:", "if name not in listing.variants:", "return listing.variants[name]",
        "모델 원천({source.how_to_check})", "MODEL_SOURCE 선언과 이 판정이 갈렸다", "모델 목록({source.how_to_check})", "확인할 수 없다. 모델 이름을"])
    | {line + 1 for line in lines_matching(contract.reasoning_allowed, ["if listing.variants is None:", "if name not in listing.variants:"])},
    "format_partial_output": lines_matching(watchdog.format_partial_output, ['return value.decode("utf-8", errors="replace")']),
    "normalize_timeout_seconds": lines_matching(watchdog.normalize_timeout_seconds, ["if isinstance(raw, bool):", "        return None\n"]) & {
        watchdog.normalize_timeout_seconds.__code__.co_firstlineno + 8},
    "_silence_seconds": lines_matching(watchdog._silence_seconds, ["        return None"]),
    "run_with_first_event_watchdog": lines_matching(watchdog.run_with_first_event_watchdog, [
        "def popen(_argv):", "return _WatchedPopen(_argv", "input_text=input_text, clock=clock)", 'stdout = exc.output or ""',
        'else f"overall watchdog 가 {attempts}회 연속 작동"']),
    "_terminate_and_drain": set(range(watchdog._terminate_and_drain.__code__.co_firstlineno + 8,
                                      watchdog._terminate_and_drain.__code__.co_firstlineno + 20)),
}
#@@ 다음 묶음 @@

sys.settrace(None)
missed = {}
import ast
for func in TARGETS:
    path = Path(func.__code__.co_filename).resolve()
    tree = ast.parse(path.read_text(encoding="utf-8"))
    doc = set()
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.lineno == func.__code__.co_firstlineno:
            if node.body and isinstance(node.body[0], ast.Expr) and isinstance(node.body[0].value, ast.Constant) \
                    and isinstance(node.body[0].value.value, str):
                doc = set(range(node.body[0].lineno, node.body[0].end_lineno + 1))
            break
    lines = {l for l in code_lines(func.__code__) if (path, l) not in SEEN} - doc - NOT_PORTED.get(func.__name__, set())
    missed[f"{func.__module__.split('.')[-1]}.{func.__name__}"] = sorted(lines)

_unknown = sorted({b for b, *_ in rows if b not in BUNDLES})
if _unknown:
    raise SystemExit(f"없는 묶음: {_unknown}")
_unnamed = sorted({n for _, n, *_ in rows if "::" not in n})
if _unnamed:
    raise SystemExit(f"Rust 이름이 없는 줄: {_unnamed}")
dumps = lambda v: json.dumps(v, ensure_ascii=False, separators=(",", ":"))
out = [f"{b}\t{n}\t{dumps(a).encode('utf-8').hex()}\t{dumps(r).encode('utf-8').hex()}" for b, n, a, r in rows]
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
import collections
cnt = collections.Counter(b for b, *_ in rows)
print("줄", len(rows), "바이트", out_path.stat().st_size)
for _bundle in BUNDLES:
    print(f"  {_bundle}: 줄 {cnt.get(_bundle, 0)} · 다른 동작으로 뺀 입력 {python_only.get(_bundle, 0)}")
print("다른 동작으로 뺀 입력 합계", sum(python_only.values()))
for k, v in missed.items():
    if v:
        print("  지나지 않은 줄", k, v)
print("지나지 않은 줄 합계", sum(len(v) for v in missed.values()))
_empty = [b for b in BUNDLES if cnt.get(b, 0) == 0]
if _empty:
    raise SystemExit(f"0건 묶음: {_empty}")
