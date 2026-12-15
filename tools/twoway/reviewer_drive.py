"""두 판 대조 "추가 리뷰어"(R4-07) — 같은 꼴로 만든 홈에서 diff 만들기, 대상 저장소 해소, 리뷰어 실행 한 번을 두 판이 돌려 결과를 맞댄다.

네 가지로 쓴다.
- `python3 -I -B reviewer_drive.py fake <하네스 이름> <상태 폴더> [하네스 인자…]` — 가짜 하네스. 감싼 실행 파일(Unix `sh`, Windows
  `.cmd`)이 부른다. 동작은 `<상태 폴더>/mode` 첫 줄로 고르고, 부를 때마다 `<상태 폴더>/calls.jsonl` 에 한 줄(인자, 받은 환경 키 이름,
  표준 입력과 `--file` 의 길이와 요약 값)을 남긴다. 환경 값은 적지 않는다. 실제 하네스와 모델을 부르지 않는다.
- `python3 -B reviewer_drive.py diff|scope|run <엔진 tools 폴더> …` — Python 판 한 번. Rust 예제 `reviewer_drive` 와 같은 꼴의 JSON 한
  줄을 찍는다(인자 꼴은 `main` 아래 주석).
- `compare_reviewer(...)` — twoway 가 부른다. 사례(diff 7, scope 8, run 16)마다 두 판에 새 홈을 만들어 돌리고, 정규화(사례 폴더 경로,
  pid, uuid, 현지 시각 토막, 침묵·경과 초, 시간 초과 때 남은 진행 줄 수)를 이 파일 한 곳에서 두 판 출력에 똑같이 한 뒤 비교한다. run 의 비교 칸은 결과 칸, raw 글,
  기록 행(id·시각·pid·경과·침묵 값 뺌, 침묵은 있음 여부), 가짜 하네스가 본 것, 남은 전달 폴더, 손자 생존이다. 남은 폴더와 손자가 0 이
  아니거나 어느 한쪽의 기록 행이 0개면 두 판이 같아도 설명 안 된 차이다. 설계 10장 D1~D15 로 갈리는 입력은 사례에 넣지 않는다.
"""
import sys

sys.dont_write_bytecode = True
import hashlib
import json
import os
import re
import signal
import subprocess
import time
from pathlib import Path

CASE_NAME = "추가 리뷰어"
SLEEP_SECONDS = 120  # 끊기지 않으면 남는 가짜 하네스의 잠 길이(시험은 1~3초 안에 끊는다)
REPLY = "검토 결과\n판정: 통과\n"
SESSION_IDS = {"codex": "0199a0b0-0000-7000-8000-00000000c0de", "claude": "0199a0b0-0000-7000-8000-0000000c1a0d",
               "opencode": "ses_fake0000000000000000000001"}
GIT_IGNORE = ".project_manager/.local/\nwork/\n"
STALL_KNOBS = {"PM_OC_FIRST_EVENT_TIMEOUT": "1", "PM_OC_STALL_RETRIES": "1"}
PROMPT = "PROMPT-BODY 리뷰 프롬프트"

