"""두 판 대조의 4단계 하위 명령 사례(R4-04 설계 표 11-4, M15~M29) — 홈 B 의 쓰는 명령 시나리오로 돈다.

`cluster new|show`, `section-add`, `regression run|check`, `live-test record|check` 를 `board_cmd_cases.step` 꼴로 낸다. 검증 명령·라이브
시험 명령·플랫폼 칸은 홈 뿌리에 쓰는 가짜 스크립트(`fakeverify.py`)를 `"<sys.executable>" -B "<스크립트>" <모드>` 로 부른다(두 판이 같은
명령 글을 받는다). 실행 중 커밋은 `FIXED_IDENTITY` 환경이라 두 판의 해시가 같다. 규칙은 기존 "줄 끝", "엔진 오류 줄", "인자 해석 오류
문구" 만 쓴다. 설계의 다른 동작(D1~D11) 입력은 넣지 않는다.
"""
import json
import subprocess
import sys
from pathlib import Path

import board_cmd_cases

step = board_cmd_cases.step
TASK = "t1"
SLOT = "work/code_1"
AREAS = ".project_manager/board/areas.md"
LOCAL_CONF = ".project_manager/local.conf"
LEASES = ".project_manager/.local/worktree-leases.json"
ROUNDS_RECORD = ".project_manager/.local/review_rounds.json"
SCRIPT = "fakeverify.py"
SECTION_TICKET = "T-0100"
# 설계 근거가 없는 티켓(design: required, 설계 절 없음, architect 라운드 없음) — developer 라운드 거절 갈래.
NO_DESIGN_TICKET = "T-0101"
# 다른 다중 묶음에 속하지 않은 새 티켓(M17 의 셋째 발행) — 부모 기록 판정 갈래의 멤버.
PARENT_CASE_TICKET = "T-0009"
FAKE_SCRIPT = '''import json, os, subprocess, sys
mode = sys.argv[1]
def marker(**changes):
    data = {"platform": os.environ["PM_QA_PLATFORM"], "head": os.environ["PM_QA_EXPECTED_HEAD"], "status": "pass", "collected": 3}
    data.update(changes)
    return "PM_QA_RESULT_V1=" + json.dumps(data)
if mode == "fail":
    sys.exit(3)
if mode == "commit":
    subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "during-run"], check=True)
elif mode == "unset-hooks":
    subprocess.run(["git", "config", "--unset", "core.hooksPath"], check=True)
elif mode == "env":
    # 물려받은 표준 출력에 바이트로 쓴다(Windows 텍스트 출력의 CRLF 가 두 판 출력에 그대로 남아 줄 끝 규칙과 엇갈리지 않게).
    line = "PYTHONUTF8=" + os.environ.get("PYTHONUTF8", "") + " PYTHONIOENCODING=" + os.environ.get("PYTHONIOENCODING", "")
    sys.stdout.buffer.write(line.encode() + b"\\n")
elif mode == "platform":
    print(marker())
elif mode == "platform-empty":
    print(marker(collected=0))
elif mode == "platform-twice":
    print(marker())
    print(marker())
elif mode == "platform-broken":
    print("PM_QA_RESULT_V1={broken")
elif mode == "platform-duplicate":
    print('PM_QA_RESULT_V1={"platform": "x", ' + marker()[len("PM_QA_RESULT_V1={"):])
'''
SECTION_SPEC = (
    "---\nid: T-0100\ntitle: 라운드 자리\nstatus: open\nclaimed_by: null\nestimate: medium\ndesign: done\n---\n\n"
    "# T-0100 — 라운드 자리\n\n## 목표\n라운드를 연다.\n\n## 인터페이스\n명령 하나.\n\n## 결정\n파일 하나.\n\n"
    "## 설계\n- **경계 실측**: 픽스처\n- **불변식**: 범위 밖\n- **표면 상한**: 1건\n- **테스트 전략**: 정상·실패\n\n"
    "## 완료 조건 (Definition of Done)\n- [ ] 검증\n\n## 참고\n- 없음\n"
)
NO_DESIGN_SPEC = (
    "---\nid: T-0101\ntitle: 설계 없는 자리\nstatus: open\nclaimed_by: null\nestimate: medium\ndesign: required\n---\n\n"
    "# T-0101 — 설계 없는 자리\n\n## 목표\n구현 라운드를 연다.\n\n## 인터페이스\n명령 하나.\n\n## 결정\n파일 하나.\n\n"
    "## 완료 조건 (Definition of Done)\n- [ ] 검증\n\n## 참고\n- 없음\n"
)
MUST_FIX_RECORD = json.dumps({"T-0001": {"count": 1, "confirm_fix": 0, "rounds": [
    {"sequence": 1, "verdict": 1, "must_fix": 2, "suggestions": 0, "started_at": "2026-08-01T00:00:01+00:00",
     "target_rev": "sha256:" + "a" * 64, "ts": "2026-08-01T01:00:01+00:00"}]}})


