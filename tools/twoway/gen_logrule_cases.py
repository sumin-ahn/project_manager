"""파이썬 기록·세션 순수 규칙을 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력, T-1121 설계 12장).

사용: python3 -B tools/twoway/gen_logrule_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/logrule_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON 이고 결과는 반환값의 JSON(튜플은 목록, None 은
null) 또는 `{"raise": 예외 이름, "text": 글}` 이다. 세션 정체성은 늘 `task:<task>` 로 부른다(솔로·슬롯 세션 갈래는 옮기지 않는다).
날짜는 모두 인자로 넘기고 시계·파일·환경을 읽지 않으며, 출하 경로 입력은 소문자와 `/` 만 써서(대문자·역슬래시가 있으면 실패)
어느 OS 에서 만들어도 같은 바이트다. 묶음 `bootstrap`(T-1140)은 부트스트랩 글을 보고, Python 글의 명령 표기·환경 줄 python 몫만 Rust 꼴로
바꿔 적는다(T-1140 D14). Rust 판이 다르게 가는 입력(D1 역슬래시 포인터, D2 u64 넘침, D12 옛 포인터, D18 맨 ID 꼴 완료 머리, T-1140 D8 해석할 수
없는 lint 출력, T-1140 D10 claim 티켓 줍기)은 파이썬으로만
돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍는다. 끝에 묶음별 줄 수, 대상 함수마다 옮기지 않는 줄 범위(설계 4.1절)를 뺀
지나지 않은 줄, 마지막 줄 "지나지 않은 줄 합계 N" 을 찍는다. 묶음이 0줄이거나 지나지 않은 줄이 있으면 종료 코드 1 이다.
"""
import argparse
import collections
import fnmatch
import json
import re
import sys
import types
import unittest.mock
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "logrule_cases.hex"
GROUPS = ("log_headers", "collect", "entries_text", "skeleton", "prepare", "dirty_ack", "verify_line", "verify_state",
          "verify_entry", "flatten", "dirty_paths", "ack_note", "shipping", "window", "section", "infer", "task_infer",
          "dash_parse", "dash_render", "dash_upsert", "board", "lint", "clip", "bounded", "git_out", "handoff_header",
          "phase0", "head_relation", "freshness", "split", "errors", "bootstrap", "prompt")
U64_MAX = 2 ** 64 - 1
DATE = "2026-08-09"
VERIFY = "- 검증: 보유 슬롯 없음"

sys.dont_write_bytecode = True
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine.resolve()))
from pm_engine.app import regression  # noqa: E402
from pm_engine.domain import (  # noqa: E402
    bootstrap_rules, dashboard, git_freshness, handoff_text, identity_args, log_entries, session_history,
    session_identity, verify_rules, worktree_records,
)
from pm_engine.infra import lease_store, slot_snapshot  # noqa: E402
from pm_engine.app import bootstrap_history  # noqa: E402
from pm_engine.cli import bootstrap as bootstrap_cli  # noqa: E402
from pm_engine.cli import bootstrap_card, bootstrap_report  # noqa: E402
from pm_engine.infra import python_env  # noqa: E402
from pm_engine.cli import handoff_prompt  # noqa: E402

rows = []
excluded = collections.Counter()


def plain(value):
    if isinstance(value, (tuple, list)):
        return [plain(item) for item in value]
    if isinstance(value, dict):
        return [[plain(key), plain(item)] for key, item in value.items()]
    if value is None or isinstance(value, (str, int, bool)):
        return value
    raise TypeError(f"JSON 으로 적을 수 없는 값: {value!r}")


def outcome(call):
    """`call()` 의 결과(예외는 이름과 글)."""
    try:
        return plain(call())
    except Exception as exc:  # noqa: BLE001 — Python 이 예외로 끝나는 자리를 그대로 적는다
        return {"raise": type(exc).__name__, "text": str(exc)}


# 완료 머리 ID 를 `[[T-…]]` 꼴만 받는 Rust 판 규칙(맨 `T-…` 꼴은 옮기지 않음, D18). 이 묶음들은 그 규칙으로 바꿔 돌린 결과가
# 다르면 다른 동작으로 뺀다.
BRACKET_ONLY_ENTRY_ID = rf"\[\[{handoff_text._TICKET_ID_BODY}\]\]"
D18_GROUPS = ("collect", "entries_text", "skeleton", "prepare")


def case(group, args, call):
    """`call()` 의 결과를 한 줄로 적는다. D18 묶음에서 맨 ID 꼴 완료 머리 때문에 결과가 갈리면 적지 않고 다른 동작으로 센다."""
    result = outcome(call)
    if group in D18_GROUPS:
        with unittest.mock.patch.object(handoff_text, "_TICKET_ENTRY_ID_REF", BRACKET_ONLY_ENTRY_ID):
            if outcome(call) != result:
                deferred.append((group, "D18", lambda: None))
                return
    rows.append((group, plain(args), result))


def skip(group, reason, call):
    """Rust 판이 다르게 가는 입력 — 파이썬으로만 돌리고 수만 센다(추적 밖에서)."""
    deferred.append((group, reason, call))


deferred = []


# ── 입력: log ───────────────────────────────────────────────────────────

def handoff(day, num, task):
    return f"## [2026-08-0{day}] handoff | PM {num}차 (task:{task}) → 다음 PM 세션"


