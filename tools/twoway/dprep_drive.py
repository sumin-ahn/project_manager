"""두 판 대조 "위임 사본"(R4-08) — 같은 꼴로 만든 홈에서 준비·돌려받기·조회·놓기 단계를 두 판이 돌려 결과를 맞댄다.

두 가지로 쓴다.
- `python3 -B dprep_drive.py <엔진 tools 폴더> --home <홈 뿌리> --bundle <묶음 이름> --out <결과 파일>` — Python 판 구동기. 엔진 함수를
  직접 부른다(명령 줄 진입은 R4-10 몫). Rust 예제 `crates/pm-infra/examples/dprep_drive.rs` 와 단계 목록·줄 꼴이 같다.
- `compare_dprep(...)` — twoway 가 부른다. 묶음(설계 표 9-4)마다 두 판에 새 홈을 만들어(`make_home`) 돌리고, 정규화(홈 경로, run_id,
  커밋 해시, UTC 기록 시각)를 이 파일 한 곳에서 두 판 출력에 똑같이 한 뒤 단계 줄과 끝 상태를 맞댄다.

줄 꼴: 단계마다 JSON 한 줄 `{"step", "value"}` 또는 `{"step", "raise", "text"}` 와 엔진이 쓴 표준 출력·오류(`"stdout"`, `"stderr"`, 줄
목록), 단계 뒤 상태 `"state"`(board 라운드 이름과 본문, 위임 라운드 기록 행, board 커밋 제목, 슬롯 커밋 제목, 슬롯 상태, 사본 트리의
상대 경로·종류·권한). 키는 정렬하고 ASCII 밖 글자는 그대로 쓴다. 위임 거절은 하위형(`ClusterRoundBudgetExceeded`)도
`DelegateError` 로 적는다(D12). 다른 예외는 구동기를 멈춘다(종료 1).
"""
import sys
import engine_pin

sys.dont_write_bytecode = True
import argparse
import contextlib
import io
import json
import os
import re
import shutil
import stat
import subprocess
from pathlib import Path

CASE_NAME = "위임 사본"
TICKETS = (("T-0001", "open"), ("T-0002", "open"), ("T-0003", "blocked"), ("T-0005", "discarded"))
DRAFT = "T-0006"
BUDGET = "budget:\n  architect: 1\n  developer_per_ticket: 1\n  code-reviewer: 1\n  fix: 1\n"
AREAS_HEADER = "| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n"
EXCLUDE = "# pm_delegate ticket copy run-dir (engine-owned)\n/.project_manager/.local/\n"
NO_TESTS_CONTRACT = '```pm-architect-tests-v1\n{"version":1,"tests":[],"no_tests_reason":"문서만 바꾼다"}\n```\n'
REVIEW_PASS = ('\n\n## must-fix\n- 없음\n\n## 판정\n판정: 통과 · finding 0건\n\n```pm-review-v1\n'
               '{"version":3,"findings":[],"confirmations":[]}\n```\n')


def remove_tree(path: Path) -> None:
    """읽기 전용 파일이 든 폴더도 지운다(Windows 는 읽기 전용 파일을 지우지 못한다)."""

    def make_writable_and_retry(function, target, _error):
        os.chmod(target, stat.S_IWRITE | stat.S_IREAD)
        function(target)

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=make_writable_and_retry)
    else:
        shutil.rmtree(path, onerror=make_writable_and_retry)


def lease_text(verify: str | None) -> str:
    """대여 기록 — 슬롯 행 하나와 task 하나(verify 칸은 값이 있을 때만)."""
    cell = f', "verify": "{verify}"' if verify is not None else ""
    return ('{"leases": [{"slot": "work/code_1", "repo": "code", "session": "t1", "state": "leased", "role": "work"'
            + cell + '}], "tasks": [{"name": "t1"}]}')


LEASES = lease_text("none")
BUNDLES = ("M08 준비", "M09 빈 양식 돌려받기", "M10 채운 양식 돌려받기", "M11 조회", "놓기", "거절과 지우기")
COPY_ROOT = ".project_manager/.local/delegate-ticket-copies"
RUN_ID_RE = re.compile(r"\b[0-9a-f]{32}\b")
SHA_RE = re.compile(r"\b[0-9a-f]{40}\b")
TIME_RE = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{6})?\+00:00")


