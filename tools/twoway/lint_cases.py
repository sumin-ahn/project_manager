"""lint 두 판 대조의 손상 묶음과 `rglob` 순서 사례 (T-1117, `twoway.py` 가 부른다).

- 손상 묶음(설계 표 12-2): 생성 홈 A·B 에 검사마다 finding 을 내는 내용을 `before` 동작으로 넣고 `lint`, `lint --blocking`,
  `refresh`, local.conf 앞에 `\\xff` 한 바이트를 넣은 뒤 `lint` 를 쓰는 명령 시나리오 틀(`board_cmd_cases.run_scenario`)로 두 판에서
  돌린다. Python `lint` 표준 출력에서 표의 종류를 세어 0 인 종류가 있으면 장치 실패다(`dangling-wikilink-scaffold` 는 `.claude/agents`
  가 있는 홈 A 만).
- `rglob` 순서: 작업 폴더에 폴더 이름 `x.md`, 심볼릭 링크 폴더, 3단 하위 폴더, 대문자 `.MD`(Windows 에서만 맞음)를 섞은 나무를
  만들고 Python `Path.rglob("*.md")` 와 Rust 예제 `rglob_order` 의 목록을 바이트로 맞댄다.
"""
import os
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
from board_cmd_cases import step

LINT_DAMAGE_SCENARIO = "lint 손상 묶음"
RGLOB_CASE = "rglob 순서"
WIKI = ".project_manager/wiki"
LOCAL_CONF = ".project_manager/local.conf"
# 표 12-2 의 기대 종류(홈 A·B 공통).
DAMAGE_KINDS = (
    "self-reference", "unknown", "asymmetric", "cycle", "idea-status", "status-done-accum", "dangling-wikilink",
    "unstable-ref", "unstable-ref-advice", "scope-advice", "adr-lifecycle", "adr-author", "adapter-drift",
    "delegate-same-model", "local-conf", "local-conf-unknown-key", "render-leak", "areas-duplicate-repo", "areas-merge-union",
    "round-stray", "round-temporary", "cluster-member-missing", "cluster-duplicate", "legacy-growth-section",
    "open-claimed-contradiction", "codex-delegate-matcher-miss", "local-conf-unreadable",
)
SCAFFOLD_KIND = "dangling-wikilink-scaffold"
SCAFFOLD_DIR = ".claude/agents"
RENDER_TAG = "@render"
STATUS_DONE_ROWS = 31


def ticket(tid: str, extra: str, body: str = "") -> str:
    return f"---\nid: {tid}\ntitle: 손상 {tid}\nstatus: open\n{extra}---\n# {tid}\n{body}"


def areas_rel(home: Path) -> str:
    """등록부 자리(board 분리 홈은 board 안, 아니면 `.project_manager/areas.md`)."""
    board = board_cmd_cases.board_folder(home)
    inside = board / "areas.md"
    return (inside if board.name == "board" else home / ".project_manager" / "areas.md").relative_to(home).as_posix()


def union_rel(home: Path) -> str:
    """union 선언 파일 자리(board 분리 홈은 board 의 `.gitattributes`, 아니면 뿌리의 `.gitattributes`)."""
    board = board_cmd_cases.board_folder(home)
    return (board / ".gitattributes" if board.name == "board" else home / ".gitattributes").relative_to(home).as_posix()


def render_target(home: Path) -> str:
    """루트 engine.manifest 의 `@render` 폴더 가운데 홈에 있는 첫 폴더 아래 새 파일 자리."""
    manifest = home / ".project_manager" / "engine.manifest"
    for line in manifest.read_text(encoding="utf-8").splitlines():
        words = line.split("#", 1)[0].split()
        if len(words) >= 2 and RENDER_TAG in words[1:] and (home / words[0]).is_dir():
            return f"{words[0]}/zz-lint-leak.md"
    raise RuntimeError(f"@render 폴더가 홈에 없다: {manifest}")


