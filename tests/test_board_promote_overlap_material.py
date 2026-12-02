"""발행 시점 touches 겹침 + 가용 슬롯 재료 — `new`/`promote` 판단 지점 (T-0778).

PM 이 판단하는 자리(티켓 분할·병렬 판정)에 그 판단에 필요한 실측이 없었다는 실증(PM 42차)을
엔진으로 닫는다. `new`/`promote` 가 다른 활성·draft 티켓과의 touches 겹침 + 가용(idle) 슬롯 수를
**stderr 재료**로 낸다 — 절대 차단하지 않는다(판정은 PM). 이 파일이 고정하는 기준:

  1. 겹침 1건 이상이면 **내 touch 경로별 집계**(겹침 수 오름차순·경로 상한 8·경로당 ID 상한 6)를
     낸다. 겹침 0이면 슬롯 줄까지 포함해 **전부 침묵**.
  2. 슬롯 수는 슬롯 대여 기록 실측(`lease_store.repo_slot_state_counts`)에서 오고 하드코딩이 아니다.
  3. 좌표 정규화는 `repo_coordinates` 단일 소유자(workspace 없이 lease 매핑) — `work/<repo>_<N>/`
     접두 선언과 무접두 선언이 같은 파일로 만난다.
  4. 자기 자신·done·손상 frontmatter·형식 불명/빈 touches 후보가 있어도 크래시 0·rc 불변.
  5. 이 재료는 **차단하지 않는다** — 겹치는 draft/open 티켓의 `promote`는 rc==0 이다.
  6. board 비-git(legacy) 구성에서도 재료가 나온다.

hermetic: board.py 의 경로 전역은 import 시점에 실 repo 로 굳으므로 tmp 홈으로 대상 저장소를 바꿔 끼운다.
"""
from __future__ import annotations

from pm_engine.cli import board_ticket


from pm_engine.app import cluster_binding


from pm_engine.app import cluster_binding


from pm_engine.app import cluster_binding


import argparse
import importlib.util
import json
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from conftest import target_repo_board_module, bind_product_cluster, ensure_product_slot
from pm_engine.infra import pm_paths, ticket_store

from pm_engine.infra import ticket_store

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"

requires_git = pytest.mark.skipif(
    shutil.which("git") is None, reason="git 바이너리 부재 — 실 git 통합 케이스 skip.")

_GIT_IDENTITY = {
    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
}