def spec_text(ticket: str, status: str) -> str:
    return (
        f"---\nid: {ticket}\ntitle: 제목 {ticket}\nstatus: {status}\ndesign: done\ncluster: C-gen\n---\n# {ticket} — 제목 {ticket}\n\n"
        "## 목표\n목표를 적는다.\n\n## 설계\n- **경계 실측**: 기계 시험 자료\n- **불변식**: 이 파일의 기준 밖\n- **표면 상한**: 자료 1건\n"
        "- **테스트 전략**: 정상·실패 경로\n\n## 완료 조건 (Definition of Done)\n- [ ] 실제 동작 검증\n"
    )


def git(cwd: Path, args: list[str], environment: dict[str, str]) -> str:
    completed = subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, env=environment, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise SystemExit(f"준비 git {args} rc={completed.returncode}: {completed.stderr.decode('utf-8', 'replace')}")
    return completed.stdout.decode("utf-8")


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


def make_home(folder: Path, environment: dict[str, str]) -> Path:
    """한 쪽의 홈 — PM 홈 git, board git(티켓·묶음 기록 `C-gen`·areas.md), 코드 bare `.repos/code.git`(사본 규칙이 든 `info/exclude`)와
    슬롯 `work/code_1`(task t1 대여, 검증 none). 두 판이 같은 명령으로 따로 만든다."""
    home = folder / "H"
    board = home / ".project_manager" / "board"
    tickets = board / "tickets"
    for status in ("open", "claimed", "blocked", "done", "discarded", ".drafts", "clusters"):
        write(tickets / status / ".gitkeep", "")
    for ticket, status in TICKETS:
        write(tickets / status / f"{ticket}-t.md", spec_text(ticket, status))
    write(tickets / ".drafts" / f"{DRAFT}-t.md", spec_text(DRAFT, "draft"))
    members = "".join(f"- {ticket}\n" for ticket in ("T-0001", "T-0002", "T-0003", "T-0005", DRAFT))
    write(tickets / "clusters" / "C-gen.md", f"---\nid: C-gen\ntickets:\n{members}{BUDGET}---\n# C-gen\n")
    write(board / "areas.md", AREAS_HEADER)
    write(home / ".project_manager" / ".local" / "worktree-leases.json", LEASES)
    write(home / ".gitignore", "work/\n.repos/\n.project_manager/board/\n.project_manager/.local/\n")
    engine_pin.write_engine_pin(home)
    git(board, ["init", "-q"], environment)
    git(board, ["add", "-A"], environment)
    git(board, ["commit", "-q", "-m", "board init"], environment)
    git(home, ["init", "-q"], environment)
    git(home, ["add", "-A"], environment)
    git(home, ["commit", "-q", "-m", "home"], environment)
    source = folder / "src"
    write(source / "x.py", "x = 1\n")
    git(source, ["init", "-q"], environment)
    git(source, ["add", "-A"], environment)
    git(source, ["commit", "-q", "-m", "init"], environment)
    bare = home / ".repos" / "code.git"
    git(folder, ["clone", "-q", "--bare", str(source), str(bare)], environment)
    write(bare / "info" / "exclude", EXCLUDE)
    git(bare, ["worktree", "add", "-q", "-b", "task/t1", str(home / "work" / "code_1"), "main"], environment)
    return home.resolve()


RUN_FIELD_RE = re.compile(r'"run_id": "([0-9a-f]{32})"')


def normalizer(home: Path):
    """홈 경로·run_id·커밋 해시·UTC 시각을 자리표시로 바꾸고 줄마다 사본 목록과 슬롯 상태 줄을 바뀐 글 차례로 다시 정렬한다. run_id 는 기록 행의
    `run_id` 칸에 처음 나온 차례(준비한 차례)로 `<RUN1>`·`<RUN2>` 이다(사본 목록은 무작위 run_id 의 글 차례라 그 차례를 쓰지 않는다)."""

    def norm(text: str) -> str:
        runs: dict[str, str] = {}
        for match in RUN_FIELD_RE.finditer(text):
            runs.setdefault(match.group(1), f"<RUN{len(runs) + 1}>")
        for shown in (str(home), home.as_posix()):
            text = text.replace(json.dumps(shown, ensure_ascii=False)[1:-1], "{홈}").replace(shown, "{홈}")
        text = SHA_RE.sub("<SHA>", text)
        text = RUN_ID_RE.sub(lambda match: runs.get(match.group(0), "<RUN?>"), text)
        text = TIME_RE.sub("<TIME>", text)
        lines = []
        for line in text.splitlines():
            row = json.loads(line)
            row["state"]["copies"].sort()
            row["state"]["slot_status"] = "".join(sorted(row["state"]["slot_status"].splitlines(keepends=True)))
            lines.append(json.dumps(row, ensure_ascii=False, sort_keys=True))
        return "\n".join(lines)

    return norm


