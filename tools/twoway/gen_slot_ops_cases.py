"""파이썬 슬롯·task 작업의 순수 규칙(거절 글, 슬롯 번호, 경로 마디 판정, task 첫 pm_state, 보관 이름 판정)을 입력마다 돌린 결과를
hex 로 적는다(Rust 대조 입력).

사용: python3 tools/twoway/gen_slot_ops_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/slot_ops_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON, 결과는 반환값의 JSON 이고 파이썬이 예외로 끝나면
`{"raise": 예외 이름, "text": str(예외)}` 다. 묶음:
- refusal_text: 거절 형마다 `[형 이름, 인자…]` 로 만든 예외의 `{"type": type(e).__name__, "text": str(e)}`. 경로 인자는 구분자가
  없는 이름만 써 OS 마다 같은 글이다.
- slot_numbers: `_existing_slot_numbers`·`_slot_number`(inf 는 null)·`_slot_for`·`_frozen_fallback_label`.
- path_component: `identity_args.path_component_rejection`.
- pm_state_render: `task_rules._render_initial_task_pm_state(틀 글, 날짜)`. 틀은 이 저장소의 `pm_state.template.md` 와 변형이다.
- archive_names: 시험 홈의 `.local/tasks/_ended/` 에 폴더 하나를 만들고(null 이면 `_ended/` 가 없다)
  `task_store.task_archive_candidates(home, name)` 이 고른 이름 목록. 해 1~999 는 `strftime("%Y")` 가 OS 마다 달라 넣지 않는다.
끝에 대상 함수마다 지나지 않은 줄 수와 "지나지 않은 줄 합계 N" 을 찍는다. 자료에 0건인 묶음이 있거나 자료 글에 이 PC 의 임시 폴더·
인터프리터 경로가 들어가면 실패로 끝난다.
"""
import argparse
import json
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "slot_ops_cases.hex"
GROUPS = ("refusal_text", "slot_numbers", "path_component", "pm_state_render", "archive_names")

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import identity_args, task_rules, worktree_records as wr  # noqa: E402
from pm_engine.infra import pm_paths, task_store  # noqa: E402

TEMPLATE_FILE = arguments.engine.parent / "wiki" / "pm_state.template.md"


# ── 입력 ─────────────────────────────────────────────────────────────────

SLOTS = ["work/code_1", "work/가_2", "it's", ""]
SWITCH_REASONS = ["unregistered", "protected", "protected-upstream", "checked-out-elsewhere", "no-worktree", "dirty",
                  "rebase-in-progress", "invalid-ref", "not-found", "git-error", "record-failed", "모르는-사유"]
BRANCH_REASONS = ["unregistered", "not-owner", "no-worktree", "dirty", "rebase-in-progress", "invalid-ref", "protected",
                  "exists", "ambiguous-ref", "df-conflict", "parent-missing", "git-error", "record-failed", "other"]
REFRESH_REASONS = ["dirty", "no-base", "not-readonly", "git-error", "other"]
DETAILS = ["", "rc=1 out='x'", "한글 \"따옴표\""]


def refusal_inputs() -> list[list]:
    rows: list[list] = []
    for slot in SLOTS:
        rows += [["NeedsCreate", slot], ["ReleaseRefused", slot], ["SlotResolutionError", slot]]
        rows += [["NotTaskOwner", slot, "t1", holder] for holder in ("", "t2", "it's")]
        rows += [["CheckoutFailed", slot, branch, output] for branch, output in (("feat-x", ""), ("a'b", "fatal: x\n"))]
        rows += [["SubmoduleNotInSlot", slot, sub, known] for sub, known in (("vendor/sub", []), ("../x", ["a", "b'c"]))]
        for reason in ("active-lease", "dirty", "unregistered-tree"):
            for state, path in ((None, None), ("leased", None), ("", None), (None, "code_1"), ("creating", "슬롯 폴더")):
                rows.append(["RemoveRefused", slot, reason, state, path])
        for kind, reasons in (("SwitchRefused", SWITCH_REASONS), ("TaskBranchRefused", BRANCH_REASONS),
                              ("RefreshRefused", REFRESH_REASONS)):
            rows += [[kind, slot, reason, detail] for reason in reasons for detail in DETAILS]
    for repo in ("code", "가", "it's"):
        rows += [["BareRepoMissing", repo, "code.git", broken] for broken in (False, True)]
    for name in ("t1", "it's"):
        rows += [["TaskArchived", name, archives] for archives in ([], ["t1-20261210"], ["t1-20261210", "t1-20261210-2"])]
        rows += [["TaskEndRefused", name, reason] for reason in ("세션이 열려 있다", "")]
        for moved_from, moved_to in ((None, None), ("t1-20261210", None), (None, "t1"), ("t1-20261210", "t1")):
            rows.append(["TaskReopenRefused", name, "archive rename 실패", ["t1-20261210"], moved_from, moved_to])
    return rows