MIXED_SESSION_LOG = (
    "## [2026-08-01] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n\n"
    "## [2026-08-01] complete | T-0001 — alpha 완료 (task:alpha)\n\n- alpha 본문은 수집하지 않는다.\n"
    "## [2026-08-01] complete | T-0002 — 다른 task 완료 (task:beta)\n\n## [2026-08-01] complete | T-0003 — legacy 무태그 완료\n\n"
    "## [2026-08-02] checkpoint | (task:alpha) — compaction\n\n- checkpoint 본문도 수집하지 않는다.\n"
    "## [2026-08-02] checkpoint | (task:beta) — manual\n\n## [2026-08-03] handoff | PM 4차 (task:alpha) → 다음 PM 세션\n\n"
    "## [2026-08-03] complete | T-0004 — 이번 세션 완료 (task:alpha)\n\n## [2026-08-03] complete | T-0005 — beta 완료 (task:beta)\n\n"
    "## [2026-08-04] checkpoint | (task:alpha) — manual\n\n## [2026-08-04] verify | T-0004 — 임의 action 완료 (task:alpha)\n"
)
LOGS = {
    "empty": "",
    "preamble_only": "# Log\n\n> 설명\n",
    "untagged_only": "# Log\n\n## [2026-08-01] feat | T-0001 — 무태그\n## [2026-08-01] checkpoint — manual\n",
    "own_boundary": "\n".join([
        handoff(1, 1, "alpha"), "## [2026-08-02] feat | T-0001 — 경계 앞 (task:alpha)", handoff(2, 2, "alpha"),
        "## [2026-08-03] fix | [[T-0002]] — 이번 완료 (task:alpha)", "## [2026-08-03] checkpoint | (task:alpha) — manual",
        "## [2026-08-03] checkpoint | (task:beta) — manual", "## [2026-08-03] fix | T-0003 — 다른 task (task:beta)",
        "## [2026-08-03] verify | T-PAY-001 — 접두 ID (task:alpha)",
        "## [2026-08-03] <!-- feat/fix/verify/… --> | T-12345 — 미채움 (task:alpha)", "## [2026-08-03] fix | T-0004 — 무태그",
        "## [2026-08-03] fix | T-0005 — 중간 (task:alpha) 꼬리", "## [2026-08-03] fix | T-0006 — 앞 공백 (task:alpha) ",
        "## [2026-08-03] fix | T-0007 —  (task:alpha)", "## [2026-08-03] fix | T-service-a-001 — 긴 접두 (task:alpha)",
        "## [2026-08-03] fix | T-a-1-2 — 꼴 (task:alpha)", "## [2026-08-03] note | 티켓 없는 완료 (task:alpha)", "",
    ]),
    "other_boundary_only": "\n".join([
        "## [2026-08-01] feat | T-0001 — 첫 완료 (task:alpha)", handoff(2, 9, "other"),
        "## [2026-08-03] fix | T-0002 — 두 번째 (task:alpha)", "",
    ]),
    "unresolved_many": "\n".join(f"## [2026-08-01] feat | T-{i:04d} — 항목 {i} (task:alpha)" for i in range(1, 15)) + "\n",
    "crlf": "\r\n".join([handoff(1, 1, "alpha"), "## [2026-08-02] fix | T-0001 — CRLF (task:alpha)", ""]),
    "prefix_task": "\n".join([handoff(1, 1, "alpha2"), "## [2026-08-02] fix | T-0001 — 다른 이름 (task:alpha2)",
                              "## [2026-08-02] fix | T-0002 — 이 이름 (task:alpha)", ""]),
    "malformed_header": "\n".join(["## [2026-8-1] handoff | PM 1차 (task:alpha) → 다음 PM 세션",
                                   "## [2026-08-02] fix | T-0001 — 이후 (task:alpha)", ""]),
    "unicode_digits": "\n".join(["## [٢٠٢٦-٠٨-٠١] handoff | PM ٣차 (task:alpha) → 다음 PM 세션",
                                 "## [2026-08-02] fix | T-٠٠٠١ — 아라비아 숫자 (task:alpha)", ""]),
    "no_final_newline": handoff(1, 1, "alpha") + "\n## [2026-08-02] fix | T-0001 — 끝 줄바꿈 없음 (task:alpha)",
    "cr_only": handoff(1, 1, "alpha") + "\r## [2026-08-02] fix | T-0001 — CR만 (task:alpha)\r",
    "trailing_crs": handoff(1, 1, "alpha") + "\r\r\n## [2026-08-02] fix | T-0001 — CR 둘 (task:alpha)\r\r\n",
    "nested_lines": "\n".join([handoff(1, 1, "alpha"), "", "- 이 세션 기록 entries:",
                               "  - ## [2026-08-01] fix | T-0009 — 중첩 (task:alpha)", "",
                               "## [2026-08-02] fix | T-0010 — 새 (task:alpha)", ""]),
    "mixed_session_log": MIXED_SESSION_LOG,
    "wikilink_finish": "## [2026-08-05] handoff | PM 2차 (task:alpha) → 다음 PM 세션\n\n"
                       "## [2026-08-06] fix | [[T-service-a-001]] — 완료 entry (task:alpha)\n\n- board: 1 → 2\n",
}
# 맨 ID 꼴 완료 머리(`| T-… —`)를 `[[T-…]]` 꼴로 바꾼 글. 맨 꼴 입력은 D18 로 빠지므로 같은 입력의 대괄호 꼴을 따로 둔다.
BARE_ENTRY_ID_RE = re.compile(r"(^|[\r\n])(## \[[^\]\r\n]*\] (?:<!-- feat/fix/verify/… -->|\S+) \| )(T-[^\s\]]+)( — )")


def bracket_ids(text):
    return BARE_ENTRY_ID_RE.sub(r"\1\2[[\3]]\4", text)


def with_bracket_variants(inputs):
    """맨 ID 꼴 머리가 있는 입력마다 대괄호 꼴 사본(`<이름>[[]]`)을 뒤에 더한다."""
    extra = {f"{name}[[]]": bracket_ids(text) for name, text in inputs.items() if bracket_ids(text) != text}
    return {**inputs, **extra}


LOGS = with_bracket_variants(LOGS)
TASKS = ["alpha", "beta", "a.b", "a+b", "[x]", "$y", "a#b", "한글작업", "a|b", "alpha2", "x\\y"]