def run_side(argv: list[str], cwd: Path, environment: dict[str, str]) -> str:
    completed = subprocess.run(argv, cwd=cwd, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise SystemExit(f"구동기 실패 rc={completed.returncode}: {argv}\n{completed.stderr.decode('utf-8', 'replace')}")
    return completed.stdout.decode("utf-8")


def compare_dprep(work: Path, tools: Path, rust_driver: Path, environment: dict[str, str], row_for) -> tuple[int, int, bool]:
    """묶음마다 두 판의 단계 줄을 하나씩, 끝 상태를 한 번 맞댄다. (단계 수, 같은 단계 수, 끝 상태가 모두 같은가) 를 돌려준다.
    D7(돌려받고 자리가 없는 사본의 다시 실행 글)처럼 결정으로 달라진 동작은 단계에 넣지 않는다(알려진 차이 규칙을 더하지 않는다,
    설계 9.4절). 그 동작은 `crates/pm-infra/tests/delegate_copy_flow.rs` 가 본다."""
    if not rust_driver.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {rust_driver}")
    folder = work / "dprep"
    total = same = 0
    ends_equal = True
    for index, bundle in enumerate(BUNDLES):
        texts = {}
        for side in ("py", "rs"):
            root = folder / f"{index}-{side}"
            root.mkdir(parents=True)
            home = make_home(root, environment)
            out = root / "out.jsonl"
            if side == "py":
                argv = [sys.executable, "-B", str(Path(__file__).resolve()), str(tools)]
            else:
                argv = [str(rust_driver)]
            run_side([*argv, "--home", str(home), "--bundle", bundle, "--out", str(out)], root, environment)
            texts[side] = normalizer(home)(out.read_text(encoding="utf-8")).splitlines()
        python_lines, rust_lines = texts["py"], texts["rs"]
        for position in range(max(len(python_lines), len(rust_lines))):
            python_line = python_lines[position] if position < len(python_lines) else ""
            rust_line = rust_lines[position] if position < len(rust_lines) else ""
            step = json.loads(python_line or rust_line)["step"]
            total += 1
            equal = python_line == rust_line
            same += equal
            row_for(f"{bundle} · {step}", equal, (python_line.encode("utf-8"), b"", rust_line.encode("utf-8"), b""))
        end_python = python_lines[-1] if python_lines else ""
        end_rust = rust_lines[-1] if rust_lines else ""
        end_python_state = json.loads(end_python)["state"] if end_python else None
        end_rust_state = json.loads(end_rust)["state"] if end_rust else None
        ends_equal &= end_python_state == end_rust_state and end_python_state is not None
        row_for(f"{bundle} · 끝 상태", end_python_state == end_rust_state,
                (end_python.encode("utf-8"), b"", end_rust.encode("utf-8"), b""))
    return total, same, ends_equal


# ── 구동기 ──────────────────────────────────────────────────────────────


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("tools", type=Path)
    parser.add_argument("--home", type=Path, required=True)
    parser.add_argument("--bundle", required=True, choices=BUNDLES)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args()
    sys.path.insert(0, str(arguments.tools))
    from pm_engine.app import delegate_collect, delegate_prepare  # noqa: E402
    from pm_engine.domain import delegate_errors  # noqa: E402
    from pm_engine.infra import delegate_records, pm_paths  # noqa: E402

    root = arguments.home.resolve()
    home = pm_paths.home_at(root)
    slot = root / "work" / "code_1"
    cwd = pm_paths._repo_root_for_cwd(slot)
    board = root / ".project_manager" / "board"
    lines: list[str] = []
    plans: dict[str, Path] = {}

    def state() -> dict:
        rounds_dir = board / "tickets" / "rounds"
        rounds = []
        if rounds_dir.is_dir():
            for path in sorted(rounds_dir.rglob("*.md")):
                rounds.append([path.relative_to(rounds_dir).as_posix(), path.read_bytes().decode("utf-8")])
        record = root / ".project_manager" / ".local" / "delegate-rounds.jsonl"
        records = [json.loads(line) for line in record.read_text(encoding="utf-8").splitlines()] if record.exists() else []
        copies = []
        copy_root = slot / COPY_ROOT
        if copy_root.is_dir():
            for path in sorted(copy_root.rglob("*")):
                info = path.lstat()
                kind = "dir" if stat.S_ISDIR(info.st_mode) else "file"
                copies.append([path.relative_to(copy_root).as_posix(), kind, oct(stat.S_IMODE(info.st_mode)) if os.name != "nt" else ""])
        return {
            "board_log": run_git(board, "log", "--format=%s").splitlines(),
            "copies": copies,
            "records": records,
            "rounds": rounds,
            "slot_log": run_git(slot, "log", "--format=%s").splitlines(),
            "slot_status": run_git(slot, "status", "--porcelain", "--untracked-files=all"),
        }

    def run_git(cwd_: Path, *args: str) -> str:
        return subprocess.run(["git", "-C", str(cwd_), *args], capture_output=True, stdin=subprocess.DEVNULL).stdout.decode("utf-8")

    def step(name: str, function) -> None:
        out, err = io.StringIO(), io.StringIO()
        row: dict = {"step": name}
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                row["value"] = function()
            except delegate_errors.DelegateError as exc:
                row.update({"raise": "DelegateError", "text": str(exc)})
        row["stdout"] = out.getvalue().splitlines()
        row["stderr"] = err.getvalue().splitlines()
        row["state"] = state()
        lines.append(json.dumps(row, ensure_ascii=False, sort_keys=True))

    def prepare(key: str, ticket: str, role: str, reopen=None):
        def run():
            plan = delegate_prepare.prepare_ticket_copy(home, ticket=ticket, role=role, cwd=cwd, reopen_ordinal=reopen)
            plans[key] = plan.path
            return {"copy": str(plan.path), "next_finding_id": plan.next_finding_id, "ordinal": plan.ordinal, "run_dir": str(plan.run_dir)}
        return run

    def prepare_cluster(key: str, tickets, role: str):
        def run():
            plan = delegate_prepare.prepare_cluster_copy(home, cluster="C-gen", tickets=tickets, role=role, cwd=cwd)
            for item in plan.rounds:
                plans[f"{key}:{item.ticket}"] = item.path
            plans[key] = plan.run_dir
            return [{"copy": str(item.path), "next_finding_id": item.next_finding_id, "ordinal": item.ordinal, "ticket": item.ticket}
                    for item in plan.rounds]
        return run

    def collect(key: str):
        def run():
            result = delegate_collect.collect_ticket_copy(home, copy_path=plans[key], cwd=cwd)
            return {"changed": result.changed, "sync_ready": result.sync_ready}
        return run

    def collect_path(path: Path):
        def run():
            result = delegate_collect.collect_ticket_copy(home, copy_path=path, cwd=cwd)
            return {"changed": result.changed, "sync_ready": result.sync_ready}
        return run

    def collect_run(key: str):
        def run():
            outcomes = delegate_collect.collect_cluster_copy(home, run_dir=plans[key], cwd=cwd)
            return [{"copy": str(item.copy), "refusal": item.refusal, "ticket": item.ticket,
                     "changed": None if item.result is None else item.result.changed} for item in outcomes]
        return run

    def abandon(key: str, assume_dead: bool, superseded=None, discard=None):
        def run():
            result = delegate_prepare.abandon_ticket_copy(home, copy_path=plans[key], cwd=cwd, assume_dead=assume_dead,
                                                          superseded_by_ordinal=superseded, discard_reason=discard)
            return {"board_removed": result.board_removed, "changed": result.changed, "converged": result.converged,
                    "run_dir_removed": result.run_dir_removed, "sync_ready": result.sync_ready}
        return run

    def copies(ticket=None, uncollected=False):
        def run():
            return delegate_records.ticket_copy_records(root, ticket=ticket, uncollected=uncollected)
        return run

    def fill(key: str, text: str) -> None:
        path = plans[key]
        path.write_bytes(path.read_bytes() + text.encode("utf-8"))

    def set_lease(verify: str | None) -> None:
        (root / ".project_manager" / ".local" / "worktree-leases.json").write_bytes(lease_text(verify).encode("utf-8"))

    def put_no_tests_contract(key: str) -> None:
        text = plans[key].read_bytes().decode("utf-8")
        start = text.index("```pm-architect-tests-v1")
        end = text.index("```\n", start + 3) + 4
        plans[key].write_bytes((text[:start] + NO_TESTS_CONTRACT + text[end:]).encode("utf-8"))

    def developer_output(key: str) -> None:
        text = plans[key].read_bytes().decode("utf-8") + "\n## 산출\n- developer 실측\n"
        text = text.replace("- 결과: <rc=0 · 실행 결과 요약>", "- 결과: rc=0 · fixture green")
        plans[key].write_bytes(text.encode("utf-8"))

    def review_output(key: str) -> None:
        header = plans[key].read_bytes().decode("utf-8").partition("\n")[0]
        plans[key].write_bytes((header + REVIEW_PASS).encode("utf-8"))

    bundle = arguments.bundle
    if bundle == "M08 준비":
        step("architect 준비", prepare("a1", "T-0001", "architect"))
        step("순서 밖 architect", prepare("x", "T-0001", "architect"))
        step("blocked 거절", prepare("x", "T-0003", "architect"))
        step("discarded 거절", prepare("x", "T-0005", "architect"))
        step("없는 티켓", prepare("x", "T-0099", "architect"))
        step("다시 열기 없는 순번", prepare("x", "T-0001", "architect", 5))
        step("다시 열기 다른 역할", prepare("x", "T-0001", "developer", 1))
        step("다시 열기", prepare("r1", "T-0001", "architect", 1))
        step("draft architect", prepare("d1", DRAFT, "architect"))
        step("draft developer 거절", prepare("x", DRAFT, "developer"))
        step("지원하지 않는 역할", prepare("x", "T-0002", "researcher"))
        exclude = root / ".repos" / "code.git" / "info" / "exclude"
        exclude.write_bytes(b"")
        step("bare 규칙 없음", prepare("x", "T-0002", "architect"))
        exclude.write_bytes(EXCLUDE.encode("utf-8"))
        record = board / "tickets" / "clusters" / "C-gen.md"
        moved = record.with_name("C-gen.moved")
        record.rename(moved)
        step("묶음 기록 없음", prepare("x", "T-0002", "architect"))
        moved.rename(record)
        step("묶음 준비", prepare_cluster("c1", ["T-0002"], "architect"))
        ignore = slot / ".project_manager" / ".gitignore"
        ignore.write_bytes(b"!.local/\n")
        step("슬롯 .gitignore 부정", prepare("x", "T-0002", "developer"))
        ignore.unlink()
        step("developer 준비", prepare("v1", "T-0001", "developer"))
        step("code-reviewer 준비", prepare("w1", "T-0001", "code-reviewer"))
    elif bundle == "M09 빈 양식 돌려받기":
        step("architect 준비", prepare("a1", "T-0001", "architect"))
        step("빈 양식 돌려받기", collect("a1"))
        plans["a1"].write_bytes(plans["a1"].read_bytes().replace(b"\n", b"\r\n"))
        step("CRLF 빈 양식", collect("a1"))
        step("developer 준비", prepare("v1", "T-0001", "developer"))
        step("developer 빈 양식 돌려받기", collect("v1"))
        step("architect 다시 열기", prepare("r1", "T-0001", "architect", 1))
        step("다시 연 라운드 돌려받기", collect("r1"))
    elif bundle == "M10 채운 양식 돌려받기":
        step("architect 준비", prepare("a1", "T-0001", "architect"))
        fill("a1", "\n설계 산출.\n")
        step("architect 돌려받기", collect("a1"))
        step("developer 준비", prepare("v1", "T-0001", "developer"))
        fill("v1", "\n구현 보고.\n")
        (slot / "x.py").write_bytes(b"x = 2\n")
        step("developer 돌려받기", collect("v1"))
        step("리뷰 준비", prepare_cluster("rv", ["T-0001"], "code-reviewer"))
        step("묶음 준비", prepare_cluster("c1", ["T-0002"], "architect"))
        fill("c1:T-0002", "\n설계 둘.\n")
        step("묶음 돌려받기", collect_run("c1"))
        review_output("rv:T-0001")
        (slot / "x.py").write_bytes(b"x = 5\n")
        step("리뷰 슬롯 변경 거절", collect("rv:T-0001"))
        (slot / "x.py").write_bytes(b"x = 2\n")
        step("리뷰 돌려받기", collect("rv:T-0001"))
        set_lease("command: true")
        step("명령 검증 계약 없음 developer 준비", prepare("x", "T-0002", "developer"))
    elif bundle == "M11 조회":
        step("architect 준비", prepare("a1", "T-0001", "architect"))
        fill("a1", "\n설계.\n")
        step("돌려받기", collect("a1"))
        step("둘째 준비", prepare("a2", "T-0002", "architect"))
        step("놓기", abandon("a2", True))
        step("다시 준비", prepare("a3", "T-0002", "architect"))
        step("조회 전체", copies())
        step("조회 돌려받지 않음", copies(uncollected=True))
        step("조회 티켓", copies(ticket="T-0001"))
    elif bundle == "놓기":
        step("architect 준비", prepare("a1", "T-0001", "architect"))
        step("증거 없음", abandon("a1", False))
        step("종료 확인 놓기", abandon("a1", True))
        step("다시 실행", abandon("a1", True))
        step("다시 준비", prepare("a2", "T-0001", "architect"))
        fill("a2", "\n산출.\n")
        step("산출 있음", abandon("a2", True))
        step("선언 둘", abandon("a2", True, 2, "사유"))
        step("여러 줄 사유", abandon("a2", True, None, "a\nb"))
        step("없는 대체 순번", abandon("a2", True, 4))
        step("폐기", abandon("a2", True, None, "잘못된 방향"))
        step("놓은 사본 돌려받기", collect("a2"))
        step("둘째 준비", prepare("b1", "T-0002", "architect"))
        fill("b1", "\n설계.\n")
        step("돌려받기", collect("b1"))
        step("돌려받은 사본 놓기", abandon("b1", True))
        step("developer 준비", prepare("d1", "T-0001", "developer"))
        step("code-reviewer 준비", prepare("r1", "T-0001", "code-reviewer"))
        step("중간 순번 놓기", abandon("d1", True))
        review_output("r1")
        step("대체 순번 놓기", abandon("r1", True, 1))
        step("셋째 준비", prepare("e1", "T-0002", "developer"))
        remove_tree(plans["e1"].parent)
        (board / "tickets" / "rounds" / "T-0002" / "02-developer.md").unlink()
        step("자산 둘 다 없음", abandon("e1", True))
        step("자산 둘 다 없음 폐기", abandon("e1", True, None, "커밋 전 사고"))
    elif bundle == "거절과 지우기":
        step("architect 준비", prepare("a1", "T-0001", "architect"))
        stranger = slot / "stranger.md"
        stranger.write_bytes(b"x\n")
        step("준비 안 한 경로", collect_path(stranger))
        stranger.unlink()
        fill("a1", "\n설계.\n")
        board_round = board / "tickets" / "rounds" / "T-0001" / "01-architect.md"
        kept = board_round.read_bytes()
        board_round.unlink()
        step("board 라운드 없음", collect("a1"))
        board_round.write_bytes(kept)
        step("다른 티켓 자리", collect_path(plans["a1"].parent.parent / "T-0002" / "01-architect.md"))
        step("되살린 뒤 돌려받기", collect("a1"))
        step("developer 준비", prepare("v1", "T-0001", "developer"))
        developer_output("v1")
        set_lease(None)
        step("검증 정하지 않음 멈춤", collect("v1"))
        set_lease("command: true")
        step("명령 검증 architect 준비", prepare("a2", "T-0002", "architect"))
        put_no_tests_contract("a2")
        step("시험 없음 사유 계약 돌려받기", collect("a2"))
        step("명령 검증 developer 준비", prepare("v2", "T-0002", "developer"))
        developer_output("v2")
        if os.name != "nt":
            os.chmod(plans["v2"].parent / "rounds", 0o500)
        step("명령 검증 developer 돌려받기(읽기 전용 run-dir 지우기)", collect("v2"))
    arguments.out.write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main())