# diff 사례(측정 B): (이름, 저장소, 준비 단계, base, 경로)
DIFF_CASES = [
    ("committed_only_head", "repo", 0, "HEAD", ["."]),
    ("single_commit_clean", "single", 0, "HEAD", ["."]),
    ("worktree_head", "repo", 1, "HEAD", ["."]),
    ("range_base", "repo", 1, "HEAD~1..HEAD", ["."]),
    ("rev_base", "repo", 1, "HEAD~1", ["."]),
    ("bad_base", "repo", 1, "nosuchref", ["."]),
    ("path_subset", "repo", 1, "HEAD", ["d.txt"]),
]
# scope 사례(측정 C 에서 D1·D2 입력을 뺀 8): (이름, 경로 꼴, 티켓 선택, 엔진 저장소 자리, code_1 변경 유지)
SCOPE_CASES = [
    ("default_paths", ["."], False, "home", True),
    ("abs_in_slot2", ["<S2>/a.txt"], False, "home", True),
    ("abs_two_repos", ["<S1>/a.txt", "<S2>/a.txt"], False, "home", True),
    ("ticket_touch_slot2", ["work/code_2/a.txt"], True, "home", True),
    ("ticket_touch_two", ["work/code_1/a.txt", "work/code_2/a.txt"], True, "home", True),
    ("ticket_touch_repo_rel", ["a.txt"], True, "home", True),
    ("engine_is_slot2", ["a.txt"], False, "slot2", True),
    ("no_candidate_diff", ["."], False, "home", False),
]
# run 사례(측정 E 에서 D8·D9·D10·D11 입력을 뺀 16): (이름, 하네스, 모드, 벽시계, 무진행|None, 노브, 가짜 폴더 자리, Ctrl+C)
RUN_CASES = [
    ("ok_codex", "codex", "ok", 30, None, {}, "fake", None),
    ("ok_claude", "claude", "ok", 30, None, {}, "fake", None),
    ("ok_opencode", "opencode", "ok", 30, None, {}, "fake", None),
    ("rc2", "codex", "fail", 30, None, {}, "fake", None),
    ("quota", "codex", "quota", 30, None, {}, "fake", None),
    ("empty", "codex", "empty", 30, None, {}, "fake", None),
    ("garbage", "claude", "garbage", 30, None, {}, "fake", None),
    ("idle", "codex", "idle", 30, 2, {}, "fake", None),
    ("idle_grandchild", "codex", "child", 30, 2, {}, "fake", None),
    ("wall", "codex", "chatty", 2, 30, {}, "fake", None),
    ("stall", "opencode", "silent", 30, 30, STALL_KNOBS, "fake", None),
    ("not_found", "codex", "ok", 30, None, {}, "none", None),
    ("permission", "codex", "ok", 30, None, {}, "noexec", None),
    ("interrupt_before_spawn", "codex", "ok", 30, None, {}, "fake", "before"),
    ("sigint_after_spawn", "codex", "silent", 60, 60, {}, "fake", "during"),
    ("sigint_grandchild", "codex", "child", 60, 60, {}, "fake", "during"),
]
# 이 OS 에서 대조가 만들 수 없는 사례(이유를 찍고 센다).
SKIPPED_CASES = {
    "nt": {"interrupt_before_spawn": "Windows 에서 대조가 구동기 하나에만 Ctrl+C 를 보낼 수 없다(콘솔 묶음)",
           "sigint_after_spawn": "Windows 에서 대조가 구동기 하나에만 Ctrl+C 를 보낼 수 없다(콘솔 묶음)",
           "sigint_grandchild": "Windows 에서 대조가 구동기 하나에만 Ctrl+C 를 보낼 수 없다(콘솔 묶음)",
           "permission": "Windows 에는 실행 권한 비트가 없다"},
}


# ── 가짜 하네스 ──

def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()[:12]