def run_handoff_text():
    for name, log in LOGS.items():
        case("log_headers", [log], lambda: len(handoff_text._LOG_ENTRY_RE.findall(log)))
        for task in ["alpha", "beta", "alpha2"]:
            case("collect", [log, task], lambda: handoff_text._collect_session_entries(
                log, task, f"task:{task}", boundary_task=task))
            case("entries_text", [log, task], lambda: handoff_text._session_entries_text(
                *handoff_text._collect_session_entries(log, task, f"task:{task}", boundary_task=task)))
    for task in TASKS:
        for log in [handoff(1, 1, task) + f"\n## [2026-08-02] fix | {ticket} — 특수 (task:{task})\n"
                    for ticket in ["T-0001", "[[T-0001]]"]]:
            case("collect", [log, task], lambda: handoff_text._collect_session_entries(
                log, task, f"task:{task}", boundary_task=task))
    for name, log in LOGS.items():
        for note in [None, "", "사유 (미커밋 2건 — `--ack-dirty` override)."]:
            case("skeleton", [7, DATE, log, "alpha", note, VERIFY], lambda: handoff_text.build_handoff_log_skeleton(
                7, date=DATE, session="task:alpha", log_text=log, task="alpha", dirty_ack_note=note, verify_line=VERIFY))
    for num, task in [(1, "beta"), (123, "한글작업")]:
        case("skeleton", [num, "2026-06-14", "", task, None, "- 검증: 바뀐 슬롯 없음"], lambda: handoff_text.build_handoff_log_skeleton(
            num, date="2026-06-14", session=f"task:{task}", log_text="", task=task, verify_line="- 검증: 바뀐 슬롯 없음"))
    base = handoff_text.build_handoff_log_skeleton(3, date="2026-08-05", session="task:alpha", log_text="", task="alpha",
                                                   verify_line="- 검증: 바뀐 슬롯 없음")
    preps = {
        "empty": "",
        "own_same": "# Log\n\n" + base + "\n## [2026-08-06] fix | T-0001 — 뒤 완료 (task:alpha)\n",
        "own_same_last": "# Log\n\n" + base,
        "own_other_num": "# Log\n\n" + base.replace("PM 3차", "PM 2차"),
        "other_task_same": "# Log\n\n" + base.replace("task:alpha", "task:beta"),
        "two_blocks": "# Log\n\n" + base.replace("- 메타 학습", "- 이 세션 기록 entries: 둘째\n- 메타 학습"),
        "no_block": "# Log\n\n" + base.replace("- 이 세션 기록 entries:", "- 기록:"),
        "crlf": ("# Log\n\n" + base).replace("\n", "\r\n"),
        "crlf_then_entry": ("# Log\n\n" + base).replace("\n", "\r\n") + "## [2026-08-06] fix | T-0003 — 뒤 (task:alpha)\r\n",
        "malformed_candidate": "# Log\n\n## [2026-8-5] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n\n- x\n",
        "trailing_space": "# Log\n\n" + base.replace("→ 다음 PM 세션", "→ 다음 PM 세션  ", 1),
        "with_ack": "# Log\n\n" + base.replace("- 회귀/incident", "- incident (dirty-tree ack): 옛 사유\n- 회귀/incident"),
        "no_incident": "# Log\n\n" + base.split("- 회귀/incident")[0],
        "nested_existing": "# Log\n\n" + base.replace(" (이 세션 기록 entry 없음)",
                                                    "\n  - ## [2026-08-04] fix | T-0001 — 옛 (task:alpha)")
                           + "\n## [2026-08-06] fix | T-0002 — 새 (task:alpha)\n",
        "two_own_heads": "# Log\n\n" + base + "\n" + base.replace("PM 3차", "PM 4차"),
        "huge_num_head": "# Log\n\n" + base.replace("PM 3차", "PM 99999999999999999999999차"),
        "blank_lines_after_head": "# Log\n\n" + base.replace("세션\n\n", "세션\n \n\n", 1),
    }
    preps = with_bracket_variants(preps)
    for name, log in preps.items():
        for note in [None, "", "새 사유"]:
            for num in [3, 4]:
                case("prepare", [log, num, DATE, "alpha", note, "- 검증: work/a_1 정하지 않음"],
                     lambda: handoff_text._prepare_handoff_log_change(
                         log, session_num=num, date=DATE, session="task:alpha", task="alpha", dirty_ack_note=note,
                         verify_line="- 검증: work/a_1 정하지 않음"))
    entries = [("## h\n- pending user intent: x\n- 회귀/incident: 없음\n", "\n"), ("## h\n- 메모", "\n"),
               ("## h\r\n- incident (dirty-tree ack): 옛\r\n- 회귀/incident: 없음\r\n", "\r\n"), ("   \n", "\n"), ("", "\n"),
               ("## h\n- incident (dirty-tree ack): a\n- incident (dirty-tree ack): b\n", "\n"), ("## h\r", "\n"),
               ("## h\n- 검증: 옛\r\n- 회귀/incident: x\n", "\r\n"), ("## h\n- 검증: a\rb\n", "\n"),
               ("## h\n  - 회귀/incident: 들여 씀\n", "\n")]
    for text, newline in entries:
        case("dirty_ack", [text, "사유", newline], lambda: handoff_text.upsert_dirty_ack_line(text, "사유", newline))
        case("verify_line", [text, "- 검증: x", newline], lambda: handoff_text.upsert_verify_line(text, "- 검증: x", newline))
    for items, note in [([], "보유 슬롯 없음"), ([("work/a_1", "정하지 않음")], "x"),
                        ([("work/a_1", "정하지 않음"), ("work/b_1", "없음 (출처: 슬롯)")], "x")]:
        case("verify_entry", [items, note], lambda: handoff_text.verify_entry_line(items, note))
    resolved = verify_rules.Resolved
    record = regression.SlotRecord
    for value, layer, state, rc, reason, head in [
        (None, None, None, None, None, None), ("none", "repo", None, None, None, None),
        ("none", "slot", "green", 0, None, "0123456789"), ("command: make check", "slot", "green", 0, None, "0123456789"),
        ("command: make check", "repo", "red", 2, None, "abcdef0123"), ("command: make check", "slot", "red", "2", None, "abc"),
        ("command: make check", "slot", "red", 1, None, "가나다라마바사아자차"),
        ("command: make check", "slot", "stale", 0, "검증 명령이 바뀌었다", "x"),
        ("command: make check", "slot", "stale", None, "기록 head 없음", None),
        ("command: make check", "slot", "missing", None, None, None),
    ]:
        parsed = verify_rules.parse(value, layer=layer) if value else None
        case("verify_state", [value, layer, state, rc, reason, head], lambda: handoff_text.verify_state_text(
            resolved(parsed, layer), record(state, rc, reason, head) if state else None))
    for reason in ["한 줄", "앞\n## [x] handoff", "CR\r\n뒤", "탭\t과   공백", " 앞뒤 ", "", "　전각 줄", "a\x1cb\u2028c\x85d"]:
        case("flatten", [reason], lambda: handoff_text.flatten_ack_reason(reason))
    for paths in [[], ["b.md", "a.md"], [f"f{i:03d}.md" for i in range(25)], [f"f{i:03d}.md" for i in range(20)],
                  [f"f{i:03d}.md" for i in range(21)], ["B", "a", "가", "Z", "a"]]:
        case("dirty_paths", [paths], lambda: handoff_text._format_dirty_paths(paths))
    for reason, count, auto in [("사유", 2, False), ("", 3, True), ("a\nb", 1, False), ("  ", 0, False)]:
        case("ack_note", [reason, count, auto], lambda: handoff_text.build_dirty_ack_note(reason, count, auto=auto))
    shipping = [".project_manager/tools/board.py", ".project_manager/tools/pm_engine/domain/x.py", ".project_manager/toolsx",
                "templates/claude_code/x.md", "templates", ".claude/agents/a.md", ".opencode/x", "docs/claude.md",
                "templates/x/claude.md", "engine.manifest", "sub/engine.manifest", "pm-config.sh", "pm-x.cmd", "xpm-x.sh",
                "requirements.txt", "requirements-dev.txt", "requirements/x.txt", ".project_manager/wiki/pm_role.md",
                ".project_manager/wiki/pm_playbook.md", ".project_manager/wiki/pm_principles.md",
                ".project_manager/wiki/_template/a.md", ".project_manager/wiki/domain/x/y.md",
                ".project_manager/wiki/tickets/_template.md", ".project_manager/wiki/raw/spikes/_template.md",
                ".project_manager/wiki/pm_state.template.md", ".gitattributes", "sub/.gitattributes",
                ".project_manager/.gitignore", "some/nested/dir/.gitignore", "tests/fixtures/_template.md",
                "tests/fixtures/foo.template.md", ".project_manager/wiki/decisions/foo.template.md",
                ".github/workflows/regression.yml", "crates/pm-core/src/lib.rs", "", "한글/경로.md", "templates/한글.md"]
    # `fnmatch.fnmatch` 는 Windows 에서 경로와 글롭을 둘 다 소문자로 접는다(글롭 `CLAUDE.md` 가 `docs/claude.md` 에 맞음). 자료는
    # POSIX 규칙(`Os::Other`)이어야 하므로 이 묶음 동안만 `handoff_text` 의 fnmatch 를 대소문자 구분 판정으로 바꾼다(Linux 에서는 같은 함수다).
    posix_fnmatch = types.SimpleNamespace(fnmatch=fnmatch.fnmatchcase)
    for path in shipping:
        if path != path.lower() or "\\" in path:
            sys.exit(f"출하 입력은 소문자와 `/` 만 쓴다(OS 마다 fnmatch 규칙이 다르다): {path!r}")
        with unittest.mock.patch.object(handoff_text, "fnmatch", posix_fnmatch):
            case("shipping", [path], lambda: handoff_text._path_is_shipping(path))


# ── 입력: pm_state ──────────────────────────────────────────────────────

def state(*entries, pointer="", marker_line="## 세션 식별 (현재까지 사용된 이름)", trailing=True, empty_marker=False):
    body = "".join(f"  - **{n}차** (2026-06-0{n % 9} · 요약{n}): 요약{n}.\n" for n in entries)
    if empty_marker:
        body = identity_args.TASK_PM_STATE_EMPTY_MARKER + "\n" + body
    text = "# PM State\n\n" + marker_line + "\n\n최근 N 차 (sliding window, 기본 3 차):\n" + body + pointer
    if trailing:
        text += "\n## 진행 중인 의사결정\n\n- 내용\n"
    return text