class Home:
    """시나리오를 만들 때 읽는 홈 B 의 값(areas.md 행, 슬롯 HEAD, 대여 기록)."""

    def __init__(self, home: Path):
        self.home = home
        areas = (home / AREAS).read_text(encoding="utf-8").splitlines()
        self.code_row = next(line for line in areas if line.startswith("| code |"))
        self.home_row = next(line for line in areas if line.startswith(f"| {home.name} |"))
        self.head = subprocess.run(["git", "-C", str(home / SLOT), "rev-parse", "HEAD"], capture_output=True, text=True,
                                   check=True).stdout.strip()
        self.leases = json.loads((home / LEASES).read_text(encoding="utf-8"))

    def command(self, mode: str) -> str:
        return f'"{sys.executable}" -B "{self.home / SCRIPT}" {mode}'

    def row(self, row: str, verify: str) -> str:
        cells = row.split("|")
        cells[4] = f" {verify} "
        return "|".join(cells)

    def verify(self, value: str, previous: str = "") -> list:
        """`code` 행의 verify 칸을 `previous` 에서 `value` 로 바꾸는 준비."""
        return ["replace", AREAS, self.row(self.code_row, previous), self.row(self.code_row, value)]

    def script(self) -> list:
        return ["write", SCRIPT, FAKE_SCRIPT]

    def live(self, mode: str) -> list:
        return ["append", LOCAL_CONF, f"qa.live.cmd={self.command(mode)}\n"]

    def platforms(self, *cells: tuple[str, str]) -> list:
        text = f"qa.platforms={','.join(name for name, _ in cells)}\n"
        text += "".join(f"test.{name}.cmd={self.command(mode)}\n" for name, mode in cells)
        return ["write", f"{SLOT}/.project_manager/local.conf", text]

    def second_slot_leases(self, verify: str | None = None) -> str:
        rows = [dict(row) for row in self.leases["leases"]]
        second = {"slot": "work/code_2", "repo": "code", "session": "t2", "started": rows[0]["started"], "state": "leased"}
        if verify is not None:
            second["verify"] = verify
        tasks = [*self.leases["tasks"], {"name": "t2", "prefix": None, "session": "", "started": rows[0]["started"]}]
        return json.dumps({"leases": [*rows, second], "tasks": tasks}, ensure_ascii=False, indent=2) + "\n"


def unset_verify(h: Home) -> list[dict]:
    """M15·M16 — 검증 미정, 대상 아님, 표기 오류, 인자 오류."""
    return [
        step("M15 미정 run", "regression", "run", "--task", TASK, before=[h.script()]),
        step("M16 미정 check", "regression", "check", "--task", TASK),
        step("M16 --repo 만", "regression", "check", "--repo", "code"),
        step("M16 --cwd 슬롯", "regression", "check", "--cwd", SLOT),
        step("M16 --task 와 --cwd", "regression", "check", "--task", TASK, "--cwd", "x"),
        step("M16 --cwd 홈", "regression", "check", "--cwd", str(h.home)),
        step("M16 표기 오류", "regression", "check", "--task", TASK, before=[h.verify("bogus")]),
        step("M16 인자 오류 action 없음", "regression"),
        step("M16 인자 오류 action", "regression", "go"),
        step("M16 인자 오류 --slot", "regression", "run", "--slot", "x"),
    ]


