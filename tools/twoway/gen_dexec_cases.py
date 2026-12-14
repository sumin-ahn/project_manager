"""위임 시도 바탕(R4-06)의 Python 결과를 입력마다 적는다 (Rust 대조 입력 `dexec_parity.rs` 와 단위 시험 둘).

사용: python3 -B tools/twoway/gen_dexec_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/dexec_cases.hex` 다.

한 줄은 `묶음<TAB>Rust 이름(모듈::이름)<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 인자 목록이다. 결과는 반환값(튜플은 목록,
None 은 null, 사전은 `[키, 값]` 쌍 목록, 실수는 `{"float": repr}`)이고, 예외면 `{"raise": 이름, "text": str(예외)}` 다. 묶음:
render(안내 명령 렌더), env(자식 환경 키 이름), classify(실패 분류·재개 판정), result(감시 실패를 결과로 바꾸기), config(위임 설정
해소), meta(raw 머리, `# at:` 줄 뺌), budget(실행 예산), argv(하네스 argv 와 git 메타데이터 판정 중 git 을 부르지 않는 갈래),
note(읽기 역할 안내 글). result·note 는 crate 안 단위 시험이, 나머지는 `dexec_parity.rs` 가 읽는다.

Python 판과 다르게 가는 입력(설계 10장 D1·D2·D6·D7)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고 자료에 싣지
않는다. 환경 변수를 읽는 함수는 그 이름만 잠깐 바꿔 부르고 되돌린다(이 PC 의 환경 변수 값을 읽지 않는다). 홈은 임시 폴더에 만들고
결과에 경로를 싣지 않는다. 끝에 대상 함수마다 지나지 않은 줄과 "지나지 않은 줄 합계 N" 을 찍는다. 0줄 묶음, 없는 묶음, Rust 이름이
없는 줄이면 실패로 끝난다. 어느 환경에서 만들어도 같은 바이트다.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다
import argparse
import contextlib
import json
import os
import random
import shutil
import tempfile
from pathlib import Path, PurePosixPath, PureWindowsPath

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "dexec_cases.hex"
BUNDLES = ("render", "env", "classify", "result", "config", "meta", "budget", "argv", "note")
RANDOM_SEED = 1129
RENDER_RANDOM = 400   # 렌더 무작위 argv 수
CLASSIFY_RANDOM = 400  # 분류 무작위 결과 수

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
out_path = arguments.out
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import delegate_errors
from pm_engine.infra import delegate_config, pm_paths
from pm_engine.infra.harness import contract, delegate_env, delegate_run, delegate_temp, delegate_transport, watchdog

# ── 지나지 않은 줄 ──
TARGETS = [delegate_env.render_shell_token, delegate_env.render_shell_command, delegate_env._windows_argv_token,
           delegate_env._powershell_literal, delegate_env._windows_encoded_command, delegate_env._windows_command_is_paste_safe,
           delegate_env.build_env, delegate_env._env_source_value, delegate_env._with_resolved_child_env,
           delegate_env._harness_timeout_budget, delegate_env.max_declared_execution_path_budget,
           delegate_run.classify_infrastructure_failure, delegate_run.is_resume_session_missing, delegate_run.resume_rerun_reason,
           delegate_run._failure_scan_text, delegate_run._is_error_event, delegate_run._diagnostic_strings,
           delegate_run._timeout_failure_result, delegate_run._timeout_result_summary, delegate_run._default_run_fn,
           delegate_run._launch_failure_result, delegate_run._midrun_failure_result, delegate_run._cleanup_failure_result,
           delegate_run._build_target_argv, delegate_config._is_enabled, delegate_config.resolve_delegate,
           delegate_config.resolve_fallback, delegate_config.resolved_delegate_profile, delegate_config._format_meta,
           delegate_config._format_silence, delegate_transport._apply_workspace_git_dirs, delegate_transport._read_tmp_prompt_note,
           delegate_transport._retarget_exec_root_preamble]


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
    """실수 인자({"float": repr})."""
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


@contextlib.contextmanager
def windows_flag(windows):
    """`contract.running_on_windows` 를 잠깐 정한 값으로 둔다."""
    saved = contract.running_on_windows
    contract.running_on_windows = lambda: windows
    try:
        yield
    finally:
        contract.running_on_windows = saved


rng = random.Random(RANDOM_SEED)

# ── render: 안내 명령 렌더 ──
RENDER_HAND = [
    ["git", "-C", "/w/it's", "rev-parse", "HEAD"], ["git", "-C", "C:\\w", "status"], ["git", "-C", "C:\\a&b", "diff", "--cached"],
    ["git", "-C", "C:\\x\\y(1)\\", "status", "--short"], ["C:\\Program Files\\git.exe", "x"], ["git", "-C", "/w/a b", "x"],
    ["git", "-C", "%TEMP%\\w", "x"], ["git", "-C", "$HOME", "x"], ["git", "-C", "a`b", "x"], ["git", "-C", "a\nb", "x"],
    ["git", "-C", "", "x"], ["git", "-C", "한글 폴더", "status"], ["git", "-C", "a\"b", "x"], ["git", "-C", "C:\\a b\\", "x"],
    [], ["git"], ["cd", "/w/x"], ["a|b", "c"], ["x", "^"], ["x", "a<b>c"],
]
_RENDER_ALPHABET = ["a", "Z", "0", " ", "\t", "'", '"', "\\", "/", ":", ".", "-", "_", "%", "$", "`", "&", "|", "<", ">", "^", "(",
                    ")", "=", "+", "@", ",", "한", "é", "\n"]
RENDER_CASES = RENDER_HAND + [["".join(rng.choice(_RENDER_ALPHABET) for _ in range(rng.randint(0, 8)))
                               for _ in range(rng.randint(1, 4))] for _ in range(RENDER_RANDOM)]
for windows in (False, True):
    with windows_flag(windows):
        for argv in RENDER_CASES:
            add("render", "shell_render::render_shell_command", [windows, argv], outcome(delegate_env.render_shell_command, argv))
        for argv in RENDER_CASES:
            for token in argv:
                add("render", "shell_render::render_shell_token", [windows, token],
                    outcome(delegate_env.render_shell_token, token, windows=windows))

# ── env: 자식 환경 키 이름 ──
WINDOWS_SAMPLE = {
    "PATH": "C:\\Windows\\system32", "TEMP": "C:\\T", "TMP": "C:\\T", "SystemRoot": "C:\\Windows", "SystemDrive": "C:",
    "ComSpec": "C:\\Windows\\system32\\cmd.exe", "PATHEXT": ".COM;.EXE", "USERPROFILE": "C:\\Users\\u", "HOMEDRIVE": "C:",
    "HOMEPATH": "\\Users\\u", "APPDATA": "C:\\A", "LOCALAPPDATA": "C:\\L", "USERNAME": "u", "windir": "C:\\Windows",
}
POSIX_SAMPLE = {"PATH": "/usr/bin", "HOME": "/home/u", "LANG": "C.UTF-8", "TERM": "xterm", "USER": "u", "LOGNAME": "u", "TMPDIR": "/tmp"}
EXTRA = {"LC_ALL": "C", "LC_CTYPE": "C", "lc_lower": "x", "FOO_API_KEY": "leak", "GIT_DIR": "/g", "PM_SESSION_NAME": "s",
         "CLAUDECODE": "1", "CODEX_THREAD_ID": "t", "OPENCODE": "1", "PYTHONPATH": "/p", "SSH_AUTH_SOCK": "/s",
         "CODEX_HOME": "/c", "OPENAI_API_KEY": "k", "ANTHROPIC_API_KEY": "k", "CLAUDE_CONFIG_DIR": "/cc", "OPENCODE_CONFIG": "/oc",
         "OPENCODE_CONFIG_DIR": "/ocd", "XDG_CONFIG_HOME": "/x", "XDG_DATA_HOME": "/xd", "XDG_CACHE_HOME": "/xc",
         "XDG_STATE_HOME": "/xs"}
KEY_NAMES = sorted(set(WINDOWS_SAMPLE) | set(POSIX_SAMPLE) | set(EXTRA))


def env_case(windows, harness, source):
    try:
        built = delegate_env.build_env(harness, windows=windows, source=source)
    except delegate_errors.DelegateError as exc:
        return {"raise": "DelegateError", "text": str(exc)}
    return list(built)


def casefold_only(windows, source):
    """D1: 이름이 ASCII 밖 대소문자로만 허용 이름과 같은 키(Python casefold 는 찾고 Rust 는 찾지 않는다)."""
    if not windows:
        return False
    wanted = set(delegate_env.delegate_run_rules._ENV_ALLOWLIST_BASE) | set(delegate_env.delegate_run_rules._ENV_ALLOWLIST_WINDOWS)
    for names in delegate_env.delegate_run_rules._HARNESS_AUTH_ENV.values():
        wanted |= set(names)
    folded = {name.casefold() for name in wanted}
    return any(key.casefold() in folded and key.lower() != key.casefold() for key in source)


ENV_SOURCES = [POSIX_SAMPLE, WINDOWS_SAMPLE, {**POSIX_SAMPLE, **EXTRA}, {**WINDOWS_SAMPLE, **EXTRA}, {"PATH": "/usr/bin"},
               {"HOME": "/h"}, {}, {k.upper(): v for k, v in WINDOWS_SAMPLE.items()}, {k.lower(): v for k, v in WINDOWS_SAMPLE.items()},
               {**WINDOWS_SAMPLE, "ſystemRoot": "C:\\W"}, {k: v for k, v in WINDOWS_SAMPLE.items() if k not in ("TEMP", "TMP")}]
for _ in range(60):
    keys = rng.sample(KEY_NAMES, rng.randint(0, len(KEY_NAMES)))
    ENV_SOURCES.append({(key.lower() if rng.random() < 0.2 else key): "v" for key in keys})
for windows in (False, True):
    for harness in ("codex", "claude", "opencode"):
        for source in ENV_SOURCES:
            if casefold_only(windows, source):
                env_case(windows, harness, source)
                note_python_only("env")
                continue
            add("env", "delegate_env::child_env", [windows, harness, J(list(source.items()))], env_case(windows, harness, source))

# ── classify: 실패 분류·재개 판정 ──
D6_D7_CHARACTERS = ["\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x1f", "\x85", "\u2028", "\u2029"]


def splits_like_python_only(result):
    """D6·D7: 줄 나누기(`splitlines`)·`\\s` 가 Rust 와 갈리는 글자가 든 결과."""
    text = (result.get("stdout") or "") + (result.get("stderr") or "")
    return any(ch in text for ch in D6_D7_CHARACTERS)


def ev(**fields):
    return json.dumps(fields, ensure_ascii=False)


CLASSIFY_TEXTS = [
    "", "boom", "rate_limit_exceeded", "You've hit your usage limit.", "unexpected status 401 Unauthorized", "tests rejected: must-fix",
    "Rate limit reached for gpt", "usage limit has been reached", "insufficient_quota", "HTTP 429 Too Many Requests",
    "too many requests (429)", "diag\nrate_limit\ndiag", "rate_limit_options_menu", "configuration key rate_limit is invalid",
    "billing_error", "rate_limit_error", "Credit balance is too low", "credit balance too low", "invalid_api_key", "Not logged in",
    "login required", "please run `codex login`", "authentication failed: invalid_state", "invalid_state for authentication",
    "authentication_failed", "authentication_error", "overloaded", "server_error", "No conversation found", "session not found",
    "conversation not found", "Error: x no rollout found for thread id 1 (code -32600)", "no rollout found for thread id 1 (code -1)",
    "[opencode 첫-이벤트 stall: x]", "Model not found: a/b",
]
STDOUT_SHAPES = [
    "", ev(type="error", message="stream error: rate_limit_exceeded"), ev(type="result", is_error=True, result="rate_limit_exceeded"),
    ev(type="item.completed", item={"type": "agent_message", "text": "rate_limit_exceeded"}),
    ev(type="item.completed", item={"type": "error", "message": "401 Unauthorized"}),
    ev(type="system", subtype="api_retry", error="authentication_failed", session_id="s"),
    ev(type="assistant", error="rate_limit", message={"content": [{"type": "text", "text": "Not logged in"}]}),
    ev(type="error", error={"type": "provider.error", "response": {"body": ev(type="error", error={"type": "rate_limit_error"})}}),
    ev(type="error", error={"name": "UnknownError", "data": {"message": "Model not found: a/b"}}),
    "not json", "[1, 2]", ev(type="text", part={"text": "session not found"}), ev(type="error", subtype="x", content="no conversation found"),
    ev(type="Error_Event", detail=["billing_error", {"reply": "insufficient_quota"}]),
]
CLASSIFY_RESULTS = []
for rc in (0, 1, 2, 127):
    for flags in ({}, {"timed_out": True}, {"launch_failed": True}, {"stalled": True}, {"cleanup_failed": True}):
        CLASSIFY_RESULTS.append({"returncode": rc, "stdout": "", "stderr": "", **flags})
for text in CLASSIFY_TEXTS:
    for rc in (0, 1):
        CLASSIFY_RESULTS.append({"returncode": rc, "stdout": "", "stderr": text})
for shape in STDOUT_SHAPES:
    for rc in (0, 1):
        CLASSIFY_RESULTS.append({"returncode": rc, "stdout": shape, "stderr": ""})
for _ in range(CLASSIFY_RANDOM):
    stdout = "\n".join(rng.choice(STDOUT_SHAPES) for _ in range(rng.randint(0, 3)))
    stderr = rng.choice(CLASSIFY_TEXTS) + rng.choice(["", " ", "\n", "\r\n", "\x1c", "\u2028"])
    flags = rng.choice([{}, {"timed_out": True}, {"stalled": True}, {}, {}])
    CLASSIFY_RESULTS.append({"returncode": rng.choice([0, 1, 1, 2]), "stdout": stdout, "stderr": stderr, **flags})
SESSION = "11111111-2222-4333-8444-555555555555"
for result in CLASSIFY_RESULTS:
    if splits_like_python_only(result):
        delegate_run.classify_infrastructure_failure(result)
        note_python_only("classify")
        continue
    add("classify", "delegate_run::classify_infrastructure_failure", [J(result)], outcome(delegate_run.classify_infrastructure_failure, result))
    add("classify", "delegate_run::is_resume_session_missing", [J(result)], outcome(delegate_run.is_resume_session_missing, result))
    for observed in (None, SESSION, "99999999-2222-4333-8444-555555555555"):
        add("classify", "delegate_run::resume_rerun_reason", [J(result), observed, SESSION],
            outcome(delegate_run.resume_rerun_reason, result, observed, SESSION))

# ── result: 감시 실패를 결과로 ──
RESULT_KEYS = ("returncode", "stdout", "stderr", "timed_out", "launch_failed", "stalled", "idle_killed", "cleanup_failed",
               "silence_sec", "timeout_axis", "timeout_threshold_sec")
RESULT_DEFAULTS = {"timed_out": False, "launch_failed": False, "stalled": False, "idle_killed": False, "cleanup_failed": False,
                   "silence_sec": None, "timeout_axis": None, "timeout_threshold_sec": None}


def run_result(value):
    """RunResult 사전 → 칸 차례 쌍 목록(없는 칸은 기본값, 실수는 {"float"})."""
    merged = {**RESULT_DEFAULTS, **value}
    unknown = set(merged) - set(RESULT_KEYS)
    if unknown:
        raise SystemExit(f"모르는 결과 칸: {unknown}")
    out = []
    for key in RESULT_KEYS:
        item = merged[key]
        if key in ("silence_sec", "timeout_threshold_sec") and item is not None:
            item = {"float": repr(float(item))}
        out.append([key, item])
    return out


work = Path(tempfile.mkdtemp(prefix="dexec-gen-"))
(work / "home" / ".project_manager").mkdir(parents=True)
HOME = pm_paths.home_at(work / "home")


def default_run(harness, timeout, raised):
    saved = watchdog.run_with_first_event_watchdog

    def fake(*_args, **_kwargs):
        raise raised

    watchdog.run_with_first_event_watchdog = fake
    try:
        return delegate_run._default_run_fn(HOME, ["drv"], stdin_text=None, cwd=".", env={}, timeout=timeout, harness=harness)
    finally:
        watchdog.run_with_first_event_watchdog = saved


OUTPUTS = [("", ""), ("PARTIAL", "warn"), ("a\nb", " tail \n"), ("한글", "")]
for harness in ("codex", "claude", "opencode"):
    for threshold in (2.0, 3.0, 900.0, 1234.5, 0.4):
        for silence in (None, 0.0, 2.4, 2.5, 899.6, 3.5):
            for stdout, stderr in OUTPUTS:
                shown = None if silence is None else F(silence)
                if silence is not None:
                    idle = watchdog.IdleTimeoutExpired(["drv"], threshold, idle_seconds=silence, output=stdout, stderr=stderr)
                    add("result", "delegate_run::timeout_failure_result", [harness, "idle", F(threshold), shown, stdout, stderr],
                        run_result(default_run(harness, 600, idle)))
                wall = watchdog.WallTimeoutExpired(["drv"], threshold, silence_seconds=silence, output=stdout, stderr=stderr)
                add("result", "delegate_run::timeout_failure_result", [harness, "wall", F(threshold), shown, stdout, stderr],
                    run_result(default_run(harness, 600, wall)))
        for stdout, stderr in OUTPUTS:
            message = f"startup stall 이 3회 연속 발생(실제 작동: 첫 이벤트 임계 {threshold:.0f}s 초과) — 재시도 소진."
            stall = watchdog.StallWatchdogError(message, timeout_axis="first-event", threshold_seconds=threshold, silence_seconds=1.5,
                                                output=stdout, stderr=stderr)
            add("result", "delegate_run::stall_failure_result", [message, F(threshold), F(1.5), stdout, stderr],
                run_result(default_run(harness, 600, stall)))
    for cause in (FileNotFoundError(2, "No such file or directory", "codex"), PermissionError(13, "Permission denied", "x")):
        add("result", "delegate_run::launch_failure_result", [harness, str(cause)], run_result(default_run(harness, 600, cause)))
    for cause in (OSError(32, "Broken pipe"), OSError("상태 읽기 실패")):
        add("result", "delegate_run::midrun_failure_result", [harness, str(cause)], run_result(default_run(harness, 600, cause)))
    for stdout, stderr in OUTPUTS:
        cleanup = watchdog.ProcessCleanupError("끊기 실패", output=stdout, stderr=stderr)
        add("result", "delegate_run::cleanup_failure_result", [harness, str(cleanup), stdout, stderr],
            run_result(default_run(harness, 600, cleanup)))
for kind in ("idle", "wall", "first-event"):
    for threshold in (2.0, 3600.0, 1234567.0, 0.25):
        for silence in (None, 2.0, 2.0123456, 0.00001):
            result = {"returncode": 1, "stdout": "", "stderr": "", "timeout_axis": kind, "timeout_threshold_sec": threshold}
            if silence is not None:
                result["silence_sec"] = silence
            add("result", "delegate_run::timeout_result_summary", [J(run_result(result))],
                outcome(delegate_run._timeout_result_summary, result, fallback_timeout=1))

# ── config: 위임 설정 해소 ──
ENABLED_VALUES = ["", " ", "true", "TRUE", " On ", "1", "yes", "false", " OFF", "0", "no", "flase", "enabled", "2"]
for value in ENABLED_VALUES + [None]:
    conf = {} if value is None else {"delegate.enabled": value}
    lowered = (value or "").strip().lower()
    if lowered and lowered not in ("true", "1", "yes", "on", "false", "0", "no", "off"):
        delegate_config._is_enabled(conf)
        note_python_only("config")  # D2
        continue
    add("config", "delegate_config::delegate_enabled", [J(list(conf.items()))], outcome(delegate_config._is_enabled, conf))
CONF_KEYS = ["harness", "model", "reasoning"]
CONF_VALUES = {"harness": ["codex", "claude", "opencode", " codex ", "gemini", ""], "model": ["gpt-x", " m ", "", "ollama/glm:cloud"],
               "reasoning": ["high", "", " xhigh ", None]}
CONFS = [{}]
for _ in range(120):
    conf = {}
    for prefix in ("delegate.developer", "delegate.developer.hard", "delegate.developer.fallback", "delegate.developer.hard.fallback",
                   "delegate.code-reviewer"):
        if rng.random() < 0.5:
            for key in CONF_KEYS:
                if rng.random() < 0.8:
                    value = rng.choice(CONF_VALUES[key])
                    if value is not None:
                        conf[f"{prefix}.{key}"] = value
    CONFS.append(conf)
for conf in CONFS:
    for role in ("developer", "code-reviewer"):
        for tier in ("normal", "hard"):
            add("config", "delegate_config::resolve_delegate", [J(list(conf.items())), role, tier, None, None, None],
                outcome(delegate_config.resolve_delegate, conf, role, tier, None, None, None))
            add("config", "delegate_config::resolve_fallback", [J(list(conf.items())), role, tier],
                outcome(delegate_config.resolve_fallback, conf, role, tier))
for cli in [("claude", "opus", None), ("claude", None, None), (None, "opus", None), ("gemini", "m", "high"), ("codex", "gpt-x", " high "),
            ("", "", None)]:
    add("config", "delegate_config::resolve_delegate", [J([]), "developer", "normal", *cli],
        outcome(delegate_config.resolve_delegate, {}, "developer", "normal", *cli))
for profile in [("codex", "gpt-x", None), ("opencode", "prov/m", "high")]:
    add("config", "delegate_config::resolved_delegate_profile", list(profile), outcome(delegate_config.resolved_delegate_profile, *profile))

# ── meta: raw 머리(# at: 줄 뺌) ──


def meta_without_at(*args, **kwargs):
    text = delegate_config._format_meta(*args, **kwargs)
    return "\n".join(line for line in text.split("\n") if not line.startswith("# at: "))


for argv in (["codex", "exec"], ["opencode", "run", "a b"], []):
    for elapsed in (0.0, 12.04, 12.05, 1.25):
        for silence, idle in ((None, False), (931.4, True), (2.0, False), (0.05, True)):
            for extra in ({}, {"primary_raw": "/r/p.txt", "reasoning": "high", "local_conf_path": "/h/.project_manager/local.conf",
                               "profile_source": "cli"},
                          {"transport_sandbox_path": "/w", "transport_prompt_path": "/w/p.md", "transport_binding_mode": "lexical"}):
                kwargs = {"attempt": "primary", "silence_sec": silence, "idle_killed": idle, **extra}
                args = [argv, 1, "codex", "m", F(elapsed), "out\n", "err", kwargs.get("attempt"), kwargs.get("primary_raw"),
                        kwargs.get("reasoning"), kwargs.get("local_conf_path"), kwargs.get("profile_source", "local-conf"),
                        None if silence is None else F(silence), idle, kwargs.get("transport_sandbox_path"),
                        kwargs.get("transport_prompt_path"), kwargs.get("transport_binding_mode")]
                call = {**kwargs}
                if "local_conf_path" in call:
                    call["local_conf_path"] = PurePosixPath(call["local_conf_path"])
                add("meta", "delegate_config::format_meta", args,
                    outcome(meta_without_at, argv, 1, "codex", "m", elapsed, "out\n", "err", **call))

# ── budget: 실행 예산 ──
for retries, first in (("2", "90"), ("0", "90"), ("5", "30"), (None, None), ("1", "1000")):
    with env_value(watchdog.STALL_RETRIES_ENV, retries), env_value(watchdog.FIRST_EVENT_TIMEOUT_ENV, first):
        for harness in ("codex", "claude", "opencode"):
            for timeout in (30, 90, 600, 14400, 1):
                add("budget", "delegate_env::harness_timeout_budget", [harness, timeout, retries, first],
                    outcome(delegate_env._harness_timeout_budget, HOME, harness, timeout))
        add("budget", "delegate_env::max_declared_execution_path_budget", [retries, first],
            outcome(delegate_env.max_declared_execution_path_budget, HOME))

# ── argv: 하네스 argv 와 git 을 부르지 않는 메타데이터 판정 ──


def contract_as_delegate(func, *args):
    """설계 3.3절: 하네스 계약 오류는 위임 오류로 글만 옮긴다(Rust `build_target_argv` 의 `DelegateError`)."""
    try:
        return plain(func(*args))
    except contract.HarnessContractError as exc:
        return {"raise": "DelegateError", "text": str(exc)}


for harness in ("codex", "claude", "opencode"):
    for role in ("developer", "architect", "code-reviewer", "researcher"):
        for reasoning in (None, "", "high"):
            for resume in (None, SESSION, "--bad"):
                if harness == "opencode" and resume is not None:
                    continue
                args = [harness, "m/x", reasoning, role, "/w/t", "/w/t/p.md" if harness == "opencode" else None, resume]
                add("argv", "delegate_transport::build_target_argv", args,
                    contract_as_delegate(delegate_run._build_target_argv, harness, "m/x", reasoning, role, PurePosixPath("/w/t"),
                                         PurePosixPath("/w/t/p.md") if harness == "opencode" else PurePosixPath(), resume))
CORRUPT = [["codex", "-a", "never", "-s", "danger-full-access", "exec", "-C", "/w"],
           ["codex", "-a", "never", "-s", "workspace-write", "exec", "--json"], ["codex", "-a", "never", "-s", "workspace-write", "-C", "/w"],
           ["codex", "-a", "never", "-s"], ["codex", "--json", "x", "-s", "read-only", "exec", "-C", "/w"],
           ["codex", "-a", "never", "exec", "-C", "/w"]]
READ_ONLY = [contract.build_codex_argv("m", None, "code-reviewer", "/w/other"), contract.build_claude_argv("m", None, "developer"),
             contract.build_opencode_argv("m", None, "developer", "/p")]
for argv in CORRUPT + READ_ONLY + [contract.build_codex_argv("m", None, "developer", "/w/other")]:
    for mode in ("workspace-add-dir", "add-dir", "role-agent"):
        add("argv", "delegate_transport::apply_workspace_git_dirs", [argv, mode, "/w/source"],
            outcome(delegate_transport._apply_workspace_git_dirs, list(argv), mode, PurePosixPath("/w/source")))

# ── note: 읽기 역할 안내 글 ──
# 경로는 만든 OS 와 상관없이 같은 글이 되게 순수 경로(PurePosixPath·PureWindowsPath)로 준다. Windows 판 입력은 Windows 꼴 경로다.
NOTE_PATHS = {
    False: [("/w/repo", "/h/.project_manager/.local/tmp/pm_delegate_read_1_abc"), ("/w/it's here", "/h/tmp/pm_delegate_read_2_x"),
            ("/w/a&b(1)", "/t/x y")],
    True: [("C:\\w\\repo", "C:\\h\\.project_manager\\.local\\tmp\\pm_delegate_read_1_abc"),
           ("C:\\w\\it's here", "C:\\h\\tmp\\pm_delegate_read_2_x"), ("C:\\w\\a&b(1)", "D:\\t\\x y")],
}
for windows in (False, True):
    pure = PureWindowsPath if windows else PurePosixPath
    with windows_flag(windows):
        for harness in ("codex", "claude", "opencode"):
            for cwd, path in NOTE_PATHS[windows]:
                writable = str(pure(path) / "opencode") if harness == "opencode" else path
                read_tmp = delegate_temp._ReadRoleTemp(pure(path), parent_fd=None, identity=(0, 0), owned_fds=[],
                                                       writable_path=pure(writable))
                add("note", "delegate_transport::read_tmp_prompt_note", [windows, harness, cwd, path, writable],
                    outcome(delegate_transport._read_tmp_prompt_note, harness, pure(cwd), read_tmp))
                add("note", "delegate_transport::retarget_exec_root_preamble", [windows, cwd, path, writable],
                    outcome(delegate_transport._retarget_exec_root_preamble, pure(cwd), pure(path), pure(writable)))

sys.settrace(None)
shutil.rmtree(work)

# ── 쓰기와 요약 ──
names_by_bundle = {}
for bundle, name, _args, _result in rows:
    if bundle not in BUNDLES:
        raise SystemExit(f"모르는 묶음: {bundle}")
    if "::" not in name:
        raise SystemExit(f"Rust 이름 없음: {name}")
    names_by_bundle.setdefault(bundle, set()).add(name)
lines = []
for bundle, name, args, result in rows:
    lines.append("\t".join([bundle, name, json.dumps(args, ensure_ascii=False, separators=(",", ":")).encode().hex(),
                            json.dumps(result, ensure_ascii=False, separators=(",", ":")).encode().hex()]))
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_bytes(("\n".join(lines) + "\n").encode())
for bundle in BUNDLES:
    count = sum(1 for row in rows if row[0] == bundle)
    print(f"  {bundle}: 줄 {count} · 다른 동작으로 뺀 입력 {python_only.get(bundle, 0)}")
    if count == 0:
        raise SystemExit(f"{bundle} 묶음에 줄이 없다")
print(f"다른 동작으로 뺀 입력 합계 {sum(python_only.values())}")
missed_total = 0
for func in TARGETS:
    path = Path(func.__code__.co_filename).resolve()
    missed = sorted(line for line in code_lines(func.__code__) if (path, line) not in SEEN)
    missed_total += len(missed)
    if missed:
        print(f"  지나지 않은 줄 {func.__qualname__}: {missed}")
print(f"지나지 않은 줄 합계 {missed_total}")
