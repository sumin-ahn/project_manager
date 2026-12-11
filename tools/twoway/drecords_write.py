"""Python 판 위임·리뷰·회귀 기록 구동기 (Rust 쪽은 `crates/pm-infra/examples/drecords_write.rs`, 하는 일과 출력이 같다).

사용: python3 tools/twoway/drecords_write.py <일> --tools <엔진 tools 폴더> --out <폴더> [--role <역할>]

일 넷(두 판 대조의 사례 묶음 1~4):
- `write`: 빈 홈 `--out` 에 raw 기록(시작·마감·정리·조회·원문 예약·고아 찾기·pid 판정), 리뷰 라운드 기록(정규화·예약·환불·
  산출·쓰기·판정), 라운드 파일(예약·다시 열기·교체), 회귀 기록(쓰기·이름·sidecar), log 덧붙이기를 차례로 한다.
- `observe`: 대조 장치가 `--out` 아래 만든 git 저장소와 홈을 읽기만 한다(상태 목록, 남은 변경 가르기, blame, 빈 기준선, 작업
  트리 목록, 선언 경로, 라이브 시험·회귀 기록 자리, 묶음 기록의 코드 트리).
- `concurrent`: 홈 `--out` 에서 라운드 순번 예약 25번과 raw 기록 시작 15번(다른 판 구동기와 함께 돈다).
- `rewrite`: 홈 `--out` 의 raw 기록, 리뷰 라운드 기록, 회귀·라이브 시험 기록을 각자의 잠금 안에서 읽어 그대로 다시 쓴다.

첫 줄은 `pid <n>` 이다(대조가 pid 를 가린다). 단계마다 `<이름>: ok` 또는 `<이름>: 오류 <종류>` 한 줄, 값은 `<이름> = <JSON>` 한 줄
(`json.dumps` 기본 꼴)이다. 경로는 `--out` 기준 상대 경로로 찍는다. 시각은 고정 시계 T0·T1 이다(엔진 모듈의 `datetime` 을 바꿔
끼운다). 이 파일은 대조 장치 전용이고 엔진 사본을 고치지 않는다.
"""
import argparse
import datetime
import json
import os
import sys
import types
from pathlib import Path

T0 = datetime.datetime(2026, 12, 11, 1, 2, 3, tzinfo=datetime.timezone.utc)
T1 = T0 + datetime.timedelta(seconds=1, microseconds=500_000)
CURRENT = [T0]
WEIRD = "한글 \U0001F600 \x7f \x01 \"q\" \\ é "
CONCURRENT_RESERVATIONS = 25
CONCURRENT_RAW_STARTS = 15
CONCURRENT_TICKET = "T-0002"
# 정리 입력 — T0 기준 30일 1초 전 미마감(지움), 꼭 30일 전 미마감(남김), 90일 1초 전 마감(지움), `Z` 꼴 미마감, 최근 마감.
PRUNE_SEED = (
    '{"version": 1, "records": ['
    '{"id": "old-unfinished", "started_at": "2026-11-11T01:02:02+00:00"}, '
    '{"id": "boundary-unfinished", "started_at": "2026-11-11T01:02:03+00:00"}, '
    '{"id": "old-finished", "started_at": "2026-09-12T01:02:02+00:00", "finished_at": "2026-09-12T01:02:03+00:00"}, '
    '{"id": "zulu-unfinished", "started_at": "2026-12-01T00:00:00Z"}, '
    '{"id": "recent-finished", "started_at": "2026-12-01T00:00:00.000001+00:00", "finished_at": "2026-12-02T00:00:00+00:00"}'
    ']}'
)
TIER_TWO_RESOLUTION = {"kind": "pm-verified", "round_sequence": 3, "rounds": 1, "ts": " 2026-12-01 "}


class FixedDatetime(datetime.datetime):
    """`datetime.now(timezone.utc)` 자리에 고정 시계(CURRENT)를 준다."""

    @classmethod
    def now(cls, tz=None):
        return CURRENT[0] if tz is not None else CURRENT[0].replace(tzinfo=None)


FIXED_DATETIME_MODULE = types.SimpleNamespace(
    datetime=FixedDatetime, timezone=datetime.timezone, timedelta=datetime.timedelta)


def show(name: str, value) -> None:
    print(f"{name} = {json.dumps(value)}")


def step(name: str, func):
    try:
        value = func()
    except Exception as exc:  # noqa: BLE001 — 오류 종류 이름을 비교한다
        print(f"{name}: 오류 {type(exc).__name__}")
        return None
    print(f"{name}: ok")
    return value


