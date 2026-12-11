"""두 판 대조 "위임 한 번"(R4-06) — 같은 꼴로 만든 홈에서 가짜 하네스로 위임 시도 한 번을 두 판이 돌려 결과를 맞댄다.

세 가지로 쓴다.
- `python3 -I -B dexec_drive.py fake <하네스 이름> <상태 폴더> [하네스 인자…]` — 가짜 하네스. 감싼 실행 파일(Unix `sh`, Windows `.cmd`)이
  부른다. 동작은 `<상태 폴더>/mode` 첫 줄로 고르고, 부를 때마다 `<상태 폴더>/calls.jsonl` 에 한 줄(인자, 받은 환경 키 이름, 표준 입력과
  `--file` 의 길이와 본문, 임시 폴더 키가 가리키는 곳의 종류)을 남긴다. 본문은 대조 쪽이 정규화한 뒤 요약 값으로 줄인다. 환경 값은 적지 않는다. 실제 하네스와 모델을 부르지 않는다.
- `python3 -B dexec_drive.py attempt <엔진 tools 폴더> <홈 뿌리> <하네스> <모델> <역할> <작업 폴더> <시간 상한> <재개 id|-> <티켓|->`
  — Python 판 `_execute_attempt` 한 번. Rust 예제 `dexec_drive` 와 같은 꼴의 JSON 한 줄을 찍는다.
- `compare_dexec(...)` — twoway 가 부른다. 사례(설계 표 5-2 의 20경우)마다 두 판에 새 홈을 만들어 돌리고, 정규화(사례 폴더 경로, pid,
  uuid, `# at:`, 경과 초, 침묵 초)를 이 파일 한 곳에서 두 판 출력에 똑같이 한 뒤 비교한다. 비교 칸은 argv, 세션 id, 결과 칸, 분류,
  raw 머리와 stderr 절, 엔진이 낸 표준 출력·표준 오류, 가짜 하네스가 본 것, 기록 행(id·시각·pid·경과·침묵 뺌), 남은 파일, 손자 생존이다.
  남은 파일과 손자가 0 이 아니면 두 판이 같아도 설명 안 된 차이다.
"""
import sys

sys.dont_write_bytecode = True
import hashlib
import json
import os
import re
import subprocess
import time
from pathlib import Path

CASE_NAME = "위임 한 번"
PROMPT_MARK = b"TASK-PROMPT"
NOTE_MARK = "PYTHONDONTWRITEBYTECODE=1".encode()
DEFAULT_IDS = {"codex": "0199a0b0-0000-7000-8000-00000000c0de", "claude": "0199a0b0-0000-7000-8000-0000000c1a0d",
               "opencode": "ses_fake0000000000000000000001"}