def refusal(kind: str, *args):
    path = lambda value: None if value is None else Path(value)  # noqa: E731
    if kind == "NeedsCreate":
        return wr.NeedsCreate(*args)
    if kind == "ReleaseRefused":
        return wr.ReleaseRefused(*args)
    if kind == "SlotResolutionError":
        return wr.SlotResolutionError(*args)
    if kind == "NotTaskOwner":
        return wr.NotTaskOwner(*args)
    if kind == "CheckoutFailed":
        return wr.CheckoutFailed(*args)
    if kind == "SubmoduleNotInSlot":
        return wr.SubmoduleNotInSlot(*args)
    if kind == "RemoveRefused":
        slot, reason, state, where = args
        return wr.RemoveRefused(slot, reason, state=state, path=path(where))
    if kind in ("SwitchRefused", "TaskBranchRefused", "RefreshRefused"):
        slot, reason, detail = args
        return getattr(wr, kind)(slot, reason, detail=detail)
    if kind == "BareRepoMissing":
        repo, bare, broken = args
        return wr.BareRepoMissing(repo, Path(bare), broken=broken)
    if kind == "TaskArchived":
        name, archives = args
        return wr.TaskArchived(name, tuple(Path(item) for item in archives))
    if kind == "TaskEndRefused":
        return wr.TaskEndRefused(*args)
    if kind == "TaskReopenRefused":
        name, reason, archives, moved_from, moved_to = args
        return wr.TaskReopenRefused(name, reason, archives=tuple(Path(item) for item in archives),
                                    moved_from=path(moved_from), moved_to=path(moved_to))
    raise SystemExit(f"모르는 거절 형: {kind}")


def lease(slot: str, session: str) -> wr.Lease:
    return wr.Lease(slot=slot, repo="code", session=session, started="t", state="idle")


ROWS = [("work/code_1", ""), ("work/code_3", "code_7"), ("work/other_2", "code_5"), ("work/code_x", ""), ("custom", "code_9"),
        ("work/code_01", "t1"), ("work/code_٣", ""), ("work\\code_4", ""), ("work/code_2/", "code_"), (" work/code_6 ", "code_6"),
        ("work/가_2", "가_4")]
SLOT_REPOS = ["code", "가", "other"]
REFS = ["origin/main", "main", "origin", "origin/", "feat/origin/x", "Origin/main", "한글"]

PATH_VALUES = ["", "code", "work", "a b", " a", "a ", "a\tb", "a/b", "a\\b", "C:", "a<b", "a>b", 'a"b', "a|b", "a?b", "a*b",
               "*?<", "a:b:c", "a\x01b", "a\x1fb", "a\x7fb", ".", "..", "...", "a.", ".hidden", "CON", "con", "Con.txt",
               "NUL.tar.gz", "PRN", "AUX", "COM1", "com9", "COM0", "COM10", "LPT1", "lpt9.x", "LPT0", "CONX", "XCON", "COM¹",
               "가", "슬롯_1", "it's", "\U0001F600", "ß", "a　", "　a", "a\x85"]

