"""두 판 대조 "추가 리뷰어 명령"(R4-11) — `additional_reviewer.py <인자>` 와 `pm additional-reviewer <인자>` 를 같은 홈, 같은 가짜 하네스로 돌린다.

드라이버: Python 판은 `reviewer_cmd_drive.py`(엔진 모듈을 불러 시계를 `PM_DRIVE_NOW` 로 고정), Rust 판은 `pm_drive -- --home <홈>
additional-reviewer …`(같은 고정 시각, 현지 오프셋 0). 사례마다 한 판씩 차례로 같은 경로(`<작업 폴더>/reviewer-cmd/<번호>`)에 새 홈을
만들고(`dprep_drive.make_home` 꼴: PM 홈 git, board git, 대여 슬롯 `work/code_1`), 준비 단계와 앞 실행(`pre`)을 하고, 그 판을 돌린 뒤 결과를
모으고 홈을 지운다. 두 판이 같은 경로를 쓰므로 경로는 정규화하지 않는다.

비교 칸: 종료 코드, 표준 출력, 표준 오류, `review_rounds.json`, 남은 must-fix 표시, board 라운드 파일 이름과 바이트, 사례 동안의 board 커밋
제목, raw 기록 행(id·시각·pid·경과·침묵 뺌), raw 파일 바이트, 가짜 하네스 호출(인자, 현재 폴더 이름, 환경 키 이름, 표준 입력 길이, 모드).
정규화(두 판에 똑같이): raw 이름의 현지 시각·pid·uuid, uuid4 16진 32자, 시각 글, 경과·침묵 초. 지문(`sha256:…`)과 순번은 그대로 본다.

판정: 모두 같으면 같음. 사례가 `known` 으로 적은 규칙(인자 해석 오류 문구, 엔진 오류 줄)만 그 사례에서 쓰고, 종료 코드와 상태 칸이 같고 그
규칙이 표준 출력·오류 차이를 설명할 때만 알려진 차이다. 사례마다 `expect` 글이 Rust 출력에 있어야 한다(사례 이름의 조건이 실제로 났는지).
첫 `run` 사례의 Rust 결과로 비교 칸마다 일부러 값을 바꾼 사본을 만들어 판정이 다름을 내는지 본다(민감도).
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

CASE_NAME = "추가 리뷰어 명령"
# D19(F-001) — 리뷰 집계 티켓 항목의 값이 객체가 아닌 기록. 규칙(이름과 판정)은 `rules.py` 한 곳에 있다.
GARBAGE_ENTRY_RECORDS = '{"R-1": "garbage"}'
# 라운드 기록의 예약 키(세션 호출 예산 절, Python `reviewer_budget` 과 같은 이름).
SESSION_BUDGET_SECTION_KEY = "wave"
FIXED_NOW = "2026-12-10T00:00:00+00:00"
CONF = "additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-fake\nadditional_reviewer.paths=x.py\n"
TOUCHES = "touches:\n- work/code_1/x.py\n"
VOLATILE_RAW_FIELDS = ("id", "started_at", "finished_at", "pid", "elapsed_sec", "silence_sec")
GROUPS = ("args", "refuse", "dry", "run", "budget", "report", "resolve")
UUID_RE = re.compile(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
HEX32_RE = re.compile(r"(?<![0-9a-f])[0-9a-f]{32}(?![0-9a-f])")
RAW_NAME_RE = re.compile(r"(additional_reviewer_[a-z]+_)\d{8}_\d{6}_\d+_")
TIME_RE = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:\+00:00|Z)?")
SECONDS_RE = re.compile(r"(실측 침묵 |elapsed=|침묵 |경과 )\d+(?:\.\d+)?(s|초)")
PID_RE = re.compile(r"\bpid=\d+")

FINDING = ('{"id": "X-001", "class": "implementation-defect", "severity": "must-fix", "authority": "[[ADR-0001]] §경계", '
           '"evidence": "probe rc=1", "recommendation": "고친다", "fix_contract": {"location": "src/a.py:1", "failure": "probe rc=1", '
           '"design": "수정", "test": "회귀", "command": "python3 --version", "expected": "Python"}, "design_change": false}')
PASS_BLOCK = "판정: 통과\\n\\n## must-fix\\n- 없음\\n\\n```pm-review-v1\\n{\"version\": 3, \"findings\": [], \"confirmations\": []}\\n```\\n"
REJECT_BLOCK = ("판정: 반려\\n\\n## must-fix\\n- 구조화 finding 참조\\n\\n```pm-review-v1\\n{\"version\": 3, \"findings\": ["
                + FINDING + "], \"confirmations\": []}\\n```\\n")
REJECT_PLAIN = "판정: 반려\\n\\n**must-fix** (반드시 수정):\\n- 첫 지적\\n"
DISPOSITION = ('```pm-review-disposition-v1\n{"version": 1, "reviewer_ordinal": 1, "reviewer_role": "additional-reviewer", "dispositions": '
               '[{"id": "X-001", "decision": "rejected", "reason": "PM rejected 근거", "scope": "", "prerequisite": ""}]}\n```\n')
ROUND_ONE = ('{"ts": "2026-08-01T01:00:01+00:00", "id": "a", "sequence": 1, "started_at": "s", "target_rev": null, "verdict": 1, '
             '"must_fix": %d, "suggestions": null}')


def records_with(ticket: str, must_fix: list[int]) -> str:
    rows = ", ".join(ROUND_ONE.replace('"a"', f'"r{index}"').replace('"sequence": 1', f'"sequence": {index + 1}') % value
                     for index, value in enumerate(must_fix))
    reserved = ", ".join(f'{{"id": "r{index}", "sequence": {index + 1}, "verdict": true}}' for index in range(len(must_fix)))
    return (f'{{"{ticket}": {{"count": {len(must_fix)}, "sequence": {len(must_fix)}, "resolution": null, "records": [{reserved}], '
            f'"rounds": [{rows}]}}}}')


def case(group: str, name: str, args: list[str], expect: str, **extra) -> dict:
    return {"group": group, "name": f"{group} {name}", "args": args, "expect": expect, **extra}


def cases() -> list[dict]:
    """사례 목록(묶음 일곱). `setup` 단계 이름은 `setup()` 이 읽는다."""
    change = ["change"]
    return [
        # args — 인자 해석 오류(종료 2).
        case("args", "모르는 인자", ["--no-such-flag"], "--no-such-flag", known="인자 해석 오류 문구"),
        case("args", "값 빠짐", ["--ticket"], "--ticket", known="인자 해석 오류 문구"),
        case("args", "timeout 0", ["--timeout", "0"], "--timeout", known="인자 해석 오류 문구"),
        case("args", "idle-timeout 글자", ["--idle-timeout", "x"], "--idle-timeout", known="인자 해석 오류 문구"),
        case("args", "빈 paths", ["--paths"], "--paths", known="인자 해석 오류 문구"),
        # refuse — 호출 전 거절.
        case("refuse", "예약 키 review-ticket", ["--review-ticket", SESSION_BUDGET_SECTION_KEY], "라운드 기록의 예약 키", setup=change),
        case("refuse", "예약 키 ticket", ["--ticket", SESSION_BUDGET_SECTION_KEY], "라운드 기록의 예약 키", setup=change),
        case("refuse", "opt-out 충돌", ["--no-review-ticket", "--review-ticket", "T-0001"], "함께 쓸 수 없습니다", setup=change),
        case("refuse", "pm-verified 홀로", ["--pm-verified"], "`--pm-verified` 는", setup=change),
        case("refuse", "티켓 없음", ["--ticket", "T-0999"], "찾지 못했습니다", setup=change),
        case("refuse", "안전하지 않은 id", ["--ticket", "T-0*"], "안전하지 않습니다", setup=change),
        case("refuse", "집계 지정 없음", ["--paths", "x.py"], "리뷰 집계 티켓 지정 또는 명시 opt-out", setup=change),
        case("refuse", "대상 tuple 없음", ["--no-review-ticket"], "추가 리뷰어 대상 해소 실패", setup=change, conf="additional_reviewer.paths=x.py\n"),
        case("refuse", "빈 diff", ["--no-review-ticket"], "리뷰할 diff 가 없습니다"),
        case("refuse", "쉼표 경로", ["--no-review-ticket", "--paths", "{slot}/x.py,y.py"], "콤마가 든 미존재 경로"),
        case("refuse", "없는 base", ["--no-review-ticket", "--base", "no-such-ref", "--paths", "{slot}/x.py"], "오류: git diff 실패", setup=change),
        case("refuse", "인자 없음", [], "리뷰 집계 티켓 지정 또는 명시 opt-out", setup=change),
        # dry — 미리보기(호출·기록 0).
        case("dry", "ticket", ["--ticket", "T-0001", "--dry-run"], "[dry-run]", setup=["change", "touches"]),
        case("dry", "output-dir", ["--no-review-ticket", "--dry-run", "--output-dir", "{tmp}/out"], "[dry-run]", setup=change),
        case("dry", "범위 base", ["--no-review-ticket", "--dry-run", "--base", "HEAD~1"], "base: HEAD~1", setup=["commit_change"]),
        case("dry", "adr", ["--no-review-ticket", "--dry-run", "--adr", "ADR-0001", "ADR-0002"], "ADR-0002", setup=change),
        case("dry", "상대 경로 홈", ["--no-review-ticket", "--dry-run", "--paths", "work/code_1/x.py"], "리뷰할 diff 가 없습니다", setup=change),
        case("dry", "상대 경로 슬롯", ["--no-review-ticket", "--dry-run", "--paths", "x.py"], "[dry-run]", setup=change, cwd="slot"),
        case("dry", "ticket paths", ["--ticket", "T-0001", "--paths", "x.py", "--dry-run"], "검토 대상 티켓 본문", setup=["change", "touches"]),
        case("dry", "ticket review-ticket", ["--ticket", "T-0001", "--review-ticket", "T-0002", "--dry-run"], "[dry-run]",
             setup=["change", "touches"]),
        # run — 가짜 하네스 호출.
        case("run", "opt-out 통과", ["--no-review-ticket"], "종합 판정: 통과", setup=change),
        case("run", "티켓 통과", ["--ticket", "T-0001"], "라운드 돌려받음", setup=["change", "touches"], actions=[f"fill_review\t{PASS_BLOCK}"]),
        case("run", "티켓 반려", ["--ticket", "T-0001"], "라운드 돌려받음", setup=["change", "touches"], actions=[f"fill_review\t{REJECT_BLOCK}"]),
        case("run", "자유 이름", ["--review-ticket", "자유 이름"], "리뷰 집계 티켓: 자유 이름", setup=change),
        case("run", "블록 없는 회신", ["--ticket", "T-0001"], "돌려받기 문제", setup=["change", "touches"]),
        case("run", "blocked 티켓", ["--ticket", "T-0003"], "open/claimed", setup=["change", "touches"], actions=[f"fill_review\t{PASS_BLOCK}"]),
        case("run", "실패 rc2", ["--review-ticket", "R-1"], "FALLBACK_INTERNAL", setup=change, modes=["fail"]),
        case("run", "실패 한도", ["--review-ticket", "R-1"], "FALLBACK_INTERNAL", setup=change, modes=["quota"]),
        case("run", "쓰레기 출력", ["--review-ticket", "R-1"], "회신 추출 실패", setup=change, modes=["garbage"]),
        case("run", "빈 출력", ["--review-ticket", "R-1"], "FALLBACK_INTERNAL", setup=change, modes=["empty"]),
        case("run", "실행 파일 없음", ["--review-ticket", "R-1"], "라운드 환불", setup=change, no_fake_harness=True),
        case("run", "무진행 2초", ["--review-ticket", "R-1", "--idle-timeout", "2"], "FALLBACK_INTERNAL", setup=change, modes=["idle"]),
        case("run", "output-dir", ["--no-review-ticket", "--output-dir", "{tmp}/out"], "종합 판정: 통과", setup=change),
        case("run", "output-dir 이 파일", ["--review-ticket", "R-1", "--output-dir", "{tmp}/outfile"], "라운드 예약 환불",
             setup=["change", "outfile"], known="엔진 오류 줄"),
        case("run", "손자 프로세스", ["--no-review-ticket"], "종합 판정: 통과", setup=change, modes=["child"]),
        case("run", "paths 티켓 꼴 리뷰 집계 티켓", ["--paths", "x.py", "--review-ticket", "T-0001"], "라운드 돌려받음",
             setup=["change", "touches"], actions=[f"fill_review\t{PASS_BLOCK}"]),
        # budget — 마무리 조건과 세션 예산.
        case("budget", "발산 거절", ["--review-ticket", "R-1"], "발산", setup=["change", "records_up"], conf_extra=["additional_reviewer.rounds_max=5"]),
        case("budget", "미완 상한 거절", ["--review-ticket", "R-1"], "미완 라운드 상한 도달", setup=change, modes=["fail", "fail"],
             pre=[["--review-ticket", "R-1"], ["--review-ticket", "R-1"]], conf_extra=["additional_reviewer.rounds_max=9"]),
        case("budget", "예산 마지막", ["--review-ticket", "R-2"], "종합 판정: 통과", setup=change, pre=[["--review-ticket", "R-1"]],
             conf_extra=["additional_reviewer.session_budget=2"]),
        case("budget", "예산 거절", ["--review-ticket", "R-2"], "세션 호출 예산 소진", setup=change, pre=[["--review-ticket", "R-1"]],
             conf_extra=["additional_reviewer.session_budget=1"]),
        case("budget", "예산 재개", ["--review-ticket", "R-2", "--reset-session-budget"], "세션 호출 예산 승인 재개", setup=change,
             pre=[["--review-ticket", "R-1"]], conf_extra=["additional_reviewer.session_budget=1"]),
        case("budget", "항목 값이 객체 아님", ["--review-ticket", "R-1"], "리뷰 집계 티켓 항목 형식 오류(str)", setup=["change", "records_garbage"],
             known=rules.RULE_REVIEW_TICKET_ENTRY_NOT_OBJECT),
        case("budget", "리뷰 집계 티켓 없는 재개", ["--reset-session-budget", "--no-review-ticket"], "함께 써야 합니다", setup=change),
        # report — 조회면.
        case("report", "빈 기록", ["--rounds-report"], "기록된 리뷰 집계 티켓 없음"),
        case("report", "전체", ["--rounds-report"], "R-b", setup=change, pre=[["--review-ticket", "R-a"], ["--review-ticket", "R-b"]],
             actions=[f"fill_review\t{REJECT_PLAIN}"]),
        case("report", "하나", ["--rounds-report", "--review-ticket", "R-a"], "R-a", setup=change,
             pre=[["--review-ticket", "R-a"], ["--review-ticket", "R-b"]]),
        case("report", "무시 플래그", ["--rounds-report", "--dry-run", "--no-review-ticket", "--reset-session-budget"], "조회 전용",
             setup=change, pre=[["--review-ticket", "R-a"]]),
        case("report", "선택자 경로", ["--rounds-report", "--paths", "x.py", "--review-ticket", "R-a"], "R-a", setup=change,
             pre=[["--review-ticket", "R-a"]]),
        case("report", "처분 뒤", ["--rounds-report"], "처분=pm-verified", setup=["declarable"],
             pre=[["--resolve-review", "T-0002", "--pm-verified"]]),
        case("report", "통과만", ["--rounds-report"], "R-p", setup=change, pre=[["--review-ticket", "R-p"]]),
        # resolve — 처분면.
        case("resolve", "예약 키", ["--resolve-review", SESSION_BUDGET_SECTION_KEY, "--pm-verified"], "예약 키"),
        case("resolve", "dry-run", ["--resolve-review", "T-0002", "--pm-verified", "--dry-run"], "--dry-run", setup=["declarable"]),
        case("resolve", "모드 없음", ["--resolve-review", "T-0002"], "--pm-verified", setup=["declarable"]),
        case("resolve", "이름 없음", ["--resolve-review", "T-0009", "--pm-verified"], "라운드 기록이 없습니다"),
        case("resolve", "증거 없음", ["--resolve-review", "T-0001", "--pm-verified"], "선언할 수 없습니다", setup=["records_open"]),
        case("resolve", "무시 플래그", ["--resolve-review", "T-0002", "--pm-verified", "--rounds-report", "--review-ticket", "X"], "무시합니다",
             setup=["declarable"]),
        case("resolve", "성공", ["--resolve-review", "T-0002", "--pm-verified"], "리뷰 집계 티켓 처분 선언", setup=["declarable"]),
        case("resolve", "교체", ["--resolve-review", "T-0002", "--pm-verified"], "이전 처분 선언을 교체", setup=["declarable"],
             pre=[["--resolve-review", "T-0002", "--pm-verified"]]),
        case("resolve", "남은 지적 없음", ["--resolve-review", "R-p", "--pm-verified"], "남은 must-fix 가 없습니다", setup=change,
             pre=[["--review-ticket", "R-p"]]),
    ]


def normalize(text: str) -> str:
    text = RAW_NAME_RE.sub(r"\1<TIME>_<PID>_", text)
    text = UUID_RE.sub("<UUID>", text)
    text = TIME_RE.sub("<TIME>", text)
    text = HEX32_RE.sub("<HEX>", text)
    text = SECONDS_RE.sub(r"\1<S>\2", text)
    return PID_RE.sub("pid=<PID>", text)


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def board_commit(home: Path, message: str, environment: dict[str, str]) -> None:
    board = home / ".project_manager" / "board"
    dprep_drive.git(board, ["add", "-A"], environment)
    dprep_drive.git(board, ["commit", "-q", "-m", message], environment)


def setup(home: Path, slot: Path, folder: Path, steps: list[str], environment: dict[str, str]) -> None:
    tickets = home / ".project_manager" / "board" / "tickets"
    local = home / ".project_manager" / ".local"
    for step in steps:
        if step == "change":
            write(slot / "x.py", "x = 2\n")
        elif step == "commit_change":
            write(slot / "x.py", "x = 2\n")
            dprep_drive.git(slot, ["commit", "-q", "-am", "change"], environment)
        elif step == "touches":
            for ticket, status in (("T-0001", "open"), ("T-0003", "blocked")):
                path = tickets / status / f"{ticket}-t.md"
                # 줄 끝은 LF 로 쓴다: Windows 글 모드의 CRLF 로 커밋되면 엔진이 넣는 `*.md text eol=lf` 뒤 git 이 가끔 바뀐 파일로 본다.
                write(path, path.read_text(encoding="utf-8").replace("cluster: C-gen\n", "cluster: C-gen\n" + TOUCHES, 1))
            board_commit(home, "touches", environment)
        elif step == "outfile":
            write(folder / "outfile", "x")
        elif step == "records_up":
            write(local / "review_rounds.json", records_with("R-1", [1, 2]))
        elif step == "records_garbage":
            write(local / "review_rounds.json", GARBAGE_ENTRY_RECORDS)
        elif step == "records_open":
            write(local / "review_rounds.json", records_with("T-0001", [1]))
        elif step == "declarable":
            path = tickets / "open" / "T-0002-t.md"
            write(path, path.read_text(encoding="utf-8") + "\n" + DISPOSITION)
            review = ("판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n\n```pm-review-v1\n"
                      f'{{"version": 3, "findings": [{FINDING}], "confirmations": []}}\n```\n')
            write(tickets / "rounds" / "T-0002" / "01-additional-reviewer.md", f"## 추가 리뷰 (additional-reviewer · 2026-08-01)\n\n{review}")
            board_commit(home, "declarable", environment)
            write(local / "review_rounds.json", records_with("T-0002", [1]))
        else:
            raise SystemExit(f"모르는 준비 단계 {step}")


def fill(value: str, home: Path, slot: Path, folder: Path) -> str:
    filled = value.replace("{slot}", str(slot)).replace("{home}", str(home)).replace("{tmp}", str(folder))
    # 자리 표시로 시작하는 값은 경로다. Windows 에서는 그 OS 의 구분자로 준다: `/` 가 섞인 경로를 Python pathlib 은 `\` 로 바꿔 찍고
    # Rust 는 받은 표기 그대로 찍어 글 속 경로만 달라진다(동작은 같다).
    if os.name == "nt" and value.startswith(("{slot}", "{home}", "{tmp}")):
        filled = filled.replace("/", "\\")
    return filled


def read_or_empty(path: Path) -> str:
    return path.read_text(encoding="utf-8") if path.is_file() else ""


def raw_files(*folders: Path) -> list[str]:
    texts = []
    for folder in folders:
        if folder.is_dir():
            texts.extend(path.read_text(encoding="utf-8", errors="replace") for path in folder.glob("additional_reviewer_*.txt"))
    return sorted(normalize(text) for text in texts)


def raw_rows(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    return [{key: value for key, value in row.items() if key not in VOLATILE_RAW_FIELDS}
            for row in json.loads(path.read_text(encoding="utf-8")).get("records", [])]


def collect_state(home: Path, folder: Path, state: Path, board_before: str, environment: dict[str, str]) -> dict:
    local = home / ".project_manager" / ".local"
    calls = []
    for line in read_or_empty(state / "calls.jsonl").splitlines():
        row = json.loads(line)
        calls.append({"harness": row["harness"], "args": row["args"], "cwd": Path(row["cwd"]).name, "env_keys": row["env_keys"],
                      "stdin_len": row["stdin"]["len"], "mode": row["mode"]})
    rounds_dir = home / ".project_manager" / "board" / "tickets" / "rounds"
    rounds = {path.relative_to(rounds_dir).as_posix(): path.read_text(encoding="utf-8")
              for path in sorted(rounds_dir.rglob("*.md"))} if rounds_dir.exists() else {}
    board = home / ".project_manager" / "board"
    return {
        "records": read_or_empty(local / "review_rounds.json"),
        "marker": read_or_empty(local / "release-must-fix"),
        "rounds": rounds,
        "board_log": dprep_drive.git(board, ["log", "--format=%s", f"{board_before}..HEAD"], environment),
        "raw": raw_rows(local / "raw_outputs.json") + raw_rows(folder / "out" / "raw_outputs.json"),
        "raw_files": raw_files(local / "review", folder / "out"),
        "calls": calls,
    }


def run_side(side: str, case: dict, folder: Path, tools: Path, rust_drive: Path, fake_exe: Path, environment: dict[str, str]) -> dict:
    if folder.exists():
        dprep_drive.remove_tree(folder)
    folder.mkdir(parents=True)
    home = dprep_drive.make_home(folder, environment)
    slot = home / "work" / "code_1"
    write(home / ".project_manager" / "local.conf", case.get("conf", CONF) + "".join(f"{line}\n" for line in case.get("conf_extra", [])))
    setup(home, slot, folder, case.get("setup", []), environment)
    bin_dir, state = folder / "fake-bin", folder / "fake-state"
    fake_harness.install(bin_dir, state, fake_exe)
    child_env = dict(environment)
    user_home = folder / "userhome"
    user_home.mkdir()
    child_env.update({"HOME": str(user_home), "USERPROFILE": str(user_home), "TZ": "UTC", "PM_DRIVE_NOW": FIXED_NOW})
    # 실제 하네스가 든 폴더는 언제나 뺀다. 실행 파일 없음 사례만 가짜 하네스 폴더도 뺀다.
    child_env["PATH"] = harness_free_path(environment, bin_dir)
    if not case.get("no_fake_harness"):
        child_env["PATH"] = str(bin_dir) + os.pathsep + child_env["PATH"]
    if side == "python":
        command = [sys.executable, "-B", str(Path(__file__).resolve().parent / "reviewer_cmd_drive.py"), str(tools), str(home), "--"]
    else:
        command = [str(rust_drive), "--", "--home", str(home), "additional-reviewer"]
    (state / "modes").write_text("\n".join(case.get("modes", ["ok"])) + "\n", encoding="utf-8")
    (state / "actions").write_text("".join(f"{line}\n" for line in case.get("actions", [])), encoding="utf-8")
    cwd = slot if case.get("cwd") == "slot" else home
    for pre in case.get("pre", []):
        subprocess.run([*command, *[fill(arg, home, slot, folder) for arg in pre]], cwd=cwd, env=child_env, capture_output=True,
                       stdin=subprocess.DEVNULL)
    for name in ("calls.jsonl", "pids", "grandchild.pid"):
        (state / name).unlink(missing_ok=True)
    board_before = dprep_drive.git(home / ".project_manager" / "board", ["rev-parse", "HEAD"], environment).strip()
    completed = subprocess.run([*command, *[fill(arg, home, slot, folder) for arg in case["args"]]], cwd=cwd, env=child_env,
                               capture_output=True, stdin=subprocess.DEVNULL)
    time.sleep(0.2)
    result = {
        "rc": completed.returncode,
        "stdout": normalize(completed.stdout.decode("utf-8", "replace")).encode("utf-8"),
        "stderr": normalize(completed.stderr.decode("utf-8", "replace")).encode("utf-8"),
        "state": json.loads(normalize(json.dumps(collect_state(home, folder, state, board_before, environment), ensure_ascii=False,
                                                 sort_keys=True))),
    }
    for pid in read_or_empty(state / "pids").split() + read_or_empty(state / "grandchild.pid").split():
        try:
            os.kill(int(pid), signal.SIGKILL)
        except (ProcessLookupError, PermissionError, OSError, AttributeError):
            pass
    dprep_drive.remove_tree(folder)
    return result


def harness_free_path(environment: dict[str, str], skip: Path) -> str:
    """실제 하네스가 든 폴더를 뺀 PATH(위임 실행 대조와 같은 규칙)."""
    kept = []
    names = [f"{name}{suffix}" for name in fake_harness.HARNESSES for suffix in ("", ".exe", ".cmd", ".bat", ".ps1")]
    for folder in environment.get("PATH", "").split(os.pathsep):
        if folder and Path(folder) != skip and not any((Path(folder) / name).exists() for name in names):
            kept.append(folder)
    return os.pathsep.join(kept)


def judge(case: dict, python: dict, rust: dict, explain) -> tuple[str, list[str] | None, str | None]:
    """(판정, 적용 규칙, 자세히)."""
    rust_text = (rust["stdout"] + rust["stderr"]).decode("utf-8", "replace")
    if case["expect"] not in rust_text:
        return "설명 안 된 차이", None, f"사례 조건 글 없음: {case['expect']!r}"
    if case.get("known") == rules.RULE_REVIEW_TICKET_ENTRY_NOT_OBJECT:
        return judge_entry_not_object(python, rust)
    if python["rc"] != rust["rc"]:
        return "설명 안 된 차이", None, f"rc {python['rc']} != {rust['rc']}"
    if python["state"] != rust["state"]:
        differing = sorted(key for key in python["state"] if python["state"][key] != rust["state"].get(key))
        return "설명 안 된 차이", None, f"상태 다름: {', '.join(differing)}"
    if (python["stdout"], python["stderr"]) == (rust["stdout"], rust["stderr"]):
        return "같음", None, None
    known = case.get("known")
    applied = explain(python["stdout"], python["stderr"], rust["stdout"], rust["stderr"], python["rc"])
    # 알려진 규칙이 없는 사례는 줄 끝 차이만 받는다(Windows 의 Python 표준 출력·오류는 CRLF, Rust 는 LF). 그 밖의 규칙이 걸리면 차이다.
    if applied is None or (known is None and applied != [rules.RULE_LINE_ENDING]) or (known is not None and known not in applied):
        return "설명 안 된 차이", None, "출력 다름"
    return "알려진 차이", applied, None


def judge_entry_not_object(python: dict, rust: dict) -> tuple[str, list[str] | None, str | None]:
    """D19 사례 — 판정은 `rules.explain_review_ticket_entry_not_object`(종료 코드·출력·호출 수·끝 기록)."""
    def side(result: dict) -> tuple:
        state = result["state"]
        return result["rc"], result["stdout"], result["stderr"], len(state["calls"]), state["records"]

    if not rules.explain_review_ticket_entry_not_object("R-1", GARBAGE_ENTRY_RECORDS, side(python), side(rust)):
        return "설명 안 된 차이", None, "D19 조건이 맞지 않는다"
    return "알려진 차이", [rules.RULE_REVIEW_TICKET_ENTRY_NOT_OBJECT], None


def sensitivity(case: dict, python: dict, rust: dict, explain) -> list[str]:
    """비교 칸마다 Rust 값을 바꾼 사본이 같음으로 판정되면 그 칸 이름을 돌려준다(빈 목록이어야 한다)."""
    blind = []
    variants = {"rc": dict(rust, rc=rust["rc"] + 1), "stdout": dict(rust, stdout=rust["stdout"] + b"x"),
                "stderr": dict(rust, stderr=rust["stderr"] + b"x")}
    for key, value in rust["state"].items():
        broken = json.loads(json.dumps(rust["state"]))
        broken[key] = (value + "x") if isinstance(value, str) else (value + ["x"] if isinstance(value, list) else dict(value, x="x"))
        variants[f"state.{key}"] = dict(rust, state=broken)
    for name, variant in variants.items():
        if judge(case, python, variant, explain)[0] != "설명 안 된 차이":
            blind.append(name)
    return blind


def compare_reviewer_cmd(work: Path, tools: Path, rust_drive: Path, fake_exe: Path, environment: dict[str, str], explain,
                         row_for) -> tuple[int, dict[str, int], list[str]]:
    """사례마다 두 판을 돌려 `row_for(묶음, 이름, 판정, 규칙, 자세히, 출력 넷)` 을 부른다. (사례 수, 묶음별 사례 수, 민감도 빈 칸)을 돌려준다."""
    all_cases = cases()
    per_group = {group: 0 for group in GROUPS}
    blind: list[str] | None = None
    for index, item in enumerate(all_cases):
        folder = work / "reviewer-cmd" / f"{index:02d}"
        python = run_side("python", item, folder, tools, rust_drive, fake_exe, environment)
        rust = run_side("rust", item, folder, tools, rust_drive, fake_exe, environment)
        per_group[item["group"]] += 1
        verdict, applied, detail = judge(item, python, rust, explain)
        # Windows 에서는 줄 끝 규칙 하나만 걸린 사례가 "같음" 자리다(Python 표준 출력·오류가 CRLF 라 "같음" 이 없다).
        if blind is None and item["group"] == "run" and (verdict == "같음" or applied == [rules.RULE_LINE_ENDING]):
            blind = sensitivity(item, python, rust, explain)
        outputs = (python["stdout"], python["stderr"] + json.dumps(python["state"], ensure_ascii=False, indent=1).encode(),
                   rust["stdout"], rust["stderr"] + json.dumps(rust["state"], ensure_ascii=False, indent=1).encode())
        row_for(item["group"], item["name"], verdict, applied, detail, outputs)
    return len(all_cases), per_group, ["민감도를 볼 같음 사례 없음"] if blind is None else blind