SLEEP_SECONDS = 120  # 끊기지 않으면 남는 가짜 하네스의 잠 길이(시험은 1~3초 안에 끊는다)
CONF_LINES = [
    "delegate.developer.harness=codex", "delegate.developer.model=gpt-x",
    "delegate.code-reviewer.harness=claude", "delegate.code-reviewer.model=opus",
    "harness.codex.idle_timeout=3", "harness.claude.idle_timeout=3",
]
GIT_IGNORE = ".project_manager/.local/\nwork/\n"
RESUME_ID = DEFAULT_IDS["codex"]
STALL_KNOBS = {"PM_OC_FIRST_EVENT_TIMEOUT": "1", "PM_OC_STALL_RETRIES": "1"}
# (이름, 역할, 하네스, 모델, 작업 폴더 자리, 모드, 시간 상한, 재개 id, 노브, 가짜 하네스 폴더를 PATH 에 두는가)
CASES = [
    ("dev-codex-ok", "developer", "codex", "gpt-x", "slot", "ok", 60, None, {}, True),
    ("dev-claude-ok", "developer", "claude", "opus", "slot", "ok", 60, None, {}, True),
    ("dev-opencode-ok", "developer", "opencode", "prov/m", "slot", "ok", 60, None, {}, True),
    ("rev-codex-ok", "code-reviewer", "codex", "gpt-x", "slot", "ok", 60, None, {}, True),
    ("rev-claude-ok", "code-reviewer", "claude", "opus", "slot", "ok", 60, None, {}, True),
    ("rev-opencode-ok", "code-reviewer", "opencode", "prov/m", "slot", "ok", 60, None, {}, True),
    ("rev-codex-writetmp", "code-reviewer", "codex", "gpt-x", "slot", "writetmp", 60, None, {}, True),
    ("rev-opencode-writetmp", "code-reviewer", "opencode", "prov/m", "slot", "writetmp", 60, None, {}, True),
    ("dev-codex-fail", "developer", "codex", "gpt-x", "slot", "fail", 60, None, {}, True),
    ("dev-codex-quota", "developer", "codex", "gpt-x", "slot", "quota", 60, None, {}, True),
    ("dev-claude-auth", "developer", "claude", "opus", "slot", "auth", 60, None, {}, True),
    ("dev-claude-idle", "developer", "claude", "opus", "slot", "idle", 60, None, {}, True),
    ("dev-codex-wall", "developer", "codex", "gpt-x", "slot", "silent", 2, None, {}, True),
    ("dev-codex-child", "developer", "codex", "gpt-x", "slot", "child", 60, None, {}, True),
    ("dev-codex-empty", "developer", "codex", "gpt-x", "slot", "empty", 60, None, {}, True),
    ("dev-codex-home-cwd", "developer", "codex", "gpt-x", "home", "ok", 60, None, {}, True),
    ("rev-codex-plain-cwd", "code-reviewer", "codex", "gpt-x", "plain", "ok", 60, None, {}, True),
    ("dev-codex-resume", "developer", "codex", "gpt-x", "slot", "ok", 60, RESUME_ID, {}, True),
    ("dev-opencode-stall", "developer", "opencode", "prov/m", "slot", "silent", 60, None, STALL_KNOBS, True),
    ("dev-codex-missing-binary", "developer", "codex", "gpt-x", "slot", "ok", 60, None, {}, False),
]
# 이 OS 에서 두 판이 다르게 가는(이미 번호가 붙은 다른 동작) 사례. 사례에 넣지 않고 "다른 동작으로 뺀 사례" 로 센다.
DIFFERENT_BEHAVIOR_CASES = {
    "nt": {"dev-codex-child": "R4-05 D1(Windows 는 작업 개체가 손자까지 끊어 무진행 판정, Python 은 손자를 남기고 정리 실패)"},
}
RESULT_DEFAULTS = {"timed_out": False, "launch_failed": False, "stalled": False, "idle_killed": False, "cleanup_failed": False,
                   "timeout_axis": None, "timeout_threshold_sec": None}


# ── 가짜 하네스 ──

def digest(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:12]


def place_kind(value):
    """임시 폴더 키 값의 종류만 적는다(값은 적지 않는다)."""
    if value is None:
        return None
    if os.path.realpath(value) == os.path.realpath(os.getcwd()):
        return "cwd"
    marker = os.sep + os.path.join(".project_manager", ".local", "tmp") + os.sep
    return "pm-temp-root" if marker in value + os.sep else "other"


