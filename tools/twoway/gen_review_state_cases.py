"""리뷰 상태와 라운드 검증 판정을 Python 판으로 돌린 기록을 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_review_state_cases.py [--out <파일>] [--tickets <tickets 폴더>]
기본 출력은 `crates/pm-core/tests/fixtures/review_state_cases.hex` 다. 엔진은 이 저장소의 `.project_manager/tools` 다.

한 줄은 `묶음<TAB>입력 JSON hex<TAB>기록 JSON hex` 다. JSON 은 `json.dumps(ensure_ascii=False, separators=(",", ":"))`.
`--tickets` 를 주지 않으면 저장소에 넣는 자료를 만든다. 묶음은 셋이다.
- `tests`: Python 시험 6개 파일을 기록 장치 `review_state_inputs.py` 와 함께 돌려 리뷰 상태 함수에 들어간 입력을 모은 것
  (입력 `[처음 본 시험 이름, 명세 글, [[순번, 역할, 글, 대기], …]]`). 시험이 하나라도 실패하면 실패로 끝난다.
- `branch`: 시험 입력이 지나지 않는 갈래를 채우는 손 입력(입력 꼴은 `tests` 와 같고 첫 칸은 사례 이름).
- `rounds`: 라운드 폴더 판정 `round_form.verify_rounds`(입력 `[[이름, "file" 또는 "dir", 글], …]` 또는 `null`(폴더 없음)).
끝에 대상 함수마다 지나지 않은 줄과 합계를 찍는다. 묶음 하나라도 0건이면 실패로 끝난다.
`--tickets` 를 주면 그 폴더의 티켓마다(라운드가 있고 읽기 오류가 없는 것만) `real` 묶음 행을 적는다(대조 장치 전용,
입력은 `[상대 경로, 명세 글, 라운드]`). 기록 꼴은 Rust `crates/pm-core/examples/review_state_records/record.rs` 와 같다.
"""
import argparse
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "review_state_cases.hex"
RECORDER_PLUGIN = "review_state_inputs"
RECORDER_OUT_VARIABLE = "REVIEW_STATE_INPUTS_OUT"
# 기록할 Python 시험(설계 시험 대응표의 리뷰 상태 몫이 든 파일).
RECORDED_TEST_FILES = (
    "tests/test_ticket_rounds.py", "tests/test_pm_review_verify.py", "tests/test_pm_review_accepted.py",
    "tests/test_fix_round_prescription_scope.py", "tests/test_pm_review_block_form.py",
    "tests/test_internal_review_rounds.py",
)
TICKET_STATUS_DIRS = ("open", "claimed", "blocked", "done", "discarded", ".drafts")
TICKET_ID_RE = re.compile(r"^(T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+))(?=-|\.md$)")
ROUND_DATE = "2026-08-14"
ROUNDS_TICKET = "T-1"
# 짝 없는 대리 코드 escape(Rust 판은 손상, 다른 동작 4) — 그런 입력은 합성 자료에서 뺀다.
LONE_SURROGATE_RE = re.compile(
    r"\\u[dD][89abAB][0-9a-fA-F]{2}(?!\\u[dD][c-fC-F][0-9a-fA-F]{2})"
    r"|(?<!\\u[dD][89abAB][0-9a-fA-F]{2})\\u[dD][c-fC-F][0-9a-fA-F]{2}"
)

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--tickets", type=Path)
arguments = parser.parse_args()
sys.path.insert(0, str(ENGINE))
from pm_engine.app import round_form  # noqa: E402
from pm_engine.domain import review_contract, round_rules  # noqa: E402
from pm_engine.domain import review_form as rf  # noqa: E402
from pm_engine.domain import review_state as rs  # noqa: E402