def _load_board():
    spec = importlib.util.spec_from_file_location(
        "board_overlap_material", TOOLS / "board.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _git(argv, cwd):
    return subprocess.run(["git", *argv], cwd=str(cwd), capture_output=True,
                          text=True, encoding="utf-8", errors="replace", check=False)


def _write_records(mod, *leases):
    """슬롯 대여 기록 파일에 엔트리를 직접 쓴다(worktree_pool atomic write 와 같은 스키마) —
    `tests/test_board_per_repo.py` 의 `_write_records`/`_lease_row` 패턴과 같은 방식."""
    pm_paths.leases_file(pm_paths.home_at(mod.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(mod.REPO)).write_text(json.dumps({"leases": list(leases)}), encoding="utf-8")


def _lease_row(*, slot, repo, state="leased", session="s"):
    return {"slot": slot, "repo": repo, "branch": None, "session": session,
            "started": "t", "state": state}


def _register_slot(root: Path, *, slot: str = "work/demo_1", repo: str = "demo") -> Path:
    """슬롯 대여 기록에 지속 slot↔repo 매핑을 심고 그 worktree 디렉터리를 만든다(T-0776 패턴 재사용)."""
    record_path = root / ".project_manager" / ".local" / "worktree-leases.json"
    record_path.parent.mkdir(parents=True, exist_ok=True)
    record_path.write_text(
        json.dumps({"leases": [{"slot": slot, "repo": repo, "state": "leased"}]}),
        encoding="utf-8")
    path = root / slot
    path.mkdir(parents=True, exist_ok=True)
    return path


def _seed(mod, status: str, tid: str, touches, **extra) -> Path:
    """활성/draft 후보 티켓 하나를 `tickets_dir()/<status>` (또는 `.drafts`)에 직접 심는다."""
    directory = pm_paths.drafts_dir(pm_paths.home_at(mod.REPO)) if status == "draft" else (pm_paths.tickets_dir(pm_paths.home_at(mod.REPO)) / status)
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{tid}-x.md"
    fm = {"id": tid, "title": "x", "status": status, "touches": touches,
          "depends_on": [], "blocks": [], "tags": []}
    fm.update(extra)
    ticket_store.dump_ticket(path, fm, "# x\n\n## 목표\nx\n")
    return path


@pytest.fixture
def retargeted(tmp_path, monkeypatch):
    """board-git 없이 헬퍼 함수만 태우는 tmp 홈."""
    mod = _load_board()
    target_repo_board_module(mod, tmp_path, monkeypatch)
    (tmp_path / ".project_manager" / "board" / "tickets").mkdir(parents=True)
    return mod


# ════════════════════════════════════════════════════════════════════════
# 1. 겹침 집계 — 경로별 오름차순·상한 8/6·자기 제외·done 제외·fail-soft
# ════════════════════════════════════════════════════════════════════════

def test_no_candidates_is_silent_even_with_resolved_records(retargeted):
    """겹침 0 — 슬롯 줄까지 전부 침묵(다른 티켓이 아예 없어도 헤더가 안 나온다)."""
    _write_records(retargeted, _lease_row(slot="work/demo_1", repo="demo", state="idle"))
    retargeted.REPO = retargeted.REPO  # no-op(가독)
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert lines == []


def test_overlapping_ticket_is_reported_with_id_and_count(retargeted):
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert lines[0] == cluster_binding._PUBLISH_OVERLAP_HEADER
    assert any("tools/x.py" in ln and "T-0002" in ln and "1건" in ln for ln in lines)


def test_self_id_is_excluded(retargeted):
    """방금 만든 티켓 자신은 후보에서 빠진다(자기 자신과는 항상 겹치므로 제외하지 않으면 오탐)."""
    _seed(retargeted, "open", "T-0001", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert lines == []


def test_done_status_is_not_a_candidate(retargeted):
    _seed(retargeted, "done", "T-0002", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert lines == []


def test_draft_status_is_a_candidate(retargeted):
    """draft 는 board.md·list·board-git 어디에도 안 보이지만 좌표를 이미 점유한다."""
    _seed(retargeted, "draft", "T-0002", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("T-0002" in ln for ln in lines)


def test_corrupted_candidate_frontmatter_is_skipped_fail_soft(retargeted, capsys):
    """손상 frontmatter 후보 1건이 있어도 나머지 판정은 계속되고 크래시하지 않는다."""
    bad = pm_paths.tickets_dir(pm_paths.home_at(retargeted.REPO)) / "open" / "T-bad-x.md"
    bad.parent.mkdir(parents=True, exist_ok=True)
    bad.write_text("not: [valid yaml\n---\nbody", encoding="utf-8")
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("T-0002" in ln for ln in lines)


def test_candidate_with_unclear_touches_format_is_dropped_not_crashed(retargeted):
    """후보 touches 가 리스트가 아닌 스칼라(형식 불명)면 그 후보만 조용히 빠진다."""
    path = pm_paths.tickets_dir(pm_paths.home_at(retargeted.REPO)) / "open" / "T-0002-x.md"
    path.parent.mkdir(parents=True, exist_ok=True)
    ticket_store.dump_ticket(path, {
        "id": "T-0002", "title": "x", "status": "open", "touches": "tools/x.py",
        "depends_on": [], "blocks": [], "tags": [],
    }, "# x\n")
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert lines == []


def test_candidate_with_empty_touches_is_dropped_not_crashed(retargeted):
    _seed(retargeted, "open", "T-0002", [])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert lines == []


def test_own_touches_unclear_format_yields_silence(retargeted):
    """대상 자신의 touches 가 형식 불명(스칼라)이면 판정불능으로 침묵(크래시 없음)."""
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", "tools/x.py", repo="demo")  # str, not list
    assert lines == []


def test_own_touches_empty_yields_silence(retargeted):
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", [], repo="demo")
    assert lines == []


def test_paths_sorted_ascending_by_overlap_count_and_capped(retargeted):
    """오름차순 정렬 + 총 줄 수(헤더+경로+나머지 요약) 상한 9(리뷰 F-003 — 슬롯 줄 없을 때 경로
    표시 몫은 8이 아니라 나머지 요약 1줄을 뺀 7이다)."""
    own_touches = [f"tools/f{i}.py" for i in range(10)]
    # f0 은 1건, f1 은 2건 ... f9 는 10건 겹치게 후보를 심는다(오름차순 검증용 계단형).
    counter = 0
    for i, own_path in enumerate(own_touches):
        overlap_n = i + 1
        for j in range(overlap_n):
            counter += 1
            _seed(retargeted, "open", f"T-{1000 + counter}", [own_path])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", own_touches, repo="demo")
    assert lines[0] == cluster_binding._PUBLISH_OVERLAP_HEADER
    assert len(lines) <= cluster_binding._PUBLISH_OVERLAP_TOTAL_LINE_BUDGET
    body = lines[1:]
    # 슬롯 줄이 없으므로 예산은 헤더 1을 뺀 8 — 경로 10개가 그 예산을 넘으므로 나머지 요약 1줄이
    # 그 예산을 먹어 실제 경로 표시는 7줄이다(8 - 1).
    path_lines = [ln for ln in body if "겹침" in ln]
    assert len(path_lines) == cluster_binding._PUBLISH_OVERLAP_PATH_LIMIT - 1
    assert any("외 3개 경로" in ln for ln in body)
    # 오름차순 — 가장 적게 겹치는(f0=1건) 경로가 먼저 온다.
    assert "f0.py: 1건" in path_lines[0]
    assert "f6.py: 7건" in path_lines[-1]


def test_id_list_capped_at_six_and_remainder_folded_by_count(retargeted):
    for i in range(9):
        _seed(retargeted, "open", f"T-{2000 + i}", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    target = next(ln for ln in lines if "tools/x.py" in ln)
    assert "9건 겹침" in target
    assert target.count("T-2") == 6
    assert "외 3건" in target


def test_directory_and_file_declarations_meet_on_the_same_path(retargeted):
    """내 touches 가 디렉터리(`tests`)와 파일(`tools/x.py`)을 함께 선언하면 각 선언이 후보와
    독립적으로 만난다 — 디렉터리 선언 후보(`tests/sub/y.py`)는 내 `tests` 버킷에 잡히고,
    파일 선언 후보(`tools/x.py`)는 내 `tools/x.py` 버킷에 잡힌다."""
    _seed(retargeted, "open", "T-0002", ["tests/sub/y.py"])
    _seed(retargeted, "open", "T-0003", ["tools/x.py"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tests", "tools/x.py"], repo="demo")
    tests_line = next(ln for ln in lines if ln.strip().startswith("tests:"))
    file_line = next(ln for ln in lines if "tools/x.py" in ln)
    assert "T-0002" in tests_line
    assert "T-0003" in file_line


# ════════════════════════════════════════════════════════════════════════
# 2. 좌표 정규화 — work/<repo>_<N>/ 접두 혼재
# ════════════════════════════════════════════════════════════════════════

def test_prefixed_touch_normalizes_and_overlaps_bare_declaration(retargeted, tmp_path):
    """`work/<repo>_1/tests` 접두 선언과 무접두 `tests` 선언이 같은 파일로 만난다."""
    _register_slot(tmp_path, slot="work/demo_1", repo="demo")
    _seed(retargeted, "open", "T-0002", ["work/demo_1/tests"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tests"], repo="demo")
    assert any("T-0002" in ln for ln in lines)


def test_prefixed_touch_without_record_row_drops_without_crash(retargeted):
    """등록 안 된 슬롯 접두는 항목 단위로 드롭 — 크래시 0·판정 계속."""
    _seed(retargeted, "open", "T-0002", ["work/unregistered_9/tests"])
    _seed(retargeted, "open", "T-0003", ["tests"])
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tests"], repo="demo")
    # 미등록 접두(T-0002)는 드롭되어 안 보이고, 정상 무접두(T-0003)는 그대로 겹침으로 잡힌다.
    joined = "\n".join(lines)
    assert "T-0003" in joined
    assert "T-0002" not in joined


# ════════════════════════════════════════════════════════════════════════
# 3. 가용(idle) 슬롯 수 — 슬롯 대여 기록 실측(하드코딩 아님)
# ════════════════════════════════════════════════════════════════════════

def test_idle_slot_count_follows_records_not_hardcoded(retargeted):
    """`repo` 인자로 전달된 canonical 값을 그대로 기록 조회에 쓴다 — `retargeted.REPO.name`(물리
    tmp 디렉터리명)과는 무관하게 idle 수가 기록을 그대로 추종한다(리뷰 F-002 — 재료가 REPO.name
    을 다시 유도하지 않는다는 것을 이 테스트에서도 고정한다)."""
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    assert retargeted.REPO.name != "demo", "REPO.name 이 우연히 demo 와 같으면 이 테스트가 무의미해진다."

    _write_records(retargeted, _lease_row(slot="work/A_1", repo="demo", state="idle"),
                  _lease_row(slot="work/A_2", repo="demo", state="idle"),
                  _lease_row(slot="work/A_3", repo="demo", state="idle"),
                  _lease_row(slot="work/A_4", repo="demo", state="leased"))
    lines_idle3 = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("idle) 슬롯 3개" in ln for ln in lines_idle3)

    _write_records(retargeted, _lease_row(slot="work/A_1", repo="demo", state="leased"))
    lines_idle0 = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("idle) 슬롯 0개" in ln for ln in lines_idle0)


def test_creating_state_is_not_counted_as_idle(retargeted):
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    _write_records(retargeted, _lease_row(slot="work/A_1", repo="demo", state="creating"))
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("idle) 슬롯 0개" in ln for ln in lines)


def test_missing_records_omits_slot_line_but_keeps_overlap(retargeted):
    """기록 부재 — 슬롯 줄은 생략되지만 겹침 재료 자체는 여전히 나온다(판정불능≠전체 침묵)."""
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    assert not pm_paths.leases_file(pm_paths.home_at(retargeted.REPO)).exists()
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("T-0002" in ln for ln in lines)
    assert not any("idle" in ln for ln in lines)


def test_corrupt_records_omits_slot_line_without_crash(retargeted):
    _seed(retargeted, "open", "T-0002", ["tools/x.py"])
    pm_paths.leases_file(pm_paths.home_at(retargeted.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(retargeted.REPO)).write_text("{ not json", encoding="utf-8")
    lines = cluster_binding._publish_overlap_material(pm_paths.home_at(retargeted.REPO), "T-0001", ["tools/x.py"], repo="demo")
    assert any("T-0002" in ln for ln in lines)
    assert not any("idle" in ln for ln in lines)


# ════════════════════════════════════════════════════════════════════════
# 4. e2e — 실 CLI(`cmd_new`/`cmd_promote`) stderr 재료 + 비차단 + 기계 채널 불변
# ════════════════════════════════════════════════════════════════════════

@pytest.fixture
def board_git(tmp_path, monkeypatch):
    mod = _load_board()
    target_repo_board_module(mod, tmp_path, monkeypatch)
    for key, val in _GIT_IDENTITY.items():
        monkeypatch.setenv(key, val)
    board = tmp_path / ".project_manager" / "board"
    for status in ("open", "claimed", "blocked", "done"):
        (board / "tickets" / status).mkdir(parents=True, exist_ok=True)
    (board / "tickets" / "_template.md").write_text(
        (REPO / ".project_manager" / "wiki" / "tickets" / "_template.md")
        .read_text(encoding="utf-8"), encoding="utf-8")
    bare = tmp_path / "bare"
    steps = (
        (["init", "--bare", "-q", "-b", "main", str(bare)], tmp_path),
        (["init", "-q", "-b", "main"], board),
        (["remote", "add", "origin", str(bare)], board),
        (["add", "-A"], board),
        (["commit", "-qm", "board init"], board),
        (["push", "-q", "-u", "origin", "main"], board),
    )
    for argv, cwd in steps:
        r = _git(argv, cwd)
        assert r.returncode == 0, f"board-git setup 실패: git {argv} → {r.stderr}"
    mod._board_dir = board
    return mod


_TASK = "binding-task"  # conftest `ensure_product_slot`·`bind_product_cluster` 의 기본 task


def _new_args(**overrides) -> argparse.Namespace:
    args = dict(title="겹침 재료", touches=None, depends=None, tag=None,
                estimate="small", prefix=None, user=None, task=_TASK, design=None)
    args.update(overrides)
    return argparse.Namespace(**args)


_FILLED_BODY = (
    "# T-NNNN — 제목\n\n"
    "## 목표\n실 목표.\n\n"
    "## 인터페이스\n실 인터페이스.\n\n"
    "## 결정\n실 결정.\n\n"
    "## 완료 조건 (Definition of Done)\n- [ ] 산출물\n\n"
    "## 참고\n- 참고\n\n## 메모\n"
)


@requires_git
def test_cmd_new_emits_overlap_material_on_stderr(board_git, capsys):
    board_dir = board_git._board_dir
    existing = board_dir / "tickets" / "open" / "T-0002-x.md"
    ticket_store.dump_ticket(existing, {
        "id": "T-0002", "title": "x", "status": "open",
        "touches": [".project_manager/tools/board.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))

    rc = board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(touches=".project_manager/tools/board.py"))
    assert rc == 0
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER in err
    assert "T-0002" in err
    assert ".project_manager/tools/board.py" in err


@requires_git
def test_cmd_promote_emits_material_and_never_blocks(board_git, capsys):
    """겹침이 있어도 승격은 성공한다(rc==0) — 재료는 판정 위가 아니라 옆이다."""
    board_dir = board_git._board_dir
    existing = board_dir / "tickets" / "open" / "T-0002-x.md"
    ticket_store.dump_ticket(existing, {
        "id": "T-0002", "title": "x", "status": "open",
        "touches": [".project_manager/tools/board.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))

    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(
        touches=".project_manager/tools/board.py")) == 0
    draft = list((board_dir / "tickets" / ".drafts").glob("T-*-*.md"))[0]
    fm, _ = ticket_store.load_ticket(draft)
    tid = fm["id"]
    ticket_store.dump_ticket(draft, fm, _FILLED_BODY.replace("T-NNNN", tid))
    capsys.readouterr()

    bind_product_cluster(board_git, tid)
    rc = board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid))
    assert rc == 0, "touches 겹침이 승격을 막았다 — never-block 계약 위반."
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER in err
    assert "T-0002" in err


@requires_git
def test_no_overlap_promote_has_no_material_header(board_git, capsys):
    """겹침이 없으면 promote 성공 stderr 에 재료 헤더 자체가 없다(기존 draft/sync 경고와는 별개 경로)."""
    board_dir = board_git._board_dir
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(touches="unique/path/only_here.py")) == 0
    draft = list((board_dir / "tickets" / ".drafts").glob("T-*-*.md"))[0]
    fm, _ = ticket_store.load_ticket(draft)
    tid = fm["id"]
    ticket_store.dump_ticket(draft, fm, _FILLED_BODY.replace("T-NNNN", tid))
    capsys.readouterr()

    bind_product_cluster(board_git, tid)
    rc = board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid))
    assert rc == 0
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER not in err


@requires_git
def test_stdout_machine_channel_is_unchanged(board_git, capsys):
    """재료는 stderr 전용 — stdout 의 `created <ID>` 형식은 무변경(기계 채널 불변)."""
    board_dir = board_git._board_dir
    existing = board_dir / "tickets" / "open" / "T-0002-x.md"
    ticket_store.dump_ticket(existing, {
        "id": "T-0002", "title": "x", "status": "open",
        "touches": [".project_manager/tools/board.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))

    rc = board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(touches=".project_manager/tools/board.py"))
    assert rc == 0
    out = capsys.readouterr().out
    assert re.match(r"created (T-\S+)", out) is not None
    assert cluster_binding._PUBLISH_OVERLAP_HEADER not in out


# ════════════════════════════════════════════════════════════════════════
# 4b. 리뷰 fix — F-002(canonical repo 정체성) · F-003(총 9줄 상한 실 진입점 확인)
# ════════════════════════════════════════════════════════════════════════

@requires_git
def test_cmd_new_reports_registered_repo_idle_count_not_physical_folder_name(
        board_git, capsys):
    """F-002 재현 — `--repo`가 물리 tmp 디렉터리명(REPO.name)과 다른 등록명이면, 그 등록명으로
    기록을 조회해 idle 수를 낸다. 고치기 전에는 REPO.name 으로 조회해 실제 idle 2 를 0 으로 냈다."""
    assert board_git.REPO.name != "canonical", "REPO.name 이 우연히 canonical 과 같으면 이 테스트가 무의미해진다."
    board_dir = board_git._board_dir
    existing = board_dir / "tickets" / "open" / "T-0002-x.md"
    ticket_store.dump_ticket(existing, {
        "id": "T-0002", "title": "x", "status": "open",
        "touches": ["tools/x.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))
    _write_records(
        board_git,
        _lease_row(slot="work/canonical_1", repo="canonical", session=_TASK, state="leased"),
        _lease_row(slot="work/canonical_2", repo="canonical", session="canonical_2", state="idle"),
        _lease_row(slot="work/canonical_3", repo="canonical", session="canonical_3", state="idle"))

    ensure_product_slot(board_git, repo="canonical", task=_TASK)
    rc = board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(repo="canonical", slot=1, touches="tools/x.py"))
    assert rc == 0
    err = capsys.readouterr().err
    assert "idle) 슬롯 2개" in err, f"REPO.name 을 다시 유도했다면 0개가 나온다: {err!r}"


@requires_git
def test_cmd_promote_reports_registered_repo_idle_count_from_ticket_provenance(
        board_git, capsys):
    """F-002 재현(promote 경로) — `promote`는 `--repo` 인자가 없다. 티켓 `created_by` provenance 의
    task(`binding-task`)를 기록으로 재해소해 canonical repo(`canonical`)를 얻어야 한다(REPO.name 아님)."""
    assert board_git.REPO.name != "canonical"
    board_dir = board_git._board_dir
    existing = board_dir / "tickets" / "open" / "T-0002-x.md"
    ticket_store.dump_ticket(existing, {
        "id": "T-0002", "title": "x", "status": "open",
        "touches": ["tools/x.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))

    ensure_product_slot(board_git, repo="canonical", task=_TASK)
    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(
        touches="tools/x.py", repo="canonical", slot=1)) == 0
    draft = list((board_dir / "tickets" / ".drafts").glob("T-*-*.md"))[0]
    fm, _ = ticket_store.load_ticket(draft)
    tid = fm["id"]
    assert fm["created_by"].rsplit("/", 1)[-1] == _TASK, fm["created_by"]
    ticket_store.dump_ticket(draft, fm, _FILLED_BODY.replace("T-NNNN", tid))
    capsys.readouterr()

    _write_records(
        board_git,
        _lease_row(slot="work/canonical_1", repo="canonical", session=_TASK, state="leased"),
        _lease_row(slot="work/canonical_2", repo="canonical", session="canonical_2", state="idle"),
        _lease_row(slot="work/canonical_3", repo="canonical", session="canonical_3", state="idle"))

    bind_product_cluster(board_git, tid, repo="canonical", task=_TASK)
    rc = board_ticket.cmd_promote(pm_paths.home_at(board_git.REPO), argparse.Namespace(id=tid))
    assert rc == 0
    err = capsys.readouterr().err
    assert "idle) 슬롯 2개" in err, f"REPO.name 을 다시 유도했다면 0개가 나온다: {err!r}"


@requires_git
def test_cmd_new_in_other_folder_clone_counts_idle_slots_of_the_task_repo(board_git, capsys):
    """홈 폴더 이름이 등록 repo 이름과 다른 clone 에서 `--task` 만 준 `new` 는 그 task 세션의 대여 기록 repo 로 idle
    슬롯을 센다(폴더 이름으로 세면 기록이 없어 0개)."""
    assert board_git.REPO.name != "canonical"
    board_dir = board_git._board_dir
    ticket_store.dump_ticket(board_dir / "tickets" / "open" / "T-0002-x.md", {
        "id": "T-0002", "title": "x", "status": "open", "touches": ["tools/x.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))
    _write_records(
        board_git,
        _lease_row(slot="work/canonical_1", repo="canonical", session=_TASK, state="leased"),
        _lease_row(slot="work/canonical_2", repo="canonical", session="canonical_2", state="idle"))
    ensure_product_slot(board_git, repo="canonical", task=_TASK)

    assert board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(touches="tools/x.py")) == 0
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER in err
    assert "idle) 슬롯 1개" in err, err


@requires_git
def test_cmd_new_without_task_slot_in_multi_repo_home_omits_slot_line(board_git, capsys):
    """task 가 슬롯을 빌리지 않았고 areas.md 의 등록 repo 행이 둘이면 어느 repo 의 슬롯인지 정할 수 없다 — 슬롯 줄을
    내지 않는다(폴더 이름으로 세어 '0개' 를 내지 않는다). 겹침 재료는 그대로 나온다."""
    from pm_engine.infra import areas_store

    board_dir = board_git._board_dir
    ticket_store.dump_ticket(board_dir / "tickets" / "open" / "T-0002-x.md", {
        "id": "T-0002", "title": "x", "status": "open", "touches": ["tools/x.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))
    home = pm_paths.home_at(board_git.REPO)
    for repo in ("alpha", "beta"):
        areas_store._areas_append_locked(home, "", "owner", repo=repo)
    assert areas_store.registered_repos(home) == {"alpha", "beta"}
    _write_records(board_git, _lease_row(slot=f"work/{board_git.REPO.name}_1", repo=board_git.REPO.name,
                                         session="someone-else", state="idle"))
    _write_records_task = json.loads(pm_paths.leases_file(home).read_text(encoding="utf-8"))
    _write_records_task["tasks"] = [{"name": _TASK}]
    pm_paths.leases_file(home).write_text(json.dumps(_write_records_task), encoding="utf-8")

    assert board_ticket.cmd_new(home, _new_args(touches="tools/x.py")) == 0
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER in err and "T-0002" in err
    assert "슬롯" not in err, err


@requires_git
def test_cmd_new_material_total_lines_stay_within_budget_with_slot_and_many_candidates(
        board_git, capsys):
    """F-003 재현 — idle 기록이 해소된 상태에서 겹침 경로 12개(각 20건 이상 겹침·후보 수백)를
    실 `cmd_new` 로 돌려 총 재료 줄 수가 9를 넘지 않는지, 오름차순·ID 6개 상한이 지켜지는지
    실 진입점 출력으로 확인한다(고치기 전엔 11줄이 나갔다)."""
    board_dir = board_git._board_dir
    own_touches = [f"tools/f{i}.py" for i in range(12)]
    total_candidates = 0
    for i, path in enumerate(own_touches):
        overlap_n = 20 + i   # 오름차순 검증용 계단형 + 총 후보 수백(20..31 합계=306).
        for _ in range(overlap_n):
            total_candidates += 1
            other_id = f"T-{9000 + total_candidates}"
            other_path = board_dir / "tickets" / "open" / f"{other_id}-x.md"
            ticket_store.dump_ticket(other_path, {
                "id": other_id, "title": "x", "status": "open",
                "touches": [path],
                "depends_on": [], "blocks": [], "tags": [],
            }, _FILLED_BODY.replace("T-NNNN", other_id))
    assert total_candidates >= 200, "이 회귀의 전제(후보 수백)가 성립하지 않는다."
    # 슬롯 수는 `--task` 세션의 대여 기록 repo 로 센다(홈 폴더 이름이 아니다).
    _write_records(board_git, _lease_row(slot="work/demo_1", repo="demo", session=_TASK),
                   _lease_row(slot="work/demo_2", repo="demo", state="idle"))

    rc = board_ticket.cmd_new(pm_paths.home_at(board_git.REPO), _new_args(touches=",".join(own_touches)))
    assert rc == 0
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER in err

    # 재료 블록만 잘라 잰다 — draft 격리 경고 등 무관 stderr 줄은 이 상한의 대상이 아니다.
    all_lines = [ln for ln in err.splitlines() if ln.strip()]
    header_at = all_lines.index(cluster_binding._PUBLISH_OVERLAP_HEADER)
    lines = all_lines[header_at:]
    assert len(lines) <= cluster_binding._PUBLISH_OVERLAP_TOTAL_LINE_BUDGET, f"{len(lines)}줄: {lines!r}"
    assert "idle) 슬롯 1개" in err

    path_lines = [ln for ln in lines if "건 겹침" in ln]
    counts = [int(re.search(r": (\d+)건 겹침", ln).group(1)) for ln in path_lines]
    assert counts == sorted(counts), f"오름차순 정렬 위반: {counts!r}"
    for ln in path_lines:
        shown_ids = re.search(r"\((.*)\)$", ln).group(1)
        shown_ids = re.sub(r" 외 \d+건$", "", shown_ids)
        id_count = len([tok for tok in shown_ids.split(", ") if tok])
        assert id_count <= cluster_binding._PUBLISH_OVERLAP_ID_LIMIT, ln


# ════════════════════════════════════════════════════════════════════════
# 5. board 비-git(legacy) 구성에서도 재료가 나온다
# ════════════════════════════════════════════════════════════════════════

def test_legacy_no_board_git_still_emits_material(tmp_path, monkeypatch, capsys):
    mod = _load_board()
    target_repo_board_module(mod, tmp_path, monkeypatch)
    wiki = tmp_path / ".project_manager" / "wiki"
    for status in ("open", "claimed", "blocked", "done"):
        (wiki / "tickets" / status).mkdir(parents=True, exist_ok=True)
    (wiki / "tickets" / "_template.md").write_text(
        (REPO / ".project_manager" / "wiki" / "tickets" / "_template.md")
        .read_text(encoding="utf-8"), encoding="utf-8")
    existing = wiki / "tickets" / "open" / "T-0002-x.md"
    ticket_store.dump_ticket(existing, {
        "id": "T-0002", "title": "x", "status": "open",
        "touches": [".project_manager/tools/board.py"],
        "depends_on": [], "blocks": [], "tags": [],
    }, _FILLED_BODY.replace("T-NNNN", "T-0002"))

    ensure_product_slot(mod, task=_TASK)  # 홈 git board 발행도 task 폴더가 필요하다(T-0962)
    rc = board_ticket.cmd_new(pm_paths.home_at(mod.REPO), _new_args(touches=".project_manager/tools/board.py"))
    assert rc == 0
    err = capsys.readouterr().err
    assert cluster_binding._PUBLISH_OVERLAP_HEADER in err
    assert "T-0002" in err