def success_lines(name: str, sid: str) -> list[dict]:
    if name == "codex":
        return [{"type": "thread.started", "thread_id": sid},
                {"type": "item.completed", "item": {"type": "agent_message", "text": "판정: 통과\n- 없음"}},
                {"type": "turn.completed", "usage": {"input_tokens": 3, "cached_input_tokens": 0, "output_tokens": 1}}]
    if name == "claude":
        return [{"type": "system", "subtype": "init", "session_id": sid},
                {"type": "result", "subtype": "success", "is_error": False, "result": "판정: 통과\n- 없음", "session_id": sid}]
    return [{"type": "step_start", "sessionID": sid, "part": {"type": "step-start"}},
            {"type": "text", "sessionID": sid, "part": {"type": "text", "text": "판정: 통과\n- 없음"}},
            {"type": "step_finish", "sessionID": sid,
             "part": {"tokens": {"input": 3, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}]


def fake_harness(name: str, state: Path, args: list[str]) -> int:
    mode = (state / "mode").read_text(encoding="utf-8").strip()
    stdin_data = sys.stdin.buffer.read() if name in ("codex", "claude") else b""
    file_info = None
    if "--file" in args:
        data = Path(args[args.index("--file") + 1]).read_bytes()
        file_info = {"len": len(data), "text": data.decode("utf-8"), "has_task": PROMPT_MARK in data, "has_note": NOTE_MARK in data}
    record = {
        "harness": name, "args": args, "cwd_kind": place_kind(os.getcwd()), "env_keys": sorted(os.environ),
        "tmp_kinds": {key: place_kind(os.environ.get(key)) for key in ("TMPDIR", "TMP", "TEMP")},
        "stdin": {"len": len(stdin_data), "text": stdin_data.decode("utf-8"), "has_task": PROMPT_MARK in stdin_data,
                  "has_note": NOTE_MARK in stdin_data},
        "file": file_info, "mode": mode,
    }
    with open(state / "calls.jsonl", "a", encoding="utf-8") as handle:
        handle.write(json.dumps(record, ensure_ascii=False) + "\n")
    out, err = sys.stdout.buffer, sys.stderr.buffer
    sid = DEFAULT_IDS[name]

    def success():
        for item in success_lines(name, sid):
            out.write((json.dumps(item, ensure_ascii=False) + "\n").encode("utf-8"))
        out.flush()

    if mode == "ok":
        success()
    elif mode == "fail":
        err.write(b"boom\n")
        return 2
    elif mode == "quota":
        err.write(b"rate_limit_exceeded\n")
        return 1
    elif mode == "auth":
        err.write(b"unexpected status 401 Unauthorized\n")
        return 1
    elif mode == "empty":
        pass
    elif mode == "writetmp":
        tmp = os.environ.get("TMPDIR") or os.environ.get("TEMP")
        inner = Path(tmp) / "work" / "ro"
        inner.mkdir(parents=True, exist_ok=True)
        (inner / "inner.txt").write_text("x", encoding="utf-8")
        inner.chmod(0o500)
        (Path(tmp) / "session.db").write_text("x", encoding="utf-8")
        success()
    elif mode == "idle":
        out.write(json.dumps(success_lines(name, sid)[0]).encode() + b"\n")
        out.flush()
        time.sleep(SLEEP_SECONDS)
    elif mode == "silent":
        time.sleep(SLEEP_SECONDS)
    elif mode == "child":
        child = subprocess.Popen([sys.executable, "-I", "-B", "-c", f"import time; time.sleep({SLEEP_SECONDS})"],
                                 stdout=sys.stdout, stderr=sys.stderr)
        (state / "grandchild.pid").write_text(str(child.pid), encoding="ascii")
        success()
    else:
        err.write(f"모르는 모드 {mode}\n".encode("utf-8"))
        return 64
    return 0


# ── Python 판 시도 한 번 ──

def python_attempt(tools: Path, root: Path, harness: str, model: str, role: str, cwd: Path, timeout: int, resume: str,
                   ticket: str) -> int:
    import contextlib
    import functools
    import io
    sys.path.insert(0, str(tools))
    from pm_engine.app import delegate_execute
    from pm_engine.domain import delegate_errors
    from pm_engine.infra import pm_paths
    from pm_engine.infra.harness import delegate_run

    home = pm_paths.home_at(root)
    printed = io.StringIO()
    try:
        with contextlib.redirect_stdout(printed):
            attempt = delegate_execute._execute_attempt(
                home, harness=harness, model=model, reasoning=None, role=role, cwd=cwd, prompt="TASK-PROMPT 본문",
                timeout=timeout, output_dir=None, run_fn=functools.partial(delegate_run._default_run_fn, home), attempt="primary",
                local_conf_path=root / ".project_manager" / "local.conf", ticket=None if ticket == "-" else ticket,
                resume_session_id=None if resume == "-" else resume,
            )
    except delegate_errors.DelegateError as exc:
        value = {"raised": ["DelegateError", str(exc)]}
    else:
        result = dict(attempt.result)
        fields = {key: result.get(key, default) for key, default in
                  [("returncode", None), ("stdout", ""), ("stderr", ""), *RESULT_DEFAULTS.items()]}
        fields["has_silence_sec"] = result.get("silence_sec") is not None
        value = {"argv": list(attempt.argv), "session_id": attempt.session_id, "result": fields,
                 "classified": delegate_run.classify_infrastructure_failure(attempt.result), "raw_path": str(attempt.raw_path)}
    value["printed"] = printed.getvalue()
    print(json.dumps(value, ensure_ascii=False))
    return 0


# ── 대조 ──

def git(folder: Path, args: list[str], environment: dict[str, str]) -> None:
    subprocess.run(["git", "-C", str(folder), *args], env=environment, check=True, capture_output=True, stdin=subprocess.DEVNULL)


def base_path(environment: dict[str, str]) -> str:
    """가짜 하네스 말고는 하네스가 없는 PATH — git 이 있는 폴더와(Windows) 시스템 폴더만 둔다."""
    import shutil
    git_dir = str(Path(shutil.which("git", path=environment["PATH"])).parent)
    if os.name == "nt":
        # Windows 의 os.environ 사본은 키가 대문자다.
        system = Path(next(value for key, value in environment.items() if key.upper() == "SYSTEMROOT"))
        return os.pathsep.join([git_dir, str(system / "System32"), str(system)])
    return os.pathsep.join(dict.fromkeys([git_dir, "/usr/bin", "/bin"]))


def make_case_home(case_root: Path, mode: str, environment: dict[str, str]) -> dict[str, Path]:
    """측정 홈과 같은 꼴 — git 홈(local.conf·대여 기록), 대여한 슬롯 저장소, git 밖 폴더, 가짜 하네스 폴더와 상태 폴더."""
    home = case_root / "home"
    slot = home / "work" / "code_1"
    plain = case_root / "plain"
    fake, state = case_root / "fake-bin", case_root / "state"
    for folder in (slot, plain, fake, state, home / ".project_manager" / ".local"):
        folder.mkdir(parents=True)
    git(home, ["init", "-q"], environment)
    (home / ".gitignore").write_text(GIT_IGNORE, encoding="utf-8", newline="\n")
    (home / ".project_manager" / "local.conf").write_text("\n".join(CONF_LINES) + "\n", encoding="utf-8", newline="\n")
    git(home, ["add", "-A"], environment)
    git(home, ["commit", "-q", "-m", "init"], environment)
    leases = {"leases": [{"slot": "work/code_1", "repo": "code", "state": "leased", "session": "t1"}], "tasks": [{"name": "t1"}]}
    (home / ".project_manager" / ".local" / "worktree-leases.json").write_text(json.dumps(leases), encoding="utf-8")
    git(slot, ["init", "-q"], environment)
    (slot / "a.txt").write_text("a\n", encoding="utf-8", newline="\n")
    git(slot, ["add", "-A"], environment)
    git(slot, ["commit", "-q", "-m", "init"], environment)
    (state / "mode").write_text(mode, encoding="utf-8")
    script = Path(__file__).resolve()
    for name in ("codex", "claude", "opencode"):
        if os.name == "nt":
            (fake / f"{name}.cmd").write_text(f'@"{sys.executable}" -I -B "{script}" fake {name} "{state}" %*\r\n', encoding="utf-8")
        else:
            exe = fake / name
            exe.write_text(f"#!/bin/sh\nexec '{sys.executable}' -I -B '{script}' fake {name} '{state}' \"$@\"\n", encoding="utf-8")
            exe.chmod(0o755)
    return {"home": home, "slot": slot, "plain": plain, "fake": fake, "state": state}


def normalizer(case_root: Path):
    roots = sorted({str(case_root), os.path.realpath(case_root)}, key=len, reverse=True)

    def norm(text):
        if text is None:
            return None
        text = str(text)
        for root in roots:
            text = text.replace(root, "<W>")
        text = re.sub(r"pm_delegate_read_\d+_[0-9a-f]{12}", "pm_delegate_read_<PID>_<HEX12>", text)
        text = re.sub(r"pm_delegate_(codex|claude|opencode)_\d+_[0-9a-f]{32}", r"pm_delegate_\1_<PID>_<UUID>", text)
        text = re.sub(r"pm_delegate_\d+_[0-9a-f]{32}", "pm_delegate_<PID>_<UUID>", text)
        text = re.sub(r"# at: \S+", "# at: <T>", text)
        text = re.sub(r"# elapsed_sec: [0-9.]+", "# elapsed_sec: <E>", text)
        text = re.sub(r"# silence_sec: [0-9.]+", "# silence_sec: <S>", text)
        return re.sub(r"실측 침묵 [0-9.]+s", "실측 침묵 <S>s", text)
    return norm


def deep(value, norm):
    if isinstance(value, str):
        return norm(value)
    if isinstance(value, list):
        return [deep(item, norm) for item in value]
    if isinstance(value, dict):
        return {key: deep(item, norm) for key, item in value.items()}
    return value


def observe(case_root: Path, places: dict[str, Path], printed: str, stderr: str) -> dict:
    """한 판이 끝난 뒤 그 사례 폴더에서 본 것(정규화 전)."""
    value = json.loads(printed)
    raw_path = value.get("raw_path")
    if raw_path:
        text = Path(raw_path).read_text(encoding="utf-8")
        value["raw_head"] = text.partition("## stdout")[0]
        value["raw_stderr"] = text.split("## stderr", 1)[1] if "## stderr" in text else ""
        value["raw_path"] = os.path.relpath(raw_path, places["home"])
    result = value.get("result")
    if result and result.get("timeout_threshold_sec") is not None:
        result["timeout_threshold_sec"] = float(result["timeout_threshold_sec"])
    calls_file = places["state"] / "calls.jsonl"
    value["calls"] = [json.loads(line) for line in calls_file.read_text(encoding="utf-8").splitlines()] if calls_file.is_file() else []
    records = []
    for found in sorted((places["home"] / ".project_manager" / ".local").rglob("raw_outputs.json")):
        for row in json.loads(found.read_text(encoding="utf-8")).get("records", []):
            kept = {key: item for key, item in row.items()
                    if key not in ("id", "started_at", "finished_at", "elapsed_sec", "pid", "silence_sec")}
            kept.update({"has_" + key: True for key in ("finished_at", "silence_sec") if row.get(key) is not None})
            records.append(kept)
    value["records"] = records
    left = []
    for root in (places["home"] / ".project_manager" / ".local" / "tmp", places["slot"] / ".project_manager",
                 places["plain"] / ".project_manager"):
        if root.exists():
            left.extend(str(path) for path in sorted(root.rglob("*")))
    value["leftovers"] = left
    pid_file = places["state"] / "grandchild.pid"
    value["grandchild_alive"] = grandchild_alive(int(pid_file.read_text())) if pid_file.is_file() else None
    value["stderr"] = stderr
    return value


def python_line_endings(value: dict) -> list[str]:
    """알려진 차이 규칙 1(줄 끝, `rules.py`)을 Python 판 쪽에만 적용한다. Windows 에서 Python 텍스트 입출력은 `\\n` 을 `\\r\\n` 으로
    바꾼다 — 엔진이 낸 표준 오류와, 감시가 하네스 표준 입력에 쓴 프롬프트(`--file` 은 파일이라 바뀌지 않는다)."""
    import rules  # 대조 쪽에서만 쓴다(가짜 하네스는 `-I` 로 돌아 이 폴더를 import 경로에 두지 않는다)
    applied: set[str] = set()
    value["stderr"] = rules._line_ending(value["stderr"].encode("utf-8"), applied).decode("utf-8")
    for call in value["calls"]:
        if call.get("stdin") is not None:
            call["stdin"]["text"] = rules._line_ending(call["stdin"]["text"].encode("utf-8"), applied).decode("utf-8")
    return sorted(applied)


def summarize_inputs(value: dict) -> dict:
    """가짜 하네스가 받은 표준 입력과 `--file` 본문(정규화 뒤)을 요약 값으로 줄인다(보고 파일에 프롬프트 전문을 싣지 않는다)."""
    for call in value["calls"]:
        for key in ("stdin", "file"):
            if call.get(key) is not None:
                text = call[key].pop("text")
                call[key]["len"] = len(text.encode("utf-8"))
                call[key]["sha"] = digest(text)
    return value


def grandchild_alive(pid: int) -> bool:
    """손자가 살아 있으면 참이고, 그 pid(이 대조가 띄운 것) 하나만 끊는다."""
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if os.name == "nt":
            listed = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH", "/FO", "CSV"], capture_output=True, text=True)
            alive = f'"{pid}"' in listed.stdout
        else:
            stat = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
            alive = bool(stat) and not stat.startswith("Z")
        if not alive:
            return False
        time.sleep(0.05)
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True)
    else:
        os.kill(pid, 9)
    return True


def case_environment(environment: dict[str, str], places: dict[str, Path], knobs: dict[str, str], with_fake: bool) -> dict[str, str]:
    env = {key: value for key, value in environment.items() if not key.startswith("PM_OC_")}
    base = base_path(environment)
    env["PATH"] = os.pathsep.join([str(places["fake"]), base]) if with_fake else base
    env.update(knobs)
    return env


def run_side(argv: list[str], cwd: Path, env: dict[str, str]) -> tuple[str, str]:
    done = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=600)
    stdout, stderr = done.stdout.decode("utf-8"), done.stderr.decode("utf-8")
    if done.returncode != 0:
        raise RuntimeError(f"구동기 rc {done.returncode}: {argv}\n{stderr}")
    return stdout, stderr