def dumps(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


# ── 기록 ─────────────────────────────────────────────────────────────────

# pm-verified 증거 칸: 두 리뷰 역할 × 하한 None·0·1, 그리고 리뷰 역할이 아닌 값(오류 글).
EVIDENCE_CELLS = tuple((role, floor) for role in rf.REVIEW_ROLES for floor in (None, 0, 1)) + (("developer", 0),)


def make_rounds(rows):
    return [round_rules.Round(ordinal=ordinal, role=role, path=Path(f"{ordinal:02d}-{role}.md"), text=text,
                              pending=pending) for ordinal, role, text, pending in rows]


def error_record(exc):
    return ["err", exc.code, str(exc), [[role, ordinal] for role, ordinal in exc.channels]]


def guard(run):
    try:
        return ["ok", run()]
    except rf.PMReviewError as exc:
        return error_record(exc)


def finding_record(f):
    contract = None if f.fix_contract is None else [[key, value] for key, value in f.fix_contract.items()]
    return [f.id, f.classification, f.authority, f.evidence, f.recommendation, f.design_change, f.reviewer_ordinal,
            f.severity, f.reviewer_role, contract]


def disposition_record(d):
    return [d.id, d.decision, d.reason, d.scope, d.prerequisite, d.reviewer_ordinal, d.reviewer_role]


def accepted_record(ticket_text, rounds):
    try:
        accepted = rs.parse_pm_review_accepted(ticket_text, rounds)
    except rf.PMReviewError as exc:
        return error_record(exc)
    # `finding_zero`·`confirmation_cursor` 는 Rust 에 옮기지 않는다(앞의 것은 부르는 곳 없음, 뒤의 것은 4단계 몫).
    return ["ok", [[finding_record(f), disposition_record(d)] for f, d in accepted.accepted]]


def state_record(ticket_text, rows):
    """기록 칸 순서: summary, accepted, declared(리뷰 역할 차례), residual, completion, evidence(EVIDENCE_CELLS 차례)."""
    rounds = make_rounds(rows)
    residual = rs.review_residual(rounds)
    return {
        "summary": rs.render_pm_review_summary(ticket_text, rounds),
        "accepted": accepted_record(ticket_text, rounds),
        "declared": [guard(lambda role=role: sorted(rs.collect_review_finding_declarations(ticket_text, role, rounds)))
                     for role in rf.REVIEW_ROLES],
        "residual": None if residual is None else [residual.ordinal, residual.must_fix, residual.diagnostic],
        "completion": rs.review_completion_problem(ticket_text, rounds),
        "evidence": [guard(lambda role=role, floor=floor: rs.pm_verified_evidence_problem(
            ticket_text, rounds, reviewer_role=role, surface_floor=floor)) for role, floor in EVIDENCE_CELLS],
    }


def rounds_record(entries):
    """임시 tickets 폴더의 `rounds/T-1/` 에 항목을 만들고 Python `verify_rounds` 의 문제 목록을 적는다."""
    with tempfile.TemporaryDirectory() as folder:
        tickets = Path(folder) / "tickets"
        tickets.mkdir()
        if entries is not None:
            directory = tickets / "rounds" / ROUNDS_TICKET
            directory.mkdir(parents=True)
            for name, kind, text in entries:
                if kind == "dir":
                    (directory / name).mkdir()
                else:
                    (directory / name).write_bytes(text.encode("utf-8"))
        return [[problem.code, problem.detail] for problem in round_form.verify_rounds(tickets, ROUNDS_TICKET)]


# ── tests 묶음: Python 시험의 입력 ────────────────────────────────────────

def recorded_test_inputs():
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder) / "inputs.json"
        environment = dict(os.environ)
        environment["PYTHONPATH"] = os.pathsep.join(
            [str(TWOWAY_DIR)] + ([environment["PYTHONPATH"]] if environment.get("PYTHONPATH") else []))
        environment[RECORDER_OUT_VARIABLE] = str(out)
        completed = subprocess.run(
            [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "-p", "no:xdist", "-p", RECORDER_PLUGIN,
             *RECORDED_TEST_FILES],
            cwd=REPO_ROOT, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        if completed.returncode != 0:
            sys.stderr.write(completed.stdout.decode("utf-8", "replace"))
            raise SystemExit(f"기록할 Python 시험이 실패했다(rc {completed.returncode})")
        summary = completed.stdout.decode("utf-8", "replace").strip().splitlines()[-1]
        print("기록한 시험:", summary)
        return portable_inputs(json.loads(out.read_text(encoding="utf-8")))


# 시험이 실행 파일 경로로 만든 명령(`tests/_test_exec.python_shell_command`)은 OS 마다 다른 글이다(Windows 는
# `list2cmdline`, 그 밖은 `shlex.join`). 자료가 어느 OS 에서 만들어도 같은 바이트가 되도록 그 글을 고정 꼴로 바꾼다.
# 바꾼 뒤에도 입력에 실행 파일 경로가 남으면 실패로 끝난다(새 OS 의존 입력을 놓치지 않게).
INTERPRETER_COMMAND_ARGS = (("-c", "print('3 passed')"),)
PORTABLE_INTERPRETER = "python3"


def native_interpreter_command(*args):
    return subprocess.list2cmdline((sys.executable, *args)) if os.name == "nt" else shlex.join((sys.executable, *args))


def portable_text(text):
    for args in INTERPRETER_COMMAND_ARGS:
        native = native_interpreter_command(*args)
        portable = shlex.join((PORTABLE_INTERPRETER, *args))
        text = text.replace(json.dumps(native)[1:-1], json.dumps(portable)[1:-1]).replace(native, portable)
    if sys.executable in text or json.dumps(sys.executable)[1:-1] in text:
        raise SystemExit("시험 입력에 실행 파일 경로가 남았다(OS 마다 다른 자료가 된다)")
    return text


def portable_inputs(inputs):
    return [[name, portable_text(ticket_text), [[ordinal, role, portable_text(text), pending]
                                                for ordinal, role, text, pending in rounds]]
            for name, ticket_text, rounds in inputs]


# ── branch 묶음: 시험 입력이 지나지 않는 갈래 ──────────────────────────────

def header(role):
    return round_rules.render_round_header(role, today=ROUND_DATE) + "\n\n"


def fence(kind, payload):
    body = payload if isinstance(payload, str) else dumps(payload)
    return f"```{kind}\n{body}\n```\n"


def finding(finding_id, severity="must-fix", classification="implementation-defect", design_change=False):
    return {
        "id": finding_id, "class": classification, "severity": severity, "authority": "설계 경계",
        "evidence": f"{finding_id} 재현", "recommendation": f"{finding_id} 수정",
        "fix_contract": {"location": "x.py:1", "failure": "값이 틀린다", "design": "값을 고친다",
                         "test": "tests/test_x.py", "command": "python3 -m pytest tests/test_x.py -q",
                         "expected": "1 passed"},
        "design_change": design_change,
    }


def confirmation(finding_id, status="resolved"):
    return {"id": finding_id, "status": status, "evidence": f"{finding_id} 확인"}


def review_payload(findings=(), confirmations=(), version=3):
    return {"version": version, "findings": list(findings), "confirmations": list(confirmations)}


def review_round(ordinal, role, payload, prose="", pending=False, extra=""):
    """리뷰 라운드 행. `payload` 가 None 이면 블록 없음, 글이면 그 글을 블록 본문으로 둔다."""
    block = "" if payload is None else fence(rf.PM_REVIEW_BLOCK, payload)
    return [ordinal, role, header(role) + prose + block + extra, pending]


PASS_PROSE = "## must-fix\n- 없음\n\n판정: 통과\n\n"
REJECT_PROSE = "## must-fix\n- F-001 수정\n\n판정: 반려\n\n"


def disposition(reviewer_ordinal, rows, role=None):
    payload = {"version": 1, "reviewer_ordinal": reviewer_ordinal, "dispositions": rows}
    if role is not None:
        payload = {"version": 1, "reviewer_role": role, "reviewer_ordinal": reviewer_ordinal, "dispositions": rows}
    return fence(rf.PM_REVIEW_DISPOSITION_BLOCK, payload)


def decision(finding_id, verdict="accepted", scope="x.py", prerequisite=""):
    return {"id": finding_id, "decision": verdict, "reason": "판단", "scope": "" if verdict != "accepted" else scope,
            "prerequisite": prerequisite}


def verify_row(finding_id, machine_verifiable=True, command="python3 -m pytest tests/test_x.py -q",
               expected="1 passed", before="1 failed", reason=""):
    return {"id": finding_id, "machine_verifiable": machine_verifiable, "command": command, "expected": expected,
            "before": before, "reason": reason}


def developer_round(ordinal, rows=None, extra="", pending=False):
    block = "" if rows is None else fence(rf.PM_REVIEW_VERIFY_BLOCK, rows if isinstance(rows, (str, dict))
                                          else {"version": 1, "verifications": rows})
    return [ordinal, "developer", header("developer") + "구현 산출\n\n" + block + extra, pending]


def machine_confirmation(round_ordinal, rows):
    return fence(rf.PM_REVIEW_CONFIRMATION_BLOCK, {"version": 1, "round": round_ordinal, "confirmations": rows})


def machine_row(finding_id, status="resolved", command="python3 -m pytest tests/test_x.py -q",
                observed="1 passed in 0.1s"):
    return {"id": finding_id, "status": status, "command": command, "observed": observed}


TICKET_HEAD = "---\nid: T-1\ntitle: 손 입력\nstatus: claimed\n---\n\n## 목표\n- 손 입력\n\n"


def fix_cycle(decisions, confirmations_text, developer_rows, *, review=None):
    """F-001 must-fix 리뷰(01) → developer 라운드(02) → 명세의 판정과 기계 확인."""
    rounds = [review_round(1, "code-reviewer", review_payload([finding("F-001")]) if review is None else review,
                           REJECT_PROSE), developer_round(2, developer_rows)]
    return TICKET_HEAD + disposition(1, decisions) + confirmations_text, rounds


def branch_inputs():
    """(사례 이름, 명세 글, 라운드 행). 사례 이름은 지나게 하려는 갈래다."""
    cases = []

    def add(name, ticket_text, rounds):
        cases.append([name, ticket_text, rounds])

    must_fix = review_payload([finding("F-001")])
    accepted = disposition(1, [decision("F-001")])
    add("리뷰 역할 라운드가 없는 요약(빈 글)", TICKET_HEAD, [developer_round(1)])
    # 판정 블록 해석(요약과 거부 판정의 판정 행)
    add("판정 블록 reviewer_ordinal 음수", TICKET_HEAD + disposition(-1, []), [review_round(1, "code-reviewer", must_fix)])
    add("판정 블록 reviewer_ordinal 이 글", TICKET_HEAD + disposition("1", []), [review_round(1, "code-reviewer", must_fix)])
    add("판정 블록 reviewer_ordinal 이 u64 밖", TICKET_HEAD + disposition(2 ** 64, []) + disposition(2 ** 130, []),
        [review_round(1, "code-reviewer", must_fix)])
    add("판정 블록 finding_zero 불일치", TICKET_HEAD + fence(rf.PM_REVIEW_DISPOSITION_BLOCK, {
        "version": 1, "reviewer_ordinal": 1, "finding_zero": "rejected"}),
        [review_round(1, "code-reviewer", review_payload(), PASS_PROSE)])
    add("판정 블록 손상 + finding 0건 라운드(판정 블록 해석이 먼저)", TICKET_HEAD + fence(
        rf.PM_REVIEW_DISPOSITION_BLOCK, {"version": 1, "reviewer_ordinal": 1, "dispositions": "x"}),
        [review_round(1, "code-reviewer", review_payload(), PASS_PROSE)])
    add("판정 블록 dispositions 배열 아님", TICKET_HEAD + fence(rf.PM_REVIEW_DISPOSITION_BLOCK, {
        "version": 1, "reviewer_ordinal": 1, "dispositions": {}}), [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("판정 블록 ID 중복", TICKET_HEAD + disposition(1, [decision("F-001"), decision("F-001", "rejected")]),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("같은 채널 판정 블록 둘", TICKET_HEAD + accepted + accepted, [review_round(1, "code-reviewer", must_fix)])
    add("요약의 findings 배열 아님", TICKET_HEAD, [review_round(1, "code-reviewer", {"version": 3, "findings": {},
                                                                             "confirmations": []})])
    # 수락한 지적
    add("리뷰 블록이 리뷰 역할 밖(developer 라운드)", TICKET_HEAD + accepted,
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE), [2, "developer", header("developer") + fence(
            rf.PM_REVIEW_BLOCK, must_fix), False]])
    add("리뷰 블록이 명세 안", TICKET_HEAD + fence(rf.PM_REVIEW_BLOCK, must_fix),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("verify 블록이 명세 안", TICKET_HEAD + fence(rf.PM_REVIEW_VERIFY_BLOCK, {"version": 1, "verifications": []}),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("판정 블록이 라운드 안", TICKET_HEAD, [review_round(1, "code-reviewer", must_fix, REJECT_PROSE, extra=accepted)])
    add("명세 판정 블록 reviewer_ordinal 손상(수락한 지적)", TICKET_HEAD + disposition(True, []),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("최신 리뷰 라운드 블록 없음", TICKET_HEAD + accepted,
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE), review_round(2, "code-reviewer", None, REJECT_PROSE)])
    add("findings 배열 아님", TICKET_HEAD, [review_round(1, "code-reviewer", {"version": 3, "findings": [],
                                                                         "confirmations": "x"})])
    add("확인 ID 중복", TICKET_HEAD + accepted, [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE),
        review_round(2, "code-reviewer", review_payload([], [confirmation("F-001"), confirmation("F-001")]))])
    add("finding 재선언", TICKET_HEAD + accepted, [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE),
        review_round(2, "code-reviewer", must_fix, REJECT_PROSE)])
    add("모르는 finding 확인", TICKET_HEAD + accepted, [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE),
        review_round(2, "code-reviewer", review_payload([], [confirmation("F-009")]))])
    add("같은 라운드 finding 확인", TICKET_HEAD, [
        review_round(1, "code-reviewer", review_payload([finding("F-001")], [confirmation("F-001")]))])
    add("판정 없는 리뷰 라운드 참조", TICKET_HEAD + accepted + disposition(5, [decision("F-001")]),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("판정 블록 dispositions 배열 아님(수락한 지적)", TICKET_HEAD + fence(rf.PM_REVIEW_DISPOSITION_BLOCK, {
        "version": 1, "reviewer_ordinal": 1, "dispositions": "x"}),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("다른 채널 finding 판정(extra ID)", TICKET_HEAD + disposition(1, [decision("F-001"), decision("F-002")]),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    add("finding_zero 판정과 finding 있는 라운드", TICKET_HEAD + fence(rf.PM_REVIEW_DISPOSITION_BLOCK, {
        "version": 1, "reviewer_ordinal": 1, "finding_zero": "accepted"}),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    # 기계 확인 블록
    rows = [verify_row("F-001")]
    for name, value in (("round 0", 0), ("round 글", "2"), ("round 참", True)):
        add(f"확인 블록 {name}", *fix_cycle([decision("F-001")], machine_confirmation(value, [machine_row("F-001")]), rows))
    add("확인 블록 round u64 밖", *fix_cycle([decision("F-001")], machine_confirmation(2 ** 64, [machine_row("F-001")])
                                        + machine_confirmation(2 ** 130, []), rows))
    # 앞 확인(round 2) 뒤에 오는 u64 밖 round: 단조 검사가 그 값을 앞 확인보다 크다고 보고 developer 라운드 조회로
    # 간다(i128 안 정수와 i128 밖 정수 둘).
    for big in (2 ** 64, 2 ** 130):
        add(f"확인 블록 round 2 뒤 round {big}", *fix_cycle([decision("F-001")], machine_confirmation(
            2, [machine_row("F-001")]) + machine_confirmation(big, [machine_row("F-001")]), rows))
    add("확인 블록 round 역순", *fix_cycle([decision("F-001")], machine_confirmation(2, [machine_row("F-001")])
                                     + machine_confirmation(2, [machine_row("F-001")]), rows))
    add("확인 블록 confirmations 배열 아님", *fix_cycle([decision("F-001")], fence(
        rf.PM_REVIEW_CONFIRMATION_BLOCK, {"version": 1, "round": 2, "confirmations": {}}), rows))
    add("확인 블록 모르는 ID", *fix_cycle([decision("F-001")], machine_confirmation(2, [machine_row("F-009")]), rows))
    add("확인 블록 round ID 중복", *fix_cycle([decision("F-001")], machine_confirmation(
        2, [machine_row("F-001", "unresolved", observed="1 failed"), machine_row("F-001", "unresolved",
                                                                                observed="1 failed")]), rows))
    add("verify 블록 없는 developer 라운드 확인", *fix_cycle([decision("F-001")], machine_confirmation(
        2, [machine_row("F-001")]), None))
    add("확인 블록이 developer 아닌 라운드", *fix_cycle([decision("F-001")], machine_confirmation(
        1, [machine_row("F-001")]), rows))
    add("verify 블록 둘", TICKET_HEAD + accepted + machine_confirmation(2, [machine_row("F-001")]), [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE),
        developer_round(2, rows, extra=fence(rf.PM_REVIEW_VERIFY_BLOCK, {"version": 1, "verifications": rows}))])
    add("verify verifications 배열 아님", *fix_cycle([decision("F-001")], machine_confirmation(
        2, [machine_row("F-001")]), {"version": 1, "verifications": {}}))
    add("verify ID 중복", *fix_cycle([decision("F-001")], machine_confirmation(2, [machine_row("F-001")]),
                                   [verify_row("F-001"), verify_row("F-001")]))
    add("verify 자리표시자 행과 채운 행", *fix_cycle([decision("F-001")], machine_confirmation(2, [machine_row("F-001")]),
                                            [{"id": " F-002 ", "machine_verifiable": "<true|false>"},
                                             {"id": "F-002", "machine_verifiable": "x"}, {"id": 3}, verify_row("F-001")]))
    pm_owned_row = verify_row("F-001", machine_verifiable=False, command="", expected="PM 이 문서를 고친다", before="",
                              reason=rf.PM_REVIEW_VERIFY_PM_OWNED_REASON)
    pm_owned_decision = decision("F-001", scope=rf.PM_REVIEW_PM_OWNED_SCOPE_PREFIX + " 문서")
    add("PM-owned 이중 연결 성립", *fix_cycle([pm_owned_decision], machine_confirmation(2, [machine_row(
        "F-001", command=rf.PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND, observed="PM 이 문서를 고친다")]), [pm_owned_row]))
    add("PM-owned 확인 행 불일치", *fix_cycle([pm_owned_decision], machine_confirmation(2, [machine_row(
        "F-001", command=rf.PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND, observed="다른 관측")]), [pm_owned_row]))
    add("PM-owned scope 없는 false 행", *fix_cycle([decision("F-001")], machine_confirmation(2, [machine_row(
        "F-001", command=rf.PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND, observed="PM 이 문서를 고친다")]), [pm_owned_row]))
    # 선언 수집의 꼴 갈래(읽지 못한 라운드는 건너뛰고, 배열·객체·글이 아닌 칸은 넘긴다)
    add("선언 수집 findings·원소·id 꼴", TICKET_HEAD, [
        review_round(1, "code-reviewer", {"version": 3, "findings": "x", "confirmations": []}),
        review_round(2, "code-reviewer", {"version": 3, "findings": [1, {"id": 5}, {"id": "F-002"}, {"id": "X-003"},
                                                                     {"id": "F-x"}], "confirmations": []}),
        review_round(3, "additional-reviewer", '{"version": 3, "findings": [], "confirmations": [],}')])
    # 남은 건수
    add("앞 code-reviewer 반려와 뒤 라운드 통과", TICKET_HEAD + accepted + disposition(3, []), [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE), developer_round(2, rows),
        review_round(3, "code-reviewer", review_payload([], [confirmation("F-001")]), PASS_PROSE)])
    add("판정 없는 마지막 code-reviewer 라운드", TICKET_HEAD, [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE), review_round(2, "code-reviewer", None, "산문만\n")])
    add("additional-reviewer 만(남은 건수 없음)", TICKET_HEAD, [
        review_round(1, "additional-reviewer", review_payload([finding("X-001")]))])
    # 민감도: pending 오류의 채널 글자 순, 증거 하한 경계, 다른 채널 기계 확인
    add("pending 채널 순번 2·10", TICKET_HEAD, [
        review_round(2, "code-reviewer", review_payload([finding("F-001")]), REJECT_PROSE),
        review_round(10, "code-reviewer", review_payload([finding("F-002")]), REJECT_PROSE)])
    add("선언 수와 하한이 같은 증거", TICKET_HEAD + disposition(1, [decision("F-001", "rejected")]),
        [review_round(1, "code-reviewer", must_fix, REJECT_PROSE)])
    # code-reviewer 채널은 F-001 을 리뷰 확인으로 닫고 기계 확인이 없다. 기계 확인은 additional-reviewer 채널(X-001)에만 있다.
    add("다른 채널 기계 확인만", TICKET_HEAD + disposition(1, [decision("F-001")], "code-reviewer")
        + disposition(2, [decision("X-001")], "additional-reviewer")
        + machine_confirmation(3, [machine_row("X-001")]), [
        review_round(1, "code-reviewer", must_fix, REJECT_PROSE),
        review_round(2, "additional-reviewer", review_payload([finding("X-001")])),
        developer_round(3, [verify_row("X-001")]),
        review_round(4, "code-reviewer", review_payload([], [confirmation("F-001")]), PASS_PROSE)])
    add("설계 finding 의 선행 wikilink", TICKET_HEAD + disposition(1, [
        decision("F-001", prerequisite="[[ADR-0114]] 확정"), decision("F-002", prerequisite="[[T-PAY-12]]"),
        decision("F-003", prerequisite="[[Rust spec 2]]"), decision("F-004", prerequisite="[[T-x]]")]), [
        review_round(1, "code-reviewer", review_payload([
            finding("F-001", classification="design-proposal"), finding("F-002", design_change=True),
            finding("F-003", classification="design-proposal"), finding("F-004", design_change=True)]), REJECT_PROSE)])
    return cases


# ── rounds 묶음 ──────────────────────────────────────────────────────────

def round_text(role, body="산출\n"):
    return header(role) + body


def rendered_form(role, **options):
    """그 역할의 빈 양식 라운드 글. developer 는 명세의 설계 근거 확인을 건너뛰도록 본문 그리기를 바로 부른다."""
    if role == "developer":
        return header(role) + round_form._render_developer_round_form_body((), options.get("regression_command"))
    return round_form.render_round_form(role, "", today=ROUND_DATE, **options)


def reviewer_output(finding_id):
    payload = {"version": 2, "findings": [{"id": finding_id, "class": "implementation-defect", "severity": "must-fix",
                                           "authority": "설계 경계", "evidence": "probe rc=1",
                                           "recommendation": f"{finding_id} 수정", "design_change": False}],
               "confirmations": []}
    return (f"## 리뷰 (code-reviewer · {ROUND_DATE})\n\n## must-fix\n- {finding_id}\n\n## 판정\n판정: 반려\n\n"
            f"{fence(rf.PM_REVIEW_BLOCK, json.dumps(payload, ensure_ascii=False))}")


def loaded_rounds(entries):
    return [round_rules.Round(ordinal, role, Path(name), text, False)
            for name, _, text in entries
            for ordinal, role in [round_rules.parse_round_filename(name)]]


def rounds_inputs():
    """verify_rounds 입력. 대기 판정 변형은 `test_ticket_rounds.py` 의 무편집 판정 시험(628~807)과 같은 글이다."""
    developer_seed = rendered_form("developer")
    reviewer_seed = rendered_form("code-reviewer")
    first_review = [("01-code-reviewer.md", "file", reviewer_output("F-007"))]
    prefilled = rendered_form("code-reviewer", previous_round=round_rules.previous_round_of_role(
        loaded_rounds(first_review), "code-reviewer"))
    next_id_rounds = [("01-code-reviewer.md", "file", reviewer_output("F-003"))]
    next_id_seed = rendered_form("code-reviewer", previous_round=round_rules.previous_round_of_role(
        loaded_rounds(next_id_rounds), "code-reviewer"), rounds=loaded_rounds(next_id_rounds))
    marker = review_contract.pm_review_refused_line("code-reviewer")
    inputs = [
        None,
        [],
        [("01-architect.md", "file", round_text("architect")), ("02-developer.md", "file", round_text("developer"))],
        [("01-architect.md", "file", round_text("architect")), ("03-code-reviewer.md", "file",
                                                                 round_text("code-reviewer"))],
        [("06-developer.md", "file", round_text("developer"))],
        [("01-architect.md", "file", round_text("architect")), ("01-developer.md", "file", round_text("developer")),
         ("01-researcher.md", "file", round_text("researcher")), ("02-developer.md", "file", round_text("developer"))],
        [("01-developer.md", "file", round_text("developer")), ("notes.md", "file", "메모\n")],
        # 점 접두 항목(엔진 임시 산출·외부 부산물)은 라운드가 아니다.
        [(".01-developer.md.tmp", "file", "x"), (".DS_Store", "file", "\x00"), ("01-developer.md", "file", developer_seed)],
        [("001-architect.md", "file", ""), ("01-architect.md", "dir", ""), ("01-dev.md", "file", ""),
         ("1-developer.md", "file", ""), ("02-Developer.md", "file", ""), ("02-developer.md.bak", "file", ""),
         ("03-developer.txt", "file", "")],
        # 이름 → 중복 → 빈틈 → 대기 순서가 한 목록에 다 나온다.
        [("01-architect.md", "file", rendered_form("architect")), ("01-researcher.md", "file", round_text("researcher")),
         ("04-developer.md", "file", developer_seed), ("x.md", "file", "")],
        # 대기 판정 변형
        [("01-architect.md", "file", rendered_form("architect")), ("02-researcher.md", "file",
                                                                    rendered_form("researcher"))],
        [("01-developer.md", "file", developer_seed)],
        [("01-developer.md", "file", rendered_form("developer").replace(ROUND_DATE, "2030-12-31"))],
        [("01-developer.md", "file", developer_seed.replace("\n", "\r\n"))],
        [("01-developer.md", "file", developer_seed + "!")],
        [("01-developer.md", "file", "## 구현 보충\n" + developer_seed.partition("\n")[2])],
        [("01-developer.md", "file", f"## 구현 보충(2차) (developer · {ROUND_DATE})\n" + developer_seed.partition("\n")[2])],
        [("01-code-reviewer.md", "file", reviewer_output("F-001")), ("02-code-reviewer.md", "file", reviewer_seed)],
        first_review + [("02-code-reviewer.md", "file", prefilled)],
        [("01-code-reviewer.md", "file", reviewer_seed.replace("<resolved|unresolved|regressed>", "resolved"))],
        [("01-code-reviewer.md", "file", reviewer_seed.replace('"confirmations"', '"confirmations'))],
        next_id_rounds + [("02-code-reviewer.md", "file", next_id_seed)],
        next_id_rounds + [("02-code-reviewer.md", "file", next_id_seed.replace("\n", "\r\n"))],
        next_id_rounds + [("02-code-reviewer.md", "file",
                           next_id_seed.replace("<resolved|unresolved|regressed>", "resolved"))],
        [("01-code-reviewer.md", "file", reviewer_output("F-001")),
         ("02-code-reviewer.md", "file", reviewer_seed + marker + "\n")],
        [("01-developer.md", "file", rendered_form("developer", regression_command="cargo test --workspace --locked"))],
    ]
    # 표시 판독은 역할을 가리지 않는다(산출 라운드 뒤 표시가 붙은 빈 양식은 대기가 아니다).
    for role in sorted(round_rules.ROLES):
        inputs.append([(f"01-{role}.md", "file", f"## 산출 ({role} · {ROUND_DATE})\n\n실제 산출.\n"),
                       (f"02-{role}.md", "file", rendered_form(role) + review_contract.pm_review_refused_line(role) + "\n")])
    inputs += [
        [("01-additional-reviewer.md", "file", rendered_form("additional-reviewer"))],
    ]
    return [None if entries is None else [list(entry) for entry in entries] for entries in inputs]


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [rs._pm_review_refused_rounds, rs._pm_review_surface_rounds, rs.collect_review_finding_declarations,
           rs._pm_review_verify_round_declarations, rs._pm_review_verify_rows_for_round, rs._pm_review_confirmation_floor,
           rs._pm_review_rejected_finding_ids, rs._pm_review_disposition_rows_for_ordinal, rs.parse_pm_review_accepted,
           rs._pm_review_machine_confirmation_count, rs.pm_verified_evidence_problem, rs._pm_review_section_review_blocks,
           rs._pm_review_summary_section_rows, rs._pm_review_summary_rows, rs.render_pm_review_summary, rs.review_residual,
           rs._review_residual_problem, rs.review_completion_problem, rf._pm_review_is_pm_owned_binding,
           round_form.verify_rounds]
# 세지 않는 줄 8개(함수 이름, 줄 번호, 그 줄의 글). Python 파일은 v2.0.0 동안 고치지 않는다. 글이 다르면 실패로 끝난다.
UNCOUNTED_LINES = (
    # 요약의 바깥 잡기: 라운드 안쪽 잡기가 모든 DelegateError 를 먼저 잡아 닿지 않는다(Rust 에 옮기지 않음).
    ("render_pm_review_summary", 1211, "except delegate_errors.DelegateError as exc:"),
    ("render_pm_review_summary", 1212, 'return f"-- 리뷰 finding 요약 --\\n  ⚠ 요약 불가: {exc}\\n"'),
    # 완료 판정 사유의 잡기: 남은 건수는 던지지 않고 증거 함수가 수락한 지적 오류를 스스로 접어 닿지 않는다(옮기지 않음).
    ("review_completion_problem", 1286, "except review_form.PMReviewError as exc:"),
    ("review_completion_problem", 1287, 'return f"남은 리뷰 지적 판정 입력 손상[{exc.code}]: {exc}"'),
    # 선언 수집의 before_ordinal 건너뜀: 4단계(`review_contract`)만 그 인자를 넘긴다.
    ("collect_review_finding_declarations", 120, "continue"),
    # 확인 블록 한 round 안의 ID 중복: 같은 ID 의 둘째 행은 첫 행이 올린 확인 하한(= 그 round)에 먼저 막혀 닿지 않는다
    # (Rust 에는 옮기지 않는다).
    ("parse_pm_review_accepted", 704, "raise review_form.PMReviewError("),
    ("parse_pm_review_accepted", 705,
     '"malformed", f"{review_form.PM_REVIEW_CONFIRMATION_BLOCK} round={round_ordinal} ID 중복",'),
    # 기계 확인 수의 배열 아님 건너뜀: 공개 함수로는 수락한 지적이 같은 블록을 먼저 엄격히 막는다(Rust 도 같은 줄을 둔다).
    ("_pm_review_machine_confirmation_count", 969, "continue"),
)


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def traced(run):
    # 파일 이름 글로 견준다(부를 때마다 경로를 풀면 기록이 몇 분 걸린다).
    files = {func.__code__.co_filename for func in TARGETS}
    seen = set()

    def tracer(frame, event, _arg):
        filename = frame.f_code.co_filename
        if filename in files:
            if event == "line":
                seen.add((filename, frame.f_lineno))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        result = run()
    finally:
        sys.settrace(None)
    uncounted = set()
    for name, line, text in UNCOUNTED_LINES:
        func = next(func for func in TARGETS if func.__qualname__ == name)
        source = Path(func.__code__.co_filename).read_text(encoding="utf-8").splitlines()
        if source[line - 1].strip() != text:
            raise SystemExit(f"세지 않는 줄이 바뀌었다: {name}:{line} {source[line - 1].strip()!r}")
        uncounted.add((name, line))
    missed = {}
    for func in TARGETS:
        filename = func.__code__.co_filename
        path = Path(filename)
        source = path.read_text(encoding="utf-8").splitlines()
        lines = sorted(line for line in code_lines(func.__code__) if (filename, line) not in seen
                       and (func.__qualname__, line) not in uncounted
                       and source[line - 1].strip() and not source[line - 1].strip().startswith(('"""', "#")))
        missed[f"{path.stem}.{func.__qualname__}"] = lines
    return result, missed


# ── 쓰기 ─────────────────────────────────────────────────────────────────

def has_lone_surrogate(value):
    return LONE_SURROGATE_RE.search(dumps(value)) is not None


def write_rows(rows, out):
    out.write_text("".join(f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(record).encode('utf-8').hex()}\n"
                           for group, args, record in rows), encoding="utf-8", newline="\n")