def success_lines(name: str) -> list[dict]:
    sid = SESSION_IDS[name]
    if name == "codex":
        return [{"type": "thread.started", "thread_id": sid}, {"type": "item.completed", "item": {"type": "agent_message", "text": REPLY}},
                {"type": "turn.completed", "usage": {"input_tokens": 3, "cached_input_tokens": 0, "output_tokens": 1}}]
    if name == "claude":
        return [{"type": "system", "subtype": "init", "session_id": sid},
                {"type": "result", "subtype": "success", "is_error": False, "result": REPLY, "session_id": sid}]
    return [{"type": "step_start", "sessionID": sid, "part": {"type": "step-start"}},
            {"type": "text", "sessionID": sid, "part": {"type": "text", "text": REPLY}},
            {"type": "step_finish", "sessionID": sid, "part": {"tokens": {"input": 3, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}]


def fake_harness(name: str, state: Path, args: list[str]) -> int:
    mode = (state / "mode").read_text(encoding="utf-8").strip()
    stdin_data = sys.stdin.buffer.read() if name in ("codex", "claude") else b""
    file_info = None
    if "--file" in args:
        data = Path(args[args.index("--file") + 1]).read_bytes()
        file_info = {"len": len(data), "sha": digest(data)}
    record = {"harness": name, "args": args, "cwd_name": os.path.basename(os.getcwd()), "env_keys": sorted(os.environ),
              "stdin": {"len": len(stdin_data), "sha": digest(stdin_data)}, "file": file_info, "mode": mode}
    with open(state / "calls.jsonl", "a", encoding="utf-8") as handle:
        handle.write(json.dumps(record, ensure_ascii=False) + "\n")
    out, err = sys.stdout.buffer, sys.stderr.buffer

    def write_lines(lines):
        for item in lines:
            out.write((json.dumps(item, ensure_ascii=False) + "\n").encode("utf-8"))
        out.flush()

    if mode == "ok":
        write_lines(success_lines(name))
    elif mode == "fail":
        err.write(b"boom\n")
        return 2
    elif mode == "quota":
        err.write(b"rate_limit_exceeded\n")
        return 1
    elif mode == "empty":
        pass
    elif mode == "garbage":
        out.write(b"not json at all\n")
    elif mode == "idle":
        write_lines(success_lines(name)[:1])
        time.sleep(SLEEP_SECONDS)
    elif mode == "silent":
        time.sleep(SLEEP_SECONDS)
    elif mode == "chatty":
        deadline = time.monotonic() + SLEEP_SECONDS
        while time.monotonic() < deadline:
            err.write(b"progress\n")
            err.flush()
            time.sleep(0.2)
    elif mode == "child":
        child = subprocess.Popen([sys.executable, "-I", "-B", "-c", f"import time; time.sleep({SLEEP_SECONDS})"],
                                 stdout=sys.stdout, stderr=sys.stderr)
        (state / "grandchild.pid").write_text(str(child.pid), encoding="ascii")
        write_lines(success_lines(name)[:1])
        time.sleep(SLEEP_SECONDS)
    else:
        err.write(f"모르는 모드 {mode}\n".encode("utf-8"))
        return 64
    return 0


# ── Python 판 한 번 ──

def load_engine(tools: Path):
    sys.path.insert(0, str(tools))


def python_diff(root: Path, base: str, paths: list[str]) -> dict:
    from pm_engine.domain import reviewer_budget
    from pm_engine.infra import pm_paths, review_diff
    try:
        diff = review_diff.extract_diff(pm_paths.home_at(root), base, paths)
    except RuntimeError as exc:
        return {"raised": [type(exc).__name__, str(exc)]}
    return {"text_sha": hashlib.sha256(diff.text.encode("utf-8")).hexdigest()[:16], "text_len": len(diff.text),
            "has_fffd": "�" in diff.text, "has_cr": "\r" in diff.text,
            "fingerprint": reviewer_budget._target_rev_fingerprint(diff.text), "stage": diff.base, "target": diff.target,
            "changed": list(diff.paths), "read_commands": [list(argv) for argv in diff.read_commands]}


def python_scope(pm_home: Path, engine: Path, base: str, ticket: bool, paths: list[str]) -> dict:
    from pm_engine.app import reviewer_scope
    from pm_engine.infra import pm_paths
    home = pm_paths.home_at(pm_home)
    try:
        root = reviewer_scope._resolve_diff_root(home, engine, paths=paths, base=base, ticket_selected=ticket)
        normalized = reviewer_scope._normalize_review_paths(home, paths, diff_root=root, ticket_selected=ticket)
    except pm_paths.TargetRepoResolutionError as exc:
        return {"refused": str(exc)}
    except RuntimeError as exc:
        return {"raised": [type(exc).__name__, str(exc)]}
    return {"root": str(root), "normalized": list(normalized)}


def python_run(pm_home: Path, cwd: Path, harness: str, timeout: int, idle, interrupt: str) -> dict:
    from pm_engine.app import reviewer_run
    from pm_engine.infra import pm_paths, reviewer_raw, reviewer_target
    from pm_engine.infra.harness import delegate_env
    home = pm_paths.home_at(pm_home)
    target = reviewer_target.resolve_reviewer_target({"additional_reviewer.harness": harness, "additional_reviewer.model": "gpt-x"})
    if interrupt == "before":
        def interrupted(*_args, **_kwargs):
            raise KeyboardInterrupt
        reviewer_raw._structured_transport = interrupted
    profile = reviewer_target.resolved_reviewer_profile(target, timeout, idle)
    try:
        result = reviewer_run.run_review(
            home, PROMPT, target, timeout=timeout, idle_timeout=idle, local_conf_path=pm_home / ".project_manager" / "local.conf",
            resolved_profile=profile, cwd=cwd, env=delegate_env.build_env(harness))
    except KeyboardInterrupt:
        return {"raised": ["KeyboardInterrupt", ""]}
    return {"ok": result["ok"], "started": result["started"], "failed": result["failed"],
            "reply_extraction_failed": result["reply_extraction_failed"], "answer": result["answer"], "output": result["output"],
            "log": result["log"], "all_pass": result["all_pass"], "any_must_fix": result["any_must_fix"],
            "contamination": list(result["contamination"])}


# ── 대조 ──

def git(folder: Path, args: list[str], environment: dict[str, str]) -> None:
    subprocess.run(["git", "-C", str(folder), *args], env=environment, check=True, capture_output=True, stdin=subprocess.DEVNULL)


def base_path(environment: dict[str, str]) -> str:
    """가짜 하네스 말고는 하네스가 없는 PATH — git 이 있는 폴더와(Windows) 시스템 폴더만 둔다."""
    import shutil
    git_dir = str(Path(shutil.which("git", path=environment["PATH"])).parent)
    if os.name == "nt":
        system = Path(next(value for key, value in environment.items() if key.upper() == "SYSTEMROOT"))
        return os.pathsep.join([git_dir, str(system / "System32"), str(system)])
    return os.pathsep.join(dict.fromkeys([git_dir, "/usr/bin", "/bin"]))


def commit_all(folder: Path, message: str, environment: dict[str, str]) -> None:
    git(folder, ["add", "-A"], environment)
    git(folder, ["commit", "-q", "-m", message], environment)


def make_diff_repos(case_root: Path, stage: int, environment: dict[str, str]) -> dict[str, Path]:
    """측정 B 꼴 — 커밋 둘 저장소(두 번째 커밋에 CRLF·홀로 쓴 CR)와 커밋 하나 저장소. 준비 단계 1 은 잘못된 UTF-8·CRLF 추적 파일 변경,
    스테이징한 새 파일, 추적 안 된 CRLF 파일을 더한다."""
    repo, single = case_root / "repo", case_root / "single"
    for folder in (repo, single):
        folder.mkdir(parents=True)
        git(folder, ["init", "-q"], environment)
        (folder / "a.txt").write_bytes(b"a\n")
        commit_all(folder, "c1", environment)
    (repo / "b.txt").write_bytes(b"b\r\nlone\rcr\n")
    commit_all(repo, "c2", environment)
    if stage == 1:
        (repo / "a.txt").write_bytes(b"a\nmod \xff\xfe\r\n")
        (repo / "c.txt").write_bytes(b"staged\n")
        git(repo, ["add", "c.txt"], environment)
        (repo / "d.txt").write_bytes(b"x\r\ny\r\n")
    return {"repo": repo, "single": single}


def make_scope_home(case_root: Path, keep_change: bool, environment: dict[str, str]) -> dict[str, Path]:
    """측정 C 꼴 — PM 홈 git, 대여한 슬롯 둘(따로 만든 저장소), code_1 만 변경. `.git` 없는 슬롯(D1)과 없는 슬롯은 넣지 않는다."""
    home = case_root / "home"
    (home / ".project_manager" / ".local").mkdir(parents=True)
    git(home, ["init", "-q"], environment)
    (home / ".gitignore").write_text(GIT_IGNORE, encoding="utf-8", newline="\n")
    (home / ".project_manager" / "local.conf").write_text("additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-x\n",
                                                          encoding="utf-8", newline="\n")
    commit_all(home, "init", environment)
    leases = [{"slot": f"work/code_{n}", "repo": "code", "state": "leased", "session": "t1"} for n in (1, 2)]
    (home / ".project_manager" / ".local" / "worktree-leases.json").write_text(json.dumps({"leases": leases, "tasks": [{"name": "t1"}]}),
                                                                             encoding="utf-8")
    for n in (1, 2):
        slot = home / "work" / f"code_{n}"
        slot.mkdir(parents=True)
        git(slot, ["init", "-q"], environment)
        (slot / "a.txt").write_bytes(b"a\n")
        commit_all(slot, "init", environment)
    if keep_change:
        (home / "work" / "code_1" / "new.txt").write_bytes(b"new\n")
    return {"home": home, "slot1": home / "work" / "code_1", "slot2": home / "work" / "code_2"}


def make_run_home(case_root: Path, mode: str, environment: dict[str, str]) -> dict[str, Path]:
    """실행 사례 홈 — PM 홈(local.conf), 리뷰 작업 폴더(diff 뿌리 자리), 가짜 하네스 폴더·상태 폴더, 실행 권한 없는 하네스 폴더."""
    home, cwd = case_root / "home", case_root / "repo"
    fake, noexec, state = case_root / "fake-bin", case_root / "noexec-bin", case_root / "state"
    for folder in (home / ".project_manager" / ".local", cwd, fake, noexec, state):
        folder.mkdir(parents=True)
    (home / ".project_manager" / "local.conf").write_text("additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-x\n",
                                                          encoding="utf-8", newline="\n")
    (state / "mode").write_text(mode, encoding="utf-8")
    script = Path(__file__).resolve()
    for name in ("codex", "claude", "opencode"):
        if os.name == "nt":
            (fake / f"{name}.cmd").write_text(f'@"{sys.executable}" -I -B "{script}" fake {name} "{state}" %*\r\n', encoding="utf-8")
        else:
            exe = fake / name
            exe.write_text(f"#!/bin/sh\nexec '{sys.executable}' -I -B '{script}' fake {name} '{state}' \"$@\"\n", encoding="utf-8")
            exe.chmod(0o755)
            blocked = noexec / name
            blocked.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            blocked.chmod(0o644)
    return {"home": home, "cwd": cwd, "fake": fake, "noexec": noexec, "state": state}


def normalizer(case_root: Path):
    roots = sorted({str(case_root), os.path.realpath(case_root)}, key=len, reverse=True)

    def norm(text):
        if text is None:
            return None
        text = str(text)
        for root in roots:
            text = text.replace(root, "<W>")
        text = re.sub(r"additional_reviewer_(\w+?)_\d{8}_\d{6}_\d+_[0-9a-f]{32}", r"additional_reviewer_\1_<TS>_<PID>_<UUID>", text)
        text = re.sub(r"pm_delegate_\d+_[0-9a-f]{32}", "pm_delegate_<PID>_<UUID>", text)
        text = re.sub(r"침묵 [0-9.]+(초|s)", r"침묵 <S>\1", text)
        # 시간 초과로 끊긴 실행이 남긴 진행 줄은 끊긴 순간에 따라 한두 줄 달라진다(Windows 에서 실측). 줄 수와 글자 수만 맞춘다.
        return re.sub(r"stderr — \d+자 보존\]\n(?:progress(?:\n|\Z))+", "stderr — <N>자 보존]\nprogress <N>줄\n", text)
    return norm


def deep(value, norm):
    if isinstance(value, str):
        return norm(value)
    if isinstance(value, list):
        return [deep(item, norm) for item in value]
    if isinstance(value, dict):
        return {key: deep(item, norm) for key, item in value.items()}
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


def observe_run(places: dict[str, Path], printed: str) -> dict:
    """한 판이 끝난 뒤 실행 사례 폴더에서 본 것(정규화 전)."""
    value = json.loads(printed)
    review = places["home"] / ".project_manager" / ".local" / "review"
    raws = sorted(review.glob("additional_reviewer_*.txt")) if review.is_dir() else []
    value["raw"] = [{"name": path.name, "text": path.read_text(encoding="utf-8")} for path in raws]
    records = []
    # 기록 파일은 raw 폴더가 아니라 `.local` 바로 아래다(`raw_storage_paths` 의 output_dir 없는 자리).
    record_file = places["home"] / ".project_manager" / ".local" / "raw_outputs.json"
    if record_file.is_file():
        for row in json.loads(record_file.read_text(encoding="utf-8")).get("records", []):
            kept = {key: item for key, item in row.items() if key not in ("id", "started_at", "finished_at", "elapsed_sec", "pid", "silence_sec")}
            kept.update({"has_" + key: True for key in ("finished_at", "silence_sec") if row.get(key) is not None})
            records.append(kept)
    value["records"] = records
    calls_file = places["state"] / "calls.jsonl"
    value["calls"] = [json.loads(line) for line in calls_file.read_text(encoding="utf-8").splitlines()] if calls_file.is_file() else []
    left = places["cwd"] / ".project_manager"
    value["leftovers"] = [str(path) for path in sorted(left.rglob("*"))] if left.exists() else []
    pid_file = places["state"] / "grandchild.pid"
    value["grandchild_alive"] = grandchild_alive(int(pid_file.read_text())) if pid_file.is_file() else None
    return value


def side_environment(environment: dict[str, str], extra_path: Path | None, knobs: dict[str, str]) -> dict[str, str]:
    env = {key: value for key, value in environment.items() if not key.startswith("PM_OC_")}
    base = base_path(environment)
    env["PATH"] = os.pathsep.join([str(extra_path), base]) if extra_path is not None else base
    env.update(knobs)
    return env


def run_side(argv: list[str], cwd: Path, env: dict[str, str], interrupt_state: Path | None = None) -> str:
    """구동기를 돌린다. `interrupt_state` 가 있으면 가짜 하네스가 불린 뒤 구동기 하나에만 SIGINT 를 보낸다."""
    process = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if interrupt_state is not None:
        deadline = time.monotonic() + 30
        calls = interrupt_state / "calls.jsonl"
        while time.monotonic() < deadline and not (calls.is_file() and calls.read_text(encoding="utf-8").strip()):
            time.sleep(0.05)
        time.sleep(0.3)
        process.send_signal(signal.SIGINT)
    stdout, stderr = process.communicate(timeout=600)
    if process.returncode != 0:
        raise RuntimeError(f"구동기 rc {process.returncode}: {argv}\n{stderr.decode('utf-8', 'replace')}")
    return stdout.decode("utf-8")


def driver_argv(side: str, tools: Path, rust_driver: Path, command: str, args: list[str]) -> list[str]:
    if side == "py":
        return [sys.executable, "-B", str(Path(__file__).resolve()), command, str(tools), *args]
    return [str(rust_driver), command, *args]


def compare_reviewer(work: Path, tools: Path, rust_driver: Path, environment: dict[str, str], comparison, row_for) -> None:
    """사례마다 두 판을 돌려 맞댄다. `row_for(사례 이름, 다른 칸 목록, 출력 네 개)` 가 대조 표에 한 줄을 더한다."""
    base = work / "reviewer"
    skipped = SKIPPED_CASES.get(os.name, {})
    names = []
    same = 0

    def finish(name, sides, extra_checks=()):
        nonlocal same
        python, rust = sides["py"], sides["rs"]
        differences = sorted(key for key in set(python) | set(rust) if python.get(key) != rust.get(key))
        differences.extend(extra_checks)
        same += not differences
        dumped = [json.dumps(sides[side], ensure_ascii=False, indent=1, sort_keys=True).encode("utf-8") for side in ("py", "rs")]
        row_for(name, differences, (dumped[0], b"", dumped[1], b""))
        names.append(name)

    for name, repo_name, stage, base_rev, paths in DIFF_CASES:
        sides = {}
        for side in ("py", "rs"):
            case_root = base / side / f"diff-{name}"
            case_root.mkdir(parents=True)
            case_root = case_root.resolve()
            repos = make_diff_repos(case_root, stage, environment)
            printed = run_side(driver_argv(side, tools, rust_driver, "diff", [str(repos[repo_name]), base_rev, *paths]), case_root,
                               side_environment(environment, None, {}))
            sides[side] = deep(json.loads(printed), normalizer(case_root))
        finish(f"diff {name}", sides)

    for name, path_forms, ticket, engine_place, keep_change in SCOPE_CASES:
        sides = {}
        for side in ("py", "rs"):
            case_root = base / side / f"scope-{name}"
            case_root.mkdir(parents=True)
            case_root = case_root.resolve()
            places = make_scope_home(case_root, keep_change, environment)
            paths = [form.replace("<S1>", str(places["slot1"])).replace("<S2>", str(places["slot2"])) for form in path_forms]
            engine = places["home"] if engine_place == "home" else places["slot2"]
            args = [str(places["home"]), str(engine), "HEAD", "1" if ticket else "0", *paths]
            printed = run_side(driver_argv(side, tools, rust_driver, "scope", args), case_root, side_environment(environment, None, {}))
            sides[side] = deep(json.loads(printed), normalizer(case_root))
        finish(f"scope {name}", sides)

    for name, harness, mode, timeout, idle, knobs, path_place, interrupt in RUN_CASES:
        if name in skipped:
            continue
        sides = {}
        for side in ("py", "rs"):
            case_root = base / side / f"run-{name}"
            case_root.mkdir(parents=True)
            case_root = case_root.resolve()
            places = make_run_home(case_root, mode, environment)
            extra = {"fake": places["fake"], "noexec": places["noexec"], "none": None}[path_place]
            args = [str(places["home"]), str(places["cwd"]), harness, str(timeout), "-" if idle is None else str(idle),
                    "before" if interrupt == "before" else "none"]
            printed = run_side(driver_argv(side, tools, rust_driver, "run", args), case_root, side_environment(environment, extra, knobs),
                               places["state"] if interrupt == "during" else None)
            observed = observe_run(places, printed)
            sides[side] = deep(observed, normalizer(case_root))
        checks = []
        if sides["py"].get("leftovers") or sides["rs"].get("leftovers"):
            checks.append("남은 전달 폴더")
        if sides["py"].get("grandchild_alive") or sides["rs"].get("grandchild_alive"):
            checks.append("손자 생존")
        if not sides["py"].get("records") or not sides["rs"].get("records"):
            checks.append("기록 행 0")
        finish(f"run {name}", sides, checks)

    comparison.require_cases(CASE_NAME, CASE_NAME, len(names))
    for name, reason in skipped.items():
        print(f"  {CASE_NAME}: 이 OS 에서 뺀 사례 {name}: {reason}")
    print(f"  {CASE_NAME}: 사례 {len(names)}(diff {len(DIFF_CASES)}, scope {len(SCOPE_CASES)}, run {len(RUN_CASES) - len(skipped)}), "
          f"같음 {same}, 이 OS 에서 뺀 사례 {len(skipped)}")


def case_names() -> list[str]:
    """twoway 가 명령 아닌 사례로 세는 이름(모든 OS 의 사례)."""
    return ([f"{CASE_NAME} diff {case[0]}" for case in DIFF_CASES] + [f"{CASE_NAME} scope {case[0]}" for case in SCOPE_CASES]
            + [f"{CASE_NAME} run {case[0]}" for case in RUN_CASES])


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    command = sys.argv[1]
    if command == "fake":
        sys.exit(fake_harness(sys.argv[2], Path(sys.argv[3]), sys.argv[4:]))
    load_engine(Path(sys.argv[2]))
    rest = sys.argv[3:]
    if command == "diff":  # diff <tools> <저장소> <base> <경로…>
        value = python_diff(Path(rest[0]), rest[1], rest[2:])
    elif command == "scope":  # scope <tools> <PM 홈> <엔진 저장소> <base> <티켓 0|1> <경로…>
        value = python_scope(Path(rest[0]), Path(rest[1]), rest[2], rest[3] == "1", rest[4:])
    elif command == "run":  # run <tools> <PM 홈> <작업 폴더> <하네스> <벽시계> <무진행|-> <before|none>
        value = python_run(Path(rest[0]), Path(rest[1]), rest[2], int(rest[3]), None if rest[4] == "-" else float(rest[4]), rest[5])
    else:
        raise SystemExit(f"모르는 명령: {command}")
    print(json.dumps(value, ensure_ascii=False))