P13 = "  - 이전 차 (PM 1차~3차) = `log/current.md` handoff entry 단일 진실.\n"
ADOPTER_PM_STATE = (
    "---\ntitle: PM State\n---\n\n# PM State — sample_dev\n\n## 현재 세션 요약\n\n이번 세션 작업 내용.\n\n"
    "##  세션 식별  (지금까지 쓴 PM 이름)\n\n최근 N 차 (sliding window, 기본 3 차):\n"
    "  - **7차** (2026-07-01 · 결제 파이프라인): 결제 파이프라인 정리.\n  - **8차** (2026-07-03 · 리팩터): 리팩터 작업.\n"
    "  - **9차** (2026-07-05 · 버그픽스): 버그픽스 작업.\n"
    "  - 이전 차 (PM 4차~6차) = `log/current.md` handoff entry 단일 진실.\n\n## 진행 중인 의사결정\n\n표 내용.\n"
)
STATES = {
    "marker": state(empty_marker=True), "one": state(1), "two": state(1, 2), "three_ptr": state(4, 5, 6, pointer=P13),
    "three_noptr": state(4, 5, 6), "three_noptr_eof": state(4, 5, 6, trailing=False),
    "three_single_ptr": state(4, 5, 6, pointer="  - 이전 차 (PM 3차) = `x` 단일.\n"),
    "unordered": state(6, 4, 5, pointer=P13), "no_section": "# PM\n\n## 다른 절\n", "no_entries": state(pointer=P13),
    "variant_marker": state(4, 5, 6, pointer=P13, marker_line="##  세션식별 （현재까지）"),
    "variant_spaces": state(4, 5, 6, pointer=P13, marker_line="##  세션  식별  (현재까지 사용된 이름)"),
    "variant_trailing": state(4, 5, 6, pointer=P13, marker_line="## 세션 식별 (현재까지 사용된 이름)   "),
    "no_trailing": state(4, 5, 6, pointer=P13, trailing=False), "crlf": state(1, 2).replace("\n", "\r\n"),
    "h3_after": state(1, 2) + "### 하위\n", "h3_title_first": "# P\n\n### 세션 식별 메모\n\n  - **9차** x\n\n" + state(1, 2),
    "desc_first": "# P\n\n## 세션 식별 규칙\n\n설명.\n\n" + state(1, 2), "desc_only": "## 세션 식별 규칙\n\n설명.\n\n## 딴 절\n",
    "four_entries": state(3, 4, 5, 6, pointer=P13), "ptr_dollar": state(4, 5, 6, pointer="  - 이전 차 (PM $1x) = `x` 진실.\n"),
    "ptr_two_parens": state(4, 5, 6, pointer="  - 이전 차 (PM 1차~3차) = `x (PM y)` 진실.\n"),
    "ptr_unicode_digits": state(4, 5, 6, pointer="  - 이전 차 (PM ١차~٣차) = `x` 진실.\n"),
    "marker_and_entry": state(2, empty_marker=True), "same_numbers": state(5, 5, 6, pointer=P13),
    "adopter_shape": ADOPTER_PM_STATE, "bare_hash": "##\n\n세션 식별\n\n## 세션식별\n  - **2차** x\n",
    "two_sections": state(1) + "\n## 세션 식별 (둘째)\n\n  - **8차** x\n",
}
EXCLUDED_STATES = {
    "D12_legacy_pointer_two": state(1, pointer="  - 이전 차 (PM 1차~1차) = `log/current.md` handoff entry 단일 진실.\n"),
    "D1_ptr_backslash": state(4, 5, 6, pointer="  - 이전 차 (PM a\\n) = `x` 진실.\n"),
    "D1_ptr_windows_path": state(4, 5, 6, pointer="  - 이전 차 (PM C:\\dir) = `x` 진실.\n"),
    "D2_huge_entry": state(184467440737095516150, 5, 6, pointer=P13),
}
WINDOW_NUMBERS = [1, 2, 3, 6, 7]


def window_difference(text, num):
    """Rust 판이 다르게 가는 window 입력이면 그 번호(D1·D2·D12), 아니면 None."""
    found = session_history._extract_session_section(text)
    if found is None:
        return None
    section = found[0]
    numbers = [int(m.group(1).replace("차", "")) for m in session_history._PM_SESSION_MARKER_RE.finditer(section)]
    if any(n > U64_MAX for n in numbers):
        return "D2"
    if not numbers or num in numbers:
        return None
    pointer = re.search(r"^  - 이전 차 \(PM (.+?)\) = `.+?`[^\n]*$", section, re.MULTILINE)
    if len(numbers) < handoff_text.SLIDING_WINDOW_SIZE:
        legacy = pointer and re.fullmatch(r"(\d+)차~(\d+)차", pointer.group(1))
        return "D12" if legacy and int(legacy.group(2)) >= min(numbers + [num]) else None
    return "D1" if pointer and "\\" in pointer.group(1) else None


def char_section(found):
    return None if found is None else list(found)


def run_session_window():
    for name, text in STATES.items():
        case("section", [text], lambda: char_section(session_history._extract_session_section(text)))
        case("infer", [text], lambda: session_history.infer_next_session_num(text))
        for num in WINDOW_NUMBERS:
            difference = window_difference(text, num)
            call = (lambda t=text, n=num: handoff_text.update_session_window(t, n, DATE, "요약"))
            if difference:
                skip("window", difference, call)
            else:
                case("window", [text, num, DATE, "요약"], call)
    for text, num in [(state(1, 2), 3), (state(1, 2, 3), 4)]:
        case("window", [text, num, DATE, "한 줄\n둘"], lambda: handoff_text.update_session_window(text, num, DATE, "한 줄\n둘"))
    for name, text in EXCLUDED_STATES.items():
        for num in WINDOW_NUMBERS:
            difference = window_difference(text, num)
            call = (lambda t=text, n=num: handoff_text.update_session_window(t, n, DATE, "요약"))
            if difference:
                skip("window", difference, call)
            else:
                case("window", [text, num, DATE, "요약"], call)
        if name.startswith("D2"):
            skip("infer", "D2", lambda t=text: session_history.infer_next_session_num(t))
    logs = ["", "## [2026-08-07] handoff | PM 3차 (task:job1) → 다음 PM 세션\n",
            "## [2026-08-07] handoff | PM 3차 (task:job1) → 다음 PM 세션\n## [2026-08-08] handoff | PM 5차 (task:job1) → 다음 PM 세션\n",
            "## [2026-08-07] handoff | PM 9차 (task:other) → 다음 PM 세션\n",
            "## [2026-08-07]  handoff|PM  4차  (task:job1)\n", "## [2026-08-07] handoff | PM 4차 (task:job1 ) → x\n",
            "## [2026-08-07] handoff | PM ٧차 (task:job1) → x\n", "## [2026-08-07] handoff | PM 2차\n(task:job1) → x\n"]
    for st in [None, "# x\n", state(1), state(empty_marker=True), state(4, 5, 6, pointer=P13)]:
        for log in logs + [None]:
            for released in [False, True]:
                case("task_infer", [st, log, "job1", released], lambda: session_history.infer_next_task_session_num(
                    st, log, "job1", task_released=released))
    for released in [False, True]:
        huge = "## [2026-08-07] handoff | PM 99999999999999999999999차 (task:job1) → x\n"
        skip("task_infer", "D2", lambda r=released: session_history.infer_next_task_session_num(None, huge, "job1",
                                                                                              task_released=r))


# ── 입력: 대시보드 ──────────────────────────────────────────────────────

def run_dashboard():
    docs = {"empty": "", "blank": "\n\n", "header_only": "# slot 대시보드\n",
            "two": "# h\n\n## alpha\n\n- 차수: PM 1차\n\n## beta\n\n- 차수: PM 2차\n",
            "trail_space": "## alpha  \t\n\nbody\n", "prefix": "## alpha_1\n\nA\n\n## alpha_10\n\nB\n",
            "no_trailing_nl": "## alpha\n\n- x", "crlf": "## alpha\r\n\r\nbody\r\n", "h3": "## a\n### sub\n## b\n",
            "hash_key": "## a b\n\nx\n", "heading_only": "##   \n", "deep": "### only h3\n", "dotted": "## axb\n\nkeep\n",
            "many_blank": "## alpha\n\nold\n\n\n\n## beta\n\nkeep\n", "trailing_blank": "# h\n\n## beta\n\nx\n\n\n"}
    for name, text in docs.items():
        case("dash_parse", [text], lambda: dashboard.parse_dashboard_sections(text))
    summaries = ["요약", "line1\n## inj\nline2", "x" * 500, "  앞뒤  ", "가" * 199 + " " + "나", "a\r\nb c", "x" * 199 + "  y",
                 "", "가" * 200, "가" * 201, "a\u2028b\x1cc", "\t탭\t"]
    for summary in summaries:
        case("dash_render", ["alpha", 52, summary, [], DATE], lambda: dashboard.render_dashboard_section(
            "alpha", session_num=52, session_summary=summary, claimed_tickets=[], date=DATE))
    for key, claimed in [("alpha", []), ("alpha", ["T-0260", "T-0251"]), ("a#b", ["T-1"]), ("evil\n## injected", []),
                         ("  sp  ", []), ("a　b", []), ("###", []), ("alpha", [f"T-{i:04d}" for i in range(40)]),
                         ("alpha", ["T-1\n## x", " T-2 "])]:
        case("dash_render", [key, 3, "s", claimed, DATE], lambda: dashboard.render_dashboard_section(
            key, session_num=3, session_summary="s", claimed_tickets=claimed, date=DATE))
    for name, text in docs.items():
        for key in ["alpha", "beta", "a#b", "alpha_1", "a.b", "a b"]:
            section = dashboard.render_dashboard_section(key, session_num=3, session_summary="s", date=DATE)
            case("dash_upsert", [text, key, section], lambda: dashboard.upsert_dashboard_section(text, key, section))
    case("dash_upsert", ["## alpha\nx\n", "alpha", "## alpha\n\nno nl"], lambda: dashboard.upsert_dashboard_section(
        "## alpha\nx\n", "alpha", "## alpha\n\nno nl"))