class Driver:
    def __init__(self, tools: Path, out: Path):
        sys.path.insert(0, str(tools))
        from pm_engine.domain import reviewer_budget
        from pm_engine.infra import (finish_git, fs, log_store, pm_paths, raw_output, regression_store,
                                     review_rounds, round_store)
        from pm_engine.app import cluster_code_tree
        review_rounds.datetime = FIXED_DATETIME_MODULE
        self.reviewer_budget = reviewer_budget
        self.finish_git, self.fs, self.log_store, self.pm_paths = finish_git, fs, log_store, pm_paths
        self.raw_output, self.regression_store, self.review_rounds = raw_output, regression_store, review_rounds
        self.round_store, self.cluster_code_tree = round_store, cluster_code_tree
        self.root = out

    def rel(self, path) -> str | None:
        if path is None:
            return None
        path = Path(path)
        for base in (self.root, self.root.resolve()):
            try:
                return path.relative_to(base).as_posix()
            except ValueError:
                continue
        return path.as_posix()

    # ── 묶음 1 ──────────────────────────────────────────────────────────

    def write(self) -> None:
        root = self.root
        (root / ".project_manager").mkdir(parents=True)
        home = self.pm_paths.home_at(root)
        self.write_raw(home)
        self.write_review_rounds(home)
        self.write_round_files(home)
        self.write_regression(home)
        log = root / ".project_manager" / "wiki" / "log" / "current.md"
        step("log 덧붙이기 1", lambda: self.log_store.append_log(log, "가\n"))
        step("log 덧붙이기 2", lambda: self.log_store.append_log(log, "둘 \x01\r\n"))

    def write_raw(self, home) -> None:
        raw = self.raw_output
        root = self.root
        base, record = raw.raw_storage_paths(root, "delegate")
        show("raw 자리", [self.rel(base), self.rel(record)])
        step("raw 자리(홈 아님)", lambda: raw.raw_storage_paths(root / "none", "delegate"))
        extra = {"note": WEIRD, "ratio": 1.5, "nested": {"a": [1, {"b": None}], "t": True}, "pid": 7, "id": "x",
                 "started_at": "y", "big": 12345678901234567890}
        first = step("raw 시작 A", lambda: raw.start_raw_record(
            record, surface="delegate", harness="codex", model="m-1", role="developer",
            raw_path=base / "pm_delegate_codex_a.txt", attempt="primary", now=T0, extra=extra))
        second = step("raw 시작 B", lambda: raw.start_raw_record(
            record, surface="review", harness="claude", model="m-2", role="code-reviewer",
            raw_path=base / "b.txt", attempt="fallback", now=T1))
        step("raw 마감 A", lambda: raw.finish_raw_record(
            record, first, rc=0, elapsed_sec=0.0625, silence_sec=None, now=T1, finish_note="메모",
            extra={"usage": {"in": 1, "out": 2.5}, "rc": 9}))
        step("raw 마감 B", lambda: raw.finish_raw_record(
            record, second, rc=-1, elapsed_sec=1.0005, silence_sec=2.675, now=T1, extra={"late": "늦음"}))
        step("raw 마감 A 두 번째", lambda: raw.finish_raw_record(
            record, first, rc=0, elapsed_sec=1.0, silence_sec=None, now=T1))
        step("raw 마감 없는 id", lambda: raw.finish_raw_record(
            record, "0" * 32, rc=0, elapsed_sec=1.0, silence_sec=None, now=T1))
        prune = root / "prune" / "raw_outputs.json"
        prune.parent.mkdir()
        prune.write_text(PRUNE_SEED, encoding="utf-8", newline="\n")
        step("raw 시작(정리 입력)", lambda: raw.start_raw_record(
            prune, surface="delegate", harness="opencode", model="m-3", role="architect",
            raw_path=root / "prune" / "c.txt", attempt="primary", now=T0))
        show("raw 조회", [row.get("id") for row in raw.raw_records(record)])
        show("raw 조회(미마감)", [row.get("id") for row in raw.raw_records(prune, unfinished_only=True)])
        show("raw 조회(잠금 없음)", [row.get("id") for row in raw.raw_records(prune, lock=False)])
        dest = raw._reserve_raw_output(home, "codex")
        show("raw 원문 예약", self.rel(dest))
        step("raw 원문 쓰기", lambda: raw._write_reserved_raw(dest, "원문\r\n둘째\n"))
        (base / "pm_delegate_old.txt").write_text("오래됨", encoding="utf-8")
        (base / "other.txt").write_text("x", encoding="utf-8")
        summary = raw.scan_orphan_raw_files([base, base, root / "none"], record)
        show("고아", [summary.count, summary.total_bytes, [self.rel(path) for path in summary.paths]])
        show("pid", [raw.pid_is_alive(value) for value in (os.getpid(), 0, -1, True, "12", None, 1.5)])

    def write_review_rounds(self, home) -> None:
        rr = self.review_rounds
        reserved = (self.reviewer_budget.SESSION_BUDGET_SECTION_KEY,)
        path = rr._round_record_path(home)
        show("리뷰 라운드 기록 자리", [self.rel(path), self.rel(rr._round_record_lock_path(home))])

        def build() -> dict:
            CURRENT[0] = T0
            with rr._round_record_lock(home):
                records = rr.read_records(path)
                entry, _retired = rr.normalize_review_ticket_entry(records, "T-1", reserved_keys=reserved)
                show("예약 1", rr.reserve_round(entry, "r1", wall_timeout_sec=600, target_rev="abc"))
                show("예약 2", rr.reserve_round(entry, "r2"))
                show("환불", [rr.refund_round(entry, "r2"), rr.refund_round(entry, "r9")])
                rr.append_round_outcome(entry, {"sequence": 1, "must_fix": 2, "verdict": 1, "note": WEIRD})
                rr.append_round_outcome(entry, {"must_fix": 0, "verdict": 0})
                records["T-2"] = {
                    "count": 1, "sequence": 2, "resolution": dict(TIER_TWO_RESOLUTION), "extra": 1,
                    "records": [{"id": "z", "number": 3, "sequence": 3, "started_at": "2026-12-01T00:00:00+00:00",
                                 "target_rev": None, "deadline": None}, "버림"],
                    "rounds": [{"sequence": 3, "must_fix": 1, "verdict": 1}],
                }
                rr.normalize_review_ticket_entry(records, "T-2", reserved_keys=reserved)
                records["T-3"] = {"count": 2, "records": [
                    {"id": "q", "sequence": 1, "started_at": "2026-12-11T00:00:00+00:00"},
                    {"id": "p", "sequence": 2, "started_at": "2026-12-11T01:02:03+00:00",
                     "deadline": "2026-12-11T01:02:04+00:00"}],
                    "rounds": [{"sequence": 1, "verdict": 1}]}
                rr.normalize_review_ticket_entry(records, "T-3", reserved_keys=reserved)
                rr.write_records(path, records)
                return records

        records = step("리뷰 라운드 기록 쓰기", build)
        step("예약 키 정규화", lambda: rr.normalize_review_ticket_entry({}, reserved[0], reserved_keys=reserved))
        CURRENT[0] = T1
        show("시각", [rr.utc_now_iso(), rr.reservation_deadline(600), rr.reservation_deadline(0),
                    rr.reservation_deadline(None)])
        show("처분 표기", rr.describe_pm_verified_resolution({}))
        for ticket in ("T-1", "T-2", "T-3"):
            entry = records[ticket]
            declared = rr.review_ticket_resolution(entry)
            show(f"{ticket} 판정", {
                "residual": rr.review_ticket_residual_must_fix(entry),
                "has": rr.review_ticket_has_residual(entry),
                "label": rr.review_ticket_residual_label(entry),
                "last": rr.review_ticket_last_round(entry),
                "binding": rr.review_ticket_round_binding(entry),
                "resolution": declared,
                "stale": None if declared is None else rr.review_ticket_resolution_is_stale(entry, declared),
                "corruption": rr.review_ticket_entry_corruption(entry),
                "series": list(rr.recorded_must_fix_series(entry)),
                "ordered": [row.get("sequence") for row in rr.ordered_round_outcomes(entry["rounds"])],
                "inflight": [rr.inflight_reservations(entry, wall_timeout_sec=600), rr.inflight_reservations(entry)],
                "usage": list(rr.convergence_round_usage(entry, wall_timeout_sec=600)),
                "refusal": [rr.convergence_refusal(entry, 2, wall_timeout_sec=600), rr.convergence_refusal(entry, 10)],
            })
            show(f"{ticket} 처분", [
                rr._review_ticket_disposition_problem(ticket, entry),
                rr._review_ticket_disposition_problem(ticket, entry, allow_pm_verified=True),
                rr._review_ticket_disposition_problem(ticket, entry, allow_pm_verified=True,
                                                      pm_verified_problem=lambda: None),
                rr._review_ticket_disposition_problem(ticket, entry, allow_pm_verified=True,
                                                      pm_verified_problem=lambda: "증거 없음"),
            ])
        diverging = {"rounds": [{"sequence": 1, "must_fix": 1}, {"sequence": 2, "must_fix": 3}], "records": []}
        show("발산", rr.convergence_refusal(diverging, 10))
        show("손상 판정", [rr.review_ticket_entry_corruption(value) for value in (
            [], {"rounds": "x"}, {"rounds": [1]}, {"resolution": 3}, {"rounds": None})])

    def write_round_files(self, home) -> None:
        rs = self.round_store
        tickets = self.root / "board" / "tickets"

        def reserve(role: str, content: str):
            return self.rel(rs.reserve_round(tickets, "T-0002", role, content=content, lock=self.fs.board_lock(home)))

        def reopen(role: str, ordinal: int):
            return self.rel(rs.reopen_round(tickets, "T-0002", role, ordinal=ordinal, lock=self.fs.board_lock(home)))

        show("라운드 예약", [reserve("developer", "본문 1\n"), reserve("architect", "a"), reserve("code-reviewer", "")])
        folder = tickets / "rounds" / "T-0002"
        (folder / ".04-developer.md.1.ab.tmp").write_text("임시", encoding="utf-8")
        show("라운드 예약(점 접두 뒤)", reserve("developer", "넷째\r\n"))
        step("라운드 예약(역할 아님)", lambda: reserve("reader", ""))
        show("다시 열기", reopen("developer", 1))
        step("다시 열기(없는 순번)", lambda: reopen("developer", 9))
        step("다시 열기(다른 역할)", lambda: reopen("architect", 1))
        (folder / "02-developer.md").write_text("겹침", encoding="utf-8")
        step("다시 열기(순번 겹침)", lambda: reopen("architect", 2))
        step("교체 CRLF", lambda: rs.replace_round(folder / "01-developer.md", "가\r\nb"))
        step("교체 끝 줄바꿈 없음", lambda: rs.replace_round(folder / "04-developer.md", "끝 \U0001F600"))
        show("교체 임시 이름", rs._temporary_round_path(folder / "01-developer.md").name)

    def write_regression(self, home) -> None:
        reg = self.regression_store
        flag = reg._regression_flag_for(home, None)
        record = {"head": "abc", "status": "pass", "rc": 0, "cmd": WEIRD, "n": 1.5, "l": [1, None, True]}
        step("회귀 기록 쓰기", lambda: reg._write_regression_flag(flag, record))
        other = self.root / "other"
        show("회귀 이름", [self.rel(path) for path in (
            flag, reg._regression_flag_for(home, "PM 52/main"), reg._regression_flag_for(home, ""),
            reg._regression_flag_for(home, None, workspace=" project_manager_20/ "),
            reg._regression_flag_for(home, "s", local_dir=other),
            reg._regression_flag_for(home, None, local_dir=other))])
        step("회귀 기록 쓰기(세션)", lambda: reg._write_regression_flag(
            reg._regression_flag_for(home, "PM 52/main"), {"rc": 1}))
        show("sidecar", [reg._sidecar_document(flag), reg._sidecar_document(self.root / "none.json")])

    # ── 묶음 2 ──────────────────────────────────────────────────────────

    def observe(self) -> None:
        fg = self.finish_git
        repos = self.root / "repos"
        committed, unborn, second, outside = (repos / "c", repos / "u", repos / "w2", repos / "outside")

        def git_at(cwd: Path):
            return lambda args: fg._default_run_git_stdout_at(cwd, args)

        entries = fg.status_entries(git_at(committed), strict=True)
        show("상태 목록", sorted(list(item) for item in entries))
        step("상태 목록(저장소 밖)", lambda: fg.status_entries(git_at(outside), strict=True))
        for scope in (("a.txt",), ("raw",), (), ("new.txt", "a b.md")):
            show(f"남은 변경 {list(scope)}", [list(part) for part in fg.split_dirty(entries, scope)])
        show("blame", [fg._git_blame_short_sha(fg._default_run_git_stdout_at, committed, "a.txt", line)
                       for line in (1, 3, 9)])
        show("빈 기준선", [fg._unborn_baseline(fg._default_run_git_stdout_at, folder, branch) for folder, branch in (
            (unborn, "main"), (unborn, "other"), (committed, "main"), (outside, "main"))])
        show("작업 트리 목록", [[self.rel(tree), ref] for tree, ref in fg._worktree_list(
            second, run_git_stdout_at=fg._default_run_git_stdout_at)])
        step("작업 트리 목록(저장소 밖)", lambda: fg._worktree_list(
            outside, run_git_stdout_at=fg._default_run_git_stdout_at))
        show("선언 경로", [fg._path_exists_in(committed, item) for item in (
            "a.txt", " a.txt ", "a*", ":(glob)a", "", "none.txt", "raw")])
        reg = self.regression_store
        for name in ("wt-nohook", "wt-ok", "wt-empty", "wt-noboard", "wt-none", "wt-rel", "plain"):
            folder = self.root / "live" / name
            home = self.pm_paths.home_at(folder)
            live, mode = reg._resolve_live_test_flag(home, str(folder))
            regression, regression_mode = reg._resolve_regression_flag(home, str(folder))
            show(f"라이브 시험 자리 {name}", [self.rel(live), mode, self.rel(regression), regression_mode])
        homes = self.root / "homes"
        for home_name, clusters in (("h", ("a", "main", "gone", "unlinked", "none", "x")), ("broken", ("a",))):
            home = self.pm_paths.home_at(homes / home_name)
            for cluster in clusters:
                result = step(f"코드 트리 {home_name} {cluster}",
                              lambda: self.cluster_code_tree.resolve_code_tree(home, cluster))
                if result is not None:
                    tree, reason = result
                    show(f"코드 트리 {home_name} {cluster} 값", [self.rel(tree), reason])

    # ── 묶음 3·4 ────────────────────────────────────────────────────────

    def concurrent(self, role: str) -> None:
        home = self.pm_paths.home_at(self.root)
        tickets = self.root / "board" / "tickets"
        _base, record = self.raw_output.raw_storage_paths(self.root, "delegate")
        for index in range(CONCURRENT_RESERVATIONS):
            self.round_store.reserve_round(tickets, CONCURRENT_TICKET, "developer", content=f"{role} {index}\n",
                                           lock=self.fs.board_lock(home))
        for index in range(CONCURRENT_RAW_STARTS):
            self.raw_output.start_raw_record(
                record, surface="delegate", harness="codex", model=f"{role}-{index}", role="developer",
                raw_path=self.root / "r.txt", attempt="primary")
        print(f"{role}: ok")

    def rewrite(self) -> None:
        home = self.pm_paths.home_at(self.root)
        raw, rr, reg = self.raw_output, self.review_rounds, self.regression_store
        _base, record = raw.raw_storage_paths(self.root, "delegate")
        if record.is_file():
            def raw_again() -> None:
                with raw._raw_record_lock(record):
                    raw._write_raw_records(record, raw._read_raw_records(record))
            step(f"다시 쓰기 {self.rel(record)}", raw_again)
        path = rr._round_record_path(home)
        if path.is_file():
            def rounds_again() -> None:
                with rr._round_record_lock(home):
                    rr.write_records(path, rr.read_records(path))
            step(f"다시 쓰기 {self.rel(path)}", rounds_again)
            show("리뷰 라운드 정수 칸", integer_fields(rr.read_records(path),
                                               self.reviewer_budget.SESSION_BUDGET_SECTION_KEY))
        local = home.local_dir
        flags = sorted(local.glob("regression*.json")) + sorted(local.glob("live-test.json"))
        for flag in flags:
            step(f"다시 쓰기 {self.rel(flag)}",
                 lambda flag=flag: reg._write_regression_flag(flag, reg._sidecar_document(flag)))


def is_integer(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def integer_fields(records: dict, reserved: str) -> list[int]:
    """리뷰 라운드 기록의 정수 칸(`count`, `sequence`, 예약 행 `sequence`) 수와 그 가운데 정수가 아닌 수."""
    total = wrong = 0
    for ticket, entry in records.items():
        if ticket == reserved or not isinstance(entry, dict):
            continue
        values = [entry.get("count"), entry.get("sequence")] + [
            row.get("sequence") for row in entry.get("records") or [] if isinstance(row, dict)]
        for value in values:
            if value is None:
                continue
            total += 1
            wrong += not is_integer(value)
    return [total, wrong]


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("job", choices=("write", "observe", "concurrent", "rewrite"))
    parser.add_argument("--tools", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--role", default="py")
    arguments = parser.parse_args(argv)
    print(f"pid {os.getpid()}")
    driver = Driver(arguments.tools.resolve(), Path(os.path.abspath(arguments.out)))
    if arguments.job == "concurrent":
        driver.concurrent(arguments.role)
    else:
        getattr(driver, arguments.job)()
    return 0


if __name__ == "__main__":
    # 표준 출력을 UTF-8·LF 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main(sys.argv[1:]))
