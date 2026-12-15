"""두 판 대조 "위임 실행"(R4-09) — `pm_delegate.py <평면 인자>` 와 `pm delegate <평면 인자>` 를 같은 홈에서 같은 가짜 하네스로 돌린다.

사례 목록은 `cases/stage4-r409.json`. 사례마다 한 판씩 차례로 같은 경로(`<작업 폴더>/delegate-run/<번호>`)에 새 홈을 만들고(R4-08 대조의
`dprep_drive.make_home` 꼴 + 엔진 Python 판 사본 `.project_manager/tools`), 사례의 준비 단계를 하고, 그 판을 돌린 뒤 결과를 모으고 홈을
지운다. 두 판이 같은 경로를 쓰므로 경로는 정규화하지 않는다.

비교 칸: 종료 코드, 표준 출력, 표준 오류, 가짜 하네스 호출(인자, 현재 폴더, 환경 키 이름, 표준 입력·`--file` 요약, 모드), raw 기록 행(id·
시각·pid·경과·침묵 뺌), 위임 라운드 기록 행, board 라운드 파일 이름과 본문, 사례 동안의 board 커밋 제목, 슬롯 상태와 HEAD 움직임, 남은
가짜 하네스 프로세스 수. 정규화(두 판에 똑같이): pid, uuid, 16진 32·12자, 시각, 침묵·경과 초, 커밋 해시.

판정: 모두 같으면 같음. 표준 출력·오류만 다르고 종료 코드와 나머지 칸이 같을 때 기존 규칙(`rules.explain`)이 설명하면 알려진 차이,
그 밖은 설명 안 된 차이다.
"""
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

import dprep_drive
import fake_harness
import rules

CASE_NAME = "위임 실행"
CASES_FILE = Path(__file__).resolve().parent / "cases" / "stage4-r409.json"
# 사례가 남긴 프로세스가 끝나기를 기다리는 한도(초, Windows).
LEFT_PROCESS_WAIT_SEC = 10
BASE_CONF = (
    "delegate.developer.harness=codex\ndelegate.developer.model=gpt-x\ndelegate.architect.harness=codex\n"
    "delegate.architect.model=gpt-x\ndelegate.code-reviewer.harness=codex\ndelegate.code-reviewer.model=gpt-x\n"
    "delegate.researcher.harness=opencode\ndelegate.researcher.model=prov/m\n"
)
PROMPT_TEXT = "TASK-PROMPT 본문\n"
VOLATILE_RAW_FIELDS = ("id", "started_at", "finished_at", "pid", "elapsed_sec", "silence_sec")
UUID_RE = re.compile(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
HEX_RE = re.compile(r"(?<![0-9a-f])(?:[0-9a-f]{40}|[0-9a-f]{32}|[0-9a-f]{12})(?![0-9a-f])")
OWNER_PID_RE = re.compile(r'(owner_pid\\*": ?)\d+')
RAW_NAME_RE = re.compile(r"(pm_delegate_[a-z]+_)\d+_")
READ_TMP_RE = re.compile(r"(pm_delegate_read_)\d+_")
TIME_RE = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:\+00:00|Z)?")
SECONDS_RE = re.compile(r"(실측 침묵 |elapsed=|침묵 )\d+(?:\.\d+)?s")
PID_RE = re.compile(r"\bpid=\d+")


def normalize(text: str) -> str:
    text = RAW_NAME_RE.sub(r"\1<PID>_", text)
    text = READ_TMP_RE.sub(r"\1<PID>_", text)
    text = UUID_RE.sub("<UUID>", text)
    text = TIME_RE.sub("<TIME>", text)
    text = HEX_RE.sub("<HEX>", text)
    text = SECONDS_RE.sub(r"\1<S>s", text)
    text = OWNER_PID_RE.sub(r"\1<PID>", text)
    return PID_RE.sub("pid=<PID>", text)


def harness_free_path(environment: dict[str, str], skip: Path) -> str:
    """실제 하네스(와 장치의 rc 91 가짜)가 든 폴더를 뺀 PATH. 가짜 하네스를 뺀 기동 실패 사례가 실제 하네스를 띄우지 않게 한다."""
    kept = []
    for folder in environment.get("PATH", "").split(os.pathsep):
        if not folder or Path(folder) == skip:
            continue
        names = [f"{name}{suffix}" for name in fake_harness.HARNESSES for suffix in ("", ".exe", ".cmd", ".bat", ".ps1")]
        if not any((Path(folder) / name).exists() for name in names):
            kept.append(folder)
    return os.pathsep.join(kept)


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def board_commit(home: Path, message: str, environment: dict[str, str]) -> None:
    dprep_drive.git(home / ".project_manager" / "board", ["commit", "-q", "-am", message], environment)


