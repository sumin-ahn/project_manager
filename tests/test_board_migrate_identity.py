"""`board migrate-identity` backfill 마이그레이션 단위 테스트 (T-0168·ADR-0033 업그레이드 경로).

ADR-0033 이전 데이터(areas 빈 `area_owner`·ticket 부재 `created_by`·슬롯-only `claimed_by`)를
일회성 backfill 한다. 검증하는 계약:
  1. **areas backfill** — 빈 area_owner → user(표/주석 verbatim 보존).
  2. **ticket backfill** — 부재 created_by → user · 슬롯-only claimed_by → `<user>/<slot>`.
  3. **멱등** — 기존 non-empty 값 불변·재실행 no-op.
  4. **비파괴** — frontmatter 키 순서·body 보존.
  5. **dry-run** — 쓰기 0(per-file 보고만).
  6. **--scope** — active(open+claimed) vs all(done 포함) 경계.
  7. **abort** — 식별자 미해소 시 rc≠0·쓰기 0.

**hermetic**: board.py 경로 전역을 tmp 프로젝트로 monkeypatch·git 대체 조회 stub
(test_board_mine_view.py 패턴 동류).
"""
from __future__ import annotations

from pm_engine.cli import board_migrate_identity


import argparse
import contextlib
import importlib.util
from pathlib import Path

import pytest
from pm_engine.domain import areas_rules
from pm_engine.infra import areas_store, pm_paths, ticket_store

from pm_engine.app import board_dashboard
from pm_engine.app import ticket_access
from pm_engine.infra import fs
from pm_engine.infra import lease_store
from pm_engine.infra import ticket_store

from pm_engine.infra import pm_paths

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"