def damage_actions(home: Path) -> list[list]:
    t = board_cmd_cases.tickets_rel(home)
    status_rows = "".join(f"| | m{i} | f{i}.py | ✅ | done |\n" for i in range(STATUS_DONE_ROWS))
    actions = [
        ["write", f"{t}/open/T-0903-dep.md", ticket("T-0903", "depends_on: [T-0903, T-0998]\nblocks: [T-0904]\n")],
        ["write", f"{t}/open/T-0904-dep.md", ticket("T-0904", "depends_on: [T-0905]\n")],
        ["write", f"{t}/open/T-0905-dep.md", ticket("T-0905", "depends_on: [T-0904]\n")],
        ["write", f"{t}/open/T-0901-legacy.md",
         ticket("T-0901", "", "```\n<!-- pm-ticket-section:start x -->\n```\n<!-- pm-ticket-section:start role=x -->\n")],
        ["write", f"{t}/open/T-0902-claimed.md", ticket("T-0902", "claimed_by: someone/main\n")],
        ["write", f"{t}/rounds/stray.txt", "남은 파일\n"],
        ["write", f"{t}/rounds/T-0903/.01-developer.md.tmp", ""],
        ["write", f"{t}/clusters/C-zz.md", "---\nid: C-zz\ntickets: [T-0999, T-0903]\n---\n"],
        ["write", f"{t}/clusters/C-zy.md", "---\nid: C-zy\ntickets: [T-0903]\n---\n"],
        ["write", f"{WIKI}/ideas/open/0901-x.md", "---\nid: idea-0901\nstatus: killed\n---\n# x\n"],
        ["write", f"{WIKI}/status.md", f"# 상태\n\n{status_rows}"],
        ["write", f"{WIKI}/zz-lint-a/a.md",
         "[[ADR-0999]] [[T-9999]] [[idea-0042]] `[[ADR-0998]]` [[ADR-0997|별칭]]\n"],
        ["write", f"{WIKI}/zz-lint-b/a.md", "[[ADR-0999]]\n"],
        ["write", f"{WIKI}/zz-lint-c/a.md", "[[ADR-0999]]\n"],
        ["write", f"{WIKI}/zz-lint-d/a.md",
         "[[ADR-0999]] [x](decisions/0999-x.md) [y](decisions/0901-scope.md) [[0901-scope]] "
         "[t](tickets/open/T-0903-dep.md)\n"],
        ["write", f"{WIKI}/raw/zz-lint/a.md", "[y](decisions/0901-scope.md)\n"],
        ["write", f"{WIKI}/decisions/0901-scope.md", "---\nstatus: amended\nfamily_scope: [a]\n---\n# x\n"],
        ["write", f"{WIKI}/decisions/0902-bad.md",
         "---\nsupersedes: ADR-0999\nauthor: nope\nfamily_scope: 'bad scope'\n---\n# y\n"],
        ["append", LOCAL_CONF, "\n# upstream.seen_rev=옛값\nupstream.seen_rev=0000000000000000000000000000000000000001\n"
                               "delegate.developer.model=same-m\ndelegate.code-reviewer.model=same-m\nsession=s1\n"
                               "zz.unknown=1\n"],
        ["write", render_target(home), "남은 토큰 {{DATE}}\n"],
        ["append", areas_rel(home), "| zz-dup | | | | |\n| zz-dup | | | | |\n"],
        ["write", union_rel(home), "# union 선언 지움\n"],
        ["write", ".project_manager/.local/delegate-channel/codex-observations.jsonl",
         '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}\n'
         '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t2","agent_id":"b"}\n'
         '{"hook_event_name":"PreToolUse","status":"decision_allow","session_id":"s","turn_id":"t2","agent_id":"b"}\n'],
    ]
    if (home / SCAFFOLD_DIR).is_dir():
        actions.append(["write", f"{SCAFFOLD_DIR}/zz-lint.md", "[[ADR-0999]] [[idea-0099]]\n"])
    return actions