def set_frontmatter(path: Path, after: str, line: str) -> None:
    text = path.read_text(encoding="utf-8")
    # 바이트로 쓴다(LF). 글 모드로 쓰면 Windows 에서 CRLF 가 되고, 그 파일이 `.gitattributes`(eol=lf)가 생기기 전에 커밋되면 git 이 내용을
    # 다시 읽는 실행에서만 "변경" 으로 보아 board 동기 줄이 실행마다 갈린다.
    write(path, text.replace(after, after + line, 1))


def setup(home: Path, slot: Path, steps: list[str], environment: dict[str, str]) -> None:
    tickets = home / ".project_manager" / "board" / "tickets"
    for step in steps:
        if step == "cluster_diff":
            set_frontmatter(tickets / "clusters" / "C-gen.md", "id: C-gen\n", "branch: task/t1\nbase_branch: main\n")
            board_commit(home, "branch", environment)
            write(slot / "x.py", "x = 2\n")
            dprep_drive.git(slot, ["commit", "-q", "-am", "change"], environment)
        elif step == "slot_subdir":
            (slot / "sub").mkdir()
        elif step == "slot_dirty":
            write(slot / "dirty.txt", "d1\n")
        elif step == "touches_int_t0001":
            set_frontmatter(tickets / "open" / "T-0001-t.md", "cluster: C-gen\n", "touches: 5\n")
            board_commit(home, "touches", environment)
        elif step == "overlap_claims":
            # 같은 주체(s1)가 잡은 두 티켓이 x.py 를 함께 선언한다(겹침 사전 경고와 겹친 파일 변경 경고의 입력).
            for ticket in ("T-0001", "T-0002"):
                source = tickets / "open" / f"{ticket}-t.md"
                text = source.read_text(encoding="utf-8").replace("status: open\n", "status: claimed\n", 1)
                text = text.replace("cluster: C-gen\n", "cluster: C-gen\nclaimed_by: s1\ntouches:\n- x.py\n", 1)
                write(tickets / "claimed" / f"{ticket}-t.md", text)
                source.unlink()
            dprep_drive.git(home / ".project_manager" / "board", ["add", "-A"], environment)
            board_commit(home, "claims", environment)
        elif step == "touches_t0001":
            # 범위 안(x.py), 슬롯 접두 항목, 해소하지 못해 빠지는 다른 슬롯 항목(허용 집합과 빠진 항목 경고의 입력).
            set_frontmatter(tickets / "open" / "T-0001-t.md", "cluster: C-gen\n",
                            "touches:\n- x.py\n- work/code_1/docs\n- work/code_9/other.py\n")
            board_commit(home, "touches", environment)
        elif step == "plain_dir":
            (home.parent / "plaindir").mkdir()
        elif step == "plain_repo":
            plain = home.parent / "plainrepo"
            write(plain / ".project_manager" / "board" / "tickets" / "open" / ".gitkeep", "")
            dprep_drive.git(plain.parent, ["init", "-q", str(plain)], environment)
        elif step == "conf_dir":
            conf = home / ".project_manager" / "local.conf"
            conf.unlink()
            conf.mkdir()
        elif step == "adapter_root":
            write(slot / ".codex" / "a.md", "base\n")
            dprep_drive.git(slot, ["add", "-A"], environment)
            dprep_drive.git(slot, ["commit", "-q", "-m", "adapter"], environment)
        else:
            raise SystemExit(f"모르는 준비 단계 {step}")


def fill(value: str, home: Path, slot: Path, folder: Path) -> str:
    return value.replace("{slot}", str(slot)).replace("{home}", str(home)).replace("{prompt}", str(folder / "task.md")).replace(
        "{tmp}", str(folder))


def live_pids(state: Path) -> int:
    pids = (state / "pids").read_text(encoding="ascii").split() if (state / "pids").exists() else []
    if (state / "grandchild.pid").exists():
        pids.append((state / "grandchild.pid").read_text(encoding="ascii").strip())
    return sum(1 for pid in pids if pid_alive(pid))