def _load_board():
    spec = importlib.util.spec_from_file_location("board", TOOLS / "board.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _make_project(root: Path) -> None:
    tickets = root / ".project_manager" / "wiki" / "tickets"
    for status in ("open", "claimed", "blocked", "done"):
        (tickets / status).mkdir(parents=True, exist_ok=True)


@pytest.fixture
def board(tmp_path, monkeypatch):
    proj = tmp_path / "proj"
    _make_project(proj)
    mod = _load_board()
    pm = proj / ".project_manager"
    wiki = pm / "wiki"
    overrides = {'REPO': proj}
    for name, val in overrides.items():
        monkeypatch.setattr(mod, name, val)
    (pm / ".local").mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(lease_store, "_git_config_email", lambda _home: None)
    # migrate 는 귀속 쓰기라 `--task` 가 필수다(T-0962) — `_run` 이 기본 task 를 준다. 환경변수
    # 세션은 쓰지 않으므로 실 PM 세션 env 가 새지 않게 비운다.
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    return mod


# 테스트 kwargs 는 python 식별자라 dot 표기를 담을 수 없다 — conf 키로 옮겨 쓴다
# (`user=` → `identity.user=`). 구표기로 쓰면 conf 를 읽는 지점이 fail-loud 로 멈춘다.
_CONF_KEY_ALIASES = {"user": "identity.user", "py": "runtime.py",
                     "upstream": "upstream.path",
                     "project_name": "project.name"}


def _conf_key(name: str) -> str:
    return _CONF_KEY_ALIASES.get(name, name)


def _write_conf(board, **kv) -> None:
    pm_paths.home_at(board.REPO).local_conf.write_text(
        "".join(f"{_conf_key(k)}={v}\n" for k, v in kv.items()),
        encoding="utf-8")


def _seed(board, tid, status, *, fm_extra=None, body="# seed\n"):
    """status 디렉토리에 raw 텍스트로 티켓을 박는다(키 순서 제어를 위해 직접 작성)."""
    fm_extra = fm_extra or {}
    path = pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / status / f"{tid}-seed.md"
    fm = {"id": tid, "title": "t", "status": status}
    fm.update(fm_extra)
    ticket_store.dump_ticket(path, fm, body)
    return path


_TASK = "pm-1"


def _run(board, capsys, **flags):
    args = argparse.Namespace(
        user=flags.get("user"), task=flags.get("task", _TASK),
        dry_run=flags.get("dry_run", False), scope=flags.get("scope", "all"))
    rc = board_migrate_identity.cmd_migrate_identity(pm_paths.home_at(board.REPO), args)
    out = capsys.readouterr()
    return rc, out.out, out.err


_AREAS_EMPTY_OWNER = (
    "# Area Registry\n\n"
    "> per-repo 레지스트리 (주석은 보존돼야 한다).\n\n"
    "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n"
    "| service-a | PAY | g:a | command: pytest -q | reg | develop | main |  |\n"
    "| service-b | ACC | g:b | command: pytest -q | reg | develop | main | bob |\n"
)


# ════════════════════════════════════════════════════════════════════════
# abort — 식별자 미해소
# ════════════════════════════════════════════════════════════════════════

def test_abort_when_user_unresolved(board, capsys):
    """user 미해소(local.conf user= 없음·git 대체 조회 None)면 rc≠0·쓰기 0."""
    _write_conf(board)  # user 키 없음
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    p = _seed(board, "T-0001", "open")
    before_areas = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    before_ticket = p.read_text(encoding="utf-8")
    rc, out, err = _run(board, capsys)
    assert rc == 1
    assert "user 식별자 미해소" in err
    # 쓰기 0 — abort 는 어떤 파일도 건드리지 않는다.
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == before_areas
    assert p.read_text(encoding="utf-8") == before_ticket


def test_user_override_unblocks_abort(board, capsys):
    """--user override 면 user 미해소 abort 를 우회하고 그 값으로 backfill."""
    _write_conf(board)
    _seed(board, "T-0001", "open")
    rc, out, _ = _run(board, capsys, user="alice")
    assert rc == 0
    fm, _body = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    assert fm["created_by"] == "alice"


# ════════════════════════════════════════════════════════════════════════
# areas backfill — 빈 area_owner → user (표/주석 보존)
# ════════════════════════════════════════════════════════════════════════

def test_areas_empty_owner_backfilled(board, capsys):
    """빈 area_owner 행(PAY)만 user 로 채우고 이미 채워진 행(ACC→bob)은 불변."""
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    rc, out, _ = _run(board, capsys)
    assert rc == 0
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    # PAY 행 area_owner 채워짐.
    assert ticket_access._ticket_area_owner(pm_paths.home_at(board.REPO), "T-PAY-001") == "alice"
    # ACC 행은 기존 bob 보존(멱등).
    assert ticket_access._ticket_area_owner(pm_paths.home_at(board.REPO), "T-ACC-001") == "bob"
    # 주석·헤더 verbatim 보존.
    assert "주석은 보존돼야 한다" in text
    assert text.startswith("# Area Registry\n")


def test_areas_no_registry_noop(board, capsys):
    """areas.md 부재(솔로)면 areas 단계는 no-op(에러 없음)."""
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open")
    rc, out, _ = _run(board, capsys)
    assert rc == 0
    assert not pm_paths.areas_file(pm_paths.home_at(board.REPO)).exists()


# ════════════════════════════════════════════════════════════════════════
# ticket backfill — created_by · slot-only claimed_by
# ════════════════════════════════════════════════════════════════════════

def test_ticket_created_by_backfilled_when_absent(board, capsys):
    """부재(키 없음) created_by → user."""
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open")  # created_by 없음
    _run(board, capsys)
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    assert fm["created_by"] == "alice"


def test_ticket_created_by_null_backfilled(board, capsys):
    """None(YAML null) created_by → user (빈 값도 부재 취급)."""
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open", fm_extra={"created_by": None})
    _run(board, capsys)
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    assert fm["created_by"] == "alice"


def test_slot_only_claimed_by_converted(board, capsys):
    """슬롯-only claimed_by(`pm-1`·`/` 없음) → `<user>/pm-1` (슬롯값 보존·user prepend)."""
    _write_conf(board, user="alice")
    _seed(board, "T-0005", "claimed",
          fm_extra={"created_by": "alice", "claimed_by": "pm-1"})
    _run(board, capsys)
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed" / "T-0005-seed.md")
    assert fm["claimed_by"] == "alice/pm-1"


def test_existing_user_slot_claimed_by_unchanged(board, capsys):
    """이미 `<user>/<slot>` 형태인 claimed_by 는 불변(멱등·기존값 보존)."""
    _write_conf(board, user="alice")
    _seed(board, "T-0005", "claimed",
          fm_extra={"created_by": "bob", "claimed_by": "bob/pm-2"})
    _run(board, capsys)
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed" / "T-0005-seed.md")
    assert fm["claimed_by"] == "bob/pm-2"   # user 차원 이미 있음 → 불변
    assert fm["created_by"] == "bob"        # 기존 created_by 보존


# ════════════════════════════════════════════════════════════════════════
# 멱등 — 재실행 no-op
# ════════════════════════════════════════════════════════════════════════

def test_idempotent_rerun_noop(board, capsys):
    """1회 적용 후 재실행 = 변경 0(파일 bytes 불변)."""
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    p = _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    _run(board, capsys)
    after1_areas = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    after1_ticket = p.read_text(encoding="utf-8")
    rc, out, _ = _run(board, capsys)
    assert rc == 0
    assert "변경 없음" in out
    # 재실행은 bytes 불변.
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == after1_areas
    assert p.read_text(encoding="utf-8") == after1_ticket


# ════════════════════════════════════════════════════════════════════════
# 비파괴 — frontmatter 키 순서·body 보존
# ════════════════════════════════════════════════════════════════════════

def test_nondestructive_preserves_key_order_and_body(board, capsys):
    """기존 키 순서·body 텍스트 보존 — created_by 만 추가(끝에 append)."""
    _write_conf(board, user="alice")
    body = "# 본문\n\n임의의 마크다운 본문 — 보존돼야 한다.\n\n## 섹션\n- 항목\n"
    _seed(board, "T-0001", "open",
          fm_extra={"depends_on": ["T-0000"], "tags": ["x"]}, body=body)
    _run(board, capsys)
    text = (pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md").read_text(encoding="utf-8")
    # body verbatim 보존.
    assert body in text
    # 기존 키들이 created_by 보다 앞(순서 보존) — id·title·status·depends_on·tags 먼저.
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    keys = list(fm.keys())
    assert keys.index("id") < keys.index("created_by")
    assert keys.index("tags") < keys.index("created_by")
    assert fm["depends_on"] == ["T-0000"]  # 기존 값 불변


# ════════════════════════════════════════════════════════════════════════
# dry-run — 쓰기 0
# ════════════════════════════════════════════════════════════════════════

def test_dry_run_no_writes(board, capsys):
    """--dry-run 은 어떤 파일도 쓰지 않는다(per-file 보고만)."""
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    p = _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    before_areas = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    before_ticket = p.read_text(encoding="utf-8")
    rc, out, _ = _run(board, capsys, dry_run=True)
    assert rc == 0
    assert "[dry-run]" in out
    # 변경 내용은 보고되지만 파일은 불변.
    assert "area PAY: area_owner → alice" in out
    assert "claimed_by pm-1 → alice/pm-1" in out
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == before_areas
    assert p.read_text(encoding="utf-8") == before_ticket


# ════════════════════════════════════════════════════════════════════════
# --scope 경계 — active(open+claimed) vs all(done 포함)
# ════════════════════════════════════════════════════════════════════════

def test_scope_active_skips_done(board, capsys):
    """--scope active 면 done 티켓은 건드리지 않는다(open+claimed 만)."""
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open")
    done_p = _seed(board, "T-0009", "done")
    before_done = done_p.read_text(encoding="utf-8")
    _run(board, capsys, scope="active")
    open_fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    assert open_fm["created_by"] == "alice"      # open 은 채워짐
    assert done_p.read_text(encoding="utf-8") == before_done  # done 불변


def test_scope_all_includes_done(board, capsys):
    """--scope all(기본) 은 done 티켓도 backfill."""
    _write_conf(board, user="alice")
    _seed(board, "T-0009", "done")
    _run(board, capsys, scope="all")
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "done" / "T-0009-seed.md")
    assert fm["created_by"] == "alice"


# ════════════════════════════════════════════════════════════════════════
# 정식이 아닌 머리 — area_owner 칸을 쓰지 않고 멈춘다
# ════════════════════════════════════════════════════════════════════════
#
# 옛 머리(area_owner 열이 없는 좁은 머리·`prefix | area | owner` 머리·옛 4번째 열 이름 머리)는 갱신이
# 정식 8열 머리로 옮긴다. 이 명령은 머리를 바꾸지 않으므로 쓰기 전에 멈추고 파일은 그대로다.

_NON_CANONICAL_AREAS = {
    "narrow-7": (
        "| repo | prefix | git | verify | owner | base | protected |\n"
        "|---|---|---|---|---|---|---|\n"
        "| service-a | PAY | g:a | command: pytest -q | reg | develop | main |\n"),
    "three-column-with-wide-row": (
        "| prefix | area | owner |\n"
        "|---|---|---|\n"
        "| LEG | legacy-area | reg |\n"
        "| service-a | PAY | g:a |  | reg | develop | main |  |\n"),
}


@pytest.mark.parametrize("shape", sorted(_NON_CANONICAL_AREAS))
def test_non_canonical_header_stops_before_writing(board, capsys, shape):
    _write_conf(board, user="alice")
    areas = pm_paths.areas_file(pm_paths.home_at(board.REPO))
    areas.write_text(_NON_CANONICAL_AREAS[shape], encoding="utf-8")
    before = areas.read_bytes()
    with pytest.raises(areas_rules.AreasHeaderNotCanonical):
        _run(board, capsys)
    assert areas.read_bytes() == before


# ════════════════════════════════════════════════════════════════════════
# 파생 board.md 갱신 (T-0168 codex sug) — 비-dry-run 쓰기 후 refresh_board 1회
# ════════════════════════════════════════════════════════════════════════

def test_refresh_board_called_on_write(board, capsys, monkeypatch):
    """실제 쓰기가 있으면 끝에 refresh_board() 1회 호출(claimed 표시 갱신 일치)."""
    calls = []
    monkeypatch.setattr(board_dashboard, "refresh_board", lambda _home: calls.append(1))
    _write_conf(board, user="alice")
    _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    rc, _, _ = _run(board, capsys)
    assert rc == 0
    assert calls == [1]   # 정확히 1회.


def test_refresh_board_not_called_on_dry_run(board, capsys, monkeypatch):
    """--dry-run 은 파생물도 안 건드림 — refresh_board 미호출."""
    calls = []
    monkeypatch.setattr(board_dashboard, "refresh_board", lambda _home: calls.append(1))
    _write_conf(board, user="alice")
    _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    rc, _, _ = _run(board, capsys, dry_run=True)
    assert rc == 0
    assert calls == []    # 미호출.


def test_refresh_board_not_called_when_noop(board, capsys, monkeypatch):
    """backfill 대상 0(이미 마이그레이션됨)이면 쓰기 없음 → refresh_board 미호출."""
    calls = []
    monkeypatch.setattr(board_dashboard, "refresh_board", lambda _home: calls.append(1))
    _write_conf(board, user="alice")
    # 이미 채워진 티켓(no-op).
    _seed(board, "T-0005", "claimed",
          fm_extra={"created_by": "alice", "claimed_by": "alice/pm-1"})
    rc, out, _ = _run(board, capsys)
    assert rc == 0
    assert "변경 없음" in out
    assert calls == []


# ════════════════════════════════════════════════════════════════════════
# areas.md RMW 가 board_lock() 구간 (T-0168 codex r3 must-fix 2·ADR-0012/0014)
# ════════════════════════════════════════════════════════════════════════
#
# areas.md backfill(read→transform→write_text)이 `areas_append` 와 같은 board_lock 구간
# 밖에서 일어나면, 동시 실행되는 repo 등록 append row 를 RMW 의 write_text 가 통째로 클로버
# 한다(lost update). 검증: (a) areas 변경 시 board_lock 이 정확히 진입하고, areas.md 의
# *상태 변화*가 그 락 구간 *안에서* 발생한다(진입 시점 bytes ≠ 해제 시점 bytes). (b) dry-run
# 은 read-only(쓰기 0)라 락을 잡지 않는다.


@contextlib.contextmanager
def _lock_spy(board, monkeypatch):
    """board_lock 을 래핑해 진입/해제 시점에 AREAS_FILE bytes 를 캡처하는 spy.

    반환 record 의 `entries` 는 (락 진입 시 areas bytes, 락 해제 시 areas bytes) 튜플 리스트.
    락 한 구간 안에서 areas.md 가 바뀌면 그 튜플의 두 값이 달라진다 → write 가 락 안에서
    일어났음을 증명한다. `count` 는 락 진입 횟수.
    """
    real_lock = fs.board_lock
    record = {"entries": [], "count": 0}

    def _read_areas():
        try:
            return pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
        except FileNotFoundError:
            return None

    @contextlib.contextmanager
    def _spied(_home):
        record["count"] += 1
        before = _read_areas()
        with real_lock(_home):
            yield
        record["entries"].append((before, _read_areas()))

    monkeypatch.setattr(fs, "board_lock", _spied)
    yield record


def test_areas_write_happens_inside_board_lock(board, capsys, monkeypatch):
    """areas.md backfill 쓰기가 board_lock 구간 *안에서* 일어난다(락이 RMW 를 감쌈)."""
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    with _lock_spy(board, monkeypatch) as rec:
        rc, _, _ = _run(board, capsys)
    assert rc == 0
    # board_lock 이 적어도 1회 진입했고, 그 중 한 구간 안에서 areas.md 가 *변했다*.
    assert rec["count"] >= 1
    changed_in_lock = [e for e in rec["entries"] if e[0] != e[1] and e[0] is not None]
    assert changed_in_lock, "areas.md write 가 board_lock 구간 안에서 일어나지 않음"
    # 그리고 실제로 backfill 됨(외부 관찰: alice 로 채워짐).
    assert ticket_access._ticket_area_owner(pm_paths.home_at(board.REPO), "T-PAY-001") == "alice"


def test_areas_dry_run_does_not_acquire_lock(board, capsys, monkeypatch):
    """--dry-run 은 read-only(쓰기 0) — areas 미리보기에 board_lock 을 잡지 않는다."""
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    before = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    with _lock_spy(board, monkeypatch) as rec:
        rc, out, _ = _run(board, capsys, dry_run=True)
    assert rc == 0
    assert "area PAY: area_owner → alice" in out   # 미리보기는 보고됨.
    assert rec["count"] == 0                        # 그러나 락은 미획득.
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == before  # 쓰기 0.


def test_areas_noop_does_not_write_in_lock(board, capsys, monkeypatch):
    """areas backfill 대상 0(이미 채워짐)이면 락은 잡되 write 는 없다(bytes 불변)."""
    _write_conf(board, user="alice")
    # 모든 area_owner 가 이미 채워진 areas.md(no-op).
    areas = (
        "# Area Registry\n\n"
        "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        "| service-a | PAY | g:a | command: pytest -q | reg | develop | main | alice |\n"
    )
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(areas, encoding="utf-8")
    before = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    with _lock_spy(board, monkeypatch) as rec:
        rc, _, _ = _run(board, capsys)
    assert rc == 0
    # 락을 잡았더라도 areas.md 는 바뀌지 않는다(no-op).
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == before
    assert all(e[0] == e[1] for e in rec["entries"])  # 어느 락 구간도 areas 를 안 바꿈.


# ════════════════════════════════════════════════════════════════════════
# 동시성 모델 — areas/ticket RMW 모두 board_lock writer
# ════════════════════════════════════════════════════════════════════════
#
# lifecycle/growth writer가 모두 board_lock을 공유하므로 migration도 ticket scan/read/transform/
# relookup/dump 전체를 같은 lock으로 감싼다. stale snapshot이 marker/tier를 덮는 창이 없어야 한다.
# areas와 ticket helper는 서로 독립 lock 구간이고 refresh는 둘 다 끝난 뒤 lock 밖에서 돈다.


def test_ticket_backfill_acquires_one_global_lock(board, capsys, monkeypatch):
    """areas 없는 ticket-only migration도 scan→dump 전체에 board_lock을 정확히 1회 잡는다."""
    real_lock = fs.board_lock
    count = {"n": 0}

    @contextlib.contextmanager
    def _spied(_home):
        count["n"] += 1
        with real_lock(_home):
            yield

    monkeypatch.setattr(fs, "board_lock", _spied)
    # refresh_board 는 끝에 자체 board_lock 을 잡는다(파생물·락 밖) — 티켓 backfill *자체*가
    # 락을 잡는지만 보려고 no-op 으로 둔다(refresh 락밖 1회는 별 테스트가 검증).
    monkeypatch.setattr(board_dashboard, "refresh_board", lambda _home: None)
    _write_conf(board, user="alice")
    # areas.md 없음(솔로) — 티켓만 backfill.
    _seed(board, "T-0001", "open")
    _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    rc, _, _ = _run(board, capsys)
    assert rc == 0
    assert count["n"] == 1, "ticket migration의 scan→dump board_lock 경계 누락/중복"
    assert ticket_store.load_ticket(
        pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")[0]["created_by"] == "alice"


def test_ticket_moved_before_write_is_skipped(board, capsys, monkeypatch):
    """쓰기 직전 티켓이 *이동*되면 재조회→skip — stale 쓰기 0(이동된 파일 안 건드림).

    방어적 재조회: 수동/구버전 writer가 open/→claimed/ 이동시킨 상황을 모사한다.
    `find_ticket_for_mutation`(쓰기 직전 재조회)을 래핑해 스캔 경로(open/)가 아닌 새 경로(claimed/)를
    돌려주면, 경로 불일치로 skip 되고 스캔 경로엔 절대 쓰지 않는다. (하드 보장 아님 — 재조회와
    엔진 writer는 lock 때문에 이 상황에 못 끼지만, 재조회가 외부 이동도 stale write 없이 잡는다.)
    """
    _write_conf(board, user="alice")
    scan_path = _seed(board, "T-0001", "open")  # 스캔이 보는 open/ 경로.
    before_scan = scan_path.read_text(encoding="utf-8")
    # 다른 세션이 claim 으로 open/→claimed/ 옮긴 상태를 모사 — 재조회가 claimed/ 경로를
    # 반환하게 한다(물리 사본은 안 둠 — skip 은 쓰기 *전* 경로 불일치로 발동하므로 충분).
    moved_path = pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed" / "T-0001-seed.md"
    real_find = ticket_store.find_ticket_for_mutation

    def _find_moved(_home, tid):
        # 재조회는 항상 이동된(claimed/) 경로를 반환 → 스캔 경로(open/)와 불일치 → skip.
        if tid == "T-0001":
            return "claimed", moved_path
        return real_find(_home, tid)

    monkeypatch.setattr(ticket_store, "find_ticket_for_mutation", _find_moved)
    rc, _, err = _run(board, capsys)
    assert rc == 0
    # skip 경고가 stderr 에 떴고, 스캔 경로(open/)엔 stale 쓰기가 없다(bytes 불변).
    assert "skip T-0001" in err and "이동됨" in err
    assert scan_path.read_text(encoding="utf-8") == before_scan
    # 이동된 경로(claimed/)에도 stale 쓰기를 하지 않는다(재조회 케이스는 backfill 보류).
    assert not moved_path.exists()


def test_ticket_gone_before_write_is_skipped(board, capsys, monkeypatch):
    """쓰기 직전 티켓이 *사라지면*(재조회 FileNotFoundError) skip — 다른 파일 안 건드림."""
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open")
    _seed(board, "T-0002", "open")  # 살아있는 다른 티켓.

    real_find = ticket_store.find_ticket_for_mutation

    def _find_gone(_home, tid):
        if tid == "T-0001":
            raise FileNotFoundError("ticket not found: T-0001")  # 완료/삭제 모사.
        return real_find(_home, tid)

    monkeypatch.setattr(ticket_store, "find_ticket_for_mutation", _find_gone)
    rc, _, err = _run(board, capsys)
    assert rc == 0
    assert "skip T-0001" in err and "없음" in err
    # 살아있는 T-0002 는 정상 backfill(한 티켓 skip 이 나머지를 막지 않음).
    fm, _ = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0002-seed.md")
    assert fm["created_by"] == "alice"


def test_surviving_ticket_atomic_write(board, capsys, monkeypatch):
    """정상 경로(이동 없음)는 atomic write 로 backfill 된다(`dump_ticket_atomic` 경유).

    lock 직렬화가 정상 케이스를 막지 않음 + 쓰기가 temp+os.replace 의 원자 교체임을 확인한다
    (`dump_ticket_atomic` 가 정확히 1회 호출되고, 결과 파일이 정상 backfill 됨).
    """
    calls = []
    real_atomic = ticket_store.dump_ticket_atomic

    def _spied_atomic(path, fm, body):
        calls.append(str(path))
        real_atomic(path, fm, body)

    monkeypatch.setattr(ticket_store, "dump_ticket_atomic", _spied_atomic)
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open")
    rc, _, err = _run(board, capsys)
    assert rc == 0
    fm, _b = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    assert fm["created_by"] == "alice"
    # atomic write 가 살아있는 티켓에 정확히 1회.
    assert len(calls) == 1 and calls[0].endswith("T-0001-seed.md")


def test_dry_run_acquires_no_lock(board, capsys, monkeypatch):
    """--dry-run 은 read-only — board_lock 을 전혀 잡지 않고 어떤 파일도 안 쓴다."""
    real_lock = fs.board_lock
    count = {"n": 0}

    @contextlib.contextmanager
    def _spied(_home):
        count["n"] += 1
        with real_lock(_home):
            yield

    monkeypatch.setattr(fs, "board_lock", _spied)
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    p = _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    before_areas = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    before_ticket = p.read_text(encoding="utf-8")
    rc, out, _ = _run(board, capsys, dry_run=True)
    assert rc == 0
    assert "area PAY: area_owner → alice" in out
    assert "claimed_by pm-1 → alice/pm-1" in out
    assert count["n"] == 0                                     # 락 미획득.
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == before_areas
    assert p.read_text(encoding="utf-8") == before_ticket


def test_refresh_board_runs_outside_lock(board, capsys, monkeypatch):
    """refresh_board 는 areas board_lock 보유 *밖에서* 1회 호출된다(데드락 회귀 가드).

    refresh_board 자체가 board_lock 을 잡는데(non-reentrant), areas 락 구간 *안에서* 부르면
    재진입 데드락이다. board_lock 진입 깊이를 추적해 refresh 호출 시점 깊이가 0 임을 확인한다.
    """
    real_lock = fs.board_lock
    depth = {"active": 0}

    @contextlib.contextmanager
    def _spied(_home):
        depth["active"] += 1
        try:
            with real_lock(_home):
                yield
        finally:
            depth["active"] -= 1

    monkeypatch.setattr(fs, "board_lock", _spied)
    real_refresh = board_dashboard.refresh_board
    depth_at_refresh = []

    def _spied_refresh(_home):
        depth_at_refresh.append(depth["active"])
        real_refresh(_home)

    monkeypatch.setattr(board_dashboard, "refresh_board", _spied_refresh)
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    rc, _, _ = _run(board, capsys)
    assert rc == 0
    assert depth_at_refresh == [0], "refresh_board 가 락 밖에서 정확히 1회 호출되지 않음"


def test_full_run_completes_without_deadlock(board, capsys):
    """hermetic 전체 실행(areas + 티켓 다수)이 데드락/행 없이 끝나고 board.md 가 refresh 된다.

    areas board_lock 재진입(refresh_board 가 areas 락 안에서 호출되거나 헬퍼가 락을 다시 잡음)이
    있으면 여기서 OS flock 데드락(hang)이나 에러로 잡힌다. 실제 refresh_board 를 그대로
    돌려(monkeypatch 없이) board.md 산출까지 확인한다.
    """
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_EMPTY_OWNER, encoding="utf-8")
    _seed(board, "T-0001", "open")
    _seed(board, "T-0005", "claimed", fm_extra={"claimed_by": "pm-1"})
    _seed(board, "T-0009", "done")
    rc, out, _ = _run(board, capsys)
    assert rc == 0
    # 데드락 없이 완료 — 모든 backfill 이 적용됨.
    assert ticket_store.load_ticket(
        pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")[0]["created_by"] == "alice"
    assert ticket_store.load_ticket(
        pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "claimed" / "T-0005-seed.md")[0]["claimed_by"] == "alice/pm-1"
    assert ticket_access._ticket_area_owner(pm_paths.home_at(board.REPO), "T-PAY-001") == "alice"
    # 파생 board.md 가 refresh 됨(락 밖 1회 호출·실제 실행).
    assert (pm_paths.wiki_dir(pm_paths.home_at(board.REPO)) / "board.md").exists()
    assert "# Ticket Board" in (pm_paths.wiki_dir(pm_paths.home_at(board.REPO)) / "board.md").read_text(encoding="utf-8")


def test_surviving_ticket_still_backfilled(board, capsys):
    """정상 경로(아무것도 안 움직임)는 lock 안에서 backfill 된다."""
    _write_conf(board, user="alice")
    _seed(board, "T-0001", "open")
    rc, _, err = _run(board, capsys)
    assert rc == 0
    fm, _b = ticket_store.load_ticket(pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "open" / "T-0001-seed.md")
    assert fm["created_by"] == "alice"


# ════════════════════════════════════════════════════════════════════════
# T-0962 — 옛 슬롯 세션 토큰 이전 (결정안 6항)
# ════════════════════════════════════════════════════════════════════════

_AREAS_PROJ = (
    "# Area Registry\n\n"
    "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n"
    "| proj |  | g:p | command: pytest -q | reg | main | main | alice |\n"
)


def test_t0962_slot_session_tokens_move_to_task(board, capsys):
    """AT-006 — 비종결·draft 의 실행 사용자 슬롯 토큰은 `<user>/<task>` 로, 타 사용자·종결은 그대로."""
    _write_conf(board, user="alice")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREAS_PROJ, encoding="utf-8")
    t1 = _seed(board, "T-0001", "open", fm_extra={"created_by": "alice/proj_1"})
    t2 = _seed(board, "T-0002", "claimed",
               fm_extra={"created_by": "alice/proj_2", "claimed_by": "alice/proj_2"})
    (pm_paths.tickets_dir(pm_paths.home_at(board.REPO)) / "blocked").mkdir(parents=True, exist_ok=True)
    t3 = _seed(board, "T-0003", "blocked",
               fm_extra={"created_by": "alice", "claimed_by": "proj_1"})
    pm_paths.drafts_dir(pm_paths.home_at(board.REPO)).mkdir(parents=True, exist_ok=True)
    t4 = pm_paths.drafts_dir(pm_paths.home_at(board.REPO)) / "T-0004-seed.md"
    ticket_store.dump_ticket(t4, {"id": "T-0004", "title": "t", "status": "draft",
                           "created_by": "alice/proj_1"}, "# seed\n")
    t5 = _seed(board, "T-0005", "done",
               fm_extra={"created_by": "alice/proj_1", "claimed_by": "alice/proj_1"})
    t6 = _seed(board, "T-0006", "open", fm_extra={"created_by": "bob/proj_1"})
    untouched = {t5: t5.read_bytes(), t6: t6.read_bytes()}

    def snapshot() -> dict:
        return {path: path.read_bytes() for path in (t1, t2, t3, t4, t5, t6)}

    # `--task` 없는 실행은 어떤 쓰기보다 먼저 멈춘다.
    before = snapshot()
    with pytest.raises(SystemExit) as exc:
        board_migrate_identity.cmd_migrate_identity(pm_paths.home_at(board.REPO), argparse.Namespace(
            user=None, task=None, dry_run=False, scope="all"))
    assert "--task" in str(exc.value.code)
    assert snapshot() == before
    # dry-run 은 쓰기 0.
    rc, _out, _err = _run(board, capsys, task="mytask", dry_run=True)
    assert rc == 0
    assert snapshot() == before

    rc, _out, err = _run(board, capsys, task="mytask")
    assert rc == 0
    assert ticket_store.load_ticket(t1)[0]["created_by"] == "alice/mytask"
    fm2 = ticket_store.load_ticket(t2)[0]
    assert (fm2["created_by"], fm2["claimed_by"]) == ("alice/mytask", "alice/mytask")
    assert ticket_store.load_ticket(t3)[0]["claimed_by"] == "alice/mytask"
    assert ticket_store.load_ticket(t4)[0]["created_by"] == "alice/mytask"
    for path, data in untouched.items():
        assert path.read_bytes() == data
    assert "T-0006" in err and "bob/proj_1" in err

    after = snapshot()
    rc, out, _err = _run(board, capsys, task="mytask")
    assert rc == 0
    assert snapshot() == after
    assert "변경 없음" in out