# ── 입력: 부트스트랩 출력 해석 ──────────────────────────────────────────

BOARD = ("  [open   ] T-0010  첫 티켓  -  t\n  [open   ] T-0026  둘째  -  t\n  [claimed] T-0011  c  pm  t\n"
         "  [blocked] T-0012  b  -  t\n  [done   ] T-0001  d  pm  t\n  [done   ] T-0002  e  pm  t\n")


def builder(selected):
    lines = [f"[경고] 머리 {len(selected)}", *selected]
    if len(selected) < bootstrap_rules._LINT_REPRESENTATIVE_LIMIT + 2:
        lines.append(f"  … 나머지 {5 - len(selected)}건 생략")
    lines.append("전체 진단(opt-in)")
    return lines


def run_bootstrap_rules():
    outs = ["", BOARD, "  [archived] T-0099  옛  pm  old\n  [open   ] T-0100  새  -  new\n",
            "  [open   ] T-PAY-001  p  -  t\n  [open   ] T-service-a-001 s\n  [open   ] T-0164x  붙음\n  [open   ] T-1-\n",
            "[open   ] T-0001  앞 공백 없음\n", "\t[open] T-0002\r\n  [OPEN   ] T-0003\n", "  [open   ]   T-0004   [done   ] T-5\n",
            "  [ open ] T-0006\n", "x\u2028  [done] T-7\x0b  [open] T-8\x85  [claimed] T-9", "  [open] T-가-1\n",
            "  [open] T-P0-001 x\n  [open] T-123-001\n  [discarded] T-3\n"]
    for out in outs:
        case("board", [out], lambda: [bootstrap_rules.parse_board_counts(out), bootstrap_rules.parse_open_tickets(out)])
    lints = ["", "✓ no lint issues\n", "  ✓  no lint issues  \n", "⚠️  3 lint issue(s) (1 blocking 차단):\n  ✗ [k] a\n    [w] b\n",
             "custom heading\n  ✗ [blocking-kind] T-0001: one\n    [advisory-kind] T-0002: two\n",
             "Traceback (most recent call last):\nRuntimeError: hook boom\n", "⚠️ 12 lint issue(s) (0 blocking 차단):",
             "⚠️  ٣ lint issue(s) (١ blocking 차단):\n", "✗[x] y\n", "  [x] y\n[z] q\n", "✓ no lint issues\n  ✗ [x] y\n",
             "⚠️ 1 lint issue(s) (1 blocking 차단): 꼬리\n  [w] b\n", "  ✗ [a] x\u2028  ✗ [b] y\r  [c] z"]
    for out in lints:
        case("lint", [out], lambda: [bootstrap_rules.parse_lint_counts(out), bootstrap_rules._lint_issue_lines(out),
                                     [bool(bootstrap_rules._LINT_BLOCKING_LINE.match(line))
                                      for line in bootstrap_rules._lint_issue_lines(out)]])
    skip("lint", "D2", lambda: bootstrap_rules.parse_lint_counts("⚠️ 99999999999999999999999 lint issue(s) (1 blocking 차단):\n"))
    for text, limit in [("abc", 3), ("abc", 2), ("가나다", 6), ("가나다", 5), ("가나다", 3), ("가나다", 2), ("x" * 400, 384),
                        ("가" * 200, 384), ("", 0), ("a", 0), ("😀😀", 5), ("😀😀", 7), ("ab가", 2), ("ab가", 4)]:
        case("clip", [text, limit], lambda: bootstrap_rules._clip_utf8(text, limit))
    for cands in [[], ["  ✗ [a] 짧은 줄"], ["  ✗ [a] " + "가" * 300] * 3, ["  ✗ [a] " + "x" * 1000] * 8,
                  [f"  ✗ [a] {i:02d}" + "y" * 290 for i in range(10)]]:
        case("bounded", [cands], lambda: bootstrap_rules._bounded_warning_with_details(cands, builder))
    for out in ["", "abc1234 first commit\ndef5678 두 번째 — 한글\n", "deadbee\n", "  \n x y  z \n", "a\tb c\n", "a b c\n",
                " M a\r\n\x0b\n", "　x　\u2028y z", "main\n", "   \n"]:
        case("git_out", [out], lambda: [bootstrap_rules.parse_git_log(out), bootstrap_rules.parse_git_branch(out),
                                        bootstrap_rules.parse_git_status(out)])
    headers = ["## [2026-07-10] handoff | PM 7차 (task:mytask) → 다음 PM 세션",
               "## [2026-07-10]  handoff|PM  7차(task:한글작업) 꼬리", "## [2026-07-10] handoff | PM 7차 (my_app_1) → 다음 PM 세션",
               "## [2026-07-10] handoff | PM 7차 → 다음 PM 세션", "## [2026-07-10] handoff | PM 7차 (task:mytask ) → x",
               "## [2026-07-10] handoff | PM 7차 (아침 대화) → 다음 PM 세션", "## [2026-07-10] complete | T-1 — x (task:mytask)",
               "x\n## [2026-07-10] handoff | PM 3차 (task:a) → y\n## [2026-07-11] handoff | PM 4차 (task:b) → y\n",
               "## [2026-07-10] handoff | PM 7차 (my_app_1) (task:mytask) → x", "## [2026-07-10] handoff | PM 7차 (task: ) → x",
               "## [2026-07-10] handoff | PM 7차\n(task:a) → x\n", "## [٢٠٢٦-٠٧-١٠] handoff | PM ٧차 (task:a) → x"]

    def owned(text, task):
        # 슬롯 태그 갈래(`<repo>_<N>`)는 옮기지 않는다: Rust 는 그 머리를 태그 없음으로 읽는다(소유 판정은 둘 다 거짓, 설계 8장).
        out = []
        for match in bootstrap_rules._LOG_HANDOFF_HEADER_RE.finditer(text):
            tag = match.group("session")
            tag = tag if tag is not None and tag.startswith(handoff_text._TASK_TAG_PREFIX) else None
            out.append([match.group("line"), match.group("num"), tag,
                        bootstrap_rules._handoff_entry_owned(match, f"task:{task}", False)])
        return out
    for header in headers:
        for task in ["mytask", "한글작업", "a"]:
            case("handoff_header", [header, task], lambda: owned(header, task))
    compare = worktree_records.GitCompareResult
    for recorded, live, branch_match in [("a1", "a2", False), ("a1", "a1", True), (None, None, False), (None, "a", False),
                                         (5, "a", False), (["x"], "a", False), (True, None, False), ("한글", None, False)]:
        result = compare("work/a_1", unrecorded=False, recorded={"branch": recorded, "head": "x"},
                         live={"branch": live, "head": "y"}, branch_match=branch_match, head_relation="diverged",
                         submodule_drift=[])
        case("phase0", ["reason", recorded, live, branch_match], lambda: bootstrap_rules._phase0_diverge_reason(result))


class AncestorRunner:
    """`merge-base --is-ancestor` 만 답하는 가짜 실행기(부른 인자를 적는다)."""

    def __init__(self, answer):
        self.answer = answer
        self.calls = []

    def __call__(self, args):
        assert args[:2] == ["merge-base", "--is-ancestor"], args
        self.calls.append(args[2:])
        return (0 if self.answer else 1), ""