def pid_alive(pid: str) -> bool:
    """그 pid 의 프로세스가 살아 있는가(좀비는 죽은 것으로 센다). Windows 의 `os.kill(pid, 0)` 은 생존 확인이 아니라 Ctrl+C 보내기다."""
    if os.name == "nt":
        listed = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH", "/FO", "CSV"], capture_output=True, text=True)
        return f'"{pid}"' in listed.stdout
    try:
        os.kill(int(pid), 0)
    except (ProcessLookupError, PermissionError, OSError):
        return False
    stat_file = Path(f"/proc/{pid}/stat")
    return not (stat_file.exists()
                and stat_file.read_text(encoding="utf-8", errors="replace").rsplit(") ", 1)[-1].startswith("Z"))


def end_left_processes(state: Path) -> None:
    """사례가 남긴 가짜 하네스와 손자를 끝낸다. Windows 는 살아 있는 프로세스의 현재 폴더를 지우지 못하므로 죽을 때까지 기다린다."""
    pids = (state / "pids").read_text(encoding="ascii").split() if (state / "pids").exists() else []
    if (state / "grandchild.pid").exists():
        pids.append((state / "grandchild.pid").read_text(encoding="ascii").strip())
    for pid in pids:
        if os.name == "nt":
            subprocess.run(["taskkill", "/F", "/T", "/PID", pid], capture_output=True)
            continue
        try:
            os.kill(int(pid), signal.SIGKILL)
        except (ProcessLookupError, PermissionError, OSError):
            pass
    if os.name == "nt":
        deadline = time.monotonic() + LEFT_PROCESS_WAIT_SEC
        while time.monotonic() < deadline and any(pid_alive(pid) for pid in pids):
            time.sleep(0.1)


def collect_state(home: Path, slot: Path, state: Path, head_before: str, board_before: str, environment: dict[str, str]) -> dict:
    calls = []
    if (state / "calls.jsonl").exists():
        for line in (state / "calls.jsonl").read_text(encoding="utf-8").splitlines():
            row = json.loads(line)
            calls.append(row)
    local = home / ".project_manager" / ".local"
    raw_rows = []
    if (local / "raw_outputs.json").exists():
        for row in json.loads((local / "raw_outputs.json").read_text(encoding="utf-8")).get("records", []):
            raw_rows.append({key: value for key, value in row.items() if key not in VOLATILE_RAW_FIELDS})
    rounds_record = (local / "delegate-rounds.jsonl").read_text(encoding="utf-8") if (local / "delegate-rounds.jsonl").exists() else ""
    rounds_dir = home / ".project_manager" / "board" / "tickets" / "rounds"
    rounds = {}
    if rounds_dir.exists():
        for path in sorted(rounds_dir.rglob("*.md")):
            rounds[path.relative_to(rounds_dir).as_posix()] = path.read_text(encoding="utf-8")
    board = home / ".project_manager" / "board"
    board_log = dprep_drive.git(board, ["log", "--format=%s", f"{board_before}..HEAD"], environment)
    status = dprep_drive.git(slot, ["status", "--porcelain", "--untracked-files=all"], environment)
    head = dprep_drive.git(slot, ["rev-parse", "HEAD"], environment).strip()
    return {
        "calls": calls, "raw": raw_rows, "rounds_record": rounds_record, "rounds": rounds, "board_log": board_log,
        "slot_status": "".join(sorted(status.splitlines(keepends=True))), "head_moved": head != head_before,
        "live": live_pids(state),
    }