def damage_steps(home: Path) -> list[dict]:
    return [
        step("lint", "lint", before=damage_actions(home)),
        step("lint --blocking", "lint", "--blocking"),
        step("refresh", "refresh"),
        step("local.conf UTF-8 아님 lint", "lint", before=[["prepend-hex", LOCAL_CONF, "ff"]]),
    ]


def run_damage(name: str, home: Path, work: Path, places: list[Path], bares: list[Path], environment: dict, judge,
               add_row) -> tuple[int, list[str]]:
    """손상 묶음을 두 판으로 돌린다. (단계 수, Python 출력에 없는 기대 종류) 를 돌려준다."""
    seen: set[str] = set()

    def collect(row: dict, outputs: tuple) -> None:
        for line in outputs[0].decode("utf-8", "replace").splitlines():
            start = line.find("[")
            if start >= 0 and "]" in line[start:]:
                seen.add(line[start + 1:line.index("]", start)])
        add_row(row, outputs)

    bundle = board_cmd_cases.Bundle(work, f"{name}-lint", places)
    try:
        count = board_cmd_cases.run_scenario(name, LINT_DAMAGE_SCENARIO, damage_steps(home), bundle, home, bares,
                                             environment, judge, collect)
    finally:
        bundle.restore()
        bundle.discard()
    expected = [*DAMAGE_KINDS, *([SCAFFOLD_KIND] if (home / SCAFFOLD_DIR).is_dir() else [])]
    return count, [kind for kind in expected if kind not in seen]


# ── rglob 순서 ───────────────────────────────────────────────────────────

def make_rglob_tree(root: Path) -> None:
    """폴더 이름 `x.md`, 심볼릭 링크 폴더, 3단 하위 폴더, 대문자 `.MD` 를 섞은 나무(항목 약 40)."""
    files = ["a.md", "b.txt", "Z.MD", "x.md/inner.md", "x.md/y.md/z.md", "d1/e.md", "d1/f.MD", "d1/d2/g.md",
             "d1/d2/d3/h.md", "d1/d2/d3/i.txt", "d1/d2/d3/d4/j.md", "d1/k.md/l.md", "a2/b2/c2/m.md", "a2/n.md",
             "a2/b2/o.md", "q/r.md", "q/s/t.md", "q/s/u.md", "한글/가.md", "sp ace/v.md", ".hidden/w.md", "q/.x.md"]
    for rel in files:
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("x\n", encoding="utf-8")
    for rel in ["empty.md", "q/s/empty"]:
        (root / rel).mkdir(parents=True, exist_ok=True)
    try:
        os.symlink("d1", root / "link-dir.md", target_is_directory=True)
        os.symlink("../q", root / "a2" / "link-q", target_is_directory=True)
        os.symlink("a.md", root / "link-file.md")
    except OSError:
        if os.name != "nt":
            raise
        # Windows 에서 링크 권한이 없으면 링크 항목 없이 맞댄다.


def compare_rglob(work: Path, environment: dict, rust_example: Path, comparison) -> None:
    root = work / "rglob-tree"
    make_rglob_tree(root)
    python = "".join(f"{path.relative_to(root).as_posix()}\n" for path in root.rglob("*.md")).encode("utf-8")
    rust = subprocess.run([str(rust_example), str(root), ".md"], env=environment, capture_output=True,
                          stdin=subprocess.DEVNULL)
    python_run = subprocess.CompletedProcess(["rglob"], 0, python, b"")
    row = {"home": "rglob", "case": RGLOB_CASE, "rc": [0, rust.returncode]}
    if (0, python, b"") == (rust.returncode, rust.stdout, rust.stderr):
        row["verdict"] = "같음"
    else:
        row.update(verdict="설명 안 된 차이", detail="목록 다름")
    comparison.add(row, (python_run.stdout, python_run.stderr, rust.stdout, rust.stderr))
    lines = python.count(b"\n")
    comparison.require_cases("rglob", RGLOB_CASE, lines)
    print(f"  rglob 순서: 항목 {lines}개, {'같음' if row['verdict'] == '같음' else '다름'}")
    sys.stdout.flush()