def run_head_relation():
    heads = [None, "", "aaa", "bbb"]
    for recorded_branch, live_branch in [("a1", "a1"), ("a1", "a2"), (None, None), (None, "a1"), (5, 5)]:
        for recorded_head in heads:
            for live_head in heads:
                for answer in [True, False]:
                    runner = AncestorRunner(answer)

                    def relation(rb=recorded_branch, rh=recorded_head, lb=live_branch, lh=live_head, r=runner):
                        return [slot_snapshot._head_relation(rb, rh, lb, lh, git_runner=r), r.calls]
                    case("head_relation", ["relation", recorded_branch, recorded_head, live_branch, live_head, answer], relation)
    compare = worktree_records.GitCompareResult
    for unrecorded, branch_match, relation in [(True, False, "unknown"), (False, True, "match"), (False, False, "match"),
                                               (False, True, "diverged"), (False, True, "descendant"),
                                               (False, True, "unknown"), (True, True, "diverged")]:
        result = compare("s", unrecorded=unrecorded, recorded=None if unrecorded else {}, live={}, branch_match=branch_match,
                         head_relation=relation, submodule_drift=[])
        case("head_relation", ["fail_loud", unrecorded, branch_match, relation], lambda: result.fail_loud)


def run_freshness_logs_errors():
    for fetched in [True, False]:
        for detached in [True, False]:
            for dirty in [None, False, True]:
                for ahead in [None, 0, 2]:
                    for behind in [None, 0, 3]:
                        case("freshness", [fetched, detached, dirty, ahead, behind], lambda: git_freshness.freshness_decision(
                            fetched=fetched, detached=detached, dirty=dirty, ahead=ahead, behind=behind))
    texts = ["", "# Log\n", "# Log\n\n## [2026-06-10] a | x\nbody\n", "## [2026-06-10] a\n## [2026-06-11] b\n",
             "## [2026-06-10] a\r\nbody\r\n## [2026-06-11] b\r\n", "## [2026-6-10] x\n", " ## [2026-06-10] x\n",
             "## [2026-06-10]x\n## [2026-06-11]", "## [٢٠٢٦-٠٦-١٠] x\n", "a\r## [2026-06-10] x\n", "a ## [2026-06-10] x\n",
             "# Project Log\n\n> append-only 설명.\n\n## [2026-06-10] ticket | T-0001 첫 작업\n본문 A\n\n"
             "## [2026-06-12] handoff | PM 인계 — 한글\n본문 B\n\n## [2026-06-14] lint | board lint clean\n본문 C\n"]
    for text in texts:
        case("split", [text], lambda: log_entries.split_entries(text))
    elsewhere = worktree_records.TaskActiveElsewhere
    for name, started in [("job", ""), ("job", "2026-08-09T00:00:00+00:00"), ("한글", "t"), ("it's", "")]:
        case("errors", ["TaskActiveElsewhere", name, started],
             lambda: [type(elsewhere(name, started)).__name__, str(elsewhere(name, started))])
    error = handoff_text.DirtyAckStampError("기존 handoff entry 가 비어 ack 사유를 기록할 자리가 없다")
    case("errors", ["DirtyAckStampError"], lambda: [type(error).__name__, str(error)])
    for constant in ["IDENTITY_SOURCE_CWD_LEASE", "IDENTITY_SOURCE_SINGLE_ACTIVE_TASK", "IDENTITY_SOURCE_UNRESOLVED"]:
        case("errors", ["IdentitySource", constant], lambda: getattr(session_identity, constant))
    for reason in ["", "slot_a_1"]:
        case("errors", ["force_note", reason], lambda: handoff_text.FORCE_HANDOFF_ENTRY_NOTE.format(slots=reason))


# ── 입력: 부트스트랩 글 (T-1140 설계 19장 N00) ─────────────────────────────

# Rust 판의 명령 표기(설계 12.3절·D14). Python 글의 이 꼴만 바꿔 적는다.
PYTHON_BOARD_TOOL = "python3 .project_manager/tools/board.py"
RUST_BOARD_TOOL = "pm board"
ENVIRONMENT_PYTHON_RE = re.compile(r" · python=[^·]*? · ")


def rust_notation(text):
    return text.replace(PYTHON_BOARD_TOOL, RUST_BOARD_TOOL) if isinstance(text, str) else text


