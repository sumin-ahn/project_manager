"""추가 리뷰어 실행 바탕(R4-07)의 Python 결과를 입력마다 적는다 (Rust 대조 입력 `reviewer_parity.rs` 와 단위 시험 하나).

사용: python3 -B tools/twoway/gen_reviewer_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/reviewer_cases.hex` 다.

한 줄은 `묶음<TAB>Rust 이름(모듈::이름)<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 인자 목록이다. 결과는 반환값(튜플은 목록,
None 은 null, 실수는 `{"float": repr}`)이고, 예외면 `{"raise": 이름, "text": str(예외)}` 다. 묶음: target(설정 → 명령 글·이름·해소 꼬리
·거절 글), settings(설정·환경 → 진행 신호·벽시계·무진행·첫 이벤트·재시도·예산), rawhead(raw 감사 머리), outtext(감시 실패 → 결과 글,
설계 표 6-5), cap(호출층 상한 안내), bases(diff 단계 표), profile(해소 tuple 글), prompt(프롬프트 조립, 트리 경로는 상수). outtext 는
crate 안 단위 시험(`harness::reviewer_run::tests::outtext_rows_match_python`)이, 나머지는 `reviewer_parity.rs` 가 읽는다.

Python 판과 다르게 가는 입력(설계 10장 D5 깨진 진행 신호, D8 깨진 첫 이벤트 환경 값, D10 네 종류 밖 기동 실패, D12 앞 실패에 딸린 정리
실패, R4-05 D12 깨진 하네스 시간 키 — Python 은 경고 뒤 기본값)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고 자료에 싣지 않는다. 환경 변수를 읽는 함수는 그 이름만 잠깐
바꿔 부르고 되돌린다(이 PC 의 환경 변수 값을 읽지 않는다). 홈은 임시 폴더에 만들고 결과에 경로를 싣지 않는다. 끝에 대상 함수마다
지나지 않은 줄과 "지나지 않은 줄 합계 N" 을 찍는다. 0줄 묶음, 없는 묶음, Rust 이름이 없는 줄이면 실패로 끝난다. 어느 환경에서
만들어도 같은 바이트다.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다
import argparse
import contextlib
import io
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "reviewer_cases.hex"
BUNDLES = ("target", "settings", "rawhead", "outtext", "cap", "bases", "profile", "prompt")
# Python 이 읽는 첫 이벤트 환경 변수(이 PC 값은 읽지 않고 잠깐 비우거나 정한 값으로 둔다).
WATCHDOG_ENV = ("PM_OC_FIRST_EVENT_TIMEOUT", "PM_OC_STALL_RETRIES")
TREE = "/w/tree"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
out_path = arguments.out
sys.path.insert(0, str(arguments.engine))
from pm_engine.app import reviewer_prompt
from pm_engine.domain import reviewer_result
from pm_engine.infra import conf_store, pm_paths, review_diff, reviewer_target, round_store
from pm_engine.infra.harness import contract, watchdog
from pm_engine.infra.harness import reviewer_run as harness_run
from pm_engine.domain import conf_schema

# ── 지나지 않은 줄 ──
TARGETS = [reviewer_target.resolve_reviewer_target, reviewer_target._review_raw_content, reviewer_target.resolved_reviewer_profile,
           reviewer_target.reviewer_profile, reviewer_target._reviewer_progress_signal, harness_run._reviewer_idle_timeout,
           harness_run._reviewer_watchdog_settings, harness_run._reviewer_execution_budget, harness_run.harness_cap_advisory,
           harness_run._timeout_output, harness_run._launch_failure_output, harness_run._run_reviewer_ex, review_diff._diff_bases,
           review_diff._slot_selection_bases, reviewer_prompt.build_prompt, round_store._load_review_context]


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


def plain(v):
    if isinstance(v, F): return None if v.value is None else {"float": repr(float(v.value))}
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
def env_values(pairs):
    """첫 이벤트 환경 변수를 잠깐 `pairs` 값(없으면 없음)으로 둔다. 원래 값은 되돌리기만 하고 결과에 싣지 않는다."""
    saved = {name: os.environ.pop(name, None) for name in WATCHDOG_ENV}
    try:
        for name, value in pairs:
            if name in WATCHDOG_ENV:
                os.environ[name] = value
        yield
    finally:
        for name in WATCHDOG_ENV:
            os.environ.pop(name, None)
            if saved[name] is not None:
                os.environ[name] = saved[name]


@contextlib.contextmanager
def local_conf(conf):
    """`conf_store.local_config` 를 잠깐 `conf` 를 돌려주는 함수로 둔다(홈 파일을 읽지 않는다)."""
    saved = conf_store.local_config
    conf_store.local_config = lambda _home, repo=None: dict(conf)
    try:
        yield
    finally:
        conf_store.local_config = saved


@contextlib.contextmanager
def windows_flag(windows):
    """`contract.running_on_windows` 를 잠깐 정한 값으로 둔다."""
    saved = contract.running_on_windows
    contract.running_on_windows = lambda: windows
    try:
        yield
    finally:
        contract.running_on_windows = saved


work = Path(tempfile.mkdtemp(prefix="gen_reviewer_"))
HOME = pm_paths.home_at(work / "home")
HARNESS_KEY = reviewer_result.ADDITIONAL_REVIEWER_HARNESS_KEY
MODEL_KEY = reviewer_result.ADDITIONAL_REVIEWER_MODEL_KEY
REASONING_KEY = reviewer_result.ADDITIONAL_REVIEWER_REASONING_KEY


def base_conf(harness, model="m", reasoning=None):
    conf = {HARNESS_KEY: harness, MODEL_KEY: model}
    if reasoning is not None:
        conf[REASONING_KEY] = reasoning
    return conf


# ── target: 설정 → 명령 글·이름·해소 꼬리 ──
def py_target(conf):
    target = reviewer_target.resolve_reviewer_target(dict(conf))
    return [target.command, target.name, target.profile_tail]


TARGET_CONFS = [
    {}, {"other.key": "x"}, {HARNESS_KEY: "codex"}, {MODEL_KEY: "m"}, {REASONING_KEY: "high"}, {HARNESS_KEY: "", MODEL_KEY: "m"},
    {HARNESS_KEY: "codex", MODEL_KEY: "  "}, {HARNESS_KEY: "codex", MODEL_KEY: "default"}, {HARNESS_KEY: "codex", MODEL_KEY: "unpinned-model"},
    {HARNESS_KEY: "codex", MODEL_KEY: "Default"}, {HARNESS_KEY: "gemini", MODEL_KEY: "m"}, {HARNESS_KEY: " codex ", MODEL_KEY: " m "},
    {HARNESS_KEY: "codex", MODEL_KEY: "m", REASONING_KEY: ""}, {HARNESS_KEY: "codex", MODEL_KEY: "m", REASONING_KEY: "ultra"},
    {HARNESS_KEY: "claude", MODEL_KEY: "m", REASONING_KEY: "xhigh"},
]
for harness in ("codex", "claude", "opencode"):
    for model in ("gpt-5.6-sol", "zai/glm-4.6#medium", "a b'c", "모델", "defaults"):
        for reasoning in (None, "low", "high", "max", "minimal"):
            TARGET_CONFS.append(base_conf(harness, model, reasoning))
for conf in TARGET_CONFS:
    add("target", "reviewer_target::resolve_reviewer_target", [conf], outcome(py_target, conf))


# ── settings: 설정·환경 → 실행 설정 ──
def py_settings(harness, conf, env, timeout, idle):
    full = {**base_conf(harness), **conf}
    target = reviewer_target.resolve_reviewer_target(full)
    command = target.command
    with local_conf(full), env_values(env):
        profile = reviewer_target.reviewer_profile(HOME, command, full)
        wall = timeout if timeout is not None else int(profile.wall_timeout)
        idle_resolved = harness_run._reviewer_idle_timeout(HOME, command, idle)
        first, retries = harness_run._reviewer_watchdog_settings(HOME, command)
        budget = harness_run._reviewer_execution_budget(HOME, command, wall)
    return [profile.progress_signal, wall, F(idle_resolved), F(first), retries, budget]


SIGNAL_KEY = "additional_reviewer.progress_signal"
SETTINGS_CONFS = [
    {}, {"additional_reviewer.timeout": "120"}, {"additional_reviewer.idle_timeout": "30"},
    {"additional_reviewer.idle_timeout": "30", "harness.{h}.idle_timeout": "45"}, {"harness.{h}.wall_timeout": "4321"},
    {SIGNAL_KEY: "none"}, {SIGNAL_KEY: "plaintext"}, {SIGNAL_KEY: "event-stream"}, {SIGNAL_KEY: "  "}, {SIGNAL_KEY: "stream"},
    {"harness.{h}.idle_timeout": "soon"}, {"additional_reviewer.timeout": "0"}, {"harness.{h}.wall_timeout": "1.5"},
]
SETTINGS_ENVS = [[], [("PM_OC_FIRST_EVENT_TIMEOUT", "5")], [("PM_OC_STALL_RETRIES", "0")], [("PM_OC_FIRST_EVENT_TIMEOUT", "soon")],
                 [("PM_OC_STALL_RETRIES", "-1")]]
BAD_ENVS = ([("PM_OC_FIRST_EVENT_TIMEOUT", "soon")], [("PM_OC_STALL_RETRIES", "-1")])
for harness in ("codex", "claude", "opencode"):
    for conf_form in SETTINGS_CONFS:
        conf = {key.replace("{h}", harness): value for key, value in conf_form.items()}
        for env in SETTINGS_ENVS:
            for timeout, idle in ((None, None), (77, None), (None, 12.0), (None, 0.4)):
                explicit = conf.get(SIGNAL_KEY, "").strip()
                warned = io.StringIO()
                with contextlib.redirect_stderr(warned):
                    result = outcome(py_settings, harness, conf, env, timeout, idle)
                # D5·D8, 그리고 R4-05 D12(깨진 하네스 시간 키를 경고 뒤 기본값으로 읽음 — Rust 는 엔진 오류)
                if (explicit and explicit not in conf_schema.PROGRESS_SIGNAL_KINDS) or (harness == "opencode" and env in BAD_ENVS) \
                        or warned.getvalue():
                    note_python_only("settings")
                    continue
                add("settings", "harness::reviewer_run::reviewer_settings", [harness, conf, env, timeout, F(idle)], result)


# ── rawhead: raw 감사 머리 ──
for harness, reasoning in (("codex", None), ("claude", "high"), ("opencode", "max")):
    target = reviewer_target.resolve_reviewer_target(base_conf(harness, "m/x", reasoning))
    for content in ("", "판정: 통과\n", "a\r\nb", "\n[stderr]\nboom\n"):
        for conf_path in (None, "/w/engine/.project_manager/local.conf"):
            for profile in (None, "(reviewer_cmd=codex, wall_timeout_sec=23, idle_timeout_sec=11)"):
                add("rawhead", "reviewer_target::review_raw_content", [content, conf_path, profile, base_conf(harness, "m/x", reasoning)],
                    outcome(reviewer_target._review_raw_content, content, None if conf_path is None else Path(conf_path), profile, target))


# ── outtext: 감시 실패 → 결과 글 ──
def raising(exc):
    def run(argv, **kwargs):
        spawn = kwargs.get("on_spawn_attempt")
        if spawn is not None:
            spawn()
        raise exc
    return run


def py_outtext(case):
    kind = case[0]
    wall = 1700
    if kind == "timeout":
        _, timeout_kind, threshold, silence, stdout, stderr, wall = case
        exc = subprocess.TimeoutExpired(["codex"], threshold, output=stdout or None, stderr=stderr or None)
        exc.timeout_axis = timeout_kind
        exc.threshold_seconds = threshold
        exc.silence_seconds = silence
        exc.idle_seconds = silence if timeout_kind == "idle" else None
    elif kind == "cleanup":
        _, message, stdout, stderr = case
        exc = watchdog.ProcessCleanupError(message, output=stdout, stderr=stderr)
    elif kind == "io":
        exc = OSError(case[1])
        exc.spawn_failed = False
    elif kind == "not_found":
        exc = FileNotFoundError(2, "No such file or directory", case[1])
        exc.spawn_failed = True
    else:
        exc = PermissionError(13, "Permission denied", case[1])
        exc.spawn_failed = True
    metrics = {}
    with local_conf(base_conf("codex")):
        ok, output, started = harness_run._run_reviewer_ex(HOME, "p", "codex exec", wall, raising(exc), None, metrics, argv=["codex", "exec"])
    return [ok, output.answer, output.log, started, metrics["rc"], F(metrics["silence_sec"])]


OUTTEXT = []
for timeout_kind in ("idle", "wall", "first_event"):
    for silence in (None, 902.4, 0.0):
        for stdout, stderr in (("", ""), ("REVIEW SO FAR", ""), ("", "progress log"), ("부분\n", "로그\n")):
            OUTTEXT.append(["timeout", timeout_kind, 900.0 if timeout_kind == "idle" else 1800.0, silence, stdout, stderr, 1700])
OUTTEXT += [["cleanup", "detached child kept pipe open", "", ""], ["cleanup", "끊기 실패", "HALF REVIEW", "cleanup diagnostic"],
            ["cleanup", "x", "", "로그만"], ["io", "상태 읽기 실패"], ["io", "[Errno 32] Broken pipe"], ["not_found", "codex"],
            ["permission", "/w/bin/codex"]]
for case in OUTTEXT:
    add("outtext", "harness::reviewer_run::failure_run", case, outcome(py_outtext, case))
note_python_only("outtext")  # D10 ENOEXEC(Python 은 자식 있었음 실행 오류)
note_python_only("outtext")  # D12 앞 실패에 딸린 정리 실패(Python 은 앞 실패 글만)


# ── cap: 호출층 상한 안내 ──
def py_cap(env, harness, conf):
    full = {**base_conf(harness), **conf}
    target = reviewer_target.resolve_reviewer_target(full)
    with local_conf(full), env_values([]):
        profile = reviewer_target.reviewer_profile(HOME, target.command, full)
        budget = harness_run._reviewer_execution_budget(HOME, target.command, int(profile.wall_timeout))
    return harness_run.harness_cap_advisory(dict(env), execution_budget=budget)


CAP_ENVS = [[], [("CLAUDECODE", "1")], [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "abc")],
            [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "600000")], [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "7200000")],
            [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "3620000")], [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "1234567")],
            [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "")], [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "-5")],
            [("CODEX_THREAD_ID", "t")], [("OPENCODE", "1")], [("BASH_MAX_TIMEOUT_MS", "1")]]
for env in CAP_ENVS:
    for harness in ("codex", "claude", "opencode"):
        for conf in ({}, {"additional_reviewer.timeout": "120"}):
            add("cap", "harness::reviewer_run::harness_cap_advisory", [env, harness, conf], outcome(py_cap, env, harness, conf))


# ── bases: diff 단계 표 ──
for value in ("HEAD", "HEAD~1", "HEAD~1..HEAD", "main", "origin/main...HEAD", "", "head", " HEAD"):
    add("bases", "review_diff::diff_bases", [value], outcome(review_diff._diff_bases, value))
    add("bases", "review_diff::slot_selection_bases", [value], outcome(review_diff._slot_selection_bases, value))


# ── profile: 해소 tuple 글 ──
for harness, reasoning in (("codex", None), ("claude", "high"), ("opencode", "max")):
    target = reviewer_target.resolve_reviewer_target(base_conf(harness, "m/x", reasoning))
    for timeout in (None, 23, 3600):
        for idle in (None, 11.0, 12.5, 900.0):  # 명령(R4-11 자리)은 언제나 float 로 넘긴다
            add("profile", "reviewer_target::resolved_reviewer_profile", [base_conf(harness, "m/x", reasoning), timeout, F(idle)],
                outcome(reviewer_target.resolved_reviewer_profile, target, timeout, idle))


# ── prompt: 프롬프트 조립 ──
def py_prompt(windows, body, adrs, review_ticket, base, target, changed, commands, ticket_id, next_id, confirmations, bodies, focus,
              versioned):
    with windows_flag(windows):
        return reviewer_prompt.build_prompt(
            HOME, body, adrs, review_ticket, tree=Path(TREE), base=base, target=target, changed_paths=changed, read_commands=commands,
            ticket_id=ticket_id, next_finding_id=next_id, confirmation_ids=confirmations, ticket_bodies=[tuple(b) for b in bodies],
            focus=focus, versioned_block=versioned)


COMMANDS = [["git", "-C", "/w/repo", "--no-pager", "diff", "--no-ext-diff", "--no-color", "--cached", "--", "."],
            ["git", "-C", "/w/it's here", "--no-pager", "diff", "--no-index", "--", "/dev/null", "한글 파일.py"],
            ["git", "-C", "C:\\w\\a&b", "--no-pager", "diff", "HEAD~1..HEAD", "--", "x"]]
PROMPTS = []
for windows in (False, True):
    PROMPTS += [
        [windows, None, [], None, "HEAD", "INDEX/WORKTREE (untracked 포함)", ["x.py"], COMMANDS[:1], None, None, None, [], None, False],
        [windows, "BODY", ["ADR-1"], "T-1", "HEAD", "INDEX/WORKTREE", ["x.py"], COMMANDS, None, None, None, [], None, False],
        [windows, "## 결정\n확정 설계\n", ["ADR-0088", "ADR-0099"], "T-0695", "HEAD~1..HEAD", "HEAD (커밋 비교 HEAD~1..HEAD)",
         ["a.py", "한글 경로.py", "quote\"d"], COMMANDS, "T-0695", None, None, [], "  중점  ", False],
        [windows, None, [], None, "main", "Git 비교식: main", [], [], None, "R-001", [], [["T-1", "본문 하나"], [None, "본문 둘\n"]], "",
         True],
        [windows, "b", [], None, "HEAD", "t", ["x"], COMMANDS[1:2], "T-2", "R-003", ["R-001", "R-002"], [], "중점\n둘째 줄", True],
        [windows, "", [], "T-9", "HEAD", "t", ["x"], [], None, None, None, [], None, True],
    ]
for case in PROMPTS:
    add("prompt", "reviewer_prompt::build_prompt", case, outcome(py_prompt, *case))

sys.settrace(None)
shutil.rmtree(work)

# ── 쓰기와 요약 ──
for bundle, name, _args, _result in rows:
    if bundle not in BUNDLES:
        raise SystemExit(f"모르는 묶음: {bundle}")
    if "::" not in name:
        raise SystemExit(f"Rust 이름 없음: {name}")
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