def clusters(h: Home) -> list[dict]:
    """M17 — 묶음 조회·만들기·거절."""
    slot_git = ["-C", SLOT]
    return [
        step("M17 show C-gen", "cluster", "show", "C-gen"),
        step("M17 show gen", "cluster", "show", "gen"),
        step("M17 show 없음", "cluster", "show", "nope"),
        step("M17 발행 하나", "new", "묶음 멤버 하나", "--task", TASK),
        step("M17 발행 둘", "new", "묶음 멤버 둘", "--task", TASK, "--touches", "x.py"),
        step("M17 new 성공", "cluster", "new", "pair", "--tickets", "T-0007,T-0008", "--spike", "raw/spikes/x.md",
             "--task", TASK),
        step("M17 new 다시", "cluster", "new", "pair", "--tickets", "T-0007", "--task", TASK),
        step("M17 이름 거절", "cluster", "new", "bad name", "--tickets", "T-0001", "--task", TASK),
        step("M17 task 없음", "cluster", "new", "solo", "--tickets", "T-0002"),
        step("M17 --repo 만", "cluster", "new", "solo", "--tickets", "T-0002", "--repo", "code"),
        step("M17 ID 형식", "cluster", "new", "solo", "--tickets", "nope", "--task", TASK),
        step("M17 빈 --tickets", "cluster", "new", "solo", "--tickets", "", "--task", TASK),
        step("M17 없는 티켓", "cluster", "new", "solo", "--tickets", "T-9999", "--task", TASK),
        step("M17 discarded 멤버", "cluster", "new", "solo", "--tickets", "T-0005", "--task", TASK),
        step("M17 다른 묶음 멤버", "cluster", "new", "solo", "--tickets", "T-0001", "--task", TASK),
        step("M17 분리 HEAD", "cluster", "new", "detached", "--tickets", "T-0002", "--task", TASK,
             before=[["home-git", *slot_git, "checkout", "-q", "--detach"]]),
        step("M17 발행 셋", "new", "부모 기록 멤버", "--task", TASK),
        step("M17 부모 기록 없는 브랜치", "cluster", "new", "orphan", "--tickets", PARENT_CASE_TICKET, "--task", TASK,
             before=[["home-git", *slot_git, "checkout", "-q", TASK], ["home-git", *slot_git, "branch", "task/orphan"]]),
        step("M17 부모 기록 반쪽", "cluster", "new", "half", "--tickets", PARENT_CASE_TICKET, "--task", TASK,
             before=[["home-git", *slot_git, "branch", "task/half"],
                     ["home-git", *slot_git, "config", "branch.task/half.pm-parent", TASK]]),
        step("M17 인자 오류", "cluster", "new", "x"),
    ]


def regression_records(h: Home) -> list[dict]:
    """M18~M21 — 기록, check, stale, red, 실행 중 커밋."""
    pass_, fail, commit, env = (h.command(mode) for mode in ("pass", "fail", "commit", "env"))
    return [
        step("M18 run", "regression", "run", "--task", TASK, before=[h.script(), h.verify(f"command: {pass_}")]),
        step("M19 check", "regression", "check", "--task", TASK),
        step("M19 check --cwd 슬롯", "regression", "check", "--cwd", SLOT),
        step("M20 새 커밋 뒤 check", "regression", "check", "--task", TASK,
             before=[["home-git", "-C", SLOT, "commit", "-q", "--allow-empty", "-m", "next"]]),
        step("M21 fail run", "regression", "run", "--task", TASK,
             before=[h.verify(f"command: {fail}", f"command: {pass_}")]),
        step("M21 RED check", "regression", "check", "--task", TASK),
        step("M21 실행 중 커밋", "regression", "run", "--task", TASK,
             before=[h.verify(f"command: {commit}", f"command: {fail}")]),
        step("M18 env 모드", "regression", "run", "--task", TASK,
             before=[h.verify(f"command: {env}", f"command: {commit}")]),
        step("M20 명령 바뀐 뒤 check", "regression", "check", "--task", TASK,
             before=[h.verify(f"command: {pass_}", f"command: {env}")]),
    ]


def live_check_only() -> list[dict]:
    """M22 — `--rev` 없음, 기록 없음."""
    return [
        step("M22 --rev 없음", "live-test", "check"),
        step("M22 기록 없음", "live-test", "check", "--rev", "abcdef0"),
    ]