def compare_dexec(work: Path, tools: Path, rust_driver: Path, environment: dict[str, str], comparison, row_for) -> None:
    """사례마다 두 판을 돌려 맞댄다. `row_for(사례 이름, 다른 칸 목록, 적용한 알려진 차이 규칙, 출력 네 개)` 가 대조 표에 한 줄을 더한다."""
    base = work / "dexec"
    same = 0
    skipped = DIFFERENT_BEHAVIOR_CASES.get(os.name, {})
    cases = [case for case in CASES if case[0] not in skipped]
    for name, role, harness, model, place, mode, timeout, resume, knobs, with_fake in cases:
        sides = {}
        applied: list[str] = []
        for side in ("py", "rs"):
            case_root = (base / side / name)
            case_root.mkdir(parents=True)
            case_root = case_root.resolve()
            places = make_case_home(case_root, mode, environment)
            cwd = places[place]
            args = [str(places["home"]), harness, model, role, str(cwd), str(timeout), resume or "-", "T-0001"]
            argv = ([sys.executable, "-B", str(Path(__file__).resolve()), "attempt", str(tools), *args] if side == "py"
                    else [str(rust_driver), *args])
            stdout, stderr = run_side(argv, case_root, case_environment(environment, places, knobs, with_fake))
            observed = observe(case_root, places, stdout, stderr)
            if side == "py":
                applied = python_line_endings(observed)
            sides[side] = summarize_inputs(deep(observed, normalizer(case_root)))
        python, rust = sides["py"], sides["rs"]
        differences = sorted(key for key in set(python) | set(rust) if python.get(key) != rust.get(key))
        if python.get("leftovers") or rust.get("leftovers"):
            differences.append("남은 파일")
        if python.get("grandchild_alive") or rust.get("grandchild_alive"):
            differences.append("손자 생존")
        same += not differences
        dumped = [json.dumps(sides[side], ensure_ascii=False, indent=1, sort_keys=True).encode("utf-8") for side in ("py", "rs")]
        row_for(name, differences, applied, (dumped[0], b"", dumped[1], b""))
    comparison.require_cases(CASE_NAME, CASE_NAME, len(cases))
    for name, reason in skipped.items():
        print(f"  {CASE_NAME}: 다른 동작으로 뺀 사례 {name}: {reason}")
    print(f"  {CASE_NAME}: 사례 {len(cases)}, 같음(알려진 차이 포함) {same}, 다른 동작으로 뺀 사례 {len(skipped)}")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    command = sys.argv[1]
    if command == "fake":
        sys.exit(fake_harness(sys.argv[2], Path(sys.argv[3]), sys.argv[4:]))
    if command == "attempt":
        tools_dir, root_dir, harness_name, model_name, role_name, cwd_dir, limit, resume_id, ticket_id = sys.argv[2:11]
        sys.exit(python_attempt(Path(tools_dir), Path(root_dir), harness_name, model_name, role_name, Path(cwd_dir), int(limit),
                                resume_id, ticket_id))
    raise SystemExit(f"모르는 명령: {command}")