def run_side(side: str, case: dict, folder: Path, tools: Path, rust_pm: Path, fake_exe: Path,
             environment: dict[str, str]) -> dict:
    if folder.exists():
        dprep_drive.remove_tree(folder)
    folder.mkdir(parents=True)
    home = dprep_drive.make_home(folder, environment)
    shutil.copytree(tools, home / ".project_manager" / "tools", ignore=shutil.ignore_patterns("__pycache__"))
    slot = home / "work" / "code_1"
    base = BASE_CONF if "conf" not in case else "".join(f"{line}\n" for line in case["conf"])
    write(home / ".project_manager" / "local.conf", base + "".join(f"{line}\n" for line in case.get("conf_extra", [])))
    write(folder / "task.md", case.get("prompt", PROMPT_TEXT))
    setup(home, slot, case.get("setup", []), environment)
    bin_dir, state = folder / "fake-bin", folder / "fake-state"
    fake_harness.install(bin_dir, state, fake_exe)
    child_env = dict(environment)
    # 실제 하네스가 든 폴더는 언제나 뺀다(cargo 명령 시험의 `harness_free_path` 와 같은 PATH). 기동 실패 사례만 가짜 하네스 폴더도 뺀다.
    child_env["PATH"] = harness_free_path(environment, bin_dir)
    if not case.get("no_fake_harness"):
        child_env["PATH"] = str(bin_dir) + os.pathsep + child_env["PATH"]
    for name in case.get("env_remove", []):
        child_env.pop(name, None)
    child_env.update(case.get("env", {}))
    python = [sys.executable, "-B", str(home / ".project_manager" / "tools" / "pm_delegate.py")]
    rust = [str(rust_pm), "--home", str(home), "delegate"]
    command = python if side == "python" else rust
    # 모드 목록은 앞 실행(`pre_runs`)부터 차례로 쓴다(앞 실행이 첫 모드를 먹고 사례 실행이 다음 모드를 받는다).
    (state / "modes").write_text("\n".join(case.get("modes", ["ok"])) + "\n", encoding="utf-8")
    (state / "actions").write_text("".join(f"{line}\n" for line in case.get("actions", [])), encoding="utf-8")
    for pre in case.get("pre_runs", []):
        subprocess.run([*command, *[fill(arg, home, slot, folder) for arg in pre]], cwd=home, env=child_env,
                       capture_output=True, stdin=subprocess.DEVNULL)
    for name in ("calls.jsonl", "pids", "grandchild.pid"):
        (state / name).unlink(missing_ok=True)
    head_before = dprep_drive.git(slot, ["rev-parse", "HEAD"], environment).strip()
    board_before = dprep_drive.git(home / ".project_manager" / "board", ["rev-parse", "HEAD"], environment).strip()
    completed = subprocess.run([*command, *[fill(arg, home, slot, folder) for arg in case["args"]]], cwd=home, env=child_env,
                               capture_output=True, stdin=subprocess.DEVNULL)
    time.sleep(0.2)
    result = {
        "rc": completed.returncode,
        "stdout": normalize(completed.stdout.decode("utf-8", "replace")).encode("utf-8"),
        "stderr": normalize(completed.stderr.decode("utf-8", "replace")).encode("utf-8"),
        "state": json.loads(normalize(json.dumps(collect_state(home, slot, state, head_before, board_before, environment),
                                                 ensure_ascii=False, sort_keys=True))),
    }
    end_left_processes(state)
    dprep_drive.remove_tree(folder)
    return result


def load_cases() -> list[dict]:
    cases = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    return [case for case in cases if not (case.get("unix_only") and os.name == "nt")]


def compare_delegate_run(work: Path, tools: Path, rust_pm: Path, fake_exe: Path, environment: dict[str, str], explain,
                         row_for) -> int:
    """사례마다 두 판을 돌려 `row_for(이름, 판정, 규칙, 자세히, 출력 넷)` 을 부른다. 사례 수를 돌려준다."""
    cases = load_cases()
    for index, case in enumerate(cases):
        folder = work / "delegate-run" / f"{index:02d}"
        python = run_side("python", case, folder, tools, rust_pm, fake_exe, environment)
        rust = run_side("rust", case, folder, tools, rust_pm, fake_exe, environment)
        outputs = (python["stdout"], python["stderr"] + json.dumps(python["state"], ensure_ascii=False, indent=1).encode(),
                   rust["stdout"], rust["stderr"] + json.dumps(rust["state"], ensure_ascii=False, indent=1).encode())
        state_rules = []
        folded = rules.fold_windows_left_descendant(python["state"], rust["state"], os.name == "nt")
        if folded is not None:
            python = {**python, "state": folded}
            state_rules = [rules.RULE_WINDOWS_LEFT_DESCENDANT]
            left_stderr = rules.fold_windows_left_descendant_stderr(python["stderr"], rust["stderr"])
            if left_stderr is not None:
                python = {**python, "stderr": left_stderr}
        if python["rc"] != rust["rc"]:
            row_for(case["name"], "설명 안 된 차이", None, f"rc {python['rc']} != {rust['rc']}", outputs)
        elif python["state"] != rust["state"]:
            differing = sorted(key for key in python["state"] if python["state"][key] != rust["state"].get(key))
            row_for(case["name"], "설명 안 된 차이", None, f"상태 다름: {', '.join(differing)}", outputs)
        elif (python["stdout"], python["stderr"]) == (rust["stdout"], rust["stderr"]):
            row_for(case["name"], "알려진 차이" if state_rules else "같음", state_rules or None, None, outputs)
        else:
            applied = explain(python["stdout"], python["stderr"], rust["stdout"], rust["stderr"], python["rc"])
            if applied is None:
                row_for(case["name"], "설명 안 된 차이", None, "출력 다름", outputs)
            else:
                row_for(case["name"], "알려진 차이", [name for name in rules.RULE_NAMES if name in {*state_rules, *applied}], None, outputs)
    return len(cases)