def section_add(h: Home) -> list[dict]:
    """M23 — 묶음 기록 없는 open 티켓의 라운드 예약과 거절."""
    spec = ["write", f".project_manager/board/tickets/open/{SECTION_TICKET}-sa.md", SECTION_SPEC]
    return [
        step("M23 architect", "section-add", SECTION_TICKET, "--role", "architect", before=[spec]),
        step("M23 --label", "section-add", SECTION_TICKET, "--role", "architect", "--label", "재설계"),
        step("M23 developer", "section-add", NO_DESIGN_TICKET, "--role", "developer",
             before=[["write", f".project_manager/board/tickets/open/{NO_DESIGN_TICKET}-sa.md", NO_DESIGN_SPEC]]),
        step("M23 묶음 소유", "section-add", "T-0001", "--role", "developer"),
        step("M23 discarded", "section-add", "T-0005", "--role", "architect"),
        step("M23 없는 티켓", "section-add", "T-9999", "--role", "architect"),
        step("M23 빈 이름표", "section-add", SECTION_TICKET, "--role", "architect", "--label", ""),
        step("M23 인자 오류", "section-add", SECTION_TICKET, "--role", "pm"),
    ]


def live_records(h: Home) -> list[dict]:
    """M24~M26 — record, check 의 rev 판정, fail 기록, 미정, 인자 섞임."""
    pass_line = f"qa.live.cmd={h.command('pass')}\n"
    fail_line = f"qa.live.cmd={h.command('fail')}\n"
    return [
        step("M24 record --task", "live-test", "record", "--task", TASK, before=[h.script(), h.live("pass")]),
        step("M24 record --cwd", "live-test", "record", "--cwd", SLOT),
        step("M25 check 전체", "live-test", "check", "--rev", h.head),
        step("M25 check 7자", "live-test", "check", "--rev", h.head[:7]),
        step("M26 check 6자", "live-test", "check", "--rev", h.head[:6]),
        step("M26 다른 커밋", "live-test", "check", "--rev", "0" * 40),
        step("M26 fail record", "live-test", "record", "--cwd", SLOT,
             before=[["replace", LOCAL_CONF, pass_line, fail_line]]),
        step("M26 RED check", "live-test", "check", "--rev", h.head),
        step("M24 미정", "live-test", "record", "--cwd", SLOT, before=[["replace", LOCAL_CONF, fail_line, ""]]),
        step("M24 --cwd 와 --task", "live-test", "record", "--cwd", SLOT, "--task", TASK),
        step("M24 빈 --cwd", "live-test", "record", "--cwd", ""),
    ]


def release_evidence(h: Home) -> list[dict]:
    """M27 — 남은 must-fix, 플랫폼 칸 pass·결과 줄 결함·core stale·플랫폼 기록 빠짐."""
    pass_ = h.command("pass")
    legacy = json.dumps({"head": h.head, "status": "pass", "rc": 0, "ts": "2026-12-10T00:00:00+00:00"})
    return [
        step("M27 must-fix record", "live-test", "record", "--cwd", SLOT,
             before=[h.script(), h.live("pass"), ["write", ROUNDS_RECORD, MUST_FIX_RECORD]]),
        step("M27 must-fix check", "live-test", "check", "--rev", h.head),
        step("M27 core 없음", "live-test", "record", "--cwd", SLOT,
             before=[["write", ROUNDS_RECORD, "{}"], h.platforms(("arm", "platform"))]),
        step("M27 core run", "regression", "run", "--task", TASK, before=[h.verify(f"command: {pass_}")]),
        step("M27 플랫폼 pass", "live-test", "record", "--cwd", SLOT),
        step("M27 플랫폼 pass check", "live-test", "check", "--rev", h.head),
        step("M27 collected 0", "live-test", "record", "--cwd", SLOT, before=[h.platforms(("arm", "platform-empty"))]),
        step("M27 깨진 결과 줄", "live-test", "record", "--cwd", SLOT, before=[h.platforms(("arm", "platform-broken"))]),
        step("M27 결과 줄 둘", "live-test", "record", "--cwd", SLOT, before=[h.platforms(("arm", "platform-twice"))]),
        step("M27 중복 키", "live-test", "record", "--cwd", SLOT, before=[h.platforms(("arm", "platform-duplicate"))]),
        step("M27 플랫폼 기록 빠짐", "live-test", "check", "--rev", h.head,
             before=[h.platforms(("arm", "platform")), ["write", ".project_manager/.local/live-test.json", legacy]]),
        step("M27 core stale", "live-test", "record", "--cwd", SLOT,
             before=[["home-git", "-C", SLOT, "commit", "-q", "--allow-empty", "-m", "next"]]),
    ]