def synthetic_rows(test_inputs):
    rows = []
    skipped = {"tests": 0, "branch": 0}
    for group, inputs in (("tests", test_inputs), ("branch", branch_inputs())):
        for name, ticket_text, rounds in inputs:
            if has_lone_surrogate([ticket_text, rounds]):
                skipped[group] += 1
                continue
            rows.append((group, [name, ticket_text, rounds], state_record(ticket_text, rounds)))
    for entries in rounds_inputs():
        rows.append(("rounds", [entries], rounds_record(entries)))
    return rows, skipped


def real_rows(tickets):
    """상태 폴더 차례와 이름 순으로 티켓마다. 라운드가 있고 명세·라운드 읽기 오류가 없는 티켓만 적는다."""
    rows = []
    unreadable = 0
    for status in TICKET_STATUS_DIRS:
        for path in sorted((tickets / status).glob("T-*.md"), key=lambda item: item.name):
            match = TICKET_ID_RE.match(path.name)
            if match is None:
                continue
            try:
                ticket_text = path.read_text(encoding="utf-8")
                rounds = round_form.load_rounds(tickets, match.group(1))
            except (UnicodeDecodeError, round_rules.RoundsError):
                unreadable += 1   # `show` 사례가 같은 티켓의 오류를 두 판으로 맞댄다.
                continue
            if not rounds:
                continue
            rows_of_rounds = [[item.ordinal, item.role, item.text, item.pending] for item in rounds]
            relative = path.relative_to(tickets).as_posix()
            rows.append(("real", [relative, ticket_text, rows_of_rounds], state_record(ticket_text, rows_of_rounds)))
    return rows, unreadable


def main():
    if arguments.tickets is not None:
        rows, unreadable = real_rows(arguments.tickets)
        write_rows(rows, arguments.out)
        print("cases", len(rows), "unreadable", unreadable)
        return
    test_inputs = recorded_test_inputs()
    rows, missed = traced(lambda: synthetic_rows(test_inputs))
    rows, skipped = rows
    groups = {"tests": 0, "branch": 0, "rounds": 0}
    for group, _, _ in rows:
        groups[group] += 1
    empty = [group for group, count in groups.items() if count == 0]
    if empty:
        raise SystemExit(f"0건인 묶음: {', '.join(empty)}")
    write_rows(rows, arguments.out)
    print("cases", len(rows), "groups", groups)
    print("다른 동작으로 뺀 입력", sum(skipped.values()), skipped)
    for name, lines in missed.items():
        if lines:
            print(f"  지나지 않은 줄 {name}: {lines}")
    print("지나지 않은 줄 합계", sum(len(lines) for lines in missed.values()))


main()