def run_bootstrap_texts():
    lints = ["✓ no lint issues\n", "대상 저장소: h (PM 홈)\n✓ no lint issues\n", "  ✓  no lint issues  \n",
             "⚠️  3 lint issue(s) (1 blocking 차단):\n  ✗ [k] a\n    [w] b\n    [w] c\n",
             "⚠️  2 lint issue(s):\n    [thin] T-1: x\n    [w] y\n", "custom heading\n  ✗ [blocking-kind] T-0001: one\n",
             "⚠️ 12 lint issue(s) (0 blocking 차단):", "⚠️  ٣ lint issue(s) (١ blocking 차단):\n  ✗ [a] x\r\n",
             "✓ no lint issues\n  ✗ [x] y\n", "⚠️  9 lint issue(s) (9 blocking 차단):\n" + "".join(
                 f"  ✗ [k{i}] " + "가" * 150 + "\n" for i in range(9)),
             "⚠️  4 lint issue(s) (2 blocking 차단):\n    [w] 권고 먼저\n  ✗ [b] 차단 하나\n    [w] 권고 둘\n  ✗ [b] 차단 둘\n",
             # Python 시험 `test_pm_bootstrap_parsers.py` 의 입력(parse_lint_result_*·blocking_lint_warning_*).
             "✓ no lint issues", "  [missing-depends] T-0001: depends_on 누락\n  [thin-ticket] T-0002: thin ticket\n"
             "  [dangling-wikilink] T-0003: wikilink 깨짐\n",
             "⚠️  3 lint issue(s) (1 blocking 차단):\n    [unstable-ref-advice] T-0001: 슬러그 참조 권고\n"
             "    [status-done-accum] T-0002: status drift\n  ✗ [dangling-wikilink] T-0003: 깨진 링크\n",
             "대상 저장소: /home/user/no lint issues/repo (worktree)\n\u26a0\ufe0f  3 lint issue(s):\n  [render-leak] a.md: x\n"
             "  [render-leak] b.md: y\n  [render-leak] c.md: z\n",
             "⚠️  2 lint issue(s) (0 blocking 차단):\n    [unstable-ref-advice] T-0001: 슬러그 참조 권고\n"
             "    [status-done-accum] T-0002: status drift\n",
             "\n".join(["⚠️  249 lint issue(s) (93 blocking 차단):",
                        *(f"  ✗ [blocking-kind] T-{idx:04d}: blocking detail {idx}" for idx in range(93)),
                        *(f"    [advisory-kind] T-{idx:04d}: advisory detail {idx}" for idx in range(93, 249))]) + "\n",
             f"⚠️  1 lint issue(s) (1 blocking 차단):\n  ✗ [hook] T-0001: {'가' * 2000}\n"]
    for out in lints:
        case("bootstrap", ["lint_result", out], lambda: bootstrap_report.parse_lint_result(out))
        case("bootstrap", ["blocking", out], lambda: rust_notation(bootstrap_report.format_blocking_lint_warning(out)))
    for out in ["", "Traceback (most recent call last):\nRuntimeError: hook boom\n", "  \n"]:
        # 해석할 수 없는 lint 출력: Python 은 `clean`·`check error` 꼴로 계속하고 Rust 는 엔진 오류다(D8).
        skip("bootstrap", "D8", lambda: [bootstrap_report.parse_lint_result(out), bootstrap_report.format_blocking_lint_warning(out)])
    for num in [None, 1, 3, 52, "?"]:
        case("bootstrap", ["session_label", num], lambda: bootstrap_report._format_session_label({"session_num": num}))
    case("bootstrap", ["session_label", None], lambda: bootstrap_report._format_session_label(None))
    for num, stale, state in [(4, True, 2), (4, False, 2), (3, True, None), (None, True, 1), (13, True, 1)]:
        case("bootstrap", ["stale", num, stale, state], lambda: bootstrap_report._format_stale_warning(
            {"session_num": num, "session_stale": stale, "state_session_num": state}))
    for counts in [[["open", 2], ["claimed", 1], ["blocked", 0], ["done", 5], ["discarded", 0]],
                   [["done", 0]], [["open", 1]], [["claimed", 3], ["open", 0]], []]:
        for scope in ["task t1", "mine", "task 한글"]:
            case("bootstrap", ["counts", counts, scope], lambda: bootstrap_report._format_board_counts_line(
                dict(counts), scope))
    for head, dirty, ahead, behind in [("abc1234", False, 0, 0), ("abc1234", True, 1, 2), ("d", False, None, None),
                                       ("d", True, 3, None), ("d", False, None, 4)]:
        case("bootstrap", ["board_git", head, dirty, ahead, behind], lambda: bootstrap_report._format_board_git_freshness(
            {"head": head, "dirty": dirty, "ahead": ahead, "behind": behind}))
    logs = ["", "# log\n", "# log\n\n## [2026-07-18] handoff | PM 3차 (task:job1) → 다음 PM 세션\n- 남은작업: x\n",
            "## [2026-07-12] handoff | PM 7차 → 다음\n- a\n\n## [2026-07-13] handoff | PM 5차 (project_manager_1) → 다음\n- b\n",
            "## [2026-07-12] handoff | PM 2차 (task:job1) → 다음\n- 첫\n\n## [2026-07-13] complete | T-1 — 끝 (task:job1)\n- c\n"
            "\n## [2026-07-14] handoff | PM 3차 (task:other) → 다음\n- 남\n",
            "## [2026-07-12] handoff | PM 2차 (task:job1) → 다음\r\n- crlf\r\n", "## [2026-07-12]  handoff  |  제목 꼬리  \n",
            "## [2026-07-12] handoff | PM 2차 (task:job1) → 다음\n- 끝 줄바꿈 없음",
            "## [2026-07-12] handoff | PM 1차 (task:job1) → a\n- 하나\n\n## [2026-07-15] handoff | PM 2차 (task:job1) → b\n- 둘\n\n",
            "## [2026-07-10] handoff|PM 7차 (task:job1) 꼬리\n- 머리 꼴이 log 항목 꼴이 아님\n",
            # Python 시험의 입력(parse_log_last_entry_*·last_handoff_header_line_*·extract_slot_handoff_entry_*).
            "# Project Log\n\n## [2026-06-13] ticket | T-0010 lite 어댑터\n본문1\n\n## [2026-06-14] handoff | PM 7차 인계 — 다음 우선순위\n본문2\n",
            "# Project Log\n\n> 설명만 있고 entry 없음\n", "## [2026-06-14] handoff PM 인계 (pipe 없음)\n본문\n",
            "# Project Log\n\n## [2026-06-14] note | 진행 메모\n- 인계 사항 A\n- 인계 사항 B\n",
            "# Project Log\n\n## [2026-07-01] complete | T-0100 뭔가 완료\n- 본문.\n\n## [2026-07-02] handoff | PM 47차 (task:job1) → 다음 PM 세션\n- 인계.\n"
            "\n## [2026-07-03] note | 뒤 메모 (task:job1)\n- n\n"]
    for text in logs:
        case("bootstrap", ["log_last", text], lambda: bootstrap_history.parse_log_last_entry(text))
        for task in ["job1", "other", "한글"]:
            case("bootstrap", ["task_entry", text, task], lambda: bootstrap_history.extract_slot_handoff_entry(
                None, text, bound_session=f"task:{task}"))
            case("bootstrap", ["last_header", text, task], lambda: bootstrap_history.last_handoff_header_line(
                None, text, bound_session=f"task:{task}"))
    claimed_outputs = ["", "  [claimed] T-0777  진행 중이던 일  me  tag\n",
                       "  [claimed] T-0777  a  me  t\n  [claimed] T-0778  b  me  t\n  [claimed] T-0777  a  me  t\n",
                       "  [claimed ] T-0001  d  me  t\n"]
    for out in claimed_outputs:
        case("bootstrap", ["claimed", out], lambda: bootstrap_cli.PmBootstrap._handover_claimed_tickets(
            types.SimpleNamespace(_run_board_fn=lambda _argv: (0, out)), "t1"))
    for out in ["대상 저장소: /tmp/T-1140-x/home (PM 홈)\n  [claimed] T-0777  a  me  t\n", "  [claimed] T-0777  T-9999 을 잇는 일  me  t\n",
                "  [claimed] pay-T-0012  c  me  t\n", "  [claimed] T-PAY-001  p  me  t\n"]:
        # 경로·제목 속 티켓 번호와 티켓 ID 꼴: Python 은 출력 전체에서 `(소문자-)T-<숫자>` 를 줍고 Rust 는 `[claimed]` 행의 ID(티켓 ID
        # 꼴 `T-<숫자>`·`T-<접두>-<숫자>`)만 본다(D10).
        skip("bootstrap", "D10", lambda: bootstrap_cli.PmBootstrap._handover_claimed_tickets(
            types.SimpleNamespace(_run_board_fn=lambda _argv: (0, out)), "t1"))
    for os_label in ["linux", "macos", "windows", "other"]:
        policy = "and-if" if os_label in {"linux", "macos"} else "separate-lines"
        environment = python_env._CommandEnvironment(os_label, ("python3",), "default", policy)
        # Rust 환경 줄에는 ` · python=<…>` 몫이 없다(D14). Python 줄에서 그 몫만 뺀다.
        case("bootstrap", ["environment_line", os_label], lambda: ENVIRONMENT_PYTHON_RE.sub(
            " · ", bootstrap_card._render_environment_line(environment)))


# ── 인계 프롬프트(R5-03, T-1139 설계 19.2절) ─────────────────────────────

PROMPT_MARKER = handoff_prompt._HANDOFF_PROMPT_SECTION_MARKER
PROMPT_PLAYBOOKS = [
    "",
    "# no marker\n```\nx\n```\n",
    f"{PROMPT_MARKER}\n\n코드블록 없는 설명만.\n",
    f"{PROMPT_MARKER}\n\n설명.\n\n## 다음 절\n```\n다음 절 블록\n```\n",
    f"# pm\n\n{PROMPT_MARKER}\n\n```\n/pm-bootstrap\n```\n",
    f"{PROMPT_MARKER}\n```\n지금 /pm-bootstrap 을 실행하세요.\n```\n\n## 다른 절\n```\n다른\n```\n",
    f"{PROMPT_MARKER}\n```\n`$pm-bootstrap`(codex) / `/pm-bootstrap`(opencode)\n```\n",
    f"{PROMPT_MARKER}\n```\n`/pm-bootstrap`(claude) / `$pm-bootstrap`(codex)\n```\n",
    f"{PROMPT_MARKER}\n```\n`/pm-bootstrap`(a) / `/pm-bootstrap`(b)\n```\n",
    f"{PROMPT_MARKER}\n```\n첫 블록\n```\n```\n둘째 블록\n```\n",
    f"{PROMPT_MARKER} 같은 줄 뒤\n```\n$pm-bootstrap\n```\n",
    f"{PROMPT_MARKER}\n```\n```\n",
    f"{PROMPT_MARKER}\n``` \n띄어 쓴 울타리\n```\n",
    f"앞 {PROMPT_MARKER}\n```\n앞\n```\n{PROMPT_MARKER}\n```\n뒤\n```\n",
]
PROMPT_TEMPLATES = [
    "/pm-bootstrap\n", "$pm-bootstrap\n", "pm-bootstrap\n", "a$pm-bootstrap", "/pm-bootstrapx", "x.pm-bootstrap",
    "/pm-bootstrap.md", "/pm-bootstrap/path", "/pm-bootstrap-extra", "prefix-/pm-bootstrap", "_pm-bootstrap", ">pm-bootstrap",
    "/pm-bootstrap>", "pm-bootstrap_", "1pm-bootstrap", "Zpm-bootstrap", "pm-bootstrapZ", "pm-bootstrap9",
    "pm-bootstrap pm-bootstrap", "pm-bootstrappm-bootstrap", "//pm-bootstrap", "$$pm-bootstrap", "/$pm-bootstrap",
    "$/pm-bootstrap", "(/pm-bootstrap) `$pm-bootstrap`", "한/pm-bootstrap", "/pm-bootstrap한", " /pm-bootstrap ",
    "\t$pm-bootstrap\n", "pm-bootstra", "/pm-Bootstrap", "", "`$pm-bootstrap`(codex) / `/pm-bootstrap`(opencode)",
    "`/pm-bootstrap`(x) / `/pm-bootstrap`(y) 와 `$pm-bootstrap`(z) / `$pm-bootstrap`(w)", "`$pm-bootstrap`(codex)",
]