def none_and_walk(h: Home) -> list[dict]:
    """M28 — `none` 값, 대여 슬롯 둘의 순회."""
    pass_ = h.command("pass")
    worktree = ["home-git", "-C", ".repos/code.git", "worktree", "add", "-q", "-b", "t2", str(h.home / "work" / "code_2"), TASK]
    return [
        step("M28 none run", "regression", "run", "--task", TASK, before=[h.script(), h.verify("none")]),
        step("M28 none check", "regression", "check", "--task", TASK),
        step("M28 순회 check 미검증", "regression", "check",
             before=[h.verify(f"command: {pass_}", "none"), worktree, ["write", LEASES, h.second_slot_leases()]]),
        step("M28 순회 run", "regression", "run"),
        step("M28 순회 check green", "regression", "check"),
        step("M28 순회 run skip", "regression", "run"),
        step("M28 한 슬롯 none", "regression", "check", before=[["write", LEASES, h.second_slot_leases("none")]]),
    ]


def broken_sidecar(h: Home) -> list[dict]:
    """M29 — 보호 훅 폴더 꼴(`<뿌리>/.project_manager/.local/repo-hooks/code`)의 뿌리에 두 판의 표지(Python `tools/board.py`, Rust
    `install.json`)가 다 없다(R7-06 설계 12.1절. 빈 첫 줄 사례는 sidecar 가 없어져 지웠다). 두 판 모두 무효이고 글이 같다."""
    root = h.home / "broken-root"
    hooks = root / ".project_manager" / ".local" / "repo-hooks" / "code"
    prepare = [h.script(), h.verify(f"command: {h.command('pass')}"), h.live("pass"),
               ["write", "broken-root/.project_manager/.local/repo-hooks/code/engine-root", f"{root}\n"],
               ["home-git", "-C", SLOT, "config", "core.hooksPath", str(hooks)]]
    return [
        step("M29 regression run", "regression", "run", "--task", TASK, before=prepare),
        step("M29 regression check", "regression", "check", "--task", TASK),
        step("M29 live-test record", "live-test", "record", "--cwd", SLOT),
        step("M29 live-test check", "live-test", "check", "--rev", h.head, "--cwd", SLOT),
    ]


def hooks_path_drift(h: Home) -> list[dict]:
    """M30 — 라이브 명령이 실행 중 슬롯 `core.hooksPath` 를 지우면 증거 다시 확인이 evidence-drift 로 닫는다(F-001). 훅 폴더는 꼴 맞는 자리에
    두고 뿌리에 두 판의 표지를 함께 둔다(R7-06 설계 12.1절)."""
    engine = h.home / "engine-c"
    hooks = engine / ".project_manager" / ".local" / "repo-hooks" / "code"
    prepare = [h.script(), h.verify(f"command: {h.command('pass')}"), h.live("unset-hooks"), h.platforms(("arm", "platform")),
               ["write", "engine-c/.project_manager/tools/board.py", ""],
               ["write", "engine-c/.project_manager/install.json", "{}"],
               ["write", "engine-c/.project_manager/.local/repo-hooks/code/engine-root", f"{engine}\n"],
               ["home-git", "-C", SLOT, "config", "core.hooksPath", str(hooks)]]
    return [
        step("M30 core run", "regression", "run", "--task", TASK, before=prepare),
        step("M30 라이브 중 hooksPath 지움", "live-test", "record", "--cwd", SLOT),
    ]


def scenarios(home: Path) -> list[tuple[str, list[dict]]]:
    """홈 B 의 4단계 하위 명령 시나리오(시나리오마다 떠 둔 홈에서 다시 시작한다)."""
    h = Home(home)
    return [
        ("R4-04 M15·M16 검증 미정", unset_verify(h)),
        ("R4-04 M17 묶음", clusters(h)),
        ("R4-04 M18~M21 회귀 기록", regression_records(h)),
        ("R4-04 M22 라이브 check", live_check_only()),
        ("R4-04 M23 section-add", section_add(h)),
        ("R4-04 M24~M26 라이브 기록", live_records(h)),
        ("R4-04 M27 릴리즈 증거", release_evidence(h)),
        ("R4-04 M28 none·순회", none_and_walk(h)),
        ("R4-04 M29 기록 자리 무효", broken_sidecar(h)),
        ("R4-04 M30 hooksPath 바뀜", hooks_path_drift(h)),
    ]