ARCHIVE_NAMES = ["t1", "pay-x", "가"]
ARCHIVE_ENTRIES = ["{n}-20261210", "{n}-20261210-2", "{n}-20261210-15", "{n}-20260229", "{n}-20240229", "{n}-20261301",
                   "{n}-20261200", "{n}-20261131", "{n}-2026121", "{n}-202612101", "{n}-00001210",
                   "{n}-10001210", "{n}-20261210-20261211", "{n}-20261210-20261332", "{n}-20261210-2026121",
                   "{n}-20261210-123456789", "{n}-٢٠٢٦١٢١٠", "{n}-20261210-٢", "{n}-20261210-", "{n}-20261210x",
                   "{n}x-20261210", "{n}-20261210-٢٠٢٦١٢١٠", "other-20261210", "{n}"]


def template_inputs() -> list[str]:
    template = TEMPLATE_FILE.read_text(encoding="utf-8")
    marker = "## 세션 식별 (현재까지 사용된 이름)"
    entry = "  - **1차** ({{DATE}} · 부트스트랩): 초기 PM 세션.\n"
    previous = "  - 이전 차 = `log/current.md` handoff entry 단일 진실.\n"
    return [
        template,
        template.replace(entry, ""),
        template.replace(entry, entry + "  - **2차** (x): 둘째.\n  - **10차**끝\n"),
        template.replace(entry, "").replace("최근 N 차 (sliding window, 기본 3 차):", "목록 없음"),
        template.replace(marker, "## 다른 절"),
        template.replace(previous, previous + "  - 이전 차 둘\n"),
        template.rstrip("\n") + "\n  - **3차** 끝 줄",
        f"머리 `pm_state.template.md` 에서 `pm-init` 이 생성. 두 번 `pm_state.template.md` 에서 `pm-init` 이 생성.\n{marker}\n"
        "최근 N 차 (sliding window, 기본 3 차):\n  - **1차** a\n### 작은 절\n  - **2차** b\n## 다음 절\n  - **3차** c\n",
        f"{marker}\n최근 N 차 (sliding window, 기본 3 차):\n##다음\n",
        f"{{{{DATE}}}} {marker}{{{{DATE}}}}\n  - **١차** 유니코드\n",
        f"{marker}\n  - 이전 차 끝",
    ]


# ── 실행 ─────────────────────────────────────────────────────────────────

class Run:
    def __init__(self, work: Path):
        self.work = work
        self.rows: list[tuple[str, list, object]] = []
        self.counter = 0

    def fresh(self) -> Path:
        self.counter += 1
        root = (self.work / f"h{self.counter}").resolve()
        (root / ".project_manager" / ".local").mkdir(parents=True)
        return root

    def add(self, group: str, args: list, result) -> None:
        self.rows.append((group, args, result))


def raised(exc: BaseException) -> dict:
    return {"raise": type(exc).__name__, "text": str(exc)}


def archive_chosen(root: Path, name: str, entry: "str | None") -> list[str]:
    """`entry` 가 None 이면 `_ended/` 폴더가 없다."""
    home = pm_paths.home_at(root)
    if entry is not None:
        (pm_paths.tasks_dir(home) / task_store._ENDED_DIR_NAME / entry).mkdir(parents=True)
    return [path.name for path in task_store.task_archive_candidates(home, name)]


def run_all(work: Path) -> Run:
    run = Run(work)
    for args in refusal_inputs():
        exc = refusal(*args)
        run.add("refusal_text", args, {"type": type(exc).__name__, "text": str(exc)})

    leases = [lease(slot, session) for slot, session in ROWS]
    for repo in SLOT_REPOS:
        run.add("slot_numbers", ["existing", repo, ROWS], sorted(wr._existing_slot_numbers(repo, leases)))
        for row, item in zip(ROWS, leases):
            number = wr._slot_number(repo, item)
            run.add("slot_numbers", ["key", repo, row], None if number == float("inf") else int(number))
        for n in (1, 12):
            run.add("slot_numbers", ["slot_for", repo, n], wr._slot_for(repo, n))
    for ref in REFS:
        run.add("slot_numbers", ["fallback", ref], wr._frozen_fallback_label(ref))

    for value in PATH_VALUES:
        run.add("path_component", [value], identity_args.path_component_rejection(value))

    for template in template_inputs():
        for date in ("2026-12-10", "x"):
            try:
                result = {"text": task_rules._render_initial_task_pm_state(template, date)}
            except ValueError as exc:
                result = raised(exc)
            run.add("pm_state_render", [template, date], result)

    for name in ARCHIVE_NAMES:
        for pattern in ARCHIVE_ENTRIES:
            entry = pattern.format(n=name)
            run.add("archive_names", [name, entry], archive_chosen(run.fresh(), name, entry))
        run.add("archive_names", [name, None], archive_chosen(run.fresh(), name, None))
    return run


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