def with_prefix(prefix, call):
    """하네스 표기 접두를 `prefix` 로 고정하고 부른다(환경을 읽지 않는다)."""
    def wrapped():
        with unittest.mock.patch.object(lease_store, "_runtime_skill_entry_prefix", lambda: prefix), \
                unittest.mock.patch.object(handoff_prompt.session_identity, "validate_task_name_engine", lambda home, task: None):
            return call()
    return wrapped


def run_prompt():
    for playbook in PROMPT_PLAYBOOKS:
        case("prompt", ["extract", playbook], lambda: handoff_prompt.extract_handoff_prompt_template(playbook))
        for prefix in ["/", "$"]:
            case("prompt", ["build", playbook, 7, "요약", DATE, "mytask", prefix], with_prefix(
                prefix, lambda: handoff_prompt.build_handoff_prompt_output(None, playbook, 7, "요약", DATE, "mytask")))
    for template in PROMPT_TEMPLATES:
        case("prompt", ["inject", template, "t1"], lambda: handoff_prompt._inject_task_into_template(template, "t1"))
        for prefix in ["/", "$"]:
            case("prompt", ["select", template, prefix], with_prefix(
                prefix, lambda: handoff_prompt._select_runtime_bootstrap_notation(template)))


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [
    handoff_text._log_entry_headers, handoff_text._collect_session_entries, handoff_text._session_entries_text,
    handoff_text._dirty_ack_line, handoff_text.upsert_dirty_ack_line, handoff_text._upsert_machine_line,
    handoff_text.build_handoff_log_skeleton, handoff_text._handoff_header_belongs_to_session,
    handoff_text._prepare_handoff_log_change, handoff_text._build_new_session_entry, handoff_text.update_session_window,
    handoff_text.verify_state_text, handoff_text.verify_entry_line, handoff_text.upsert_verify_line,
    handoff_text._path_is_shipping, handoff_text.flatten_ack_reason, handoff_text._format_dirty_paths,
    handoff_text.build_dirty_ack_note, session_history._normalize_h2_header, session_history._extract_session_section,
    session_history._find_pm_session_entries, session_history.infer_next_session_num,
    session_history.infer_next_task_session_num, dashboard.parse_dashboard_sections, dashboard._flatten_dashboard_value,
    dashboard._sanitize_dashboard_key, dashboard.render_dashboard_section, dashboard.upsert_dashboard_section,
    bootstrap_rules.parse_board_counts, bootstrap_rules.parse_open_tickets, bootstrap_rules._lint_issue_lines,
    bootstrap_rules.parse_lint_counts, bootstrap_rules._clip_utf8, bootstrap_rules._bounded_warning_with_details,
    bootstrap_rules.parse_git_log, bootstrap_rules.parse_git_branch, bootstrap_rules.parse_git_status,
    bootstrap_rules._handoff_entry_owned, bootstrap_rules._phase0_diverge_reason,
    slot_snapshot._head_relation, git_freshness.freshness_decision, log_entries.split_entries,
    bootstrap_report.parse_lint_result, bootstrap_report.format_blocking_lint_warning,
    bootstrap_report._format_session_label, bootstrap_report._format_stale_warning,
    bootstrap_report._format_board_counts_line, bootstrap_report._format_board_git_freshness,
    bootstrap_history.parse_log_last_entry, bootstrap_history.extract_slot_handoff_entry,
    bootstrap_history.last_handoff_header_line, bootstrap_cli.PmBootstrap._handover_claimed_tickets,
    bootstrap_card._render_environment_line,
    handoff_prompt.extract_handoff_prompt_template, handoff_prompt._select_runtime_bootstrap_notation,
    handoff_prompt._inject_task_into_template, handoff_prompt.build_handoff_prompt_output,
]
# 옮기지 않는 줄(설계 4.1절, 엔진 파일의 줄 번호). 이 범위의 줄만 지나지 않아도 된다.
NOT_PORTED = {
    "handoff_text.py": [(140, 142), (151, 154), (167, 175), (190, 242), (382, 383), (426, 426), (428, 428), (467, 471),
                        (625, 645), (729, 741)],
    "bootstrap_rules.py": [(80, 81), (103, 104), (137, 138), (197, 197)],
    "dashboard.py": [(73, 73), (75, 75), (88, 91), (100, 101)],
    # T-1140: 대표 수 인자 검사(Rust 는 인자가 없다), 해석할 수 없는 lint 출력 갈래(Rust 는 엔진 오류, D8),
    # claim 조회 실패를 빈 목록으로 두는 갈래(Rust 는 `[중단] pm board list 실패`·엔진 오류, D17).
    "bootstrap_report.py": [(63, 63), (67, 94)],
    "bootstrap.py": [(841, 842), (844, 844)],
}


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def not_ported(path, line):
    return any(low <= line <= high for low, high in NOT_PORTED.get(path.name, []))


def traced(run):
    files = {Path(func.__code__.co_filename).resolve() for func in TARGETS}
    seen = set()

    def tracer(frame, event, _arg):
        if Path(frame.f_code.co_filename).resolve() in files:
            if event == "line":
                seen.add((Path(frame.f_code.co_filename).resolve(), frame.f_lineno))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        run()
    finally:
        sys.settrace(None)
    missed = {}
    for func in TARGETS:
        path = Path(func.__code__.co_filename).resolve()
        source = path.read_text(encoding="utf-8").splitlines()
        lines = sorted(line for line in code_lines(func.__code__)
                       if (path, line) not in seen and not not_ported(path, line)
                       and source[line - 1].strip() and not source[line - 1].strip().startswith(("#", '"', "'")))
        missed[f"{func.__module__.rsplit('.', 1)[-1]}.{func.__qualname__}"] = lines
    return missed


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def run_all():
    run_handoff_text()
    run_session_window()
    run_dashboard()
    run_bootstrap_rules()
    run_head_relation()
    run_freshness_logs_errors()
    run_bootstrap_texts()
    run_prompt()


def main() -> None:
    missed = traced(run_all)
    for group, reason, call in deferred:
        try:
            call()
        except Exception:  # noqa: BLE001 — 수만 센다(D1 의 re.error 등)
            pass
        excluded[(group, reason)] += 1
    lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
             for group, args, result in rows]
    empty = [group for group in GROUPS if not any(row[0] == group for row in rows)]
    unknown = sorted({row[0] for row in rows} - set(GROUPS))
    if unknown:
        sys.exit(f"모르는 묶음: {', '.join(unknown)}")
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print("cases", len(rows))
    for group in GROUPS:
        dropped = ", ".join(f"{reason} {count}" for (g, reason), count in sorted(excluded.items()) if g == group)
        suffix = f" (다른 동작으로 뺀 입력 {dropped})" if dropped else ""
        print(f"  {group} {sum(1 for row in rows if row[0] == group)}{suffix}")
    for name, numbers in missed.items():
        if numbers:
            print(f"  지나지 않은 줄 {name}: {numbers}")
    total = sum(len(numbers) for numbers in missed.values())
    print("지나지 않은 줄 합계", total)
    if empty:
        sys.exit(f"자료에 0건인 묶음: {', '.join(empty)}")
    if total:
        sys.exit(1)


main()
