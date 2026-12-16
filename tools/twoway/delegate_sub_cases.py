"""두 판 대조 "위임 하위 명령"(R4-10) — `pm_delegate.py <하위 명령>`·`pm_config.py delegate models|status` 와 `pm delegate …`·`pm config …`.

사례 목록은 `cases/stage4-r410.json`. 사례는 시나리오 단위다: 시나리오마다 한 판씩 차례로 같은 경로(`<작업 폴더>/delegate-sub/<번호>`)에 새
홈을 만들고(R4-08 대조의 `dprep_drive.make_home` 꼴 + 엔진 Python 판 사본 `.project_manager/tools`), 준비 단계를 하고, 단계(명령)를 차례로
돌려 단계마다 결과를 모은 뒤 홈을 지운다. 두 판이 같은 경로를 쓰므로 경로는 정규화하지 않는다. 앞 단계 출력의 기계 줄 값(`copy`,
`run_dir`)은 `{copy:<단계>}`·`{run_dir:<단계>}` 로 뒤 단계 인자에 넣는다(그 판 자신의 값).

비교 칸(단계마다): 종료 코드, 표준 출력, 표준 오류, board 라운드 파일 이름과 본문, 위임 라운드 기록 행, raw 기록, 열린 티켓 명세(PM 영역
포함), 시나리오 동안의 board 커밋 제목, 리뷰 프롬프트 파일 본문, 가짜 모델 목록 조회기 호출(인자, 현재 폴더). 정규화(두 판에 똑같이):
pid, 16진 32·40자, 시각, 커밋 해시.

판정: 모두 같으면 같음. 표준 출력·오류만 다르고 종료 코드와 나머지 칸이 같을 때 기존 규칙(`rules.explain`)이 설명하면 알려진 차이, 그
밖은 설명 안 된 차이다. 규칙 표에 새 규칙은 없다.

채널 판정 대조(`compare_channel`): 같은 입력(설정 변형 × 하네스 × 역할 × 등급과 카드 변형, 이상한 입력)을 Python
`channel_drive.py`(엔진 `delegate_channel.decide`)와 Rust `channel_drive` 예제가 같은 홈에서 부르고 결과 줄을 바이트로 맞춘다. 다른 동작
(D2: 스위치 모르는 값, 하네스 None)의 입력은 넣지 않는다.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import delegate_run_cases
import dprep_drive

CASE_NAME = "위임 하위 명령"
CHANNEL_CASE_NAME = "채널 판정"
CASES_FILE = Path(__file__).resolve().parent / "cases" / "stage4-r410.json"
CHANNEL_DRIVE = Path(__file__).resolve().parent / "channel_drive.py"
HEX_RE = re.compile(r"(?<![0-9a-f])(?:[0-9a-f]{40}|[0-9a-f]{32}|[0-9a-f]{12})(?![0-9a-f])")
ELAPSED_RE = re.compile(r'(elapsed_sec\\?": )[0-9.]+')
TIME_RE = re.compile(r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:\.\d+)?(?:\+00:00|Z)?")
PID_RE = re.compile(r"\b(pid[=\": ]+)\d+")
LIVE_PID_MARK = "{pid}"
CARD_DIR = Path(".claude") / "agents"
DAY = "2026-12-10"


def normalize(text: str) -> str:
    text = TIME_RE.sub("<TIME>", text)
    text = HEX_RE.sub("<HEX>", text)
    text = ELAPSED_RE.sub(r"\1<S>", text)
    return PID_RE.sub(r"\1<PID>", text)


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def commit_board(home: Path, message: str, environment: dict[str, str]) -> None:
    board = home / ".project_manager" / "board"
    dprep_drive.git(board, ["add", "-A"], environment)
    dprep_drive.git(board, ["commit", "-q", "-m", message], environment)


# ── 리뷰 자료(라운드·판정·verify 블록) ─────────────────────────────────────

def finding(fid: str, command: str = "git --version", expected: str = "git version") -> dict:
    return {
        "id": fid, "class": "implementation-defect", "severity": "must-fix", "authority": "티켓 §목표",
        "evidence": f"{fid} 관측", "recommendation": f"{fid} 권고",
        "fix_contract": {"location": "src/example.py:1", "failure": f"{fid} 관측", "design": f"{fid} 수정",
                         "test": f"{fid} 회귀", "command": command, "expected": expected},
        "design_change": False,
    }


def reviewer_text(findings: list[dict]) -> str:
    payload = json.dumps({"version": 3, "findings": findings, "confirmations": []}, ensure_ascii=False, separators=(",", ":"))
    listed = "\n".join(f"- {item['id']}" for item in findings) or "- 없음"
    verdict = "반려" if findings else "통과"
    return (f"## 리뷰 (code-reviewer · {DAY})\n\n## must-fix\n{listed}\n\n## 판정\n판정: {verdict} · finding {len(findings)}건\n\n"
            f"```pm-review-v1\n{payload}\n```\n")


def disposition(rows: list[dict]) -> str:
    payload = json.dumps({"version": 1, "reviewer_role": "code-reviewer", "reviewer_ordinal": 1, "dispositions": rows},
                         ensure_ascii=False, separators=(",", ":"))
    return f"```pm-review-disposition-v1\n{payload}\n```\n"


def decision(fid: str, verdict: str = "accepted", scope: str | None = None) -> dict:
    return {"id": fid, "decision": verdict, "reason": f"PM {verdict} 근거",
            "scope": scope if scope is not None else (f"{fid} 허용 범위" if verdict == "accepted" else ""), "prerequisite": ""}


def developer_text(rows: list[dict]) -> str:
    payload = json.dumps({"version": 1, "verifications": rows}, ensure_ascii=False, separators=(",", ":"))
    return (f"## 구현 보충 (developer · {DAY})\n\n## 변경 파일\n- `x.py`: fix\n\n## 신규 테스트\n- 1개\n\n## 회귀\n- 커맨드: `pytest`\n"
            "- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n\n"
            f"```pm-review-verify-v1\n{payload}\n```\n")


def verify_row(fid: str, command: str, expected: str, machine: bool = True, reason: str = "") -> dict:
    return {"id": fid, "machine_verifiable": machine, "command": command, "expected": expected,
            "before": "옛 값" if machine else "", "reason": reason}


def review_overlay(home: Path, ticket: str, spec: dict, environment: dict[str, str]) -> None:
    """명세 PM 영역과 라운드 파일을 깐다. `spec` 은 사례의 `review` 값."""
    tickets = home / ".project_manager" / "board" / "tickets"
    rounds = tickets / "rounds" / ticket
    command = spec.get("command", "git --version")
    expected = spec.get("expected", "git version")
    ids = spec.get("ids", ["F-001"])
    if spec.get("clean"):
        write(rounds / "01-code-reviewer.md", reviewer_text([]))
    else:
        write(rounds / "01-code-reviewer.md", reviewer_text([finding(fid) for fid in ids]))
        if spec.get("disposed", True):
            path = next((tickets / "open").glob(f"{ticket}-*.md"))
            text = path.read_text(encoding="utf-8") + "\n" + disposition([decision(fid) for fid in ids])
            if spec.get("depth"):
                text += "\n```pm-review-disposition-v1\n" + "[" * spec["depth"] + "]" * spec["depth"] + "\n```\n"
            path.write_bytes(text.encode("utf-8"))
        if spec.get("developer", True):
            declared = ids if not spec.get("missing") else ids[:-1]
            write(rounds / "02-developer.md", developer_text([verify_row(fid, command, expected) for fid in declared]))
        if spec.get("gap"):
            write(rounds / "04-developer.md", developer_text([]))
    commit_board(home, f"review {ticket}", environment)


# ── 준비 단계 ───────────────────────────────────────────────────────────

def raw_record(home: Path, rows: list[dict]) -> None:
    local = home / ".project_manager" / ".local"
    records = []
    for row in rows:
        raw_path = local / row.get("dir", "delegate") / row["file"]
        write(raw_path, "x")
        record = {"id": row["id"], "surface": row.get("surface", "delegate"), "harness": row.get("harness", "codex"), "model": "m",
                  "role": row.get("role", "developer"), "attempt": "primary",
                  "pid": os.getpid() if row.get("pid") == LIVE_PID_MARK else row.get("pid"),
                  "started_at": row.get("started", "2026-12-14T00:00:00.000000+00:00"), "raw_path": str(raw_path)}
        if row.get("finished"):
            record.update(finished_at="2026-12-14T00:00:01.000000+00:00", rc=0, elapsed_sec=1.0, silence_sec=None, finish_note=None)
        records.append(record)
    write(local / "raw_outputs.json", json.dumps({"version": 1, "records": records}, ensure_ascii=False, indent=2))


def setup(home: Path, slot: Path, folder: Path, steps: list, environment: dict[str, str]) -> None:
    board = home / ".project_manager" / "board"
    tickets = board / "tickets"
    for step in steps:
        kind = step[0]
        if kind == "card":
            _, name, model_line = step
            body = "---\nname: x\ndescription: \"d\"\n" + (f"{model_line}\n" if model_line else "") + "tools: Read\n---\n\n본문\n"
            write(home / CARD_DIR / name, body)
        elif kind == "card_text":
            write(home / CARD_DIR / step[1], step[2])
        elif kind == "raw":
            raw_record(home, step[1])
        elif kind == "orphan":
            write(home / ".project_manager" / ".local" / step[1] / step[2], step[3])
        elif kind == "review":
            review_overlay(home, step[1], step[2], environment)
        elif kind == "bind_cluster":
            path = tickets / "clusters" / "C-two.md"
            write(path, f"---\nid: C-two\ntickets:\n- T-0001\n- T-0002\nbranch: task/t1\nbase_branch: main\n{dprep_drive.BUDGET}---\n# C-two\n")
            commit_board(home, "cluster", environment)
        elif kind == "open_cluster":
            write(tickets / "clusters" / "C-two.md", f"---\nid: C-two\ntickets:\n- T-0001\n- T-0002\n{dprep_drive.BUDGET}---\n# C-two\n")
            commit_board(home, "cluster", environment)
        elif kind == "done":
            _, ticket, completed, body = step
            write(tickets / "done" / f"{ticket}-t.md", f"---\nid: {ticket}\ntitle: 제목 {ticket}\nstatus: done\ncompleted_at: {completed}\n---\n{body}")
            commit_board(home, f"done {ticket}", environment)
        elif kind == "slot_branch":
            dprep_drive.git(slot, ["checkout", "-q", "-b", step[1]], environment)
        elif kind == "mkdir":
            (folder / step[1]).mkdir(parents=True, exist_ok=True)
        elif kind == "conf_bytes":
            (home / ".project_manager" / "local.conf").write_bytes(bytes.fromhex(step[1]))
        elif kind == "rm_slot_git":
            (slot / ".git").unlink()
        elif kind == "unreadable":
            os.chmod(tickets / "rounds" / step[1] / step[2], 0)
        elif kind == "lister":
            _, name, stdout, code = step
            bin_dir = folder / "lister-bin"
            write(bin_dir / f"{name}.out", stdout)
            script = bin_dir / name
            write(script, f"#!/bin/sh\necho \"$* @ $(pwd)\" >> '{bin_dir / 'calls'}'\ncat '{bin_dir / f'{name}.out'}'\nexit {code}\n")
            script.chmod(0o755)
        else:
            raise SystemExit(f"모르는 준비 단계 {kind}")


def fill(value: str, home: Path, slot: Path, folder: Path, captured: dict[str, dict]) -> str:
    def captured_value(match: re.Match) -> str:
        return str(captured[match.group(2)][match.group(1)])
    value = re.sub(r"\{(copy|run_dir|prompt):([A-Za-z0-9_]+)\}", captured_value, value)
    filled = value.replace("{slot}", str(slot)).replace("{home}", str(home)).replace("{tmp}", str(folder)).replace(
        "{src}", str(folder / "src"))
    # 자리 표시로 시작하는 값은 경로다. Windows 에서는 그 OS 의 구분자로 준다(`reviewer_cmd_cases.fill` 과 같은 까닭).
    if os.name == "nt" and value.startswith(("{slot}", "{home}", "{tmp}", "{src}")):
        filled = filled.replace("/", "\\")
    return filled


def state_of(home: Path, folder: Path, board_before: str, environment: dict[str, str]) -> dict:
    local = home / ".project_manager" / ".local"
    board = home / ".project_manager" / "board"
    rounds_dir = board / "tickets" / "rounds"
    rounds = {}
    if rounds_dir.exists():
        for path in sorted(rounds_dir.rglob("*.md")):
            try:
                rounds[path.relative_to(rounds_dir).as_posix()] = path.read_text(encoding="utf-8")
            except PermissionError:
                rounds[path.relative_to(rounds_dir).as_posix()] = "<읽기 막힘>"
    specs = {path.name: path.read_text(encoding="utf-8") for path in sorted((board / "tickets" / "open").glob("T-*.md"))}
    prompts = sorted(path.read_text(encoding="utf-8") for path in (local / "delegate").glob("review-prompt-*.md")) \
        if (local / "delegate").exists() else []
    raw = (local / "raw_outputs.json").read_text(encoding="utf-8") if (local / "raw_outputs.json").exists() else ""
    records = (local / "delegate-rounds.jsonl").read_text(encoding="utf-8") if (local / "delegate-rounds.jsonl").exists() else ""
    calls_file = folder / "lister-bin" / "calls"
    return {
        "rounds": rounds, "specs": specs, "prompts": prompts, "raw": raw, "records": records,
        "board_log": dprep_drive.git(board, ["log", "--format=%s", f"{board_before}..HEAD"], environment),
        "lister_calls": calls_file.read_text(encoding="utf-8") if calls_file.exists() else "",
    }


def run_scenario(side: str, scenario: dict, folder: Path, tools: Path, rust_pm: Path, environment: dict[str, str]) -> list[dict]:
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir(parents=True)
    home = dprep_drive.make_home(folder, environment)
    shutil.copytree(tools, home / ".project_manager" / "tools", ignore=shutil.ignore_patterns("__pycache__"))
    slot = home / "work" / "code_1"
    write(home / ".project_manager" / "local.conf", "".join(f"{fill(line, home, slot, folder, {})}\n" for line in scenario.get("conf", [])))
    setup(home, slot, folder, scenario.get("setup", []), environment)
    child_env = dict(environment)
    child_env["PATH"] = delegate_run_cases.harness_free_path(environment, folder / "none")
    if (folder / "lister-bin").exists():
        child_env["PATH"] = str(folder / "lister-bin") + os.pathsep + child_env["PATH"]
    board_before = dprep_drive.git(home / ".project_manager" / "board", ["rev-parse", "HEAD"], environment).strip()
    captured: dict[str, dict] = {}
    captured_all: dict[str, list[dict]] = {}
    results = []
    for step in scenario["steps"]:
        if "append" in step:
            # 명령이 아닌 손 단계: 앞 단계가 낸 사본(들)에 산출을 덧붙인다(비교하지 않는다).
            source = captured_all.get(step["append"], [])
            for line in source[:step.get("count", len(source))]:
                with open(line["copy"], "a", encoding="utf-8") as handle:
                    handle.write(step["text"])
            continue
        if "commit_slot" in step:
            write(slot / step["commit_slot"], "y = 2\n")
            dprep_drive.git(slot, ["add", "-A"], environment)
            dprep_drive.git(slot, ["commit", "-q", "-m", "work"], environment)
            continue
        step_env = dict(child_env)
        step_env.update(step.get("env", {}))
        tool = step.get("tool", "delegate")
        python = [sys.executable, "-B", str(home / ".project_manager" / "tools" / f"pm_{tool}.py")]
        rust = [str(rust_pm), "--home", str(home), tool]
        command = (python if side == "python" else rust) + [fill(arg, home, slot, folder, captured) for arg in step["args"]]
        cwd = home if step.get("cwd") is None else Path(fill(step["cwd"], home, slot, folder, captured))
        completed = subprocess.run(command, cwd=cwd, env=step_env, capture_output=True, stdin=subprocess.DEVNULL)
        stdout = completed.stdout.decode("utf-8", "replace")
        for line in stdout.splitlines():
            if line.startswith("{"):
                captured.setdefault(step["name"], json.loads(line))
                captured_all.setdefault(step["name"], []).append(json.loads(line))
        if step.get("board_only") and completed.returncode == 0:
            # 현황 JSON 의 board 절만 맞춘다(그 밖의 절은 R3-06 대조 몫). lint 판정은 local.conf 키 표가 두 판에서 갈라(R2-12:
            # Rust 는 `runtime.py` 를 모르는 키로, Python 은 빠진 필수 키로 본다) 이 사례에서는 뺀다 — 판정 묶기는 board_dashboard 시험이 본다.
            board = json.loads(stdout).get("board")
            board.pop("lint", None)
            stdout = json.dumps(board, ensure_ascii=False) + "\n"
        results.append({
            "name": step["name"], "rc": completed.returncode,
            "stdout": normalize(stdout).encode("utf-8"),
            "stderr": normalize(completed.stderr.decode("utf-8", "replace")).encode("utf-8"),
            "state": json.loads(normalize(json.dumps(state_of(home, folder, board_before, environment), ensure_ascii=False, sort_keys=True))),
        })
    for path in folder.rglob("*"):
        if not path.is_symlink():
            try:
                path.chmod(0o755 if path.is_dir() else 0o644)
            except OSError:
                pass
    shutil.rmtree(folder)
    return results


def load_cases() -> list[dict]:
    cases = json.loads(CASES_FILE.read_text(encoding="utf-8"))
    return [case for case in cases if not (case.get("unix_only") and os.name == "nt")]


def judge(python: dict, rust: dict, explain) -> tuple[str, list[str] | None, str | None]:
    if python["rc"] != rust["rc"]:
        return "설명 안 된 차이", None, f"rc {python['rc']} != {rust['rc']}"
    if python["state"] != rust["state"]:
        differing = sorted(key for key in python["state"] if python["state"][key] != rust["state"].get(key))
        return "설명 안 된 차이", None, f"상태 다름: {', '.join(differing)}"
    if (python["stdout"], python["stderr"]) == (rust["stdout"], rust["stderr"]):
        return "같음", None, None
    applied = explain(python["stdout"], python["stderr"], rust["stdout"], rust["stderr"], python["rc"])
    if applied is None:
        return "설명 안 된 차이", None, "출력 다름"
    return "알려진 차이", applied, None


def compare_delegate_sub(work: Path, tools: Path, rust_pm: Path, environment: dict[str, str], explain, row_for) -> tuple[int, list[str]]:
    """시나리오마다 두 판을 돌려 단계마다 `row_for(이름, 판정, 규칙, 자세히, 출력 넷)` 을 부른다. (비교한 단계 수, 뺀 단계 목록)을
    돌려준다. 뺀 단계(`exclude` 에 다른 동작 번호)는 돌리되(뒤 단계의 상태를 같게 둔다) 비교하지 않는다."""
    total = 0
    excluded = []
    for index, scenario in enumerate(load_cases()):
        folder = work / "delegate-sub" / f"{index:02d}"
        python = run_scenario("python", scenario, folder, tools, rust_pm, environment)
        rust = run_scenario("rust", scenario, folder, tools, rust_pm, environment)
        reasons = {step["name"]: step["exclude"] for step in scenario["steps"] if "exclude" in step}
        for py_step, rs_step in zip(python, rust):
            if py_step["name"] in reasons:
                excluded.append(f"{scenario['name']}/{py_step['name']}({reasons[py_step['name']]})")
                continue
            if scenario.get("rc_only") or py_step["name"] in scenario.get("rc_only_steps", []):
                verdict = ("같음", None, None) if py_step["rc"] == rs_step["rc"] else ("설명 안 된 차이", None, "rc 다름")
            else:
                verdict = judge(py_step, rs_step, explain)
            outputs = (py_step["stdout"], py_step["stderr"] + json.dumps(py_step["state"], ensure_ascii=False, indent=1).encode(),
                       rs_step["stdout"], rs_step["stderr"] + json.dumps(rs_step["state"], ensure_ascii=False, indent=1).encode())
            row_for(f"{scenario['name']}/{py_step['name']}", *verdict, outputs)
            total += 1
    return total, excluded


# ── 채널 판정 대조 ──────────────────────────────────────────────────────

HARNESSES = ("claude", "codex", "opencode")
ROLES = ("architect", "code-reviewer", "developer", "researcher")
TIERS = ("normal", "hard")


def mapping(harness: str, model: str, hard: bool = True) -> list[list[str]]:
    conf = []
    for role in ROLES:
        conf += [[f"delegate.{role}.harness", harness], [f"delegate.{role}.model", model]]
    if hard:
        conf += [["delegate.developer.hard.harness", harness], ["delegate.developer.hard.model", model]]
    return conf


CONFS = {
    "unset": [],
    "claude": mapping("claude", "sonnet"),
    "codex": mapping("codex", "gpt-x"),
    "opencode": mapping("opencode", "ollama/glm-x:cloud"),
    "harness_only": [[f"delegate.{role}.harness", "codex"] for role in ROLES] + [["delegate.developer.hard.harness", "codex"]],
    "unknown_harness": mapping("harnessx", "m"),
    "off": [["delegate.enabled", "false"]] + mapping("codex", "gpt-x"),
    "empty_switch": [["delegate.enabled", ""]] + mapping("codex", "gpt-x"),
    "normal_only": mapping("codex", "gpt-x", hard=False),
}
CARDS = {"match": "model: sonnet", "mismatch": "model: opus", "token": 'model: "{{DELEGATE_MODEL_X}}"', "none": "", "missing": None}


def lay_cards(home: Path, model_line: str | None) -> None:
    cards = home / CARD_DIR
    if cards.exists():
        shutil.rmtree(cards)
    if model_line is None:
        return
    for name in ("architect", "code-reviewer", "developer", "developer-hard", "researcher"):
        write(cards / f"{name}.md", "---\nname: x\n" + (f"{model_line}\n" if model_line else "") + "---\n\n본문\n")


def channel_inputs() -> dict[str, list[dict]]:
    """카드 변형마다 입력 목록(카드 맞음은 설정 전부, 그 밖은 claude 설정만) — 이상한 입력은 카드 맞음에 붙인다."""
    by_card = {}
    for card_name in CARDS:
        rows = []
        for conf_name, conf in CONFS.items():
            if card_name != "match" and conf_name != "claude":
                continue
            for harness in HARNESSES:
                for role in ROLES:
                    for tier in TIERS:
                        rows.append({"conf": conf, "self": harness, "role": role, "tier": tier})
        by_card[card_name] = rows
    by_card["match"] += [{"conf": [], "self": bad, "role": "architect", "tier": "normal"} for bad in ("", "Claude ", "x")]
    by_card["match"] += [{"conf": [], "self": "codex", "role": role, "tier": tier}
                         for role, tier in (("Architect", "normal"), ("architect", "HARD"), ("additional-reviewer", "normal"),
                                            ("developer", " hard "))]
    return by_card


def compare_channel(work: Path, tools: Path, rust_drive: Path, environment: dict[str, str]) -> tuple[int, int, list[str]]:
    """(입력 수, 같은 수, 다른 입력 설명). 두 판이 같은 홈·같은 입력 파일로 돈다."""
    folder = work / "channel-drive"
    if folder.exists():
        shutil.rmtree(folder)
    home = folder / "H"
    (home / ".project_manager").mkdir(parents=True)
    total = same = 0
    differing = []
    for card_name, rows in channel_inputs().items():
        lay_cards(home, CARDS[card_name])
        inputs = folder / f"inputs-{card_name}.json"
        write(inputs, json.dumps(rows, ensure_ascii=False))
        outputs = {}
        for side, command in (("python", [sys.executable, "-B", str(CHANNEL_DRIVE), str(tools)]), ("rust", [str(rust_drive)])):
            out = folder / f"{side}-{card_name}.txt"
            subprocess.run([*command, "--home", str(home), "--inputs", str(inputs), "--out", str(out)], env=environment, check=True,
                           stdin=subprocess.DEVNULL)
            outputs[side] = out.read_text(encoding="utf-8").splitlines()
        if len(outputs["python"]) != len(rows) or len(outputs["rust"]) != len(rows):
            raise SystemExit(f"채널 판정 구동기 줄 수가 입력과 다르다: {card_name}")
        for row, python_line, rust_line in zip(rows, outputs["python"], outputs["rust"]):
            total += 1
            if python_line == rust_line:
                same += 1
            else:
                differing.append(f"[{card_name}] {row['self']!r} {row['role']} {row['tier']}: {python_line} != {rust_line}")
    shutil.rmtree(folder)
    return total, same, differing