REFUSAL_TYPES = [wr.NeedsCreate, wr.ReleaseRefused, wr.NotTaskOwner, wr.RemoveRefused, wr.BareRepoMissing, wr.CheckoutFailed,
                 wr.RefreshRefused, wr.SwitchRefused, wr.TaskBranchRefused, wr.SubmoduleNotInSlot, wr.TaskArchived,
                 wr.TaskEndRefused, wr.TaskReopenRefused]
TARGETS = [cls.__init__ for cls in REFUSAL_TYPES] + [
    wr._existing_slot_numbers, wr._slot_number, wr._slot_for, wr._frozen_fallback_label, identity_args.path_component_rejection,
    task_rules._render_initial_task_pm_state, task_store.task_archive_candidates]


def code_of(func):
    return getattr(func, "__func__", func).__code__


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def os_dependent_year_lines() -> set[int]:
    """`task_archive_candidates` 의 `strftime` 되돌림 불일치 갈래 본문 줄 — 해 1~999 에서만 닿고 `%Y` 표기가 OS 마다 달라(Linux
    `999`, Windows `0999`) 입력에 넣지 않으므로 세지 않는다(Rust 는 Linux 꼴로 거른다. `task_rules::tests` 가 단언한다)."""
    code = code_of(task_store.task_archive_candidates)
    source = Path(code.co_filename).read_text(encoding="utf-8").splitlines()
    start = next(number for number in range(code.co_firstlineno, len(source) + 1)
                 if source[number - 1].strip() == 'if archive_date.strftime("%Y%m%d") != match.group("date"):')
    return {start + 1}


def traced(run):
    files = {Path(code_of(func).co_filename).resolve() for func in TARGETS}
    seen = set()

    def tracer(frame, event, _arg):
        if Path(frame.f_code.co_filename).resolve() in files:
            if event == "line":
                seen.add((Path(frame.f_code.co_filename).resolve(), frame.f_lineno))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        result = run()
    finally:
        sys.settrace(None)
    skipped = os_dependent_year_lines()
    missed = {}
    for func in TARGETS:
        code = code_of(func)
        path = Path(code.co_filename).resolve()
        lines = {line for line in code_lines(code) if (path, line) not in seen}
        if func is task_store.task_archive_candidates:
            lines -= skipped
        missed[func.__qualname__] = sorted(lines)
    return result, missed


dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731

with tempfile.TemporaryDirectory(prefix="gen-slot-ops-") as temporary:
    work = Path(temporary).resolve()
    run, missed = traced(lambda: run_all(work))
    lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
             for group, args, result in run.rows]
    markers = [dumps(marker)[1:-1] for marker in (str(work), temporary, sys.executable, str(arguments.engine))]
    leaked = [(group, args) for group, args, result in run.rows if any(marker in dumps([args, result]) for marker in markers)]
    if leaked:
        sys.exit(f"자료에 이 PC 의 경로가 들어갔다: {leaked[:3]}")
empty = [group for group in GROUPS if not any(row[0] == group for row in run.rows)]
if empty:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty)}")
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
print("cases", len(run.rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in run.rows if row[0] == group)}")
for name, numbers in missed.items():
    if numbers:
        print(f"  지나지 않은 줄 {name}: {numbers}")
print("지나지 않은 줄 합계", sum(len(numbers) for numbers in missed.values()))
